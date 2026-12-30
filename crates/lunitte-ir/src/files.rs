//! The file operations of a program, the same for the VM and for compiled
//! code. An operation runs first and writes its result afterwards, once the
//! caller has made the room it asks for: nothing it read can move meanwhile.

use crate::decode::{Form, Wire};
use crate::heap::{Heap, Kind};
use crate::ir::Native;
use lunitte_binary::BinarySession;
use lunitte_core::{
    ByteCount, CapSet, DirEntry, HostAdapter, IoError, Length, LunitteError, Offset, OpenMode,
    ParseError, ResourceId, ResourceStat,
};
use lunitte_formats::zip::{self, Listing};
use lunitte_formats::{
    Codecs, FormatRegistry, InspectReport, Saved, Value, decode_at, inspect_with,
};
use lunitte_syntax::ast::{Expr, FieldSpec, FormatDecl, TypeExpr};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::sync::Arc;

/// What the engine decodes for a wire type.
fn field_spec(wire: &TypeExpr) -> FieldSpec {
    match wire {
        TypeExpr::Array { len, elem } => FieldSpec::Array {
            len: (**len).clone(),
            elem: Box::new(field_spec(elem)),
        },
        _ => FieldSpec::Typed {
            ty: wire.clone(),
            verify: None,
        },
    }
}

/// What the compiler tells the runtime about the program.
#[derive(Debug, Clone, Default)]
pub struct Tables {
    pub errors: Vec<Raisable>,
    pub grants: Vec<Grant>,
    pub wires: Vec<Wire>,
    pub forms: Vec<Form>,
    /// The codecs of the program, in the order `CodecWanted` counts them.
    pub codecs: Vec<String>,
}

/// An `enum` value the runtime can raise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Raisable {
    /// As `IoError::NotFound`.
    pub name: String,
    pub layout: u32,
    pub tag: u64,
}

/// What `main` declares it may touch: whether to write, and which argument, or
/// all of them.
pub type Grant = (bool, Option<u32>);

/// Things found by number. A number is given again once its thing is freed.
struct Slab<T> {
    items: Vec<Option<T>>,
    free: Vec<usize>,
}

impl<T> Default for Slab<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            free: Vec::new(),
        }
    }
}

impl<T> Slab<T> {
    fn add(&mut self, item: T) -> u64 {
        let at = self.free.pop().unwrap_or(self.items.len());
        if at == self.items.len() {
            self.items.push(None);
        }
        self.items[at] = Some(item);
        at as u64
    }

    fn get(&self, number: u64) -> Option<&T> {
        self.items.get(usize::try_from(number).ok()?)?.as_ref()
    }

    fn get_mut(&mut self, number: u64) -> Option<&mut T> {
        self.items.get_mut(usize::try_from(number).ok()?)?.as_mut()
    }

    fn remove(&mut self, number: u64) -> Option<T> {
        let at = usize::try_from(number).ok()?;
        let found = self.items.get_mut(at)?.take();
        if found.is_some() {
            self.free.push(at);
        }
        found
    }

    /// Frees what `live` has no mark for.
    fn keep(&mut self, live: &[bool]) -> Vec<(u64, T)> {
        let dead: Vec<u64> = (0..self.items.len())
            .filter(|at| self.items[*at].is_some() && !live.get(*at).copied().unwrap_or(false))
            .map(|at| at as u64)
            .collect();
        dead.into_iter()
            .filter_map(|n| Some((n, self.remove(n)?)))
            .collect()
    }
}

/// The numbers that are still in use, by what they number.
#[derive(Default)]
struct Live([Vec<bool>; 6]);

impl Live {
    fn mark(&mut self, kind: Kind, number: u64) {
        let marks = &mut self.0[kind as usize];
        let Ok(at) = usize::try_from(number) else {
            return;
        };
        if at >= marks.len() {
            marks.resize(at + 1, false);
        }
        marks[at] = true;
    }

    fn of(&self, kind: Kind) -> &[bool] {
        &self.0[kind as usize]
    }

    fn has(&self, kind: Kind, number: u64) -> bool {
        usize::try_from(number).is_ok_and(|at| self.of(kind).get(at) == Some(&true))
    }
}

struct File {
    path: String,
    source: Source,
    closed: bool,
}

