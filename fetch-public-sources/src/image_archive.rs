// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! Files in the partition images of a 7z archive split into parts, such as the firmware
//! releases of a phone. Where the server answers range requests, the cache gets only the bytes of
//! the parts that the images need. Elsewhere each part is downloaded into the cache and checked
//! against its declared SHA-256. The image-archive crate unpacks the image of a partition, and the
//! filesystem tools of the devshell read the files out of it. A path of a partition name alone
//! names the whole image.

use std::borrow::Borrow;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::ops::{ControlFlow, Range};
use std::path::{Path, PathBuf};
use std::time::Instant;

use ::image_archive::{ArchiveError, Decoded, ImageRanges, PieceLen};
use indicatif::HumanBytes;
use sha2::{Digest, Sha256};

use crate::cache::{Cache, UnpackingDirectory};
use crate::cached_part::{ArrivedPiece, CachedPart, PartReader, answers_range_requests};
use crate::command::ProgramRun;
use crate::declarations::ArchivePart;
use crate::digest::Sha256Digest;
use crate::error::FetchError;
use crate::progress::Step;

const BLKID: &str = "blkid";
const DUMP_EROFS: &str = "dump.erofs";
const DEBUGFS: &str = "debugfs";

/// The partition whose image is the root of the phone, so a path in it is the path on the phone.
/// Every other image is mounted at `/<partition>`.
const ROOT_PARTITION: &str = "system";

/// An image archive whose parts are in the cache, whole or in the byte ranges fetched so far.
pub(crate) struct ImageArchive {
    source: String,
    unpacking: UnpackingDirectory,
    parts: Vec<CachedPart>,
    archive: ::image_archive::ImageArchive,
}

impl ImageArchive {
    /// The archive of the source `source`, of at least one part, opened from the cache. Where the
    /// server answers range requests, the cache gets only the header of the archive here, and
    /// each image fetches the bytes that it needs. Elsewhere every part that the cache does not
    /// have is downloaded whole.
    pub(crate) fn fetch(
        cache: &Cache,
        source: &str,
        parts: &[ArchivePart],
    ) -> Result<Self, FetchError> {
        let unpacking = cache.unpacking_directory()?;
        let cached_whole = parts
            .iter()
            .map(|part| Ok(Some(cache.download(part.sha256)?).filter(|path| path.exists())))
            .collect::<Result<Vec<_>, FetchError>>()?;
        let by_range = match parts.first() {
            Some(first) if cached_whole.contains(&None) => answers_range_requests(&first.url)?,
            _ => false,
        };
        let mut cached_parts = Vec::new();
        for (index, (part, whole)) in parts.iter().zip(cached_whole).enumerate() {
            cached_parts.push(match whole {
                Some(path) => CachedPart::whole(&path, part)?,
                None if by_range => CachedPart::ranged(cache, part)?,
                None => {
                    let cached = cache.download(part.sha256)?;
                    let downloading = Step::of_bytes(
                        format!(
                            "Downloading part {} of {} of {source}",
                            index + 1,
                            parts.len()
                        ),
                        part.size,
                    );
                    download_part(part, &cached, &downloading)?;
                    downloading.finish(format!(
                        "Downloaded part {} of {} of {source} and checked its SHA-256",
                        index + 1,
                        parts.len()
                    ));
                    CachedPart::whole(&cached, part)?
                }
            });
        }
        let reading = Step::of_unknown_amount(format!("Reading the header of {source}"));
        let archive = ::image_archive::ImageArchive::open(
            cached_parts
                .iter_mut()
                .map(|part| part.reader(&reading))
                .collect(),
        )
        .map_err(archive_error(source))?;
        reading.finish(format!("Read the header of {source}"));
        Ok(Self {
            source: source.to_owned(),
            unpacking,
            parts: cached_parts,
            archive,
        })
    }

