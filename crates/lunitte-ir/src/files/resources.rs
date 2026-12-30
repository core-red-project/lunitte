//! Opening, reading and closing files, directories and archives.

use super::{
    Arc, BinarySession, File, Files, Heap, HostAdapter, IoError, KEPT_BYTES, KEPT_ENTRIES, Kind,
    Listing, Live, LunitteError, Offset, OpenMode, Outcome, ResourceId, Source, Value, Window, zip,
};

impl Files {
    /// Frees the held slot, keeping what is in it if it is an archive entry.
    pub(super) fn set_aside(&mut self) {
        let Some(file) = self.held.take() else {
            return;
        };
        let entry = std::mem::take(&mut self.host.entry);
        if matches!(
            self.open.get(file).map(|f| &f.source),
            Some(Source::Entry { .. })
        ) {
            self.kept.push((file, entry));
        }
        while self.kept.len() > KEPT_ENTRIES
            || self.kept.iter().map(|k| k.1.len()).sum::<usize>() > KEPT_BYTES
        {
            self.kept.remove(0);
        }
    }

    /// Tells `heap` the paths it does not have yet.
    pub fn name(&mut self, heap: &mut Heap) {
        let [files, directories] = &mut self.unnamed;
        for (table, new) in [files, directories].into_iter().enumerate() {
            for number in new.drain(..) {
                let path = if table == 0 {
                    self.open.get(number).map(|f| f.path.clone())
                } else {
                    self.directories.get(number).map(|d| d.0.clone())
                };
                let paths = &mut heap.paths[table];
                let at = usize::try_from(number).unwrap_or(0);
                if paths.len() <= at {
                    paths.resize(at + 1, String::new());
                }
                paths[at] = path.unwrap_or_default();
            }
        }
    }

    pub(super) fn add(&mut self, path: String, source: Source) -> u64 {
        let number = self.open.add(File {
            path,
            source,
            closed: false,
        });
        self.unnamed[0].push(number);
        number
    }

    /// Frees what nothing can name any more. A file that was opened and not
    /// closed stays: only the program closes it.
    pub(super) fn sweep(&mut self, heap: &mut Heap) {
        if !std::mem::take(&mut heap.collected) {
            return;
        }
        let mut live = Live::default();
        for (kind, number) in heap.held() {
            live.mark(kind, number);
        }
        for frame in &self.frames {
            if let Some((_, cursor, ..)) = frame.running {
                live.mark(Kind::Cursor, cursor);
            }
        }
        for (at, file) in self.open.items.iter().enumerate() {
            if let Some(file) = file
                && matches!(file.source, Source::Open(_))
                && !file.closed
            {
                live.mark(Kind::File, at as u64);
            }
        }
        self.cursors.keep(live.of(Kind::Cursor));
        self.streams.keep(live.of(Kind::Stream));
        self.digests.keep(live.of(Kind::Digest));
        self.directories.keep(live.of(Kind::Directory));
        self.archives.keep(live.of(Kind::Archive));
        for (file, _) in self.cursors.items.iter().flatten() {
            live.mark(Kind::File, *file);
        }
        for stream in self.streams.items.iter().flatten() {
            live.mark(Kind::File, stream.file);
        }
        for (file, entries, _) in self.archives.items.iter().flatten() {
            for n in entries.iter().chain([file]) {
                live.mark(Kind::File, *n);
            }
        }
        // What a live file is made of is live.
        let mut todo: Vec<u64> = (0..self.open.items.len() as u64)
            .filter(|n| live.has(Kind::File, *n))
            .collect();
        while let Some(number) = todo.pop() {
            let part_of = match self.open.get(number).map(|f| f.source) {
                Some(Source::Entry { archive, .. }) => archive,
                Some(Source::Range { of, .. }) => of,
                _ => continue,
            };
            if !live.has(Kind::File, part_of) {
                live.mark(Kind::File, part_of);
                todo.push(part_of);
            }
        }
        let dead = self.open.keep(live.of(Kind::File));
        let gone: std::collections::HashSet<u64> = dead.iter().map(|d| d.0).collect();
        for (_, file) in dead {
            match file.source {
                Source::Range { window, .. } => {
                    self.host.windows.remove(window as u64);
                }
                Source::Input(at) => {
                    self.inputs.remove(at);
                }
                _ => {}
            }
        }
        self.kept.retain(|k| !gone.contains(&k.0));
        self.readers.retain(|r| !gone.contains(&r.0.0));
        self.held = self.held.filter(|n| !gone.contains(n));
        if let Some((_, id)) = self.lazy.filter(|l| gone.contains(&l.0)) {
            let _ = self.host.close(id);
            self.lazy = None;
        }
    }

    pub(super) fn open_archive(&mut self, path: String) -> Outcome {
        let opened = self.host.open(&path, OpenMode::ReadOnly, &self.caps);
        let id = match opened {
            Ok(id) => id,
            Err(e) => return self.io(&e, 1),
        };
        let listed = match zip::list(&mut self.host, id) {
            Ok(Listing::Entries(listed)) => listed,
            other => {
                let _ = self.host.close(id);
                return match other {
                    Err(e) => self.fault(e, &["IoError", "BoundsError", "ParseError"], 1),
                    Ok(Listing::Broken) => self.raise("IoError::Corrupted", 1),
                    Ok(_) => self.raise("IoError::Other", 1),
                };
            }
        };
        let archive = self.add(path, Source::Open(id));
        let entries = listed
            .into_iter()
            .map(|(name, at)| self.add(name, Source::Entry { archive, at }))
            .collect();
        let number = self.archives.add((archive, entries, false));
        Outcome::Handle(vec![0], Kind::Archive, number)
    }

