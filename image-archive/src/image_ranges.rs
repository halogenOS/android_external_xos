// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only
//! The bytes of the archive that the extraction of an image needs, and the
//! extraction from a reset of the dictionary.

use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;

use crc32fast::Hasher;
use lzma_rust2::Lzma2Reader;
use sevenz_rust2::{ArchiveEntry, SIGNATURE_HEADER_SIZE};

use crate::block_coders::BlockCoders;
use crate::{
    ArchiveError, Decoded, DecoderStart, ForwardWalk, ImageArchive, READ_PIECE_LEN, ResetSearch,
    copy_entry, read_failure, read_joined,
};

/// How a reader that fetches the archive by range gets the bytes of an
/// image.
pub enum ImageRanges {
    /// From the start of the block of the image up to the chunk with the last
    /// byte of the image, then [`ImageArchive::extract_image`].
    FromBlockStart(ForwardWalk),
    /// Backward from the end of the block of the image to a reset at or
    /// before the image, then [`ImageArchive::extract_image_from`].
    ToBlockEnd(ResetSearch),
}

/// Where the image of a partition lies in its block.
pub(crate) struct ImageInBlock<'a> {
    entry: &'a ArchiveEntry,
    /// The bytes of the block in the archive.
    pub(crate) packed: Range<u64>,
    /// The bytes of the image in the decoded block.
    pub(crate) unpacked: Range<u64>,
    block_unpacked: u64,
    pub(crate) coders: &'a BlockCoders,
}

impl ImageArchive {
    /// How a reader that fetches the archive by range gets the bytes of the
    /// image of `partition`.
    ///
    /// # Errors
    ///
    /// As [`image_in_block`](Self::image_in_block) fails.
    pub fn image_ranges(&self, partition: &str) -> Result<ImageRanges, ArchiveError> {
        let image = self.image_in_block(partition)?;
        Ok(match image.coders.lzma2_dictionary() {
            Some(dictionary)
                if image.unpacked.end == image.block_unpacked && image.entry.has_crc =>
            {
                ImageRanges::ToBlockEnd(ResetSearch::new(
                    partition,
                    image.packed,
                    image.block_unpacked,
                    image.unpacked.start,
                    dictionary,
                ))
            }
            dictionary => ImageRanges::FromBlockStart(ForwardWalk::new(
                image.packed,
                dictionary.map(|_| image.unpacked.end),
            )),
        })
    }

    /// Write the image of `partition`, decoded from `parts` from `start`, to
    /// `sink`, and hand `progress` how far the decoder has come after each
    /// piece. Returns the number of bytes written.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::ImageDiffers`] when the CRC32 of the decoded image
    /// differs from the one in the archive, so `start` was no reset, and
    /// otherwise as [`extract_image`](Self::extract_image) fails.
    ///
    /// # Panics
    ///
    /// When `start` lies after the start of the image, which no start found
    /// by the [`ResetSearch`] of the image does.
    pub fn extract_image_from<P: Read + Seek>(
        &self,
        parts: Vec<P>,
        partition: &str,
        start: DecoderStart,
        sink: &mut dyn Write,
        progress: &mut dyn FnMut(Decoded),
    ) -> Result<u64, ArchiveError> {
        let image = self.image_in_block(partition)?;
        let skipped = image
            .unpacked
            .start
            .checked_sub(start.unpacked)
            .expect("a decoder start lies at or before its image");
        let mut source = read_joined(parts)?;
        let _at_start: u64 = source
            .seek(SeekFrom::Start(start.packed))
            .map_err(read_failure)?;
        let mut decoder = Lzma2Reader::new(
            source.take(start.block_end - start.packed),
            start.dictionary,
            None,
        );
        let total = image.unpacked.end - start.unpacked;
        let mut done = 0;
        let mut report = |len| {
            done += len;
            progress(Decoded { done, total });
        };
        let mut buffer = vec![0; READ_PIECE_LEN];
        let _skipped_len: u64 = copy_entry(
            &mut (&mut decoder).take(skipped),
            &mut io::sink(),
            &mut buffer,
            &mut report,
        )?;
        let mut checked = CrcWriter {
            sink,
            hasher: Hasher::new(),
        };
        let image_len = image.unpacked.end - image.unpacked.start;
        let written = copy_entry(
            &mut (&mut decoder).take(image_len),
            &mut checked,
            &mut buffer,
            &mut report,
        )?;
        if written != image_len {
            return Err(ArchiveError::Data(io::ErrorKind::UnexpectedEof.into()));
        }
        let found = checked.hasher.finalize();
        if image.entry.has_crc && u64::from(found) != image.entry.crc {
            return Err(ArchiveError::ImageDiffers {
                partition: partition.to_owned(),
                listed: image.entry.crc,
                found,
            });
        }
        Ok(written)
    }

