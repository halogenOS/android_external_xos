// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! A part of an image archive in the cache: a whole part, checked against its declared SHA-256,
//! or the byte ranges of a part fetched by range requests. The cache has those ranges at their
//! offsets in a sparse file, and the list of them in a file beside it, so a later run fetches only
//! the bytes that the cache does not have. The SHA-256 of a part that the cache has only ranges of
//! cannot be checked. The CRC32 of each image and the SHA-256 of each file read from it are.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::iter;
use std::ops::{ControlFlow, Range};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use ureq::http::StatusCode;
use ureq::http::header::RANGE;

use crate::cache::Cache;
use crate::declarations::ArchivePart;
use crate::error::FetchError;
use crate::progress::Step;

/// The bytes that a fetch reads and hands on at once.
const PIECE_LEN: usize = 64 * 1024;

/// Hands on the bytes of a range in order, piece by piece, and returns how many bytes of each
/// piece are needed: all of them to go on, or `Break` with the bytes needed of the last piece.
pub(crate) type ArrivedPiece<'a> = dyn FnMut(&[u8]) -> Result<ControlFlow<usize>, FetchError> + 'a;

pub(crate) struct CachedPart {
    url: String,
    size: u64,
    /// The file of the bytes of the part in the cache.
    path: PathBuf,
    file: File,
    /// The ranges of the part that the cache has, in order, none touching another.
    present: Vec<Range<u64>>,
    /// The list of the ranges of a part fetched by range, appended to with each range fetched:
    /// the start and the end of each, as little-endian `u64`. A whole part has none.
    ranges_file: Option<(PathBuf, File)>,
}

impl CachedPart {
    /// The whole part at `path` in the cache.
    pub(crate) fn whole(path: &Path, part: &ArchivePart) -> Result<Self, FetchError> {
        Ok(Self {
            url: part.url.clone(),
            size: part.size,
            path: path.to_owned(),
            file: File::open(path).map_err(cache_error(path))?,
            present: iter::once(0..part.size).collect(),
            ranges_file: None,
        })
    }

