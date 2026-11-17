// SPDX-FileCopyrightText: 2004-2016 Eelco Dolstra <edolstra@gmail.com>
// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-or-later
// Changed on 2026-11-13: ported to Rust from src/patchelf.cc of patchelf 0.15.2.
//! Why the needed libraries of a file cannot be read or edited.

use std::error::Error;
use std::fmt;

/// Why the needed libraries of a file cannot be read or edited. Each variant
/// but the last two is a refusal of patchelf 0.15.2, or of the replacement
/// by pattern of extract-utils, for the same file.
#[derive(Debug)]
pub enum ElfError {
    /// The file is shorter than an ELF header.
    MissingHeader,
    /// The file does not start with the magic of an ELF file.
    NotElf,
    /// The ELF header names a version other than 1.
    UnsupportedVersion,
    /// The ELF header names a class other than 32 or 64 bit.
    UnsupportedClass,
    /// The file is big-endian. The edits read only little-endian files.
    BigEndian,
    /// The file is neither a program nor a shared object.
    WrongType,
    /// The file is a program linked to a fixed address, whose sections
    /// patchelf moves in a way that is not ported here.
    FixedAddressProgram,
    ProgramHeadersOutOfBounds,
    NoSectionHeaders,
    SectionHeadersOutOfBounds,
    ProgramHeaderSize,
    StringTableIndexOutOfBounds,
    StringTableEmpty,
    StringTableNotTerminated,
    SectionNameOutOfBounds,
    /// The file has no section of this name.
    SectionMissing {
        name: Vec<u8>,
    },
    /// The file has a `DT_JMPREL` entry but no section of relocations for
    /// it.
    JumpRelocationsMissing,
    /// A symbol lies in a section without a name.
    SymbolInUnnamedSection,
    /// A note segment holds note sections with gaps between them.
    NoteSectionsNotContiguous,
    /// A note section lies partly outside its segment.
    NoteSectionPartlyMapped,
    /// A note section and a note segment overlap without matching.
    NoteOverlap,
    /// A note section has an alignment of zero.
    NoteAlignmentZero,
    /// A library name of the edit is not ASCII, or a name to be replaced by
    /// pattern has a character that the pattern would read as other than
    /// itself or any character.
    UnsupportedName {
        name: String,
    },
    /// A name in the file is not UTF-8.
    NameNotUtf8 {
        name: Vec<u8>,
    },
    /// A structure lies past the end of the file.
    OutOfBounds,
    /// A value does not fit the field it is written to.
    ValueTooLarge {
        value: u64,
    },
}

impl fmt::Display for ElfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingHeader => f.write_str("the file is shorter than an ELF header"),
            Self::NotElf => f.write_str("the file is not an ELF file"),
            Self::UnsupportedVersion => f.write_str("the ELF file has an unsupported version"),
            Self::UnsupportedClass => f.write_str("the ELF file is neither 32 nor 64 bit"),
            Self::BigEndian => f.write_str("the ELF file is big-endian"),
            Self::WrongType => f.write_str("the ELF file is neither a program nor a shared object"),
            Self::FixedAddressProgram => {
                f.write_str("the ELF file is a program linked to a fixed address")
            }
            Self::ProgramHeadersOutOfBounds => {
                f.write_str("the program header table of the ELF file is out of bounds")
            }
            Self::NoSectionHeaders => f.write_str("the ELF file has no section headers"),
            Self::SectionHeadersOutOfBounds => {
                f.write_str("the section header table of the ELF file is out of bounds")
            }
            Self::ProgramHeaderSize => {
                f.write_str("the program headers of the ELF file have the wrong size")
            }
            Self::StringTableIndexOutOfBounds => {
                f.write_str("the index of the section name table is out of bounds")
            }
            Self::StringTableEmpty => f.write_str("the section name table is empty"),
            Self::StringTableNotTerminated => {
                f.write_str("the section name table does not end with a zero byte")
            }
            Self::SectionNameOutOfBounds => f.write_str("a section name lies out of bounds"),
            Self::SectionMissing { name } => write!(
                f,
                "the ELF file has no section {}",
                String::from_utf8_lossy(name)
            ),
            Self::JumpRelocationsMissing => {
                f.write_str("the ELF file has no section for its DT_JMPREL entry")
            }
            Self::SymbolInUnnamedSection => {
                f.write_str("a symbol lies in a section without a name")
            }
            Self::NoteSectionsNotContiguous => {
                f.write_str("a note segment holds note sections with gaps between them")
            }
            Self::NoteSectionPartlyMapped => {
                f.write_str("a note section lies partly outside its segment")
            }
            Self::NoteOverlap => f.write_str("a note section and a note segment overlap"),
            Self::NoteAlignmentZero => f.write_str("a note section has an alignment of zero"),
            Self::UnsupportedName { name } => {
                write!(
                    f,
                    "the library name {name} cannot be edited the way extract-utils edits it"
                )
            }
            Self::NameNotUtf8 { name } => write!(
                f,
                "the needed library {} is not UTF-8",
                String::from_utf8_lossy(name)
            ),
            Self::OutOfBounds => f.write_str("a structure lies past the end of the ELF file"),
            Self::ValueTooLarge { value } => {
                write!(
                    f,
                    "the value {value} does not fit its field of the ELF file"
                )
            }
        }
    }
}

impl Error for ElfError {}
