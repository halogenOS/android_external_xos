// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! AIDL files read into a syntax tree, for the shapes that look for AIDL declarations.

use aidl_parser::ast::Aidl;
use aidl_parser::diagnostic::Diagnostic;
use aidl_parser::{ParseFileResult, Parser};

use crate::error::{NotParsed, SyntaxProblem};

/// Reads `text` into a syntax tree that contains every element of the file. A skipped element is
/// missing from the tree. The other diagnostics come from resolving imports and types across
/// files, and every file parsed alone has them.
pub fn parse(text: &str) -> Result<Aidl, NotParsed> {
    let mut parser = Parser::new();
    parser.add_content((), text);
    let ParseFileResult {
        ast, diagnostics, ..
    } = parser.validate().remove(&()).ok_or(NotParsed::NoResult)?;
    let skipped: Vec<SyntaxProblem> = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.skipped.is_some())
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

fn syntax_problem(diagnostic: &Diagnostic) -> SyntaxProblem {
    let (line, column) = diagnostic.range.start.line_col;
    SyntaxProblem {
        line,
        column,
        message: diagnostic.message.clone(),
    }
}
