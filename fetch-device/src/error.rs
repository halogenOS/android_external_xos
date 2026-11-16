// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! Why the device could not be fetched, and the message shown for each case.

use std::fmt;
use std::io;
use std::path::PathBuf;

use crate::SERVER_PROJECT_PATH;
use crate::manifest::{
    LOCAL_MANIFEST_DIRECTORY, LOCAL_MANIFEST_NAME, LocalManifestError, ManifestError,
};
use crate::public_sources::PublicSourcesError;
use crate::repo::RepoError;
use crate::server::{Access, ServerError, ServerSetupError, TOKEN_VARIABLE};
use crate::walk::{DEPENDENCY_FILE, Project, ProjectConflict, TreePath};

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
    AlreadyInTree {
        device: String,
    },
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
    ReadCheckoutFile {
        file: PathBuf,
        source: io::Error,
    },
    ParseCheckoutFile {
        file: PathBuf,
        source: serde_json::Error,
    },
    ParseServerFile {
        location: String,
        source: serde_json::Error,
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

impl FetchError {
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
                 mean to {LOCAL_MANIFEST_DIRECTORY}/{LOCAL_MANIFEST_NAME} by hand and run lunch \
                 again.",
                names.join(", ")
            ),
            Self::SeveralTrackedDevices { device, paths } => write!(
                formatter,
                "The manifest has several trees of {device}: {}. Remove the ones you do not mean \
                 from the manifest and run lunch again.",
                joined(paths, ", ")
            ),
            Self::Dependency(error) => error.fmt(formatter),
            Self::Conflict(error) => error.fmt(formatter),
            Self::LocalManifest(error) => error.fmt(formatter),
            Self::AlreadyInTree { device } => write!(
                formatter,
                "{device} and every repository it depends on are already in the tree, so lunch \
                 failed for another reason. Read the lunch error above."
            ),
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
        } = self.project.as_ref();
        match &self.failure {
            DependencyFailure::ReadCheckoutFile { file, source } => write!(
                formatter,
                "{} could not be read ({source}). Make it readable and run fetch-device again.",
                file.display()
            ),
            DependencyFailure::ParseCheckoutFile { file, source } => write!(
                formatter,
                "{} is not a valid dependency list ({source}). Each entry needs repository and \
                 target_path. It may also set remote and revision. Fix the file and run \
                 fetch-device again.",
                file.display()
            ),
            DependencyFailure::ParseServerFile { location, source } => write!(
                formatter,
                "The {DEPENDENCY_FILE} file of {name} on {location}, branch {revision}, is not a \
                 valid dependency list ({source}). Each entry needs repository and target_path. \
                 It may also set remote and revision. Fix the file and run fetch-device again."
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
            | Self::SeveralTrackedDevices { .. }
            | Self::AlreadyInTree { .. } => None,
        }
    }
}

impl std::error::Error for DependencyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.failure {
            DependencyFailure::ReadCheckoutFile { source, .. } => Some(source),
            DependencyFailure::ParseCheckoutFile { source, .. }
            | DependencyFailure::ParseServerFile { source, .. } => Some(source),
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
