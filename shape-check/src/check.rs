// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! Calls every shape that reads a checked file of a repository with that file, and returns the
//! hits on checked lines.

use std::path::{Path, PathBuf};
use std::str;

use crate::checkout::{self, CheckedFile};
use crate::error::{CheckoutError, FileNotCheckable};
use crate::scope::CheckedLines;
use crate::shape::{Hit, Shape};
use crate::shapes;

pub struct ShapeHit {
    /// Path below the top of the repository.
    pub file: PathBuf,
    pub shape: &'static Shape,
    pub hit: Hit,
}

pub struct UncheckedFile {
    /// Path below the top of the repository.
    pub file: PathBuf,
    pub reason: FileNotCheckable,
}

#[derive(Default)]
pub struct RepositoryFindings {
    /// Files that every shape reading them could read.
    pub checked_files: usize,
    pub hits: Vec<ShapeHit>,
    pub unchecked_files: Vec<UncheckedFile>,
}

/// The counts over every repository of the tree.
#[derive(Default)]
pub struct TreeTotals {
    pub repositories_read: usize,
    pub files_checked: usize,
    pub hits: usize,
    /// Repositories and files that could not be checked.
    pub not_checkable: usize,
}

impl TreeTotals {
    pub fn add_repository(&mut self, findings: &RepositoryFindings) {
        self.repositories_read += 1;
        self.files_checked += findings.checked_files;
        self.hits += findings.hits.len();
        self.not_checkable += findings.unchecked_files.len();
    }

    pub fn add_unchecked_repository(&mut self) {
        self.not_checkable += 1;
    }
}

pub fn check_repository(
    directory: &Path,
    lines: &CheckedLines,
) -> Result<RepositoryFindings, CheckoutError> {
    let files = checkout::read_checked_files(directory, lines, |path| {
        shapes::ALL.iter().any(|shape| (shape.reads)(path))
    })?;
    let mut findings = RepositoryFindings::default();
    for file in &files {
        let (hits, reasons) = check_file(file);
        findings.hits.extend(hits);
        if reasons.is_empty() {
            findings.checked_files += 1;
        }
        findings
            .unchecked_files
            .extend(reasons.into_iter().map(|reason| UncheckedFile {
                file: file.path.clone(),
                reason,
            }));
    }
    Ok(findings)
}

/// The hits on checked lines of every shape that reads `file`, and why shapes could not read it.
fn check_file(file: &CheckedFile) -> (Vec<ShapeHit>, Vec<FileNotCheckable>) {
    let text = match str::from_utf8(&file.content) {
        Ok(text) => text,
        Err(error) => return (Vec::new(), vec![FileNotCheckable::NotUtf8(error)]),
    };
    let mut hits = Vec::new();
    let mut reasons = Vec::new();
    for &shape in shapes::ALL.iter().filter(|shape| (shape.reads)(&file.path)) {
        match (shape.find)(text) {
            Ok(found) => hits.extend(
                found
                    .into_iter()
                    .filter(|hit| hit.lines().any(|line| file.added.contains(line)))
                    .map(|hit| ShapeHit {
                        file: file.path.clone(),
                        shape,
                        hit,
                    }),
            ),
            Err(error) => reasons.push(FileNotCheckable::NotParsed(error)),
        }
    }
    (hits, reasons)
}
