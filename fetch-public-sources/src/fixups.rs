// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The fixups that extract-utils makes on a stock ELF file, as the declaration of the file lists
//! them, made with elf-needed on the public copy before our delta.

use elf_needed::ElfError;

use crate::declarations::DeclaredFile;
use crate::error::FetchError;

/// A method of the `blob_fixups` of a device tree, or the `FIX_SONAME` argument of a file.
pub(crate) enum Fixup {
    /// `replace_needed(from, to)`: the needed library `from` becomes `to`.
    ReplaceNeeded { from: String, to: String },
    /// `add_needed(library)`: the file needs `library` too.
    AddNeeded { library: String },
    /// `FIX_SONAME`: the soname of the file becomes `soname`.
    SetSoname { soname: String },
}

impl Fixup {
    fn make(&self, elf: &[u8]) -> Result<Vec<u8>, ElfError> {
        match self {
            Self::ReplaceNeeded { from, to } => elf_needed::replace_needed(elf, from, to),
            Self::AddNeeded { library } => elf_needed::add_needed(elf, library),
            Self::SetSoname { soname } => elf_needed::set_soname(elf, soname),
        }
    }
}

/// The public copy `copy` of `file` with the fixups of its declaration made on it in order.
pub(crate) fn make_fixups(file: &DeclaredFile, copy: Vec<u8>) -> Result<Vec<u8>, FetchError> {
    file.fixups.iter().try_fold(copy, |elf, fixup| {
        fixup.make(&elf).map_err(|source| FetchError::Fixup {
            file: file.tree.clone(),
            source,
        })
    })
}