    /// The image of `partition`, unpacked from the archive.
    pub(crate) fn unpack_image(&mut self, partition: &str) -> Result<UnpackedImage, FetchError> {
        let name = format!("{partition}.img");
        let path = self.unpacking.path.join(&name);
        if self.parts.iter().all(CachedPart::is_whole) {
            let unpacking = Step::of_unknown_amount(format!("Unpacking {name}"));
            self.extract(&path, &unpacking, |archive, parts, sink, progress| {
                archive.extract_image(parts, partition, sink, progress)
            })?;
            unpacking.finish(format!("Unpacked {name}"));
        } else {
            self.extract_from_ranges(partition, &name, &path)?;
        }
        Ok(UnpackedImage {
            partition: partition.to_owned(),
            path,
        })
    }

    /// Fetch the bytes of the archive that the image of `partition` needs, and write the image,
    /// named `name`, to `path`.
    fn extract_from_ranges(
        &mut self,
        partition: &str,
        name: &str,
        path: &Path,
    ) -> Result<(), FetchError> {
        let source = self.source.clone();
        let ranges = self
            .archive
            .image_ranges(partition)
            .map_err(archive_error(&source))?;
        match ranges {
            ImageRanges::FromBlockStart(mut walk) => {
                let range = walk.range();
                let downloading = Step::of_bytes(
                    format!("Downloading the bytes of {name} of {source}"),
                    range.end - range.start,
                );
                fetch_range(&mut self.parts, range, &downloading, &mut |piece| {
                    let taken = walk.take(piece).map_err(archive_error(&source))?;
                    Ok(if walk.is_complete() {
                        ControlFlow::Break(taken)
                    } else {
                        ControlFlow::Continue(())
                    })
                })?;
                downloading.finish(format!("Downloaded the bytes of {name} of {source}"));
                let unpacking = Step::of_unknown_amount(format!("Unpacking {name}"));
                self.extract(path, &unpacking, |archive, parts, sink, progress| {
                    archive.extract_image(parts, partition, sink, progress)
                })?;
                unpacking.finish(format!("Unpacked {name}"));
                Ok(())
            }
            ImageRanges::ToBlockEnd(mut search) => {
                let unpacking = Step::of_unknown_amount(format!(
                    "Unpacking {name} from the end of its block in {source}"
                ));
                let mut piece_len = PieceLen::default();
                let mut read = 0;
                loop {
                    let range = search
                        .next_piece(piece_len.get())
                        .map_err(archive_error(&source))?;
                    let missing = missing_bytes(&self.parts, &range);
                    let started = Instant::now();
                    let mut piece = Vec::new();
                    fetch_range(&mut self.parts, range.clone(), &unpacking, &mut |bytes| {
                        piece.extend_from_slice(bytes);
                        Ok(ControlFlow::Continue(()))
                    })?;
                    piece_len.follow_speed(missing, started.elapsed());
                    read += range.end - range.start;
                    unpacking.show_detail(format!("{} read backward", HumanBytes(read)));
                    for start in search.read_piece(piece) {
                        let decoded =
                            self.extract(path, &unpacking, |archive, parts, sink, progress| {
                                archive.extract_image_from(parts, &start, sink, progress)
                            });
                        match decoded {
                            // The search goes on before a start from which the image does not
                            // decode.
                            Err(FetchError::ImageArchive {
                                error: ArchiveError::ImageDiffers { .. } | ArchiveError::Data(_),
                                ..
                            }) => {}
                            decoded => {
                                unpacking.finish(format!(
                                    "Unpacked {name} from {} of its block",
                                    HumanBytes(read)
                                ));
                                return decoded;
                            }
                        }
                    }
                }
            }
        }
    }

