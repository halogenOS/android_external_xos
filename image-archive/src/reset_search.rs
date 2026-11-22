// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only
//! The search for a reset of the dictionary at or before an image that ends
//! with its block, reading the block backward from its end in pieces.
//!
//! A reset can only be found from the chunk headers, and about one byte in
//! eight of LZMA data looks like the control byte of one. A position counts
//! as the start of a chunk when the walk over the headers from it ends
//! exactly at the end of the block, which gives the unpacked offset of the
//! position as well. A position that is no chunk start can still jump onto a
//! real one, so a reset counts only when its first chunk also decodes to
//! exactly its unpacked size. The decode of the image checks its CRC32 and
//! sends the search further back when it differs.

use std::collections::VecDeque;
use std::io::{self, Read};
use std::ops::Range;
use std::time::Duration;

use lzma_rust2::Lzma2Reader;
use serde::{Deserialize, Serialize};

use crate::ArchiveError;
use crate::chunk_header::{CHUNK_SPAN_MAX, Chunk, ChunkStart, END, read_chunk_start};

/// How long one piece of the backward read takes to arrive at the speed of
/// the piece before. The search reads at most one piece more than it needs,
/// so this is the longest wait for bytes the image does not need. Longer
/// pieces need fewer requests for the same bytes.
const PIECE_TIME: Duration = Duration::from_secs(2);

/// A position in an LZMA2 stream from which a decoder can start.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DecoderStart {
    /// The offset of the chunk that resets the dictionary in the archive.
    pub(crate) packed: u64,
    /// The unpacked offset of the chunk in its block.
    pub(crate) unpacked: u64,
    /// The end of the block in the archive.
    pub(crate) block_end: u64,
    /// The dictionary size of the stream.
    pub(crate) dictionary: u32,
}

/// The search for a [`DecoderStart`] at or before an image that ends with
/// its block.
pub struct ResetSearch {
    partition: String,
    block: Range<u64>,
    block_unpacked: u64,
    image_start: u64,
    dictionary: u32,
    /// The first byte read so far. The next piece ends here.
    read_from: u64,
    /// The bytes from `read_from` on, at most one chunk span, which the
    /// first chunk at a position of the next piece can reach into.
    after_piece: Vec<u8>,
    /// The positions from which the walk over the chunk headers ends at the
    /// end of the block, each with the bytes that the chunks from there on
    /// decode to, in ascending order. Only the positions up to one chunk
    /// span after `read_from` are kept, since no chunk before reaches
    /// further.
    walks_to_end: VecDeque<(u64, u64)>,
}

impl ResetSearch {
    /// The search in `block`, the bytes of the block in the archive, which
    /// decodes to `block_unpacked` bytes with `dictionary`, for the image of
    /// `partition` from the unpacked offset `image_start` to the end.
    pub(crate) fn new(
        partition: &str,
        block: Range<u64>,
        block_unpacked: u64,
        image_start: u64,
        dictionary: u32,
    ) -> Self {
        Self {
            partition: partition.to_owned(),
            read_from: block.end,
            walks_to_end: VecDeque::from([(block.end, 0)]),
            block,
            block_unpacked,
            image_start,
            dictionary,
            after_piece: Vec::new(),
        }
    }

    /// The bytes of the archive that the search reads at most: its block.
    #[must_use]
    pub fn range(&self) -> Range<u64> {
        self.block.clone()
    }

    /// The next piece of the block to read, of `len` bytes or up to the start
    /// of the block, before the pieces read so far.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::NoDecoderStart`] when the whole block has been read.
    pub fn next_piece(&self, len: u64) -> Result<Range<u64>, ArchiveError> {
        if self.read_from == self.block.start {
            return Err(ArchiveError::NoDecoderStart {
                partition: self.partition.clone(),
            });
        }
        Ok(self.read_from.saturating_sub(len).max(self.block.start)..self.read_from)
    }

