// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The prebuilt files of the public sources that the device trees and vendor trees of a product
//! declare, placed into the tree by fetch-public-sources.

use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use repo_checkout::{DEVICE_DIRECTORY, PathOutsideTree, TreePath, VENDOR_DIRECTORY};

use crate::error::joined;
use crate::is_checked_out;

const FETCH_PUBLIC_SOURCES: &str = "fetch-public-sources";

/// The trees that declare the public sources of the product whose makefiles are `makefiles`: each
/// device tree and vendor tree that contains one of them and is a checkout. A directory that only
/// contains checkouts below it, such as `vendor/<maker>/<group>` of
/// `vendor/<maker>/<group>/<project>`, is no tree.
pub fn declaring_trees(top: &Path, makefiles: &[ProductMakefile]) -> BTreeSet<TreePath> {
    makefiles
        .iter()
        .filter_map(ProductMakefile::tree)
        .filter(|tree| is_checked_out(top, tree))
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
