// SPDX-FileCopyrightText: 1995-2014 Free Software Foundation, Inc.
// SPDX-FileCopyrightText: 2004-2016 Eelco Dolstra <edolstra@gmail.com>
// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-or-later AND LGPL-2.1-or-later
// Changed on 2026-11-13: ported to Rust from src/patchelf.cc and src/elf.h of patchelf 0.15.2.
//! The values of `src/elf.h` of patchelf 0.15.2 that the edits use, copied
//! from <https://github.com/NixOS/patchelf/blob/0.15.2/src/elf.h> and checked
//! against it on 2026-11-13. `e_machine` values that choose the page size are
//! those of `getPageSize` in `src/patchelf.cc` of the same release.

pub(crate) const ELF_MAGIC: &[u8; 4] = b"\x7fELF";
pub(crate) const EI_CLASS: usize = 4;
pub(crate) const EI_DATA: usize = 5;
pub(crate) const EI_VERSION: usize = 6;
pub(crate) const ELFCLASS32: u8 = 1;
pub(crate) const ELFCLASS64: u8 = 2;
pub(crate) const ELFDATA2LSB: u8 = 1;
pub(crate) const EV_CURRENT: u8 = 1;
/// `sizeof(Elf32_Ehdr)`, the length that `getElfType` checks first.
pub(crate) const ELF32_HEADER_LEN: usize = 52;

pub(crate) const ET_EXEC: u64 = 2;
pub(crate) const ET_DYN: u64 = 3;

pub(crate) const EM_SPARC: u64 = 2;
pub(crate) const EM_MIPS: u64 = 8;
pub(crate) const EM_PPC: u64 = 20;
pub(crate) const EM_PPC64: u64 = 21;
pub(crate) const EM_AARCH64: u64 = 183;
pub(crate) const EM_TILEGX: u64 = 191;
pub(crate) const EM_LOONGARCH: u64 = 258;

pub(crate) const PT_LOAD: u64 = 1;
pub(crate) const PT_DYNAMIC: u64 = 2;
pub(crate) const PT_INTERP: u64 = 3;
pub(crate) const PT_NOTE: u64 = 4;
pub(crate) const PT_PHDR: u64 = 6;
pub(crate) const PT_MIPS_ABIFLAGS: u64 = 0x7000_0003;
pub(crate) const PF_W: u64 = 2;
pub(crate) const PF_R: u64 = 4;

pub(crate) const SHT_SYMTAB: u64 = 2;
pub(crate) const SHT_RELA: u64 = 4;
pub(crate) const SHT_NOTE: u64 = 7;
pub(crate) const SHT_NOBITS: u64 = 8;
pub(crate) const SHT_REL: u64 = 9;
pub(crate) const SHT_DYNSYM: u64 = 11;

pub(crate) const SHN_UNDEF: u64 = 0;
pub(crate) const SHN_LORESERVE: u64 = 0xff00;
pub(crate) const STT_SECTION: u64 = 3;

pub(crate) const DT_NULL: u64 = 0;
pub(crate) const DT_NEEDED: u64 = 1;
pub(crate) const DT_HASH: u64 = 4;
pub(crate) const DT_STRTAB: u64 = 5;
pub(crate) const DT_SYMTAB: u64 = 6;
pub(crate) const DT_RELA: u64 = 7;
pub(crate) const DT_STRSZ: u64 = 10;
pub(crate) const DT_SONAME: u64 = 14;
pub(crate) const DT_REL: u64 = 17;
pub(crate) const DT_JMPREL: u64 = 23;
pub(crate) const DT_GNU_HASH: u64 = 0x6fff_fef5;
pub(crate) const DT_VERSYM: u64 = 0x6fff_fff0;
pub(crate) const DT_VERNEED: u64 = 0x6fff_fffe;
pub(crate) const DT_VERNEEDNUM: u64 = 0x6fff_ffff;
pub(crate) const DT_MIPS_RLD_MAP_REL: u64 = 0x7000_0035;
pub(crate) const DT_MIPS_XHASH: u64 = 0x7000_0036;
