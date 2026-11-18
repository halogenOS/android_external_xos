// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only

//! The delta between a fetched file and our edited copy of it: the lines of our copy that the
//! fetched file has and the runs inside changed lines that both share are copied from it, runs of
//! one repeated byte of ours are filled, and only the other bytes, our edits, are written out.

mod diff;

use std::collections::HashMap;
use std::mem;
use std::ops::Range;

use crate::{Base64Bytes, DeltaPiece, DeltaPieces};
use diff::{Part, diff};

/// The shortest run that the lines of our copy and the fetched file share that is copied: every
/// line, so that a delta writes out no line of the fetched file.
const SHORTEST_SHARED_LINES: usize = 1;

/// The shortest run inside a group of changed lines that both sides share that is copied. The
/// length is a choice: both sides share shorter runs by chance, and a copy of each one would split
/// an edit of ours into many pieces.
const SHORTEST_SHARED_BYTES: usize = 10;

impl DeltaPieces {
    /// The pieces that make `edited` from `fetched`. The lines that both files share are copied.
    /// In each group of changed lines, the start and the end that both sides share and every
    /// shared run of at least [`SHORTEST_SHARED_BYTES`] in the middle are copied. Each other line
    /// of ours that `fetched` has is copied from its first place there. The remaining bytes are
    /// ours, and a run of one repeated byte of at least the shortest fill among them is filled.
    ///
    /// # Errors
    ///
    /// The error of the JSON writer when it cannot write the pieces.
    pub fn between(fetched: &[u8], edited: &[u8]) -> Result<Self, serde_json::Error> {
        let fetched_starts = line_starts(fetched);
        let edited_starts = line_starts(edited);
        let mut ids = HashMap::new();
        let fetched_ids = line_ids(fetched, &fetched_starts, &mut ids);
        let edited_ids = line_ids(edited, &edited_starts, &mut ids);
        let mut fetched_lines = HashMap::new();
        for line in fetched_starts.windows(2) {
            let _first_place = fetched_lines
                .entry(&fetched[line[0]..line[1]])
                .or_insert(line[0]);
        }
        let mut writer = PieceWriter {
            fetched,
            fetched_lines,
            shortest_fill: shortest_run(|len| DeltaPiece::Fill { byte: u8::MAX, len })?,
            pieces: Vec::new(),
            ours: Vec::new(),
        };
        for part in diff(&fetched_ids, &edited_ids, SHORTEST_SHARED_LINES) {
            match part {
                Part::Same { old } => {
                    writer.copy(fetched_starts[old.start]..fetched_starts[old.end]);
                }
                Part::Changed { old, new } => writer.write_changed(
                    fetched_starts[old.start]..fetched_starts[old.end],
                    &edited[edited_starts[new.start]..edited_starts[new.end]],
                ),
            }
        }
        Ok(writer.finish())
    }
}

/// The pieces of our copy, written in its order.
struct PieceWriter<'a> {
    fetched: &'a [u8],
    /// The first place of each line of `fetched`.
    fetched_lines: HashMap<&'a [u8], usize>,
    shortest_fill: usize,
    pieces: Vec<DeltaPiece>,
    /// Our bytes since the last copy.
    ours: Vec<u8>,
}

impl PieceWriter<'_> {
    /// Copy `range` of the fetched file, as part of the copy before it where that copy ends at the
    /// start of `range`.
    fn copy(&mut self, range: Range<usize>) {
        self.write_out_ours();
        // `usize` is at most 64 bits wide, so the offsets and lengths always fit.
        let (start, len) = (range.start as u64, range.len() as u64);
        match self.pieces.last_mut() {
            Some(DeltaPiece::Copy {
                offset,
                len: copied,
            }) if *offset + *copied == start => *copied += len,
            _ => self.pieces.push(DeltaPiece::Copy { offset: start, len }),
        }
    }

    /// Write the group of changed lines that replaces `fetched_range` of the fetched file with
    /// `ours`: copy the bytes that both sides share, and write the others of ours.
    fn write_changed(&mut self, fetched_range: Range<usize>, ours: &[u8]) {
        let fetched_start = fetched_range.start;
        for part in diff(&self.fetched[fetched_range], ours, SHORTEST_SHARED_BYTES) {
            match part {
                Part::Same { old } => self.copy(fetched_start + old.start..fetched_start + old.end),
                Part::Changed { new, .. } => self.write_ours(&ours[new]),
            }
        }
    }

    /// Copy each line of `bytes` that the fetched file has from its first place there, and keep
    /// the other bytes as ours.
    fn write_ours(&mut self, bytes: &[u8]) {
        for line in bytes.split_inclusive(|byte| *byte == b'\n') {
            match self.fetched_lines.get(line) {
                Some(&start) => self.copy(start..start + line.len()),
                None => self.ours.extend_from_slice(line),
            }
        }
    }

    /// Write out our bytes since the last copy: each run of one repeated byte of at least the
    /// shortest fill as a fill, the other bytes as literals.
    fn write_out_ours(&mut self) {
        let ours = mem::take(&mut self.ours);
        let mut literal = Vec::new();
        for run in ours.chunk_by(|a, b| a == b) {
            if run.len() < self.shortest_fill {
                literal.extend_from_slice(run);
            } else {
                push_literal(&mut self.pieces, mem::take(&mut literal));
                self.pieces.push(DeltaPiece::Fill {
                    byte: run[0],
                    // `usize` is at most 64 bits wide, so the length always fits.
                    len: run.len() as u64,
                });
            }
        }
        push_literal(&mut self.pieces, literal);
    }

    fn finish(mut self) -> DeltaPieces {
        self.write_out_ours();
        DeltaPieces(self.pieces)
    }
}

