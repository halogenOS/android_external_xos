// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The manifest that repo prints, and the local manifest that gets the new projects.

use std::borrow::Cow;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::num::{NonZeroU32, ParseIntError};
use std::path::{Path, PathBuf};

use quick_xml::events::{BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer, XmlVersion};
use repo_checkout::{PathOutsideTree, TreePath};

use crate::walk::{Project, ServerRemote, without_branch_prefix};

pub const LOCAL_MANIFEST_DIRECTORY: &str = ".repo/local_manifests";
pub const LOCAL_MANIFEST_NAME: &str = "roomservice.xml";

/// File in the local manifest directory that one run of fetch-device at a time locks. repo reads
/// only the files whose names end with `.xml` there.
const LOCK_NAME: &str = "roomservice.lock";

/// Local manifest written when the checkout does not have one yet.
const EMPTY_LOCAL_MANIFEST: &str =
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<manifest>\n</manifest>\n";

const MANIFEST_ELEMENT: &str = "manifest";

/// What this tool needs from the manifest of a checkout, local manifests included.
#[derive(Debug)]
pub struct ManifestSummary {
    remotes: Vec<Remote>,
    pub projects: Vec<Project>,
}

#[derive(Debug)]
struct Remote {
    name: String,
    fetch: String,
    revision: Option<String>,
}

/// The elements of the manifest as repo prints them, before defaults are applied.
#[derive(Default)]
struct ManifestElements {
    remotes: Vec<Remote>,
    default_remote: Option<String>,
    default_revision: Option<String>,
    projects: Vec<ProjectElement>,
}

struct ProjectElement {
    name: String,
    path: Option<String>,
    remote: Option<String>,
    revision: Option<String>,
    upstream: Option<String>,
    clone_depth: Option<String>,
}

/// Why the manifest printed by repo could not be read.
#[derive(Debug)]
pub enum ManifestError {
    NotValidXml(quick_xml::Error),
    WithoutRemoteOrRevision {
        project: String,
    },
    PathOutsideTree {
        project: String,
        path: String,
    },
    CloneDepthNotPositive {
        project: String,
        clone_depth: String,
        source: ParseIntError,
    },
}

impl fmt::Display for ManifestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotValidXml(error) => write!(
                formatter,
                "The manifest printed by repo manifest is not valid XML ({error}). Check the files \
                 in {LOCAL_MANIFEST_DIRECTORY} for XML errors."
            ),
            Self::WithoutRemoteOrRevision { project } => write!(
                formatter,
                "repo manifest printed the project {project} without a remote or a revision that \
                 applies to it. Set both for it in the manifest."
            ),
            Self::PathOutsideTree { project, path } => write!(
                formatter,
                "repo manifest printed the project {project} at {path}, which is not a directory \
                 below the top of the source tree. Fix its path in the manifest."
            ),
            Self::CloneDepthNotPositive {
                project,
                clone_depth,
                source,
            } => write!(
                formatter,
                "repo manifest printed the project {project} with clone-depth {clone_depth:?}, \
                 which is not a positive whole number ({source}). Fix its clone-depth in the \
                 manifest."
            ),
        }
    }
}

impl std::error::Error for ManifestError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NotValidXml(error) => Some(error),
            Self::CloneDepthNotPositive { source, .. } => Some(source),
            Self::WithoutRemoteOrRevision { .. } | Self::PathOutsideTree { .. } => None,
        }
    }
}

impl ManifestSummary {
    pub fn parse(xml: &[u8]) -> Result<Self, ManifestError> {
        let mut reader = Reader::from_reader(xml);
        let mut buffer = Vec::new();
        let mut elements = ManifestElements::default();
        loop {
            match reader
                .read_event_into(&mut buffer)
                .map_err(ManifestError::NotValidXml)?
            {
                Event::Start(element) | Event::Empty(element) => elements
                    .read_element(&element)
                    .map_err(ManifestError::NotValidXml)?,
                Event::Eof => break,
                _ => {}
            }
            buffer.clear();
        }
        let projects = elements
            .projects
            .iter()
            .map(|project| elements.resolve(project))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            remotes: elements.remotes,
            projects,
        })
    }

    pub fn has_remote(&self, name: &str) -> bool {
        self.remote(name).is_some()
    }

    /// The remote of the project at `path`, with the branch that the project follows and the
    /// fetch address of the remote.
    pub fn remote_of(&self, path: &str) -> Option<(ServerRemote, &str)> {
        let project = self
            .projects
            .iter()
            .find(|project| project.path.as_str() == path)?;
        let remote = self.remote(&project.remote)?;
        Some((
            ServerRemote {
                name: remote.name.clone(),
                branch: project.revision.clone(),
            },
            &remote.fetch,
        ))
    }

    fn remote(&self, name: &str) -> Option<&Remote> {
        self.remotes.iter().find(|remote| remote.name == name)
    }
}

