// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! Files in the partition images of the full OTA package of a phone maker, read by range requests.
//! stock-package reads the zip archive, the payload and the filesystems, and checks each install
//! operation that it decodes and each file against their SHA-256. The cache keeps every range
//! fetched, so a run fetches only the end records of the archive, the header and manifest of the
//! payload and the operations that hold bytes of the files read, and a later run only the bytes
//! that the cache does not have.

use std::cell::RefCell;
use std::io;
use std::ops::ControlFlow;
use std::rc::Rc;

use byte_io::{ByteSource, SourceError, to_len};
use stock_package::PackageFiles;

use crate::cache::Cache;
use crate::cached_part::{ArrivedPiece, CachedPart};
use crate::declarations::{ArchivePart, DeclaredFile};
use crate::error::FetchError;
use crate::image_archive::ArchiveFile;
use crate::progress::{FileCount, Step};

/// The copies of `files` in `package`, the OTA package of the source `source`.
pub(crate) fn fetch_from_ota_package<'a>(
    cache: &Cache,
    source: &str,
    package: &ArchivePart,
    files: Vec<&'a DeclaredFile>,
) -> Result<Vec<(&'a DeclaredFile, Vec<u8>)>, FetchError> {
    let bytes = Rc::new(RangedPackage {
        part: RefCell::new(CachedPart::ranged(cache, package)?),
        fetching: Step::of_unknown_amount(format!("Fetching the files of {source}")),
    });
    let copies = read_files(&bytes, source, files)?;
    let bytes = Rc::into_inner(bytes).expect("the package files that shared the bytes are dropped");
    bytes.fetching.finish(format!(
        "Fetched {} of {source}",
        FileCount::of(copies.len())
    ));
    Ok(copies)
}

fn read_files<'a>(
    bytes: &Rc<RangedPackage>,
    source: &str,
    files: Vec<&'a DeclaredFile>,
) -> Result<Vec<(&'a DeclaredFile, Vec<u8>)>, FetchError> {
    let package_error = |error| FetchError::OtaPackage {
        source: source.to_owned(),
        error: Box::new(error),
    };
    let mut package =
        PackageFiles::open(Rc::clone(bytes) as Rc<dyn ByteSource>).map_err(package_error)?;
    files
        .into_iter()
        .map(|file| {
            let sha256 = file.sha256.ok_or_else(|| FetchError::NoDeclaredSha256 {
                file: file.tree.clone(),
            })?;
            let ArchiveFile::InImage { partition, path } = ArchiveFile::named_by(&file.path) else {
                return Err(FetchError::WholeImageOfOtaPackage {
                    file: file.tree.clone(),
                    source: source.to_owned(),
                });
            };
            bytes.fetching.show_detail(file.path.clone());
            let found = package.find_file(partition, path).map_err(package_error)?;
            let mut copy = Vec::new();
            let _len: u64 = package
                .copy_found_file(&found, sha256.into(), &mut copy)
                .map_err(|error| FetchError::OtaPackageCopy {
                    source: source.to_owned(),
                    error,
                })?;
            Ok((file, copy))
        })
        .collect()
}

/// The bytes of an OTA package, fetched by range requests where the cache does not have them. The
/// fetched bytes count on `fetching`.
struct RangedPackage {
    part: RefCell<CachedPart>,
    fetching: Step,
}

impl RangedPackage {
    /// Hand the `len` bytes from `offset` to `arrived` in order.
    fn hand_on(
        &self,
        offset: u64,
        len: u64,
        arrived: &mut ArrivedPiece<'_>,
    ) -> Result<(), SourceError> {
        self.ensure_range(offset, len)?;
        let _all_handed_on = self
            .part
            .borrow_mut()
            .fetch(offset..offset + len, &self.fetching, arrived)
            .map_err(|error| SourceError::Io(io::Error::other(error)))?;
        Ok(())
    }
}

impl ByteSource for RangedPackage {
    fn len(&self) -> u64 {
        self.part.borrow().size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), SourceError> {
        let len = to_len(buf.len());
        let mut filled = 0;
        self.hand_on(offset, len, &mut |piece| {
            buf[filled..filled + piece.len()].copy_from_slice(piece);
            filled += piece.len();
            Ok(ControlFlow::Continue(()))
        })
    }

    fn read_up_to(&self, offset: u64, len: u64) -> Result<Vec<u8>, SourceError> {
        let mut bytes = Vec::new();
        self.hand_on(offset, len, &mut |piece| {
            bytes.extend_from_slice(piece);
            Ok(ControlFlow::Continue(()))
        })?;
        Ok(bytes)
    }
}
