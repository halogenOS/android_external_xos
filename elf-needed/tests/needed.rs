// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-or-later
//! The edits on a small 64-bit shared object for `AArch64` that the tests
//! build, which needs `libc.so` and `libold.so` and names `libold.so` in its
//! `.gnu.version_r` too.

use elf_needed::{ElfError, add_needed, needed_libraries, replace_needed};

const DYNSTR_OFFSET: usize = 0x200;
const VERSION_R_OFFSET: usize = 0x280;
const DYNAMIC_OFFSET: usize = 0x2a0;
const SHSTRTAB_OFFSET: usize = 0x320;
const SHDRS_OFFSET: usize = 0x380;
const EHDR_LEN: usize = 64;
const PHDR_LEN: usize = 56;
const SHDR_LEN: usize = 64;
const DYN_LEN: usize = 16;

const DYNSTR: &[u8] = b"\0libc.so\0libold.so\0LIBOLD_1\0";
const LIBC_AT: u32 = 1;
const LIBOLD_AT: u32 = 9;
const VERSION_AT: u32 = 19;
const SHSTRTAB: &[u8] = b"\0.dynstr\0.gnu.version_r\0.dynamic\0.shstrtab\0";

const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_AARCH64: u16 = 183;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_PHDR: u32 = 6;
const PF_R_W: u32 = 6;
const SHT_STRTAB: u32 = 3;
const SHT_DYNAMIC: u32 = 6;
const SHT_GNU_VERNEED: u32 = 0x6fff_fffe;
const DT_NULL: u64 = 0;
const DT_NEEDED: u64 = 1;
const DT_STRTAB: u64 = 5;
const DT_STRSZ: u64 = 10;
const DT_VERNEED: u64 = 0x6fff_fffe;
const DT_VERNEEDNUM: u64 = 0x6fff_ffff;

fn to_u64(value: usize) -> u64 {
    u64::try_from(value).unwrap()
}

/// Little-endian writes at fixed offsets of a file being built.
struct FileBuilder(Vec<u8>);

