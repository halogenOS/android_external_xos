// SPDX-FileCopyrightText: 1995-2014 Free Software Foundation, Inc.
// SPDX-FileCopyrightText: 2004-2016 Eelco Dolstra <edolstra@gmail.com>
// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-or-later AND LGPL-2.1-or-later
// Changed on 2026-11-13: ported to Rust from src/patchelf.cc and src/elf.h of patchelf 0.15.2.
//! The structures of an ELF file that the edits read and write, in the two
//! classes, little-endian, as `elf.h` of patchelf 0.15.2 lays them out.

use std::num::NonZeroU64;

use crate::ElfError;

/// The width of the addresses of an ELF file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Class {
    Elf32,
    Elf64,
}

/// Where a field lies in its structure, and how many bytes it has.
#[derive(Clone, Copy)]
pub(crate) struct Field {
    offset: usize,
    width: usize,
}

const fn field(offset: usize, width: usize) -> Field {
    Field { offset, width }
}

/// The bytes of `field` of the structure at `base`.
fn span(base: usize, field: Field) -> Result<std::ops::Range<usize>, ElfError> {
    let start = base
        .checked_add(field.offset)
        .ok_or(ElfError::OutOfBounds)?;
    Ok(start
        ..start
            .checked_add(field.width)
            .ok_or(ElfError::OutOfBounds)?)
}

/// Read the field `field` of the structure at `base` of `bytes`.
pub(crate) fn read(bytes: &[u8], base: usize, field: Field) -> Result<u64, ElfError> {
    let raw = bytes.get(span(base, field)?).ok_or(ElfError::OutOfBounds)?;
    let mut value = [0; 8];
    value[..field.width].copy_from_slice(raw);
    Ok(u64::from_le_bytes(value))
}

/// Write `value` into the field `field` of the structure at `base` of
/// `bytes`.
pub(crate) fn write(
    bytes: &mut [u8],
    base: usize,
    field: Field,
    value: u64,
) -> Result<(), ElfError> {
    let raw = bytes
        .get_mut(span(base, field)?)
        .ok_or(ElfError::OutOfBounds)?;
    let encoded = value.to_le_bytes();
    if encoded[field.width..].iter().any(|byte| *byte != 0) {
        return Err(ElfError::ValueTooLarge { value });
    }
    raw.copy_from_slice(&encoded[..field.width]);
    Ok(())
}

/// The fields of the ELF header, of the program headers, of the section
/// headers, of the entries of the dynamic section, of the entries of
/// `.gnu.version_r` and of the symbols.
pub(crate) struct Layout {
    pub ehdr_len: usize,
    pub e_type: Field,
    pub e_machine: Field,
    pub e_phoff: Field,
    pub e_shoff: Field,
    pub e_phentsize: Field,
    pub e_phnum: Field,
    pub e_shentsize: Field,
    pub e_shnum: Field,
    pub e_shstrndx: Field,
    pub phdr_len: usize,
    pub p_type: Field,
    pub p_flags: Field,
    pub p_offset: Field,
    pub p_vaddr: Field,
    pub p_paddr: Field,
    pub p_filesz: Field,
    pub p_memsz: Field,
    pub p_align: Field,
    pub shdr_len: usize,
    pub sh_name: Field,
    pub sh_type: Field,
    pub sh_flags: Field,
    pub sh_addr: Field,
    pub sh_offset: Field,
    pub sh_size: Field,
    pub sh_link: Field,
    pub sh_info: Field,
    pub sh_addralign: Field,
    pub sh_entsize: Field,
    pub dyn_len: usize,
    pub d_tag: Field,
    pub d_val: Field,
    pub vn_file: Field,
    pub vn_next: Field,
    pub sym_len: usize,
    pub st_info: Field,
    pub st_shndx: Field,
    pub st_value: Field,
}

impl Class {
    pub(crate) fn layout(self) -> &'static Layout {
        match self {
            Self::Elf32 => &ELF32,
            Self::Elf64 => &ELF64,
        }
    }

    /// The width of `Elf_Off`, which patchelf aligns every moved section to
    /// (`sectionAlignment` of `patchelf.h`).
    pub(crate) const fn section_alignment(self) -> NonZeroU64 {
        const ELF32_OFF_WIDTH: NonZeroU64 = NonZeroU64::new(4).unwrap();
        const ELF64_OFF_WIDTH: NonZeroU64 = NonZeroU64::new(8).unwrap();
        match self {
            Self::Elf32 => ELF32_OFF_WIDTH,
            Self::Elf64 => ELF64_OFF_WIDTH,
        }
    }
}

const ELF32: Layout = Layout {
    ehdr_len: 52,
    e_type: field(16, 2),
    e_machine: field(18, 2),
    e_phoff: field(28, 4),
    e_shoff: field(32, 4),
    e_phentsize: field(42, 2),
    e_phnum: field(44, 2),
    e_shentsize: field(46, 2),
    e_shnum: field(48, 2),
    e_shstrndx: field(50, 2),
    phdr_len: 32,
    p_type: field(0, 4),
    p_offset: field(4, 4),
    p_vaddr: field(8, 4),
    p_paddr: field(12, 4),
    p_filesz: field(16, 4),
    p_memsz: field(20, 4),
    p_flags: field(24, 4),
    p_align: field(28, 4),
    shdr_len: 40,
    sh_name: field(0, 4),
    sh_type: field(4, 4),
    sh_flags: field(8, 4),
    sh_addr: field(12, 4),
    sh_offset: field(16, 4),
    sh_size: field(20, 4),
    sh_link: field(24, 4),
    sh_info: field(28, 4),
    sh_addralign: field(32, 4),
    sh_entsize: field(36, 4),
    dyn_len: 8,
    d_tag: field(0, 4),
    d_val: field(4, 4),
    vn_file: field(4, 4),
    vn_next: field(12, 4),
    sym_len: 16,
    st_value: field(4, 4),
    st_info: field(12, 1),
    st_shndx: field(14, 2),
};

