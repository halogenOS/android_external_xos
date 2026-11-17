// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-FileCopyrightText: The LineageOS Project
// SPDX-License-Identifier: GPL-3.0-or-later AND Apache-2.0
// Changed on 2026-11-13: ported to Rust from extract_utils/fixups_blob.py of LineageOS extract-utils 78ba5d58.
//! The replacement by pattern that extract-utils runs for a `replace_needed`
//! whose new name is not longer than the old one:
//! `re.sub(from.encode(), to.ljust(len(from), '\x00').encode(), data)` over
//! the whole file (`blob_fixup.replace_needed` and
//! `binary_regex_replace_impl` of `extract_utils/fixups_blob.py`).
//!
//! This is a port of those two functions of `LineageOS` extract-utils,
//! licensed under the Apache License, version 2.0 (`LICENSE-APACHE-2.0.txt`
//! of this crate), from
//! <https://github.com/LineageOS/android_tools_extract-utils/blob/78ba5d58c4b06712e18bb387a2a72eac8fbc8d70/extract_utils/fixups_blob.py#L115-L126>
//! and
//! <https://github.com/LineageOS/android_tools_extract-utils/blob/78ba5d58c4b06712e18bb387a2a72eac8fbc8d70/extract_utils/fixups_blob.py#L527-L543>,
//! checked 2026-11-13.

use crate::ElfError;

/// The characters that a Python pattern reads as other than themselves,
/// except `.`, which the names of libraries carry and which matches any
/// byte but a line feed.
const PATTERN_SYNTAX: &[u8] = b"^$*+?{}[]\\|()";

/// One byte of the pattern: itself, or any byte but a line feed.
#[derive(Clone, Copy)]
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

/// `data` with every match of the pattern `from` replaced by `to` padded
/// with zero bytes to the length of `from`, matched from the front without
/// overlap. `to` is not longer than `from`.
pub(crate) fn replace_by_pattern(data: &[u8], from: &str, to: &str) -> Result<Vec<u8>, ElfError> {
    let unsupported = |name: &str| ElfError::UnsupportedName {
        name: name.to_owned(),
    };
    if !from.is_ascii()
        || from.is_empty()
        || from.bytes().any(|byte| PATTERN_SYNTAX.contains(&byte))
    {
        return Err(unsupported(from));
    }
    // A backslash in the replacement starts an escape or a group reference.
    if !to.is_ascii() || to.contains('\\') {
        return Err(unsupported(to));
    }
    let pattern: Vec<PatternByte> = from
        .bytes()
        .map(|byte| match byte {
            b'.' => PatternByte::AnyButLineFeed,
            literal => PatternByte::Literal(literal),
        })
        .collect();
    let mut replacement = to.as_bytes().to_vec();
    replacement.resize(pattern.len(), 0);
    let mut replaced = data.to_vec();
    let mut start = 0;
    while let Some(window) = replaced.get(start..start + pattern.len()) {
        if window
            .iter()
            .zip(&pattern)
            .all(|(byte, expected)| expected.matches(*byte))
        {
            replaced[start..start + pattern.len()].copy_from_slice(&replacement);
            start += pattern.len();
        } else {
            start += 1;
        }
    }
    Ok(replaced)
}