/// Where the bytes of a file are.
#[derive(Clone, Copy)]
enum Source {
    Open(ResourceId),
    /// Found by `walk`: opened when used, one at a time.
    Lazy,
    /// The input of a codec.
    Input(u64),
    /// An entry of an archive, decompressed when used.
    Entry {
        archive: u64,
        at: zip::Entry,
    },
    /// Part of another file: a `@lazy` field.
    Range {
        of: u64,
        window: usize,
    },
}

/// The resource that stands for the archive entry held in memory.
const ENTRY: ResourceId = ResourceId(u64::MAX);

/// The first of the resources that stand for the windows.
const WINDOW: u64 = 1 << 63;

/// Part of a resource, as it was when a `format` found it.
struct Window {
    /// Set each time the window is used: its file may have been reopened.
    of: ResourceId,
    at: u64,
    len: u64,
    seen: ResourceStat,
}

/// The host, with one archive entry and the windows as resources of their own.
struct Host {
    inner: Box<dyn HostAdapter>,
    entry: Vec<u8>,
    windows: Slab<Window>,
}

impl Host {
    fn window(&self, id: ResourceId) -> Option<&Window> {
        let at = id.0.checked_sub(WINDOW).filter(|_| id != ENTRY)?;
        self.windows.get(at)
    }
}

impl HostAdapter for Host {
    fn open(&mut self, path: &str, mode: OpenMode, caps: &CapSet) -> Result<ResourceId, IoError> {
        self.inner.open(path, mode, caps)
    }

    fn read_at(
        &mut self,
        id: ResourceId,
        offset: Offset,
        buf: &mut [u8],
    ) -> Result<ByteCount, IoError> {
        if let Some(window) = self.window(id) {
            let (of, at, len) = (window.of, window.at, window.len);
            self.stat(id)?;
            let left = usize::try_from(len.saturating_sub(offset.0)).unwrap_or(usize::MAX);
            let n = buf.len().min(left);
            return self.read_at(of, Offset(at + offset.0.min(len)), &mut buf[..n]);
        }
        if id != ENTRY {
            return self.inner.read_at(id, offset, buf);
        }
        let len = self.entry.len();
        let start = usize::try_from(offset.0).map_or(len, |o| o.min(len));
        let n = buf.len().min(len - start);
        buf[..n].copy_from_slice(&self.entry[start..start + n]);
        Ok(ByteCount(n as u64))
    }

    fn write_all_at(&mut self, id: ResourceId, offset: Offset, data: &[u8]) -> Result<(), IoError> {
        if id == ENTRY || self.window(id).is_some() {
            return Err(IoError::PermissionDenied("part of a file".to_owned()));
        }
        self.inner.write_all_at(id, offset, data)
    }

    fn flush(&mut self, id: ResourceId) -> Result<(), IoError> {
        if id == ENTRY || self.window(id).is_some() {
            return Ok(());
        }
        self.inner.flush(id)
    }

    fn close(&mut self, id: ResourceId) -> Result<(), IoError> {
        if id == ENTRY || self.window(id).is_some() {
            return Ok(());
        }
        self.inner.close(id)
    }

    fn stat(&self, id: ResourceId) -> Result<ResourceStat, IoError> {
        if let Some(window) = self.window(id) {
            let now = self.stat(window.of)?;
            if now != window.seen {
                return Err(IoError::ConcurrentModification);
            }
            return Ok(ResourceStat {
                size: ByteCount(window.len),
                generation: now.generation,
            });
        }
        if id == ENTRY {
            return Ok(ResourceStat {
                size: ByteCount(self.entry.len() as u64),
                generation: 0,
            });
        }
        self.inner.stat(id)
    }

    fn list_dir(&self, path: &str, caps: &CapSet) -> Result<Vec<DirEntry>, IoError> {
        self.inner.list_dir(path, caps)
    }
}

fn io_name(error: &IoError) -> &'static str {
    match error {
        IoError::NotFound(_) => "IoError::NotFound",
        IoError::PermissionDenied(_) => "IoError::PermissionDenied",
        IoError::UnexpectedEof => "IoError::UnexpectedEof",
        IoError::ConcurrentModification => "IoError::ConcurrentModification",
        IoError::ClosedResource => "IoError::ClosedResource",
        IoError::Other(_) => "IoError::Other",
    }
}

struct Stream {
    file: u64,
    chunk: u64,
    position: u64,
}

/// Where one read with codecs is. The read is left each time a codec is needed
/// and resumed with its answer, so the engine never has to call into the
/// program.
#[derive(Default)]
struct Frame {
    /// What the codec asked for last has answered.
    answer: Option<Result<Value, ParseError>>,
    /// What the containers of the read had when it was left.
    saved: Vec<Saved>,
    /// A codec and its input, not yet handed to the program.
    wanted: Option<(usize, Vec<u8>)>,
    /// The codec that is running, its cursor, its input and its length.
    running: Option<(usize, u64, u64, u64)>,
}

