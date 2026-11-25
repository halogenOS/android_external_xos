// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only
//! An image read at any offset. In a block of one LZMA2 stream, each chunk
//! that resets the dictionary starts a run that decodes without the bytes
//! before it, so a read decodes only from the last reset at or before its
//! first byte. In an uncompressed block, a run starts at every byte. A block
//! of other coders is one run from its start.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::ops::Range;
use std::rc::Rc;

use crate::block_coders::{BlockCoders, BlockDecoding};
use crate::chunk_header::{Chunk, ChunkStart, HEADER_LEN_MAX, read_chunk_start};
use crate::image_ranges::{ImageInBlock, StreamPosition};
use crate::joined_parts::JoinedParts;
use crate::{ArchiveError, DecoderStart, ImageArchive, READ_PIECE_LEN, WalkedStarts, read_failure};

impl ImageArchive {
    /// The image of `partition` in `parts`, read at any offset, decoded from
    /// the start of its block.
    ///
    /// # Errors
    ///
    /// As [`image_reader_from`](Self::image_reader_from) fails.
    pub fn image_reader<P: Read + Seek + 'static>(
        &self,
        parts: Vec<P>,
        partition: &str,
    ) -> Result<ImageReader<P>, ArchiveError> {
        let image = self.image_in_block(partition)?;
        let start = image.block_start();
        ImageReader::open(parts, &image, start)
    }

    /// The image of `partition` in `parts`, read at any offset, decoded from
    /// `start` in a block of one LZMA2 stream.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::ImageMissing`] when the archive does not contain such
    /// an image, [`ArchiveError::CoderUndecodable`] when its block uses a
    /// coder that the reader cannot decode,
    /// [`ArchiveError::DecoderStartOutsideLzma2Stream`] when the block of the
    /// image is not one LZMA2 stream, [`ArchiveError::Read`] when a part
    /// cannot be read, and [`ArchiveError::ChunkHeader`] when the stream from
    /// `start` up to the end of the image does not have a chunk header where
    /// the chunk before it ends.
    ///
    /// # Panics
    ///
    /// When `start` lies after the start of the image, which no start found
    /// by the [`ResetSearch`](crate::ResetSearch) of the image does.
    pub fn image_reader_from<P: Read + Seek + 'static>(
        &self,
        parts: Vec<P>,
        partition: &str,
        start: DecoderStart,
    ) -> Result<ImageReader<P>, ArchiveError> {
        let (image, start) = self.image_from_start(partition, start)?;
        ImageReader::open(parts, &image, start)
    }

    /// The image of `partition` in `parts`, read at any offset, decoded from
    /// `starts`, the decoder starts that the [`ForwardWalk`](crate::ForwardWalk)
    /// of the image passed, so that the reader reads no chunk header again.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::ImageMissing`] when the archive does not contain such
    /// an image, [`ArchiveError::CoderUndecodable`] when its block uses a
    /// coder that the reader cannot decode,
    /// [`ArchiveError::DecoderStartOutsideLzma2Stream`] when the block of the
    /// image is not one LZMA2 stream, [`ArchiveError::NoDecoderStart`] when
    /// `starts` begin after the start of the image, and [`ArchiveError::Read`]
    /// when a part cannot be read.
    pub fn image_reader_from_walk<P: Read + Seek + 'static>(
        &self,
        parts: Vec<P>,
        partition: &str,
        starts: &WalkedStarts,
    ) -> Result<ImageReader<P>, ArchiveError> {
        let image = self.image_in_block(partition)?;
        if !matches!(image.coders.decoding(), BlockDecoding::Lzma2Resets) {
            return Err(ArchiveError::DecoderStartOutsideLzma2Stream {
                partition: partition.to_owned(),
            });
        }
        if starts
            .0
            .first()
            .is_none_or(|first| first.unpacked > image.unpacked.start)
        {
            return Err(ArchiveError::NoDecoderStart {
                partition: partition.to_owned(),
            });
        }
        let runs = starts
            .0
            .iter()
            .map(|start| StreamPosition {
                packed: start.packed,
                unpacked: start.unpacked,
            })
            .collect();
        let parts = JoinedParts::new(parts).map_err(read_failure)?;
        Ok(ImageReader::on_runs(parts, &image, Runs::Listed(runs)))
    }
}

/// The image of a partition, read at any offset, in pages of
/// [`READ_PIECE_LEN`] bytes. A read copies a page that a read before decoded,
/// or the bytes that the decoder of the read before returned last, or goes on
/// with that decoder when it stopped in the same run before the page.
/// Otherwise it starts a new decoder at the run.
pub struct ImageReader<P> {
    /// The bytes of the image in the decoded block.
    image: Range<u64>,
    runs: Runs,
    block_end: u64,
    coders: BlockCoders,
    /// The parts, which the decoder of a run reads from where the reader
    /// seeks them at the start of the run.
    parts: Rc<RefCell<BufReader<JoinedParts<P>>>>,
    /// The decoder that the read before stopped in.
    decoder: Option<RunDecoder>,
    pages: DecodedPages,
}

