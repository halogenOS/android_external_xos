// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The public copies of the declared files, fetched from their public sources and checked
//! against their declarations.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::cache::Cache;
use crate::declarations::{Declarations, DeclaredFile, SourceLocation};
use crate::digest::Sha256Digest;
use crate::error::FetchError;
use crate::git::GitCommit;
use crate::image_archive::{ImageArchive, image_location};
use crate::progress::{FileCount, Step};

/// The public copy of each of `files`, fetched source by source.
pub(crate) fn fetch_public_copies<'a>(
    cache: &Cache,
    declarations: &Declarations,
    files: impl IntoIterator<Item = &'a DeclaredFile>,
) -> Result<Vec<(&'a DeclaredFile, Vec<u8>)>, FetchError> {
    let mut by_source: BTreeMap<&str, Vec<&DeclaredFile>> = BTreeMap::new();
    for file in files {
        by_source.entry(&file.source).or_default().push(file);
    }
    let mut copies = Vec::new();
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
        }
        copies.extend(fetched);
    }
    Ok(copies)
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
    let mut by_partition: BTreeMap<&str, Vec<&DeclaredFile>> = BTreeMap::new();
    for file in files {
        if file.sha256.is_none() {
            return Err(FetchError::NoDeclaredSha256 {
                file: file.tree.clone(),
            });
        }
        let (partition, _) = image_location(&file.path);
        by_partition.entry(partition).or_default().push(file);
    }
    let mut copies = Vec::new();
    for (partition, files) in by_partition {
        let image = archive.unpack_image(partition)?;
        let reading = Step::of_items(
            format!("Reading the files of {partition}.img of {source}"),
            files.len(),
        );
        for file in &files {
            let (_, path) = image_location(&file.path);
            reading.show_detail(path.to_owned());
            copies.push((*file, image.read(path)?));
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
