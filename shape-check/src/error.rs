// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! Why a tree, a repository or a file could not be checked, and the message with the next step
//! shown for each case.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::str::Utf8Error;

use crate::manifest::OWN_REMOTE;
use crate::scope::BaseRevision;

/// Why the tree could not be found or its repositories could not be listed.
#[derive(Debug)]
pub enum TreeError {
    CurrentDirectory(io::Error),
    OutsideTree,
    Manifest(ManifestError),
    NoRepositories,
}

/// Why the repositories of the tree could not be listed, or the source of a fetch could not be
/// read.
#[derive(Debug)]
pub enum ManifestError {
    RepoStart(io::Error),
    RepoFailed(ExitStatus),
    PrintedNotValidXml(quick_xml::Error),
    SnippetRead {
        file: PathBuf,
        source: io::Error,
    },
    SnippetNotValidXml {
        file: PathBuf,
        source: quick_xml::Error,
    },
    WithoutRemoteOrRevision {
        project: String,
    },
    ForkWithoutBase {
        project: String,
    },
}

/// Why the lines of a repository could not be read.
#[derive(Debug)]
pub enum CheckoutError {
    GitStart(io::Error),
    GitFailed {
        arguments: Vec<OsString>,
        status: ExitStatus,
    },
    /// The diff of the file at this path has a hunk header that could not be read.
    HunkHeaderNotRead(PathBuf),
    BaseMissing(BaseRevision),
}

/// Why a file could not be checked for every shape that reads it.
#[derive(Debug)]
pub enum FileNotCheckable {
    NotUtf8(Utf8Error),
    NotParsed(NotParsed),
}

/// Why a shape could not read a file in full.
#[derive(Debug)]
pub enum NotParsed {
    /// The parser of the file format skipped or rejected these places.
    Syntax(Vec<SyntaxProblem>),
    /// The parser returned no result for the file.
    NoResult,
}

#[derive(Debug)]
pub struct SyntaxProblem {
    /// Counted from 1.
    pub line: usize,
    /// Counted from 1.
    pub column: usize,
    pub message: String,
}

impl fmt::Display for TreeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CurrentDirectory(error) => write!(
                formatter,
                "The current directory could not be read ({error}). Change to a directory of the \
                 source tree and run shape-check again."
            ),
            Self::OutsideTree => write!(
                formatter,
                "The current directory is not inside a repo checkout. Run shape-check in the \
                 source tree."
            ),
            Self::Manifest(error) => error.fmt(formatter),
            Self::NoRepositories => write!(
                formatter,
                "The manifest has no project on the remote {OWN_REMOTE} and no fork with \
                 merge-aosp, so nothing was checked. Run shape-check in a source tree whose \
                 manifest has them."
            ),
        }
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RepoStart(error) => write!(
                formatter,
                "repo could not be started ({error}). Run shape-check where repo is on the PATH."
            ),
            Self::RepoFailed(status) => write!(
                formatter,
                "repo manifest failed ({status}). Fix the manifest error printed by repo above."
            ),
            Self::PrintedNotValidXml(error) => write!(
                formatter,
                "The manifest printed by repo manifest is not valid XML ({error}). Fix the \
                 manifest files that repo manifest reads, and run shape-check again."
            ),
            Self::SnippetRead { file, source } => write!(
                formatter,
                "{} could not be read ({source}). Sync the manifest repository with repo sync \
                 manifest and run shape-check again.",
                file.display()
            ),
            Self::SnippetNotValidXml { file, source } => write!(
                formatter,
                "{} is not valid XML ({source}). Fix the file at the place shown and run \
                 shape-check again.",
                file.display()
            ),
            Self::WithoutRemoteOrRevision { project } => write!(
                formatter,
                "repo manifest printed the project {project} without a remote or a revision that \
                 applies to it. Set both for it in the manifest."
            ),
            Self::ForkWithoutBase { project } => write!(
                formatter,
                "The fork {project} needs the AOSP base revision, but the default element printed \
                 by repo does not set both a remote and a revision. Set both on the default \
                 element of the manifest."
            ),
        }
    }
}

impl fmt::Display for CheckoutError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GitStart(error) => write!(
                formatter,
                "git could not be started ({error}). Run shape-check where git is on the PATH."
            ),
            Self::GitFailed { arguments, status } => write!(
                formatter,
                "git {} failed ({status}). Fix the error printed by git above, for example by \
                 syncing the repository with repo sync, and run shape-check again.",
                arguments
                    .iter()
                    .map(|argument| argument.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            Self::HunkHeaderNotRead(file) => write!(
                formatter,
                "The diff printed by git for {} has a hunk header that could not be read. Check \
                 the added lines of the file by hand.",
                file.display()
            ),
            Self::BaseMissing(base) => write!(
                formatter,
                "The checkout does not contain the revision {} that the checked commits are based \
                 on. Fetch it with the command below and run shape-check again.",
                base.local_name()
            ),
        }
    }
}

impl fmt::Display for FileNotCheckable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotUtf8(error) => write!(
                formatter,
                "The file is not UTF-8 text ({error}). Convert it to UTF-8 and run shape-check \
                 again."
            ),
            Self::NotParsed(error) => error.fmt(formatter),
        }
    }
}

impl fmt::Display for NotParsed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(problems) => {
                write!(formatter, "The parser could not read the file in full.")?;
                for SyntaxProblem {
                    line,
                    column,
                    message,
                } in problems
                {
                    write!(formatter, " Line {line}, column {column}: {message}.")?;
                }
                write!(
                    formatter,
                    " Fix the file at these places. Where the file is valid there, the parser does \
                     not support it, and the file needs a check by hand."
                )
            }
            Self::NoResult => write!(
                formatter,
                "The parser returned no result for the file, so the file needs a check by hand."
            ),
        }
    }
}

impl std::error::Error for TreeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::CurrentDirectory(error) => Some(error),
            Self::Manifest(error) => Some(error),
            Self::OutsideTree | Self::NoRepositories => None,
        }
    }
}

impl std::error::Error for ManifestError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::RepoStart(error) | Self::SnippetRead { source: error, .. } => Some(error),
            Self::PrintedNotValidXml(error) | Self::SnippetNotValidXml { source: error, .. } => {
                Some(error)
            }
            Self::RepoFailed(_)
            | Self::WithoutRemoteOrRevision { .. }
            | Self::ForkWithoutBase { .. } => None,
        }
    }
}

impl std::error::Error for CheckoutError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::GitStart(error) => Some(error),
            Self::GitFailed { .. } | Self::HunkHeaderNotRead(_) | Self::BaseMissing(_) => None,
        }
    }
}

impl std::error::Error for FileNotCheckable {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NotUtf8(error) => Some(error),
            Self::NotParsed(error) => Some(error),
        }
    }
}

impl std::error::Error for NotParsed {}