const ELF64: Layout = Layout {
    ehdr_len: 64,
    e_type: field(16, 2),
    e_machine: field(18, 2),
    e_phoff: field(32, 8),
    e_shoff: field(40, 8),
    e_phentsize: field(54, 2),
    e_phnum: field(56, 2),
    e_shentsize: field(58, 2),
    e_shnum: field(60, 2),
    e_shstrndx: field(62, 2),
    phdr_len: 56,
    p_type: field(0, 4),
    p_flags: field(4, 4),
    p_offset: field(8, 8),
    p_vaddr: field(16, 8),
    p_paddr: field(24, 8),
    p_filesz: field(32, 8),
    p_memsz: field(40, 8),
    p_align: field(48, 8),
    shdr_len: 64,
    sh_name: field(0, 4),
    sh_type: field(4, 4),
    sh_flags: field(8, 8),
    sh_addr: field(16, 8),
    sh_offset: field(24, 8),
    sh_size: field(32, 8),
    sh_link: field(40, 4),
    sh_info: field(44, 4),
    sh_addralign: field(48, 8),
    sh_entsize: field(56, 8),
    dyn_len: 16,
    d_tag: field(0, 8),
    d_val: field(8, 8),
    vn_file: field(4, 4),
    vn_next: field(12, 4),
    sym_len: 24,
    st_info: field(4, 1),
    st_shndx: field(6, 2),
    st_value: field(8, 8),
};

/// A program header.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Phdr {
    pub kind: u64,
    pub flags: u64,
    pub offset: u64,
    pub vaddr: u64,
    pub paddr: u64,
    pub filesz: u64,
    pub memsz: u64,
    pub align: u64,
}

impl Phdr {
    pub(crate) fn read(bytes: &[u8], base: usize, layout: &Layout) -> Result<Self, ElfError> {
        Ok(Self {
            kind: read(bytes, base, layout.p_type)?,
            flags: read(bytes, base, layout.p_flags)?,
            offset: read(bytes, base, layout.p_offset)?,
            vaddr: read(bytes, base, layout.p_vaddr)?,
            paddr: read(bytes, base, layout.p_paddr)?,
            filesz: read(bytes, base, layout.p_filesz)?,
            memsz: read(bytes, base, layout.p_memsz)?,
            align: read(bytes, base, layout.p_align)?,
        })
    }

    pub(crate) fn write(
        &self,
        bytes: &mut [u8],
        base: usize,
        layout: &Layout,
    ) -> Result<(), ElfError> {
        write(bytes, base, layout.p_type, self.kind)?;
        write(bytes, base, layout.p_flags, self.flags)?;
        write(bytes, base, layout.p_offset, self.offset)?;
        write(bytes, base, layout.p_vaddr, self.vaddr)?;
        write(bytes, base, layout.p_paddr, self.paddr)?;
        write(bytes, base, layout.p_filesz, self.filesz)?;
        write(bytes, base, layout.p_memsz, self.memsz)?;
        write(bytes, base, layout.p_align, self.align)
    }
}

/// A section header.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Shdr {
    pub name: u64,
    pub kind: u64,
    pub flags: u64,
    pub addr: u64,
    pub offset: u64,
    pub size: u64,
    pub link: u64,
    pub info: u64,
    pub addralign: u64,
    pub entsize: u64,
}

impl Shdr {
    pub(crate) fn read(bytes: &[u8], base: usize, layout: &Layout) -> Result<Self, ElfError> {
        Ok(Self {
            name: read(bytes, base, layout.sh_name)?,
            kind: read(bytes, base, layout.sh_type)?,
            flags: read(bytes, base, layout.sh_flags)?,
            addr: read(bytes, base, layout.sh_addr)?,
            offset: read(bytes, base, layout.sh_offset)?,
            size: read(bytes, base, layout.sh_size)?,
            link: read(bytes, base, layout.sh_link)?,
            info: read(bytes, base, layout.sh_info)?,
            addralign: read(bytes, base, layout.sh_addralign)?,
            entsize: read(bytes, base, layout.sh_entsize)?,
        })
    }

    pub(crate) fn write(
        &self,
        bytes: &mut [u8],
        base: usize,
        layout: &Layout,
    ) -> Result<(), ElfError> {
        write(bytes, base, layout.sh_name, self.name)?;
        write(bytes, base, layout.sh_type, self.kind)?;
        write(bytes, base, layout.sh_flags, self.flags)?;
        write(bytes, base, layout.sh_addr, self.addr)?;
        write(bytes, base, layout.sh_offset, self.offset)?;
        write(bytes, base, layout.sh_size, self.size)?;
        write(bytes, base, layout.sh_link, self.link)?;
        write(bytes, base, layout.sh_info, self.info)?;
        write(bytes, base, layout.sh_addralign, self.addralign)?;
        write(bytes, base, layout.sh_entsize, self.entsize)
    }
}
