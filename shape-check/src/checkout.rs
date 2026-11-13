// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The checked files of a repository and the lines added to them, read with git commands.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::ops::Range;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::str;

use crate::error::CheckoutError;
use crate::scope::CheckedLines;

/// A file at HEAD with the lines that are checked.
pub struct CheckedFile {
    /// Path below the top of the repository.
    pub path: PathBuf,
    pub content: Vec<u8>,
    pub added: AddedLines,
}

pub enum AddedLines {
    Every,
    /// Line numbers counted from 1, as git shows them.
    Only(BTreeSet<usize>),
}

impl AddedLines {
    pub fn contains(&self, line: usize) -> bool {
        match self {
            Self::Every => true,
            Self::Only(lines) => lines.contains(&line),
        }
    }
}

/// Reads the files at HEAD of the repository in `directory` for which `wanted` returns true,
/// with the lines given by `lines`. Files without checked lines are left out.
pub fn read_checked_files(
    directory: &Path,
    lines: &CheckedLines,
    wanted: impl Fn(&Path) -> bool,
) -> Result<Vec<CheckedFile>, CheckoutError> {
    let checkout = Checkout::open(directory)?;
    match lines {
        CheckedLines::Every => checkout.read_every_file(wanted),
        CheckedLines::AddedSince(base) => {
            let base_name = base.local_name();
            if !checkout.contains_commit(&base_name)? {
                return Err(CheckoutError::BaseMissing((*base).clone()));
            }
            checkout.read_added_lines(&base_name, wanted)
        }
    }
}

/// A checkout read at the commit of HEAD when it was opened, so every command reads the same
/// commit.
struct Checkout<'a> {
    directory: &'a Path,
    head: String,
}

impl<'a> Checkout<'a> {
    fn open(directory: &'a Path) -> Result<Self, CheckoutError> {
        let head = read_commit_id(directory, &["rev-parse", "--verify", "HEAD^{commit}"])?;
        Ok(Self { directory, head })
    }

    fn contains_commit(&self, revision: &str) -> Result<bool, CheckoutError> {
        let commit = format!("{revision}^{{commit}}");
        let arguments = [
            "rev-parse",
            "--quiet",
            "--verify",
            "--end-of-options",
            commit.as_str(),
        ];
        Ok(run_git(self.directory, &arguments)?.status.success())
    }

    fn read_every_file(
        &self,
        wanted: impl Fn(&Path) -> bool,
    ) -> Result<Vec<CheckedFile>, CheckoutError> {
        read_paths(
            self.directory,
            &["ls-tree", "-r", "-z", "--name-only", &self.head],
        )?
        .into_iter()
        .filter(|path| wanted(path))
        .map(|path| {
            Ok(CheckedFile {
                content: self.read_file(&path)?,
                path,
                added: AddedLines::Every,
            })
        })
        .collect()
    }

    /// Reads the lines added between the commit where HEAD forked from `base` and HEAD.
    fn read_added_lines(
        &self,
        base: &str,
        wanted: impl Fn(&Path) -> bool,
    ) -> Result<Vec<CheckedFile>, CheckoutError> {
        let fork_point = read_commit_id(self.directory, &["merge-base", base, &self.head])?;
        let changed = read_paths(
            self.directory,
            &[
                "diff",
                "--name-only",
                "-z",
                "--no-renames",
                "--diff-filter=d",
                &fork_point,
                &self.head,
            ],
        )?;
        changed
            .into_iter()
            .filter(|path| wanted(path))
            .filter_map(|path| self.read_added_file(&fork_point, path).transpose())
            .collect()
    }

    fn read_added_file(
        &self,
        fork_point: &str,
        path: PathBuf,
    ) -> Result<Option<CheckedFile>, CheckoutError> {
        let diff_text = read_git(
            self.directory,
            &[
                OsStr::new("diff"),
                OsStr::new("--unified=0"),
                OsStr::new("--no-renames"),
                OsStr::new("--no-color"),
                OsStr::new("--no-ext-diff"),
                OsStr::new(fork_point),
                OsStr::new(&self.head),
                OsStr::new("--"),
                path.as_os_str(),
            ],
        )?;
        let ranges = hunk_header_ranges(&diff_text)
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| CheckoutError::HunkHeaderNotRead(path.clone()))?;
        let added: BTreeSet<usize> = ranges.into_iter().flatten().collect();
        if added.is_empty() {
            return Ok(None);
        }
        Ok(Some(CheckedFile {
            content: self.read_file(&path)?,
            path,
            added: AddedLines::Only(added),
        }))
    }

    fn read_file(&self, path: &Path) -> Result<Vec<u8>, CheckoutError> {
        let mut object = OsString::from(format!("{}:", self.head));
        object.push(path);
        read_git(
            self.directory,
            &[
                OsStr::new("cat-file"),
                OsStr::new("blob"),
                object.as_os_str(),
            ],
        )
    }
}

/// Reads the paths that a git command prints separated by NUL bytes.
fn read_paths(directory: &Path, arguments: &[&str]) -> Result<Vec<PathBuf>, CheckoutError> {
    Ok(read_git(directory, arguments)?
        .split(|&byte| byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(OsStr::from_bytes(path)))
        .collect())
}

/// Reads the commit id that a git command prints on one line.
fn read_commit_id(directory: &Path, arguments: &[&str]) -> Result<String, CheckoutError> {
    Ok(String::from_utf8_lossy(&read_git(directory, arguments)?)
        .trim_end()
        .to_owned())
}

fn read_git<S: AsRef<OsStr>>(directory: &Path, arguments: &[S]) -> Result<Vec<u8>, CheckoutError> {
    let output = run_git(directory, arguments)?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(CheckoutError::GitFailed {
            arguments: arguments
                .iter()
                .map(|argument| argument.as_ref().to_owned())
                .collect(),
            status: output.status,
        })
    }
}

fn run_git<S: AsRef<OsStr>>(directory: &Path, arguments: &[S]) -> Result<Output, CheckoutError> {
    Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(arguments)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(CheckoutError::GitStart)
}

/// The new-file line ranges of the hunk headers in a patch printed by `git diff --unified=0`,
/// such as `+21,3` in `@@ -20,0 +21,3 @@`. A range without a count is one line long. A header
/// that cannot be read gives `None`.
fn hunk_header_ranges(patch: &[u8]) -> impl Iterator<Item = Option<Range<usize>>> {
    patch
        .split(|&byte| byte == b'\n')
        .filter_map(|line| line.strip_prefix(b"@@ -"))
        .map(|header| {
            let new_range = str::from_utf8(header)
                .ok()?
                .split(' ')
                .nth(1)?
                .strip_prefix('+')?;
            let (start, count) = new_range.split_once(',').unwrap_or((new_range, "1"));
            let start: usize = start.parse().ok()?;
            Some(start..start + count.parse::<usize>().ok()?)
        })
}