    /// Read `piece`, the bytes of the block that end where the pieces read so
    /// far start, and return the decoder starts found in it, the last one
    /// first.
    ///
    /// # Panics
    ///
    /// When `piece` reaches before the start of the block, which no piece
    /// given by [`next_piece`](Self::next_piece) does.
    pub fn read_piece(&mut self, piece: Vec<u8>) -> Vec<DecoderStart> {
        let piece_len = piece.len();
        let start = self.read_from - piece_len as u64;
        assert!(
            start >= self.block.start,
            "a piece reaches before its block"
        );
        let mut bytes = piece;
        bytes.extend_from_slice(&self.after_piece);
        let mut starts = Vec::new();
        for index in (0..piece_len).rev() {
            let position = start + index as u64;
            while self
                .walks_to_end
                .back()
                .is_some_and(|&(walked, _)| walked > position + CHUNK_SPAN_MAX)
            {
                let _out_of_reach = self.walks_to_end.pop_back();
            }
            let rest = &bytes[index..];
            let (unpacked_to_end, chunk) = match read_chunk_start(rest) {
                ChunkStart::End if position + 1 == self.block.end => (0, None),
                ChunkStart::Chunk(chunk) => match self.unpacked_after(position + chunk.span) {
                    Some(after) => (after + chunk.unpacked, Some(chunk)),
                    None => continue,
                },
                ChunkStart::End | ChunkStart::Incomplete | ChunkStart::Invalid => continue,
            };
            self.walks_to_end.push_front((position, unpacked_to_end));
            let Some(unpacked) = self.block_unpacked.checked_sub(unpacked_to_end) else {
                continue;
            };
            if let Some(chunk) = chunk
                && chunk.resets_dictionary
                && unpacked <= self.image_start
                && decodes_alone(rest, chunk)
            {
                starts.push(DecoderStart {
                    packed: position,
                    unpacked,
                    block_end: self.block.end,
                    dictionary: self.dictionary,
                });
            }
        }
        self.read_from = start;
        bytes.truncate(usize::try_from(CHUNK_SPAN_MAX).unwrap_or(usize::MAX));
        self.after_piece = bytes;
        starts
    }

    /// The bytes that the chunks from `position` to the end of the block
    /// decode to, when the walk from `position` ends at the end of the block.
    fn unpacked_after(&self, position: u64) -> Option<u64> {
        let found = self
            .walks_to_end
            .binary_search_by_key(&position, |&(walked, _)| walked)
            .ok()?;
        Some(self.walks_to_end[found].1)
    }
}

/// Whether `chunk`, a chunk that resets the dictionary at the start of
/// `bytes`, decodes to exactly its unpacked size. Nothing before a reset is
/// referenced, so the chunk needs no larger dictionary than its own bytes.
fn decodes_alone(bytes: &[u8], chunk: Chunk) -> bool {
    let (Some(chunk_bytes), Ok(dictionary)) = (
        usize::try_from(chunk.span)
            .ok()
            .and_then(|span| bytes.get(..span)),
        u32::try_from(chunk.unpacked),
    ) else {
        return false;
    };
    let mut decoder = Lzma2Reader::new(chunk_bytes.chain(&[END][..]), dictionary, None);
    io::copy(&mut decoder, &mut io::sink()).is_ok_and(|decoded| decoded == chunk.unpacked)
}

/// The length of the next piece of a backward read: the bytes that arrive in
/// [`PIECE_TIME`] at the speed of the last download, and at least one chunk
/// span, which is also the length of the first piece.
#[derive(Clone, Copy, Debug)]
pub struct PieceLen(u64);

impl Default for PieceLen {
    fn default() -> Self {
        Self(CHUNK_SPAN_MAX)
    }
}

impl PieceLen {
    #[must_use]
    pub fn get(self) -> u64 {
        self.0
    }

    /// Follow the speed of a piece of which `downloaded` bytes took `elapsed`
    /// to download. A piece that the reader had without a download leaves the
    /// length as it is: the time of a read from a disk would size the next
    /// download far beyond [`PIECE_TIME`].
    pub fn follow_speed(&mut self, downloaded: u64, elapsed: Duration) {
        if downloaded == 0 {
            return;
        }
        let len = u128::from(downloaded) * PIECE_TIME.as_nanos() / elapsed.as_nanos().max(1);
        self.0 = u64::try_from(len).unwrap_or(u64::MAX).max(CHUNK_SPAN_MAX);
    }
}
