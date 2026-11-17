// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The public copies of the declared files, fetched from their public sources and checked
//! against their declarations.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::cache::Cache;
use crate::declarations::{Declarations, DeclaredFile, SourceLocation};
use crate::digest::Sha256Digest;
use crate::error::FetchError;
use crate::git::GitCommit;
use crate::image_archive::{ArchiveFile, ImageArchive};
use crate::progress::{FileCount, Step};

/// The public copy of each of `files`, read from the cache where it has the copy, and fetched
/// source by source elsewhere.
pub(crate) fn fetch_public_copies<'a>(
    cache: &Cache,
    declarations: &Declarations,
    files: impl IntoIterator<Item = &'a DeclaredFile>,
) -> Result<Vec<(&'a DeclaredFile, Vec<u8>)>, FetchError> {
    let mut copies = Vec::new();
    let mut by_source: BTreeMap<&str, Vec<&DeclaredFile>> = BTreeMap::new();
    for file in files {
        match read_kept_copy(cache, file)? {
            Some(copy) => copies.push((file, copy)),
            None => by_source.entry(&file.source).or_default().push(file),
        }
    }
    for (name, files) in by_source {
        let location = declarations
            .sources
            .get(name)
            .ok_or_else(|| FetchError::UnknownSource {
                file: files[0].tree.clone(),
                source: name.to_owned(),
            })?;
        let fetched = match location {
            SourceLocation::Git { url, commit } => {
                let fetching = Step::of_unknown_amount(format!("Fetching {name}"));
                let commit = GitCommit::fetch(cache, url, commit, &fetching)?;
                fetch_from_git(&commit, name, files, fetching)?
            }
            SourceLocation::ImageArchive { parts } => {
                fetch_from_images(&mut ImageArchive::fetch(cache, name, parts)?, name, files)?
            }
            SourceLocation::OtaPackage => {
                return Err(FetchError::OtaPackage {
                    file: files[0].tree.clone(),
                    source: name.to_owned(),
                });
            }
        };
        for (file, bytes) in &fetched {
            check_declared(file, bytes)?;
            keep_copy(cache, file, bytes)?;
        }
        copies.extend(fetched);
    }
    Ok(copies)
}

/// The file of the cache with the public copy of `file`, for a file that the tree has with
/// fixups or a delta and whose SHA-256 is declared. Only the public copy of such a file tells
/// whether the file in the tree is in place, so a later run reads the copy from the cache.
fn kept_copy_path(cache: &Cache, file: &DeclaredFile) -> Result<Option<PathBuf>, FetchError> {
    match file.sha256 {
        Some(sha256) if !file.is_unchanged_copy() => Ok(Some(cache.download(sha256)?)),
        _ => Ok(None),
    }
}