/// The codecs as the engine sees them during one pass.
struct Asking<'a> {
    names: &'a [String],
    answer: RefCell<Option<Result<Value, ParseError>>>,
    saved: RefCell<Vec<Saved>>,
    wanted: RefCell<Option<(usize, Vec<u8>)>>,
}

impl<'a> Asking<'a> {
    fn new(names: &'a [String], frames: &mut [Frame]) -> Self {
        let frame = frames.last_mut();
        let (answer, saved) = frame.map_or_else(Default::default, |f| {
            (f.answer.take(), std::mem::take(&mut f.saved))
        });
        Self {
            names,
            answer: RefCell::new(answer),
            saved: RefCell::new(saved),
            wanted: RefCell::new(None),
        }
    }
}

impl Codecs for Asking<'_> {
    fn has(&self, name: &str) -> bool {
        self.names.iter().any(|n| n == name)
    }

    fn decode(&self, name: &str, input: &[u8]) -> Result<Value, LunitteError> {
        if let Some(answer) = self.answer.take() {
            return answer.map_err(Into::into);
        }
        if let Some(codec) = self.names.iter().position(|n| n == name) {
            *self.wanted.borrow_mut() = Some((codec, input.to_vec()));
        }
        Err(ParseError::InvalidValue.into())
    }

    fn paused(&self) -> bool {
        self.wanted.borrow().is_some()
    }

    fn save(&self, saved: Saved) {
        self.saved.borrow_mut().push(saved);
    }

    fn resume(&self) -> Option<Saved> {
        self.saved.borrow_mut().pop()
    }
}

/// How many files keep their reader: each holds up to 1 MiB.
const MAX_READERS: usize = 4;

/// How many archive entries, and how many of their bytes, stay decompressed
/// behind the one being read, so that reading several in turns expands each once.
const KEPT_ENTRIES: usize = 16;
const KEPT_BYTES: usize = 256 << 20;

/// Deeper than this, a codec is reading itself.
const MAX_CODECS: usize = 64;

/// How an operation ended.
pub enum Outcome {
    /// Words that need no room.
    Words(Vec<u64>),
    /// These words, then a handle.
    Handle(Vec<u64>, Kind, u64),
    /// `[0, bytes]`.
    Bytes(Vec<u8>),
    /// `[0, more, bytes]` of a stream.
    Chunk(Option<Vec<u8>>),
    /// A list of this layout holding the arguments of the program.
    Arguments(u32, Vec<String>),
    /// `[0, value]`.
    Built(Form, Value),
    /// Text or bytes that cannot fail.
    Text(Vec<u8>),
    /// A list of handles of this layout, after `[0]` if the operation can fail.
    Handles(u32, Vec<u64>, bool),
    /// The error a file amounts to, or 0, and what its `meta` says.
    Reported(Option<Raisable>, Form, Value),
    /// An error, then as many zeros as the value would take.
    Raise(Raisable, usize),
    Trap(String),
}

impl Outcome {
    /// Room in the heap to write the result.
    #[must_use]
    pub fn need(&self) -> usize {
        let text = |len: usize| Heap::NEW_LIST + 1 + len.div_ceil(8);
        match self {
            Self::Words(_) | Self::Trap(_) => 0,
            Self::Handle(..) => Heap::HANDLE,
            Self::Bytes(b) | Self::Text(b) => text(b.len()),
            Self::Handles(_, all, _) => {
                Heap::NEW_LIST + 8 * (all.len() + 4) + Heap::HANDLE * all.len()
            }
            Self::Chunk(b) => text(b.as_ref().map_or(0, Vec::len)),
            // The list and its data grow by doubling.
            Self::Arguments(_, all) => {
                Heap::NEW_LIST
                    + 8 * (all.len() + 4)
                    + all.iter().map(|a| text(a.len())).sum::<usize>()
            }
            Self::Built(form, value) => form.need(value),
            Self::Reported(_, form, value) => 2 + form.need(value),
            Self::Raise(..) => 2,
        }
    }