    /// Write an image to `path` with `extraction`, which reads the parts and shows how far it has
    /// come on `step`.
    fn extract(
        &mut self,
        path: &Path,
        step: &Step,
        extraction: impl FnOnce(
            &::image_archive::ImageArchive,
            Vec<PartReader<'_>>,
            &mut dyn Write,
            &mut dyn FnMut(Decoded),
        ) -> Result<u64, ArchiveError>,
    ) -> Result<(), FetchError> {
        let mut shown_percent = None;
        let mut show_progress = |decoded: Decoded| {
            let percent = decoded.done * 100 / decoded.total.max(1);
            if shown_percent.replace(percent) != Some(percent) {
                step.show_detail(format!("{percent}% decoded"));
            }
        };
        let cache_error = |source| FetchError::Cache {
            path: path.to_owned(),
            source,
        };
        let mut image = BufWriter::new(File::create(path).map_err(cache_error)?);
        let parts = self
            .parts
            .iter_mut()
            .map(|part| part.reader(step))
            .collect();
        let _written: u64 = extraction(&self.archive, parts, &mut image, &mut show_progress)
            .map_err(archive_error(&self.source))?;
        image.flush().map_err(cache_error)
    }
}

/// Hand the bytes of `range` of the archive split into `parts` to `arrived` in order, fetching
/// those that the cache does not have, until `arrived` needs no more.
fn fetch_range(
    parts: &mut [CachedPart],
    range: Range<u64>,
    downloading: &Step,
    arrived: &mut ArrivedPiece<'_>,
) -> Result<(), FetchError> {
    for (part, in_part) in ranges_in_parts(parts, &range) {
        if part.fetch(in_part, downloading, arrived)?.is_break() {
            break;
        }
    }
    Ok(())
}

/// The count of the bytes of `range` of the archive split into `parts` that the cache does not
/// have.
fn missing_bytes(parts: &[CachedPart], range: &Range<u64>) -> u64 {
    ranges_in_parts(parts, range)
        .map(|(part, in_part)| part.missing(&in_part))
        .sum()
}

/// Each part of `parts` that `range` of the archive reaches into, in order, with the bytes of the
/// part in the range.
fn ranges_in_parts<P: Borrow<CachedPart>>(
    parts: impl IntoIterator<Item = P>,
    range: &Range<u64>,
) -> impl Iterator<Item = (P, Range<u64>)> {
    parts
        .into_iter()
        .scan(0, |part_start, part| {
            let start = *part_start;
            *part_start += part.borrow().size();
            Some((part, start))
        })
        .filter_map(move |(part, part_start)| {
            let start = range.start.max(part_start);
            let end = range.end.min(part_start + part.borrow().size());
            (start < end).then(|| (part, start - part_start..end - part_start))
        })
}

/// The failure of the image archive of the source `source`.
fn archive_error(source: &str) -> impl Fn(ArchiveError) -> FetchError + '_ {
    move |error| FetchError::ImageArchive {
        source: source.to_owned(),
        error,
    }
}

/// A file of an image archive, as a declaration names it by a path on the phone without a leading
/// `/`, or by a partition name alone for the whole image of the partition.
#[derive(Clone, Copy)]
pub(crate) enum ArchiveFile<'a> {
    WholeImage { partition: &'a str },
    InImage { partition: &'a str, path: &'a str },
}

impl<'a> ArchiveFile<'a> {
    /// The file that `path` of a declaration names, as the stock firmware lays out its files.
    pub(crate) fn named_by(path: &'a str) -> Self {
        match path.split_once('/') {
            None => Self::WholeImage { partition: path },
            Some((partition, _)) if partition == ROOT_PARTITION => {
                Self::InImage { partition, path }
            }
            Some((partition, path)) => Self::InImage { partition, path },
        }
    }

    pub(crate) fn partition(self) -> &'a str {
        match self {
            Self::WholeImage { partition } | Self::InImage { partition, .. } => partition,
        }
    }
}

enum Filesystem {
    Erofs,
    Ext4,
}

/// The unpacked image of a partition, removed when it is dropped.
pub(crate) struct UnpackedImage {
    partition: String,
    path: PathBuf,
}

