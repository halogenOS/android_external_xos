// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-or-later
//! The bytes of a block from its start that an image needs, found while they
//! arrive in one stream.

use std::ops::Range;

use crate::ArchiveError;
use crate::chunk_header::{ChunkStart, HEADER_LEN_MAX, read_chunk_start};

/// The bytes of a block from its start up to the end of the chunk with the
/// last byte of an image. The walk reads the chunk headers of the LZMA2
/// stream of the block as the bytes arrive. A block of other coders is
/// needed up to its end. A clone continues from the position of the walk
/// it was made from, for a stream that sends the same bytes again.
#[derive(Clone)]
pub struct ForwardWalk {
    /// The bytes of the block in the archive.
    block: Range<u64>,
    /// The bytes of the block handed in so far.
    arrived: u64,
    /// How many bytes of the block the image needs, once the walk found it.
    needed: Option<u64>,
    /// The walk over the chunk headers, for a block of one LZMA2 stream.
    chunks: Option<ChunkWalk>,
}

/// The walk from one chunk header to the next.
#[derive(Clone)]
struct ChunkWalk {
    /// The unpacked offset in the block of the end of the image.
    image_end: u64,
    /// The offset in the block of the next chunk header.
    next_chunk: u64,
    /// The bytes that the chunks before the next one decode to.
    unpacked_before: u64,
    /// The bytes of the next chunk header that arrived at the end of the
    /// piece before.
    header_start: Vec<u8>,
}

impl ForwardWalk {
    /// The walk over `block`, the bytes of a block in the archive, for the
    /// image that ends at the unpacked offset `image_end` in the LZMA2
    /// stream of the block. Without `image_end`, the walk needs the whole
    /// block.
    pub(crate) fn new(block: Range<u64>, image_end: Option<u64>) -> Self {
        let needed = image_end.is_none().then(|| block.end - block.start);
        Self {
            block,
            arrived: 0,
            needed,
            chunks: image_end.map(|image_end| ChunkWalk {
                image_end,
                next_chunk: 0,
                unpacked_before: 0,
                header_start: Vec::new(),
            }),
        }
    }

    /// The bytes of the archive that the walk reads at most: its block.
    #[must_use]
    pub fn range(&self) -> Range<u64> {
        self.block.clone()
    }

    /// How many of the first bytes of `piece` the image needs, where `piece`
    /// are the bytes of the block after those handed in before. Fewer than
    /// the length of `piece`, the walk has every byte that the image needs.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::ChunkHeader`] when the stream of the block has no
    /// chunk header where the chunk before it ends.
    pub fn take(&mut self, piece: &[u8]) -> Result<usize, ArchiveError> {
        if let (None, Some(chunks)) = (self.needed, &mut self.chunks) {
            self.needed = chunks
                .find_needed_end(self.arrived, piece)
                .map_err(|offset| ArchiveError::ChunkHeader {
                    offset: self.block.start + offset,
                })?;
        }
        let taken = self.needed.map_or(piece.len(), |needed| {
            usize::try_from(needed - self.arrived).map_or(piece.len(), |left| left.min(piece.len()))
        });
        self.arrived += taken as u64;
        Ok(taken)
    }

    /// Whether every byte that the image needs has been handed in.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.needed == Some(self.arrived)
    }
}

impl ChunkWalk {
    /// Walk the chunk headers in `piece`, the bytes from offset `start` in
    /// the block on, and return the end of the chunk with the last byte of
    /// the image once a header gives it. Fails with the offset in the block
    /// of a header that does not start a chunk.
    fn find_needed_end(&mut self, start: u64, piece: &[u8]) -> Result<Option<u64>, u64> {
        let end = start + piece.len() as u64;
        while self.next_chunk < end {
            // A header that started at the end of the piece before lies before `start`.
            let in_piece = usize::try_from(self.next_chunk.saturating_sub(start))
                .expect("the next chunk lies inside the piece");
            let mut header = std::mem::take(&mut self.header_start);
            header.extend(piece.iter().skip(in_piece).take(HEADER_LEN_MAX));
            let chunk = match read_chunk_start(&header) {
                ChunkStart::Chunk(chunk) => chunk,
                ChunkStart::Incomplete => {
                    self.header_start = header;
                    return Ok(None);
                }
                ChunkStart::End | ChunkStart::Invalid => return Err(self.next_chunk),
            };
            let chunk_start = self.next_chunk;
            self.next_chunk += chunk.span;
            self.unpacked_before += chunk.unpacked;
            if self.unpacked_before >= self.image_end {
                return Ok(Some(chunk_start + chunk.span));
            }
        }
        Ok(None)
    }
}
