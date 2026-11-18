// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The cache of downloads in the source tree, beside the files it is for: a file of an archive, or
//! the public copy of a file that the tree has with fixups or a delta, by its SHA-256, and a bare
//! repository for every git source. A new run fetches only what the cache does not have.

use std::env;
use std::fs;
use std::path::PathBuf;

use crate::digest::Sha256Digest;
use crate::error::FetchError;

/// The directory at the top of the tree that has the files no repository tracks.
const TREE_CACHE: &str = ".cache";

/// The directory below the tree cache that the tool uses.
const CACHE_NAME: &str = "fetch-public-sources";

/// The directory that repo keeps at the top of the tree it manages.
const REPO_DIRECTORY: &str = ".repo";

/// The file that makes Soong skip the directory it is in (build/soong/ui/build/finder.go,
/// `pruneFiles`), so Soong never reads the downloads and unpacked images.
const SOONG_SKIP_FILE: &str = ".find-ignore";

/// The ending of the sparse file of the cached ranges of a download.
const RANGED_BYTES_EXTENSION: &str = "sparse";

/// The ending of the file of the list of the cached ranges of a download.
const RANGES_EXTENSION: &str = "ranges";

pub(crate) struct Cache {
    root: PathBuf,
}

impl Cache {
    /// The cache of the tree around the current directory, whose top is the closest directory
    /// with the directory of repo.
    pub(crate) fn of_tree() -> Result<Self, FetchError> {
        let current =
            env::current_dir().map_err(|source| FetchError::CurrentDirectory { source })?;
        let top = current
            .ancestors()
            .find(|dir| dir.join(REPO_DIRECTORY).is_dir())
            .ok_or_else(|| FetchError::NotInTree {
                dir: current.clone(),
            })?;
        let root = top.join(TREE_CACHE).join(CACHE_NAME);
        let cache_error = |source| FetchError::Cache {
            path: root.clone(),
            source,
        };
        fs::create_dir_all(&root).map_err(cache_error)?;
        // A run that finds every file in place writes nothing, so it also works in a tree that it
        // can only read.
        let skip_file = root.join(SOONG_SKIP_FILE);
        if !skip_file.exists() {
            fs::write(&skip_file, []).map_err(cache_error)?;
        }
        Ok(Self { root })
    }

    /// The cached file of the download with the digest `sha256`, which may not exist yet.
    pub(crate) fn download(&self, sha256: Sha256Digest) -> Result<PathBuf, FetchError> {
        Ok(self.directory("sha256")?.join(sha256.to_string()))
    }

    /// The cached ranges of the download with the digest `sha256`, which may not exist yet: the
    /// sparse file of their bytes, and the file of the list of them.
    pub(crate) fn ranged_download(
        &self,
        sha256: Sha256Digest,
    ) -> Result<(PathBuf, PathBuf), FetchError> {
        let download = self.download(sha256)?;
        Ok((
            download.with_extension(RANGED_BYTES_EXTENSION),
            download.with_extension(RANGES_EXTENSION),
        ))
    }

    /// The bare repository that caches the commits of the repository at `url`, named by the
    /// digest of the address.
    pub(crate) fn git_repository(&self, url: &str) -> Result<PathBuf, FetchError> {
        let name = Sha256Digest::of(url.as_bytes()).to_string();
        Ok(self.directory("git")?.join(name))
    }

    /// A new empty directory for the files unpacked by one run, removed when it is dropped.
    pub(crate) fn unpacking_directory(&self) -> Result<UnpackingDirectory, FetchError> {
        let path = self
            .directory("unpacked")?
            .join(std::process::id().to_string());
        let _removed_leftover = fs::remove_dir_all(&path);
        fs::create_dir(&path).map_err(|source| FetchError::Cache {
            path: path.clone(),
            source,
        })?;
        Ok(UnpackingDirectory { path })
    }

    fn directory(&self, name: &str) -> Result<PathBuf, FetchError> {
        let path = self.root.join(name);
        fs::create_dir_all(&path).map_err(|source| FetchError::Cache {
            path: path.clone(),
            source,
        })?;
        Ok(path)
    }
}

/// A directory of unpacked files, removed with them when the run no longer needs them.
pub(crate) struct UnpackingDirectory {
    pub(crate) path: PathBuf,
}

impl Drop for UnpackingDirectory {
    fn drop(&mut self) {
        // A directory left over is removed by the next run of the same process id, or by hand.
        let _left_over = fs::remove_dir_all(&self.path);
    }
}
