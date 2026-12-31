//! In-memory `HostAdapter` implementation for deterministic testing and embedded sandboxes.
//!
//! **Stability: Internal** (see `docs/reference/api-stability.md`). Used by tests and by the fuzz targets.

use lunitte_core::{
    ByteCount, CapSet, DirEntry, HostAdapter, IoError, Offset, OpenMode, ResourceId, ResourceStat,
};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
struct MemoryFile {
    data: Vec<u8>,
    generation: u64,
}

#[derive(Debug, Clone)]
struct OpenHandle {
    path: String,
    mode: OpenMode,
}

/// Deterministic in-memory virtual filesystem implementing `HostAdapter`.
#[derive(Debug, Default)]
pub struct MemoryHost {
    files: BTreeMap<String, MemoryFile>,
    handles: BTreeMap<ResourceId, OpenHandle>,
    next_handle_id: u64,
}

impl MemoryHost {
    /// Creates an empty in-memory host.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts or replaces a file in the in-memory filesystem.
    pub fn insert_file(&mut self, path: impl Into<String>, data: Vec<u8>) {
        let path_str = path.into();
        if let Some(existing) = self.files.get_mut(&path_str) {
            existing.data = data;
            existing.generation = existing.generation.saturating_add(1);
            return;
        }
        self.files.insert(
            path_str,
            MemoryFile {
                data,
                generation: 1,
            },
        );
    }
}

impl HostAdapter for MemoryHost {
    fn open(&mut self, path: &str, mode: OpenMode, caps: &CapSet) -> Result<ResourceId, IoError> {
        if !caps.can_read(path) {
            return Err(IoError::PermissionDenied(path.to_owned()));
        }
        if mode == OpenMode::ReadWrite && !caps.can_write(path) {
            return Err(IoError::PermissionDenied(path.to_owned()));
        }
        if !self.files.contains_key(path) {
            return Err(IoError::NotFound(path.to_owned()));
        }

        self.next_handle_id = self.next_handle_id.saturating_add(1);
        let handle_id = ResourceId(self.next_handle_id);

        let path = path.to_owned();
        self.handles.insert(handle_id, OpenHandle { path, mode });
        Ok(handle_id)
    }

    fn read_at(
        &mut self,
        id: ResourceId,
        offset: Offset,
        buf: &mut [u8],
    ) -> Result<ByteCount, IoError> {
        let Some(handle) = self.handles.get(&id) else {
            return Err(IoError::ClosedResource);
        };
        let Some(file) = self.files.get(&handle.path) else {
            return Err(IoError::NotFound(handle.path.clone()));
        };

        let Ok(start) = usize::try_from(offset.0) else {
            return Ok(ByteCount(0));
        };
        if start >= file.data.len() {
            return Ok(ByteCount(0));
        }
        let available = &file.data[start..];
        let to_copy = available.len().min(buf.len());
        buf[..to_copy].copy_from_slice(&available[..to_copy]);
        Ok(ByteCount(to_copy as u64))
    }

    fn write_all_at(&mut self, id: ResourceId, offset: Offset, data: &[u8]) -> Result<(), IoError> {
        let Some(handle) = self.handles.get(&id) else {
            return Err(IoError::ClosedResource);
        };
        if handle.mode != OpenMode::ReadWrite {
            return Err(IoError::PermissionDenied("read-only handle".to_owned()));
        }
        let Some(file) = self.files.get_mut(&handle.path) else {
            return Err(IoError::NotFound(handle.path.clone()));
        };

        let Ok(start) = usize::try_from(offset.0) else {
            return Err(IoError::Other(
                "offset exceeds addressable memory".to_owned(),
            ));
        };
        let end = start.saturating_add(data.len());
        if end > file.data.len() {
            file.data.resize(end, 0);
        }
        file.data[start..end].copy_from_slice(data);
        file.generation = file.generation.saturating_add(1);
        Ok(())
    }

    fn flush(&mut self, id: ResourceId) -> Result<(), IoError> {
        if self.handles.contains_key(&id) {
            Ok(())
        } else {
            Err(IoError::ClosedResource)
        }
    }

    fn close(&mut self, id: ResourceId) -> Result<(), IoError> {
        if self.handles.remove(&id).is_some() {
            Ok(())
        } else {
            Err(IoError::ClosedResource)
        }
    }

    fn stat(&self, id: ResourceId) -> Result<ResourceStat, IoError> {
        let Some(handle) = self.handles.get(&id) else {
            return Err(IoError::ClosedResource);
        };
        let Some(file) = self.files.get(&handle.path) else {
            return Err(IoError::NotFound(handle.path.clone()));
        };
        Ok(ResourceStat {
            size: ByteCount(file.data.len() as u64),
            generation: file.generation,
        })
    }

    fn list_dir(&self, prefix: &str, caps: &CapSet) -> Result<Vec<DirEntry>, IoError> {
        if !caps.can_read(prefix) {
            return Err(IoError::PermissionDenied(prefix.to_owned()));
        }
        // `dir` holds `dir/a`, not `dir-other/a`.
        let inside = format!("{}/", prefix.trim_end_matches('/'));
        let entries = self
            .files
            .keys()
            .filter(|k| k.starts_with(&inside))
            .map(|k| DirEntry {
                path: k.clone(),
                is_dir: false,
            })
            .collect();
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_capabilities_and_generation_tracking() {
        let mut host = MemoryHost::new();
        host.insert_file("sample.png", b"\x89PNG\r\n\x1a\n".to_vec());

        let mut caps = CapSet::new();
        assert_eq!(
            host.open("sample.png", OpenMode::ReadOnly, &caps),
            Err(IoError::PermissionDenied("sample.png".to_owned()))
        );

        caps.grant_read("sample.png");
        assert_eq!(
            host.open("sample.png", OpenMode::ReadWrite, &caps),
            Err(IoError::PermissionDenied("sample.png".to_owned()))
        );

        let Ok(id) = host.open("sample.png", OpenMode::ReadOnly, &caps) else {
            panic!("read-only open should succeed");
        };
        let Ok(stat1) = host.stat(id) else {
            panic!("stat should succeed");
        };
        assert_eq!(stat1.size, ByteCount(8));
        assert_eq!(stat1.generation, 1);
        assert_eq!(host.close(id), Ok(()));
        assert_eq!(host.stat(id), Err(IoError::ClosedResource));
    }

    #[test]
    fn a_directory_lists_only_what_is_inside_it() {
        let mut host = MemoryHost::new();
        for path in ["logs/a", "logs-secret/b", "logs"] {
            host.insert_file(path, Vec::new());
        }
        let mut caps = CapSet::new();
        caps.grant_read("logs");
        let listed = host.list_dir("logs", &caps).unwrap_or_default();
        let paths: Vec<String> = listed.into_iter().map(|e| e.path).collect();
        assert_eq!(paths, ["logs/a"]);
    }
}
