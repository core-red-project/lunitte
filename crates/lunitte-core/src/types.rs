//! Dimensional binary types (`Offset`, `Length`, `ByteCount`) and primitive representations.

/// Absolute byte position from the start of a binary resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Offset(pub u64);

/// Declared structural length of a field, chunk, or sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Length(pub u64);

/// Physical number of bytes read, written, or remaining.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ByteCount(pub u64);

impl Offset {
    /// Advances the offset by `len` bytes, returning `None` on overflow.
    #[must_use]
    pub const fn checked_add(self, len: Length) -> Option<Self> {
        match self.0.checked_add(len.0) {
            Some(next) => Some(Self(next)),
            None => None,
        }
    }
}

impl From<Length> for ByteCount {
    fn from(value: Length) -> Self {
        Self(value.0)
    }
}

impl From<ByteCount> for Length {
    fn from(value: ByteCount) -> Self {
        Self(value.0)
    }
}

/// Byte order for multi-byte primitives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Endianness {
    /// Least significant byte first.
    Little,
    /// Most significant byte first.
    Big,
}

/// Text encodings usable in a layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextEncoding {
    /// UTF-8.
    Utf8,
    /// UTF-16.
    Utf16(Endianness),
    /// ASCII.
    Ascii,
    /// Latin-1.
    Latin1,
}

/// Built-in binary primitive types supported by Lunitte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrimitiveType {
    /// Unsigned integer of 1, 2, 3, 4, 5, 6, 8, or 16 bytes.
    Uint(u8, Endianness),
    /// A signed integer of a width in bytes.
    Sint(u8, Endianness),
    /// Half precision float.
    F16(Endianness),
    /// `bfloat16`.
    Bf16(Endianness),
    /// Single precision float.
    F32(Endianness),
    /// Double precision float.
    F64(Endianness),
    /// x87 extended float.
    F80(Endianness),
    /// Quadruple precision float.
    F128(Endianness),
    /// Signed fixed point with `integer.fraction` bits.
    Fixed(u8, u8, Endianness),
    /// Unsigned LEB128.
    Uleb128,
    /// Signed LEB128.
    Sleb128,
    /// MIDI variable-length quantity.
    Vlq,
    /// `ZigZag` variable-length integer.
    Zigzag,
    /// ID3 integer using 7 bits of each of 4 bytes.
    Synchsafe,
    /// A byte that is 0 or 1.
    Bool,
    /// Binary-coded decimal.
    Bcd,
    /// Four characters naming a kind.
    Fourcc,
    /// A UUID in network order.
    Uuid,
    /// Microsoft mixed-endian UUID.
    Guid,
    /// 32-bit seconds since 1970.
    Unix32(Endianness),
    /// 64-bit seconds since 1970.
    Unix64(Endianness),
    /// MS-DOS date and time.
    DosDatetime,
    /// Windows `FILETIME`.
    Filetime,
    /// HFS+ time.
    HfsTime,
    /// `terminated` text ends at a NUL; otherwise an array gives its byte length.
    Text(TextEncoding, bool),
}