/// The pages of the image that reads decoded, the most recently read last.
struct DecodedPages {
    /// The offset in the decoded block of each page, with its bytes.
    pages: VecDeque<(u64, Vec<u8>)>,
    /// How many pages are kept at most: as many bytes as the dictionary,
    /// which the decoder uses in memory already.
    kept: usize,
}

impl<P: Read + Seek + 'static> ImageReader<P> {
    fn open(
        parts: Vec<P>,
        image: &ImageInBlock<'_>,
        start: StreamPosition,
    ) -> Result<Self, ArchiveError> {
        let mut parts = JoinedParts::new(parts).map_err(read_failure)?;
        let runs = match image.coders.decoding() {
            BlockDecoding::Lzma2Resets => Runs::Listed(find_runs(
                &mut parts,
                start,
                image.packed.end,
                image.unpacked.end,
                dictionary_len(image.coders),
            )?),
            BlockDecoding::EveryByte => Runs::EveryByte {
                block_start: image.packed.start,
            },
            BlockDecoding::BlockStartOnly => Runs::Listed(vec![start]),
        };
        Ok(Self::on_runs(parts, image, runs))
    }

    fn on_runs(parts: JoinedParts<P>, image: &ImageInBlock<'_>, runs: Runs) -> Self {
        Self {
            image: image.unpacked.clone(),
            runs,
            block_end: image.packed.end,
            coders: image.coders.clone(),
            parts: Rc::new(RefCell::new(BufReader::with_capacity(
                READ_PIECE_LEN,
                parts,
            ))),
            decoder: None,
            pages: DecodedPages {
                pages: VecDeque::new(),
                kept: dictionary_len(image.coders) / READ_PIECE_LEN,
            },
        }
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
        assert!(
            self.image.start + offset + buf.len() as u64 <= self.image.end,
            "a read reaches past the end of its image"
        );
        let mut filled = 0;
        while filled < buf.len() {
            let in_image = offset + filled as u64;
            let page_start = in_image - in_image % READ_PIECE_LEN as u64;
            let page = self.page(self.image.start + page_start)?;
            let from = clamp_len(in_image - page_start, usize::MAX);
            let len = (page.len() - from).min(buf.len() - filled);
            buf[filled..filled + len].copy_from_slice(&page[from..from + len]);
            filled += len;
        }
        Ok(())
    }

    /// The page of the image from the offset `start` in the decoded block.
    fn page(&mut self, start: u64) -> Result<&[u8], ArchiveError> {
        if let Some(page) = self.pages.take(start) {
            return Ok(self.pages.keep(page));
        }
        let len = (self.image.end - start).min(READ_PIECE_LEN as u64);
        let mut bytes = vec![0; clamp_len(len, usize::MAX)];
        self.decode_at(start, &mut bytes)?;
        Ok(self.pages.keep((start, bytes)))
    }

    /// Fill `buf` with the decoded bytes from the offset `at` in the block.
    fn decode_at(&mut self, at: u64, buf: &mut [u8]) -> Result<(), ArchiveError> {
        let run = self.runs.last_at_or_before(at);
        let mut decoder = match self.decoder.take() {
            Some(decoder) if decoder.recent_start() <= at && run.unpacked <= decoder.at => decoder,
            _ => self.start_run(run)?,
        };
        decoder.read_at(at, buf)?;
        self.decoder = Some(decoder);
        Ok(())
    }

    fn start_run(&mut self, run: StreamPosition) -> Result<RunDecoder, ArchiveError> {
        let _at_run: u64 = self
            .parts
            .borrow_mut()
            .seek(SeekFrom::Start(run.packed))
            .map_err(read_failure)?;
        let packed = SharedParts(Rc::clone(&self.parts)).take(self.block_end - run.packed);
        Ok(RunDecoder {
            stream: self.coders.decoder(packed).map_err(read_failure)?,
            recent: VecDeque::new(),
            kept: dictionary_len(&self.coders),
            at: run.unpacked,
        })
    }
}

impl DecodedPages {
    /// The page from the offset `start` in the decoded block, taken out of
    /// the kept pages.
    fn take(&mut self, start: u64) -> Option<(u64, Vec<u8>)> {
        let index = self
            .pages
            .iter()
            .position(|(page_start, _)| *page_start == start)?;
        self.pages.remove(index)
    }

