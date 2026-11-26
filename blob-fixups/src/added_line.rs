// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only
//! The line that extract-utils adds for the `add_line_if_missing` fixup:
//! added at the end of the file read as UTF-8 text unless
//! `data.splitlines()` contains it, after a line feed where the text does
//! not end with one (`blob_fixup.add_line_if_missing_impl` of
//! `extract_utils/fixups_blob.py`,
//! <https://github.com/LineageOS/android_tools_extract-utils/blob/78ba5d58c4b06712e18bb387a2a72eac8fbc8d70/extract_utils/fixups_blob.py#L608-L623>,
//! checked 2026-11-21).

use std::error::Error;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// The characters at which `str.splitlines` of Python splits text, from
/// <https://docs.python.org/3/library/stdtypes.html#str.splitlines>, checked
/// 2026-11-21. `\r\n` is one boundary there.
const PYTHON_LINE_BOUNDARIES: [char; 10] = [
    '\n', '\r', '\u{0b}', '\u{0c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}', '\u{2029}',
];

/// A line of `add_line_if_missing`, not empty and without a character at
/// which Python splits lines, so it is found among the lines of a text
/// exactly where Python finds it.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "tsify", derive(tsify::Tsify))]
#[serde(try_from = "String", into = "String")]
pub struct TextLine(String);

impl TextLine {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `text` with this line added at its end, or `None` for empty text,
    /// where extract-utils fails. Text that has the line already is
    /// returned as it is.
    pub(crate) fn add_if_missing(&self, text: &str) -> Option<String> {
        if text
            .split(PYTHON_LINE_BOUNDARIES)
            .any(|line| line == self.0)
        {
            return Some(text.to_owned());
        }
        let line = &self.0;
        match text.chars().last()? {
            '\n' => Some(format!("{text}{line}\n")),
            _ => Some(format!("{text}\n{line}")),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InvalidTextLine(pub String);

impl fmt::Display for InvalidTextLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} is not a line: it must not be empty and not contain a line boundary",
            self.0
        )
    }
}

impl Error for InvalidTextLine {}

impl FromStr for TextLine {
    type Err = InvalidTextLine;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.is_empty() || text.contains(PYTHON_LINE_BOUNDARIES) {
            Err(InvalidTextLine(text.to_owned()))
        } else {
            Ok(Self(text.to_owned()))
        }
    }
}

impl TryFrom<String> for TextLine {
    type Error = InvalidTextLine;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<TextLine> for String {
    fn from(line: TextLine) -> Self {
        line.0
    }
}
