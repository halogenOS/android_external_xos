// SPDX-FileCopyrightText: 2004-2016 Eelco Dolstra <edolstra@gmail.com>
// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-or-later
// Changed on 2026-11-15: ported to Rust from src/patchelf.cc of patchelf 0.15.2.
//! `modifySoname` of `src/patchelf.cc` of patchelf 0.15.2 with
//! `replaceSoname`, as extract-utils runs it for `FIX_SONAME`.

use crate::ElfError;
use crate::elf_constants::{DT_SONAME, ET_DYN};
use crate::file::ElfFile;
use crate::layout::{read, write};

impl ElfFile {
    /// The offset in the file of the `DT_SONAME` entry that patchelf reads,
    /// the last one of `.dynamic`.
    fn soname_entry(&self) -> Result<Option<usize>, ElfError> {
        Ok(self
            .dynamic_entries()?
            .into_iter()
            .rev()
            .find_map(|(at, tag)| (tag == DT_SONAME).then_some(at)))
    }

    /// The soname of the file, `None` where it has none.
    pub(crate) fn soname(&self) -> Result<Option<&[u8]>, ElfError> {
        let Some(at) = self.soname_entry()? else {
            return Ok(None);
        };
        let dynstr = self.shdrs[self.find_section(b".dynstr")?];
        let name_at = read(&self.contents, at, self.layout.d_val)?;
        self.string_at(
            dynstr
                .offset
                .checked_add(name_at)
                .ok_or(ElfError::OutOfBounds)?,
        )
        .map(Some)
    }

    /// `modifySoname(replaceSoname, soname)`: a file of type `ET_DYN` gets
    /// the soname `soname`, every other file stays as it is.
    pub(crate) fn set_soname(&mut self, soname: &[u8]) -> Result<(), ElfError> {
        let layout = self.layout;
        if self.header(layout.e_type)? != ET_DYN || self.soname()? == Some(soname) {
            return Ok(());
        }
        let soname_entry = self.soname_entry()?;
        let dynstr = self.shdrs[self.find_section(b".dynstr")?];
        let offset = self.add_string(b".dynstr", dynstr.size, soname)?;
        match soname_entry {
            Some(at) => write(&mut self.contents, at, layout.d_val, offset)?,
            None => self.prepend_dynamic_entry(DT_SONAME, offset)?,
        }
        self.rewrite_sections()
    }
}