    /// Keep `page` as the most recently read one, in place of the least
    /// recently read ones beyond those kept, and return its bytes.
    fn keep(&mut self, page: (u64, Vec<u8>)) -> &[u8] {
        while self.pages.len() >= self.kept.max(1) {
            drop(self.pages.pop_front());
        }
        self.pages.push_back(page);
        &self.pages[self.pages.len() - 1].1
    }
}

/// The parts of an image reader, read by the decoder of a run.
struct SharedParts<P>(Rc<RefCell<BufReader<JoinedParts<P>>>>);

impl<P: Read + Seek> Read for SharedParts<P> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.borrow_mut().read(buf)
    }
}

/// The runs from the decoder start up to the end of an image.
enum Runs {
    /// The start of every run, in their order.
    Listed(Vec<StreamPosition>),
    /// A run at every byte of an uncompressed block that starts at
    /// `block_start` in the archive.
    EveryByte { block_start: u64 },
}

impl Runs {
    /// The start of the last run at or before the offset `at` in the decoded
    /// block.
    fn last_at_or_before(&self, at: u64) -> StreamPosition {
        match self {
            Self::Listed(runs) => runs[runs.partition_point(|run| run.unpacked <= at) - 1],
            Self::EveryByte { block_start } => StreamPosition {
                packed: block_start + at,
                unpacked: at,
            },
        }
    }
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

/// The start of every run of the LZMA2 stream of a block that ends at
/// `block_end`, from `start` up to the chunk that contains the unpacked
/// offset `image_end`: `start`, and each later chunk that resets the
/// dictionary. The walk reads the stream forward in pieces as long as the
/// dictionary, which the decoder of the block holds in memory already, so
/// its reads of the parts grow with the bytes it covers, not with the number
/// of chunks.
fn find_runs<P: Read + Seek>(
    parts: &mut JoinedParts<P>,
    start: StreamPosition,
    block_end: u64,
    image_end: u64,
    dictionary_len: usize,
) -> Result<Vec<StreamPosition>, ArchiveError> {
    let piece_len = clamp_len(block_end - start.packed, dictionary_len);
    let mut stream = BufReader::with_capacity(piece_len, parts);
    let _at_start: u64 = stream
        .seek(SeekFrom::Start(start.packed))
        .map_err(read_failure)?;
    let mut runs = vec![start];
    let mut at = start.after(read_chunk(&mut stream, start.packed, block_end)?);
    while at.unpacked < image_end {
        let chunk = read_chunk(&mut stream, at.packed, block_end)?;
        if chunk.resets_dictionary {
            runs.push(at);
        }
        at = at.after(chunk);
    }
    Ok(runs)
}

/// The chunk whose header starts at `packed`, where `stream` stands, in a
/// block that ends at `block_end`. Leaves `stream` at the end of the chunk.
fn read_chunk<R: Read + Seek>(
    stream: &mut BufReader<R>,
    packed: u64,
    block_end: u64,
) -> Result<Chunk, ArchiveError> {
    let mut header = [0; HEADER_LEN_MAX];
    let header = &mut header[..clamp_len(block_end.saturating_sub(packed), HEADER_LEN_MAX)];
    stream.read_exact(header).map_err(read_failure)?;
    let chunk = match read_chunk_start(header) {
        ChunkStart::Chunk(chunk) => chunk,
        ChunkStart::End | ChunkStart::Incomplete | ChunkStart::Invalid => {
            return Err(ArchiveError::ChunkHeader { offset: packed });
        }
    };
    let after_header = chunk
        .span
        .checked_signed_diff(header.len() as u64)
        .expect("a chunk spans less than 2^63 bytes");
    stream.seek_relative(after_header).map_err(read_failure)?;
    Ok(chunk)
}

/// The decoder of a run, from its start on.
struct RunDecoder {
    stream: Box<dyn Read>,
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
    fn read_at(&mut self, at: u64, buf: &mut [u8]) -> Result<(), ArchiveError> {
        let end = at + buf.len() as u64;
        let mut decoded = vec![0; clamp_len(end.saturating_sub(self.at), READ_PIECE_LEN)];
        while self.at < end {
            let piece_len = clamp_len(end - self.at, decoded.len());
            let piece = &mut decoded[..piece_len];
            self.stream.read_exact(piece).map_err(read_failure)?;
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
}

/// The bytes of the dictionary of the decoder of a block with `coders`.
fn dictionary_len(coders: &BlockCoders) -> usize {
    clamp_len(coders.dictionary_len().into(), usize::MAX)
}

/// `len`, or `limit` when that is shorter.
fn clamp_len(len: u64, limit: usize) -> usize {
    usize::try_from(len).map_or(limit, |len| len.min(limit))
}