impl UnpackedImage {
    /// The bytes of the whole image.
    pub(crate) fn read(&self) -> Result<Vec<u8>, FetchError> {
        fs::read(&self.path).map_err(|source| FetchError::Cache {
            path: self.path.clone(),
            source,
        })
    }

    /// The filesystem of the image, to read the files in it.
    pub(crate) fn filesystem(&self) -> Result<FilesystemImage<'_>, FetchError> {
        let filesystem = ProgramRun::new(BLKID)
            .args(["-o", "value", "-s", "TYPE"])
            .arg(&self.path)
            .stdout()?;
        let filesystem = match filesystem.trim_ascii() {
            b"erofs" => Filesystem::Erofs,
            b"ext4" => Filesystem::Ext4,
            _ => {
                return Err(FetchError::UnknownFilesystem {
                    partition: self.partition.clone(),
                });
            }
        };
        Ok(FilesystemImage {
            image: self,
            filesystem,
        })
    }
}

impl Drop for UnpackedImage {
    fn drop(&mut self) {
        // The directory of the unpacked files is removed at the end of the run anyway.
        let _left_for_the_directory = fs::remove_file(&self.path);
    }
}

/// An unpacked image whose filesystem is known.
pub(crate) struct FilesystemImage<'a> {
    image: &'a UnpackedImage,
    filesystem: Filesystem,
}

impl FilesystemImage<'_> {
    /// The contents of the file at `path` in the image. A path that the image does not have reads
    /// as no bytes, which the check against the declared SHA-256 of the file finds.
    pub(crate) fn read(&self, path: &str) -> Result<Vec<u8>, FetchError> {
        let absolute = format!("/{path}");
        let run = match self.filesystem {
            Filesystem::Erofs => ProgramRun::new(DUMP_EROFS)
                .arg("--cat")
                .arg(format!("--path={absolute}")),
            Filesystem::Ext4 => ProgramRun::new(DEBUGFS)
                .arg("-R")
                .arg(format!("cat {absolute}")),
        };
        Ok(run.arg(&self.image.path).stdout()?)
    }
}

/// Download `part` into `cached`, checking it against its declared SHA-256 first. The bytes
/// downloaded show on `downloading`.
fn download_part(part: &ArchivePart, cached: &Path, downloading: &Step) -> Result<(), FetchError> {
    downloading.show_detail(part.url.clone());
    let download_error = |source| FetchError::Download {
        url: part.url.clone(),
        source: Box::new(source),
    };
    let response = ureq::get(&part.url).call().map_err(download_error)?;
    let partial = cached.with_extension("partial");
    let cache_error = |source| FetchError::Cache {
        path: partial.clone(),
        source,
    };
    let mut file = File::create(&partial).map_err(cache_error)?;
    let mut hashing = HashingWriter {
        file: &mut file,
        hasher: Sha256::new(),
    };
    // A server that sends more than the declared size is cut off there. The part read up to that
    // point is then checked like any other download. The limit of ureq can not do this: it fails
    // on the end of a body of exactly the limit.
    let _written = io::copy(
        &mut downloading.count_bytes_of(response.into_body().into_reader().take(part.size)),
        &mut hashing,
    )
    .map_err(|source| download_error(ureq::Error::Io(source)))?;
    let found = Sha256Digest::from(hashing.hasher.finalize());
    if found != part.sha256 {
        let _removed = fs::remove_file(&partial);
        return Err(FetchError::PartDiffers {
            url: part.url.clone(),
            listed: part.sha256,
            found,
        });
    }
    fs::rename(&partial, cached).map_err(cache_error)
}

/// A writer into a file that hashes the bytes written.
struct HashingWriter<'a> {
    file: &'a mut File,
    hasher: Sha256,
}

impl Write for HashingWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.file.write(bytes)?;
        self.hasher.update(&bytes[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}
