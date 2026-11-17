// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-or-later
//! A solid archive of three images built by the test, split into two parts.

use std::io::Cursor;

use sevenz_rust2::{ArchiveEntry, ArchiveWriter, SourceReader};

use crate::{ArchiveError, Decoded, ImageArchive};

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

#[test]
fn refuses_a_partition_without_an_image() {
    let archive = ImageArchive::open(split_archive(&[("vendor.img", vec![1; 10])], 40)).unwrap();
    assert!(matches!(
        archive.image_len("product"),
        Err(ArchiveError::ImageMissing { partition }) if partition == "product"
    ));
}
