//! Platform-agnostic binary engine for Lunitte: `ByteView`, `BinaryCursor`, CRC32, and lazy cached reads.

pub mod cache;
pub mod crc;
pub mod cursor;
pub mod view;

pub use cache::{BinarySession, PAGE_SIZE};
pub use crc::{Crc32, crc32, verify_crc32};
pub use cursor::BinaryCursor;
pub use view::ByteView;
