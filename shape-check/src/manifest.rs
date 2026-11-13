// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The repositories with lines of ours, read from the manifest printed by repo and from the
//! snippets of the manifest repository that contain the `merge-aosp` flag of each fork and the
//! AOSP project that each fork replaces.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

use crate::error::ManifestError;
use crate::scope::{BaseRevision, CheckedLines, FetchSource, Revision, Scope};

/// Remote of the server with our own repositories, as `manifest/snippets/XOS.xml` defines it.
pub const OWN_REMOTE: &str = "XOS";
/// The snippet that contains `merge-aosp="true"` for each fork of an AOSP project.
const PROJECTS_SNIPPET: &str = "manifest/snippets/XOS.xml";
/// The snippet with the AOSP project replaced by each fork, at the path of the fork.
const REPLACED_SNIPPET: &str = "manifest/snippets/remove.xml";
/// The name that AOSP gives a project starts with this prefix and its path, as for
/// `platform/manifest`. It forms the name of the AOSP project for a fork missing from
/// `REPLACED_SNIPPET`.
const AOSP_PROJECT_PREFIX: &str = "platform/";

/// The own repositories and forks of the tree. Upstream-tracked and stock projects are left out,
/// so they are never checked.
pub struct TreeManifest {
    pub projects: Vec<ProjectToCheck>,
}

pub struct ProjectToCheck {
    /// Path below the top of the tree.
    pub path: String,
    kind: ProjectKind,
}

enum ProjectKind {
    /// On our server, without `merge-aosp` or `upstream`: every line is ours.
    Own { pushed: BaseRevision },
    /// `merge-aosp="true"`: the lines added since the AOSP base revision are ours.
    Fork {
        pushed: BaseRevision,
        aosp: BaseRevision,
    },
}

impl ProjectToCheck {
    pub fn checked_lines(&self, scope: Scope) -> CheckedLines<'_> {
        match (&self.kind, scope) {
            (ProjectKind::Own { pushed } | ProjectKind::Fork { pushed, .. }, Scope::Unpushed) => {
                CheckedLines::AddedSince(pushed)
            }
            (ProjectKind::Own { .. }, Scope::All) => CheckedLines::Every,
            (ProjectKind::Fork { aosp, .. }, Scope::All) => CheckedLines::AddedSince(aosp),
        }
    }
}

/// The elements of the manifest as repo prints them, before defaults are applied.
#[derive(Default)]
struct PrintedManifest {
    remotes: HashMap<String, PrintedRemote>,
    default_remote: Option<String>,
    default_revision: Option<String>,
    projects: Vec<PrintedProject>,
}

struct PrintedRemote {
    fetch: String,
    revision: Option<String>,
}

struct PrintedProject {
    name: String,
    path: Option<String>,
    remote: Option<String>,
    revision: Option<String>,
    tracks_upstream: bool,
}

impl TreeManifest {
    pub fn read(top: &Path) -> Result<Self, ManifestError> {
        let printed = PrintedManifest::parse(&print_manifest(top)?)
            .map_err(ManifestError::PrintedNotValidXml)?;
        let forks: HashSet<String> = read_snippet(top, PROJECTS_SNIPPET, "project", "merge-aosp")?
            .into_iter()
            .filter_map(|(path, merge_aosp)| (merge_aosp == "true").then_some(path))
            .collect();

        let mut projects = Vec::new();
        for project in &printed.projects {
            let path = project.path.as_ref().unwrap_or(&project.name);
            let is_fork = forks.contains(path);
            let remote_name = project.remote.as_ref().or(printed.default_remote.as_ref());
            let is_own = !project.tracks_upstream && remote_name.is_some_and(|r| r == OWN_REMOTE);
            if !is_fork && !is_own {
                continue;
            }
            let pushed = printed.pushed_base(project, remote_name)?;
            let kind = if is_fork {
                ProjectKind::Fork {
                    pushed,
                    aosp: printed.aosp_base(project, path)?,
                }
            } else {
                ProjectKind::Own { pushed }
            };
            projects.push(ProjectToCheck {
                path: path.clone(),
                kind,
            });
        }
        Ok(Self { projects })
    }
}

impl PrintedManifest {
    fn parse(xml: &[u8]) -> Result<Self, quick_xml::Error> {
        let mut manifest = Self::default();
        for_each_element(xml, |element| manifest.read_element(element))?;
        Ok(manifest)
    }

