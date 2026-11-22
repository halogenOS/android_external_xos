// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only
//! The coders of each block of the archive, read once when the archive is
//! opened. A block of one LZMA2 stream decodes from every reset of its
//! dictionary, an uncompressed block from every byte, and a block of other
//! coders only from its start.

use std::io::{self, Read};

use lzma_rust2::filter::bcj::BcjReader;
use lzma_rust2::filter::delta::DeltaReader;
use lzma_rust2::{Lzma2Reader, LzmaReader};
use sevenz_rust2::{Block, Coder, EncoderMethod};

/// The coders of a block, in the order in which they decode its packed
/// bytes.
#[derive(Clone)]
pub(crate) struct BlockCoders {
    coders: Vec<BlockCoder>,
    decoding: BlockDecoding,
}

/// Where a decoder of a block can start.
#[derive(Clone, Copy)]
pub(crate) enum BlockDecoding {
    /// At every reset of the dictionary, in a block of one LZMA2 stream.
    Lzma2Resets,
    /// At every byte, in a block whose coders copy their bytes, so that each
    /// decoded byte lies at the same offset from the block start as its
    /// packed byte.
    EveryByte,
    /// Only at the start of the block.
    BlockStartOnly,
}

/// A coder that the reader of a block decodes.
#[derive(Clone, Copy)]
enum BlockCoder {
    Copy,
    Lzma {
        properties: u8,
        dictionary: u32,
        /// The bytes that the coder decodes to, since an LZMA stream of 7z
        /// does not have an end marker.
        unpacked: u64,
    },
    Lzma2 {
        dictionary: u32,
    },
    Bcj {
        architecture: BcjArchitecture,
        /// The offset in the decoded bytes that the first byte stands for.
        start: usize,
    },
    Delta {
        distance: usize,
    },
}

/// The instruction set whose branch addresses a BCJ filter converts.
#[derive(Clone, Copy)]
enum BcjArchitecture {
    X86,
    PowerPc,
    Ia64,
    Arm,
    ArmThumb,
    Arm64,
    Sparc,
    RiscV,
}

impl BlockCoders {
    /// The coders of `block`, or the first of its coders that the reader
    /// cannot decode. Every coder is read, since the chain from the first
    /// packed stream does not reach a coder of several inputs, such as BCJ2,
    /// in every block.
    pub(crate) fn read(block: &Block) -> Result<Self, &Coder> {
        let coders = block
            .coders
            .iter()
            .enumerate()
            .map(|(index, coder)| {
                BlockCoder::read(coder, block.get_unpack_size_at_index(index)).ok_or(coder)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let coders: Vec<_> = block
            .ordered_coder_iter()
            .map(|(index, _)| coders[index])
            .collect();
        let decoding = match coders.as_slice() {
            [BlockCoder::Lzma2 { .. }] => BlockDecoding::Lzma2Resets,
            coders if coders.iter().all(|coder| matches!(coder, BlockCoder::Copy)) => {
                BlockDecoding::EveryByte
            }
            _ => BlockDecoding::BlockStartOnly,
        };
        Ok(Self { coders, decoding })
    }

    pub(crate) fn decoding(&self) -> BlockDecoding {
        self.decoding
    }

    /// The largest dictionary of the coders: the decoded bytes that the
    /// decoder of the block contains in memory.
    pub(crate) fn dictionary_len(&self) -> u32 {
        self.coders
            .iter()
            .map(|coder| match coder {
                BlockCoder::Lzma { dictionary, .. } | BlockCoder::Lzma2 { dictionary } => {
                    *dictionary
                }
                BlockCoder::Copy | BlockCoder::Bcj { .. } | BlockCoder::Delta { .. } => 0,
            })
            .max()
            .unwrap_or(0)
    }

    /// The decoder of `packed`, the bytes of the block from its start, or
    /// from a reset of the dictionary for a block of one LZMA2 stream.
    pub(crate) fn decoder<'r>(&self, packed: impl Read + 'r) -> io::Result<Box<dyn Read + 'r>> {
        self.coders
            .iter()
            .try_fold(Box::new(packed) as Box<dyn Read + 'r>, |input, coder| {
                coder.decoder(input)
            })
    }
}

