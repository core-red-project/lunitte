//! Platform-agnostic host adapter contract and capability model.

use crate::error::IoError;
use crate::types::{ByteCount, Offset};
use std::collections::BTreeSet;

/// Opaque handle identifying an open host resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ResourceId(pub u64);

/// Access mode requested when opening a resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OpenMode {
    /// Reading only.
    ReadOnly,
    /// Reading and writing.
    ReadWrite,
}

/// Snapshot metadata used to detect concurrent modifications during `inspect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResourceStat {
    /// Its size in bytes.
    pub size: ByteCount,
    /// A number that changes when the file does.
    pub generation: u64,
}

/// Entry returned when listing a directory resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    /// The path, as it can be opened.
    pub path: String,
    /// Whether it is a folder.
    pub is_dir: bool,
}

/// Explicit read/write capability set granted to an execution scope.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapSet {
    read_paths: BTreeSet<String>,
    write_paths: BTreeSet<String>,
}

impl CapSet {
    /// Creates an empty capability set with no permissions.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Grants read capability for `path`.
    pub fn grant_read(&mut self, path: impl Into<String>) {
        self.read_paths.insert(path.into());
    }

    /// Grants write capability for `path`.
    pub fn grant_write(&mut self, path: impl Into<String>) {
        self.write_paths.insert(path.into());
    }

    /// Checks whether reading `path` is permitted.
    #[must_use]
    pub fn can_read(&self, path: &str) -> bool {
        self.read_paths.contains(path)
    }

    /// Checks whether writing `path` is permitted.
    #[must_use]
    pub fn can_write(&self, path: &str) -> bool {
        self.write_paths.contains(path)
    }
}

/// Contract implemented by Native OS, Web/WASM, or custom hosts.
pub trait HostAdapter {
    /// Opens `path`, if `caps` allows it.
    fn open(&mut self, path: &str, mode: OpenMode, caps: &CapSet) -> Result<ResourceId, IoError>;

    /// Reads into `buf` from `offset`, returning how many bytes there were.
    fn read_at(
        &mut self,
        id: ResourceId,
        offset: Offset,
        buf: &mut [u8],
    ) -> Result<ByteCount, IoError>;

    /// Overwrites the bytes at `offset`; a file never grows.
    fn write_all_at(&mut self, id: ResourceId, offset: Offset, data: &[u8]) -> Result<(), IoError>;

    /// Makes what was written durable.
    fn flush(&mut self, id: ResourceId) -> Result<(), IoError>;

    /// Releases the resource; its id is no longer valid.
    fn close(&mut self, id: ResourceId) -> Result<(), IoError>;

    /// The size and generation of an open resource.
    fn stat(&self, id: ResourceId) -> Result<ResourceStat, IoError>;

    /// The entries of a folder, if `caps` allows reading it.
    fn list_dir(&self, path: &str, caps: &CapSet) -> Result<Vec<DirEntry>, IoError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_set_separates_read_and_write() {
        let mut caps = CapSet::new();
        caps.grant_read("image.png");
        assert!(caps.can_read("image.png"));
        assert!(!caps.can_write("image.png"));

        caps.grant_write("image.png");
        assert!(caps.can_write("image.png"));
    }
}
