// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The commits of git sources, fetched into bare repositories of the cache. A commit is fetched
//! without its file contents, and the contents of the files read are fetched at once before they
//! are read. Git checks every object against its id.

use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{self, Path, PathBuf};

use crate::cache::Cache;
use crate::command::ProgramRun;
use crate::error::{CommandError, FetchError};
use crate::progress::Step;

const GIT: &str = "git";

/// The first line of a Git LFS pointer file
/// (<https://github.com/git-lfs/git-lfs/blob/main/docs/spec.md>, "The pointer", checked
/// 2026-11-16).
const LFS_POINTER_START: &[u8] = b"version https://git-lfs.github.com/spec/v1\n";

/// The file of a commit with the settings of Git LFS, such as the address of its server. Git LFS
/// reads it only from `HEAD` of a bare repository
/// (<https://github.com/git-lfs/git-lfs/blob/main/docs/man/git-lfs-config.adoc>, start of
/// "DESCRIPTION", checked 2026-11-16), and a cache repository has several commits of its source.
const LFS_CONFIG_FILE: &str = ".lfsconfig";

/// The remote of a cache repository, the repository of the source.
const REMOTE: &str = "origin";

/// What a tree entry of a commit is (git ls-tree, "the mode of the object").
#[derive(Clone, Copy)]
pub(crate) enum EntryMode {
    File,
    Executable,
    Symlink,
}

impl EntryMode {
    /// The mode of an entry with contents, `None` for a directory or a submodule.
    fn of(mode: &[u8]) -> Option<Self> {
        match mode {
            b"100644" => Some(Self::File),
            b"100755" => Some(Self::Executable),
            b"120000" => Some(Self::Symlink),
            _ => None,
        }
    }
}

/// A file of a commit.
pub(crate) struct TreeEntry {
    pub(crate) mode: EntryMode,
    pub(crate) object: String,
    pub(crate) path: PathBuf,
}

/// The cache repository of one git source, at a commit fetched into it.
pub(crate) struct GitCommit {
    repository: PathBuf,
    commit: String,
    /// The settings of the `.lfsconfig` file of the commit, each `<key>=<value>` as `git -c`
    /// expects it, read with the first file in Git LFS.
    lfs_settings: OnceCell<Vec<OsString>>,
}

impl GitCommit {
    /// The commit `commit` of the repository at `url`, fetched into the cache unless it is there.
    /// The progress of git shows on `step`.
    pub(crate) fn fetch(
        cache: &Cache,
        url: &str,
        commit: &str,
        step: &Step,
    ) -> Result<Self, FetchError> {
        let repository = cache.git_repository(url)?;
        let found = Self {
            repository,
            commit: commit.to_owned(),
            lfs_settings: OnceCell::new(),
        };
        if !found.repository.join("HEAD").exists() {
            fs::create_dir_all(&found.repository).map_err(|source| FetchError::Cache {
                path: found.repository.clone(),
                source,
            })?;
            found.git().args(["init", "--quiet", "--bare"]).run()?;
            found.git().args(["remote", "add", REMOTE, url]).run()?;
            found
                .git()
                .args(["config", "remote.origin.promisor", "true"])
                .run()?;
            found
                .git()
                .args(["config", "remote.origin.partialclonefilter", "blob:none"])
                .run()?;
        }
        let present = found
            .git()
            // A missing commit is fetched below with its trees, not object by object.
            .env("GIT_NO_LAZY_FETCH", "1")
            .args(["cat-file", "-e", commit])
            .answer()?;
        if !present {
            found
                .git()
                .args([
                    "fetch",
                    "--progress",
                    "--no-tags",
                    "--depth=1",
                    "--filter=blob:none",
                    REMOTE,
                ])
                .arg(commit)
                .run_showing_progress(step)?;
        }
        Ok(found)
    }

    /// Every file of the commit, by its path.
    pub(crate) fn files(&self) -> Result<Vec<TreeEntry>, CommandError> {
        let listing = self
            .git()
            .args(["ls-tree", "-r", "-z", "--full-tree"])
            .arg(&self.commit)
            .stdout()?;
        // Each entry is "<mode> SP <type> SP <object> TAB <path>" ended by NUL (git ls-tree,
        // "Output Format").
        Ok(listing
            .split(|&byte| byte == 0)
            .filter_map(|entry| {
                let (fields, path) = entry.split_at(entry.iter().position(|&byte| byte == b'\t')?);
                let mut fields = fields.split(|&byte| byte == b' ');
                let mode = EntryMode::of(fields.next()?)?;
                let object = String::from_utf8(fields.nth(1)?.to_vec()).ok()?;
                let path = PathBuf::from(OsStr::from_bytes(&path[1..]));
                Some(TreeEntry { mode, object, path })
            })
            .collect())
    }

