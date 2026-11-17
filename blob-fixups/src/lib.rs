// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only
//! The fixups that extract-utils makes on a stock file, as the declaration
//! of the file lists them: methods of the `blob_fixups` of a device tree and
//! the `FIX_SONAME` argument of a file, made byte for byte as extract-utils
//! makes them. Every tool that reads or makes a declared fixup reads it
//! from here.

#![forbid(unsafe_code)]

use std::error::Error;
use std::fmt;
use std::str::FromStr;

use elf_needed::BinaryRegexReplace;
use serde::{Deserialize, Serialize};

pub use elf_needed::{ElfError, UnsupportedRegex};

/// A fixup of extract-utils, in the order of the declaration of a file.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "edit", rename_all = "snake_case", deny_unknown_fields)]
pub enum Fixup {
    /// `replace_needed(from, to)`: the needed library `from` becomes `to`.
    ReplaceNeeded { from: LibraryName, to: LibraryName },
    /// `add_needed(library)`: the file needs `library` too.
    AddNeeded { library: LibraryName },
    /// `FIX_SONAME`: the soname of the file becomes `soname`.
    SetSoname { soname: LibraryName },
    /// `binary_regex_replace(pattern, replacement)`: every match of the
    /// Python regular expression `pattern` in the bytes of the file becomes
    /// `replacement`.
    BinaryRegexReplace(RegexReplacement),
}

impl Fixup {
    /// `file` with this fixup made on it.
    ///
    /// # Errors
    ///
    /// Fails where extract-utils would fail on the file.
    pub fn make(&self, file: &[u8]) -> Result<Vec<u8>, ElfError> {
        match self {
            Self::ReplaceNeeded { from, to } => elf_needed::replace_needed(file, &from.0, &to.0),
            Self::AddNeeded { library } => elf_needed::add_needed(file, &library.0),
            Self::SetSoname { soname } => elf_needed::set_soname(file, &soname.0),
            Self::BinaryRegexReplace(replacement) => Ok(replacement.0.replace_all(file)),
        }
    }
}

/// `file` with `fixups` made on it in order.
///
/// # Errors
///
/// Fails where extract-utils would fail on the file.
pub fn make_fixups(file: Vec<u8>, fixups: &[Fixup]) -> Result<Vec<u8>, ElfError> {
    fixups.iter().try_fold(file, |file, fixup| fixup.make(&file))
}

/// The name of a library, not empty and without a NUL.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct LibraryName(String);

impl LibraryName {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InvalidLibraryName(pub String);

impl fmt::Display for InvalidLibraryName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} is not a library name: it must not be empty and not contain a NUL",
            self.0
        )
    }
}

impl Error for InvalidLibraryName {}

impl FromStr for LibraryName {
    type Err = InvalidLibraryName;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.is_empty() || text.contains('\0') {
            Err(InvalidLibraryName(text.to_owned()))
        } else {
            Ok(Self(text.to_owned()))
        }
    }
}

impl TryFrom<String> for LibraryName {
    type Error = InvalidLibraryName;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<LibraryName> for String {
    fn from(name: LibraryName) -> Self {
        name.0
    }
}

/// The pattern and the replacement of a `binary_regex_replace`, read as
/// Python reads them.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(try_from = "RegexReplacementText", into = "RegexReplacementText")]
pub struct RegexReplacement(BinaryRegexReplace);

impl RegexReplacement {
    /// # Errors
    ///
    /// Fails for a pattern or a replacement that extract-utils would read
    /// other than this crate does.
    pub fn new(pattern: &str, replacement: &str) -> Result<Self, UnsupportedRegex> {
        BinaryRegexReplace::new(pattern, replacement).map(Self)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RegexReplacementText {
    pattern: String,
    replacement: String,
}

impl TryFrom<RegexReplacementText> for RegexReplacement {
    type Error = UnsupportedRegex;

    fn try_from(text: RegexReplacementText) -> Result<Self, Self::Error> {
        Self::new(&text.pattern, &text.replacement)
    }
}

impl From<RegexReplacement> for RegexReplacementText {
    fn from(RegexReplacement(replace): RegexReplacement) -> Self {
        Self {
            pattern: replace.pattern().to_owned(),
            replacement: replace.replacement().to_owned(),
        }
    }
}
