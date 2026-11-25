// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only
//! A solid archive of three images built by the test, split into two parts.

use std::cell::Cell;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::rc::Rc;

use sevenz_rust2::encoder_options::Lzma2Options;
use sevenz_rust2::{ArchiveEntry, ArchiveWriter, SourceReader};

use crate::{ArchiveError, Decoded, ImageArchive, ImageRanges};

/// Bytes that differ from image to image, `len` of them.
fn image_bytes(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|n| u8::try_from(n % 251).unwrap() ^ seed)
        .collect()
}

/// The archive of `images` in one solid block, cut into two parts at
/// `cut`.
fn split_archive(images: &[(&str, Vec<u8>)], cut: usize) -> Vec<Cursor<Vec<u8>>> {
    let mut writer = ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
    let _written = writer
        .push_archive_entries(
            images
                .iter()
                .map(|(name, _)| ArchiveEntry::new_file(name))
                .collect(),
            images
                .iter()
                .map(|(_, bytes)| SourceReader::new(bytes.as_slice()))
                .collect(),
        )
        .unwrap();
    let archive = writer.finish().unwrap().into_inner();
    let (first, second) = archive.split_at(cut.min(archive.len()));
    vec![Cursor::new(first.to_vec()), Cursor::new(second.to_vec())]
}

#[test]
fn extracts_an_image_after_the_images_before_it_in_its_block() {
    let images = [
        ("system.img", image_bytes(1, 300_000)),
        ("vendor.img", image_bytes(2, 200_000)),
        ("odm.img", image_bytes(3, 1000)),
    ];
    let parts = split_archive(&images, 100);
    let archive = ImageArchive::open(parts.clone()).unwrap();
    assert_eq!(archive.image_len("vendor").unwrap(), 200_000);

    let mut image = Vec::new();
    let mut last = None;
    let written = archive
        .extract_image(parts, "vendor", &mut image, &mut |decoded| {
            last = Some(decoded);
        })
        .unwrap();

    assert_eq!(written, 200_000);
    assert_eq!(image, images[1].1);
    assert_eq!(
        last,
        Some(Decoded {
            done: 500_000,
            total: 500_000
        })
    );
}

/// Bytes that do not compress, `len` of them, from a xorshift generator.
fn noise_bytes(len: usize) -> Vec<u8> {
    let mut state: u32 = 0x9E37_79B9;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state.to_le_bytes()[0]
        })
        .collect()
}

/// The archive of the single image `vendor.img` in a block of one LZMA2
/// stream with a dictionary of `dictionary_len` bytes.
fn vendor_archive(vendor: &[u8], dictionary_len: u32) -> Vec<u8> {
    let mut options = Lzma2Options::default();
    options.set_dictionary_size(dictionary_len);
    let mut writer = ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
    let _written = writer
        .set_content_methods(vec![options.into()])
        .push_archive_entries(
            vec![ArchiveEntry::new_file("vendor.img")],
            vec![SourceReader::new(vendor)],
        )
        .unwrap();
    writer.finish().unwrap().into_inner()
}

/// A part that counts the bytes read from it in `read`, and the reads in
/// `reads`.
struct CountedPart {
    bytes: Cursor<Vec<u8>>,
    read: Rc<Cell<u64>>,
    reads: Rc<Cell<u64>>,
}

impl CountedPart {
    fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes: Cursor::new(bytes),
            read: Rc::default(),
            reads: Rc::default(),
        }
    }
}

impl Read for CountedPart {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = self.bytes.read(buf)?;
        self.read.set(self.read.get() + len as u64);
        self.reads.set(self.reads.get() + 1);
        Ok(len)
    }
}

impl Seek for CountedPart {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.bytes.seek(position)
    }
}

#[test]
fn a_page_read_again_after_a_read_past_the_dictionary_is_not_decoded_again() {
    const PAGE: usize = 64 * 1024;
    let vendor = image_bytes(2, 16 * PAGE);
    let archive_bytes = vendor_archive(&vendor, 4 * u32::try_from(PAGE).unwrap());
    let part = CountedPart::new(archive_bytes.clone());
    let read = Rc::clone(&part.read);
    let archive = ImageArchive::open(vec![Cursor::new(archive_bytes)]).unwrap();
    let mut reader = archive.image_reader(vec![part], "vendor").unwrap();

    let mut first = vec![0; 100];
    reader.read_at(10, &mut first).unwrap();
    let mut later = vec![0; 100];
    reader.read_at(10 * PAGE as u64, &mut later).unwrap();
    let read_before = read.get();
    let mut again = vec![0; 100];
    reader.read_at(10, &mut again).unwrap();

    assert_eq!(read.get(), read_before);
    assert_eq!(
        (first, again),
        (vendor[10..110].to_vec(), vendor[10..110].to_vec())
    );
    assert_eq!(later, vendor[10 * PAGE..10 * PAGE + 100]);
}

#[test]
fn finding_the_runs_of_a_block_reads_it_in_pieces_as_long_as_the_dictionary() {
    const DICTIONARY_LEN: u32 = 1 << 20;
    // Bytes that do not compress fill a chunk of at most 64 KiB each.
    let vendor = noise_bytes(4 << 20);
    let archive_bytes = vendor_archive(&vendor, DICTIONARY_LEN);
    let archive_len = archive_bytes.len() as u64;
    let part = CountedPart::new(archive_bytes.clone());
    let reads = Rc::clone(&part.reads);
    let archive = ImageArchive::open(vec![Cursor::new(archive_bytes)]).unwrap();

    let mut reader = archive.image_reader(vec![part], "vendor").unwrap();

    assert!(reads.get() <= archive_len.div_ceil(DICTIONARY_LEN.into()) + 1);
    let mut last = vec![0; 100];
    reader
        .read_at(vendor.len() as u64 - 100, &mut last)
        .unwrap();
    assert_eq!(last, vendor[vendor.len() - 100..]);
}

#[test]
fn a_reader_on_the_starts_that_a_walk_passed_reads_no_chunk_header_again() {
    let images = [
        ("system.img", image_bytes(1, 300_000)),
        ("vendor.img", image_bytes(2, 200_000)),
        ("odm.img", image_bytes(3, 1000)),
    ];
    let archive_bytes = split_archive(&images, usize::MAX)[0].get_ref().clone();
    let archive = ImageArchive::open(vec![Cursor::new(archive_bytes.clone())]).unwrap();
    let ImageRanges::FromBlockStart(mut walk) = archive.image_ranges("vendor").unwrap() else {
        panic!("vendor.img does not end its block")
    };
    let block = walk.range();
    let block_bytes = &archive_bytes[usize::try_from(block.start).unwrap()..];
    let _needed_of_the_block: usize = walk.take(block_bytes).unwrap();
    let starts = walk.walked_starts().unwrap();
    let part = CountedPart::new(archive_bytes);
    let read = Rc::clone(&part.read);

    let mut reader = archive
        .image_reader_from_walk(vec![part], "vendor", &starts)
        .unwrap();

    assert_eq!(read.get(), 0);
    let mut last = vec![0; 100];
    reader.read_at(200_000 - 100, &mut last).unwrap();
    assert_eq!(last, images[1].1[200_000 - 100..]);
}

#[test]
fn refuses_a_partition_without_an_image() {
    let archive = ImageArchive::open(split_archive(&[("vendor.img", vec![1; 10])], 40)).unwrap();
    assert!(matches!(
        archive.image_len("product"),
        Err(ArchiveError::ImageMissing { partition }) if partition == "product"
    ));
}
