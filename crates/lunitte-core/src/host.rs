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
    ReadOnly,
    ReadWrite,
}

/// Snapshot metadata used to detect concurrent modifications during `inspect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResourceStat {
    pub size: ByteCount,
    pub generation: u64,
}

/// Entry returned when listing a directory resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub path: String,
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
    fn open(&mut self, path: &str, mode: OpenMode, caps: &CapSet) -> Result<ResourceId, IoError>;

    fn read_at(
        &mut self,
        id: ResourceId,
        offset: Offset,
        buf: &mut [u8],
    ) -> Result<ByteCount, IoError>;

    fn write_all_at(&mut self, id: ResourceId, offset: Offset, data: &[u8]) -> Result<(), IoError>;

    fn flush(&mut self, id: ResourceId) -> Result<(), IoError>;

    fn close(&mut self, id: ResourceId) -> Result<(), IoError>;

    fn stat(&self, id: ResourceId) -> Result<ResourceStat, IoError>;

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
