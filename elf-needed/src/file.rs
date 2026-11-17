// SPDX-FileCopyrightText: 2004-2016 Eelco Dolstra <edolstra@gmail.com>
// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-or-later
// Changed on 2026-11-13: ported to Rust from src/patchelf.cc of patchelf 0.15.2.
//! The class `ElfFile` of `src/patchelf.cc` of patchelf 0.15.2, with the
//! parts that `--replace-needed` and `--add-needed` run on a shared object:
//! the constructor, `replaceSection`, `rewriteSectionsLibrary`,
//! `normalizeNoteSegments`, `writeReplacedSections`, `rewriteHeaders`,
//! `sortPhdrs` and `sortShdrs`. Each function keeps the steps of the original
//! in their order, so the bytes written are the bytes patchelf writes.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::ops::Range;

use crate::ElfError;
use crate::elf_constants::{
    DT_GNU_HASH, DT_HASH, DT_JMPREL, DT_MIPS_RLD_MAP_REL, DT_MIPS_XHASH, DT_NULL, DT_REL, DT_RELA,
    DT_STRSZ, DT_STRTAB, DT_SYMTAB, DT_VERNEED, DT_VERSYM, EI_CLASS, EI_DATA, EI_VERSION,
    ELF_MAGIC, ELF32_HEADER_LEN, ELFCLASS32, ELFCLASS64, ELFDATA2LSB, EM_AARCH64, EM_LOONGARCH,
    EM_MIPS, EM_PPC, EM_PPC64, EM_SPARC, EM_TILEGX, ET_DYN, ET_EXEC, EV_CURRENT, PF_R, PF_W,
    PT_DYNAMIC, PT_INTERP, PT_LOAD, PT_MIPS_ABIFLAGS, PT_NOTE, PT_PHDR, SHN_LORESERVE, SHN_UNDEF,
    SHT_DYNSYM, SHT_NOBITS, SHT_NOTE, SHT_REL, SHT_RELA, SHT_SYMTAB, STT_SECTION,
};
use crate::layout::{Class, Field, Layout, Phdr, Shdr, read, write};

/// `roundUp` of patchelf, which wraps like the `uint64_t` arithmetic of the
/// original, so a length of zero rounds to zero.
pub(crate) fn round_up(n: u64, m: NonZeroU64) -> u64 {
    (n.wrapping_sub(1) / m)
        .wrapping_add(1)
        .wrapping_mul(m.get())
}

/// An ELF file while patchelf edits it.
pub(crate) struct ElfFile {
    pub contents: Vec<u8>,
    pub layout: &'static Layout,
    class: Class,
    phdrs: Vec<Phdr>,
    pub shdrs: Vec<Shdr>,
    section_names: Vec<u8>,
    /// `sectionsByOldIndex`: the name of each section at the index it had
    /// when the file was opened.
    sections_by_old_index: Vec<Vec<u8>>,
    /// `replacedSections`: the new contents of each section that moves, by
    /// name, in the byte order of `std::map<std::string, …>`.
    replaced: BTreeMap<Vec<u8>, Vec<u8>>,
    is_executable: bool,
}

