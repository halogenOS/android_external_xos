// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-or-later
//! The edits of the needed libraries and of the soname of an ELF file that
//! the `blob_fixups` and the `FIX_SONAME` arguments of a device tree make,
//! byte for byte as extract-utils makes them.
//!
//! extract-utils replaces a needed library by a name that is not longer with
//! a replacement by pattern over the whole file, and every other edit with
//! patchelf. The files of the vendor repositories match patchelf 0.15.2,
//! which this crate ports for shared objects and position-independent
//! programs.
//!
//! patchelf is Copyright (C) 2004-2016 Eelco Dolstra and is licensed under
//! the GNU General Public License, version 3 or any later version
//! (<https://github.com/NixOS/patchelf/blob/0.15.2/COPYING>, read on
//! 2026-11-13). The values and layouts of the ELF format in this crate come
//! from `src/elf.h` of patchelf 0.15.2, which is part of the GNU C Library,
//! Copyright (C) 1995-2014 Free Software Foundation, Inc., and is licensed
//! under the GNU Lesser General Public License, version 2.1 or any later
//! version. This crate is a port of that code and is licensed under the GNU
//! General Public License, version 3 or any later version. The replacement
//! by pattern in `pattern.rs` ports code of extract-utils, Copyright The
//! `LineageOS` Project, and is also licensed under the Apache License, version
//! 2.0 (`LICENSE-APACHE-2.0.txt` of this crate).

#![forbid(unsafe_code)]

mod elf_constants;
mod error;
mod file;
mod layout;
mod needed;
mod pattern;
mod soname;

pub use error::ElfError;
pub use pattern::{BinaryRegexReplace, UnsupportedRegex};

use std::iter;

use file::ElfFile;

/// The libraries that `elf` names in its `DT_NEEDED` entries, in order.
///
/// # Errors
///
/// Fails where patchelf fails to open the file, or where a name is not UTF-8.
pub fn needed_libraries(elf: &[u8]) -> Result<Vec<String>, ElfError> {
    ElfFile::open(elf.to_vec())?
        .needed_libraries()?
        .into_iter()
        .map(|name| {
            String::from_utf8(name.to_vec()).map_err(|_| ElfError::NameNotUtf8 {
                name: name.to_vec(),
            })
        })
        .collect()
}

/// The soname of `elf`, `None` where it has none.
///
/// # Errors
///
/// Fails where patchelf fails to open the file, or where the soname is not
/// UTF-8.
pub fn soname(elf: &[u8]) -> Result<Option<String>, ElfError> {
    ElfFile::open(elf.to_vec())?
        .soname()?
        .map(|name| {
            String::from_utf8(name.to_vec()).map_err(|_| ElfError::NameNotUtf8 {
                name: name.to_vec(),
            })
        })
        .transpose()
}

/// `elf` with the needed library `from` replaced by `to`, as the
/// `replace_needed` fixup of extract-utils makes it.
///
/// # Errors
///
/// Fails where extract-utils would fail on the file, and where the
/// replacement by pattern meets a name that this crate does not read as a
/// pattern.
pub fn replace_needed(elf: &[u8], from: &str, to: &str) -> Result<Vec<u8>, ElfError> {
    // extract-utils compares the lengths of the names in characters.
    let from_len = from.chars().count();
    if let Some(padding) = from_len.checked_sub(to.chars().count()) {
        let padded: String = to.chars().chain(iter::repeat_n('\0', padding)).collect();
        return BinaryRegexReplace::new(from, &padded)
            .map(|replace| replace.replace_all(elf))
            .map_err(|unsupported| ElfError::UnsupportedName {
                name: match unsupported {
                    UnsupportedRegex::Pattern(_) => from,
                    UnsupportedRegex::Replacement(_) => to,
                }
                .to_owned(),
            });
    }
    let mut file = ElfFile::open(elf.to_vec())?;
    file.replace_needed(from.as_bytes(), to.as_bytes())?;
    Ok(file.contents)
}

/// `elf` with the library `library` added to its needed libraries, as the
/// `add_needed` fixup of extract-utils makes it: unchanged where the file
/// already needs it.
///
/// # Errors
///
/// Fails where patchelf fails on the file.
pub fn add_needed(elf: &[u8], library: &str) -> Result<Vec<u8>, ElfError> {
    let mut file = ElfFile::open(elf.to_vec())?;
    if file.needed_libraries()?.contains(&library.as_bytes()) {
        return Ok(file.contents);
    }
    file.add_needed(library.as_bytes())?;
    Ok(file.contents)
}

/// `elf` with the soname `soname`, as extract-utils makes it for the
/// `FIX_SONAME` argument of a file: unchanged where the file is not of type
/// `ET_DYN` or already has that soname.
///
/// # Errors
///
/// Fails where patchelf fails on the file.
pub fn set_soname(elf: &[u8], soname: &str) -> Result<Vec<u8>, ElfError> {
    let mut file = ElfFile::open(elf.to_vec())?;
    file.set_soname(soname.as_bytes())?;
    Ok(file.contents)
}