fn read_kept_copy(cache: &Cache, file: &DeclaredFile) -> Result<Option<Vec<u8>>, FetchError> {
    let Some(path) = kept_copy_path(cache, file)? else {
        return Ok(None);
    };
    match fs::read(&path) {
        Ok(copy) => Ok(Some(copy)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(FetchError::Cache { path, source }),
    }
}

/// Write `copy`, checked against the declaration of `file`, into the cache where the cache keeps
/// the copy of `file`. The copy gets its name only once it is whole, so a run that stops halfway
/// leaves no copy that a later run reads.
fn keep_copy(cache: &Cache, file: &DeclaredFile, copy: &[u8]) -> Result<(), FetchError> {
    let Some(path) = kept_copy_path(cache, file)? else {
        return Ok(());
    };
    let partial = path.with_extension("partial");
    let cache_error = |source| FetchError::Cache {
        path: partial.clone(),
        source,
    };
    fs::write(&partial, copy).map_err(cache_error)?;
    fs::rename(&partial, &path).map_err(cache_error)
}

/// The copies of `files` in `commit`, whose fetch shows on `fetching`.
fn fetch_from_git<'a>(
    commit: &GitCommit,
    source: &str,
    files: Vec<&'a DeclaredFile>,
    fetching: Step,
) -> Result<Vec<(&'a DeclaredFile, Vec<u8>)>, FetchError> {
    let mut entries: BTreeMap<PathBuf, _> = commit
        .files()?
        .into_iter()
        .map(|entry| (entry.path.clone(), entry))
        .collect();
    let found = files
        .into_iter()
        .map(|file| {
            let entry =
                entries
                    .remove(Path::new(&file.path))
                    .ok_or_else(|| FetchError::NotInSource {
                        source: source.to_owned(),
                        path: file.path.clone(),
                    })?;
            Ok((file, entry))
        })
        .collect::<Result<Vec<_>, FetchError>>()?;
    commit.fetch_contents(found.iter().map(|(_, entry)| entry), &fetching)?;
    fetching.finish(format!(
        "Fetched {} of {source}",
        FileCount::of(found.len())
    ));
    let reading = Step::of_items(format!("Reading the files of {source}"), found.len());
    let copies = found
        .into_iter()
        .map(|(file, entry)| {
            reading.show_detail(file.path.clone());
            let copy = commit.read(&entry)?;
            reading.count_item();
            Ok((file, copy))
        })
        .collect::<Result<Vec<_>, FetchError>>()?;
    reading.finish(format!("Read {} of {source}", FileCount::of(copies.len())));
    Ok(copies)
}

fn fetch_from_images<'a>(
    archive: &mut ImageArchive,
    source: &str,
    files: Vec<&'a DeclaredFile>,
) -> Result<Vec<(&'a DeclaredFile, Vec<u8>)>, FetchError> {
    let mut by_partition: BTreeMap<&str, Vec<(&DeclaredFile, ArchiveFile<'_>)>> = BTreeMap::new();
    for file in files {
        if file.sha256.is_none() {
            return Err(FetchError::NoDeclaredSha256 {
                file: file.tree.clone(),
            });
        }
        let archive_file = ArchiveFile::named_by(&file.path);
        by_partition
            .entry(archive_file.partition())
            .or_default()
            .push((file, archive_file));
    }
    let mut copies = Vec::new();
    for (partition, files) in by_partition {
        let image = archive.unpack_image(partition)?;
        let filesystem = files
            .iter()
            .any(|(_, archive_file)| matches!(archive_file, ArchiveFile::InImage { .. }))
            .then(|| image.filesystem())
            .transpose()?;
        let reading = Step::of_items(
            format!("Reading the files of {partition}.img of {source}"),
            files.len(),
        );
        for (file, archive_file) in &files {
            let copy = match archive_file {
                ArchiveFile::WholeImage { .. } => {
                    reading.show_detail(format!("{partition}.img"));
                    image.read()?
                }
                ArchiveFile::InImage { path, .. } => {
                    reading.show_detail((*path).to_owned());
                    filesystem
                        .as_ref()
                        .expect("the filesystem is read for every image with a file in it")
                        .read(path)?
                }
            };
            copies.push((*file, copy));
            reading.count_item();
        }
        reading.finish(format!(
            "Read {} of {partition}.img of {source}",
            FileCount::of(files.len())
        ));
    }
    Ok(copies)
}

/// Check the public copy `bytes` of `file` against the SHA-256 and the length declared for it.
fn check_declared(file: &DeclaredFile, bytes: &[u8]) -> Result<(), FetchError> {
    if let Some(listed) = file.sha256 {
        let found = Sha256Digest::of(bytes);
        if found != listed {
            return Err(FetchError::FileDiffers {
                file: file.tree.clone(),
                listed,
                found,
            });
        }
    }
    // `usize` is at most 64 bits wide, so the length always fits.
    let found = bytes.len() as u64;
    match file.size {
        Some(listed) if listed != found => Err(FetchError::SizeDiffers {
            file: file.tree.clone(),
            listed,
            found,
        }),
        _ => Ok(()),
    }
}