    /// The ranges of `part` that the cache has, fetched by range requests.
    pub(crate) fn ranged(cache: &Cache, part: &ArchivePart) -> Result<Self, FetchError> {
        let (bytes_path, ranges_path) = cache.ranged_download(part.sha256)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&bytes_path)
            .map_err(cache_error(&bytes_path))?;
        let mut ranges_file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(&ranges_path)
            .map_err(cache_error(&ranges_path))?;
        let mut entries = Vec::new();
        let _read: usize = ranges_file
            .read_to_end(&mut entries)
            .map_err(cache_error(&ranges_path))?;
        if file.metadata().map_err(cache_error(&bytes_path))?.len() != part.size {
            // A file of bytes of another length is no file of this part, so both start empty.
            entries.clear();
            ranges_file.set_len(0).map_err(cache_error(&ranges_path))?;
            file.set_len(0)
                .and_then(|()| file.set_len(part.size))
                .map_err(cache_error(&bytes_path))?;
        }
        let mut cached = Self {
            url: part.url.clone(),
            size: part.size,
            path: bytes_path,
            file,
            present: Vec::new(),
            ranges_file: Some((ranges_path, ranges_file)),
        };
        let (numbers, _cut_short) = entries.as_chunks::<{ size_of::<u64>() }>();
        let (ranges, _end_missing) = numbers.as_chunks::<2>();
        for [start, end] in ranges {
            cached.add_present(u64::from_le_bytes(*start)..u64::from_le_bytes(*end));
        }
        // An entry cut short by a run that stopped while writing it is removed, so the entries
        // appended next start where an entry starts.
        if let Some((path, ranges_file)) = &cached.ranges_file {
            ranges_file
                .set_len(size_of_val(ranges) as u64)
                .map_err(cache_error(path))?;
        }
        Ok(cached)
    }

    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    /// Whether the cache has the whole part, checked against its declared SHA-256.
    pub(crate) fn is_whole(&self) -> bool {
        self.ranges_file.is_none()
    }

    /// The count of the bytes of `range` of the part that the cache does not have.
    pub(crate) fn missing(&self, range: &Range<u64>) -> u64 {
        let present: u64 = self
            .present
            .iter()
            .map(|present| {
                present
                    .end
                    .min(range.end)
                    .saturating_sub(present.start.max(range.start))
            })
            .sum();
        range.end - range.start - present
    }

    /// Hand the bytes of `range` of the part to `arrived` in order, fetching those that the cache
    /// does not have. The downloaded bytes count on `downloading`. Returns `Break` once `arrived`
    /// needs no more bytes.
    pub(crate) fn fetch(
        &mut self,
        range: Range<u64>,
        downloading: &Step,
        arrived: &mut ArrivedPiece<'_>,
    ) -> Result<ControlFlow<()>, FetchError> {
        let mut at = range.start;
        while at < range.end {
            let present = self.present.iter().find(|present| present.end > at);
            let flow = match present {
                Some(present) if present.start <= at => {
                    let end = present.end.min(range.end);
                    let flow = self.hand_on_cached(at..end, arrived)?;
                    at = end;
                    flow
                }
                next => {
                    let end = next.map_or(range.end, |present| present.start.min(range.end));
                    let flow = self.download(at..end, downloading, arrived)?;
                    at = end;
                    flow
                }
            };
            if flow.is_break() {
                return Ok(ControlFlow::Break(()));
            }
        }
        Ok(ControlFlow::Continue(()))
    }

    /// A reader of the whole part that fetches the bytes the cache does not have when it reads
    /// them, counting them on `downloading`.
    pub(crate) fn reader<'a>(&'a mut self, downloading: &'a Step) -> PartReader<'a> {
        PartReader {
            part: self,
            downloading,
            position: 0,
        }
    }

    fn hand_on_cached(
        &self,
        range: Range<u64>,
        arrived: &mut ArrivedPiece<'_>,
    ) -> Result<ControlFlow<()>, FetchError> {
        let mut piece = vec![0; PIECE_LEN];
        let mut at = range.start;
        while at < range.end {
            let len = usize::try_from(range.end - at).map_or(PIECE_LEN, |left| left.min(PIECE_LEN));
            self.file
                .read_exact_at(&mut piece[..len], at)
                .map_err(|source| self.cache_error(source))?;
            if arrived(&piece[..len])?.is_break() {
                return Ok(ControlFlow::Break(()));
            }
            at += len as u64;
        }
        Ok(ControlFlow::Continue(()))
    }

    /// Download `range` by a range request into the cache, handing each piece to `arrived`.
    fn download(
        &mut self,
        range: Range<u64>,
        downloading: &Step,
        arrived: &mut ArrivedPiece<'_>,
    ) -> Result<ControlFlow<()>, FetchError> {
        downloading.show_detail(self.url.clone());
        let response = ureq::get(&self.url)
            .header(RANGE, byte_range(&range))
            .call()
            .map_err(|source| self.download_error(source))?;
        if response.status() != StatusCode::PARTIAL_CONTENT {
            return Err(FetchError::RangeRefused {
                url: self.url.clone(),
                status: response.status().as_u16(),
            });
        }
        let mut body = downloading.count_bytes_of(
            response
                .into_body()
                .into_reader()
                .take(range.end - range.start),
        );
        let mut piece = vec![0; PIECE_LEN];
        let mut at = range.start;
        let flow = loop {
            let read = match body.read(&mut piece) {
                Ok(0) if at == range.end => break Ok(ControlFlow::Continue(())),
                Ok(0) => {
                    break Err(FetchError::RangeEndedEarly {
                        url: self.url.clone(),
                        range: range.clone(),
                        end: at,
                    });
                }
                Ok(read) => read,
                Err(source) => break Err(self.download_error(ureq::Error::Io(source))),
            };
            let (needed, ends) = match arrived(&piece[..read]) {
                Ok(ControlFlow::Continue(())) => (read, false),
                Ok(ControlFlow::Break(needed)) => (needed, true),
                Err(error) => break Err(error),
            };
            if let Err(source) = self.file.write_all_at(&piece[..needed], at) {
                break Err(self.cache_error(source));
            }
            at += needed as u64;
            if ends {
                break Ok(ControlFlow::Break(()));
            }
        };
        self.record(range.start..at)?;
        flow
    }

    /// Add `range` to the ranges that the cache has and to the list of them.
    fn record(&mut self, range: Range<u64>) -> Result<(), FetchError> {
        if range.is_empty() {
            return Ok(());
        }
        if let Some((path, ranges_file)) = &mut self.ranges_file {
            let entry = [range.start.to_le_bytes(), range.end.to_le_bytes()].concat();
            ranges_file.write_all(&entry).map_err(cache_error(path))?;
        }
        self.add_present(range);
        Ok(())
    }

    fn add_present(&mut self, range: Range<u64>) {
        let range = range.start..range.end.min(self.size);
        let mut merged = range.clone();
        self.present.retain(|present| {
            let touches = present.start <= range.end && range.start <= present.end;
            if touches {
                merged = merged.start.min(present.start)..merged.end.max(present.end);
            }
            !touches
        });
        let index = self
            .present
            .partition_point(|present| present.start < merged.start);
        self.present.insert(index, merged);
    }

    fn cache_error(&self, source: io::Error) -> FetchError {
        FetchError::Cache {
            path: self.path.clone(),
            source,
        }
    }

    fn download_error(&self, source: ureq::Error) -> FetchError {
        FetchError::Download {
            url: self.url.clone(),
            source: Box::new(source),
        }
    }
}

