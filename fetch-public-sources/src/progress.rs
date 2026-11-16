// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The line that shows a step of the tool while it runs: a spinner, the step, a bar of the work
//! done where the amount is known, the time spent and the latest detail, such as the file being
//! read. A finished step shows the sentence that its caller wrote about the outcome. Where the
//! output is not a terminal, such as a log, only that sentence is printed.

use std::borrow::Cow;
use std::fmt;
use std::io::Read;
use std::time::Duration;

use indicatif::{ProgressBar, ProgressBarIter, ProgressStyle};

/// How often the spinner moves, so a step that waits on a long download still shows that the tool
/// runs.
const SPINNER_INTERVAL: Duration = Duration::from_millis(100);

const UNKNOWN_AMOUNT: &str = "{spinner:.cyan} {prefix:.bold} [{elapsed}] {wide_msg:.dim}";
const ITEMS: &str =
    "{spinner:.cyan} {prefix:.bold} [{bar:30.cyan/blue}] {pos}/{len} [{elapsed}] {wide_msg:.dim}";
const BYTES: &str = "{spinner:.cyan} {prefix:.bold} [{bar:30.cyan/blue}] {bytes}/{total_bytes} \
{bytes_per_sec} [{elapsed}, {eta} left]";
const FINISHED: &str = "{prefix:.green} {msg} [{elapsed}]";
const FINISHED_MARK: &str = "✓";
const BAR_CHARACTERS: &str = "=> ";

pub(crate) struct Step {
    bar: ProgressBar,
}

impl Step {
    /// A step whose amount of work is unknown, such as a run of git.
    pub(crate) fn of_unknown_amount(title: impl Into<Cow<'static, str>>) -> Self {
        Self::start(ProgressBar::new_spinner(), UNKNOWN_AMOUNT, title)
    }

    /// A step of `total` items, such as files.
    pub(crate) fn of_items(title: impl Into<Cow<'static, str>>, total: usize) -> Self {
        // `usize` is at most 64 bits wide, so the count always fits.
        Self::start(ProgressBar::new(total as u64), ITEMS, title)
    }

    /// A step that reads `total` bytes.
    pub(crate) fn of_bytes(title: impl Into<Cow<'static, str>>, total: u64) -> Self {
        Self::start(ProgressBar::new(total), BYTES, title)
    }

    fn start(bar: ProgressBar, template: &str, title: impl Into<Cow<'static, str>>) -> Self {
        bar.set_style(style(template));
        bar.set_prefix(title);
        bar.enable_steady_tick(SPINNER_INTERVAL);
        Self { bar }
    }

    /// Show `detail` after the step, in place of the detail before.
    pub(crate) fn show_detail(&self, detail: impl Into<Cow<'static, str>>) {
        self.bar.set_message(detail);
    }

    /// Count one more item as done.
    pub(crate) fn count_item(&self) {
        self.bar.inc(1);
    }

    /// `reader`, whose bytes read count as the work done.
    pub(crate) fn count_bytes_of<R: Read>(&self, reader: R) -> ProgressBarIter<R> {
        self.bar.wrap_read(reader)
    }

    /// Print `line` above the line of the step.
    pub(crate) fn print_above(&self, line: &str) {
        if self.bar.is_hidden() {
            println!("{line}");
        } else {
            self.bar.println(line);
        }
    }

    /// End the step with `outcome`, a sentence such as how many files were written.
    pub(crate) fn finish(self, outcome: String) {
        if self.bar.is_hidden() {
            println!("{outcome}");
            return;
        }
        // The outcome replaces the detail before the style changes, so no frame shows the
        // detail beside the mark.
        self.bar.set_message(outcome);
        self.bar.set_style(style(FINISHED));
        self.bar.set_prefix(FINISHED_MARK);
        self.bar.finish();
    }
}

/// A number of files in the sentence about the outcome of a step, with the noun in the form that
/// fits the number.
pub(crate) struct FileCount {
    count: usize,
    kind: Option<&'static str>,
}

impl FileCount {
    pub(crate) fn of(count: usize) -> Self {
        Self { count, kind: None }
    }

    /// Files that an `Android.bp` file declares one by one.
    pub(crate) fn declared(count: usize) -> Self {
        Self {
            count,
            kind: Some("declared"),
        }
    }
}

impl fmt::Display for FileCount {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let noun = if self.count == 1 { "file" } else { "files" };
        match self.kind {
            Some(kind) => write!(formatter, "{} {kind} {noun}", self.count),
            None => write!(formatter, "{} {noun}", self.count),
        }
    }
}

fn style(template: &str) -> ProgressStyle {
    ProgressStyle::with_template(template)
        .expect("the templates of the steps are valid")
        .progress_chars(BAR_CHARACTERS)
}
