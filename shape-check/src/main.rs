// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! Fails on code shapes that were rejected before, in the unpushed lines of the own repositories
//! and forks of a repo checkout, or with `--all` in every line of ours.

#![forbid(unsafe_code)]

mod aidl;
mod check;
mod checkout;
mod error;
mod manifest;
mod report;
mod scope;
mod shape;
mod shapes;

use std::env;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use check::TreeTotals;
use error::{CheckoutError, TreeError};
use manifest::TreeManifest;
use scope::Scope;

const REPO_DIRECTORY: &str = ".repo";

/// What the command found, as its exit status.
#[derive(Clone, Copy)]
enum ExitStatus {
    /// Every checked line is free of rejected shapes.
    Clean,
    RejectedShapes,
    WrongArguments,
    /// No rejected shape was found, but some repository or file could not be checked.
    SomeNotCheckable,
}

impl ExitStatus {
    const fn code(self) -> u8 {
        match self {
            Self::Clean => 0,
            Self::RejectedShapes => 1,
            Self::WrongArguments => 2,
            Self::SomeNotCheckable => 3,
        }
    }
}

fn main() -> ExitCode {
    let status = match scope_from_arguments(env::args().skip(1)) {
        None => {
            print_usage();
            ExitStatus::WrongArguments
        }
        Some(scope) => check_tree(scope).unwrap_or_else(|error| {
            eprintln!("error: {error}");
            ExitStatus::SomeNotCheckable
        }),
    };
    ExitCode::from(status.code())
}

fn scope_from_arguments(mut arguments: impl Iterator<Item = String>) -> Option<Scope> {
    match (arguments.next().as_deref(), arguments.next()) {
        (None, None) => Some(Scope::Unpushed),
        (Some("--all"), None) => Some(Scope::All),
        _ => None,
    }
}

fn print_usage() {
    eprintln!(
        "Usage: shape-check [--all]\n\n\
         Checks the lines added by the unpushed commits of each own repository and fork in the\n\
         manifest for code shapes that were rejected before.\n\
         --all checks every line of the own repositories and the lines added to forks since the\n\
         default revision of the manifest.\n\n\
         Exit status:\n\
         {}  every checked line is free of rejected shapes\n\
         {}  a rejected shape was found\n\
         {}  the arguments are wrong\n\
         {}  no rejected shape was found, but a repository or file could not be checked",
        ExitStatus::Clean.code(),
        ExitStatus::RejectedShapes.code(),
        ExitStatus::WrongArguments.code(),
        ExitStatus::SomeNotCheckable.code(),
    );
}

fn check_tree(scope: Scope) -> Result<ExitStatus, TreeError> {
    let current = env::current_dir().map_err(TreeError::CurrentDirectory)?;
    let top = find_top(&current)?;
    let top_from_current = path_up_to(top, &current);
    let manifest = TreeManifest::read(top).map_err(TreeError::Manifest)?;
    if manifest.projects.is_empty() {
        return Err(TreeError::NoRepositories);
    }
    let mut totals = TreeTotals::default();
    for project in &manifest.projects {
        let shown = top_from_current.join(&project.path);
        let lines = project.checked_lines(scope);
        match check::check_repository(&top.join(&project.path), &lines) {
            Ok(findings) => {
                report::print_findings(&shown, &lines, &findings);
                totals.add_repository(&findings);
            }
            Err(error) => {
                report::print_unchecked_repository(&shown, &error);
                if let CheckoutError::BaseMissing(base) = &error {
                    let location = manifest::fetch_location(top, &base.source);
                    report::print_fetch_command(&shown, base, &location);
                }
                totals.add_unchecked_repository();
            }
        }
    }
    report::print_totals(&totals);
    Ok(match (totals.hits, totals.not_checkable) {
        (0, 0) => ExitStatus::Clean,
        (0, _) => ExitStatus::SomeNotCheckable,
        _ => ExitStatus::RejectedShapes,
    })
}

/// The nearest directory above `current` that contains the repo directory.
fn find_top(current: &Path) -> Result<&Path, TreeError> {
    current
        .ancestors()
        .find(|directory| directory.join(REPO_DIRECTORY).is_dir())
        .ok_or(TreeError::OutsideTree)
}

/// The path from `current` up to `top`, which contains it: one `..` for each directory between
/// them, and an empty path when both are the same.
fn path_up_to(top: &Path, current: &Path) -> PathBuf {
    current.strip_prefix(top).map_or_else(
        |_not_below_top| top.to_path_buf(),
        |below| below.components().map(|_| Component::ParentDir).collect(),
    )
}
