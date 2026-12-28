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
    Little,
    Big,
}

/// Built-in binary primitive types supported by Lunitte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrimitiveType {
    U8,
    I8,
    U16(Endianness),
    I16(Endianness),
    U32(Endianness),
    I32(Endianness),
    U64(Endianness),
    I64(Endianness),
    F32(Endianness),
    F64(Endianness),
    Uleb128,
    Sleb128,
}

impl PrimitiveType {
    /// Resolves a source-level type name such as `u32le`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        use Endianness::{Big, Little};
        Some(match name {
            "u8" => Self::U8,
            "i8" => Self::I8,
            "uleb128" => Self::Uleb128,
            "sleb128" => Self::Sleb128,
            _ => {
                let (kind, order) = match (name.strip_suffix("le"), name.strip_suffix("be")) {
                    (Some(kind), _) => (kind, Little),
                    (_, Some(kind)) => (kind, Big),
                    _ => return None,
                };
                match kind {
                    "u16" => Self::U16(order),
                    "i16" => Self::I16(order),
                    "u32" => Self::U32(order),
                    "i32" => Self::I32(order),
                    "u64" => Self::U64(order),
                    "i64" => Self::I64(order),
                    "f32" => Self::F32(order),
                    "f64" => Self::F64(order),
                    _ => return None,
                }
            }
        })
    }

    /// Returns the fixed byte width if the primitive has a static size.
    #[must_use]
    pub const fn fixed_byte_width(self) -> Option<Length> {
        match self {
            Self::U8 | Self::I8 => Some(Length(1)),
            Self::U16(_) | Self::I16(_) => Some(Length(2)),
            Self::U32(_) | Self::I32(_) | Self::F32(_) => Some(Length(4)),
            Self::U64(_) | Self::I64(_) | Self::F64(_) => Some(Length(8)),
            Self::Uleb128 | Self::Sleb128 => None,
        }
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
        assert_eq!(PrimitiveType::U8.fixed_byte_width(), Some(Length(1)));
        assert_eq!(
            PrimitiveType::U32(Endianness::Big).fixed_byte_width(),
            Some(Length(4))
        );
        assert_eq!(PrimitiveType::Uleb128.fixed_byte_width(), None);
    }
}
