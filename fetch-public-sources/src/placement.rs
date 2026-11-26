// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! Writing the files of the public sources into the tree. A file that the checkout of its
//! directory tracks is ours and stays as it is, so a full repository placed in the tree by hand
//! is used as it is. A file found in place before the fetch is not fetched, and a file whose
//! bytes are already in place is not written again, so a build does not see it as changed.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};

use byte_delta::DeltaPieces;

use crate::cache::Cache;
use crate::declarations::{Declarations, DeclaredFile, DefaultSource, SourceLocation};
use crate::digest::Sha256Digest;
use crate::error::FetchError;
use crate::fixups::make_fixups;
use crate::git::{EntryMode, GitCommit, TreeEntry, tracked_files};
use crate::progress::{FileCount, Step};
use crate::public_copies::fetch_public_copies;

/// The files that the checkouts of the tree track, read once per directory.
#[derive(Default)]
pub(crate) struct TrackedFiles(BTreeMap<PathBuf, BTreeSet<PathBuf>>);

impl TrackedFiles {
    /// The tracked files below `dir`, relative to it.
    fn below(&mut self, dir: &Path) -> Result<&BTreeSet<PathBuf>, FetchError> {
        if !self.0.contains_key(dir) {
            let _first_read = self.0.insert(dir.to_owned(), tracked_files(dir)?);
        }
        Ok(&self.0[dir])
    }

    fn contains(&mut self, file: &Path) -> Result<bool, FetchError> {
        // A file in a directory that does not exist yet is in no checkout.
        let (Some(dir), Some(name)) = (file.parent().filter(|dir| dir.is_dir()), file.file_name())
        else {
            return Ok(false);
        };
        Ok(self.below(dir)?.contains(Path::new(name)))
    }
}

/// Place the public copy of every declared file that the tree does not track, with the fixups that
/// its declaration lists made on it and our edit applied where the declaration names a delta file.
pub(crate) fn place_declared_files(
    cache: &Cache,
    declarations: &Declarations,
    tracked: &mut TrackedFiles,
) -> Result<(), FetchError> {
    let mut to_place = Vec::new();
    let mut in_place = 0;
    for file in declarations.files.values() {
        if tracked.contains(&file.tree)? {
            continue;
        }
        if is_unchanged_copy_in_place(file)? {
            in_place += 1;
        } else {
            to_place.push(file);
        }
    }
    let copies = fetch_public_copies(cache, declarations, to_place)?;
    let total = copies.len();
    let placing = Step::of_items("Placing the declared files", total);
    let mut written = 0;
    for (file, copy) in copies {
        placing.show_detail(file.tree.display().to_string());
        let fixed = make_fixups(file, copy)?;
        let bytes = match &file.delta {
            Some(delta) => read_delta(delta)?
                .apply(&fixed)
                .map_err(|fault| FetchError::Delta {
                    delta: delta.clone(),
                    fault,
                })?,
            None => fixed,
        };
        if write_file(&file.tree, &bytes, EntryMode::File)? {
            written += 1;
        }
        placing.count_item();
    }
    placing.finish(format!(
        "Found {} in place, placed {total}, {written} of them new or changed",
        FileCount::declared(in_place)
    ));
    Ok(())
}

/// Whether `file` is in the tree as its unchanged public copy, found by its declared SHA-256
/// without fetching the copy. A file with fixups or a delta has other bytes than its public
/// copy, so only that copy tells whether the file is in place.
fn is_unchanged_copy_in_place(file: &DeclaredFile) -> Result<bool, FetchError> {
    let Some(sha256) = file.sha256.filter(|_| file.is_unchanged_copy()) else {
        return Ok(false);
    };
    if !is_file_of_mode(&file.tree, EntryMode::File) {
        return Ok(false);
    }
    let found = Sha256Digest::of_file(&file.tree).map_err(|source| FetchError::Tree {
        path: file.tree.clone(),
        source,
    })?;
    Ok(found == sha256)
}

/// Write the delta file of every declared file with one: our edit that makes the file in the
/// tree from its public copy with the declared fixups made on it.
pub(crate) fn write_deltas(cache: &Cache, declarations: &Declarations) -> Result<(), FetchError> {
    let edited = declarations
        .files
        .values()
        .filter(|file| file.delta.is_some());
    let copies = fetch_public_copies(cache, declarations, edited)?;
    let total = copies.len();
    let writing = Step::of_items("Writing the deltas", total);
    let mut written = 0;
    for (file, copy) in copies {
        let Some(delta) = &file.delta else { continue };
        writing.show_detail(delta.display().to_string());
        let ours = fs::read(&file.tree).map_err(|source| FetchError::Tree {
            path: file.tree.clone(),
            source,
        })?;
        let json = DeltaPieces::between(&make_fixups(file, copy)?, &ours)
            .and_then(|pieces| pieces.to_json())
            .map_err(|source| FetchError::DeltaFile {
                delta: delta.clone(),
                source,
            })?;
        if write_file(delta, &json, EntryMode::File)? {
            writing.print_above(&format!("Wrote {}", delta.display()));
            written += 1;
        }
        writing.count_item();
    }
    writing.finish(format!(
        "Checked {total} deltas, {written} of them new or changed"
    ));
    Ok(())
}

