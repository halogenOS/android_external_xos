// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The top of a checkout that repo manages and the paths of its repositories.

#![forbid(unsafe_code)]

mod manifest;
mod tree_path;

use std::path::Path;

pub use manifest::{ManifestError, read_repository_paths};
pub use tree_path::{PathOutsideTree, TreePath};

const REPO_DIRECTORY: &str = ".repo";

/// The nearest directory at or above `current` that contains the directory of repo.
#[must_use]
pub fn find_top(current: &Path) -> Option<&Path> {
    current
        .ancestors()
        .find(|directory| directory.join(REPO_DIRECTORY).is_dir())
}