    fn read_element(&mut self, element: &BytesStart) -> Result<(), quick_xml::Error> {
        match element.name().as_ref() {
            "remote" => {
                if let (Some(name), Some(fetch)) =
                    (attribute(element, "name")?, attribute(element, "fetch")?)
                {
                    let remote = PrintedRemote {
                        fetch,
                        revision: attribute(element, "revision")?,
                    };
                    let _earlier_with_same_name = self.remotes.insert(name, remote);
                }
            }
            "default" => {
                self.default_remote = attribute(element, "remote")?;
                self.default_revision = attribute(element, "revision")?;
            }
            "project" => {
                if let Some(name) = attribute(element, "name")? {
                    self.projects.push(PrintedProject {
                        name,
                        path: attribute(element, "path")?,
                        remote: attribute(element, "remote")?,
                        revision: attribute(element, "revision")?,
                        tracks_upstream: attribute(element, "upstream")?.is_some(),
                    });
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The remote branch of `project`, with the revision applied as repo does: the revision of
    /// the project, else of the remote the project uses, else of the default element.
    fn pushed_base(
        &self,
        project: &PrintedProject,
        remote_name: Option<&String>,
    ) -> Result<BaseRevision, ManifestError> {
        let unresolved = || ManifestError::WithoutRemoteOrRevision {
            project: project.name.clone(),
        };
        let remote_name = remote_name.ok_or_else(unresolved)?;
        let remote = self.remotes.get(remote_name).ok_or_else(unresolved)?;
        let revision = project
            .revision
            .as_ref()
            .or(remote.revision.as_ref())
            .or(self.default_revision.as_ref())
            .ok_or_else(unresolved)?;
        Ok(BaseRevision {
            revision: read_revision(revision),
            remote: remote_name.clone(),
            source: FetchSource::Remote(remote_name.clone()),
        })
    }

    /// The AOSP revision that the fork of `project` at `path` is based on: the revision of the
    /// default element, on the default remote.
    fn aosp_base(
        &self,
        project: &PrintedProject,
        path: &str,
    ) -> Result<BaseRevision, ManifestError> {
        let without_base = || ManifestError::ForkWithoutBase {
            project: project.name.clone(),
        };
        let remote_name = self.default_remote.as_ref().ok_or_else(without_base)?;
        let remote = self.remotes.get(remote_name).ok_or_else(without_base)?;
        let revision = self.default_revision.as_ref().ok_or_else(without_base)?;
        Ok(BaseRevision {
            revision: read_revision(revision),
            remote: remote_name.clone(),
            source: FetchSource::ReplacedAospProject {
                server: remote.fetch.clone(),
                fork_path: path.to_owned(),
            },
        })
    }
}

fn read_revision(revision: &str) -> Revision {
    revision
        .parse()
        .unwrap_or_else(|never: Infallible| match never {})
}

/// The location that `git fetch` reads `source` from: the name of a remote of the checkout, or
/// the URL of the AOSP project that a fork replaces.
pub fn fetch_location(top: &Path, source: &FetchSource) -> Result<String, ManifestError> {
    match source {
        FetchSource::Remote(name) => Ok(name.clone()),
        FetchSource::ReplacedAospProject { server, fork_path } => {
            let name = read_snippet(top, REPLACED_SNIPPET, "remove-project", "name")?
                .remove(fork_path)
                .unwrap_or_else(|| format!("{AOSP_PROJECT_PREFIX}{fork_path}"));
            Ok(format!("{server}/{name}"))
        }
    }
}

/// Returns the manifest of the checkout as repo shows it, local manifests included.
fn print_manifest(top: &Path) -> Result<Vec<u8>, ManifestError> {
    let output = Command::new("repo")
        .arg("manifest")
        .current_dir(top)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(ManifestError::RepoStart)?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(ManifestError::RepoFailed(output.status))
    }
}

/// The value of `attribute_name` on each `element_name` element of the snippet, by the path set
/// on the element.
fn read_snippet(
    top: &Path,
    snippet: &str,
    element_name: &str,
    attribute_name: &str,
) -> Result<HashMap<String, String>, ManifestError> {
    let file = top.join(snippet);
    let xml = fs::read(&file).map_err(|source| ManifestError::SnippetRead {
        file: file.clone(),
        source,
    })?;
    let mut values = HashMap::new();
    for_each_element(&xml, |element| {
        if element.name().as_ref() == element_name
            && let (Some(path), Some(value)) = (
                attribute(element, "path")?,
                attribute(element, attribute_name)?,
            )
        {
            let _earlier_at_same_path = values.insert(path, value);
        }
        Ok(())
    })
    .map_err(|source| ManifestError::SnippetNotValidXml { file, source })?;
    Ok(values)
}

fn for_each_element(
    xml: &[u8],
    mut visit: impl FnMut(&BytesStart) -> Result<(), quick_xml::Error>,
) -> Result<(), quick_xml::Error> {
    let mut reader = Reader::from_reader(xml);
    let mut buffer = Vec::new();
    loop {
        match reader.read_event_into(&mut buffer)? {
            Event::Start(element) | Event::Empty(element) => visit(&element)?,
            Event::Eof => return Ok(()),
            _ => {}
        }
        buffer.clear();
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
