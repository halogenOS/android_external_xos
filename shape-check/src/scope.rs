// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! Which lines of a repository are checked, and the revision after which the checked commits
//! start.

use std::convert::Infallible;
use std::str::FromStr;

/// The prefix of a branch revision, which is optional in the manifest.
const BRANCH_PREFIX: &str = "refs/heads/";
const TAG_PREFIX: &str = "refs/tags/";
/// Lengths of a full SHA-1 and a full SHA-256 commit id in hexadecimal digits.
const COMMIT_ID_LENGTHS: [usize; 2] = [40, 64];

/// Which commits of a repository are checked.
#[derive(Clone, Copy)]
pub enum Scope {
    /// The commits between the remote branch of the manifest and HEAD.
    Unpushed,
    /// Every commit of ours.
    All,
}

/// The lines of a repository handed to the shapes.
pub enum CheckedLines<'a> {
    /// Lines added by the commits between the base revision and HEAD.
    AddedSince(&'a BaseRevision),
    /// Every line at HEAD.
    Every,
}

/// The revision after which the checked commits start, and where git fetches it from.
#[derive(Clone, Debug)]
pub struct BaseRevision {
    pub revision: Revision,
    /// Name of the remote in the manifest, used in the local name of a remote branch.
    pub remote: String,
    pub source: FetchSource,
}

impl BaseRevision {
    /// The name of the revision in a checkout that has fetched it.
    pub fn local_name(&self) -> String {
        match &self.revision {
            Revision::Branch(branch) => format!("refs/remotes/{}/{branch}", self.remote),
            Revision::Tag(tag) => format!("{TAG_PREFIX}{tag}"),
            Revision::Commit(id) => id.clone(),
        }
    }

    /// The refspec of `git fetch` that fetches the revision under its local name.
    pub fn refspec(&self) -> String {
        match &self.revision {
            Revision::Branch(branch) => format!("{BRANCH_PREFIX}{branch}:{}", self.local_name()),
            Revision::Tag(_) => format!("{0}:{0}", self.local_name()),
            Revision::Commit(id) => id.clone(),
        }
    }
}

/// A revision as the manifest names it.
#[derive(Clone, Debug)]
pub enum Revision {
    Branch(String),
    Tag(String),
    Commit(String),
}

impl FromStr for Revision {
    type Err = Infallible;

    /// Reads `refs/tags/<tag>`, a full commit id, or a branch with or without `refs/heads/`.
    fn from_str(revision: &str) -> Result<Self, Self::Err> {
        let is_commit_id = COMMIT_ID_LENGTHS.contains(&revision.len())
            && revision.bytes().all(|byte| byte.is_ascii_hexdigit());
        Ok(if let Some(tag) = revision.strip_prefix(TAG_PREFIX) {
            Self::Tag(tag.to_owned())
        } else if is_commit_id {
            Self::Commit(revision.to_owned())
        } else {
            Self::Branch(
                revision
                    .strip_prefix(BRANCH_PREFIX)
                    .unwrap_or(revision)
                    .to_owned(),
            )
        })
    }
}

/// The location from which `git fetch` fetches a missing base revision.
#[derive(Clone, Debug)]
pub enum FetchSource {
    /// A remote of the checkout, by its name in the manifest.
    Remote(String),
    /// The AOSP project that the fork at `fork_path` replaces, on the server whose URL is
    /// `server`.
    ReplacedAospProject { server: String, fork_path: String },
}
