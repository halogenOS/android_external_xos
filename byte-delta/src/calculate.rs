// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only

//! The delta between a fetched file and our edited copy of it: the runs of our copy that the
//! fetched file has are copied from it, runs of one repeated byte are filled, and only the other
//! bytes, our edits, are written out.

use std::collections::HashMap;

use crate::{Base64Bytes, DeltaPiece, DeltaPieces};

/// A run of our copy that one piece makes: `len` bytes from `start` of our copy.
#[derive(Clone, Copy)]
struct Run {
    start: usize,
    len: usize,
    source: RunSource,
}

/// Where the bytes of a [`Run`] come from.
#[derive(Clone, Copy)]
enum RunSource {
    /// The fetched file has them from `offset` on.
    Fetched { offset: usize },
    /// They are all `byte`.
    Repeated { byte: u8 },
}

impl Run {
    fn piece(self) -> DeltaPiece {
        // `usize` is at most 64 bits wide, so the offsets and lengths always fit.
        let len = self.len as u64;
        match self.source {
            RunSource::Fetched { offset } => DeltaPiece::Copy {
                offset: offset as u64,
                len,
            },
            RunSource::Repeated { byte } => DeltaPiece::Fill { byte, len },
        }
    }
}

impl DeltaPieces {
    /// The pieces that make `edited` from `fetched`. Each run of at least the shortest copy found
    /// in `fetched` is copied from there: from where the previous copy ended, from as far behind
    /// that as the bytes since then are long, or from a place of `fetched` that has a window of
    /// the run, so a changed, an added and a removed part of the file are each followed by a copy
    /// of the rest. The places of `fetched` are indexed once per window, in windows of half the
    /// shortest copy, so every run of the shortest copy or longer contains a whole window. A run
    /// of one repeated byte of at least the shortest fill is filled where no copy is longer.
    ///
    /// # Errors
    ///
    /// The error of the JSON writer when it cannot write the pieces.
    pub fn between(fetched: &[u8], edited: &[u8]) -> Result<Self, serde_json::Error> {
        // Every copy is counted with the largest offset of the file, every fill with the byte of
        // the longest JSON. `usize` is at most 64 bits wide, so the length always fits.
        let shortest_copy = shortest_run(|len| DeltaPiece::Copy {
            offset: fetched.len() as u64,
            len,
        })?;
        let shortest_fill = shortest_run(|len| DeltaPiece::Fill { byte: u8::MAX, len })?;
        let window = shortest_copy.div_ceil(2);
        let mut first_places: HashMap<&[u8], usize> = HashMap::new();
        for (index, chunk) in fetched.chunks_exact(window).enumerate() {
            let _first_place = first_places.entry(chunk).or_insert(index * window);
        }
        let mut pieces = Vec::new();
        let mut copied_to = 0;
        let mut copy_end = 0;
        let mut literal_start = 0;
        let mut at = 0;
        while at < edited.len() {
            let rest = &edited[at..];
            let continued = [copied_to, copied_to + at - copy_end].map(|offset| Run {
                start: at,
                len: run_len(fetched.get(offset..).unwrap_or_default(), rest),
                source: RunSource::Fetched { offset },
            });
            let indexed = rest
                .get(..window)
                .and_then(|window| first_places.get(window).copied())
                .map(|offset| {
                    let back = run_len_back(&fetched[..offset], &edited[literal_start..at]);
                    Run {
                        start: at - back,
                        len: back + run_len(&fetched[offset..], rest),
                        source: RunSource::Fetched {
                            offset: offset - back,
                        },
                    }
                });
            let repeated = Run {
                start: at,
                len: rest.iter().take_while(|byte| **byte == rest[0]).count(),
                source: RunSource::Repeated { byte: rest[0] },
            };
            // The last of the longest runs wins, so a copy wins over a fill of its length.
            let longest = [repeated]
                .into_iter()
                .chain(continued)
                .chain(indexed)
                .filter(|run| {
                    run.len
                        >= match run.source {
                            RunSource::Fetched { .. } => shortest_copy,
                            RunSource::Repeated { .. } => shortest_fill,
                        }
                })
                .max_by_key(|run| run.len);
            let Some(run) = longest else {
                at += 1;
                continue;
            };
            push_literal(&mut pieces, &edited[literal_start..run.start]);
            pieces.push(run.piece());
            at = run.start + run.len;
            literal_start = at;
            if let RunSource::Fetched { offset } = run.source {
                copied_to = offset + run.len;
                copy_end = at;
            }
        }
        push_literal(&mut pieces, &edited[literal_start..]);
        Ok(Self(pieces))
    }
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

/// The number of bytes at the start of `a` and `b` that are the same.
fn run_len(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
}

/// The number of bytes at the end of `a` and `b` that are the same.
fn run_len_back(a: &[u8], b: &[u8]) -> usize {
    a.iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count()
}

fn push_literal(pieces: &mut Vec<DeltaPiece>, bytes: &[u8]) {
    if !bytes.is_empty() {
        pieces.push(DeltaPiece::Literal {
            bytes: Base64Bytes::new(bytes.to_vec()),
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

    /// A text file of numbered lines of letters, each longer than the shortest copy and none
    /// sharing a long run with another.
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
