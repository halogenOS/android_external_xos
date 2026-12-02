// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! Why the files of the public sources could not be placed, and the message shown for each case.

use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::ops::Range;
use std::path::PathBuf;
use std::process::ExitStatus;

use blob_fixups::FixupError;
use byte_delta::DeltaFault;
use image_archive::ArchiveError;
use stock_package::{CopyFileError, PackageError};

use crate::declarations::ModuleReference;
use crate::digest::Sha256Digest;

/// Why the files of the public sources could not be placed or their deltas written.
#[derive(Debug)]
pub(crate) enum FetchError {
    CurrentDirectory {
        source: io::Error,
    },
    /// No directory above the current one has the directory of repo, so there is no tree for the
    /// cache.
    NotInTree {
        dir: PathBuf,
    },
    Cache {
        path: PathBuf,
        source: io::Error,
    },
    Declarations(DeclarationError),
    UnknownSource {
        file: PathBuf,
        source: String,
    },
    /// A declaration names a whole partition image of an OTA package, of which the tool reads only
    /// the files in the images.
    WholeImageOfOtaPackage {
        file: PathBuf,
        source: String,
    },
    /// The default source of a package is not a git repository, whose whole tree the package is.
    DefaultSourceNotGit {
        dir: PathBuf,
        source: String,
    },
    /// A file of an archive declares no SHA-256, so its bytes cannot be checked.
    NoDeclaredSha256 {
        file: PathBuf,
    },
    Command(CommandError),
    Download {
        url: String,
        source: Box<ureq::Error>,
    },
    /// The server answered a range request with another status than 206.
    RangeRefused {
        url: String,
        status: u16,
    },
    /// The body of the response to the request for `range` ended at `end`.
    RangeEndedEarly {
        url: String,
        range: Range<u64>,
        end: u64,
    },
    PartDiffers {
        url: String,
        listed: Sha256Digest,
        found: Sha256Digest,
    },
    NotInSource {
        source: String,
        path: String,
    },
    /// The image archive of the source `source` could not be opened, or an image not unpacked
    /// from it.
    ImageArchive {
        source: String,
        error: ArchiveError,
    },
    /// The OTA package of the source `source` could not be opened, or a file not found in it.
    OtaPackage {
        source: String,
        error: Box<PackageError>,
    },
    OtaPackageCopy {
        source: String,
        error: CopyFileError,
    },
    /// The image of a partition in an image archive has neither erofs nor ext4.
    UnknownFilesystem {
        partition: String,
    },
    FileDiffers {
        file: PathBuf,
        listed: Sha256Digest,
        found: Sha256Digest,
    },
    SizeDiffers {
        file: PathBuf,
        listed: u64,
        found: u64,
    },
    Tree {
        path: PathBuf,
        source: io::Error,
    },
    DeltaFile {
        delta: PathBuf,
        source: serde_json::Error,
    },
    Delta {
        delta: PathBuf,
        fault: DeltaFault,
    },
    /// A fixup that the declaration of `file` lists cannot be made on its public copy.
    Fixup {
        file: PathBuf,
        source: FixupError,
    },
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CurrentDirectory { source } => {
                write!(f, "could not read the current directory: {source}")
            }
            Self::NotInTree { dir } => write!(
                f,
                "{} is not in a tree that repo manages, so there is no tree for the cache of \
                 downloads",
                dir.display()
            ),
            Self::Cache { path, source } => {
                write!(f, "could not use the cache at {}: {source}", path.display())
            }
            Self::Declarations(source) => source.fmt(f),
            Self::UnknownSource { file, source } => write!(
                f,
                "{} comes from the public source {source}, which no Android.bp file read declares",
                file.display()
            ),
            Self::WholeImageOfOtaPackage { file, source } => write!(
                f,
                "{} is a whole partition image of the OTA package {source}, and only the files \
                 in its images can be read",
                file.display()
            ),
            Self::DefaultSourceNotGit { dir, source } => write!(
                f,
                "the package {} has the default public source {source}, which is not a git \
                 repository",
                dir.display()
            ),
            Self::NoDeclaredSha256 { file } => write!(
                f,
                "{} comes from an archive and declares no sha256 to check it against",
                file.display()
            ),
            Self::Command(source) => source.fmt(f),
            Self::Download { url, source } => write!(f, "could not download {url}: {source}"),
            Self::RangeRefused { url, status } => write!(
                f,
                "{url} answered a request for a range of its bytes with the status {status}"
            ),
            Self::RangeEndedEarly { url, range, end } => write!(
                f,
                "the bytes {}..{} of {url} ended at byte {end}",
                range.start, range.end
            ),
            Self::PartDiffers { url, listed, found } => write!(
                f,
                "{url} has the SHA-256 {found}, and its public_source declares {listed}"
            ),
            Self::NotInSource { source, path } => {
                write!(f, "the public source {source} has no file {path}")
            }
            Self::ImageArchive { source, error } => {
                write!(f, "the image archive of {source}: {error}")
            }
            Self::OtaPackage { source, error } => write!(f, "the OTA package of {source}: {error}"),
            Self::OtaPackageCopy { source, error } => {
                write!(f, "the OTA package of {source}: {error}")
            }
            Self::UnknownFilesystem { partition } => write!(
                f,
                "the {partition} image of the image archive has neither erofs nor ext4"
            ),
            Self::FileDiffers {
                file,
                listed,
                found,
            } => write!(
                f,
                "the public copy of {} has the SHA-256 {found}, and its declaration names {listed}",
                file.display()
            ),
            Self::SizeDiffers {
                file,
                listed,
                found,
            } => write!(
                f,
                "the public copy of {} has {found} bytes, and its declaration names {listed}",
                file.display()
            ),
            Self::Tree { path, source } => write!(f, "{}: {source}", path.display()),
            Self::DeltaFile { delta, source } => {
                write!(f, "{} is no delta file: {source}", delta.display())
            }
            Self::Delta { delta, fault } => write!(f, "{}: {fault}", delta.display()),
            Self::Fixup { file, source } => write!(
                f,
                "a fixup that the declaration of {} lists cannot be made on its public copy: \
                 {source}",
                file.display()
            ),
        }
    }
}