impl ManifestElements {
    fn read_element(&mut self, element: &BytesStart) -> Result<(), quick_xml::Error> {
        match element.name().as_ref() {
            "remote" => {
                if let (Some(name), Some(fetch)) =
                    (attribute(element, "name")?, attribute(element, "fetch")?)
                {
                    self.remotes.push(Remote {
                        name,
                        fetch,
                        revision: attribute(element, "revision")?,
                    });
                }
            }
            "default" => {
                self.default_remote = attribute(element, "remote")?;
                self.default_revision = attribute(element, "revision")?;
            }
            "project" => {
                if let Some(name) = attribute(element, "name")? {
                    self.projects.push(ProjectElement {
                        name,
                        path: attribute(element, "path")?,
                        remote: attribute(element, "remote")?,
                        revision: attribute(element, "revision")?,
                        upstream: attribute(element, "upstream")?,
                        clone_depth: attribute(element, "clone-depth")?,
                    });
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Applies the defaults as repo does: the revision of the project, else of its remote, else
    /// of the default element.
    fn resolve(&self, project: &ProjectElement) -> Result<Project, ManifestError> {
        let unresolved = || ManifestError::WithoutRemoteOrRevision {
            project: project.name.clone(),
        };
        let remote_name = project
            .remote
            .as_ref()
            .or(self.default_remote.as_ref())
            .ok_or_else(unresolved)?;
        let remote = self
            .remotes
            .iter()
            .find(|remote| remote.name == *remote_name)
            .ok_or_else(unresolved)?;
        let revision = project
            .revision
            .as_ref()
            .or(remote.revision.as_ref())
            .or(self.default_revision.as_ref())
            .ok_or_else(unresolved)?;
        let path = project.path.clone().unwrap_or_else(|| project.name.clone());
        let clone_depth = project
            .clone_depth
            .as_ref()
            .map(|clone_depth| {
                clone_depth.parse::<NonZeroU32>().map_err(|source| {
                    ManifestError::CloneDepthNotPositive {
                        project: project.name.clone(),
                        clone_depth: clone_depth.clone(),
                        source,
                    }
                })
            })
            .transpose()?;
        Ok(Project {
            name: project.name.clone(),
            path: TreePath::new(path).map_err(|PathOutsideTree(path)| {
                ManifestError::PathOutsideTree {
                    project: project.name.clone(),
                    path,
                }
            })?,
            remote: remote.name.clone(),
            revision: without_branch_prefix(revision).to_owned(),
            upstream: project.upstream.clone(),
            clone_depth,
        })
    }
}

fn attribute(element: &BytesStart, key: &str) -> Result<Option<String>, quick_xml::Error> {
    element
        .try_get_attribute(key)?
        .map(|value| {
            value
                .normalized_value(XmlVersion::Implicit1_0)
                .map(Cow::into_owned)
        })
        .transpose()
}

/// Why the projects could not be added to the local manifest.
#[derive(Debug)]
pub struct LocalManifestError {
    file: PathBuf,
    failure: LocalManifestFailure,
}

#[derive(Debug)]
enum LocalManifestFailure {
    Read(io::Error),
    NotValidXml(quick_xml::Error),
    NoManifestElement,
    CannotBuildText(io::Error),
    Write(io::Error),
    Lock(io::Error),
}

impl fmt::Display for LocalManifestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let file = self.file.display();
        match &self.failure {
            LocalManifestFailure::Read(error) => write!(
                formatter,
                "{file} could not be read ({error}). Make it readable."
            ),
            LocalManifestFailure::NotValidXml(error) => write!(
                formatter,
                "{file} is not valid XML ({error}). Fix the file."
            ),
            LocalManifestFailure::NoManifestElement => write!(
                formatter,
                "{file} does not contain a <manifest> element. Fix the file."
            ),
            LocalManifestFailure::CannotBuildText(error) => write!(
                formatter,
                "The new text of {file} could not be built ({error})."
            ),
            LocalManifestFailure::Write(error) => write!(
                formatter,
                "{file} could not be written ({error}). Make it writable."
            ),
            LocalManifestFailure::Lock(error) => write!(
                formatter,
                "{file}, which keeps two runs of fetch-device from changing the local manifests at \
                 once, could not be created or locked ({error}). Make it writable."
            ),
        }
    }
}

impl std::error::Error for LocalManifestError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.failure {
            LocalManifestFailure::Read(error)
            | LocalManifestFailure::CannotBuildText(error)
            | LocalManifestFailure::Write(error)
            | LocalManifestFailure::Lock(error) => Some(error),
            LocalManifestFailure::NotValidXml(error) => Some(error),
            LocalManifestFailure::NoManifestElement => None,
        }
    }
}