impl ElfFile {
    /// `getElfType` and the constructor `ElfFile::ElfFile`.
    pub(crate) fn open(contents: Vec<u8>) -> Result<Self, ElfError> {
        if contents.len() < ELF32_HEADER_LEN {
            return Err(ElfError::MissingHeader);
        }
        if !contents.starts_with(ELF_MAGIC) {
            return Err(ElfError::NotElf);
        }
        if contents[EI_VERSION] != EV_CURRENT {
            return Err(ElfError::UnsupportedVersion);
        }
        let class = match contents[EI_CLASS] {
            ELFCLASS32 => Class::Elf32,
            ELFCLASS64 => Class::Elf64,
            _ => return Err(ElfError::UnsupportedClass),
        };
        let layout = class.layout();
        if contents.len() < layout.ehdr_len {
            return Err(ElfError::MissingHeader);
        }
        if contents[EI_DATA] != ELFDATA2LSB {
            return Err(ElfError::BigEndian);
        }
        let header = |field| read(&contents, 0, field);
        let e_type = header(layout.e_type)?;
        if e_type != ET_EXEC && e_type != ET_DYN {
            return Err(ElfError::WrongType);
        }
        let phoff = header(layout.e_phoff)?;
        let phnum = header(layout.e_phnum)?;
        if !table_fits(&contents, phoff, phnum, header(layout.e_phentsize)?) {
            return Err(ElfError::ProgramHeadersOutOfBounds);
        }
        let shoff = header(layout.e_shoff)?;
        let shnum = header(layout.e_shnum)?;
        if shnum == 0 {
            return Err(ElfError::NoSectionHeaders);
        }
        if !table_fits(&contents, shoff, shnum, header(layout.e_shentsize)?) {
            return Err(ElfError::SectionHeadersOutOfBounds);
        }
        if header(layout.e_phentsize)? != layout.phdr_len as u64 {
            return Err(ElfError::ProgramHeaderSize);
        }
        let phdrs = (0..phnum)
            .map(|index| {
                Phdr::read(
                    &contents,
                    table_entry(phoff, index, layout.phdr_len)?,
                    layout,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let shdrs = (0..shnum)
            .map(|index| {
                Shdr::read(
                    &contents,
                    table_entry(shoff, index, layout.shdr_len)?,
                    layout,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let shstrtab = usize::try_from(header(layout.e_shstrndx)?)
            .ok()
            .and_then(|index| shdrs.get(index))
            .ok_or(ElfError::StringTableIndexOutOfBounds)?;
        let section_names = contents
            .get(byte_range(shstrtab.offset, shstrtab.size)?)
            .ok_or(ElfError::OutOfBounds)?
            .to_vec();
        match section_names.last() {
            None => return Err(ElfError::StringTableEmpty),
            Some(0) => {}
            Some(_) => return Err(ElfError::StringTableNotTerminated),
        }
        let mut file = Self {
            is_executable: phdrs.iter().any(|phdr| phdr.kind == PT_INTERP),
            contents,
            layout,
            class,
            phdrs,
            shdrs,
            section_names,
            sections_by_old_index: Vec::new(),
            replaced: BTreeMap::new(),
        };
        file.sections_by_old_index = std::iter::once(Ok(Vec::new()))
            .chain(file.shdrs[1..].iter().map(|shdr| file.section_name(shdr)))
            .collect::<Result<_, _>>()?;
        Ok(file)
    }

    pub(crate) fn header(&self, field: Field) -> Result<u64, ElfError> {
        read(&self.contents, 0, field)
    }

    fn set_header(&mut self, field: Field, value: u64) -> Result<(), ElfError> {
        write(&mut self.contents, 0, field, value)
    }

    /// `getPageSize`, without a page size given on the command line.
    fn page_size(&self) -> Result<NonZeroU64, ElfError> {
        const LARGE_PAGE: NonZeroU64 = NonZeroU64::new(0x10000).unwrap();
        const SMALL_PAGE: NonZeroU64 = NonZeroU64::new(0x1000).unwrap();
        Ok(match self.header(self.layout.e_machine)? {
            EM_SPARC | EM_MIPS | EM_PPC | EM_PPC64 | EM_AARCH64 | EM_TILEGX | EM_LOONGARCH => {
                LARGE_PAGE
            }
            _ => SMALL_PAGE,
        })
    }

    /// `getSectionName`.
    pub(crate) fn section_name(&self, shdr: &Shdr) -> Result<Vec<u8>, ElfError> {
        let name = usize::try_from(shdr.name)
            .ok()
            .and_then(|start| self.section_names.get(start..))
            .filter(|name| !name.is_empty())
            .ok_or(ElfError::SectionNameOutOfBounds)?;
        Ok(c_string(name).to_vec())
    }

    /// `getSectionIndex`: the first section of that name, 0 for none.
    fn section_index(&self, name: &[u8]) -> Result<usize, ElfError> {
        for (index, shdr) in self.shdrs.iter().enumerate().skip(1) {
            if self.section_name(shdr)? == name {
                return Ok(index);
            }
        }
        Ok(0)
    }

    /// `tryFindSectionHeader`: the index of the first section of that name.
    pub(crate) fn try_find_section(&self, name: &[u8]) -> Result<Option<usize>, ElfError> {
        Ok(Some(self.section_index(name)?).filter(|index| *index != 0))
    }

    /// `findSectionHeader`: the index of the first section of that name.
    pub(crate) fn find_section(&self, name: &[u8]) -> Result<usize, ElfError> {
        self.try_find_section(name)?
            .ok_or_else(|| ElfError::SectionMissing {
                name: name.to_vec(),
            })
    }

    /// The zero-terminated string at `offset` of the file.
    pub(crate) fn string_at(&self, offset: u64) -> Result<&[u8], ElfError> {
        usize::try_from(offset)
            .ok()
            .and_then(|start| self.contents.get(start..))
            .map(c_string)
            .ok_or(ElfError::OutOfBounds)
    }

    /// `replaceSection`: the new contents of the section `name`, `size`
    /// bytes long, started from its replaced or its present contents.
    pub(crate) fn replace_section(
        &mut self,
        name: &[u8],
        size: u64,
    ) -> Result<&mut Vec<u8>, ElfError> {
        let mut contents = if let Some(replaced) = self.replaced.get(name) {
            replaced.clone()
        } else {
            let shdr = self.shdrs[self.find_section(name)?];
            self.bytes(shdr.offset, shdr.size)?.to_vec()
        };
        contents.resize(usize::try_from(size).map_err(|_| ElfError::OutOfBounds)?, 0);
        let _replaced_before = self.replaced.insert(name.to_vec(), contents);
        Ok(self
            .replaced
            .get_mut(name)
            .expect("the section was just inserted"))
    }

    /// `rewriteSections`.
    pub(crate) fn rewrite_sections(&mut self) -> Result<(), ElfError> {
        if self.replaced.is_empty() {
            return Ok(());
        }
        match self.header(self.layout.e_type)? {
            ET_DYN => self.rewrite_sections_library(),
            // `rewriteSectionsExecutable` is not ported: Android links its
            // programs position-independent, which makes them `ET_DYN`.
            _ => Err(ElfError::FixedAddressProgram),
        }
    }

    /// `rewriteSectionsLibrary`.
    fn rewrite_sections_library(&mut self) -> Result<(), ElfError> {
        let layout = self.layout;
        let page_size = self.page_size()?;
        let mut start_page = 0;
        let mut first_page = 0;
        for phdr in &self.phdrs {
            start_page = start_page.max(round_up(phdr.vaddr.wrapping_add(phdr.memsz), page_size));
            if phdr.kind == PT_PHDR {
                first_page = phdr.vaddr.wrapping_sub(phdr.offset);
            }
        }
        let num_notes = self
            .shdrs
            .iter()
            .filter(|shdr| shdr.kind == SHT_NOTE)
            .count();
        let pht_size =
            (layout.ehdr_len + (self.phdrs.len() + num_notes + 1) * layout.phdr_len) as u64;
        let shnum = self.header(layout.e_shnum)?;
        let mut index = 1;
        // `shdrs.at(i)` is read before `i` is compared with `e_shnum`, and
        // fails past the end.
        while self.shdrs.get(index).ok_or(ElfError::OutOfBounds)?.offset <= pht_size
            && (index as u64) < shnum
        {
            let shdr = self.shdrs[index];
            let name = self.section_name(&shdr)?;
            if !self.replaced.contains_key(&name) {
                let _contents = self.replace_section(&name, shdr.size)?;
            }
            index += 1;
        }
        let alignment = self.class.section_alignment();
        let needed_space = self
            .replaced
            .values()
            .map(|contents| round_up(contents.len() as u64, alignment))
            .fold(0, u64::wrapping_add);
        let start_offset = round_up(self.contents.len() as u64, page_size);
        let new_len = start_offset
            .checked_add(needed_space)
            .and_then(|len| usize::try_from(len).ok())
            .ok_or(ElfError::OutOfBounds)?;
        self.contents.resize(new_len, 0);
        if self.is_executable && start_offset > start_page {
            start_page = start_offset;
        }
        self.set_header(layout.e_phoff, layout.ehdr_len as u64)?;
        let phnum = self.header(layout.e_phnum)? + 1;
        self.set_header(layout.e_phnum, phnum)?;
        self.phdrs.resize(
            usize::try_from(phnum).map_err(|_| ElfError::OutOfBounds)?,
            Phdr::default(),
        );
        *self
            .phdrs
            .last_mut()
            .expect("the program headers were just extended") = Phdr {
            kind: PT_LOAD,
            flags: PF_R | PF_W,
            offset: start_offset,
            vaddr: start_page,
            paddr: start_page,
            filesz: needed_space,
            memsz: needed_space,
            align: page_size.get(),
        };
        self.normalize_note_segments()?;
        self.write_replaced_sections(start_page, start_offset)?;
        let phdr_address = first_page.wrapping_add(self.header(layout.e_phoff)?);
        self.rewrite_headers(phdr_address)
    }

    /// `normalizeNoteSegments`.
    fn normalize_note_segments(&mut self) -> Result<(), ElfError> {
        let mut replaced_note = false;
        for name in self.replaced.keys() {
            replaced_note |= self.shdrs[self.find_section(name)?].kind == SHT_NOTE;
        }
        if !replaced_note {
            return Ok(());
        }
        let mut new_phdrs = Vec::new();
        for index in 0..self.phdrs.len() {
            let phdr = self.phdrs[index];
            if phdr.kind != PT_NOTE {
                continue;
            }
            let start = phdr.offset;
            let end = start.wrapping_add(phdr.filesz);
            let mut current = start;
            while current < end {
                let mut size = 0;
                for shdr in self.shdrs.iter().filter(|shdr| shdr.kind == SHT_NOTE) {
                    let alignment =
                        NonZeroU64::new(shdr.addralign).ok_or(ElfError::NoteAlignmentZero)?;
                    if shdr.offset == round_up(current, alignment) {
                        size = shdr.size;
                        current = shdr.offset;
                        break;
                    }
                }
                if size == 0 {
                    return Err(ElfError::NoteSectionsNotContiguous);
                }
                if current.wrapping_add(size) > end {
                    return Err(ElfError::NoteSectionPartlyMapped);
                }
                let shift = current.wrapping_sub(start);
                let note = Phdr {
                    offset: current,
                    vaddr: phdr.vaddr.wrapping_add(shift),
                    paddr: phdr.paddr.wrapping_add(shift),
                    filesz: size,
                    memsz: size,
                    ..phdr
                };
                if current == start {
                    self.phdrs[index] = note;
                } else {
                    new_phdrs.push(note);
                }
                current = current.wrapping_add(size);
            }
        }
        self.phdrs.extend(new_phdrs);
        self.set_header(self.layout.e_phnum, self.phdrs.len() as u64)
    }

    /// `writeReplacedSections`, from `start_offset` of the file on.
    fn write_replaced_sections(
        &mut self,
        start_addr: u64,
        start_offset: u64,
    ) -> Result<(), ElfError> {
        for name in self.replaced.keys() {
            let shdr = self.shdrs[self.find_section(name)?];
            if shdr.kind != SHT_NOBITS {
                let range = byte_range(shdr.offset, shdr.size)?;
                self.contents
                    .get_mut(range)
                    .ok_or(ElfError::OutOfBounds)?
                    .fill(b'X');
            }
        }
        let alignment = self.class.section_alignment();
        let mut noted_phdrs = BTreeSet::new();
        let mut current = start_offset;
        for (name, contents) in std::mem::take(&mut self.replaced) {
            let index = self.find_section(&name)?;
            let original = self.shdrs[index];
            let length = contents.len() as u64;
            self.contents
                .get_mut(byte_range(current, length)?)
                .ok_or(ElfError::OutOfBounds)?
                .copy_from_slice(&contents);
            let shdr = Shdr {
                offset: current,
                addr: start_addr.wrapping_add(current - start_offset),
                size: length,
                addralign: if original.kind == SHT_NOTE {
                    original.addralign.min(alignment.get())
                } else {
                    alignment.get()
                },
                ..original
            };
            self.shdrs[index] = shdr;
            let synced_segment = match name.as_slice() {
                b".interp" => Some(PT_INTERP),
                b".dynamic" => Some(PT_DYNAMIC),
                _ => None,
            };
            if let Some(segment) = synced_segment {
                for phdr in self.phdrs.iter_mut().filter(|phdr| phdr.kind == segment) {
                    place_segment_over(phdr, &shdr);
                }
            }
            if shdr.kind == SHT_NOTE {
                let section = original.offset..original.offset.wrapping_add(original.size);
                for (number, phdr) in self.phdrs.iter_mut().enumerate() {
                    if phdr.kind != PT_NOTE || noted_phdrs.contains(&number) {
                        continue;
                    }
                    let segment = phdr.offset..phdr.offset.wrapping_add(phdr.filesz);
                    let overlaps = segment.contains(&section.start)
                        || (section.end > segment.start && section.end <= segment.end);
                    if !overlaps {
                        continue;
                    }
                    if segment != section {
                        return Err(ElfError::NoteOverlap);
                    }
                    place_segment_over(phdr, &shdr);
                    let _first_time = noted_phdrs.insert(number);
                }
            }
            if name.as_slice() == b".MIPS.abiflags" {
                for phdr in self
                    .phdrs
                    .iter_mut()
                    .filter(|phdr| phdr.kind == PT_MIPS_ABIFLAGS)
                {
                    place_segment_over(phdr, &shdr);
                }
            }
            current = current.wrapping_add(round_up(length, alignment));
        }
        Ok(())
    }

    /// `rewriteHeaders`.
    fn rewrite_headers(&mut self, phdr_address: u64) -> Result<(), ElfError> {
        let layout = self.layout;
        let phoff = self.header(layout.e_phoff)?;
        let table_len = (self.phdrs.len() * layout.phdr_len) as u64;
        if let Some(phdr) = self.phdrs.iter_mut().find(|phdr| phdr.kind == PT_PHDR) {
            phdr.offset = phoff;
            phdr.vaddr = phdr_address;
            phdr.paddr = phdr_address;
            phdr.filesz = table_len;
            phdr.memsz = table_len;
        }
        // `sortPhdrs`: the segment of the program headers first, then the
        // others by address, in a stable sort.
        self.phdrs.sort_by_key(|phdr| {
            (
                phdr.kind != PT_PHDR,
                if phdr.kind == PT_PHDR { 0 } else { phdr.paddr },
            )
        });
        for (index, phdr) in self.phdrs.iter().enumerate() {
            phdr.write(
                &mut self.contents,
                table_entry(phoff, index as u64, layout.phdr_len)?,
                layout,
            )?;
        }
        self.sort_shdrs()?;
        let shoff = self.header(layout.e_shoff)?;
        for (index, shdr) in self.shdrs.iter().enumerate().skip(1) {
            shdr.write(
                &mut self.contents,
                table_entry(shoff, index as u64, layout.shdr_len)?,
                layout,
            )?;
        }
        if let Some(dynamic) = self.try_find_section(b".dynamic")? {
            self.update_dynamic_addresses(dynamic)?;
        }
        self.renumber_symbol_sections()
    }

    /// The part of `rewriteHeaders` that points the entries of `.dynamic`
    /// at the sections in their new places.
    fn update_dynamic_addresses(&mut self, dynamic: usize) -> Result<(), ElfError> {
        let layout = self.layout;
        let table = self.shdrs[dynamic];
        let mut entry = table.offset;
        loop {
            let at = usize::try_from(entry).map_err(|_| ElfError::OutOfBounds)?;
            // patchelf reads the tag into an `unsigned int`.
            let tag = read(&self.contents, at, layout.d_tag)? & u64::from(u32::MAX);
            let address = match tag {
                DT_NULL => return Ok(()),
                DT_STRTAB => Some(self.section_address(b".dynstr")?),
                DT_STRSZ => Some(self.shdrs[self.find_section(b".dynstr")?].size),
                DT_SYMTAB => Some(self.section_address(b".dynsym")?),
                DT_HASH => Some(self.section_address(b".hash")?),
                DT_GNU_HASH => self.first_section_address(&[b".gnu.hash"])?,
                DT_MIPS_XHASH => Some(self.section_address(b".MIPS.xhash")?),
                DT_JMPREL => Some(
                    self.first_section_address(&[
                        b".rel.plt",
                        b".rela.plt",
                        b".rela.IA_64.pltoff",
                    ])?
                    .ok_or(ElfError::JumpRelocationsMissing)?,
                ),
                DT_REL => self.first_section_address(&[b".rel.dyn", b".rel.got"])?,
                DT_RELA => self.first_section_address(&[b".rela.dyn"])?,
                DT_VERNEED => Some(self.section_address(b".gnu.version_r")?),
                DT_VERSYM => Some(self.section_address(b".gnu.version")?),
                // The offset of the debug pointer from the entry itself.
                DT_MIPS_RLD_MAP_REL => Some(match self.first_section_address(&[b".rld_map"])? {
                    Some(rld_map) => rld_map
                        .wrapping_sub(entry - table.offset)
                        .wrapping_sub(table.addr),
                    None => 0,
                }),
                _ => None,
            };
            if let Some(address) = address {
                write(&mut self.contents, at, layout.d_val, address)?;
            }
            entry = entry
                .checked_add(layout.dyn_len as u64)
                .ok_or(ElfError::OutOfBounds)?;
        }
    }

    fn section_address(&self, name: &[u8]) -> Result<u64, ElfError> {
        Ok(self.shdrs[self.find_section(name)?].addr)
    }

    /// The address of the first of `names` that the file has.
    fn first_section_address(&self, names: &[&[u8]]) -> Result<Option<u64>, ElfError> {
        for name in names {
            if let Some(index) = self.try_find_section(name)? {
                return Ok(Some(self.shdrs[index].addr));
            }
        }
        Ok(None)
    }

    /// The part of `rewriteHeaders` that gives the symbols the new indexes
    /// of their sections.
    fn renumber_symbol_sections(&mut self) -> Result<(), ElfError> {
        let layout = self.layout;
        let sym_len = layout.sym_len as u64;
        for table in self.shdrs.clone().iter().skip(1) {
            if table.kind != SHT_SYMTAB && table.kind != SHT_DYNSYM {
                continue;
            }
            for entry in 0..table.size / sym_len {
                let symbol = table_entry(table.offset, entry, layout.sym_len)?;
                let shndx = read(&self.contents, symbol, layout.st_shndx)?;
                if shndx == SHN_UNDEF || shndx >= SHN_LORESERVE {
                    continue;
                }
                // patchelf warns about a symbol in a section that does not
                // exist and leaves it as it is.
                let Some(section) = usize::try_from(shndx)
                    .ok()
                    .and_then(|old| self.sections_by_old_index.get(old))
                else {
                    continue;
                };
                if section.is_empty() {
                    return Err(ElfError::SymbolInUnnamedSection);
                }
                let new_index = self.section_index(section)?;
                write(
                    &mut self.contents,
                    symbol,
                    layout.st_shndx,
                    new_index as u64,
                )?;
                if read(&self.contents, symbol, layout.st_info)? & 0xf == STT_SECTION {
                    let address = self.shdrs[new_index].addr;
                    write(&mut self.contents, symbol, layout.st_value, address)?;
                }
            }
        }
        Ok(())
    }

    /// `sortShdrs`.
    fn sort_shdrs(&mut self) -> Result<(), ElfError> {
        let names_relocated_section =
            |shdr: &Shdr| shdr.info != 0 && (shdr.kind == SHT_REL || shdr.kind == SHT_RELA);
        let mut linkage = BTreeMap::new();
        let mut info = BTreeMap::new();
        for shdr in &self.shdrs[1..] {
            if shdr.link != 0 {
                let linked = self.section_name(self.section_at(shdr.link)?)?;
                let _earlier = linkage.insert(self.section_name(shdr)?, linked);
            }
            if names_relocated_section(shdr) {
                let relocated = self.section_name(self.section_at(shdr.info)?)?;
                let _earlier = info.insert(self.section_name(shdr)?, relocated);
            }
        }
        let shstrtab_offset = self
            .section_at(self.header(self.layout.e_shstrndx)?)?
            .offset;
        self.shdrs[1..].sort_by_key(|shdr| shdr.offset);
        for index in 1..self.shdrs.len() {
            let shdr = self.shdrs[index];
            let name = self.section_name(&shdr)?;
            if shdr.link != 0 {
                // `linkage[name]` of a name without an entry is the empty name.
                let linked = linkage.get(&name).map_or(&[][..], Vec::as_slice);
                self.shdrs[index].link = self.section_index(linked)? as u64;
            }
            if names_relocated_section(&shdr) {
                let relocated = info.get(&name).ok_or(ElfError::SectionNameOutOfBounds)?;
                self.shdrs[index].info = self.section_index(relocated)? as u64;
            }
        }
        // The last section at the offset of the section name table wins.
        if let Some(index) = (1..self.shdrs.len())
            .rev()
            .find(|index| self.shdrs[*index].offset == shstrtab_offset)
        {
            self.set_header(self.layout.e_shstrndx, index as u64)?;
        }
        Ok(())
    }

    fn section_at(&self, index: u64) -> Result<&Shdr, ElfError> {
        usize::try_from(index)
            .ok()
            .and_then(|index| self.shdrs.get(index))
            .ok_or(ElfError::OutOfBounds)
    }

    fn bytes(&self, offset: u64, len: u64) -> Result<&[u8], ElfError> {
        self.contents
            .get(byte_range(offset, len)?)
            .ok_or(ElfError::OutOfBounds)
    }
}

/// Give the segment `phdr` the place and the length of the section `shdr`.
fn place_segment_over(phdr: &mut Phdr, shdr: &Shdr) {
    phdr.offset = shdr.offset;
    phdr.vaddr = shdr.addr;
    phdr.paddr = shdr.addr;
    phdr.filesz = shdr.size;
    phdr.memsz = shdr.size;
}

/// The bytes of `bytes` before its first zero byte.
fn c_string(bytes: &[u8]) -> &[u8] {
    bytes.split(|byte| *byte == 0).next().unwrap_or(bytes)
}

/// Whether a table of `count` entries of `size` bytes at `offset` ends
/// inside `contents`.
fn table_fits(contents: &[u8], offset: u64, count: u64, size: u64) -> bool {
    count
        .checked_mul(size)
        .and_then(|len| offset.checked_add(len))
        .is_some_and(|end| end <= contents.len() as u64)
}

/// The offset of entry `index` of a table of entries of `len` bytes at
/// `offset`.
pub(crate) fn table_entry(offset: u64, index: u64, len: usize) -> Result<usize, ElfError> {
    index
        .checked_mul(len as u64)
        .and_then(|skip| offset.checked_add(skip))
        .and_then(|entry| usize::try_from(entry).ok())
        .ok_or(ElfError::OutOfBounds)
}

fn byte_range(offset: u64, len: u64) -> Result<Range<usize>, ElfError> {
    let start = usize::try_from(offset).map_err(|_| ElfError::OutOfBounds)?;
    let len = usize::try_from(len).map_err(|_| ElfError::OutOfBounds)?;
    Ok(start..start.checked_add(len).ok_or(ElfError::OutOfBounds)?)
}
