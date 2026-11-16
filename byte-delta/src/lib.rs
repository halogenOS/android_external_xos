// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only

//! Our edit of a file fetched from a public source, as a delta: the pieces that make our copy of
//! the file from the fetched file, each a range copied from the fetched file, bytes of our own, or
//! one byte of our own repeated.
//! A delta file contains the pieces as JSON, so a delta carries only our bytes.

#![forbid(unsafe_code)]

mod base64_bytes;
mod calculate;
mod pieces;

pub use base64_bytes::{Base64Bytes, Base64BytesError};
pub use pieces::{DeltaFault, DeltaPiece, DeltaPieces};
