// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The repo commands that this tool runs in the top directory of the source tree.

use std::fmt;
use std::io;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use repo_checkout::TreePath;

/// Why a repo command failed.
#[derive(Debug)]
pub enum RepoError {
    Start(io::Error),
    Manifest(ExitStatus),
    Sync {
        status: ExitStatus,
        paths: Vec<TreePath>,
    },
}

impl fmt::Display for RepoError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Start(error) => write!(
                formatter,
                "repo could not be started ({error}). Run fetch-device in the build environment, \
                 which has repo on its PATH."
            ),
            Self::Manifest(status) => write!(
                formatter,
                "repo manifest failed ({status}). Fix the manifest error printed by repo above and \
                 run fetch-device again."
            ),
            Self::Sync { status, paths } => write!(
                formatter,
                "repo sync of {} failed ({status}). Fix the cause printed by repo above and run \
                 fetch-device again.",
                paths
                    .iter()
                    .map(TreePath::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        }
    }
}

impl std::error::Error for RepoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Start(error) => Some(error),
            Self::Manifest(_) | Self::Sync { .. } => None,
        }
    }
}

/// Returns the manifest of the checkout as repo resolves it, local manifests included.
pub fn manifest(top: &Path) -> Result<Vec<u8>, RepoError> {
    // repo writes a trace of every command into .repo unless REPO_TRACE is 0. That write fails in
    // a checkout mounted read-only.
    let output = Command::new("repo")
        .arg("manifest")
        .env("REPO_TRACE", "0")
        .current_dir(top)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(RepoError::Start)?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(RepoError::Manifest(output.status))
    }
}

pub fn sync(top: &Path, paths: Vec<TreePath>) -> Result<(), RepoError> {
    let status = Command::new("repo")
        .args(["sync", "-c", "--no-clone-bundle", "--no-tags", "--"])
        .args(paths.iter().map(TreePath::as_str))
        .current_dir(top)
        .status()
        .map_err(RepoError::Start)?;
    if status.success() {
        Ok(())
    } else {
        Err(RepoError::Sync { status, paths })
    }
}
