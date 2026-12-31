//! The operations a program asks for.

use super::{
    Digest, File, Files, Frame, Heap, HostAdapter, Kind, MAX_CODECS, Native, Offset, OpenMode,
    Outcome, Sha256, Source, Stream, io_name,
};

impl Files {
    /// The operations of a cursor that only move or look.
    pub(super) fn cursor(&mut self, op: Native, cursor: u64, n: u64) -> Outcome {
        let Some(&(file, position)) = self.cursors.get(cursor) else {
            return Outcome::Trap("no such cursor".to_owned());
        };
        let size = match self.id(file).map(|id| self.size(id)) {
            Ok(Ok(size)) => size,
            Ok(Err(e)) => return Outcome::Trap(io_name(&e).to_owned()),
            Err(e) => return Outcome::Trap(e.to_owned()),
        };
        let to = match op {
            Native::Position => return Outcome::Words(vec![position]),
            Native::Remaining => return Outcome::Words(vec![size.saturating_sub(position)]),
            Native::Seek => Some(n),
            Native::Skip => position.checked_add(n),
            _ if n == 0 => return Outcome::Trap("cannot align to zero".to_owned()),
            _ => position.checked_next_multiple_of(n),
        };
        let Some(to) = to.filter(|to| *to <= size) else {
            return self.raise("BoundsError::OutOfRange", 0);
        };
        if let Some(cursor) = self.cursors.get_mut(cursor) {
            cursor.1 = to;
        }
        Outcome::Words(vec![0])
    }

