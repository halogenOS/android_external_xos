// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The lines printed for the findings in each repository. Each repository path is given as seen
//! from the current directory, so the printed paths and commands work there.

use std::iter;
use std::path::Path;

use crate::check::{RepositoryFindings, ShapeHit, TreeTotals};
use crate::error::{CheckoutError, ManifestError};
use crate::scope::{BaseRevision, CheckedLines};
use crate::shape::{Declaration, DeclarationKind, Hit};

/// Prints the hits and the files that could not be checked. A repository without either prints
/// nothing.
pub fn print_findings(repository: &Path, lines: &CheckedLines, findings: &RepositoryFindings) {
    if !findings.hits.is_empty() {
        let checked = match lines {
            CheckedLines::AddedSince(base) => {
                format!("the lines added since {}", base.local_name())
            }
            CheckedLines::Every => "every line".to_owned(),
        };
        println!(
            "{}: rejected shapes in {checked}: {}",
            repository.display(),
            findings.hits.len()
        );
    }
    for hit in &findings.hits {
        print_hit(repository, hit);
    }
    for unchecked in &findings.unchecked_files {
        println!(
            "{}: not checkable. {}",
            repository.join(&unchecked.file).display(),
            unchecked.reason
        );
    }
}

fn print_hit(repository: &Path, ShapeHit { file, shape, hit }: &ShapeHit) {
    let rule = &shape.rule;
    println!(
        "{}:{}",
        repository.join(file).display(),
        hit.declaration.line
    );
    println!("  shape  {}: {}", rule.name, declarations_text(hit));
    println!("  rule   {}", rule.text);
    for source in rule.sources {
        println!("         {source}");
    }
    println!("  fits   {}", hit.fits);
}

/// The declarations of a hit, with the line of each one after the first, as in
/// `registerCallback, unregisterCallback (line 23)`.
fn declarations_text(hit: &Hit) -> String {
    let others = hit.other_declarations.iter().map(|declaration| {
        format!(
            "{} (line {})",
            declaration_text(declaration),
            declaration.line
        )
    });
    iter::once(declaration_text(&hit.declaration))
        .chain(others)
        .collect::<Vec<_>>()
        .join(", ")
}

fn declaration_text(declaration: &Declaration) -> String {
    match declaration.kind {
        DeclarationKind::Interface => format!("interface {}", declaration.name),
        DeclarationKind::Method => declaration.name.clone(),
    }
}

/// Prints why the lines of a repository could not be read.
pub fn print_unchecked_repository(repository: &Path, error: &CheckoutError) {
    println!("{}: not checkable. {error}", repository.display());
}

/// Prints the command that fetches the missing `base` from `location`, or why the location is
/// unknown.
pub fn print_fetch_command(
    repository: &Path,
    base: &BaseRevision,
    location: &Result<String, ManifestError>,
) {
    match location {
        Ok(location) => println!(
            "  fetch  git -C {} fetch {location} {}",
            repository.display(),
            base.refspec()
        ),
        Err(error) => println!("  fetch  {error}"),
    }
}

pub fn print_totals(totals: &TreeTotals) {
    println!(
        "Repositories read: {}. Files checked: {}. Rejected shapes: {}. Repositories and files \
         not checkable: {}.",
        totals.repositories_read, totals.files_checked, totals.hits, totals.not_checkable
    );
}