    /// The words of the result. Call with `need` words free.
    #[must_use]
    pub fn write(self, heap: &mut Heap) -> Vec<u64> {
        match self {
            Self::Words(words) => words,
            Self::Handle(mut words, kind, number) => {
                words.push(heap.new_handle(kind, number));
                words
            }
            Self::Bytes(b) => vec![0, heap.new_bytes(1, &b)],
            Self::Chunk(Some(b)) => vec![0, 1, heap.new_bytes(1, &b)],
            Self::Chunk(None) => vec![0, 0, 0],
            Self::Arguments(layout, all) => {
                let list = heap.new_list(layout);
                for (at, argument) in all.iter().enumerate() {
                    let text = heap.new_bytes(1, argument.as_bytes());
                    heap.extend(list);
                    heap.set(list, at, 0, text);
                }
                vec![list]
            }
            Self::Text(b) => vec![heap.new_bytes(1, &b)],
            Self::Handles(layout, all, fails) => {
                let list = heap.new_list(layout);
                for (at, file) in all.into_iter().enumerate() {
                    let handle = heap.new_handle(Kind::File, file);
                    heap.extend(list);
                    heap.set(list, at, 0, handle);
                }
                if fails { vec![0, list] } else { vec![list] }
            }
            Self::Built(form, mut value) => {
                let mut out = vec![0];
                form.write(heap, &mut value, &mut out);
                out
            }
            Self::Reported(error, form, mut value) => {
                let mut out = vec![0];
                form.write(heap, &mut value, &mut out);
                if let Some(error) = error {
                    out[0] = variant(heap, &error);
                }
                out
            }
            Self::Raise(error, zeros) => {
                let mut out = vec![0; 1 + zeros];
                out[0] = variant(heap, &error);
                out
            }
            Self::Trap(_) => Vec::new(),
        }
    }
}

fn variant(heap: &mut Heap, error: &Raisable) -> u64 {
    let object = heap.new_fixed(error.layout);
    heap.words[object as usize + 1] = error.tag;
    object
}

/// The `FormatError` a report amounts to, if the file is not valid.
fn invalid(signed: bool, report: &InspectReport) -> Option<&'static str> {
    if signed && !report.identity.matched {
        return Some("FormatError::Signature");
    }
    report.structure.error.as_ref().map(format_error)
}

/// The `FormatError` a program is told of.
fn format_error(error: &LunitteError) -> &'static str {
    match error {
        LunitteError::Bounds(_) => "FormatError::Bounds",
        LunitteError::Integrity(_) => "FormatError::Integrity",
        _ => "FormatError::Parse",
    }
}

/// The open files of a program and what it may open.
pub struct Files {
    host: Host,
    caps: CapSet,
    arguments: Vec<String>,
    tables: Tables,
    formats: FormatRegistry,
    format_names: Vec<String>,
    /// The file of each cursor and where it is.
    cursors: Slab<(u64, u64)>,
    open: Slab<File>,
    streams: Slab<Stream>,
    /// The file the held entry is of.
    held: Option<u64>,
    /// Entries read before the held one, the most recent at the end.
    kept: Vec<(u64, Vec<u8>)>,
    /// What was read last of the files cursors read, the most recent at the
    /// end. A codec reads its own input between two reads of a file.
    readers: Vec<((u64, ResourceId), BinarySession)>,
    /// The open one among the files `walk` found.
    lazy: Option<(u64, ResourceId)>,
    digests: Slab<Sha256>,
    directories: Slab<(String, bool)>,
    frames: Vec<Frame>,
    /// The bytes given to each codec that is running.
    inputs: Slab<Vec<u8>>,
    /// The file of each archive, its entries and whether it was closed.
    archives: Slab<(u64, Vec<u64>, bool)>,
    /// The files and directories whose paths the heap has not heard of.
    unnamed: [Vec<u64>; 2],
}

impl Files {
    /// Fails when `main` names an argument that was not given.
    pub fn new(
        host: Box<dyn HostAdapter>,
        arguments: Vec<String>,
        tables: Tables,
        formats: Vec<FormatDecl>,
    ) -> Result<Self, String> {
        let mut caps = CapSet::new();
        for (write, index) in &tables.grants {
            let paths = match index {
                None => &arguments[..],
                Some(i) => arguments
                    .get(*i as usize..=*i as usize)
                    .ok_or_else(|| format!("`main` needs argument {}", i + 1))?,
            };
            for path in paths {
                if *write {
                    caps.grant_write(path);
                } else {
                    caps.grant_read(path);
                }
            }
        }
        Ok(Self {
            host: Host {
                inner: host,
                entry: Vec::new(),
                windows: Slab::default(),
            },
            caps,
            arguments,
            tables,
            format_names: formats.iter().map(|f| f.name.clone()).collect(),
            formats: formats
                .into_iter()
                .fold(FormatRegistry::new(), |mut all, f| {
                    all.register(f);
                    all
                }),
            cursors: Slab::default(),
            open: Slab::default(),
            streams: Slab::default(),
            readers: Vec::new(),
            held: None,
            kept: Vec::new(),
            lazy: None,
            digests: Slab::default(),
            directories: Slab::default(),
            frames: Vec::new(),
            inputs: Slab::default(),
            archives: Slab::default(),
            unnamed: [Vec::new(), Vec::new()],
        })
    }