    /// Fetch the contents of `entries` that the cache does not have, in one request. The progress
    /// of git shows on `step`.
    pub(crate) fn fetch_contents<'a>(
        &self,
        entries: impl IntoIterator<Item = &'a TreeEntry>,
        step: &Step,
    ) -> Result<(), CommandError> {
        let listing = self
            .git()
            .args(["rev-list", "--objects", "--missing=print"])
            .arg(&self.commit)
            .stdout()?;
        let missing: BTreeSet<&[u8]> = listing
            .split(|&byte| byte == b'\n')
            .filter_map(|line| line.strip_prefix(b"?"))
            .collect();
        let wanted: BTreeSet<&str> = entries
            .into_iter()
            .map(|entry| entry.object.as_str())
            .filter(|object| missing.contains(object.as_bytes()))
            .collect();
        if wanted.is_empty() {
            return Ok(());
        }
        self.git()
            .args([
                "fetch",
                "--progress",
                "--no-tags",
                "--no-write-fetch-head",
                "--filter=blob:none",
            ])
            .arg(REMOTE)
            .args(wanted)
            .run_showing_progress(step)
    }

    /// The id that each of `files` of the tree would have as an object of the repository, in
    /// order, computed from the file as it is. Git reads each path as one line, so no path may
    /// contain a newline.
    pub(crate) fn object_ids(&self, files: &[PathBuf]) -> Result<Vec<String>, FetchError> {
        let mut paths = Vec::new();
        for file in files {
            // Git runs in the repository, so it reads a relative path from there.
            let absolute = path::absolute(file).map_err(|source| FetchError::Tree {
                path: file.clone(),
                source,
            })?;
            paths.extend_from_slice(absolute.as_os_str().as_bytes());
            paths.push(b'\n');
        }
        let ids = self
            .git()
            .args(["hash-object", "--no-filters", "--stdin-paths"])
            .stdout_with_input(&paths)?;
        Ok(String::from_utf8_lossy(&ids)
            .lines()
            .map(str::to_owned)
            .collect())
    }

    /// The contents of `entry`. Where the commit contains the Git LFS pointer of the file, the
    /// contents are the LFS object, which Git LFS fetches into the cache repository and checks
    /// against the pointer.
    pub(crate) fn read(&self, entry: &TreeEntry) -> Result<Vec<u8>, CommandError> {
        let contents = self
            .git()
            .args(["cat-file", "blob"])
            .arg(&entry.object)
            .stdout()?;
        if !contents.starts_with(LFS_POINTER_START) {
            return Ok(contents);
        }
        self.git()
            .args(
                self.lfs_settings()?
                    .iter()
                    .flat_map(|setting| [OsStr::new("-c"), setting.as_os_str()]),
            )
            .args(["lfs", "smudge", "--"])
            .arg(&entry.path)
            .stdout_with_input(&contents)
    }

    fn lfs_settings(&self) -> Result<&[OsString], CommandError> {
        if let Some(settings) = self.lfs_settings.get() {
            return Ok(settings);
        }
        let settings = self.read_lfs_settings()?;
        Ok(self.lfs_settings.get_or_init(|| settings))
    }

    /// The settings of the `.lfsconfig` file of the commit, none for a commit without one.
    fn read_lfs_settings(&self) -> Result<Vec<OsString>, CommandError> {
        let listed = self
            .git()
            .args(["ls-tree", "--name-only"])
            .arg(&self.commit)
            .args(["--", LFS_CONFIG_FILE])
            .stdout()?;
        if listed.is_empty() {
            return Ok(Vec::new());
        }
        let settings = self
            .git()
            .args(["config", "--list", "--null", "--blob"])
            .arg(format!("{}:{LFS_CONFIG_FILE}", self.commit))
            .stdout()?;
        // Each setting is "<key> LF <value>", or "<key>" alone for a key without a value, ended
        // by NUL (git config, "--null").
        Ok(settings
            .split(|&byte| byte == 0)
            .filter(|setting| !setting.is_empty())
            .map(|setting| {
                let assignment = match setting.iter().position(|&byte| byte == b'\n') {
                    Some(end) => [&setting[..end], b"=", &setting[end + 1..]].concat(),
                    None => setting.to_vec(),
                };
                OsStr::from_bytes(&assignment).to_owned()
            })
            .collect())
    }

    fn git(&self) -> ProgramRun {
        ProgramRun::new(GIT).arg("-C").arg(&self.repository)
    }
}

/// The files of the tree that the git checkout around `dir` tracks, relative to `dir`.
pub(crate) fn tracked_files(dir: &Path) -> Result<BTreeSet<PathBuf>, CommandError> {
    let listing = ProgramRun::new(GIT)
        .arg("-C")
        .arg(dir)
        .args(["ls-files", "-z"])
        .stdout()?;
    Ok(listing
        .split(|&byte| byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(OsStr::from_bytes(path)))
        .collect())
}
