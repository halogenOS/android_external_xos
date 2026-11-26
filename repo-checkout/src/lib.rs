// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

#![forbid(unsafe_code)]

mod dependency_file;
mod device_tree;
mod manifest;
mod tree_path;

use std::path::Path;

pub use dependency_file::{
    DEPENDENCY_FILE, Dependency, DependencyFileError, NotDependencyList, parse_dependencies,
    read_dependency_file,
};
pub use device_tree::{DEVICE_DIRECTORY, DeviceName, VENDOR_DIRECTORY};
pub use manifest::{ManifestError, read_main_manifest_paths, read_repository_paths};
pub use tree_path::{PathOutsideTree, TreePath, is_below_top};

const REPO_DIRECTORY: &str = ".repo";

/// The nearest directory at or above `current` that contains the directory of repo.
#[must_use]
pub fn find_top(current: &Path) -> Option<&Path> {
    current
        .ancestors()
        .find(|directory| directory.join(REPO_DIRECTORY).is_dir())
}
