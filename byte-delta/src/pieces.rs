// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only

//! The pieces of a delta, how a delta file writes them, and how they make our copy of a file.

use std::error::Error;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::Base64Bytes;

/// The pieces of our copy of a file in the order of the file. A delta file contains them as JSON.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "tsify", derive(tsify::Tsify))]
#[serde(transparent)]
pub struct DeltaPieces(pub Vec<DeltaPiece>);

/// A piece of our copy of a fetched file.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[cfg_attr(feature = "tsify", derive(tsify::Tsify))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeltaPiece {
    /// `len` bytes of the fetched file from `offset` on.
    Copy { offset: u64, len: u64 },
    /// Bytes of our own.
    Literal { bytes: Base64Bytes },
    /// `len` bytes of our own, each of them `byte`.
    Fill { byte: u8, len: u64 },
}

impl DeltaPieces {
    /// Read the pieces from the bytes of a delta file.
    ///
    /// # Errors
    ///
    /// The error of the JSON reader when the bytes are not pieces.
    pub fn from_json(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }

    /// The bytes of the delta file of the pieces.
    ///
    /// # Errors
    ///
    /// The error of the JSON writer when it cannot write the pieces.
    pub fn to_json(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Check that every copy lies inside a fetched file of `fetched_size` bytes, and that the
    /// pieces make a file of `size` bytes.
    ///
    /// # Errors
    ///
    /// [`DeltaFault`] for the first copy outside the fetched file, or for pieces of another length
    /// than `size`.
    pub fn check(&self, fetched_size: u64, size: u64) -> Result<(), DeltaFault> {
        let mut made = 0u64;
        for piece in &self.0 {
            let len = match piece {
                DeltaPiece::Copy { offset, len } => {
                    if offset
                        .checked_add(*len)
                        .is_none_or(|end| end > fetched_size)
                    {
                        return Err(DeltaFault::CopyOutsideFetched {
                            offset: *offset,
                            len: *len,
                            fetched_size,
                        });
                    }
                    *len
                }
                // `usize` is at most 64 bits wide, so the length always fits.
                DeltaPiece::Literal { bytes } => bytes.as_bytes().len() as u64,
                DeltaPiece::Fill { len, .. } => *len,
            };
            made = made
                .checked_add(len)
                .filter(|made| *made <= size)
                .ok_or(DeltaFault::LengthDiffers { size })?;
        }
        if made == size {
            Ok(())
        } else {
            Err(DeltaFault::LengthDiffers { size })
        }
    }

    /// Our copy of `fetched` that the pieces make.
    ///
    /// # Errors
    ///
    /// [`DeltaFault::CopyOutsideFetched`] for the first copy outside `fetched`, and
    /// [`DeltaFault::FillTooLong`] for a fill longer than memory can hold.
    pub fn apply(&self, fetched: &[u8]) -> Result<Vec<u8>, DeltaFault> {
        let mut made = Vec::new();
        for piece in &self.0 {
            match piece {
                DeltaPiece::Copy { offset, len } => {
                    made.extend_from_slice(copied_range(fetched, *offset, *len)?);
                }
                DeltaPiece::Literal { bytes } => made.extend_from_slice(bytes.as_bytes()),
                DeltaPiece::Fill { byte, len } => {
                    let end = usize::try_from(*len)
                        .ok()
                        .and_then(|len| made.len().checked_add(len))
                        .ok_or(DeltaFault::FillTooLong { len: *len })?;
                    made.resize(end, *byte);
                }
            }
        }
        Ok(made)
    }
}

/// The `len` bytes of `fetched` from `offset` on.
fn copied_range(fetched: &[u8], offset: u64, len: u64) -> Result<&[u8], DeltaFault> {
    let outside = || DeltaFault::CopyOutsideFetched {
        offset,
        len,
        // `usize` is at most 64 bits wide, so the length always fits.
        fetched_size: fetched.len() as u64,
    };
    let start = usize::try_from(offset).map_err(|_| outside())?;
    let end = usize::try_from(len)
        .ok()
        .and_then(|len| start.checked_add(len))
        .ok_or_else(outside)?;
    fetched.get(start..end).ok_or_else(outside)
}

/// Why the pieces of a delta do not make our copy from the fetched file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeltaFault {
    /// A piece copies bytes from outside the fetched file.
    CopyOutsideFetched {
        offset: u64,
        len: u64,
        fetched_size: u64,
    },
    /// The pieces do not add up to the `size` bytes of our copy.
    LengthDiffers { size: u64 },
    /// A piece fills more bytes than memory can hold.
    FillTooLong { len: u64 },
}

impl fmt::Display for DeltaFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CopyOutsideFetched {
                offset,
                len,
                fetched_size,
            } => write!(
                f,
                "the delta copies {len} bytes from byte {offset} of a fetched file of \
                 {fetched_size} bytes"
            ),
            Self::LengthDiffers { size } => write!(
                f,
                "the pieces of the delta do not add up to the {size} bytes of the edited file"
            ),
            Self::FillTooLong { len } => {
                write!(f, "the delta fills {len} bytes, more than memory can hold")
            }
        }
    }
}

impl Error for DeltaFault {}

#[cfg(test)]
mod tests {
    use super::*;

    const FETCHED: &[u8] = b"value=1\nkeep this line\n";

    fn pieces() -> DeltaPieces {
        DeltaPieces(vec![
            DeltaPiece::Copy { offset: 0, len: 6 },
            DeltaPiece::Literal {
                bytes: Base64Bytes::new(b"0".to_vec()),
            },
            DeltaPiece::Copy { offset: 7, len: 16 },
        ])
    }

    #[test]
    fn pieces_inside_the_fetched_file_that_make_the_size_are_accepted() {
        assert_eq!(pieces().check(23, 23), Ok(()));
    }

    #[test]
    fn a_copy_past_the_end_of_the_fetched_file_is_refused() {
        let outside = Err(DeltaFault::CopyOutsideFetched {
            offset: 7,
            len: 16,
            fetched_size: 22,
        });
        assert_eq!(pieces().check(22, 23), outside);
        assert_eq!(pieces().apply(&FETCHED[..22]), outside.map(|()| Vec::new()));
    }

    #[test]
    fn pieces_of_another_length_are_refused() {
        assert_eq!(
            pieces().check(23, 22),
            Err(DeltaFault::LengthDiffers { size: 22 })
        );
        assert_eq!(
            pieces().check(23, 24),
            Err(DeltaFault::LengthDiffers { size: 24 })
        );
    }

    #[test]
    fn the_pieces_make_our_copy() {
        assert_eq!(
            pieces().apply(FETCHED).unwrap(),
            b"value=0\nkeep this line\n"
        );
    }
}
