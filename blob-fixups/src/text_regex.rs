// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only
//! The replacement by pattern that extract-utils runs for the `regex_replace`
//! fixup: `re.sub(pattern, replacement, data)` over the file read as UTF-8
//! text (`blob_fixup.regex_replace_impl` of `extract_utils/fixups_blob.py`,
//! <https://github.com/LineageOS/android_tools_extract-utils/blob/78ba5d58c4b06712e18bb387a2a72eac8fbc8d70/extract_utils/fixups_blob.py#L505-L521>,
//! checked 2026-11-21).
//!
//! A pattern is accepted only with the syntax that Python and this crate
//! read alike: characters, escaped characters, `.`, bracketed classes of
//! characters and ranges, groups, alternation, repetition, `^`, and `$` at
//! its end. Python reads that `$` as the end of the text or the position
//! before a line feed that ends the text, so a line feed matched there is
//! kept.

use std::error::Error;
use std::fmt;

use regex_automata::meta::{BuildError, Regex};
use regex_syntax::ast::{self, AssertionKind, Ast, ClassSet, ClassSetItem, GroupKind, LiteralKind};
use regex_syntax::hir::{self, Hir, Look};

#[derive(Clone, Debug)]
pub struct TextRegexReplace {
    pattern: String,
    replacement: String,
    regex: Regex,
    /// The group of the line feed that ends the text, for a pattern ending in
    /// `$` that matched before that line feed.
    final_line_feed: Option<usize>,
}

/// A pattern or a replacement of `regex_replace` that [`TextRegexReplace`]
/// does not read as Python reads it.
#[derive(Clone, Debug)]
pub enum UnsupportedTextRegex {
    /// The pattern is no regular expression that this crate reads.
    Unparsable {
        pattern: String,
        source: Box<regex_syntax::Error>,
    },
    /// The pattern has syntax that Python reads otherwise.
    ReadOtherwiseByPython(String),
    /// The pattern matches empty text, where `re.sub` and this crate differ.
    MatchesEmptyText(String),
    /// The pattern has no group number left for the line feed before `$`.
    TooManyGroups(String),
    /// The regular expression of the pattern could not be built.
    Unbuildable {
        pattern: String,
        source: Box<BuildError>,
    },
    /// The replacement has a backslash, which starts an escape or a group
    /// reference.
    Replacement(String),
}

impl fmt::Display for UnsupportedTextRegex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unparsable { pattern, source } => {
                write!(f, "the pattern {pattern:?} cannot be read: {source}")
            }
            Self::ReadOtherwiseByPython(pattern) => write!(
                f,
                "the pattern {pattern:?} is not made of characters, escaped characters, ., \
                 classes of characters and ranges, groups, alternation, repetition, ^ and $ at \
                 its end"
            ),
            Self::MatchesEmptyText(pattern) => {
                write!(f, "the pattern {pattern:?} matches empty text")
            }
            Self::TooManyGroups(pattern) => {
                write!(f, "the pattern {pattern:?} has too many groups")
            }
            Self::Unbuildable { pattern, source } => {
                write!(f, "the pattern {pattern:?} cannot be built: {source}")
            }
            Self::Replacement(replacement) => {
                write!(f, "the replacement {replacement:?} has a backslash")
            }
        }
    }
}

impl Error for UnsupportedTextRegex {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Unparsable { source, .. } => Some(&**source),
            Self::Unbuildable { source, .. } => Some(&**source),
            Self::ReadOtherwiseByPython(_)
            | Self::MatchesEmptyText(_)
            | Self::TooManyGroups(_)
            | Self::Replacement(_) => None,
        }
    }
}

