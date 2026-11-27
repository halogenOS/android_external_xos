// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The prebuilt files for the public sources that the device trees and vendor trees used by a
//! product declare, placed into the tree by fetch-public-sources.

use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use repo_checkout::TreePath;

use crate::error::joined;

const FETCH_PUBLIC_SOURCES: &str = "fetch-public-sources";

/// Why fetch-public-sources failed.
#[derive(Debug)]
pub enum PublicSourcesError {
    Start(io::Error),
    Failed {
        status: ExitStatus,
        trees: Vec<TreePath>,
    },
}

impl fmt::Display for PublicSourcesError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Start(error) => write!(
                formatter,
                "{FETCH_PUBLIC_SOURCES} could not be started ({error}). Run fetch-device in the \
                 build environment, which has {FETCH_PUBLIC_SOURCES} on its PATH."
            ),
            Self::Failed { status, trees } => write!(
                formatter,
                "{FETCH_PUBLIC_SOURCES} failed ({status}). Fix the cause printed above and run \
                 lunch again, or run {FETCH_PUBLIC_SOURCES} place {} at the top of the source \
                 tree.",
                joined(trees, " ")
            ),
        }
    }
}

impl std::error::Error for PublicSourcesError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Start(error) => Some(error),
            Self::Failed { .. } => None,
        }
    }
}

/// Place the prebuilt files of the public sources declared in `paths` into the tree at `top`.
/// Without paths nothing declares a public source.
pub fn place(top: &Path, paths: &BTreeSet<TreePath>) -> Result<(), PublicSourcesError> {
    if paths.is_empty() {
        return Ok(());
    }
    let status = Command::new(FETCH_PUBLIC_SOURCES)
        .arg("place")
        .args(paths.iter().map(TreePath::as_str))
        .current_dir(top)
        .stdin(Stdio::null())
        .status()
        .map_err(PublicSourcesError::Start)?;
    if status.success() {
        Ok(())
    } else {
        Err(PublicSourcesError::Failed {
            status,
            trees: paths.iter().cloned().collect(),
        })
    }
}
