// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only
//! An image read at any offset from a block of one LZMA2 stream. Each chunk
//! that resets the dictionary starts a run that decodes without the bytes
//! before it, so a read decodes only from the last reset at or before its
//! first byte.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::ops::Range;

use lzma_rust2::{Action, Lzma2Stream};

use crate::chunk_header::{Chunk, ChunkStart, HEADER_LEN_MAX, read_chunk_start};
use crate::joined_parts::JoinedParts;
use crate::{ArchiveError, DecoderStart, ImageArchive, READ_PIECE_LEN, read_failure};

impl ImageArchive {
    /// The image of `partition` in `parts`, read at any offset, decoded from
    /// the start of its block.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::NotLzma2`] when the block of the image is not one
    /// LZMA2 stream, and otherwise as
    /// [`image_reader_from`](Self::image_reader_from) fails.
    pub fn image_reader<P: Read + Seek>(
        &self,
        parts: Vec<P>,
        partition: &str,
    ) -> Result<ImageReader<P>, ArchiveError> {
        let image = self.image_in_block(partition)?;
        let dictionary = image.dictionary.ok_or_else(|| ArchiveError::NotLzma2 {
            partition: partition.to_owned(),
        })?;
        ImageReader::open(
            parts,
            image.unpacked,
            DecoderStart {
                packed: image.packed.start,
                unpacked: 0,
                block_end: image.packed.end,
                dictionary,
            },
        )
    }

    /// The image of `partition` in `parts`, read at any offset, decoded from
    /// `start`.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::ImageMissing`] when the archive has no such image,
    /// [`ArchiveError::Read`] when a part cannot be read, and
    /// [`ArchiveError::ChunkHeader`] when the stream from `start` up to the
    /// end of the image has no chunk header where the chunk before it ends.
    ///
    /// # Panics
    ///
    /// When `start` lies after the start of the image, which no start found
    /// by the [`ResetSearch`](crate::ResetSearch) of the image does.
    pub fn image_reader_from<P: Read + Seek>(
        &self,
        parts: Vec<P>,
        partition: &str,
        start: DecoderStart,
    ) -> Result<ImageReader<P>, ArchiveError> {
        ImageReader::open(parts, self.image_in_block(partition)?.unpacked, start)
    }
}

/// The image of a partition, read at any offset. A read copies the bytes
/// that the decoder of the read before returned last, or goes on with that
/// decoder when it stopped in the same run before the read. Otherwise it
/// starts a new decoder at the run.
pub struct ImageReader<P> {
    /// The bytes of the image in the decoded block.
    image: Range<u64>,
    /// The start of every run from the decoder start up to the end of the
    /// image, in their order.
    runs: Vec<StreamPosition>,
    block_end: u64,
    dictionary: u32,
    parts: BufReader<JoinedParts<P>>,
    /// The decoder that the read before stopped in. It reads its next byte
    /// at the position of `parts`.
    decoder: Option<RunDecoder>,
}

impl<P: Read + Seek> ImageReader<P> {
    fn open(parts: Vec<P>, image: Range<u64>, start: DecoderStart) -> Result<Self, ArchiveError> {
        assert!(
            start.unpacked <= image.start,
            "a decoder start lies at or before its image"
        );
        let mut parts = JoinedParts::new(parts).map_err(read_failure)?;
        let runs = find_runs(&mut parts, start, image.end)?;
        Ok(Self {
            image,
            runs,
            block_end: start.block_end,
            dictionary: start.dictionary,
            parts: BufReader::with_capacity(READ_PIECE_LEN, parts),
            decoder: None,
        })
    }

    /// Fill `buf` with the bytes of the image from `offset`.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Read`] when a part cannot be read, and
    /// [`ArchiveError::Data`] when the stream does not decode.
    ///
    /// # Panics
    ///
    /// When `buf` reaches past the end of the image.
    pub fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), ArchiveError> {
        let at = self.image.start + offset;
        assert!(
            at + buf.len() as u64 <= self.image.end,
            "a read reaches past the end of its image"
        );
        let run = self.runs[self.runs.partition_point(|run| run.unpacked <= at) - 1];
        let mut decoder = match self.decoder.take() {
            Some(decoder) if decoder.recent_start() <= at && run.unpacked <= decoder.at => decoder,
            _ => self.start_run(run)?,
        };
        decoder.read_at(&mut self.parts, at, buf)?;
        self.decoder = Some(decoder);
        Ok(())
    }

    fn start_run(&mut self, run: StreamPosition) -> Result<RunDecoder, ArchiveError> {
        let _at_run: u64 = self
            .parts
            .seek(SeekFrom::Start(run.packed))
            .map_err(read_failure)?;
        Ok(RunDecoder {
            stream: Lzma2Stream::new(self.dictionary),
            packed_left: self.block_end - run.packed,
            recent: VecDeque::new(),
            kept: clamp_len(self.dictionary.into(), usize::MAX),
            at: run.unpacked,
        })
    }
}

/// A position in the LZMA2 stream of a block.
#[derive(Clone, Copy)]
struct StreamPosition {
    /// The offset in the archive.
    packed: u64,
    /// The offset in the decoded block.
    unpacked: u64,
}

