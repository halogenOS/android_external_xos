// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! AIDL files read into a syntax tree, for the shapes that look for AIDL declarations.

use aidl_parser::ast::Aidl;
use aidl_parser::diagnostic::{Diagnostic, DiagnosticKind};
use aidl_parser::{ParseFileResult, Parser};

use crate::error::{NotParsed, SyntaxProblem};

/// Message starts of the diagnostics with which aidl-parser 0.12.3 skips an element it could not
/// read (`Diagnostic::from_error_recovery` in its `src/aidl.lalrpop`, lines 74, 106, 137 and
/// 167). The skipped element is missing from the syntax tree. The other diagnostics come from
/// resolving imports and types across files, and every file parsed alone has them.
const SKIPPED_ELEMENT_MESSAGES: [&str; 4] = [
    "Invalid item",
    "Invalid interface element",
    "Invalid parcelable element",
    "Invalid enum element",
];

/// Reads `text` into a syntax tree that contains every element of the file.
pub fn parse(text: &str) -> Result<Aidl, NotParsed> {
    let mut parser = Parser::new();
    parser.add_content((), text);
    let ParseFileResult {
        ast, diagnostics, ..
    } = parser.validate().remove(&()).ok_or(NotParsed::NoResult)?;
    let skipped: Vec<SyntaxProblem> = diagnostics
        .iter()
        .filter(|diagnostic| is_skipped_element(diagnostic))
        .map(syntax_problem)
        .collect();
    match ast {
        Some(aidl) if skipped.is_empty() => Ok(aidl),
        Some(_) => Err(NotParsed::Syntax(skipped)),
        None => Err(NotParsed::Syntax(
            diagnostics.iter().map(syntax_problem).collect(),
        )),
    }
}

fn is_skipped_element(diagnostic: &Diagnostic) -> bool {
    diagnostic.kind == DiagnosticKind::Error
        && SKIPPED_ELEMENT_MESSAGES
            .iter()
            .any(|start| diagnostic.message.starts_with(start))
}

fn syntax_problem(diagnostic: &Diagnostic) -> SyntaxProblem {
    let (line, column) = diagnostic.range.start.line_col;
    SyntaxProblem {
        line,
        column,
        message: diagnostic.message.clone(),
    }
}