impl BlockCoder {
    /// The coder given by `coder`, with `unpacked` bytes of output, when the
    /// reader decodes it.
    fn read(coder: &Coder, unpacked: u64) -> Option<Self> {
        let properties = coder.properties();
        match coder.encoder_method_id() {
            EncoderMethod::ID_COPY => Some(Self::Copy),
            EncoderMethod::ID_LZMA => match *properties {
                [properties, a, b, c, d] => Some(Self::Lzma {
                    properties,
                    dictionary: u32::from_le_bytes([a, b, c, d]),
                    unpacked,
                }),
                _ => None,
            },
            EncoderMethod::ID_LZMA2 => match *properties {
                [property] => {
                    lzma2_dictionary_size(property).map(|dictionary| Self::Lzma2 { dictionary })
                }
                _ => None,
            },
            EncoderMethod::ID_DELTA => match *properties {
                [distance] => Some(Self::Delta {
                    distance: usize::from(distance) + 1,
                }),
                _ => None,
            },
            id => Some(Self::Bcj {
                architecture: BcjArchitecture::read(id)?,
                start: match *properties {
                    [] => 0,
                    [a, b, c, d] => usize::try_from(u32::from_le_bytes([a, b, c, d])).ok()?,
                    _ => return None,
                },
            }),
        }
    }

    fn decoder<'r>(self, input: Box<dyn Read + 'r>) -> io::Result<Box<dyn Read + 'r>> {
        Ok(match self {
            Self::Copy => input,
            Self::Lzma {
                properties,
                dictionary,
                unpacked,
            } => Box::new(LzmaReader::new_with_props(
                input, unpacked, properties, dictionary, None,
            )?),
            Self::Lzma2 { dictionary } => Box::new(Lzma2Reader::new(input, dictionary, None)),
            Self::Bcj {
                architecture,
                start,
            } => Box::new(architecture.reader(input, start)),
            Self::Delta { distance } => Box::new(DeltaReader::new(input, distance)),
        })
    }
}

impl BcjArchitecture {
    fn read(id: &[u8]) -> Option<Self> {
        match id {
            EncoderMethod::ID_BCJ_X86 => Some(Self::X86),
            EncoderMethod::ID_BCJ_PPC => Some(Self::PowerPc),
            EncoderMethod::ID_BCJ_IA64 => Some(Self::Ia64),
            EncoderMethod::ID_BCJ_ARM => Some(Self::Arm),
            EncoderMethod::ID_BCJ_ARM_THUMB => Some(Self::ArmThumb),
            EncoderMethod::ID_BCJ_ARM64 => Some(Self::Arm64),
            EncoderMethod::ID_BCJ_SPARC => Some(Self::Sparc),
            EncoderMethod::ID_BCJ_RISCV => Some(Self::RiscV),
            _ => None,
        }
    }

    fn reader<R: Read>(self, input: R, start: usize) -> BcjReader<R> {
        match self {
            Self::X86 => BcjReader::new_x86(input, start),
            Self::PowerPc => BcjReader::new_ppc(input, start),
            Self::Ia64 => BcjReader::new_ia64(input, start),
            Self::Arm => BcjReader::new_arm(input, start),
            Self::ArmThumb => BcjReader::new_arm_thumb(input, start),
            Self::Arm64 => BcjReader::new_arm64(input, start),
            Self::Sparc => BcjReader::new_sparc(input, start),
            Self::RiscV => BcjReader::new_riscv(input, start),
        }
    }
}

/// The dictionary size that the property byte of an LZMA2 coder gives:
/// section 5.3.1 of the .xz file format 1.2.1,
/// <https://tukaani.org/xz/xz-file-format.txt>, read on 2026-11-17. A byte
/// above 40 is invalid.
fn lzma2_dictionary_size(property: u8) -> Option<u32> {
    match property {
        0..40 => Some((2 | u32::from(property & 1)) << (property / 2 + 11)),
        40 => Some(u32::MAX),
        _ => None,
    }
}