impl PrimitiveType {
    /// Resolves a source-level type name such as `u32le` or `fixed<16,16>be`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        use Endianness::{Big, Little};
        use TextEncoding as E;
        let whole = match name {
            "u8" => Self::Uint(1, Little),
            "i8" => Self::Sint(1, Little),
            "uleb128" => Self::Uleb128,
            "sleb128" => Self::Sleb128,
            "vlq" => Self::Vlq,
            "zigzag" => Self::Zigzag,
            "synchsafe" => Self::Synchsafe,
            "bool" => Self::Bool,
            "bcd" => Self::Bcd,
            "fourcc" => Self::Fourcc,
            "uuid" => Self::Uuid,
            "guid" => Self::Guid,
            "dos_datetime" => Self::DosDatetime,
            "filetime" => Self::Filetime,
            "hfs_time" => Self::HfsTime,
            "utf8" => Self::Text(E::Utf8, false),
            "utf8z" => Self::Text(E::Utf8, true),
            "utf16le" => Self::Text(E::Utf16(Little), false),
            "utf16be" => Self::Text(E::Utf16(Big), false),
            "utf16lez" => Self::Text(E::Utf16(Little), true),
            "utf16bez" => Self::Text(E::Utf16(Big), true),
            "ascii" => Self::Text(E::Ascii, false),
            "asciiz" => Self::Text(E::Ascii, true),
            "latin1" => Self::Text(E::Latin1, false),
            "latin1z" => Self::Text(E::Latin1, true),
            _ => {
                let (kind, order) = match (name.strip_suffix("le"), name.strip_suffix("be")) {
                    (Some(kind), _) => (kind, Little),
                    (_, Some(kind)) => (kind, Big),
                    _ => return None,
                };
                return Self::ordered(kind, order);
            }
        };
        Some(whole)
    }

    fn ordered(kind: &str, order: Endianness) -> Option<Self> {
        if let Some(bits) = kind
            .strip_prefix("fixed<")
            .and_then(|k| k.strip_suffix('>'))
        {
            let (int, frac) = bits.split_once(',')?;
            let (int, frac): (u8, u8) = (int.parse().ok()?, frac.parse().ok()?);
            let total = u16::from(int) + u16::from(frac);
            return matches!(total, 8 | 16 | 32 | 64).then_some(Self::Fixed(int, frac, order));
        }
        Some(match kind {
            "f16" => Self::F16(order),
            "bf16" => Self::Bf16(order),
            "f32" => Self::F32(order),
            "f64" => Self::F64(order),
            "f80" => Self::F80(order),
            "f128" => Self::F128(order),
            "unix32" => Self::Unix32(order),
            "unix64" => Self::Unix64(order),
            _ => {
                let bytes = match kind.get(1..)? {
                    "16" => 2,
                    "24" => 3,
                    "32" => 4,
                    "40" => 5,
                    "48" => 6,
                    "64" => 8,
                    "128" => 16,
                    _ => return None,
                };
                match kind.get(..1)? {
                    "u" => Self::Uint(bytes, order),
                    "i" => Self::Sint(bytes, order),
                    _ => return None,
                }
            }
        })
    }

    /// Returns the fixed byte width if the primitive has a static size.
    #[must_use]
    pub const fn fixed_byte_width(self) -> Option<Length> {
        let width = match self {
            Self::Uint(n, _) | Self::Sint(n, _) => n as u64,
            Self::Fixed(int, frac, _) => (int as u64 + frac as u64) / 8,
            Self::Bool | Self::Bcd => 1,
            Self::F16(_) | Self::Bf16(_) => 2,
            Self::F32(_)
            | Self::Fourcc
            | Self::Synchsafe
            | Self::Unix32(_)
            | Self::DosDatetime
            | Self::HfsTime => 4,
            Self::F64(_) | Self::Unix64(_) | Self::Filetime => 8,
            Self::F80(_) => 10,
            Self::F128(_) | Self::Uuid | Self::Guid => 16,
            Self::Uleb128 | Self::Sleb128 | Self::Vlq | Self::Zigzag | Self::Text(..) => {
                return None;
            }
        };
        Some(Length(width))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_checked_add_works() {
        let base = Offset(8);
        assert_eq!(base.checked_add(Length(25)), Some(Offset(33)));
        assert_eq!(Offset(u64::MAX).checked_add(Length(1)), None);
    }

    #[test]
    fn primitive_fixed_widths() {
        assert_eq!(
            PrimitiveType::Uint(1, Endianness::Little).fixed_byte_width(),
            Some(Length(1))
        );
        assert_eq!(
            PrimitiveType::Uint(4, Endianness::Big).fixed_byte_width(),
            Some(Length(4))
        );
        assert_eq!(PrimitiveType::Uleb128.fixed_byte_width(), None);
    }
}