/// Takes an exclusive lock on the local manifests of the checkout at `top`, and waits while another
/// run holds it, so that one run at a time reads what is missing, adds it and syncs it. Closing the
/// returned file releases the lock. A checkout mounted read-only gets none: a run there cannot add
/// or sync anything.
pub fn lock_local_manifests(top: &Path) -> Result<Option<File>, LocalManifestError> {
    let directory = top.join(LOCAL_MANIFEST_DIRECTORY);
    let file = directory.join(LOCK_NAME);
    let opened = fs::create_dir_all(&directory).and_then(|()| {
        File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&file)
    });
    match opened {
        Ok(lock) => lock.lock().map(|()| Some(lock)),
        Err(error) if error.kind() == io::ErrorKind::ReadOnlyFilesystem => Ok(None),
        Err(error) => Err(error),
    }
    .map_err(|error| LocalManifestError {
        file,
        failure: LocalManifestFailure::Lock(error),
    })
}

/// Adds `projects` at the end of the local manifest, and creates it when missing.
pub fn add_to_local_manifest(top: &Path, projects: &[Project]) -> Result<(), LocalManifestError> {
    let directory = top.join(LOCAL_MANIFEST_DIRECTORY);
    let file = directory.join(LOCAL_MANIFEST_NAME);
    let current = match fs::read_to_string(&file) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Ok(EMPTY_LOCAL_MANIFEST.to_owned())
        }
        Err(error) => Err(LocalManifestFailure::Read(error)),
    };
    current
        .and_then(|text| add_projects(&text, projects))
        .and_then(|updated| {
            replace_file(&directory, &file, &updated).map_err(LocalManifestFailure::Write)
        })
        .map_err(|failure| LocalManifestError { file, failure })
}

/// Returns the local manifest with `projects` added at the end of its `<manifest>` element.
/// Everything already in the manifest is written back byte for byte.
fn add_projects(manifest: &str, projects: &[Project]) -> Result<Vec<u8>, LocalManifestFailure> {
    let mut reader = Reader::from_str(manifest);
    let mut writer = Writer::new(Vec::new());
    let mut added = false;
    loop {
        match reader
            .read_event()
            .map_err(LocalManifestFailure::NotValidXml)?
        {
            Event::End(end) if end.name().as_ref() == MANIFEST_ELEMENT => {
                write_projects(&mut writer, projects)?;
                write(&mut writer, Event::End(end))?;
                added = true;
            }
            Event::Empty(start) if start.name().as_ref() == MANIFEST_ELEMENT => {
                write(&mut writer, Event::Start(start.borrow()))?;
                write(&mut writer, Event::Text(BytesText::new("\n")))?;
                write_projects(&mut writer, projects)?;
                write(&mut writer, Event::End(start.to_end()))?;
                added = true;
            }
            Event::Eof => break,
            event => write(&mut writer, event)?,
        }
    }
    if added {
        Ok(writer.into_inner())
    } else {
        Err(LocalManifestFailure::NoManifestElement)
    }
}

/// Writes each project on a separate line, indented like the entries repo documents.
fn write_projects(
    writer: &mut Writer<Vec<u8>>,
    projects: &[Project],
) -> Result<(), LocalManifestFailure> {
    for project in projects {
        let clone_depth = project.clone_depth.map(|depth| depth.to_string());
        let element = BytesStart::new("project").with_attributes(
            [
                ("path", project.path.as_str()),
                ("remote", project.remote.as_str()),
                ("name", project.name.as_str()),
                ("revision", project.revision.as_str()),
            ]
            .into_iter()
            .chain(
                project
                    .upstream
                    .as_deref()
                    .map(|upstream| ("upstream", upstream)),
            )
            .chain(clone_depth.as_deref().map(|depth| ("clone-depth", depth))),
        );
        write(writer, Event::Text(BytesText::new("  ")))?;
        write(writer, Event::Empty(element))?;
        write(writer, Event::Text(BytesText::new("\n")))?;
    }
    Ok(())
}

fn write(writer: &mut Writer<Vec<u8>>, event: Event) -> Result<(), LocalManifestFailure> {
    writer
        .write_event(event)
        .map_err(LocalManifestFailure::CannotBuildText)
}

/// Writes the new text beside the file, flushes it to the disk and renames it over the file,
/// so that a crash at any moment leaves either the old or the new entries.
fn replace_file(directory: &Path, file: &Path, contents: &[u8]) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let staged_path = file.with_extension("xml.new");
    let mut staged = File::create(&staged_path)?;
    staged.write_all(contents)?;
    match fs::metadata(file) {
        Ok(current) => staged.set_permissions(current.permissions())?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    staged.sync_all()?;
    fs::rename(&staged_path, file)?;
    File::open(directory)?.sync_all()
}
