//! Zero-copy immutable view over a binary region.

use lunitte_core::{BoundsError, ByteCount, Length, Offset};
use std::fmt::Write as _;

/// Immutable zero-copy window over an existing byte buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteView<'a> {
    bytes: &'a [u8],
}

impl<'a> ByteView<'a> {
    /// Wraps an existing byte slice as a `ByteView`.
    #[must_use]
    pub const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    /// Returns the underlying byte slice.
    #[must_use]
    pub const fn as_bytes(self) -> &'a [u8] {
        self.bytes
    }

    /// Returns the number of bytes in this view.
    #[must_use]
    pub const fn len(self) -> ByteCount {
        ByteCount(self.bytes.len() as u64)
    }

    /// Returns `true` if the view contains zero bytes.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.bytes.is_empty()
    }

    /// Returns a sub-view starting at `offset` with `len` bytes.
    pub fn slice(self, offset: Offset, len: Length) -> Result<Self, BoundsError> {
        let available = self.len();
        let Some(end) = offset.checked_add(len) else {
            return Err(BoundsError {
                offset,
                requested: len,
                available,
            });
        };
        if end.0 > available.0 {
            return Err(BoundsError {
                offset,
                requested: len,
                available,
            });
        }
        let Ok(start_idx) = usize::try_from(offset.0) else {
            return Err(BoundsError {
                offset,
                requested: len,
                available,
            });
        };
        let Ok(end_idx) = usize::try_from(end.0) else {
            return Err(BoundsError {
                offset,
                requested: len,
                available,
            });
        };
        Ok(Self {
            bytes: &self.bytes[start_idx..end_idx],
        })
    }

    /// Encodes the view as Base64, with padding.
    #[must_use]
    pub fn encode_base64(self) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(self.bytes.len().div_ceil(3) * 4);
        for chunk in self.bytes.chunks(3) {
            let mut word = [0_u8; 3];
            word[..chunk.len()].copy_from_slice(chunk);
            let bits = u32::from_be_bytes([0, word[0], word[1], word[2]]);
            for i in 0..4 {
                if i <= chunk.len() {
                    let index = (bits >> (18 - 6 * i)) & 63;
                    out.push(char::from(ALPHABET[index as usize]));
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    /// Encodes the view as lowercase hexadecimal.
    #[must_use]
    pub fn encode_hex(self) -> String {
        let mut out = String::with_capacity(self.bytes.len() * 2);
        for b in self.bytes {
            let _ = write!(out, "{b:02x}");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_and_hex_work() {
        let view = ByteView::new(b"\x89PNG\r\n\x1a\n");
        let Ok(magic) = view.slice(Offset(1), Length(3)) else {
            panic!("slice within bounds should succeed");
        };
        assert_eq!(magic.as_bytes(), b"PNG");
        assert_eq!(magic.encode_hex(), "504e47");
    }

    #[test]
    fn slice_out_of_bounds_returns_error() {
        let view = ByteView::new(b"abcd");
        let err = view.slice(Offset(2), Length(4));
        assert_eq!(
            err,
            Err(BoundsError {
                offset: Offset(2),
                requested: Length(4),
                available: ByteCount(4),
            })
        );
    }
}