/// The byte where each line of `file` starts, a line ending after its `\n`, followed by the end
/// of the file.
fn line_starts(file: &[u8]) -> Vec<usize> {
    let ends = file
        .split_inclusive(|byte| *byte == b'\n')
        .scan(0, |end, line| {
            *end += line.len();
            Some(*end)
        });
    std::iter::once(0).chain(ends).collect()
}

/// The id of each line of `file` that starts at `starts`, the same for the same line in every
/// file that `ids` numbers.
fn line_ids<'a>(file: &'a [u8], starts: &[usize], ids: &mut HashMap<&'a [u8], u64>) -> Vec<u64> {
    starts
        .windows(2)
        .map(|line| {
            // `usize` is at most 64 bits wide, so the count always fits.
            let next = ids.len() as u64;
            *ids.entry(&file[line[0]..line[1]]).or_insert(next)
        })
        .collect()
}

/// The shortest run that a delta makes with the piece that `piece_of` gives for a length: the
/// shortest run whose piece, together with the literal that it splits off after it, has fewer
/// bytes of JSON than the bytes of the run inside a literal. A piece of a shorter run makes the
/// delta longer.
///
/// # Errors
///
/// The error of the JSON writer when it cannot write the pieces.
fn shortest_run(piece_of: impl Fn(u64) -> DeltaPiece) -> Result<usize, serde_json::Error> {
    let literal = |len| DeltaPiece::Literal {
        bytes: Base64Bytes::new(vec![0; len]),
    };
    // The length that `piece` adds to the JSON of pieces after a first one.
    let added_len = |piece| {
        Ok::<_, serde_json::Error>(
            DeltaPieces(vec![literal(0), piece]).to_json()?.len()
                - DeltaPieces(vec![literal(0)]).to_json()?.len(),
        )
    };
    let split_off = added_len(literal(0))?;
    let mut len = 1;
    loop {
        // `usize` is at most 64 bits wide, so the length always fits.
        let piece = added_len(piece_of(len as u64))?;
        let in_literal = added_len(literal(len))? - split_off;
        if piece + split_off < in_literal {
            return Ok(len);
        }
        len += 1;
    }
}

fn push_literal(pieces: &mut Vec<DeltaPiece>, bytes: Vec<u8>) {
    if !bytes.is_empty() {
        pieces.push(DeltaPiece::Literal {
            bytes: Base64Bytes::new(bytes),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn literals(pieces: &DeltaPieces) -> Vec<&[u8]> {
        pieces
            .0
            .iter()
            .filter_map(|piece| match piece {
                DeltaPiece::Literal { bytes } => Some(bytes.as_bytes()),
                DeltaPiece::Copy { .. } | DeltaPiece::Fill { .. } => None,
            })
            .collect()
    }

    /// A text file of numbered lines of letters, none sharing a run of [`SHORTEST_SHARED_BYTES`]
    /// with another.
    fn lines(numbers: impl Iterator<Item = u32>) -> Vec<u8> {
        numbers
            .flat_map(|n| {
                let letters = (0..72u32).map(|at| {
                    let mixed = (n * 72 + at).wrapping_mul(2_654_435_761) >> 27;
                    char::from(b'a' + u8::try_from(mixed % 26).unwrap())
                });
                format!("{n}={}\n", letters.collect::<String>()).into_bytes()
            })
            .collect()
    }

    #[test]
    fn only_our_edits_are_written_out() {
        let fetched = [lines(0..3), b"value=1\n".to_vec(), lines(3..9)].concat();
        let edited = [
            lines(0..3),
            b"value=0\n".to_vec(),
            lines(3..5),
            lines(6..9),
            b"our added line\n".to_vec(),
        ]
        .concat();
        let pieces = DeltaPieces::between(&fetched, &edited).unwrap();
        assert_eq!(pieces.apply(&fetched).unwrap(), edited);
        assert_eq!(
            literals(&pieces),
            [b"0".as_slice(), b"our added line\n".as_slice()]
        );
    }

    #[test]
    fn a_delta_file_reads_back() {
        let fetched = lines(0..9);
        let edited = lines(0..5);
        let file = DeltaPieces::between(&fetched, &edited)
            .unwrap()
            .to_json()
            .unwrap();
        let pieces = DeltaPieces::from_json(&file).unwrap();
        assert_eq!(pieces.apply(&fetched).unwrap(), edited);
    }
}
