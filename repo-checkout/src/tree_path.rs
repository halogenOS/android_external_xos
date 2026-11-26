// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

use std::fmt;
use std::path::{Component, Path};

use serde::Deserialize;

/// The path of a repository below the top of the checkout.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct TreePath(String);

impl TreePath {
    /// # Errors
    ///
    /// Fails when `path` is empty, absolute or leaves the top with `..`.
    pub fn new(path: String) -> Result<Self, PathOutsideTree> {
        if is_below_top(Path::new(&path)) {
            Ok(Self(path))
        } else {
            Err(PathOutsideTree(path))
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Whether `path` names a file or directory below the top of the checkout: it is not empty, not
/// absolute and does not leave the top with `..`.
#[must_use]
pub fn is_below_top(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

impl TryFrom<String> for TreePath {
    type Error = PathOutsideTree;

    fn try_from(path: String) -> Result<Self, Self::Error> {
        Self::new(path)
    }
}

impl AsRef<Path> for TreePath {
    fn as_ref(&self) -> &Path {
        Path::new(&self.0)
    }
}

impl fmt::Display for TreePath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug)]
pub struct PathOutsideTree(pub String);

impl fmt::Display for PathOutsideTree {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{:?} is not a directory below the top of the checkout",
            self.0
        )
    }
}

impl std::error::Error for PathOutsideTree {}
