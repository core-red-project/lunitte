//! Native OS `HostAdapter` implementation backed by `std::fs`.
//!
//! **Stability: Internal** (see `docs/reference/api-stability.md`). What the command line and built programs run over.

use lunitte_core::{
    ByteCount, CapSet, DirEntry, HostAdapter, IoError, Offset, OpenMode, ResourceId, ResourceStat,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::time::UNIX_EPOCH;

#[derive(Debug)]
struct NativeHandle {
    file: File,
    mode: OpenMode,
    local_writes: u64,
}

/// Native operating system host adapter using `std::fs`.
#[derive(Debug, Default)]
pub struct NativeHost {
    handles: BTreeMap<ResourceId, NativeHandle>,
    next_id: u64,
    /// What `list_dir` found at each path: a link put there since leads
    /// elsewhere.
    listed: RefCell<BTreeMap<String, Identity>>,
}

/// The device and file number, which stay with a file whatever its path.
type Identity = Option<(u64, u64)>;

#[cfg(unix)]
#[allow(clippy::unnecessary_wraps)] // Other systems have none.
fn identity(meta: &Metadata) -> Identity {
    use std::os::unix::fs::MetadataExt;
    Some((meta.dev(), meta.ino()))
}

// The standard library gives no file number outside Unix (ADR 0006).
#[cfg(not(unix))]
fn identity(_: &Metadata) -> Identity {
    None
}

/// When the content last changed. The change time is included because, unlike
/// the modification time, no program can set it back.
fn changed_at(meta: &Metadata) -> u64 {
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0_u64, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    #[cfg(unix)]
    let modified = {
        use std::os::unix::fs::MetadataExt;
        let status = meta.ctime().wrapping_mul(1_000_000_000) + meta.ctime_nsec();
        modified.rotate_left(32) ^ status.cast_unsigned()
    };
    modified
}

impl NativeHost {
    /// Creates a new native OS host adapter.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

fn map_io_err(path: &str, err: &std::io::Error) -> IoError {
    match err.kind() {
        std::io::ErrorKind::NotFound => IoError::NotFound(path.to_owned()),
        std::io::ErrorKind::PermissionDenied => IoError::PermissionDenied(path.to_owned()),
        _ => IoError::Other(err.to_string()),
    }
}

impl HostAdapter for NativeHost {
    fn open(&mut self, path: &str, mode: OpenMode, caps: &CapSet) -> Result<ResourceId, IoError> {
        if !caps.can_read(path) {
            return Err(IoError::PermissionDenied(path.to_owned()));
        }
        if mode == OpenMode::ReadWrite && !caps.can_write(path) {
            return Err(IoError::PermissionDenied(path.to_owned()));
        }

        let file = match mode {
            OpenMode::ReadOnly => OpenOptions::new().read(true).open(path),
            OpenMode::ReadWrite => OpenOptions::new().read(true).write(true).open(path),
        }
        .map_err(|e| map_io_err(path, &e))?;
        let meta = file.metadata().map_err(|e| map_io_err(path, &e))?;
        // What was listed is not what is there now.
        if self
            .listed
            .get_mut()
            .get(path)
            .is_some_and(|was| *was != identity(&meta))
        {
            return Err(IoError::ConcurrentModification);
        }
        // A directory opens like a file and then fails on every read.
        if meta.is_dir() {
            return Err(IoError::Other(format!("`{path}` is a directory")));
        }

        self.next_id = self.next_id.saturating_add(1);
        let id = ResourceId(self.next_id);
        self.handles.insert(
            id,
            NativeHandle {
                file,
                mode,
                local_writes: 0,
            },
        );
        Ok(id)
    }

    fn read_at(
        &mut self,
        id: ResourceId,
        offset: Offset,
        buf: &mut [u8],
    ) -> Result<ByteCount, IoError> {
        let Some(handle) = self.handles.get_mut(&id) else {
            return Err(IoError::ClosedResource);
        };
        handle
            .file
            .seek(SeekFrom::Start(offset.0))
            .map_err(|e| IoError::Other(e.to_string()))?;

        let mut total = 0_usize;
        while total < buf.len() {
            let n = handle
                .file
                .read(&mut buf[total..])
                .map_err(|e| IoError::Other(e.to_string()))?;
            if n == 0 {
                break;
            }
            total += n;
        }
        Ok(ByteCount(total as u64))
    }

    fn write_all_at(&mut self, id: ResourceId, offset: Offset, data: &[u8]) -> Result<(), IoError> {
        let Some(handle) = self.handles.get_mut(&id) else {
            return Err(IoError::ClosedResource);
        };
        if handle.mode != OpenMode::ReadWrite {
            return Err(IoError::PermissionDenied("read-only handle".to_owned()));
        }
        handle
            .file
            .seek(SeekFrom::Start(offset.0))
            .map_err(|e| IoError::Other(e.to_string()))?;
        handle
            .file
            .write_all(data)
            .map_err(|e| IoError::Other(e.to_string()))?;
        handle.local_writes = handle.local_writes.saturating_add(1);
        Ok(())
    }

    fn flush(&mut self, id: ResourceId) -> Result<(), IoError> {
        let Some(handle) = self.handles.get_mut(&id) else {
            return Err(IoError::ClosedResource);
        };
        // `File::flush` is a no-op: only a sync makes a patch durable.
        handle
            .file
            .sync_data()
            .map_err(|e| IoError::Other(e.to_string()))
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
        let meta = handle
            .file
            .metadata()
            .map_err(|e| IoError::Other(e.to_string()))?;
        Ok(ResourceStat {
            size: ByteCount(meta.len()),
            generation: changed_at(&meta) ^ handle.local_writes,
        })
    }

    fn list_dir(&self, path: &str, caps: &CapSet) -> Result<Vec<DirEntry>, IoError> {
        if !caps.can_read(path) {
            return Err(IoError::PermissionDenied(path.to_owned()));
        }
        // A listed directory must still be itself, before and after reading it.
        let unmoved = || match self.listed.borrow().get(path) {
            Some(was) => {
                let meta = fs::symlink_metadata(path).map_err(|e| map_io_err(path, &e))?;
                // The number of a removed directory can go to the link that
                // takes its place.
                (meta.is_dir() && *was == identity(&meta))
                    .then_some(())
                    .ok_or(IoError::ConcurrentModification)
            }
            None => Ok(()),
        };
        unmoved()?;
        let read_dir = fs::read_dir(path).map_err(|e| map_io_err(path, &e))?;
        let mut entries = Vec::new();
        for item in read_dir {
            let entry = item.map_err(|e| IoError::Other(e.to_string()))?;
            // Of the entry itself, not of what a link points to.
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(IoError::Other(e.to_string())),
            };
            let kind = meta.file_type();
            // A link could lead out of the granted directory, and opening a
            // pipe or device can block: list only real files and directories.
            if !kind.is_dir() && !kind.is_file() {
                continue;
            }
            let is_dir = kind.is_dir();
            // Read as text with replacements, it could name another file.
            let path = entry.path().into_os_string().into_string().map_err(|p| {
                IoError::Other(format!("`{}` is not a UTF-8 name", p.to_string_lossy()))
            })?;
            entries.push((DirEntry { path, is_dir }, identity(&meta)));
        }
        unmoved()?;
        let mut listed = self.listed.borrow_mut();
        Ok(entries
            .into_iter()
            .map(|(entry, found)| {
                listed.insert(entry.path.clone(), found);
                entry
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_host_enforces_caps_and_reads_writes() {
        let temp_path = std::env::temp_dir().join(format!(
            "lunitte_native_host_test_{}.bin",
            std::process::id()
        ));
        let path_str = temp_path.to_string_lossy().into_owned();
        assert!(
            fs::write(&temp_path, b"LUNITTE_TEST").is_ok(),
            "failed to create temp test file"
        );

        let mut host = NativeHost::new();
        let mut caps = CapSet::new();
        assert_eq!(
            host.open(&path_str, OpenMode::ReadOnly, &caps),
            Err(IoError::PermissionDenied(path_str.clone()))
        );

        caps.grant_read(&path_str);
        caps.grant_write(&path_str);
        let Ok(id) = host.open(&path_str, OpenMode::ReadWrite, &caps) else {
            panic!("open with read+write caps should succeed");
        };

        let mut buf = [0_u8; 7];
        assert_eq!(host.read_at(id, Offset(0), &mut buf), Ok(ByteCount(7)));
        assert_eq!(&buf, b"LUNITTE");

        assert_eq!(host.write_all_at(id, Offset(8), b"PASS"), Ok(()));
        assert_eq!(host.flush(id), Ok(()));
        assert_eq!(host.close(id), Ok(()));
        assert_eq!(host.stat(id), Err(IoError::ClosedResource));

        let _ = fs::remove_file(&temp_path);
    }

    #[test]
    fn a_directory_does_not_open_as_a_file() {
        let path = std::env::temp_dir().to_string_lossy().into_owned();
        let mut caps = CapSet::new();
        caps.grant_read(&path);
        let opened = NativeHost::new().open(&path, OpenMode::ReadOnly, &caps);
        assert!(matches!(opened, Err(IoError::Other(_))), "{opened:?}");
    }

    #[cfg(unix)]
    #[test]
    fn listing_skips_links_that_leave_the_directory() {
        let root = std::env::temp_dir().join(format!("lunitte_links_{}", std::process::id()));
        let inside = root.join("granted");
        assert!(fs::create_dir_all(&inside).is_ok());
        assert!(fs::write(root.join("secret"), b"secret").is_ok());
        assert!(fs::write(inside.join("real"), b"real").is_ok());
        assert!(std::os::unix::fs::symlink(root.join("secret"), inside.join("file_link")).is_ok());
        assert!(std::os::unix::fs::symlink(&root, inside.join("dir_link")).is_ok());

        let path = inside.to_string_lossy().into_owned();
        let mut caps = CapSet::new();
        caps.grant_read(&path);
        let listed = NativeHost::new().list_dir(&path, &caps);
        let _ = fs::remove_dir_all(&root);
        let names: Vec<String> = listed
            .unwrap_or_default()
            .into_iter()
            .map(|e| e.path)
            .collect();
        assert_eq!(names, [format!("{path}/real")]);
    }

    // macOS refuses to create such a name.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_that_is_not_text_stops_the_listing() {
        use std::os::unix::ffi::OsStrExt;
        let root = std::env::temp_dir().join(format!("lunitte_names_{}", std::process::id()));
        assert!(fs::create_dir_all(&root).is_ok());
        let name = std::ffi::OsStr::from_bytes(b"a\xff");
        assert!(fs::write(root.join(name), b"x").is_ok());
        let path = root.to_string_lossy().into_owned();
        let mut caps = CapSet::new();
        caps.grant_read(&path);
        let listed = NativeHost::new().list_dir(&path, &caps);
        let _ = fs::remove_dir_all(&root);
        assert!(matches!(listed, Err(IoError::Other(_))), "{listed:?}");
    }

    #[cfg(unix)]
    #[test]
    fn what_takes_the_place_of_a_listed_entry_is_not_read() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("lunitte_swap_{}", std::process::id()));
        let inside = root.join("granted");
        assert!(fs::create_dir_all(inside.join("sub")).is_ok());
        assert!(fs::write(root.join("secret"), b"secret").is_ok());
        assert!(fs::write(inside.join("file"), b"file").is_ok());
        let path = |name: &str| inside.join(name).to_string_lossy().into_owned();

        let mut host = NativeHost::new();
        let mut caps = CapSet::new();
        let top = inside.to_string_lossy().into_owned();
        for granted in [&top, &path("file"), &path("sub")] {
            caps.grant_read(granted);
        }
        assert!(host.list_dir(&top, &caps).is_ok());
        assert!(fs::remove_file(inside.join("file")).is_ok());
        assert!(symlink(root.join("secret"), inside.join("file")).is_ok());
        assert!(fs::remove_dir(inside.join("sub")).is_ok());
        assert!(symlink(&root, inside.join("sub")).is_ok());
        let opened = host.open(&path("file"), OpenMode::ReadOnly, &caps);
        let listed = host.list_dir(&path("sub"), &caps);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(opened, Err(IoError::ConcurrentModification));
        assert_eq!(listed, Err(IoError::ConcurrentModification));
    }

    #[cfg(unix)]
    #[test]
    fn a_change_that_restores_the_date_is_seen() {
        let path = std::env::temp_dir().join(format!("lunitte_date_{}", std::process::id()));
        assert!(fs::write(&path, b"before").is_ok());
        let name = path.to_string_lossy().into_owned();
        let mut host = NativeHost::new();
        let mut caps = CapSet::new();
        caps.grant_read(&name);
        let Ok(id) = host.open(&name, OpenMode::ReadOnly, &caps) else {
            panic!("open should succeed");
        };
        let before = host.stat(id);
        let date = fs::metadata(&path).and_then(|m| m.modified());
        // Longer than the step of a coarse file clock.
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(fs::write(&path, b"after!").is_ok());
        let restored = OpenOptions::new()
            .write(true)
            .open(&path)
            .and_then(|f| f.set_modified(date?));
        let after = host.stat(id);
        let _ = fs::remove_file(&path);
        assert!(restored.is_ok());
        assert_ne!(before, after);
    }
}
