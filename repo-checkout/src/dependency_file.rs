// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

use std::fmt;
use std::fs;
use std::io;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::tree_path::TreePath;

/// File in the top directory of a repository that lists the repositories it needs.
pub const DEPENDENCY_FILE: &str = "aosp.dependencies";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    pub repository: String,
    pub target_path: TreePath,
    pub remote: Option<String>,
    pub revision: Option<String>,
    /// The repository and branch that merge-upstream merges into the repository, as
    /// `<url>#<branch>`.
    pub upstream: Option<String>,
    /// How many commits repo fetches, for a repository that the build needs only at its tip.
    pub clone_depth: Option<NonZeroU32>,
}

/// Text that is not a JSON list of dependency entries.
#[derive(Debug)]
pub struct NotDependencyList(serde_json::Error);

impl NotDependencyList {
    pub const FIX: &str = "Each entry needs repository and target_path. It may also set remote, \
                           revision, upstream as <url>#<branch>, and clone_depth, a positive \
                           whole number. Correct the file.";
}

impl fmt::Display for NotDependencyList {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for NotDependencyList {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

/// # Errors
///
/// Fails when `text` is not a JSON list of dependency entries.
pub fn parse_dependencies(text: &str) -> Result<Vec<Dependency>, NotDependencyList> {
    serde_json::from_str(text).map_err(NotDependencyList)
}

#[derive(Debug)]
pub enum DependencyFileError {
    Read {
        file: PathBuf,
        source: io::Error,
    },
    Parse {
        file: PathBuf,
        source: NotDependencyList,
    },
}

impl DependencyFileError {
    #[must_use]
    pub fn fix(&self) -> &'static str {
        match self {
            Self::Read { .. } => "Make the file readable.",
            Self::Parse { .. } => NotDependencyList::FIX,
        }
    }
}

impl fmt::Display for DependencyFileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { file, source } => {
                write!(formatter, "{} could not be read ({source})", file.display())
            }
            Self::Parse { file, source } => write!(
                formatter,
                "{} is not a valid dependency list ({source})",
                file.display()
            ),
        }
    }
}

impl std::error::Error for DependencyFileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } => Some(source),
            Self::Parse { source, .. } => Some(source),
        }
    }
}

/// The entries of the dependency file of the repository checked out at `repository`, or `None`
/// when it does not have one.
///
/// # Errors
///
/// Fails when the file exists but cannot be read or is not a dependency list.
pub fn read_dependency_file(
    repository: &Path,
) -> Result<Option<Vec<Dependency>>, DependencyFileError> {
    let file = repository.join(DEPENDENCY_FILE);
    match fs::read_to_string(&file) {
        Ok(text) => parse_dependencies(&text)
            .map(Some)
            .map_err(|source| DependencyFileError::Parse { file, source }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(DependencyFileError::Read { file, source }),
    }
}
