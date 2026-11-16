// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! Files in the partition images of a 7z archive split into parts, such as the firmware
//! releases of a phone. Each part is downloaded into the cache and checked against its declared
//! SHA-256. 7-Zip unpacks the image of a partition, and the filesystem tools of the devshell read
//! the files out of it.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::cache::{Cache, UnpackingDirectory};
use crate::command::ProgramRun;
use crate::declarations::ArchivePart;
use crate::digest::Sha256Digest;
use crate::error::FetchError;
use crate::progress::Step;

const SEVEN_ZIP: &str = "7zz";
const BLKID: &str = "blkid";
const DUMP_EROFS: &str = "dump.erofs";
const DEBUGFS: &str = "debugfs";

/// The partition whose image is the root of the phone, so a path in it is the path on the phone.
/// Every other image is mounted at `/<partition>`.
const ROOT_PARTITION: &str = "system";

/// The name that 7-Zip finds the parts of a split archive by: `<name>.7z.001`, `.002` and on.
const VOLUME_STEM: &str = "archive.7z";

/// An image archive whose parts are in the cache.
pub(crate) struct ImageArchive {
    unpacking: UnpackingDirectory,
    first_volume: PathBuf,
}

impl ImageArchive {
    /// Download the parts of the archive of the source `source` that the cache does not have. An
    /// archive has at least one part.
    pub(crate) fn fetch(
        cache: &Cache,
        source: &str,
        parts: &[ArchivePart],
    ) -> Result<Self, FetchError> {
        let unpacking = cache.unpacking_directory()?;
        for (index, part) in parts.iter().enumerate() {
            let cached = cache.download(part.sha256)?;
            if !cached.exists() {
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
            }
            let volume = unpacking
                .path
                .join(format!("{VOLUME_STEM}.{:03}", index + 1));
            symlink(&cached, &volume).map_err(|source| FetchError::Cache {
                path: volume.clone(),
                source,
            })?;
        }
        Ok(Self {
            first_volume: unpacking.path.join(format!("{VOLUME_STEM}.001")),
            unpacking,
        })
    }

    /// The image of `partition`, unpacked from the archive.
    pub(crate) fn unpack_image(&self, partition: &str) -> Result<PartitionImage, FetchError> {
        let name = format!("{partition}.img");
        let unpacking = Step::of_unknown_amount(format!("Unpacking {name}"));
        // 7-Zip writes its progress to the standard error with -bsp2.
        ProgramRun::new(SEVEN_ZIP)
            .args(["e", "-y", "-bso0", "-bsp2"])
            .arg(format!("-o{}", self.unpacking.path.display()))
            .arg(&self.first_volume)
            .arg(&name)
            .run_showing_progress(&unpacking)?;
        unpacking.finish(format!("Unpacked {name}"));
        let path = self.unpacking.path.join(name);
        let filesystem = ProgramRun::new(BLKID)
            .args(["-o", "value", "-s", "TYPE"])
            .arg(&path)
            .stdout()?;
        let filesystem = match filesystem.trim_ascii() {
            b"erofs" => Filesystem::Erofs,
            b"ext4" => Filesystem::Ext4,
            _ => {
                return Err(FetchError::UnknownFilesystem {
                    partition: partition.to_owned(),
                });
            }
        };
        Ok(PartitionImage { path, filesystem })
    }
}

/// The partition and the path in its image of `device_path`, a path on the phone without a
/// leading `/`, as the stock firmware lays out its files.
pub(crate) fn image_location(device_path: &str) -> (&str, &str) {
    let (partition, rest) = device_path.split_once('/').unwrap_or((device_path, ""));
    if partition == ROOT_PARTITION {
        (partition, device_path)
    } else {
        (partition, rest)
    }
}

enum Filesystem {
    Erofs,
    Ext4,
}

/// The unpacked image of a partition, removed when it is dropped.
pub(crate) struct PartitionImage {
    path: PathBuf,
    filesystem: Filesystem,
}

impl PartitionImage {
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
        Ok(run.arg(&self.path).stdout()?)
    }
}

impl Drop for PartitionImage {
    fn drop(&mut self) {
        // The directory of the unpacked files is removed at the end of the run anyway.
        let _left_for_the_directory = fs::remove_file(&self.path);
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
