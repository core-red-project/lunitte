//! Sequential imperative cursor over a `ByteView`.

use crate::view::ByteView;
use lunitte_core::{BoundsError, ByteCount, Length, Offset};

/// Stateful cursor for imperative binary parsing.
#[derive(Debug, Clone, Copy)]
pub struct BinaryCursor<'a> {
    view: ByteView<'a>,
    pos: Offset,
}

impl<'a> BinaryCursor<'a> {
    /// Creates a cursor positioned at offset `0`.
    #[must_use]
    pub const fn new(view: ByteView<'a>) -> Self {
        Self {
            view,
            pos: Offset(0),
        }
    }

    /// Returns the current byte offset.
    #[must_use]
    pub const fn position(&self) -> Offset {
        self.pos
    }

    /// Returns the number of unread bytes remaining.
    #[must_use]
    pub const fn remaining(&self) -> ByteCount {
        ByteCount(self.view.len().0.saturating_sub(self.pos.0))
    }

    /// Moves the cursor to an absolute `offset`.
    pub fn seek(&mut self, offset: Offset) -> Result<(), BoundsError> {
        if offset.0 > self.view.len().0 {
            return Err(BoundsError {
                offset,
                requested: Length(0),
                available: self.view.len(),
            });
        }
        self.pos = offset;
        Ok(())
    }

    /// Advances the cursor by `len` bytes without returning them.
    pub fn skip(&mut self, len: Length) -> Result<(), BoundsError> {
        let Some(next) = self.pos.checked_add(len) else {
            return Err(BoundsError {
                offset: self.pos,
                requested: len,
                available: self.view.len(),
            });
        };
        if next.0 > self.view.len().0 {
            return Err(BoundsError {
                offset: self.pos,
                requested: len,
                available: self.view.len(),
            });
        }
        self.pos = next;
        Ok(())
    }

    /// Aligns the cursor forward to the next multiple of `boundary`.
    pub fn align(&mut self, boundary: Length) -> Result<(), BoundsError> {
        if boundary.0 <= 1 {
            return Ok(());
        }
        let rem = self.pos.0 % boundary.0;
        if rem == 0 {
            return Ok(());
        }
        self.skip(Length(boundary.0 - rem))
    }

    /// Peeks `len` bytes at the current position without advancing.
    pub fn peek_bytes(&self, len: Length) -> Result<ByteView<'a>, BoundsError> {
        self.view.slice(self.pos, len)
    }

    /// Reads `len` bytes and advances the cursor.
    pub fn read_bytes(&mut self, len: Length) -> Result<ByteView<'a>, BoundsError> {
        let slice = self.view.slice(self.pos, len)?;
        self.pos = Offset(self.pos.0 + len.0);
        Ok(slice)
    }

    /// Reads a `u8`.
    pub fn read_u8(&mut self) -> Result<u8, BoundsError> {
        let bytes = self.read_bytes(Length(1))?;
        Ok(bytes.as_bytes()[0])
    }

    /// Reads a little-endian `u16`.
    pub fn read_u16le(&mut self) -> Result<u16, BoundsError> {
        let bytes = self.read_bytes(Length(2))?.as_bytes();
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    /// Reads a big-endian `u16`.
    pub fn read_u16be(&mut self) -> Result<u16, BoundsError> {
        let bytes = self.read_bytes(Length(2))?.as_bytes();
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    /// Reads a little-endian `u32`.
    pub fn read_u32le(&mut self) -> Result<u32, BoundsError> {
        let bytes = self.read_bytes(Length(4))?.as_bytes();
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// Reads a big-endian `u32`.
    pub fn read_u32be(&mut self) -> Result<u32, BoundsError> {
        let bytes = self.read_bytes(Length(4))?.as_bytes();
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// Reads a little-endian `u64`.
    pub fn read_u64le(&mut self) -> Result<u64, BoundsError> {
        let b = self.read_bytes(Length(8))?.as_bytes();
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    /// Reads a big-endian `u64`.
    pub fn read_u64be(&mut self) -> Result<u64, BoundsError> {
        let b = self.read_bytes(Length(8))?.as_bytes();
        Ok(u64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_reads_primitives_and_aligns() {
        let data = [
            b'I', b'H', b'D', b'R', // 4 bytes
            0x00, 0x00, 0x01, 0x00, // 256 u32be
            0x01, // 1 byte -> pos 9
            0x00, 0x00, 0x00, // padding to 12
            0x2A, 0x00, // 42 u16le
        ];
        let mut cursor = BinaryCursor::new(ByteView::new(&data));
        let Ok(tag) = cursor.read_bytes(Length(4)) else {
            panic!("tag read should succeed");
        };
        assert_eq!(tag.as_bytes(), b"IHDR");
        assert_eq!(cursor.read_u32be(), Ok(256));
        assert_eq!(cursor.read_u8(), Ok(1));
        assert_eq!(cursor.position(), Offset(9));
        assert_eq!(cursor.align(Length(4)), Ok(()));
        assert_eq!(cursor.position(), Offset(12));
        assert_eq!(cursor.read_u16le(), Ok(42));
        assert_eq!(cursor.remaining(), ByteCount(0));
    }
}
