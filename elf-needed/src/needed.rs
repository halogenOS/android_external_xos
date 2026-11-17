// SPDX-FileCopyrightText: 2004-2016 Eelco Dolstra <edolstra@gmail.com>
// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-or-later
// Changed on 2026-11-13: ported to Rust from src/patchelf.cc of patchelf 0.15.2.
//! `replaceNeeded`, `addNeeded` and `printNeededLibs` of `src/patchelf.cc`
//! of patchelf 0.15.2, for one library each, as extract-utils runs them.

use crate::ElfError;
use crate::elf_constants::{DT_NEEDED, DT_NULL, DT_VERNEEDNUM};
use crate::file::{ElfFile, table_entry};
use crate::layout::{read, write};

impl ElfFile {
    /// The entries of `.dynamic` up to `DT_NULL`, as the offset in the file
    /// and the tag of each.
    pub(crate) fn dynamic_entries(&self) -> Result<Vec<(usize, u64)>, ElfError> {
        let dynamic = self.shdrs[self.find_section(b".dynamic")?].offset;
        let mut entries = Vec::new();
        for index in 0.. {
            let at = table_entry(dynamic, index, self.layout.dyn_len)?;
            match read(&self.contents, at, self.layout.d_tag)? {
                DT_NULL => break,
                tag => entries.push((at, tag)),
            }
        }
        Ok(entries)
    }

    /// `printNeededLibs`: the names of the `DT_NEEDED` entries, in order.
    pub(crate) fn needed_libraries(&self) -> Result<Vec<&[u8]>, ElfError> {
        let strings = self.shdrs[self.find_section(b".dynstr")?].offset;
        let mut needed = Vec::new();
        for (at, tag) in self.dynamic_entries()? {
            if tag == DT_NEEDED {
                let name = read(&self.contents, at, self.layout.d_val)?;
                needed
                    .push(self.string_at(strings.checked_add(name).ok_or(ElfError::OutOfBounds)?)?);
            }
        }
        Ok(needed)
    }

    /// `replaceNeeded` with the one pair `from`, `to`.
    ///
    /// `addedStrings` of patchelf only ever holds `to` here, so `to` is
    /// added at most once to each string section, right at its end.
    pub(crate) fn replace_needed(&mut self, from: &[u8], to: &[u8]) -> Result<(), ElfError> {
        let layout = self.layout;
        let dynstr = self.shdrs[self.find_section(b".dynstr")?];
        let mut added_at = None;
        let mut verneed_num = 0;
        for (at, tag) in self.dynamic_entries()? {
            if tag == DT_NEEDED {
                let name_at = read(&self.contents, at, layout.d_val)?;
                let name = self.string_at(
                    dynstr
                        .offset
                        .checked_add(name_at)
                        .ok_or(ElfError::OutOfBounds)?,
                )?;
                if name == from && name != to {
                    let offset = match added_at {
                        Some(offset) => offset,
                        None => self.add_string(b".dynstr", dynstr.size, to)?,
                    };
                    write(&mut self.contents, at, layout.d_val, offset)?;
                    added_at = Some(offset);
                }
            }
            if tag == DT_VERNEEDNUM {
                verneed_num = read(&self.contents, at, layout.d_val)?;
            }
        }
        if verneed_num != 0 {
            self.replace_verneed_files(from, to, verneed_num, added_at)?;
        }
        self.rewrite_sections()
    }