impl StreamPosition {
    /// The position after `chunk`, which starts here.
    fn after(self, chunk: Chunk) -> Self {
        Self {
            packed: self.packed + chunk.span,
            unpacked: self.unpacked + chunk.unpacked,
        }
    }
}

/// The start of every run from `start` up to the chunk that contains the
/// unpacked offset `image_end`: `start`, and each later chunk that resets
/// the dictionary.
fn find_runs<P: Read + Seek>(
    parts: &mut JoinedParts<P>,
    start: DecoderStart,
    image_end: u64,
) -> Result<Vec<StreamPosition>, ArchiveError> {
    let first = StreamPosition {
        packed: start.packed,
        unpacked: start.unpacked,
    };
    let mut runs = vec![first];
    let mut at = first.after(read_chunk(parts, first.packed, start.block_end)?);
    while at.unpacked < image_end {
        let chunk = read_chunk(parts, at.packed, start.block_end)?;
        if chunk.resets_dictionary {
            runs.push(at);
        }
        at = at.after(chunk);
    }
    Ok(runs)
}

/// The chunk whose header starts at `packed`, in a block that ends at
/// `block_end`.
fn read_chunk<P: Read + Seek>(
    parts: &mut JoinedParts<P>,
    packed: u64,
    block_end: u64,
) -> Result<Chunk, ArchiveError> {
    let mut header = [0; HEADER_LEN_MAX];
    let header = &mut header[..clamp_len(block_end.saturating_sub(packed), HEADER_LEN_MAX)];
    let _at_header: u64 = parts.seek(SeekFrom::Start(packed)).map_err(read_failure)?;
    parts.read_exact(header).map_err(read_failure)?;
    match read_chunk_start(header) {
        ChunkStart::Chunk(chunk) => Ok(chunk),
        ChunkStart::End | ChunkStart::Incomplete | ChunkStart::Invalid => {
            Err(ArchiveError::ChunkHeader { offset: packed })
        }
    }
}

/// The decoder of a run, from its reset of the dictionary on.
struct RunDecoder {
    stream: Lzma2Stream,
    /// The bytes from the next one the stream reads up to the end of the
    /// block.
    packed_left: u64,
    /// The last bytes the stream returned, which end at `at`.
    recent: VecDeque<u8>,
    /// How many bytes `recent` contains at most: the size of the
    /// dictionary, which the stream uses in memory already.
    kept: usize,
    /// The offset in the decoded block of the next byte the stream returns.
    at: u64,
}

impl RunDecoder {
    /// The offset in the decoded block of the first byte of `recent`.
    fn recent_start(&self) -> u64 {
        self.at - self.recent.len() as u64
    }

    /// Fill `buf` with the decoded bytes from the offset `at` in the block,
    /// which lies at or after the first byte of `recent`.
    fn read_at<P: Read + Seek>(
        &mut self,
        parts: &mut BufReader<JoinedParts<P>>,
        at: u64,
        buf: &mut [u8],
    ) -> Result<(), ArchiveError> {
        let end = at + buf.len() as u64;
        let mut decoded = vec![0; clamp_len(end.saturating_sub(self.at), READ_PIECE_LEN)];
        while self.at < end {
            let piece_len = clamp_len(end - self.at, decoded.len());
            let piece = &mut decoded[..piece_len];
            self.decode(parts, piece)?;
            self.recent.extend(&*piece);
            self.at += piece.len() as u64;
            let before_read = clamp_len(at - self.recent_start(), usize::MAX);
            let excess = self.recent.len().saturating_sub(self.kept);
            drop(self.recent.drain(..excess.min(before_read)));
        }
        let from = clamp_len(at - self.recent_start(), usize::MAX);
        for (byte, recent) in buf.iter_mut().zip(self.recent.range(from..)) {
            *byte = *recent;
        }
        Ok(())
    }

    /// Fill `out` with the next bytes of the stream, read from `parts`.
    fn decode<P: Read + Seek>(
        &mut self,
        parts: &mut BufReader<JoinedParts<P>>,
        out: &mut [u8],
    ) -> Result<(), ArchiveError> {
        let mut filled = 0;
        while filled < out.len() {
            let available = parts.fill_buf().map_err(read_failure)?;
            let input = &available[..clamp_len(self.packed_left, available.len())];
            let decoded = self
                .stream
                .process(input, &mut out[filled..], Action::Run)
                .map_err(ArchiveError::Data)?;
            if decoded.bytes_consumed == 0 && decoded.bytes_produced == 0 {
                return Err(ArchiveError::Data(io::ErrorKind::UnexpectedEof.into()));
            }
            parts.consume(decoded.bytes_consumed);
            self.packed_left -= decoded.bytes_consumed as u64;
            filled += decoded.bytes_produced;
        }
        Ok(())
    }
}

/// `len`, or `limit` when that is shorter.
fn clamp_len(len: u64, limit: usize) -> usize {
    usize::try_from(len).map_or(limit, |len| len.min(limit))
}
