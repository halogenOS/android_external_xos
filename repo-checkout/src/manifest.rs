// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use serde::Deserialize;

use crate::tree_path::{PathOutsideTree, TreePath};

#[derive(Deserialize)]
struct PrintedManifest {
    project: Vec<PrintedProject>,
}

#[derive(Deserialize)]
struct PrintedProject {
    name: String,
    path: Option<String>,
}

impl PrintedProject {
    fn into_tree_path(self) -> Result<TreePath, PathOutsideTree> {
        TreePath::new(self.path.unwrap_or(self.name))
    }
}

#[derive(Debug)]
pub enum ManifestError {
    Start(io::Error),
    Failed(ExitStatus),
    NotManifest(serde_json::Error),
    PathOutsideTree(PathOutsideTree),
}

impl fmt::Display for ManifestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Start(error) => write!(formatter, "repo did not start: {error}"),
            Self::Failed(status) => write!(formatter, "repo manifest failed with {status}"),
            Self::NotManifest(error) => {
                write!(
                    formatter,
                    "repo printed a manifest in an unknown form: {error}"
                )
            }
            Self::PathOutsideTree(error) => write!(formatter, "the manifest lists {error}"),
        }
    }
}

impl std::error::Error for ManifestError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Start(error) => Some(error),
            Self::Failed(_) => None,
            Self::NotManifest(error) => Some(error),
            Self::PathOutsideTree(error) => Some(error),
        }
    }
}

/// The path of every repository of the checkout at `top`, local manifests included.
///
/// # Errors
///
/// Fails when repo does not print the manifest, or prints one that lists a path outside the
/// checkout.
pub fn read_repository_paths(top: &Path) -> Result<BTreeSet<TreePath>, ManifestError> {
    read_paths(top, &[])
}

/// The path of every repository that the manifest of the checkout at `top` places, without the
/// local manifests.
///
/// # Errors
///
/// Fails when repo does not print the manifest, or prints one that lists a path outside the
/// checkout.
pub fn read_main_manifest_paths(top: &Path) -> Result<BTreeSet<TreePath>, ManifestError> {
    read_paths(top, &["--no-local-manifests"])
}

fn read_paths(top: &Path, options: &[&str]) -> Result<BTreeSet<TreePath>, ManifestError> {
    // `repo` writes a trace of every command into `.repo` unless `REPO_TRACE` is 0. That write fails
    // in a checkout mounted read-only.
    let output = Command::new("repo")
        .args(["manifest", "--format=json"])
        .args(options)
        .env("REPO_TRACE", "0")
        .current_dir(top)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(ManifestError::Start)?;
    if !output.status.success() {
        return Err(ManifestError::Failed(output.status));
    }
    let manifest: PrintedManifest =
        serde_json::from_slice(&output.stdout).map_err(ManifestError::NotManifest)?;
    manifest
        .project
        .into_iter()
        .map(|project| {
            project
                .into_tree_path()
                .map_err(ManifestError::PathOutsideTree)
        })
        .collect()
}
