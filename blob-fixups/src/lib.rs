// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only
//! The fixups that extract-utils makes on a stock file, as the declaration
//! of the file lists them: methods of the `blob_fixups` of a device tree and
//! the `FIX_SONAME` argument of a file, made byte for byte as extract-utils
//! makes them. Every tool that reads or makes a declared fixup reads it
//! from here.

#![forbid(unsafe_code)]

mod added_line;
mod text_regex;

use std::error::Error;
use std::fmt;
use std::str::{FromStr, Utf8Error};

use elf_needed::BinaryRegexReplace;
use serde::{Deserialize, Serialize};
use text_regex::TextRegexReplace;

pub use added_line::{InvalidTextLine, TextLine};
pub use elf_needed::{ElfError, UnsupportedRegex};
pub use text_regex::UnsupportedTextRegex;

/// A fixup of extract-utils, in the order of the declaration of a file.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "tsify", derive(tsify::Tsify))]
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
    /// `regex_replace(pattern, replacement)`: every match of the Python
    /// regular expression `pattern` in the text of the file becomes
    /// `replacement`.
    RegexReplace(TextRegexReplacement),
    /// `add_line_if_missing(line)`: `line` is added at the end of the text of
    /// the file unless one of its lines is `line`.
    AddLineIfMissing { line: TextLine },
}

impl Fixup {
    /// `file` with this fixup made on it.
    ///
    /// # Errors
    ///
    /// Fails where extract-utils would fail on the file.
    pub fn make(&self, file: &[u8]) -> Result<Vec<u8>, FixupError> {
        match self {
            Self::ReplaceNeeded { from, to } => {
                Ok(elf_needed::replace_needed(file, &from.0, &to.0)?)
            }
            Self::AddNeeded { library } => Ok(elf_needed::add_needed(file, &library.0)?),
            Self::SetSoname { soname } => Ok(elf_needed::set_soname(file, &soname.0)?),
            Self::BinaryRegexReplace(replacement) => Ok(replacement.0.replace_all(file)),
            Self::RegexReplace(replacement) => {
                Ok(replacement.0.replace_all(read_text(file)?).into_bytes())
            }
            Self::AddLineIfMissing { line } => line
                .add_if_missing(read_text(file)?)
                .map(String::into_bytes)
                .ok_or(FixupError::EmptyText),
        }
    }
}

/// `file` read as UTF-8 text, as extract-utils reads it for a text fixup.
fn read_text(file: &[u8]) -> Result<&str, FixupError> {
    std::str::from_utf8(file).map_err(FixupError::NotUtf8)
}

/// A fixup that cannot be made on a file, where extract-utils fails too.
#[derive(Debug)]
pub enum FixupError {
    /// An ELF fixup found no ELF file that it can edit.
    Elf(ElfError),
    /// A text fixup found bytes that are not UTF-8.
    NotUtf8(Utf8Error),
    /// `add_line_if_missing` found an empty file, which has no last
    /// character to put the line after.
    EmptyText,
}

impl fmt::Display for FixupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Elf(source) => write!(f, "{source}"),
            Self::NotUtf8(source) => write!(f, "the file is not UTF-8 text: {source}"),
            Self::EmptyText => write!(f, "the file is empty, so no line can be added to it"),
        }
    }
}

impl Error for FixupError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Elf(source) => Some(source),
            Self::NotUtf8(source) => Some(source),
            Self::EmptyText => None,
        }
    }
}

impl From<ElfError> for FixupError {
    fn from(source: ElfError) -> Self {
        Self::Elf(source)
    }
}

/// `file` with `fixups` made on it in order.
///
/// # Errors
///
/// Fails where extract-utils would fail on the file.
pub fn make_fixups(file: Vec<u8>, fixups: &[Fixup]) -> Result<Vec<u8>, FixupError> {
    fixups.iter().try_fold(file, |file, fixup| fixup.make(&file))
}

/// The name of a library, not empty and without a NUL.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "tsify", derive(tsify::Tsify))]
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
#[cfg_attr(feature = "tsify", derive(tsify::Tsify), tsify(type = "RegexReplacementText"))]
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
#[cfg_attr(feature = "tsify", derive(tsify::Tsify))]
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

/// The pattern and the replacement of a `regex_replace`, read as Python
/// reads them.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "tsify", derive(tsify::Tsify), tsify(type = "RegexReplacementText"))]
#[serde(try_from = "RegexReplacementText", into = "RegexReplacementText")]
pub struct TextRegexReplacement(TextRegexReplace);

impl TextRegexReplacement {
    /// # Errors
    ///
    /// Fails for a pattern or a replacement that extract-utils would read
    /// other than this crate does.
    pub fn new(pattern: &str, replacement: &str) -> Result<Self, UnsupportedTextRegex> {
        TextRegexReplace::new(pattern, replacement).map(Self)
    }
}

impl TryFrom<RegexReplacementText> for TextRegexReplacement {
    type Error = UnsupportedTextRegex;

    fn try_from(text: RegexReplacementText) -> Result<Self, Self::Error> {
        Self::new(&text.pattern, &text.replacement)
    }
}

impl From<TextRegexReplacement> for RegexReplacementText {
    fn from(TextRegexReplacement(replace): TextRegexReplacement) -> Self {
        Self {
            pattern: replace.pattern().to_owned(),
            replacement: replace.replacement().to_owned(),
        }
    }
}
