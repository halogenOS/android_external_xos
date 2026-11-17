// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The programs that the tool runs: git, and the filesystem tools of the devshell.

use std::ffi::{OsStr, OsString};
use std::io::{BufReader, Read, Write};
use std::panic;
use std::process::{Command, Output, Stdio};
use std::thread;

use crate::error::{CommandError, CommandFailure};
use crate::progress::Step;

/// The bytes that end a progress line: git rewrites its line after a carriage return.
const PROGRESS_LINE_ENDS: &[u8] = b"\n\r";

/// A run of `program` with `arguments`, whose output is read once it ends.
pub(crate) struct ProgramRun {
    program: OsString,
    arguments: Vec<OsString>,
    environment: Vec<(OsString, OsString)>,
}

impl ProgramRun {
    pub(crate) fn new(program: impl AsRef<OsStr>) -> Self {
        Self {
            program: program.as_ref().to_owned(),
            arguments: Vec::new(),
            environment: Vec::new(),
        }
    }

    #[must_use]
    pub(crate) fn env(mut self, name: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> Self {
        self.environment
            .push((name.as_ref().to_owned(), value.as_ref().to_owned()));
        self
    }

    #[must_use]
    pub(crate) fn arg(mut self, argument: impl AsRef<OsStr>) -> Self {
        self.arguments.push(argument.as_ref().to_owned());
        self
    }

    #[must_use]
    pub(crate) fn args<I: IntoIterator<Item = A>, A: AsRef<OsStr>>(mut self, arguments: I) -> Self {
        self.arguments.extend(
            arguments
                .into_iter()
                .map(|argument| argument.as_ref().to_owned()),
        );
        self
    }

    /// The standard output of the program, which must end successfully.
    pub(crate) fn stdout(self) -> Result<Vec<u8>, CommandError> {
        let output = self.output()?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(self.exit_error(&output))
        }
    }

    /// Run the program, which must end successfully. Its output is not needed.
    pub(crate) fn run(self) -> Result<(), CommandError> {
        self.stdout().map(|_output| ())
    }

    /// Whether the program ends with the exit code 0 or 1, the codes of a yes-or-no answer. Any
    /// other end is an error.
    pub(crate) fn answer(self) -> Result<bool, CommandError> {
        let output = self.output()?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(self.exit_error(&output)),
        }
    }

    /// The standard output of the program that reads `input`, written while the output is read,
    /// so a program that answers each line of a long input never waits on a full pipe. The
    /// program must end successfully.
    pub(crate) fn stdout_with_input(self, input: &[u8]) -> Result<Vec<u8>, CommandError> {
        let start_error = |source| self.error(CommandFailure::Start(source));
        let mut child = self
            .command()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(start_error)?;
        let stdin = child.stdin.take();
        let (output, written) = thread::scope(|scope| {
            // The pipe closes when the thread drops it, which ends the input of the program.
            let writing =
                scope.spawn(move || stdin.map_or(Ok(()), |mut stdin| stdin.write_all(input)));
            (child.wait_with_output(), writing.join())
        });
        let output = output.map_err(start_error)?;
        // A program that fails before it reads all of its input breaks the pipe, so its exit
        // tells more than the failed write.
        if !output.status.success() {
            return Err(self.exit_error(&output));
        }
        written
            .unwrap_or_else(|panic| panic::resume_unwind(panic))
            .map_err(start_error)?;
        Ok(output.stdout)
    }

    /// Run the program, which must end successfully, and show each progress line that it writes
    /// to its standard error as the detail of `step`.
    pub(crate) fn run_showing_progress(self, step: &Step) -> Result<(), CommandError> {
        let start_error = |source| self.error(CommandFailure::Start(source));
        let mut child = self
            .command()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(start_error)?;
        let mut stderr = Vec::new();
        if let Some(pipe) = child.stderr.take() {
            let mut line = Vec::new();
            for byte in BufReader::new(pipe).bytes() {
                let byte = byte.map_err(start_error)?;
                stderr.push(byte);
                if PROGRESS_LINE_ENDS.contains(&byte) {
                    if !line.trim_ascii().is_empty() {
                        step.show_detail(String::from_utf8_lossy(line.trim_ascii()).into_owned());
                    }
                    line.clear();
                } else {
                    line.push(byte);
                }
            }
        }
        let status = child.wait().map_err(start_error)?;
        if status.success() {
            Ok(())
        } else {
            Err(self.error(CommandFailure::Exit {
                status,
                stderr: String::from_utf8_lossy(&stderr).into_owned(),
            }))
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        let _configured = command
            .args(&self.arguments)
            .envs(self.environment.iter().map(|(name, value)| (name, value)));
        command
    }

    fn output(&self) -> Result<Output, CommandError> {
        self.command()
            .output()
            .map_err(|source| self.error(CommandFailure::Start(source)))
    }

    fn exit_error(&self, output: &Output) -> CommandError {
        self.error(CommandFailure::Exit {
            status: output.status,
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    fn error(&self, failure: CommandFailure) -> CommandError {
        CommandError {
            program: self.program.clone(),
            arguments: self.arguments.clone(),
            failure,
        }
    }
}
