// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The dependency files of repositories and the walk that follows them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::mem;
use std::path::{Component, Path};

use serde::Deserialize;

/// File in the top directory of a repository that lists the repositories it needs.
pub const DEPENDENCY_FILE: &str = "aosp.dependencies";

/// The prefix of a branch revision, which repo accepts with or without it.
const BRANCH_PREFIX: &str = "refs/heads/";

/// One entry of a dependency file. An entry without remote or revision takes them from the
/// project already at its path in a manifest, or else from the server remote.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    repository: String,
    target_path: TreePath,
    remote: Option<String>,
    revision: Option<String>,
}

impl Dependency {
    fn agrees_with(&self, tracked: &Project) -> bool {
        self.repository == tracked.name
            && self
                .remote
                .as_ref()
                .is_none_or(|remote| *remote == tracked.remote)
            && self
                .revision
                .as_deref()
                .is_none_or(|revision| without_branch_prefix(revision) == tracked.revision)
    }

    fn into_project(self, server: &ServerRemote) -> Project {
        Project {
            name: self.repository,
            path: self.target_path,
            remote: self.remote.unwrap_or_else(|| server.name.clone()),
            revision: self.revision.map_or_else(
                || server.branch.clone(),
                |revision| without_branch_prefix(&revision).to_owned(),
            ),
        }
    }
}

pub fn parse_dependencies(text: &str) -> Result<Vec<Dependency>, serde_json::Error> {
    serde_json::from_str(text)
}

pub fn without_branch_prefix(revision: &str) -> &str {
    revision.strip_prefix(BRANCH_PREFIX).unwrap_or(revision)
}

/// Path of a checkout below the top of the source tree.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct TreePath(String);

impl TreePath {
    pub fn new(path: String) -> Result<Self, PathOutsideTree> {
        let below_top = !path.is_empty()
            && Path::new(&path)
                .components()
                .all(|component| matches!(component, Component::Normal(_)));
        if below_top {
            Ok(Self(path))
        } else {
            Err(PathOutsideTree(path))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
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

/// A path that points outside the source tree.
#[derive(Debug)]
pub struct PathOutsideTree(pub String);

impl fmt::Display for PathOutsideTree {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "target_path {:?} is not a directory below the top of the source tree",
            self.0
        )
    }
}

/// A project entry of a manifest, with the remote and revision that repo uses for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    pub path: TreePath,
    pub remote: String,
    pub revision: String,
}

/// The manifest remote that fetches from the server, and the branch followed by projects
/// that use it.
#[derive(Debug, Clone)]
pub struct ServerRemote {
    pub name: String,
    pub branch: String,
}

/// A dependency entry that does not fit the projects already in a manifest.
#[derive(Debug)]
pub enum ProjectConflict {
    ListedDifferently {
        listed_by: TreePath,
        path: TreePath,
        tracked: Box<Project>,
    },
    TrackedAtOtherPath {
        listed_by: TreePath,
        project: Box<Project>,
        tracked_path: TreePath,
    },
}

impl fmt::Display for ProjectConflict {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ListedDifferently {
                listed_by,
                path,
                tracked,
            } => write!(
                formatter,
                "The entry for {path} in {listed_by}/{DEPENDENCY_FILE} does not match the project \
                 already there in a manifest: {} from remote {} on {}. Make the entry and the \
                 manifest agree and run fetch-device again.",
                tracked.name, tracked.remote, tracked.revision
            ),
            Self::TrackedAtOtherPath {
                listed_by,
                project,
                tracked_path,
            } => write!(
                formatter,
                "{listed_by}/{DEPENDENCY_FILE} lists {} at {}, but a manifest already has it at \
                 {tracked_path}. Change target_path in that entry to {tracked_path} and run \
                 fetch-device again.",
                project.name, project.path
            ),
        }
    }
}

impl std::error::Error for ProjectConflict {}

/// The projects reached for the first time during one walk, in the order they were reached.
#[derive(Debug, Default)]
pub struct WalkRound {
    /// Projects already in a manifest.
    pub present: Vec<Project>,
    /// Projects not yet in any manifest.
    pub to_add: Vec<Project>,
    /// Projects whose dependency file can be read only after their sync.
    pub read_after_sync: Vec<Project>,
}

/// Follows dependency files from project to project and reaches each path once. In
/// breadth-first order, the first entry for a path sets its project.
pub struct DependencyWalk<'a> {
    server: &'a ServerRemote,
    tracked_by_path: HashMap<&'a TreePath, &'a Project>,
    tracked_by_name: HashMap<(&'a str, &'a str), &'a Project>,
    reached_paths: HashSet<TreePath>,
    to_read: VecDeque<Project>,
    round: WalkRound,
}

impl<'a> DependencyWalk<'a> {
    pub fn new(server: &'a ServerRemote, tracked: &'a [Project]) -> Self {
        Self {
            server,
            tracked_by_path: tracked
                .iter()
                .map(|project| (&project.path, project))
                .collect(),
            tracked_by_name: tracked
                .iter()
                .map(|project| ((project.name.as_str(), project.remote.as_str()), project))
                .collect(),
            reached_paths: HashSet::new(),
            to_read: VecDeque::new(),
            round: WalkRound::default(),
        }
    }

    /// Adds a project to the next walk, unless a project at its path was reached before.
    pub fn add_project(&mut self, project: Project) {
        if !self.reached_paths.insert(project.path.clone()) {
            return;
        }
        if self.tracked_by_path.contains_key(&project.path) {
            self.round.present.push(project.clone());
        } else {
            self.round.to_add.push(project.clone());
        }
        self.to_read.push_back(project);
    }

    /// Adds the entries of the dependency file of the project at `listed_by`.
    pub fn add_dependencies(
        &mut self,
        listed_by: &TreePath,
        dependencies: Vec<Dependency>,
    ) -> Result<(), ProjectConflict> {
        for dependency in dependencies {
            if !self.reached_paths.contains(&dependency.target_path) {
                let project = self.resolve(listed_by, dependency)?;
                self.add_project(project);
            }
        }
        Ok(())
    }

    fn resolve(
        &self,
        listed_by: &TreePath,
        dependency: Dependency,
    ) -> Result<Project, ProjectConflict> {
        if let Some(&tracked) = self.tracked_by_path.get(&dependency.target_path) {
            return if dependency.agrees_with(tracked) {
                Ok(tracked.clone())
            } else {
                Err(ProjectConflict::ListedDifferently {
                    listed_by: listed_by.clone(),
                    path: dependency.target_path,
                    tracked: Box::new(tracked.clone()),
                })
            };
        }
        let project = dependency.into_project(self.server);
        match self
            .tracked_by_name
            .get(&(project.name.as_str(), project.remote.as_str()))
        {
            Some(tracked) => Err(ProjectConflict::TrackedAtOtherPath {
                listed_by: listed_by.clone(),
                tracked_path: tracked.path.clone(),
                project: Box::new(project),
            }),
            None => Ok(project),
        }
    }

    /// Reads the dependency files of the added projects, and of the projects listed by them,
    /// breadth first. `read_dependencies` returns `None` for a file readable only after sync.
    pub fn walk<E: From<ProjectConflict>>(
        &mut self,
        mut read_dependencies: impl FnMut(&Project) -> Result<Option<Vec<Dependency>>, E>,
    ) -> Result<WalkRound, E> {
        while let Some(project) = self.to_read.pop_front() {
            match read_dependencies(&project)? {
                Some(dependencies) => self.add_dependencies(&project.path, dependencies)?,
                None => self.round.read_after_sync.push(project),
            }
        }
        Ok(mem::take(&mut self.round))
    }
}
