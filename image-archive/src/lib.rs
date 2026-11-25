// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only
//! A 7z archive of the partition images of a stock firmware, each image
//! named `<partition>.img`, split into parts that follow one another.
//!
//! [`ImageArchive::open`] reads the header at the end of the archive. An
//! image in a block with a coder that the reader cannot decode fails before
//! any of its bytes are read.
//! [`ImageArchive::extract_image`] decodes the block of one image up to the
//! end of that image and writes only the image to a sink, so the memory used
//! is the dictionary of the decoder and one piece of bytes, whatever the
//! length of the images.
//!
//! [`ImageArchive::image_ranges`] tells a reader that fetches the archive by
//! range which bytes the extraction of an image needs. Before an image that
//! ends inside its block, [`ForwardWalk`] finds the end of those bytes from
//! the chunk headers as they arrive. For an image that ends with its block,
//! [`ResetSearch`] reads the block backward to a reset of the dictionary at
//! or before the image, a [`DecoderStart`], and
//! [`ImageArchive::extract_image_from`] decodes the image from there.
//!
//! [`ImageArchive::image_reader`], [`ImageArchive::image_reader_from`] and
//! [`ImageArchive::image_reader_from_walk`] give an [`ImageReader`], which
//! reads an image at any offset. In a block of one LZMA2 stream it decodes
//! only from the last reset of the dictionary before the requested offset, in
//! an uncompressed block it reads from the requested offset, and in a block
//! of other coders it decodes from the start of the block. The resets come
//! from the chunk headers, which the reader reads itself, or from the
//! [`WalkedStarts`] of the [`ForwardWalk`] that already read them.

#![forbid(unsafe_code)]

mod block_coders;
mod chunk_header;
mod error;
mod forward_walk;
mod image_ranges;
mod image_reader;
mod joined_parts;
mod reset_search;
#[cfg(test)]
mod tests;

use std::io::{self, BufReader, Read, Seek, Write};

use sevenz_rust2::{Archive, Password};

pub use error::ArchiveError;
pub use forward_walk::{ForwardWalk, WalkedStarts};
pub use image_ranges::ImageRanges;
pub use image_reader::ImageReader;
pub use reset_search::{DecoderStart, PieceLen, ResetSearch};

use crate::block_coders::BlockCoders;
use crate::joined_parts::{JoinedParts, PartUnreadable};

/// The bytes that the decoder reads from the parts at once, and that an
/// extraction copies to its sink at once: enough that the work of a call is
/// small next to the work on its bytes.
const READ_PIECE_LEN: usize = 64 * 1024;

/// The ending of the name of the image of a partition in the archive.
const IMAGE_SUFFIX: &str = ".img";

/// How far the decoder has come towards the end of an image: `done` of the
/// `total` bytes that the block contains up to the end of the image.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Decoded {
    pub done: u64,
    pub total: u64,
}

/// The header of an opened image archive. Each extraction reads the parts
/// handed to it, so the parts that the header was read from can be others,
/// such as the parts on their server before their bytes are stored.
pub struct ImageArchive {
    archive: Archive,
    /// The coders of each block, in the order of the blocks, or the method
    /// ID of the first coder of the block that the reader cannot decode.
    block_coders: Vec<Result<BlockCoders, Vec<u8>>>,
}

impl ImageArchive {
    /// Open the archive split into `parts`, in their order.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Read`] when the length of a part cannot be read, and
    /// [`ArchiveError::Open`] when the parts are not a 7z archive whose
    /// header can be read.
    pub fn open<P: Read + Seek>(parts: Vec<P>) -> Result<Self, ArchiveError> {
        let mut source = read_joined(parts)?;
        let archive = Archive::read(&mut source, &Password::empty()).map_err(ArchiveError::Open)?;
        let block_coders = archive
            .blocks
            .iter()
            .map(|block| {
                BlockCoders::read(block).map_err(|coder| coder.encoder_method_id().to_vec())
            })
            .collect();
        Ok(Self {
            archive,
            block_coders,
        })
    }

    /// The length of the image of `partition`.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::ImageMissing`] when the archive does not contain an
    /// image of `partition` with data.
    pub fn image_len(&self, partition: &str) -> Result<u64, ArchiveError> {
        let (index, _) = self.image_entry(partition)?;
        Ok(self.archive.files[index].size())
    }

    /// Write the image of `partition`, read from `parts`, to `sink`, and
    /// hand `progress` how far the decoder has come after each piece. The
    /// entries before the image in its block are decoded and dropped, since
    /// each depends on the bytes before it. Returns the number of bytes
    /// written.
    ///
    /// # Errors
    ///
    /// [`ArchiveError`] when the archive does not contain such an image, when
    /// the block
    /// of the image uses a coder that the reader cannot decode, when a part
    /// cannot be read, when the block cannot be decoded or the image does
    /// not match its CRC32, and when `sink` fails.
    pub fn extract_image<P: Read + Seek>(
        &self,
        parts: Vec<P>,
        partition: &str,
        sink: &mut dyn Write,
        progress: &mut dyn FnMut(Decoded),
    ) -> Result<u64, ArchiveError> {
        let image = self.image_in_block(partition)?;
        let start = image.block_start();
        image.decode(parts, partition, start, sink, progress)
    }

    /// The index of the first entry of the image of `partition`, and the
    /// index of its block.
    fn image_entry(&self, partition: &str) -> Result<(usize, usize), ArchiveError> {
        let name = format!("{partition}{IMAGE_SUFFIX}");
        self.archive
            .files
            .iter()
            .position(|entry| entry.name() == name)
            .and_then(|index| Some((index, self.archive.stream_map.file_block_index[index]?)))
            .ok_or_else(|| ArchiveError::ImageMissing {
                partition: partition.to_owned(),
            })
    }
}

/// `parts` joined, read through a buffer of one piece.
fn read_joined<P: Read + Seek>(parts: Vec<P>) -> Result<BufReader<JoinedParts<P>>, ArchiveError> {
    Ok(BufReader::with_capacity(
        READ_PIECE_LEN,
        JoinedParts::new(parts).map_err(read_failure)?,
    ))
}

/// Copy the decoded bytes of an entry from `data` to `out` one piece at a
/// time, handing the length of each piece to `copied`. Returns the number
/// of bytes copied.
fn copy_entry(
    data: &mut dyn Read,
    out: &mut dyn Write,
    buffer: &mut [u8],
    copied: &mut dyn FnMut(u64),
) -> Result<u64, ArchiveError> {
    let mut total = 0;
    loop {
        let len = data.read(buffer).map_err(read_failure)?;
        if len == 0 {
            return Ok(total);
        }
        out.write_all(&buffer[..len]).map_err(ArchiveError::Write)?;
        total += len as u64;
        copied(len as u64);
    }
}

/// The failure to read decoded data: a part that could not be read,
/// or data that does not decode.
fn read_failure(error: io::Error) -> ArchiveError {
    match error.downcast::<PartUnreadable>() {
        Ok(part) => ArchiveError::Read(part.0),
        Err(error) => ArchiveError::Data(error),
    }
}