impl FileBuilder {
    fn put(&mut self, at: usize, bytes: &[u8]) {
        if self.0.len() < at + bytes.len() {
            self.0.resize(at + bytes.len(), 0);
        }
        self.0[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn u16(&mut self, at: usize, value: u16) {
        self.put(at, &value.to_le_bytes());
    }

    fn u32(&mut self, at: usize, value: u32) {
        self.put(at, &value.to_le_bytes());
    }

    fn u64(&mut self, at: usize, value: u64) {
        self.put(at, &value.to_le_bytes());
    }

    /// A segment mapped at the address equal to its offset.
    fn program_header(&mut self, index: usize, kind: u32, offset: usize, size: usize) {
        let at = EHDR_LEN + index * PHDR_LEN;
        let (offset, size) = (to_u64(offset), to_u64(size));
        self.u32(at, kind);
        self.u32(at + 4, PF_R_W);
        for (field, value) in [
            (8, offset),
            (16, offset),
            (24, offset),
            (32, size),
            (40, size),
        ] {
            self.u64(at + field, value);
        }
        self.u64(at + 48, 8);
    }

    /// A section mapped at the address equal to its offset.
    fn section_header(&mut self, index: usize, section: &Section) {
        let at = SHDRS_OFFSET + index * SHDR_LEN;
        let offset = to_u64(section.offset);
        self.u32(at, section.name);
        self.u32(at + 4, section.kind);
        self.u64(at + 16, offset);
        self.u64(at + 24, offset);
        self.u64(at + 32, to_u64(section.size));
        self.u32(at + 40, section.link);
        self.u64(at + 48, 8);
        self.u64(at + 56, 0);
    }
}

struct Section {
    name: u32,
    kind: u32,
    offset: usize,
    size: usize,
    link: u32,
}

/// The shared object edited by the tests, of the type `e_type`.
fn elf_file(e_type: u16) -> Vec<u8> {
    let mut file = FileBuilder(Vec::new());
    file.put(0, b"\x7fELF\x02\x01\x01");
    file.u16(16, e_type);
    file.u16(18, EM_AARCH64);
    file.u32(20, 1);
    file.u64(32, to_u64(EHDR_LEN));
    file.u64(40, to_u64(SHDRS_OFFSET));
    file.u16(52, 64);
    file.u16(54, 56);
    file.u16(56, 3);
    file.u16(58, 64);
    file.u16(60, 5);
    file.u16(62, 4);

    file.put(DYNSTR_OFFSET, DYNSTR);

    // One `Elf64_Verneed` for libold.so, with one `Elf64_Vernaux` after it.
    file.u16(VERSION_R_OFFSET, 1);
    file.u16(VERSION_R_OFFSET + 2, 1);
    file.u32(VERSION_R_OFFSET + 4, LIBOLD_AT);
    file.u32(VERSION_R_OFFSET + 8, 16);
    file.u32(VERSION_R_OFFSET + 16 + 8, VERSION_AT);

    let dynamic = [
        (DT_NEEDED, u64::from(LIBC_AT)),
        (DT_NEEDED, u64::from(LIBOLD_AT)),
        (DT_STRTAB, to_u64(DYNSTR_OFFSET)),
        (DT_STRSZ, to_u64(DYNSTR.len())),
        (DT_VERNEED, to_u64(VERSION_R_OFFSET)),
        (DT_VERNEEDNUM, 1),
        (DT_NULL, 0),
    ];
    for (index, (tag, value)) in dynamic.into_iter().enumerate() {
        file.u64(DYNAMIC_OFFSET + index * DYN_LEN, tag);
        file.u64(DYNAMIC_OFFSET + index * DYN_LEN + 8, value);
    }

    file.put(SHSTRTAB_OFFSET, SHSTRTAB);
    let sections = [
        Section {
            name: 1,
            kind: SHT_STRTAB,
            offset: DYNSTR_OFFSET,
            size: DYNSTR.len(),
            link: 0,
        },
        Section {
            name: 9,
            kind: SHT_GNU_VERNEED,
            offset: VERSION_R_OFFSET,
            size: 32,
            link: 1,
        },
        Section {
            name: 24,
            kind: SHT_DYNAMIC,
            offset: DYNAMIC_OFFSET,
            size: dynamic.len() * DYN_LEN,
            link: 1,
        },
        Section {
            name: 33,
            kind: SHT_STRTAB,
            offset: SHSTRTAB_OFFSET,
            size: SHSTRTAB.len(),
            link: 0,
        },
    ];
    for (index, section) in sections.iter().enumerate() {
        file.section_header(index + 1, section);
    }

    let phdrs_len = 3 * PHDR_LEN;
    let end = SHDRS_OFFSET + (sections.len() + 1) * SHDR_LEN;
    file.program_header(0, PT_PHDR, EHDR_LEN, phdrs_len);
    file.program_header(1, PT_LOAD, 0, end);
    file.program_header(2, PT_DYNAMIC, DYNAMIC_OFFSET, dynamic.len() * DYN_LEN);
    file.0
}

fn shared_object() -> Vec<u8> {
    elf_file(ET_DYN)
}

fn read_u16(elf: &[u8], at: usize) -> usize {
    usize::from(u16::from_le_bytes(elf[at..at + 2].try_into().unwrap()))
}

fn read_u32(elf: &[u8], at: usize) -> usize {
    usize::try_from(u32::from_le_bytes(elf[at..at + 4].try_into().unwrap())).unwrap()
}

fn read_u64(elf: &[u8], at: usize) -> usize {
    usize::try_from(u64::from_le_bytes(elf[at..at + 8].try_into().unwrap())).unwrap()
}

/// The offset and the length of the first section of the name `name`.
fn find_section(elf: &[u8], name: &[u8]) -> (usize, usize) {
    let header = |index: usize| read_u64(elf, 40) + index * SHDR_LEN;
    let names = read_u64(elf, header(read_u16(elf, 62)) + 24);
    let terminated = [name, b"\0"].concat();
    (1..read_u16(elf, 60))
        .map(header)
        .find(|at| elf[names + read_u32(elf, *at)..].starts_with(&terminated))
        .map(|at| (read_u64(elf, at + 24), read_u64(elf, at + 32)))
        .unwrap()
}

/// The file named by the first entry of `.gnu.version_r`.
fn first_version_needed_file(elf: &[u8]) -> &[u8] {
    let (version_r, _) = find_section(elf, b".gnu.version_r");
    let (dynstr, _) = find_section(elf, b".dynstr");
    let name = &elf[dynstr + read_u32(elf, version_r + 4)..];
    &name[..name.iter().position(|byte| *byte == 0).unwrap()]
}

#[test]
fn lists_the_needed_libraries_in_order() {
    assert_eq!(
        needed_libraries(&shared_object()).unwrap(),
        ["libc.so", "libold.so"]
    );
}

#[test]
fn replaces_by_a_longer_name_in_dynamic_and_version_r() {
    let edited = replace_needed(&shared_object(), "libold.so", "libnewer.so").unwrap();

    assert_eq!(
        needed_libraries(&edited).unwrap(),
        ["libc.so", "libnewer.so"]
    );
    assert_eq!(first_version_needed_file(&edited), b"libnewer.so");
    // patchelf moves `.dynstr`, grown by the new name once, to the first
    // page of AArch64 (64 KiB) after the file.
    assert_eq!(
        find_section(&edited, b".dynstr"),
        (0x10000, DYNSTR.len() + "libnewer.so\0".len())
    );
}

#[test]
fn replaces_by_a_name_not_longer_in_place() {
    let original = shared_object();
    let edited = replace_needed(&original, "libold.so", "libnu.so").unwrap();

    let mut expected = original.clone();
    let at = DYNSTR_OFFSET + usize::try_from(LIBOLD_AT).unwrap();
    expected[at..at + "libold.so".len()].copy_from_slice(b"libnu.so\0");
    assert_eq!(edited, expected);
    assert_eq!(needed_libraries(&edited).unwrap(), ["libc.so", "libnu.so"]);
}

#[test]
fn replaces_by_pattern_where_a_dot_matches_any_byte_but_a_line_feed() {
    let edited = replace_needed(b"libold.so libold_so libold\nso", "libold.so", "libz.so").unwrap();

    assert_eq!(edited, b"libz.so\0\0 libz.so\0\0 libold\nso");
}

#[test]
fn refuses_a_pattern_with_syntax_other_than_the_dot() {
    assert!(matches!(
        replace_needed(&shared_object(), "lib(old).so", "libz.so"),
        Err(ElfError::UnsupportedName { .. })
    ));
}

#[test]
fn adds_a_needed_library_first() {
    let edited = add_needed(&shared_object(), "libextra.so").unwrap();

    assert_eq!(
        needed_libraries(&edited).unwrap(),
        ["libextra.so", "libc.so", "libold.so"]
    );
    assert_eq!(first_version_needed_file(&edited), b"libold.so");
    // patchelf grows `.dynstr` by one byte more than the name it adds.
    let (_, dynstr_len) = find_section(&edited, b".dynstr");
    assert_eq!(dynstr_len, DYNSTR.len() + "libextra.so\0".len() + 1);
}

#[test]
fn leaves_a_file_that_needs_the_library_already_unchanged() {
    let original = shared_object();

    assert_eq!(add_needed(&original, "libc.so").unwrap(), original);
}

#[test]
fn refuses_to_move_sections_of_a_program_linked_to_a_fixed_address() {
    assert!(matches!(
        add_needed(&elf_file(ET_EXEC), "libextra.so"),
        Err(ElfError::FixedAddressProgram)
    ));
}

#[test]
fn refuses_a_file_that_is_not_elf() {
    assert!(matches!(needed_libraries(&[0; 64]), Err(ElfError::NotElf)));
}