/// Whether the server at `url` answers a range request with the range.
pub(crate) fn answers_range_requests(url: &str) -> Result<bool, FetchError> {
    let response = ureq::get(url)
        .header(RANGE, byte_range(&(0..1)))
        .call()
        .map_err(|source| FetchError::Download {
            url: url.to_owned(),
            source: Box::new(source),
        })?;
    Ok(response.status() == StatusCode::PARTIAL_CONTENT)
}

/// A reader of a cached part, which fetches the bytes that the cache does not have.
pub(crate) struct PartReader<'a> {
    part: &'a mut CachedPart,
    downloading: &'a Step,
    position: u64,
}

impl Read for PartReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let end = self
            .part
            .size
            .min(self.position.saturating_add(buf.len() as u64));
        if self.position >= end {
            return Ok(0);
        }
        let range = self.position..end;
        let _all_handed_on = self
            .part
            .fetch(range.clone(), self.downloading, &mut |_| {
                Ok(ControlFlow::Continue(()))
            })
            .map_err(io::Error::other)?;
        let len = usize::try_from(range.end - range.start).map_err(io::Error::other)?;
        self.part.file.read_exact_at(&mut buf[..len], range.start)?;
        self.position = end;
        Ok(len)
    }
}

impl Seek for PartReader<'_> {
    fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
        let (base, delta) = match target {
            SeekFrom::Start(position) => (position, 0),
            SeekFrom::Current(delta) => (self.position, delta),
            SeekFrom::End(delta) => (self.part.size, delta),
        };
        self.position = base.checked_add_signed(delta).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek to a position before the start or past u64",
            )
        })?;
        Ok(self.position)
    }
}

/// The value of the `Range` header for `range`: RFC 9110, section 14.1.2,
/// <https://www.rfc-editor.org/rfc/rfc9110#section-14.1.2>, read on 2026-11-17.
fn byte_range(range: &Range<u64>) -> String {
    format!("bytes={}-{}", range.start, range.end - 1)
}

fn cache_error(path: &Path) -> impl Fn(io::Error) -> FetchError + '_ {
    move |source| FetchError::Cache {
        path: path.to_owned(),
        source,
    }
}