    fn raise(&self, name: &str, zeros: usize) -> Outcome {
        match self.tables.errors.iter().find(|e| e.name == name) {
            Some(error) => Outcome::Raise(error.clone(), zeros),
            None => Outcome::Trap(name.to_owned()),
        }
    }

    fn io(&self, error: &IoError, zeros: usize) -> Outcome {
        self.raise(io_name(error), zeros)
    }

    /// The host's handle of an open file, or the name of why there is none.
    fn id(&mut self, file: u64) -> Result<ResourceId, &'static str> {
        const CLOSED: &str = "IoError::ClosedResource";
        let Some(found) = self.open.get(file).filter(|f| !f.closed) else {
            return Err(CLOSED);
        };
        match found.source {
            Source::Open(id) => Ok(id),
            Source::Lazy => {
                if let Some((open, id)) = self.lazy {
                    if open == file {
                        return Ok(id);
                    }
                    let _ = self.host.close(id);
                    self.lazy = None;
                }
                let opened = self.host.open(&found.path, OpenMode::ReadOnly, &self.caps);
                let id = opened.map_err(|e| io_name(&e))?;
                self.lazy = Some((file, id));
                Ok(id)
            }
            Source::Range { of, window } => {
                let of = self.id(of)?;
                if let Some(window) = self.host.windows.get_mut(window as u64) {
                    window.of = of;
                }
                Ok(ResourceId(WINDOW + window as u64))
            }
            Source::Input(_) | Source::Entry { .. } if self.held == Some(file) => Ok(ENTRY),
            Source::Input(at) => {
                self.set_aside();
                self.host.entry = self.inputs.get(at).cloned().unwrap_or_default();
                self.held = Some(file);
                Ok(ENTRY)
            }
            Source::Entry { archive, at } => {
                if !at.readable() {
                    return Err("IoError::Other");
                }
                if let Some(found) = self.kept.iter().position(|k| k.0 == file) {
                    let (_, entry) = self.kept.remove(found);
                    self.set_aside();
                    self.host.entry = entry;
                    self.held = Some(file);
                    return Ok(ENTRY);
                }
                let from = self.id(archive)?;
                let raw = self
                    .read(from, at.position, at.packed)
                    .map_err(|e| io_name(&e))?;
                self.set_aside();
                self.host.entry = at.expand(raw).ok_or("IoError::Corrupted")?;
                self.held = Some(file);
                Ok(ENTRY)
            }
        }
    }

    /// Frees the held slot, keeping what is in it if it is an archive entry.
    fn set_aside(&mut self) {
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

    fn add(&mut self, path: String, source: Source) -> u64 {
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
    fn sweep(&mut self, heap: &mut Heap) {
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

    fn open_archive(&mut self, path: String) -> Outcome {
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

    fn walk(&mut self, directory: u64, layout: u32) -> Outcome {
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
    fn close(&mut self, file: u64) -> Outcome {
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
    fn reader(&mut self, file: u64, id: ResourceId) -> Result<BinarySession, IoError> {
        if let Some(at) = self.readers.iter().position(|r| r.0 == (file, id)) {
            let (_, session) = self.readers.remove(at);
            if session.ensure_unchanged(&self.host).is_ok() {
                return Ok(session);
            }
        }
        BinarySession::new(&self.host, id)
    }

    fn size(&self, id: ResourceId) -> Result<u64, IoError> {
        Ok(self.host.stat(id)?.size.0)
    }

    fn read(&mut self, id: ResourceId, offset: u64, len: u64) -> Result<Vec<u8>, IoError> {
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

    /// Raises `error` if its `enum` is one the operation declares, and stops
    /// the program otherwise: no caller can name it.
    fn fault(&self, error: LunitteError, declared: &[&str], zeros: usize) -> Outcome {
        let name = match error {
            LunitteError::Io(e) => {
                return match self.io(&e, zeros) {
                    Outcome::Raise(r, _) if !declared.contains(&"IoError") => Outcome::Trap(r.name),
                    other => other,
                };
            }
            LunitteError::Bounds(_) => "BoundsError::OutOfRange",
            LunitteError::Parse(ParseError::TruncatedStructure) => "ParseError::Truncated",
            LunitteError::Parse(ParseError::LimitExceeded) => "ParseError::LimitExceeded",
            LunitteError::Parse(
                ParseError::UnexpectedTag { .. } | ParseError::ConstraintFailed,
            ) => "ParseError::UnexpectedTag",
            LunitteError::Parse(_) => "ParseError::InvalidLength",
            LunitteError::Integrity(_) => "IntegrityError::ChecksumMismatch",
            LunitteError::Capability(_) => "IoError::PermissionDenied",
            LunitteError::Spec(message) => return Outcome::Trap(message),
        };
        if declared.iter().any(|d| name.starts_with(d)) {
            self.raise(name, zeros)
        } else {
            Outcome::Trap(name.to_owned())
        }
    }

    /// Reads the bytes the engine left in the file, `base` bytes into it, so
    /// that what the program holds owns them. A `@lazy` field stays there, as
    /// a file of its own.
    fn fetch(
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
    fn range(&mut self, file: u64, id: ResourceId, at: u64, len: u64) -> Result<u64, LunitteError> {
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
    fn len(&mut self, file: u64) -> Outcome {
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

    /// Whether the signature of the format is there. A file that cannot be
    /// read matches nothing.
    fn matches(&mut self, file: u64, format: u32) -> bool {
        let Ok(id) = self.id(file) else {
            return false;
        };
        let sig = self
            .format_names
            .get(format as usize)
            .and_then(|n| self.formats.get(n))
            .and_then(|f| f.sig.clone());
        let (Some(sig), Ok(size)) = (sig, self.size(id)) else {
            return false;
        };
        let offset = match sig.offset {
            Some(Expr::Int(v)) => v,
            _ => 0,
        };
        sig.patterns.iter().any(|p| {
            let Expr::Bytes(p) = p else { return false };
            let len = p.len() as u64;
            offset.checked_add(len).is_some_and(|end| end <= size)
                && self.read(id, offset, len).is_ok_and(|found| found == *p)
        })
    }

    fn inspect(&mut self, file: u64, format: u32, form: u32) -> Outcome {
        const DECLARED: &[&str] = &["FormatError", "IoError"];
        let Some(form) = self.tables.forms.get(form as usize).cloned() else {
            return Outcome::Trap("no such type".to_owned());
        };
        let zeros = form.words();
        let id = match self.id(file) {
            Ok(id) => id,
            Err(e) => return self.raise(e, zeros),
        };
        let Some(decl) = self
            .format_names
            .get(format as usize)
            .and_then(|n| self.formats.get(n))
        else {
            return Outcome::Trap("unknown format".to_owned());
        };
        let mut session = match BinarySession::new(&self.host, id) {
            Ok(session) => session,
            Err(e) => return self.io(&e, zeros),
        };
        let asking = Asking::new(&self.tables.codecs, &mut self.frames);
        let report = inspect_with(&mut self.host, &mut session, decl, &self.formats, &asking);
        if let (Some(wanted), saved) = (asking.wanted.into_inner(), asking.saved.into_inner()) {
            return self.ask(wanted, saved, zeros);
        }
        let report = match report {
            Ok(report) => report,
            Err(e) => return self.fault(e, DECLARED, zeros),
        };
        // A typed value has every key of `meta`, or there is no value.
        if let Some(error) = invalid(decl.sig.is_some(), &report)
            .or_else(|| report.meta_errors.values().next().map(format_error))
        {
            return self.raise(error, zeros);
        }
        let entry = |(name, value): (String, Value)| (Arc::from(name.as_str()), value);
        let mut fields: Vec<(Arc<str>, Value)> =
            report.structure.fields.into_iter().map(entry).collect();
        let meta = report.meta.into_iter().map(entry).collect();
        fields.push((Arc::from("meta"), Value::Struct(meta)));
        let mut value = Value::Struct(fields);
        match self.fetch(file, id, 0, &mut value) {
            Ok(()) => Outcome::Built(form, value),
            Err(e) => self.fault(e, DECLARED, zeros),
        }
    }

    /// Leaves a read undone, its results zeros, until the codec has answered.
    fn ask(&mut self, wanted: (usize, Vec<u8>), saved: Vec<Saved>, zeros: usize) -> Outcome {
        if let Some(frame) = self.frames.last_mut() {
            frame.wanted = Some(wanted);
            frame.saved = saved;
        }
        Outcome::Words(vec![0; 1 + zeros])
    }

    fn codec_wanted(&mut self) -> Outcome {
        let Some((codec, input)) = self.frames.last_mut().and_then(|f| f.wanted.take()) else {
            self.frames.pop();
            return Outcome::Words(vec![0, 0]);
        };
        let length = input.len() as u64;
        let at = self.inputs.add(input);
        let file = self.add("codec input".to_owned(), Source::Input(at));
        let cursor = self.cursors.add((file, 0));
        if let Some(frame) = self.frames.last_mut() {
            frame.running = Some((codec, cursor, at, length));
        }
        Outcome::Handle(vec![codec as u64 + 1], Kind::Cursor, cursor)
    }

    /// Has `codec` decode `input` when the program asks what is wanted.
    pub fn want(&mut self, codec: usize, input: Vec<u8>) {
        self.frames.push(Frame {
            wanted: Some((codec, input)),
            ..Frame::default()
        });
    }

    /// What it answered.
    pub fn answer(&mut self) -> Option<Result<Value, ParseError>> {
        self.frames.pop()?.answer
    }

    /// What a trap says first: the codecs it happened in, outermost first.
    #[must_use]
    pub fn blame(&self) -> String {
        let running = self.frames.iter().filter_map(|f| f.running);
        // A codec inside itself is named once, with how many times.
        let mut chain: Vec<(&str, u32)> = Vec::new();
        for name in running.filter_map(|r| self.tables.codecs.get(r.0)) {
            match chain.last_mut() {
                Some((last, times)) if last == name => *times += 1,
                _ => chain.push((name, 1)),
            }
        }
        chain
            .into_iter()
            .map(|(name, times)| match times {
                1 => format!("in codec `{name}`: "),
                _ => format!("in codec `{name}` ({times} deep): "),
            })
            .collect()
    }

    /// `kind` says what `words` are, as `answer_kind` numbers it.
    fn codec_supply(&mut self, heap: &Heap, kind: u32, error: u64, words: [u64; 2]) -> Outcome {
        let Some((_, cursor, input, length)) =
            self.frames.last_mut().and_then(|f| f.running.take())
        else {
            return Outcome::Trap("no codec is running".to_owned());
        };
        if let Some(bytes) = self.inputs.get_mut(input) {
            *bytes = Vec::new();
        }
        let answer = if error != 0 {
            Err(ParseError::InvalidValue)
        } else if self.cursors.get(cursor).is_none_or(|c| c.1 != length) {
            // A codec must read all it was given.
            Err(ParseError::InvalidLength(Length(length)))
        } else {
            Ok(answered(heap, kind, &words))
        };
        if let Some(frame) = self.frames.last_mut() {
            frame.answer = Some(answer);
        }
        Outcome::Words(Vec::new())
    }

    fn identify(&mut self, file: u64) -> Outcome {
        for format in 0..self.format_names.len() {
            if self.matches(file, format as u32) {
                return Outcome::Text(self.format_names[format].clone().into_bytes());
            }
        }
        Outcome::Text(b"unknown".to_vec())
    }

    /// Any error that is not about what the file holds stops the program.
    fn report(&mut self, file: u64, format: u32, form: u32) -> Outcome {
        let Some(form) = self.tables.forms.get(form as usize).cloned() else {
            return Outcome::Trap("no such type".to_owned());
        };
        let id = match self.id(file) {
            Ok(id) => id,
            Err(e) => return Outcome::Trap(e.to_owned()),
        };
        let Some(decl) = self
            .format_names
            .get(format as usize)
            .and_then(|n| self.formats.get(n))
        else {
            return Outcome::Trap("unknown format".to_owned());
        };
        let asking = Asking::new(&self.tables.codecs, &mut self.frames);
        let found = BinarySession::new(&self.host, id)
            .map_err(LunitteError::from)
            .and_then(|mut session| {
                inspect_with(&mut self.host, &mut session, decl, &self.formats, &asking)
            });
        if let (Some(wanted), saved) = (asking.wanted.into_inner(), asking.saved.into_inner()) {
            return self.ask(wanted, saved, form.words());
        }
        let report = match found {
            Ok(report) => report,
            Err(e) => return Outcome::Trap(format!("{e:?}")),
        };
        let failed = invalid(decl.sig.is_some(), &report);
        let error = failed
            .and_then(|name| self.tables.errors.iter().find(|e| e.name == name))
            .cloned();
        let entry = |(name, value): (String, Value)| (Arc::from(name.as_str()), value);
        // A file that is not a valid `format` has no key of its `meta`.
        let computed = if failed.is_none() {
            report.meta
        } else {
            std::collections::BTreeMap::default()
        };
        let mut meta = Value::Struct(computed.into_iter().map(entry).collect());
        match self.fetch(file, id, 0, &mut meta) {
            Ok(()) => Outcome::Reported(error, form, meta),
            Err(e) => Outcome::Trap(format!("{e:?}")),
        }
    }

    /// `cursor.read::<T>()`: decodes a window of the file.
    fn decode(&mut self, cursor: u64, wire: u32, form: u32, length: u64, advance: bool) -> Outcome {
        const DECLARED: &[&str] = &["ParseError", "BoundsError"];
        let (Some(form), Some(wire), Some(&(file, position))) = (
            self.tables.forms.get(form as usize).cloned(),
            self.tables.wires.get(wire as usize),
            self.cursors.get(cursor),
        ) else {
            return Outcome::Trap("no such cursor".to_owned());
        };
        let ty = wire.ty(length);
        let spec = field_spec(&ty);
        let zeros = form.words();
        let id = match self.id(file) {
            Ok(id) => id,
            Err(e) => return Outcome::Trap(e.to_owned()),
        };
        let mut session = match self.reader(file, id) {
            Ok(session) => session,
            Err(e) => return self.fault(e.into(), DECLARED, zeros),
        };
        session.set_base(position);
        let asking = Asking::new(&self.tables.codecs, &mut self.frames);
        let decoded = decode_at(
            &mut self.host,
            &mut session,
            &spec,
            0,
            &self.formats,
            &asking,
        );
        if self.readers.len() >= MAX_READERS {
            self.readers.remove(0);
        }
        self.readers.push(((file, id), session));
        if let (Some(wanted), saved) = (asking.wanted.into_inner(), asking.saved.into_inner()) {
            return self.ask(wanted, saved, zeros);
        }
        let (mut value, used) = match decoded {
            Ok(found) => found,
            Err(e) => return self.fault(e, DECLARED, zeros),
        };
        if let Err(e) = self.fetch(file, id, position, &mut value) {
            return self.fault(e, DECLARED, zeros);
        }
        if advance && let Some(cursor) = self.cursors.get_mut(cursor) {
            cursor.1 += used;
        }
        Outcome::Built(form, value)
    }

    /// The operations of a cursor that only move or look.
    fn cursor(&mut self, op: Native, cursor: u64, n: u64) -> Outcome {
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
                    Err(e) => return Outcome::Trap(format!("IoError: {e:?}")),
                };
                if end < start {
                    return Outcome::Trap(format!("range {start}..{end} is out of bounds"));
                }
                if end > size {
                    return self.raise("BoundsError::OutOfRange", 1);
                }
                match self.read(id, start, end - start) {
                    Ok(b) => Outcome::Bytes(b),
                    Err(e) => Outcome::Trap(format!("IoError: {e:?}")),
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

/// What a codec returned, as the format engine holds it.
fn answered(heap: &Heap, kind: u32, words: &[u64]) -> Value {
    if kind >= 0x100 {
        let item = kind - 0x100;
        let width = if (6..=8).contains(&item) { 2 } else { 1 };
        let list = words[0];
        let items = (0..heap.len(list)).map(|at| {
            let element: Vec<u64> = (0..width).map(|w| heap.get(list, at, w)).collect();
            answered(heap, item, &element)
        });
        return Value::List(items.collect());
    }
    let wide = || u128::from(words[0]) | u128::from(words[1]) << 64;
    match kind {
        0 => Value::Bytes(Arc::new(heap.bytes(words[0]).clone())),
        1 => Value::Str(Arc::new(
            String::from_utf8_lossy(&heap.bytes(words[0])).into_owned(),
        )),
        2 => Value::Int(i128::from(words[0].cast_signed())),
        3 => Value::Int(i128::from(words[0])),
        5 => Value::Float(words[0]),
        6 => Value::Quad(wide()),
        7 => Value::Int(wide().cast_signed()),
        8 => Value::Wide(wide()),
        _ => Value::Bool(words[0] != 0),
    }
}
