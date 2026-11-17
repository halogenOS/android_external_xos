// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-or-later
//! The parts of a split archive read as one stream.

use std::error::Error;
use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};

/// The parts of an archive, each following the one before it, as 7-Zip
/// splits an archive into volumes.
pub(crate) struct JoinedParts<P> {
    parts: Vec<P>,
    /// The offset of the first byte of each part.
    starts: Vec<u64>,
    len: u64,
    position: u64,
}

impl<P: Read + Seek> JoinedParts<P> {
    /// The parts in their order, each as long as its end lies from its start.
    pub(crate) fn new(mut parts: Vec<P>) -> io::Result<Self> {
        let mut len = 0;
        let starts = parts
            .iter_mut()
            .map(|part| {
                let start = len;
                len += part.seek(SeekFrom::End(0)).map_err(part_unreadable)?;
                Ok(start)
            })
            .collect::<io::Result<_>>()?;
        Ok(Self {
            parts,
            starts,
            len,
            position: 0,
        })
    }
}

impl<P: Read + Seek> Read for JoinedParts<P> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let index = self.starts.partition_point(|start| *start <= self.position) - 1;
        let part_end = self.starts.get(index + 1).copied().unwrap_or(self.len);
        let wanted =
            usize::try_from(part_end - self.position).map_or(buf.len(), |left| left.min(buf.len()));
        let part = &mut self.parts[index];
        let _position_set_above: u64 = part
            .seek(SeekFrom::Start(self.position - self.starts[index]))
            .map_err(part_unreadable)?;
        let read = part.read(&mut buf[..wanted]).map_err(part_unreadable)?;
        if read == 0 {
            return Err(part_unreadable(io::ErrorKind::UnexpectedEof.into()));
        }
        self.position += read as u64;
        Ok(read)
    }
}

impl<P> Seek for JoinedParts<P> {
    /// A position behind the end is allowed; a read there returns 0 bytes.
    fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
        let (base, delta) = match target {
            SeekFrom::Start(position) => (position, 0),
            SeekFrom::Current(delta) => (self.position, delta),
            SeekFrom::End(delta) => (self.len, delta),
        };
        self.position = base.checked_add_signed(delta).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek to a position before the start or past u64",
            )
        })?;
        Ok(self.position)
    }
}

/// A part that could not be read, told apart by its type from data that
/// the decoder refuses, as both arrive as an `io::Error`.
#[derive(Debug)]
pub(crate) struct PartUnreadable(pub(crate) io::Error);

impl fmt::Display for PartUnreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Error for PartUnreadable {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.0)
    }
}

fn part_unreadable(error: io::Error) -> io::Error {
    io::Error::other(PartUnreadable(error))
}
