// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! Why the device could not be fetched, and the message shown for each case.

use std::fmt;

use repo_checkout::{DEPENDENCY_FILE, DependencyFileError, NotDependencyList, TreePath};

use crate::SERVER_PROJECT_PATH;
use crate::manifest::{
    LOCAL_MANIFEST_DIRECTORY, LOCAL_MANIFEST_NAME, LocalManifestError, ManifestError,
};
use crate::public_sources::PublicSourcesError;
use crate::repo::RepoError;
use crate::server::{Access, ServerError, ServerSetupError, TOKEN_VARIABLE};
use crate::walk::{Project, ProjectConflict};

/// Why the device could not be fetched.
#[derive(Debug)]
pub enum FetchError {
    TopNotSet,
    Repo(RepoError),
    PublicSources(PublicSourcesError),
    Manifest(ManifestError),
    ServerProjectMissing,
    ServerSetup(ServerSetupError),
    Server(ServerError),
    DeviceNotFound {
        pattern: String,
        location: String,
        access: Access,
    },
    SeveralDevicesOnServer {
        device: String,
        names: Vec<String>,
        location: String,
    },
    SeveralTrackedDevices {
        device: String,
        paths: Vec<TreePath>,
    },
    Dependency(DependencyError),
    Conflict(ProjectConflict),
    LocalManifest(LocalManifestError),
    AfterEarlierAdditions {
        added: Vec<TreePath>,
        source: Box<FetchError>,
    },
}

/// Why the dependency file of a project could not be read, or why repo could not sync it.
#[derive(Debug)]
pub struct DependencyError {
    pub project: Box<Project>,
    pub failure: DependencyFailure,
}

#[derive(Debug)]
pub enum DependencyFailure {
    CheckoutFile(DependencyFileError),
    ParseServerFile {
        location: String,
        source: NotDependencyList,
    },
    UnknownRemote,
    NotOnServer {
        location: String,
        access: Access,
    },
    BranchMissing {
        location: String,
    },
    NotCheckedOutAfterSync,
}

/// The command that ran fetch-device in the form that failed, which runs it again after the fix.
#[derive(Clone, Copy)]
pub enum RunAgain {
    FetchDevice,
    Lunch,
}

impl fmt::Display for RunAgain {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::FetchDevice => "Run fetch-device again.",
            Self::Lunch => "Run lunch again.",
        })
    }
}

/// The message of an error, ending with the command to run again where the fix ends with that.
pub struct FailureReport<'a> {
    error: &'a FetchError,
    run_again: RunAgain,
}

impl fmt::Display for FailureReport<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(formatter)?;
        if self.error.fix_ends_with_running_again() {
            write!(formatter, " {}", self.run_again)?;
        }
        Ok(())
    }
}

impl FetchError {
    /// The message, ending with `run_again` where the fix ends with running the command again.
    pub fn report(&self, run_again: RunAgain) -> FailureReport<'_> {
        FailureReport {
            error: self,
            run_again,
        }
    }

    /// Whether the fix that the message names ends with running the failed command again.
    fn fix_ends_with_running_again(&self) -> bool {
        match self {
            Self::Repo(RepoError::Manifest(_) | RepoError::Sync { .. })
            | Self::Server(_)
            | Self::SeveralDevicesOnServer { .. }
            | Self::SeveralTrackedDevices { .. }
            | Self::Conflict(_)
            | Self::LocalManifest(_) => true,
            Self::Dependency(error) => match error.failure {
                DependencyFailure::CheckoutFile(_) | DependencyFailure::ParseServerFile { .. } => {
                    true
                }
                DependencyFailure::UnknownRemote
                | DependencyFailure::NotOnServer { .. }
                | DependencyFailure::BranchMissing { .. }
                | DependencyFailure::NotCheckedOutAfterSync => false,
            },
            Self::AfterEarlierAdditions { source, .. } => source.fix_ends_with_running_again(),
            Self::TopNotSet
            | Self::Repo(RepoError::Start(_))
            | Self::PublicSources(_)
            | Self::Manifest(_)
            | Self::ServerProjectMissing
            | Self::ServerSetup(_)
            | Self::DeviceNotFound { .. } => false,
        }
    }

    /// Adds the projects written to the local manifest before this error happened.
    pub fn after_additions(self, added: &[TreePath]) -> Self {
        if added.is_empty() {
            self
        } else {
            Self::AfterEarlierAdditions {
                added: added.to_vec(),
                source: Box::new(self),
            }
        }
    }
}

