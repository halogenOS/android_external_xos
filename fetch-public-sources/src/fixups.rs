// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: Apache-2.0

//! The fixups that extract-utils makes on a stock file, as the declaration of the file lists
//! them, made with blob-fixups on the public copy before our delta.

use crate::declarations::DeclaredFile;
use crate::error::FetchError;

/// The public copy `copy` of `file` with the fixups of its declaration made on it in order.
pub(crate) fn make_fixups(file: &DeclaredFile, copy: Vec<u8>) -> Result<Vec<u8>, FetchError> {
    blob_fixups::make_fixups(copy, &file.fixups).map_err(|source| FetchError::Fixup {
        file: file.tree.clone(),
        source,
    })
}
