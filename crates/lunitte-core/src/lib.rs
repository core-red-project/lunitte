//! Platform-agnostic core types, errors, capabilities, and host contract for Lunitte.

pub mod error;
pub mod host;
pub mod types;

pub use error::{BoundsError, CapabilityError, IntegrityError, IoError, LunitteError, ParseError};
pub use host::{CapSet, DirEntry, HostAdapter, OpenMode, ResourceId, ResourceStat};
pub use types::{ByteCount, Endianness, Length, Offset, PrimitiveType, TextEncoding};
