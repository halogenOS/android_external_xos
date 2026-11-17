// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-FileCopyrightText: The LineageOS Project
// SPDX-License-Identifier: GPL-3.0-or-later AND Apache-2.0
// Changed on 2026-11-13: ported to Rust from extract_utils/fixups_blob.py of LineageOS extract-utils 78ba5d58.
// Changed on 2026-11-17: reads escaped punctuation and replacements of any length, for the
// binary_regex_replace fixup.
//! The replacement by pattern that extract-utils runs for the
//! `binary_regex_replace` fixup, `re.sub(pattern, replacement, data)` over
//! the whole file, and for a `replace_needed` whose new name is not longer
//! than the old one, with `to.ljust(len(from), '\x00')` as the replacement
//! (`blob_fixup.replace_needed` and `binary_regex_replace_impl` of
//! `extract_utils/fixups_blob.py`).
//!
//! This is a port of those two functions of `LineageOS` extract-utils,
//! licensed under the Apache License, version 2.0 (`LICENSE-APACHE-2.0.txt`
//! of this crate), from
//! <https://github.com/LineageOS/android_tools_extract-utils/blob/78ba5d58c4b06712e18bb387a2a72eac8fbc8d70/extract_utils/fixups_blob.py#L115-L126>
//! and
//! <https://github.com/LineageOS/android_tools_extract-utils/blob/78ba5d58c4b06712e18bb387a2a72eac8fbc8d70/extract_utils/fixups_blob.py#L527-L543>,
//! checked 2026-11-13.

use std::error::Error;
use std::fmt;

/// The characters that a Python pattern reads as other than themselves,
/// except `.`, which matches any byte but a line feed, and the backslash,
/// which makes the punctuation after it match itself.
const PATTERN_SYNTAX: &[u8] = b"^$*+?{}[]|()";

const ESCAPE: u8 = b'\\';

/// One byte of the pattern: itself, or any byte but a line feed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PatternByte {
    Literal(u8),
    AnyButLineFeed,
}

impl PatternByte {
    fn matches(self, byte: u8) -> bool {
        match self {
            Self::Literal(literal) => byte == literal,
            Self::AnyButLineFeed => byte != b'\n',
        }
    }
}

/// A Python regular expression over the bytes of a file and the bytes that
/// replace each of its matches, for the patterns of literal characters, `.`
/// and a backslash before punctuation, and replacements without a
/// backslash.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BinaryRegexReplace {
    pattern: String,
    replacement: String,
    pattern_bytes: Vec<PatternByte>,
}

/// A pattern or a replacement that [`BinaryRegexReplace`] does not read as
/// Python reads it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UnsupportedRegex {
    /// The pattern is empty, not ASCII, or has syntax other than `.` and a
    /// backslash before punctuation.
    Pattern(String),
    /// The replacement is not ASCII or has a backslash, which starts an
    /// escape or a group reference.
    Replacement(String),
}

impl fmt::Display for UnsupportedRegex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pattern(pattern) => write!(
                f,
                "the pattern {pattern:?} is not made of literal ASCII characters, . and a \
                 backslash before punctuation"
            ),
            Self::Replacement(replacement) => write!(
                f,
                "the replacement {replacement:?} is not ASCII without a backslash"
            ),
        }
    }
}

impl Error for UnsupportedRegex {}

impl BinaryRegexReplace {
    /// The replacement of every match of `pattern` by `replacement`.
    ///
    /// # Errors
    ///
    /// Fails for a pattern or a replacement that this port does not read
    /// as Python reads it.
    pub fn new(pattern: &str, replacement: &str) -> Result<Self, UnsupportedRegex> {
        let unsupported = || UnsupportedRegex::Pattern(pattern.to_owned());
        if !pattern.is_ascii() || pattern.is_empty() {
            return Err(unsupported());
        }
        if !replacement.is_ascii() || replacement.contains('\\') {
            return Err(UnsupportedRegex::Replacement(replacement.to_owned()));
        }
        let mut bytes = pattern.bytes();
        let mut pattern_bytes = Vec::new();
        while let Some(byte) = bytes.next() {
            pattern_bytes.push(match byte {
                b'.' => PatternByte::AnyButLineFeed,
                ESCAPE => match bytes.next() {
                    Some(escaped) if !escaped.is_ascii_alphanumeric() => {
                        PatternByte::Literal(escaped)
                    }
                    _ => return Err(unsupported()),
                },
                syntax if PATTERN_SYNTAX.contains(&syntax) => return Err(unsupported()),
                literal => PatternByte::Literal(literal),
            });
        }
        Ok(Self {
            pattern: pattern.to_owned(),
            replacement: replacement.to_owned(),
            pattern_bytes,
        })
    }

    #[must_use]
    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    #[must_use]
    pub fn replacement(&self) -> &str {
        &self.replacement
    }

    /// `data` with every match of the pattern replaced, matched from the
    /// front without overlap.
    #[must_use]
    pub fn replace_all(&self, data: &[u8]) -> Vec<u8> {
        let len = self.pattern_bytes.len();
        let mut replaced = Vec::with_capacity(data.len());
        let mut start = 0;
        while let Some(&byte) = data.get(start) {
            if data
                .get(start..start + len)
                .is_some_and(|window| self.matches(window))
            {
                replaced.extend_from_slice(self.replacement.as_bytes());
                start += len;
            } else {
                replaced.push(byte);
                start += 1;
            }
        }
        replaced
    }

    fn matches(&self, window: &[u8]) -> bool {
        window
            .iter()
            .zip(&self.pattern_bytes)
            .all(|(byte, expected)| expected.matches(*byte))
    }
}