    /// Where the image of `partition` lies in its block.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::ImageMissing`] when the archive does not contain such
    /// an image, and [`ArchiveError::CoderUndecodable`] when its block uses a
    /// coder that the reader cannot decode.
    pub(crate) fn image_in_block(&self, partition: &str) -> Result<ImageInBlock<'_>, ArchiveError> {
        let (index, block) = self.image_entry(partition)?;
        let archive = &self.archive;
        let map = &archive.stream_map;
        let first_file = map.block_first_file_index[block];
        let image_start = archive.files[first_file..index]
            .iter()
            .map(ArchiveEntry::size)
            .sum();
        let entry = &archive.files[index];
        let first_pack = map.block_first_pack_stream_index()[block];
        let end_pack = map
            .block_first_pack_stream_index()
            .get(block + 1)
            .copied()
            .unwrap_or(archive.pack_sizes().len());
        let packed_start =
            SIGNATURE_HEADER_SIZE + archive.pack_pos() + map.pack_stream_offsets()[first_pack];
        let packed_len: u64 = archive.pack_sizes()[first_pack..end_pack].iter().sum();
        Ok(ImageInBlock {
            entry,
            packed: packed_start..packed_start + packed_len,
            unpacked: image_start..image_start + entry.size(),
            block_unpacked: archive.blocks[block].get_unpack_size(),
            coders: self.block_coders[block].as_ref().map_err(|coder| {
                ArchiveError::CoderUndecodable {
                    partition: partition.to_owned(),
                    coder: coder.clone(),
                }
            })?,
        })
    }
}

impl ImageInBlock<'_> {
    /// The position in the stream of the block at its start.
    pub(crate) fn block_start(&self) -> StreamPosition {
        StreamPosition {
            packed: self.packed.start,
            unpacked: 0,
        }
    }

    /// Write the image, decoded from `parts` from `start`, to `sink`, and
    /// hand `progress` how far the decoder has come after each piece. The
    /// bytes before the image are decoded and dropped. Returns the number of
    /// bytes written.
    pub(crate) fn decode<P: Read + Seek>(
        &self,
        parts: Vec<P>,
        partition: &str,
        start: StreamPosition,
        sink: &mut dyn Write,
        progress: &mut dyn FnMut(Decoded),
    ) -> Result<u64, ArchiveError> {
        let skipped = self.unpacked.start - start.unpacked;
        let mut source = read_joined(parts)?;
        let _at_start: u64 = source
            .seek(SeekFrom::Start(start.packed))
            .map_err(read_failure)?;
        let mut decoder = self
            .coders
            .decoder(source.take(self.packed.end - start.packed))
            .map_err(read_failure)?;
        let total = self.unpacked.end - start.unpacked;
        let mut done = 0;
        let mut report = |len| {
            done += len;
            progress(Decoded { done, total });
        };
        let mut buffer = vec![0; READ_PIECE_LEN];
        let _skipped_len: u64 = copy_entry(
            &mut (&mut decoder).take(skipped),
            &mut io::sink(),
            &mut buffer,
            &mut report,
        )?;
        let mut checked = CrcWriter {
            sink,
            hasher: Hasher::new(),
        };
        let image_len = self.unpacked.end - self.unpacked.start;
        let written = copy_entry(
            &mut (&mut decoder).take(image_len),
            &mut checked,
            &mut buffer,
            &mut report,
        )?;
        if written != image_len {
            return Err(ArchiveError::Data(io::ErrorKind::UnexpectedEof.into()));
        }
        let found = checked.hasher.finalize();
        if self.entry.has_crc && u64::from(found) != self.entry.crc {
            return Err(ArchiveError::ImageDiffers {
                partition: partition.to_owned(),
                listed: self.entry.crc,
                found,
            });
        }
        Ok(written)
    }
}

/// A position in the packed stream of a block.
#[derive(Clone, Copy)]
pub(crate) struct StreamPosition {
    /// The offset in the archive.
    pub(crate) packed: u64,
    /// The offset in the decoded block.
    pub(crate) unpacked: u64,
}

/// A sink that computes the CRC32 of the bytes written to it.
struct CrcWriter<'a> {
    sink: &'a mut dyn Write,
    hasher: Hasher,
}

impl Write for CrcWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.sink.write(bytes)?;
        self.hasher.update(&bytes[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.sink.flush()
    }
}
