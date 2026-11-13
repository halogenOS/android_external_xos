// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! What a shape module offers to the core, and what it returns for a file.

use std::iter;
use std::path::Path;

use crate::error::NotParsed;

/// A code shape rejected before, with the rule that it breaks.
pub struct Shape {
    pub rule: Rule,
    /// Whether a file at the given path below the top of its repository can contain the shape.
    /// The core reads only such files.
    pub reads: fn(&Path) -> bool,
    /// Finds the shape anywhere in the text of a file. The core shows a hit only when one of its
    /// lines was added.
    pub find: fn(&str) -> Result<Vec<Hit>, NotParsed>,
}

pub struct Rule {
    /// Name of the shape, printed in front of each hit.
    pub name: &'static str,
    pub text: &'static str,
    /// Each document and section that states the rule.
    pub sources: &'static [&'static str],
}

pub struct Hit {
    /// The declaration at whose line the hit is shown.
    pub declaration: Declaration,
    /// Further declarations that make up the shape, such as the second method of a pair.
    pub other_declarations: Vec<Declaration>,
    /// The declaration that fits in place of the hit.
    pub fits: String,
}

impl Hit {
    pub fn lines(&self) -> impl Iterator<Item = usize> {
        iter::once(&self.declaration)
            .chain(&self.other_declarations)
            .map(|declaration| declaration.line)
    }
}

pub struct Declaration {
    pub kind: DeclarationKind,
    pub name: String,
    /// Line of the name, counted from 1.
    pub line: usize,
}

#[derive(Clone, Copy)]
pub enum DeclarationKind {
    Interface,
    Method,
}