impl Error for FetchError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::CurrentDirectory { source }
            | Self::Cache { source, .. }
            | Self::Tree { source, .. } => Some(source),
            Self::Declarations(source) => Some(source),
            Self::Command(source) => Some(source),
            Self::Download { source, .. } => Some(&**source),
            Self::DeltaFile { source, .. } => Some(source),
            Self::Delta { fault, .. } => Some(fault),
            Self::Fixup { source, .. } => Some(source),
            Self::ImageArchive { error, .. } => Some(error),
            Self::OtaPackage { error, .. } => Some(error),
            Self::OtaPackageCopy { error, .. } => Some(error),
            Self::NotInTree { .. }
            | Self::UnknownSource { .. }
            | Self::WholeImageOfOtaPackage { .. }
            | Self::DefaultSourceNotGit { .. }
            | Self::NoDeclaredSha256 { .. }
            | Self::RangeRefused { .. }
            | Self::RangeEndedEarly { .. }
            | Self::PartDiffers { .. }
            | Self::NotInSource { .. }
            | Self::UnknownFilesystem { .. }
            | Self::FileDiffers { .. }
            | Self::SizeDiffers { .. } => None,
        }
    }
}

impl From<DeclarationError> for FetchError {
    fn from(error: DeclarationError) -> Self {
        Self::Declarations(error)
    }
}

impl From<CommandError> for FetchError {
    fn from(error: CommandError) -> Self {
        Self::Command(error)
    }
}

/// Why an Android.bp file could not be read.
#[derive(Debug)]
pub(crate) struct DeclarationError {
    pub(crate) file: PathBuf,
    pub(crate) fault: DeclarationFault,
}

