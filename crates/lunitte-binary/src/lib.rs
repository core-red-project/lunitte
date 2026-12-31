//! Platform-agnostic binary engine for Lunitte: `ByteView`, CRC32, and lazy cached reads.
//!
//! **Stability: Internal** (see `docs/reference/api-stability.md`). Its `pub` items are shared with the other crates of the repository.

pub mod cache;
pub mod crc;
pub mod view;

pub use cache::{BinarySession, PAGE_SIZE};
pub use crc::{Crc32, crc32};
pub use view::ByteView;
