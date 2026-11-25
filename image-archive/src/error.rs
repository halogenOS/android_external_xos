// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only
//! Why an image archive cannot be opened, or an image cannot be extracted
//! from it.

use std::error::Error;
use std::{fmt, io};

use sevenz_rust2::EncoderMethod;

#[derive(Debug)]
pub enum ArchiveError {
    /// The parts are not a 7z archive whose header can be read.
    Open(sevenz_rust2::Error),
    /// The block of the image of the partition uses a coder, given by its
    /// method ID, that the reader cannot decode.
    CoderUndecodable { partition: String, coder: Vec<u8> },
    /// The archive has no image of the partition with data.
    ImageMissing { partition: String },
    /// A part of the archive cannot be read.
    Read(io::Error),
    /// The decoded data of an entry is damaged, or does not match its
    /// checksum.
    Data(io::Error),
    /// The sink failed to store the image.
    Write(io::Error),
    /// The LZMA2 stream of a block has no chunk header at `offset` in the
    /// archive, where the chunk before it ends.
    ChunkHeader { offset: u64 },
    /// The image decoded from a decoder start has another CRC32 than the
    /// one that the archive lists.
    ImageDiffers {
        partition: String,
        listed: u64,
        found: u32,
    },
    /// No reset of the dictionary from which the image decodes is known:
    /// the search read the whole block of the image and found none, or the
    /// walked starts handed in begin after the start of the image.
    NoDecoderStart { partition: String },
    /// A decoder start was handed in for an image whose block is not one
    /// LZMA2 stream, which does not have any reset of the dictionary to
    /// start from.
    DecoderStartOutsideLzma2Stream { partition: String },
}

impl fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open(source) => write!(f, "the archive cannot be opened: {source}"),
            Self::CoderUndecodable { partition, coder } => match EncoderMethod::by_id(coder) {
                Some(method) => write!(
                    f,
                    "the block of {partition}.img uses the coder {}, which cannot be decoded",
                    method.name()
                ),
                None => write!(
                    f,
                    "the block of {partition}.img uses the coder with the ID {coder:02X?}, which \
                     cannot be decoded"
                ),
            },
            Self::ImageMissing { partition } => {
                write!(f, "the archive has no image {partition}.img")
            }
            Self::Read(source) => write!(f, "the archive cannot be read: {source}"),
            Self::Data(source) => write!(f, "the data of the archive is damaged: {source}"),
            Self::Write(source) => write!(f, "the image cannot be written: {source}"),
            Self::ChunkHeader { offset } => write!(
                f,
                "the archive has no LZMA2 chunk header at byte {offset}, where the chunk before \
                 it ends"
            ),
            Self::ImageDiffers {
                partition,
                listed,
                found,
            } => write!(
                f,
                "{partition}.img decoded to the CRC32 {found:08X}, and the archive lists \
                 {listed:08X}"
            ),
            Self::NoDecoderStart { partition } => write!(
                f,
                "the block of {partition}.img has no reset of the dictionary from which the image \
                 decodes"
            ),
            Self::DecoderStartOutsideLzma2Stream { partition } => write!(
                f,
                "the block of {partition}.img is not one LZMA2 stream, so it does not have a reset \
                 of the dictionary for a decoder to start from"
            ),
        }
    }
}

impl Error for ArchiveError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Open(source) => Some(source),
            Self::Read(source) | Self::Data(source) | Self::Write(source) => Some(source),
            Self::CoderUndecodable { .. }
            | Self::ImageMissing { .. }
            | Self::ChunkHeader { .. }
            | Self::ImageDiffers { .. }
            | Self::NoDecoderStart { .. }
            | Self::DecoderStartOutsideLzma2Stream { .. } => None,
        }
    }
}