/// Place every file of the default source of `package` that the source covers at its path in the
/// package, except the files that the checkout tracks, the files whose own declaration names their
/// public copy, and the files of the repository of the source, such as `.gitattributes`, whose
/// names start with a dot.
pub(crate) fn place_package_files(
    cache: &Cache,
    declarations: &Declarations,
    package: &DefaultSource,
    tracked: &mut TrackedFiles,
) -> Result<(), FetchError> {
    let Some(SourceLocation::Git { url, commit }) = declarations.sources.get(&package.source)
    else {
        return Err(match declarations.sources.get(&package.source) {
            None => FetchError::UnknownSource {
                file: package.dir.clone(),
                source: package.source.clone(),
            },
            Some(_) => FetchError::DefaultSourceNotGit {
                dir: package.dir.clone(),
                source: package.source.clone(),
            },
        });
    };
    let fetching = Step::of_unknown_amount(format!("Fetching {}", package.source));
    let commit = GitCommit::fetch(cache, url, commit, &fetching)?;
    let ours = tracked.below(&package.dir)?;
    let package_files: Vec<TreeEntry> = commit
        .files()?
        .into_iter()
        .filter(|entry| {
            package.coverage.covers(&entry.path)
                && !is_repository_file(&entry.path)
                && !ours.contains(&entry.path)
                && !declarations
                    .files
                    .contains_key(&package.dir.join(&entry.path))
        })
        .collect();
    let total = package_files.len();
    let placed = without_files_in_place(&commit, &package.dir, package_files)?;
    commit.fetch_contents(&placed, &fetching)?;
    fetching.finish(format!(
        "Found {} of {} of {} in place in {}, fetched {}",
        total - placed.len(),
        FileCount::of(total),
        package.source,
        package.dir.display(),
        placed.len()
    ));
    let placing = Step::of_items(
        format!("Placing {} in {}", package.source, package.dir.display()),
        placed.len(),
    );
    let mut written = 0;
    for entry in &placed {
        placing.show_detail(entry.path.display().to_string());
        if write_file(
            &package.dir.join(&entry.path),
            &commit.read(entry)?,
            entry.mode,
        )? {
            written += 1;
        }
        placing.count_item();
    }
    placing.finish(format!(
        "Placed {} of {} in {}, {written} of them new or changed",
        FileCount::of(placed.len()),
        package.source,
        package.dir.display()
    ));
    Ok(())
}

/// The entries of `commit` among `entries` whose file below `dir` does not have their mode and
/// contents yet, found without fetching any contents: git computes the object id of each file
/// in place.
fn without_files_in_place(
    commit: &GitCommit,
    dir: &Path,
    entries: Vec<TreeEntry>,
) -> Result<Vec<TreeEntry>, FetchError> {
    // Git reads each path as one line, so a file whose path has a newline is fetched.
    let (checked, unchecked): (Vec<TreeEntry>, Vec<TreeEntry>) =
        entries.into_iter().partition(|entry| {
            is_file_of_mode(&dir.join(&entry.path), entry.mode)
                && !entry.path.as_os_str().as_bytes().contains(&b'\n')
        });
    let files: Vec<PathBuf> = checked.iter().map(|entry| dir.join(&entry.path)).collect();
    let ids = commit.object_ids(&files)?;
    Ok(checked
        .into_iter()
        .zip(ids)
        .filter(|(entry, id)| entry.object != *id)
        .map(|(entry, _)| entry)
        .chain(unchecked)
        .collect())
}

/// Whether `path` is a file of the repository of a source, which starts with a dot.
fn is_repository_file(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(component, Component::Normal(name) if name.as_encoded_bytes().starts_with(b"."))
    })
}

fn read_delta(delta: &Path) -> Result<DeltaPieces, FetchError> {
    let bytes = fs::read(delta).map_err(|source| FetchError::Tree {
        path: delta.to_owned(),
        source,
    })?;
    DeltaPieces::from_json(&bytes).map_err(|source| FetchError::DeltaFile {
        delta: delta.to_owned(),
        source,
    })
}

/// Write `bytes` as the file at `path` of `mode`, unless the file has them already. Returns
/// whether the file was written.
fn write_file(path: &Path, bytes: &[u8], mode: EntryMode) -> Result<bool, FetchError> {
    let tree_error = |source| FetchError::Tree {
        path: path.to_owned(),
        source,
    };
    let in_place = match mode {
        EntryMode::Symlink => {
            fs::read_link(path).is_ok_and(|target| target.as_os_str().as_encoded_bytes() == bytes)
        }
        EntryMode::File | EntryMode::Executable => {
            is_file_of_mode(path, mode) && fs::read(path).is_ok_and(|found| found == bytes)
        }
    };
    if in_place {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(tree_error)?;
    }
    if fs::symlink_metadata(path).is_ok() {
        fs::remove_file(path).map_err(tree_error)?;
    }
    match mode {
        EntryMode::Symlink => {
            let target = OsStr::from_bytes(bytes);
            symlink(target, path).map_err(tree_error)?;
        }
        EntryMode::File | EntryMode::Executable => {
            fs::write(path, bytes).map_err(tree_error)?;
            let permissions = match mode {
                EntryMode::Executable => 0o755,
                EntryMode::File | EntryMode::Symlink => 0o644,
            };
            fs::set_permissions(path, fs::Permissions::from_mode(permissions))
                .map_err(tree_error)?;
        }
    }
    Ok(true)
}

/// Whether `path` is a regular file, executable where `mode` is. No file is of the mode of a
/// symlink.
fn is_file_of_mode(path: &Path, mode: EntryMode) -> bool {
    let executable = match mode {
        EntryMode::File => false,
        EntryMode::Executable => true,
        EntryMode::Symlink => return false,
    };
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && is_executable(&metadata) == executable)
}

fn is_executable(metadata: &fs::Metadata) -> bool {
    metadata.permissions().mode() & 0o111 != 0
}