impl fmt::Display for FetchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TopNotSet => write!(
                formatter,
                "TOP is not set. Run fetch-device from a shell that has sourced build/envsetup.sh."
            ),
            Self::Repo(error) => error.fmt(formatter),
            Self::PublicSources(error) => error.fmt(formatter),
            Self::Manifest(error) => error.fmt(formatter),
            Self::ServerProjectMissing => write!(
                formatter,
                "The manifest does not have a project at {SERVER_PROJECT_PATH}, so the server of \
                 the device trees is unknown. Run fetch-device in a source tree whose manifest has \
                 {SERVER_PROJECT_PATH}."
            ),
            Self::ServerSetup(error) => error.fmt(formatter),
            Self::Server(error) => error.fmt(formatter),
            Self::DeviceNotFound {
                pattern,
                location,
                access,
            } => {
                write!(
                    formatter,
                    "Repository {pattern} is not on {location}. Check the device name given to \
                     lunch, or push the device tree to the server under that name."
                )?;
                write_token_hint(formatter, *access)
            }
            Self::SeveralDevicesOnServer {
                device,
                names,
                location,
            } => write!(
                formatter,
                "Several repositories on {location} contain a tree of {device}: {}. Add the one you \
                 mean to {LOCAL_MANIFEST_DIRECTORY}/{LOCAL_MANIFEST_NAME} by hand.",
                names.join(", ")
            ),
            Self::SeveralTrackedDevices { device, paths } => write!(
                formatter,
                "The manifest has several trees of {device}: {}. Remove the ones you do not mean \
                 from the manifest.",
                joined(paths, ", ")
            ),
            Self::Dependency(error) => error.fmt(formatter),
            Self::Conflict(error) => error.fmt(formatter),
            Self::LocalManifest(error) => error.fmt(formatter),
            Self::AfterEarlierAdditions { added, source } => write!(
                formatter,
                "{source} {LOCAL_MANIFEST_DIRECTORY}/{LOCAL_MANIFEST_NAME} already lists {} from \
                 this run.",
                joined(added, ", ")
            ),
        }
    }
}

impl fmt::Display for DependencyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Project {
            name,
            path,
            remote,
            revision,
            ..
        } = self.project.as_ref();
        match &self.failure {
            DependencyFailure::CheckoutFile(error) => write!(formatter, "{error}. {}", error.fix()),
            DependencyFailure::ParseServerFile { location, source } => write!(
                formatter,
                "The {DEPENDENCY_FILE} file of {name} on {location}, branch {revision}, is not a \
                 valid dependency list ({source}). {}",
                NotDependencyList::FIX
            ),
            DependencyFailure::UnknownRemote => write!(
                formatter,
                "The dependency {name} uses the remote {remote}, which is not defined in any manifest. Change \
                 the remote in the {DEPENDENCY_FILE} entry that lists {name} to one that a \
                 manifest defines."
            ),
            DependencyFailure::NotOnServer { location, access } => {
                write!(
                    formatter,
                    "The dependency {name} for {path} is not on {location}. Push it to the server, \
                     or name a remote that has it in the {DEPENDENCY_FILE} entry that lists it."
                )?;
                write_token_hint(formatter, *access)
            }
            DependencyFailure::BranchMissing { location } => write!(
                formatter,
                "The dependency {name} on {location} does not have the branch {revision}. Push the \
                 branch, or name a branch that it has as revision in the {DEPENDENCY_FILE} entry \
                 that lists it."
            ),
            DependencyFailure::NotCheckedOutAfterSync => write!(
                formatter,
                "repo sync finished, but {path} is not checked out. Run repo sync {path} and check \
                 what it prints."
            ),
        }
    }
}

fn write_token_hint(formatter: &mut fmt::Formatter<'_>, access: Access) -> fmt::Result {
    match access {
        Access::Anonymous => write!(
            formatter,
            " Private repositories are visible only with a Forgejo token in {TOKEN_VARIABLE}."
        ),
        Access::Token => Ok(()),
    }
}

pub fn joined(paths: &[TreePath], separator: &str) -> String {
    paths
        .iter()
        .map(TreePath::as_str)
        .collect::<Vec<_>>()
        .join(separator)
}

impl std::error::Error for FetchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Repo(error) => Some(error),
            Self::PublicSources(error) => Some(error),
            Self::Manifest(error) => Some(error),
            Self::ServerSetup(error) => Some(error),
            Self::Server(error) => Some(error),
            Self::Dependency(error) => Some(error),
            Self::Conflict(error) => Some(error),
            Self::LocalManifest(error) => Some(error),
            Self::AfterEarlierAdditions { source, .. } => Some(source.as_ref()),
            Self::TopNotSet
            | Self::ServerProjectMissing
            | Self::DeviceNotFound { .. }
            | Self::SeveralDevicesOnServer { .. }
            | Self::SeveralTrackedDevices { .. } => None,
        }
    }
}

impl std::error::Error for DependencyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.failure {
            DependencyFailure::CheckoutFile(error) => Some(error),
            DependencyFailure::ParseServerFile { source, .. } => Some(source),
            DependencyFailure::UnknownRemote
            | DependencyFailure::NotOnServer { .. }
            | DependencyFailure::BranchMissing { .. }
            | DependencyFailure::NotCheckedOutAfterSync => None,
        }
    }
}

impl From<RepoError> for FetchError {
    fn from(error: RepoError) -> Self {
        Self::Repo(error)
    }
}

impl From<PublicSourcesError> for FetchError {
    fn from(error: PublicSourcesError) -> Self {
        Self::PublicSources(error)
    }
}

impl From<ManifestError> for FetchError {
    fn from(error: ManifestError) -> Self {
        Self::Manifest(error)
    }
}

impl From<ServerSetupError> for FetchError {
    fn from(error: ServerSetupError) -> Self {
        Self::ServerSetup(error)
    }
}

impl From<ServerError> for FetchError {
    fn from(error: ServerError) -> Self {
        Self::Server(error)
    }
}

impl From<DependencyError> for FetchError {
    fn from(error: DependencyError) -> Self {
        Self::Dependency(error)
    }
}

impl From<ProjectConflict> for FetchError {
    fn from(error: ProjectConflict) -> Self {
        Self::Conflict(error)
    }
}

impl From<LocalManifestError> for FetchError {
    fn from(error: LocalManifestError) -> Self {
        Self::LocalManifest(error)
    }
}