    pub(super) fn walk(&mut self, directory: u64, layout: u32) -> Outcome {
        let root = match self.directories.get(directory) {
            Some((path, false)) => path.clone(),
            _ => return self.raise("IoError::ClosedResource", 1),
        };
        let mut pending = vec![root];
        let mut files = Vec::new();
        while let Some(dir) = pending.pop() {
            let entries = match self.host.list_dir(&dir, &self.caps) {
                Ok(entries) => entries,
                Err(e) => return self.io(&e, 1),
            };
            for entry in entries {
                // What a granted directory contains is readable too.
                self.caps.grant_read(&entry.path);
                if entry.is_dir {
                    pending.push(entry.path);
                } else {
                    files.push(entry.path);
                }
            }
        }
        files.sort();
        let found = files
            .into_iter()
            .map(|path| self.add(path, Source::Lazy))
            .collect();
        Outcome::Handles(layout, found, true)
    }

    /// Closes a file once; only one that was opened has something to release.
    pub(super) fn close(&mut self, file: u64) -> Outcome {
        let Some(found) = self.open.get_mut(file).filter(|f| !f.closed) else {
            return self.raise("IoError::ClosedResource", 0);
        };
        found.closed = true;
        if let Source::Open(id) = found.source
            && let Err(e) = self.host.close(id)
        {
            return self.io(&e, 0);
        }
        Outcome::Words(vec![0])
    }

    /// The reader of `file` kept from its last read, so that a small read does
    /// not fetch its page again, or a new one if the file has changed since.
    pub(super) fn reader(&mut self, file: u64, id: ResourceId) -> Result<BinarySession, IoError> {
        if let Some(at) = self.readers.iter().position(|r| r.0 == (file, id)) {
            let (_, session) = self.readers.remove(at);
            if session.ensure_unchanged(&self.host).is_ok() {
                return Ok(session);
            }
        }
        BinarySession::new(&self.host, id)
    }

    pub(super) fn size(&self, id: ResourceId) -> Result<u64, IoError> {
        Ok(self.host.stat(id)?.size.0)
    }

    pub(super) fn read(
        &mut self,
        id: ResourceId,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>, IoError> {
        let mut out = vec![0; usize::try_from(len).map_err(|_| IoError::UnexpectedEof)?];
        let mut done = 0;
        while done < out.len() {
            let n = self
                .host
                .read_at(id, Offset(offset + done as u64), &mut out[done..])?;
            if n.0 == 0 {
                return Err(IoError::UnexpectedEof);
            }
            done += n.0 as usize;
        }
        Ok(out)
    }

    /// Reads the bytes the engine left in the file, `base` bytes into it, so
    /// that what the program holds owns them. A `@lazy` field stays there, as
    /// a file of its own.
    pub(super) fn fetch(
        &mut self,
        file: u64,
        id: ResourceId,
        base: u64,
        value: &mut Value,
    ) -> Result<(), LunitteError> {
        match value {
            Value::Blob { offset, len } => {
                let read = self.read(id, base + *offset, *len)?;
                *value = Value::Bytes(Arc::new(read));
            }
            Value::Range { offset, len } => {
                let range = self.range(file, id, base + *offset, *len)?;
                *value = Value::Int(i128::from(range));
            }
            Value::Struct(fields) => {
                for (_, v) in fields {
                    self.fetch(file, id, base, v)?;
                }
            }
            Value::List(items) => {
                for v in items {
                    self.fetch(file, id, base, v)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The number of a new file that is `len` bytes of `file`, from `at`.
    pub(super) fn range(
        &mut self,
        file: u64,
        id: ResourceId,
        at: u64,
        len: u64,
    ) -> Result<u64, LunitteError> {
        let Some(source) = self.open.get(file).map(|f| f.source) else {
            return Err(IoError::ClosedResource.into());
        };
        // A range of a range is one of the file itself.
        let (of, window) = match source {
            Source::Input(_) => {
                return Err(LunitteError::Spec(
                    "a `@lazy` field cannot be read from the input of a codec".to_owned(),
                ));
            }
            Source::Range { of, window } => {
                let Some(outer) = self.host.windows.get(window as u64) else {
                    return Err(IoError::ClosedResource.into());
                };
                let (inner, start, seen) = (outer.of, outer.at + at, outer.seen);
                (
                    of,
                    Window {
                        of: inner,
                        at: start,
                        len,
                        seen,
                    },
                )
            }
            _ => {
                let seen = self.host.stat(id)?;
                (
                    file,
                    Window {
                        of: id,
                        at,
                        len,
                        seen,
                    },
                )
            }
        };
        let window = self.host.windows.add(window) as usize;
        Ok(self.add(String::new(), Source::Range { of, window }))
    }

    /// How many bytes a `Binary` has. A range knows without asking the file.
    pub(super) fn len(&mut self, file: u64) -> Outcome {
        let found = self.open.get(file).map(|f| f.source);
        if let Some(Source::Range { window, .. }) = found
            && let Some(window) = self.host.windows.get(window as u64)
        {
            return Outcome::Words(vec![window.len]);
        }
        match self.id(file).map(|id| self.size(id)) {
            Ok(Ok(size)) => Outcome::Words(vec![size]),
            _ => Outcome::Trap("IoError::ClosedResource".to_owned()),
        }
    }
}
