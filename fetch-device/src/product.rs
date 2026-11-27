// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The device trees and vendor trees used by a product, found from its makefiles.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use repo_checkout::{DEVICE_DIRECTORY, PathOutsideTree, TreePath, VENDOR_DIRECTORY};

use crate::walk::Project;

/// The trees used by the product whose makefiles are `makefiles`: each project of `projects` at
/// the device tree or vendor tree that contains one of them. A directory that only contains
/// projects below it, such as `vendor/<maker>/<group>` of `vendor/<maker>/<group>/<project>`, is
/// no tree.
pub fn product_trees(projects: &[Project], makefiles: &[ProductMakefile]) -> Vec<Project> {
    let tree_paths: BTreeSet<TreePath> =
        makefiles.iter().filter_map(ProductMakefile::tree).collect();
    projects
        .iter()
        .filter(|project| tree_paths.contains(&project.path))
        .cloned()
        .collect()
}

/// A makefile of a product, at its path below the top of the tree.
pub struct ProductMakefile(PathBuf);

impl ProductMakefile {
    /// The makefile at `path`. Fails where `path` is empty, absolute or leaves the top with `..`.
    pub fn new(path: String) -> Result<Self, PathOutsideTree> {
        if repo_checkout::is_below_top(Path::new(&path)) {
            Ok(Self(PathBuf::from(path)))
        } else {
            Err(PathOutsideTree(path))
        }
    }

    /// The device tree `device/<maker>/<device>` or vendor tree `vendor/<maker>/<device>` that
    /// contains the makefile.
    fn tree(&self) -> Option<TreePath> {
        let parts: Vec<&str> = self
            .0
            .components()
            .map(|component| component.as_os_str().to_str())
            .collect::<Option<_>>()?;
        match parts[..] {
            [
                kind @ (DEVICE_DIRECTORY | VENDOR_DIRECTORY),
                maker,
                device,
                _,
                ..,
            ] => TreePath::new([kind, maker, device].join("/")).ok(),
            _ => None,
        }
    }
}