    /// The part of `replaceNeeded` that replaces the names of the files in
    /// `.gnu.version_r`, whose strings lie in the section it links to.
    /// `dynstr_added_at` is where `to` was added to `.dynstr`, if it was.
    fn replace_verneed_files(
        &mut self,
        from: &[u8],
        to: &[u8],
        verneed_num: u64,
        dynstr_added_at: Option<u64>,
    ) -> Result<(), ElfError> {
        let layout = self.layout;
        let version_r = self.shdrs[self.find_section(b".gnu.version_r")?];
        let strings = *usize::try_from(version_r.link)
            .ok()
            .and_then(|index| self.shdrs.get(index))
            .ok_or(ElfError::OutOfBounds)?;
        let strings_name = self.section_name(&strings)?;
        // A string already added is reused only where the strings are
        // `.dynstr` again.
        let mut added_at = dynstr_added_at.filter(|_| strings_name == b".dynstr");
        let mut need = version_r.offset;
        for _ in 0..verneed_num {
            let at = usize::try_from(need).map_err(|_| ElfError::OutOfBounds)?;
            let file_at = read(&self.contents, at, layout.vn_file)?;
            let file = self.string_at(
                strings
                    .offset
                    .checked_add(file_at)
                    .ok_or(ElfError::OutOfBounds)?,
            )?;
            if file == from && file != to {
                let offset = match added_at {
                    Some(offset) => offset,
                    None => self.add_string(&strings_name, strings.size, to)?,
                };
                write(&mut self.contents, at, layout.vn_file, offset)?;
                added_at = Some(offset);
            }
            need = need.wrapping_add(read(&self.contents, at, layout.vn_next)?);
        }
        Ok(())
    }

    /// Grow the section `section` to end with `string` and its zero byte,
    /// written at `offset`, and return `offset`.
    pub(crate) fn add_string(
        &mut self,
        section: &[u8],
        offset: u64,
        string: &[u8],
    ) -> Result<u64, ElfError> {
        let contents = self.replace_section(section, offset + string.len() as u64 + 1)?;
        write_string(contents, offset, string)?;
        Ok(offset)
    }

    /// `addNeeded` with the one library `library`.
    pub(crate) fn add_needed(&mut self, library: &[u8]) -> Result<(), ElfError> {
        let dynstr = self.shdrs[self.find_section(b".dynstr")?];
        let length = library.len() as u64 + 1;
        // patchelf grows `.dynstr` by one byte more than the names it adds.
        let new_dynstr = self.replace_section(b".dynstr", dynstr.size + length + 1)?;
        write_string(new_dynstr, dynstr.size, library)?;
        self.prepend_dynamic_entry(DT_NEEDED, dynstr.size)?;
        self.rewrite_sections()
    }

    /// Grow `.dynamic` by one entry and put the entry `tag`, `value` first,
    /// before the entries up to `DT_NULL`, as `addNeeded` and `modifySoname`
    /// do.
    pub(crate) fn prepend_dynamic_entry(&mut self, tag: u64, value: u64) -> Result<(), ElfError> {
        let layout = self.layout;
        let dynamic = self.shdrs[self.find_section(b".dynamic")?];
        let entry_len = layout.dyn_len;
        let new_dynamic = self.replace_section(b".dynamic", dynamic.size + entry_len as u64)?;
        let mut null_index = 0;
        while read(new_dynamic, null_index * entry_len, layout.d_tag)? != DT_NULL {
            null_index += 1;
        }
        let kept = new_dynamic[..(null_index + 1) * entry_len].to_vec();
        new_dynamic
            .get_mut(entry_len..entry_len + kept.len())
            .ok_or(ElfError::OutOfBounds)?
            .copy_from_slice(&kept);
        write(new_dynamic, 0, layout.d_tag, tag)?;
        write(new_dynamic, 0, layout.d_val, value)
    }
}

/// `setSubstr` of patchelf with `string` and its zero byte: write them at
/// `offset` of the new contents `section` of a section.
fn write_string(section: &mut [u8], offset: u64, string: &[u8]) -> Result<(), ElfError> {
    let terminated = [string, &[0]].concat();
    usize::try_from(offset)
        .ok()
        .and_then(|start| section.get_mut(start..start.checked_add(terminated.len())?))
        .ok_or(ElfError::OutOfBounds)?
        .copy_from_slice(&terminated);
    Ok(())
}