#[derive(Debug)]
pub(crate) enum DeclarationFault {
    Unreadable(io::Error),
    /// The message of the Blueprint parser.
    Unparsable(String),
    Property {
        property: String,
        fault: PropertyFault,
    },
    /// A `public_source` module declares neither `git`, `archive` nor `image_archive_parts`.
    NoLocation,
    NoPrebuiltFile,
    SeveralPrebuiltFiles,
    DuplicateSource(String),
    DuplicateFile(PathBuf),
    DuplicateFilegroup(ModuleReference),
    /// No filegroup of the directories read has the name of a delta.
    UnknownFilegroup(ModuleReference),
    /// The filegroup of a delta lists more or fewer files than one.
    FilegroupNotOneFile(ModuleReference),
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum PropertyFault {
    Missing,
    NotString,
    NotStringList,
    NoDirectory,
    NotPackageDirectory,
    Select,
    NotMap,
    NotSha256,
    NotSize,
    NotModuleReference,
    NotFixups,
}

impl fmt::Display for DeclarationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let file = self.file.display();
        match &self.fault {
            DeclarationFault::Unreadable(source) => write!(f, "could not read {file}: {source}"),
            DeclarationFault::Unparsable(message) => {
                write!(f, "could not parse {file}: {message}")
            }
            DeclarationFault::Property { property, fault } => {
                let fault = match fault {
                    PropertyFault::Missing => "is missing",
                    PropertyFault::NotString => "is not a string",
                    PropertyFault::NotStringList => "is not a list of strings",
                    PropertyFault::NoDirectory => {
                        "lists no directory. Leave it out to cover the whole package"
                    }
                    PropertyFault::NotPackageDirectory => {
                        "lists a path that is no directory below the package, such as \
                         proprietary. Write each directory relative to the package, with names \
                         joined by single slashes, without . or .., a slash at the end or white \
                         space"
                    }
                    PropertyFault::Select => {
                        "is a select(), whose value depends on the configuration of the build, \
                         which fetch-public-sources does not know. Write the value without \
                         select()"
                    }
                    PropertyFault::NotMap => "is not a map",
                    PropertyFault::NotSha256 => "is not 64 lowercase hexadecimal digits",
                    PropertyFault::NotSize => "is not a length in bytes",
                    PropertyFault::NotModuleReference => {
                        "starts with // but is not //<namespace>:<name>"
                    }
                    PropertyFault::NotFixups => {
                        "is not a list of fixups, each one of replace_needed: [from, to], \
                         add_needed: library, set_soname: soname, binary_regex_replace: \
                         [pattern, replacement], regex_replace: [pattern, replacement] and \
                         add_line_if_missing: line, with library names that are not empty and \
                         have no NUL, a binary_regex_replace pattern of literal ASCII \
                         characters, . and a backslash before punctuation, a regex_replace \
                         pattern that Python reads alike and that matches no empty text, \
                         replacements without a backslash, and a line that is not empty and \
                         has no line boundary"
                    }
                };
                write!(f, "{file}: the property {property} {fault}")
            }
            DeclarationFault::NoLocation => write!(
                f,
                "{file}: a public_source needs git and commit, archive, or image_archive_parts"
            ),
            DeclarationFault::NoPrebuiltFile => write!(
                f,
                "{file}: a public_source property is not next to a srcs, src, apk or jars property"
            ),
            DeclarationFault::SeveralPrebuiltFiles => write!(
                f,
                "{file}: a public_source property is next to more than one prebuilt file"
            ),
            DeclarationFault::DuplicateSource(name) => {
                write!(f, "{file}: a second public_source is named {name}")
            }
            DeclarationFault::DuplicateFile(path) => write!(
                f,
                "{file}: a second declaration names the public copy of {}",
                path.display()
            ),
            DeclarationFault::DuplicateFilegroup(filegroup) => {
                write!(f, "{file}: a second filegroup is named {filegroup}")
            }
            DeclarationFault::UnknownFilegroup(filegroup) => write!(
                f,
                "{file}: the delta {filegroup} names no filegroup of the directories read"
            ),
            DeclarationFault::FilegroupNotOneFile(filegroup) => write!(
                f,
                "{file}: the delta {filegroup} names a filegroup without exactly one file in srcs"
            ),
        }
    }
}

impl Error for DeclarationError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match &self.fault {
            DeclarationFault::Unreadable(source) => Some(source),
            DeclarationFault::Unparsable(_)
            | DeclarationFault::Property { .. }
            | DeclarationFault::NoLocation
            | DeclarationFault::NoPrebuiltFile
            | DeclarationFault::SeveralPrebuiltFiles
            | DeclarationFault::DuplicateSource(_)
            | DeclarationFault::DuplicateFile(_)
            | DeclarationFault::DuplicateFilegroup(_)
            | DeclarationFault::UnknownFilegroup(_)
            | DeclarationFault::FilegroupNotOneFile(_) => None,
        }
    }
}

/// Why a program run by the tool failed.
#[derive(Debug)]
pub(crate) struct CommandError {
    pub(crate) program: OsString,
    pub(crate) arguments: Vec<OsString>,
    pub(crate) failure: CommandFailure,
}

#[derive(Debug)]
pub(crate) enum CommandFailure {
    Start(io::Error),
    /// The program ended with `status`, writing `stderr`.
    Exit {
        status: ExitStatus,
        stderr: String,
    },
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let command = std::iter::once(&self.program)
            .chain(&self.arguments)
            .map(|word| word.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ");
        match &self.failure {
            CommandFailure::Start(source) => write!(f, "could not run {command}: {source}"),
            CommandFailure::Exit { status, stderr } => {
                write!(f, "{command} failed with {status}: {}", stderr.trim_end())
            }
        }
    }
}

impl Error for CommandError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match &self.failure {
            CommandFailure::Start(source) => Some(source),
            CommandFailure::Exit { .. } => None,
        }
    }
}