impl TextRegexReplace {
    /// The replacement of every match of `pattern` by `replacement`.
    ///
    /// # Errors
    ///
    /// Fails for a pattern or a replacement that this crate does not read as
    /// Python reads it.
    pub fn new(pattern: &str, replacement: &str) -> Result<Self, UnsupportedTextRegex> {
        if replacement.contains('\\') {
            return Err(UnsupportedTextRegex::Replacement(replacement.to_owned()));
        }
        let unparsable = |source: regex_syntax::Error| UnsupportedTextRegex::Unparsable {
            pattern: pattern.to_owned(),
            source: Box::new(source),
        };
        let parsed = ast::parse::Parser::new()
            .parse(pattern)
            .map_err(|error| unparsable(error.into()))?;
        let (body, ends_with_end_anchor) = without_end_anchor(parsed);
        if !reads_as_python(&body) {
            return Err(UnsupportedTextRegex::ReadOtherwiseByPython(
                pattern.to_owned(),
            ));
        }
        let body = hir::translate::Translator::new()
            .translate(pattern, &body)
            .map_err(|error| unparsable(error.into()))?;
        if body.properties().minimum_len().is_none_or(|len| len == 0) {
            return Err(UnsupportedTextRegex::MatchesEmptyText(pattern.to_owned()));
        }
        let final_line_feed =
            ends_with_end_anchor.then(|| body.properties().explicit_captures_len() + 1);
        let whole = match final_line_feed {
            Some(group) => {
                let group = u32::try_from(group)
                    .map_err(|_| UnsupportedTextRegex::TooManyGroups(pattern.to_owned()))?;
                Hir::concat(vec![body, optional_line_feed(group), Hir::look(Look::End)])
            }
            None => body,
        };
        let regex = Regex::builder().build_from_hir(&whole).map_err(|source| {
            UnsupportedTextRegex::Unbuildable {
                pattern: pattern.to_owned(),
                source: Box::new(source),
            }
        })?;
        Ok(Self {
            pattern: pattern.to_owned(),
            replacement: replacement.to_owned(),
            regex,
            final_line_feed,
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

    /// `text` with every match of the pattern replaced, matched from the
    /// front without overlap.
    #[must_use]
    pub fn replace_all(&self, text: &str) -> String {
        let mut replaced = String::with_capacity(text.len());
        let mut copied = 0;
        for captures in self.regex.captures_iter(text) {
            let Some(found) = captures.get_match() else {
                continue;
            };
            replaced.push_str(&text[copied..found.start()]);
            replaced.push_str(&self.replacement);
            if let Some(line_feed) = self
                .final_line_feed
                .and_then(|group| captures.get_group(group))
            {
                replaced.push_str(&text[line_feed.range()]);
            }
            copied = found.end();
        }
        replaced.push_str(&text[copied..]);
        replaced
    }
}

impl PartialEq for TextRegexReplace {
    fn eq(&self, other: &Self) -> bool {
        self.pattern == other.pattern && self.replacement == other.replacement
    }
}

impl Eq for TextRegexReplace {}

/// `pattern` without the `$` that ends it, and whether it had one.
fn without_end_anchor(mut pattern: Ast) -> (Ast, bool) {
    let end_anchor = match &mut pattern {
        Ast::Concat(concat) if concat.asts.last().is_some_and(is_end_anchor) => concat.asts.pop(),
        _ => None,
    };
    (pattern, end_anchor.is_some())
}

fn is_end_anchor(pattern: &Ast) -> bool {
    matches!(pattern, Ast::Assertion(assertion) if assertion.kind == AssertionKind::EndLine)
}

/// The group numbered `group` that matches a line feed or nothing, preferring
/// the line feed.
fn optional_line_feed(group: u32) -> Hir {
    Hir::capture(hir::Capture {
        index: group,
        name: None,
        sub: Box::new(Hir::repetition(hir::Repetition {
            min: 0,
            max: Some(1),
            greedy: true,
            sub: Box::new(Hir::literal(*b"\n")),
        })),
    })
}

/// Whether Python reads `pattern` as this crate does, with `^` as the start
/// of the text. A `$` left in `pattern` is not at the end of the whole
/// pattern, where only Python reads it as the end of the text.
fn reads_as_python(pattern: &Ast) -> bool {
    match pattern {
        Ast::Empty(_) | Ast::Dot(_) => true,
        Ast::Literal(literal) => is_python_literal(literal),
        Ast::Assertion(assertion) => assertion.kind == AssertionKind::StartLine,
        Ast::ClassBracketed(class) => {
            matches!(&class.kind, ClassSet::Item(item) if is_python_class_item(item))
        }
        Ast::Repetition(repetition) => reads_as_python(&repetition.ast),
        Ast::Group(group) => {
            let plain = match &group.kind {
                GroupKind::CaptureIndex(_) => true,
                GroupKind::NonCapturing(flags) => flags.items.is_empty(),
                GroupKind::CaptureName { .. } => false,
            };
            plain && reads_as_python(&group.ast)
        }
        Ast::Alternation(alternation) => alternation.asts.iter().all(reads_as_python),
        Ast::Concat(concat) => concat.asts.iter().all(reads_as_python),
        Ast::Flags(_) | Ast::ClassUnicode(_) | Ast::ClassPerl(_) => false,
    }
}

fn is_python_class_item(item: &ClassSetItem) -> bool {
    match item {
        ClassSetItem::Literal(literal) => is_python_literal(literal),
        ClassSetItem::Range(range) => {
            is_python_literal(&range.start) && is_python_literal(&range.end)
        }
        ClassSetItem::Union(union) => union.items.iter().all(is_python_class_item),
        ClassSetItem::Empty(_)
        | ClassSetItem::Ascii(_)
        | ClassSetItem::Unicode(_)
        | ClassSetItem::Perl(_)
        | ClassSetItem::Bracketed(_) => false,
    }
}

/// Whether Python reads `literal` as the same character: written as it is,
/// escaped punctuation, or an escape such as `\n`.
fn is_python_literal(literal: &ast::Literal) -> bool {
    matches!(
        literal.kind,
        LiteralKind::Verbatim
            | LiteralKind::Meta
            | LiteralKind::Superfluous
            | LiteralKind::Special(_)
    )
}
