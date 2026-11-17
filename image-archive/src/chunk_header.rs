// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-or-later
//! The header in front of each chunk of an LZMA2 stream, as
//! `src/liblzma/lzma/lzma2_decoder.c` of XZ Utils 5.8 reads it: a control
//! byte, then the sizes of the chunk. lzma-rust2 reads the headers only
//! inside its decoders, so the walks over the chunks read them here.
//!
//! Control byte: `0x00` ends the stream. `0x01` and `0x02` start an
//! uncompressed chunk, with and without a reset of the dictionary, followed
//! by its size less one in two bytes. `0x80` and up start an LZMA chunk:
//! bits 0 to 4 are the highest bits of its unpacked size less one, which
//! two bytes follow, then two bytes of its packed size less one. Bits 5 and
//! 6 are the reset that the chunk starts with. From `0xC0` on a byte of
//! properties follows, and from `0xE0` on the chunk resets the dictionary.

/// The longest chunk header: the control byte of an LZMA chunk, its two
/// sizes and its properties.
pub(crate) const HEADER_LEN_MAX: usize = 6;

/// The most bytes that one chunk spans with its header: an LZMA chunk with
/// properties and 64 KiB of packed data.
pub(crate) const CHUNK_SPAN_MAX: u64 = HEADER_LEN_MAX as u64 + (1 << 16);

/// The header that ends the stream.
pub(crate) const END: u8 = 0x00;
/// An uncompressed chunk that resets the dictionary.
const UNCOMPRESSED_RESET: u8 = 0x01;
/// An uncompressed chunk on the dictionary before it.
const UNCOMPRESSED: u8 = 0x02;
/// The first control byte of an LZMA chunk.
const LZMA: u8 = 0x80;
/// The first control byte of an LZMA chunk with a byte of properties.
const LZMA_PROPERTIES: u8 = 0xC0;
/// The first control byte of an LZMA chunk that resets the dictionary.
const LZMA_RESET: u8 = 0xE0;

/// What the bytes at a position of an LZMA2 stream start with.
pub(crate) enum ChunkStart {
    /// The header that ends the stream, one byte.
    End,
    Chunk(Chunk),
    /// The bytes end inside the header.
    Incomplete,
    /// The control byte starts no chunk.
    Invalid,
}

/// A chunk of an LZMA2 stream.
#[derive(Clone, Copy)]
pub(crate) struct Chunk {
    /// The bytes of the chunk with its header.
    pub(crate) span: u64,
    /// The bytes that the chunk decodes to.
    pub(crate) unpacked: u64,
    /// Whether the chunk resets the dictionary, so a decoder can start at it.
    pub(crate) resets_dictionary: bool,
}

/// What `bytes` starts with, read as the start of a chunk.
pub(crate) fn read_chunk_start(bytes: &[u8]) -> ChunkStart {
    let Some(&control) = bytes.first() else {
        return ChunkStart::Incomplete;
    };
    let header_len = match control {
        END => return ChunkStart::End,
        UNCOMPRESSED_RESET | UNCOMPRESSED => 3,
        LZMA..LZMA_PROPERTIES => 5,
        LZMA_PROPERTIES.. => HEADER_LEN_MAX,
        _ => return ChunkStart::Invalid,
    };
    let Some(header) = bytes.get(..header_len) else {
        return ChunkStart::Incomplete;
    };
    let size = |at: usize| u64::from(u16::from_be_bytes([header[at], header[at + 1]])) + 1;
    ChunkStart::Chunk(if control >= LZMA {
        Chunk {
            span: header_len as u64 + size(3),
            unpacked: (u64::from(control & 0x1F) << 16) + size(1),
            resets_dictionary: control >= LZMA_RESET,
        }
    } else {
        Chunk {
            span: header_len as u64 + size(1),
            unpacked: size(1),
            resets_dictionary: control == UNCOMPRESSED_RESET,
        }
    })
}