    /// Carries out a native operation on the files, leaving the results in order.
    pub fn run(&mut self, op: Native, heap: &mut Heap, args: &[u64]) -> Outcome {
        self.sweep(heap);
        let arg = |n: usize| args.get(n).copied().unwrap_or_default();
        // What the handle in argument `n` stands for.
        let of = |n: usize| heap.number(arg(n));
        let closed = |zeros| self.raise("IoError::ClosedResource", zeros);
        match op {
            Native::Cursor => {
                let cursor = self.cursors.add((of(0), 0));
                Outcome::Handle(Vec::new(), Kind::Cursor, cursor)
            }
            Native::Position | Native::Remaining | Native::Seek | Native::Skip | Native::Align => {
                self.cursor(op, of(0), arg(1))
            }
            Native::Matches(format) => Outcome::Words(vec![u64::from(self.matches(of(0), format))]),
            Native::Inspect { format, form } => self.inspect(of(0), format, form),
            Native::Identify => self.identify(of(0)),
            Native::Report { format, form } => self.report(of(0), format, form),
            Native::CodecBegin if self.frames.len() >= MAX_CODECS => {
                Outcome::Trap("codecs nested too deeply".to_owned())
            }
            Native::CodecBegin => {
                self.frames.push(Frame::default());
                Outcome::Words(Vec::new())
            }
            Native::CodecWanted => self.codec_wanted(),
            Native::BadRange => {
                Outcome::Trap(format!("range {}..{} is out of bounds", arg(0), arg(1)))
            }
            Native::BadPosition => {
                let wide = u128::from(arg(0)) | u128::from(arg(1)) << 64;
                let shown = if arg(2) == 0 {
                    wide.to_string()
                } else {
                    wide.cast_signed().to_string()
                };
                Outcome::Trap(format!("`{shown}` is not a valid position"))
            }
            Native::CodecSupply(kind) => self.codec_supply(heap, kind, arg(0), [arg(1), arg(2)]),
            Native::Decode { wire, form } => self.decode(of(0), wire, form, arg(1), true),
            Native::Peek { wire, form } => self.decode(of(0), wire, form, arg(1), false),
            Native::Arguments(layout) => Outcome::Arguments(layout, self.arguments.clone()),
            Native::Open => {
                let path = String::from_utf8_lossy(&heap.bytes(arg(0))).into_owned();
                let mode = if arg(1) == 0 {
                    OpenMode::ReadOnly
                } else {
                    OpenMode::ReadWrite
                };
                match self.host.open(&path, mode, &self.caps) {
                    Ok(id) => {
                        let file = self.add(path, Source::Open(id));
                        Outcome::Handle(vec![0], Kind::File, file)
                    }
                    Err(e) => self.io(&e, 1),
                }
            }
            Native::Close => self.close(of(0)),
            Native::Flush => match self.open.get(of(0)).filter(|f| !f.closed) {
                None => closed(0),
                Some(File {
                    source: Source::Open(id),
                    ..
                }) => match self.host.flush(*id) {
                    Ok(()) => Outcome::Words(vec![0]),
                    Err(e) => self.io(&e, 0),
                },
                Some(_) => Outcome::Words(vec![0]),
            },
            Native::Path => match self.open.get(of(0)) {
                Some(file) => Outcome::Text(file.path.clone().into_bytes()),
                None => Outcome::Trap("no such file".to_owned()),
            },
            Native::Sha256 => {
                let digest = self.digests.add(Sha256::new());
                Outcome::Handle(Vec::new(), Kind::Digest, digest)
            }
            Native::Update => {
                let data = heap.bytes(arg(1));
                if let Some(digest) = self.digests.get_mut(of(0)) {
                    digest.update(&data[..]);
                }
                Outcome::Words(Vec::new())
            }
            Native::Finalize => match self.digests.get(of(0)) {
                Some(digest) => Outcome::Text(digest.clone().finalize().to_vec()),
                None => Outcome::Trap("no such digest".to_owned()),
            },
            Native::Encode => {
                let data = heap.bytes(arg(0));
                let view = lunitte_binary::ByteView::new(&data);
                Outcome::Text(match arg(1) {
                    0 => view.encode_hex().into_bytes(),
                    2 => view.encode_base64().into_bytes(),
                    _ => String::from_utf8_lossy(&data).into_owned().into_bytes(),
                })
            }
            Native::DirOpen => {
                let path = String::from_utf8_lossy(&heap.bytes(arg(0))).into_owned();
                match self.host.list_dir(&path, &self.caps) {
                    Ok(_) => {
                        let directory = self.directories.add((path, false));
                        self.unnamed[1].push(directory);
                        Outcome::Handle(vec![0], Kind::Directory, directory)
                    }
                    Err(e) => self.io(&e, 1),
                }
            }
            Native::DirClose => match self.directories.get_mut(of(0)) {
                Some((_, done @ false)) => {
                    *done = true;
                    Outcome::Words(vec![0])
                }
                _ => self.raise("IoError::ClosedResource", 0),
            },
            Native::Walk(layout) => self.walk(of(0), layout),
            Native::ArchiveOpen => {
                let path = String::from_utf8_lossy(&heap.bytes(arg(0))).into_owned();
                self.open_archive(path)
            }
            Native::ArchiveClose => match self.archives.get_mut(of(0)) {
                Some((file, _, done @ false)) => {
                    *done = true;
                    let file = *file;
                    // An entry of a closed archive cannot be expanded again.
                    self.kept.clear();
                    self.close(file)
                }
                _ => self.raise("IoError::ClosedResource", 0),
            },
            Native::Entries(layout) => match self.archives.get(of(0)) {
                Some((_, entries, false)) => Outcome::Handles(layout, entries.clone(), false),
                _ => Outcome::Trap("IoError::ClosedResource".to_owned()),
            },
            // A patch never grows the file.
            Native::WriteAll => {
                let data = heap.bytes(arg(2));
                let id = match self.open.get(of(0)).filter(|f| !f.closed) {
                    None => return closed(0),
                    Some(File {
                        source: Source::Open(id),
                        ..
                    }) => *id,
                    Some(_) => return self.raise("IoError::PermissionDenied", 0),
                };
                match self.size(id) {
                    Ok(size)
                        if arg(1)
                            .checked_add(data.len() as u64)
                            .is_none_or(|e| e > size) =>
                    {
                        self.raise("BoundsError::OutOfRange", 0)
                    }
                    Ok(_) => match self.host.write_all_at(id, Offset(arg(1)), &data) {
                        Ok(()) => Outcome::Words(vec![0]),
                        Err(e) => self.io(&e, 0),
                    },
                    Err(e) => self.io(&e, 0),
                }
            }
            // `[0, start..end]`; a range outside the file is an error to catch.
            Native::Read => {
                let (start, end) = (arg(1), arg(2));
                let id = match self.id(of(0)) {
                    Ok(id) => id,
                    Err(e) => return Outcome::Trap(e.to_owned()),
                };
                let size = match self.size(id) {
                    Ok(size) => size,
                    Err(e) => return Outcome::Trap(format!("IoError: {e}")),
                };
                if end < start {
                    return Outcome::Trap(format!("range {start}..{end} is out of bounds"));
                }
                if end > size {
                    return self.raise("BoundsError::OutOfRange", 1);
                }
                match self.read(id, start, end - start) {
                    Ok(b) => Outcome::Bytes(b),
                    Err(e) => Outcome::Trap(format!("IoError: {e}")),
                }
            }
            Native::Len => self.len(of(0)),
            Native::Stream => {
                if arg(1) == 0 {
                    return Outcome::Trap("a stream needs a chunk size above zero".to_owned());
                }
                let stream = self.streams.add(Stream {
                    file: of(0),
                    chunk: arg(1),
                    position: 0,
                });
                Outcome::Handle(Vec::new(), Kind::Stream, stream)
            }
            Native::Next => {
                let Some(stream) = self.streams.get(of(0)) else {
                    return closed(2);
                };
                let (file, chunk, position) = (stream.file, stream.chunk, stream.position);
                let id = match self.id(file) {
                    Ok(id) => id,
                    Err(e) => return self.raise(e, 2),
                };
                let len = match self.size(id) {
                    Ok(size) => chunk.min(size.saturating_sub(position)),
                    Err(e) => return self.io(&e, 2),
                };
                if len == 0 {
                    return Outcome::Chunk(None);
                }
                match self.read(id, position, len) {
                    Ok(b) => {
                        if let Some(stream) = self.streams.get_mut(of(0)) {
                            stream.position += len;
                        }
                        Outcome::Chunk(Some(b))
                    }
                    Err(e) => self.io(&e, 2),
                }
            }
        }
    }
}
