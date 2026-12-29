//! A copying collector over one array of words. An object is a header (its
//! layout and a count) followed by its words; a reference is the index of the
//! header. Compiled code reads the array directly.

use crate::ir::{CmpOp, IntTy};
use std::cmp::Ordering;
use std::fmt::Write as _;

/// What the words of an object are, for the collector.
#[derive(Debug, Clone)]
pub enum Layout {
    /// A `class` instance, or anything with a fixed number of words: which are
    /// references, and how it is shown.
    Fixed { refs: Vec<bool>, shape: u32 },
    /// A list: its length, then a reference to its `Data`.
    List { data: u32, stride: u32 },
    /// The elements of a list; the count of the header is its capacity.
    Data { refs: Vec<bool> },
    /// The bytes of a list, eight to a word.
    Bytes,
}

/// How `emit` writes a value, and how many words it spans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shape {
    Int(IntTy),
    Bool,
    Float,
    /// An `f128`.
    Quad,
    /// What `identity` finds: the name of a `format`, then the file.
    Identity,
    /// A layer no clause asked for: this many words with nothing in them.
    Absent(u32),
    /// A value, or nothing when its first word is 0.
    Maybe(Box<Shape>),
    /// What is elsewhere: an object, and the position of the value in it.
    Behind(Box<Shape>),
    /// A number of the runtime, shown as the path it has.
    File,
    Directory,
    /// A number of the runtime that only says what it is.
    Handle(String),
    Str,
    Bytes,
    List(Box<Shape>),
    /// `true` when a reference of 0 is `None`.
    Option(Box<Shape>, bool),
    Tuple(Vec<Shape>),
    Struct(String, Vec<(String, Shape)>),
    /// A class or an `enum`: the object says which.
    Object,
    /// A variant of an `enum`, in an object whose first word numbers it.
    Variant(String, Vec<Shape>),
}

impl Shape {
    #[must_use]
    pub fn words(&self) -> usize {
        match self {
            Self::Int(t) if t.bits == 128 => 2,
            Self::Quad | Self::Identity | Self::Behind(_) => 2,
            Self::Absent(words) => *words as usize,
            Self::Maybe(inner) => inner.words(),
            Self::Int(_)
            | Self::Float
            | Self::Bool
            | Self::File
            | Self::Directory
            | Self::Handle(_)
            | Self::Str
            | Self::Bytes
            | Self::List(_)
            | Self::Object
            | Self::Variant(..) => 1,
            Self::Option(inner, niche) => inner.words() + usize::from(!niche),
            Self::Tuple(items) => items.iter().map(Self::words).sum(),
            Self::Struct(_, fields) => fields.iter().map(|f| f.1.words()).sum(),
        }
    }
}

/// How deeply values are followed when compared.
const DEEPEST: usize = 64;
fn f64_of(words: &[u64]) -> f64 {
    lunitte_formats::quad_to_f64(u128::from(words[0]) | u128::from(words[1]) << 64)
}

const MOVED: u64 = 1 << 63;
const SMALLEST: usize = 1 << 17;

fn header(layout: u32, count: usize) -> u64 {
    u64::from(layout) | (count as u64) << 32
}

fn index(word: u64) -> usize {
    usize::try_from(word).unwrap_or(usize::MAX)
}

pub struct Heap {
    pub words: Vec<u64>,
    /// The first free word. Word 0 is never used, so no object is at 0.
    next: usize,
    pub layouts: Vec<Layout>,
    /// Collects before every allocation, to find missing roots.
    pub stress: bool,
    /// The paths of the files and of the directories, by their numbers: what a
    /// value that holds one is shown as.
    pub paths: [Vec<String>; 2],
}

impl Heap {
    #[must_use]
    pub fn new(layouts: Vec<Layout>) -> Self {
        Self {
            words: vec![0; SMALLEST],
            next: 1,
            layouts,
            stress: false,
            paths: [Vec::new(), Vec::new()],
        }
    }

    /// Whether `need` words can be taken without collecting.
    #[must_use]
    pub fn fits(&self, need: usize) -> bool {
        !self.stress && need <= self.words.len() - self.next
    }

    fn layout(&self, object: u64) -> u32 {
        self.words[index(object)] as u32
    }

    fn count(&self, object: u64) -> usize {
        index(self.words[index(object)] >> 32)
    }

    /// The class of an object, as a layout.
    #[must_use]
    pub fn class(&self, object: u64) -> u32 {
        self.layout(object)
    }

    /// Words an object takes, its header included.
    fn size(&self, object: u64) -> usize {
        let count = self.count(object);
        match &self.layouts[self.layout(object) as usize] {
            Layout::Fixed { refs, .. } => 1 + refs.len(),
            Layout::List { .. } => 3,
            Layout::Data { refs } => 1 + count * refs.len(),
            Layout::Bytes => 1 + count.div_ceil(8),
        }
    }

    /// Takes zeroed words; `fits` or `collect` made room for them.
    fn take(&mut self, layout: u32, count: usize, words: usize) -> u64 {
        let at = self.next;
        self.next += 1 + words;
        self.words[at] = header(layout, count);
        self.words[at + 1..self.next].fill(0);
        at as u64
    }

    pub fn new_fixed(&mut self, layout: u32) -> u64 {
        let Layout::Fixed { refs, .. } = &self.layouts[layout as usize] else {
            return 0;
        };
        let words = refs.len();
        self.take(layout, 0, words)
    }

    /// Words a new, empty list takes.
    pub const NEW_LIST: usize = 3;

    pub fn new_list(&mut self, layout: u32) -> u64 {
        self.take(layout, 0, 2)
    }

    pub fn new_bytes(&mut self, list: u32, content: &[u8]) -> u64 {
        let Layout::List { data, .. } = self.layouts[list as usize] else {
            return 0;
        };
        let buffer = self.take(data, content.len(), content.len().div_ceil(8));
        let to = &mut self.words[index(buffer) + 1..];
        for (word, eight) in to.iter_mut().zip(content.chunks(8)) {
            let mut full = [0; 8];
            full[..eight.len()].copy_from_slice(eight);
            *word = u64::from_le_bytes(full);
        }
        let object = self.take(list, 0, 2);
        self.words[index(object) + 1] = content.len() as u64;
        self.words[index(object) + 2] = buffer;
        object
    }

    #[must_use]
    pub fn len(&self, list: u64) -> usize {
        index(self.words[index(list) + 1])
    }

    fn set_byte(&mut self, data: u64, at: usize, byte: u8) {
        let word = &mut self.words[index(data) + 1 + at / 8];
        let shift = (at % 8) * 8;
        *word = *word & !(0xFF << shift) | u64::from(byte) << shift;
    }

    fn byte(&self, data: u64, at: usize) -> u8 {
        (self.words[index(data) + 1 + at / 8] >> ((at % 8) * 8)) as u8
    }

    /// The content of a byte string.
    #[must_use]
    pub fn bytes(&self, list: u64) -> Vec<u8> {
        let data = self.words[index(list) + 2];
        (0..self.len(list)).map(|at| self.byte(data, at)).collect()
    }

    fn stride(&self, list: u64) -> (u32, usize) {
        match self.layouts[self.layout(list) as usize] {
            Layout::List { data, stride } => (data, stride as usize),
            _ => (0, 0),
        }
    }

    /// Reads word `word` of element `at`, which is within the length.
    #[must_use]
    pub fn get(&self, list: u64, at: usize, word: usize) -> u64 {
        let data = self.words[index(list) + 2];
        if matches!(self.layouts[self.layout(data) as usize], Layout::Bytes) {
            return u64::from(self.byte(data, at));
        }
        let stride = self.stride(list).1;
        self.words[index(data) + 1 + at * stride + word]
    }

    /// Whether the values at `a` and `b` compare as `op`. `None` when they
    /// nest too deeply to tell.
    #[must_use]
    pub fn compare(&self, shapes: &[Shape], shape: u32, op: CmpOp, words: &[u64]) -> Option<bool> {
        let shape = &shapes[shape as usize];
        let (a, b) = words.split_at(words.len() / 2);
        Some(match op {
            CmpOp::Eq => self.equal(shapes, shape, a, b, 0)?,
            CmpOp::Ne => !self.equal(shapes, shape, a, b, 0)?,
            // Only text has an order that is not a number's.
            _ => {
                let found = self.bytes(a[0]).cmp(&self.bytes(b[0]));
                match op {
                    CmpOp::Lt => found == Ordering::Less,
                    CmpOp::Le => found != Ordering::Greater,
                    CmpOp::Gt => found == Ordering::Greater,
                    _ => found != Ordering::Less,
                }
            }
        })
    }

    /// The shape and words of the fields of an object.
    fn fields<'s>(&'s self, shapes: &'s [Shape], object: u64) -> (Vec<&'s Shape>, &'s [u64]) {
        let Layout::Fixed { refs, shape } = &self.layouts[self.layout(object) as usize] else {
            return (Vec::new(), &[]);
        };
        let at = index(object) + 1;
        let words = &self.words[at..at + refs.len()];
        match &shapes[*shape as usize] {
            // The first word of a variant says which it is.
            Shape::Variant(_, items) => (items.iter().collect(), &words[1..]),
            Shape::Struct(_, fields) => (fields.iter().map(|f| &f.1).collect(), words),
            _ => (Vec::new(), &[]),
        }
    }

    /// The words of a value a `Behind` points at.
    fn lent(&self, shape: &Shape, at: &[u64]) -> Vec<u64> {
        (0..shape.words())
            .map(|w| self.ref_get(at[0], at[1] as usize + w))
            .collect()
    }

    fn equal(
        &self,
        shapes: &[Shape],
        shape: &Shape,
        a: &[u64],
        b: &[u64],
        depth: usize,
    ) -> Option<bool> {
        if depth > DEEPEST {
            return None;
        }
        let each = |items: &[&Shape], a: &[u64], b: &[u64]| {
            let mut at = 0;
            for item in items {
                if !self.equal(shapes, item, &a[at..], &b[at..], depth + 1)? {
                    return Some(false);
                }
                at += item.words();
            }
            Some(true)
        };
        Some(match shape {
            // A layer no clause asked for holds zeros.
            Shape::Int(_)
            | Shape::Bool
            | Shape::Absent(_)
            | Shape::File
            | Shape::Directory
            | Shape::Handle(_) => a[..shape.words()] == b[..shape.words()],
            Shape::Quad => f64_of(a) == f64_of(b),
            Shape::Behind(inner) => {
                let (a, b) = (self.lent(inner, a), self.lent(inner, b));
                self.equal(shapes, inner, &a, &b, depth + 1)?
            }
            Shape::Maybe(inner) => {
                if a[0] == 0 || b[0] == 0 {
                    a[0] == b[0]
                } else {
                    self.equal(shapes, inner, a, b, depth + 1)?
                }
            }
            Shape::Float => f64::from_bits(a[0]) == f64::from_bits(b[0]),
            Shape::Str | Shape::Bytes | Shape::Identity => self.bytes(a[0]) == self.bytes(b[0]),
            Shape::Tuple(items) => each(&items.iter().collect::<Vec<_>>(), a, b)?,
            Shape::Struct(_, fields) => {
                each(&fields.iter().map(|f| &f.1).collect::<Vec<_>>(), a, b)?
            }
            Shape::Option(inner, niche) => {
                let rest = usize::from(!niche);
                if a[0] == 0 || b[0] == 0 {
                    a[0] == b[0]
                } else {
                    self.equal(shapes, inner, &a[rest..], &b[rest..], depth + 1)?
                }
            }
            Shape::List(item) => {
                let len = self.len(a[0]);
                if len != self.len(b[0]) {
                    return Some(false);
                }
                for at in 0..len {
                    let element = |list| -> Vec<u64> {
                        (0..item.words()).map(|w| self.get(list, at, w)).collect()
                    };
                    if !self.equal(shapes, item, &element(a[0]), &element(b[0]), depth + 1)? {
                        return Some(false);
                    }
                }
                true
            }
            // An object equals itself, however it refers back to itself.
            Shape::Object | Shape::Variant(..) if a[0] == b[0] => true,
            Shape::Object | Shape::Variant(..) => {
                // Each class and each variant has a layout of its own.
                if self.layout(a[0]) != self.layout(b[0]) {
                    return Some(false);
                }
                let (items, x) = self.fields(shapes, a[0]);
                let (_, y) = self.fields(shapes, b[0]);
                each(&items, x, y)?
            }
        })
    }

    /// The word `at` positions into an object; in a list, `at` counts the
    /// words of the elements before it.
    #[must_use]
    pub fn ref_get(&self, object: u64, at: usize) -> u64 {
        if matches!(
            self.layouts[self.layout(object) as usize],
            Layout::List { .. }
        ) {
            let stride = self.stride(object).1;
            self.get(object, at / stride, at % stride)
        } else {
            self.words[index(object) + 1 + at]
        }
    }

    pub fn ref_set(&mut self, object: u64, at: usize, value: u64) {
        if matches!(
            self.layouts[self.layout(object) as usize],
            Layout::List { .. }
        ) {
            let stride = self.stride(object).1;
            self.set(object, at / stride, at % stride, value);
        } else {
            self.words[index(object) + 1 + at] = value;
        }
    }

    pub fn set(&mut self, list: u64, at: usize, word: usize, value: u64) {
        let data = self.words[index(list) + 2];
        if matches!(self.layouts[self.layout(data) as usize], Layout::Bytes) {
            self.set_byte(data, at, value as u8);
            return;
        }
        let stride = self.stride(list).1;
        self.words[index(data) + 1 + at * stride + word] = value;
    }

    /// The capacity a full list grows to.
    fn grown(&self, list: u64) -> Option<usize> {
        let data = self.words[index(list) + 2];
        let capacity = if data == 0 { 0 } else { self.count(data) };
        (self.len(list) == capacity).then(|| (capacity * 2).max(8))
    }

    fn data_words(&self, data: u32, capacity: usize) -> usize {
        match &self.layouts[data as usize] {
            Layout::Data { refs } => capacity * refs.len(),
            _ => capacity.div_ceil(8),
        }
    }

    /// Words appending one element takes.
    #[must_use]
    pub fn push_needs(&self, list: u64) -> usize {
        let (data, _) = self.stride(list);
        self.grown(list)
            .map_or(0, |capacity| 1 + self.data_words(data, capacity))
    }

    /// Lengthens the list by one zero element, which `push_needs` made room for.
    pub fn extend(&mut self, list: u64) {
        let (layout, _) = self.stride(list);
        if let Some(capacity) = self.grown(list) {
            let words = self.data_words(layout, capacity);
            let old = self.words[index(list) + 2];
            // The buffer that was taken last grows where it is, and leaves no
            // dead copy behind.
            if old != 0 && index(old) + self.size(old) == self.next {
                let end = index(old) + 1 + words;
                self.words[self.next..end].fill(0);
                self.words[index(old)] = header(layout, capacity);
                self.next = end;
                self.words[index(list) + 1] += 1;
                return;
            }
            let new = self.take(layout, capacity, words);
            if old != 0 {
                let used = self.size(old) - 1;
                let from = index(old) + 1;
                self.words.copy_within(from..from + used, index(new) + 1);
            }
            self.words[index(list) + 2] = new;
        }
        self.words[index(list) + 1] += 1;
    }

    /// The references an object holds, as word indices.
    fn references(&self, object: u64) -> Vec<usize> {
        let start = index(object) + 1;
        let marked = |refs: &[bool], base: usize| {
            refs.iter()
                .enumerate()
                .filter(|r| *r.1)
                .map(|r| base + r.0)
                .collect::<Vec<_>>()
        };
        match &self.layouts[self.layout(object) as usize] {
            Layout::Fixed { refs, .. } => marked(refs, start),
            Layout::List { .. } => vec![start + 1],
            Layout::Data { refs } if refs.contains(&true) => (0..self.count(object))
                .flat_map(|n| marked(refs, start + n * refs.len()))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Words a deep copy of `object` takes: lists are copied, along with the
    /// lists inside them; instances are shared.
    #[must_use]
    pub fn clone_needs(&self, object: u64) -> usize {
        if object == 0
            || !matches!(
                self.layouts[self.layout(object) as usize],
                Layout::List { .. }
            )
        {
            return 0;
        }
        let data = self.words[index(object) + 2];
        if data == 0 {
            return 3;
        }
        3 + self.size(data)
            + self
                .references(data)
                .into_iter()
                .map(|at| self.clone_needs(self.words[at]))
                .sum::<usize>()
    }

    pub fn deep_clone(&mut self, object: u64) -> u64 {
        if object == 0
            || !matches!(
                self.layouts[self.layout(object) as usize],
                Layout::List { .. }
            )
        {
            return object;
        }
        let list = self.take(self.layout(object), 0, 2);
        self.words[index(list) + 1] = self.words[index(object) + 1];
        let old = self.words[index(object) + 2];
        if old != 0 {
            let words = self.size(old) - 1;
            let data = self.take(self.layout(old), self.count(old), words);
            let from = index(old) + 1;
            self.words.copy_within(from..from + words, index(data) + 1);
            self.words[index(list) + 2] = data;
            for at in self.references(data) {
                self.words[at] = self.deep_clone(self.words[at]);
            }
        }
        list
    }

    /// Keeps what `roots` reach, moving it and updating every reference, and
    /// leaves room for `need` words.
    pub fn collect<'a>(&mut self, need: usize, roots: impl Iterator<Item = &'a mut u64>) {
        let used = self.next;
        let mut roots: Vec<&mut u64> = roots.filter(|r| **r != 0).collect();
        // Everything may survive; the space is trimmed afterwards.
        let mut to = vec![0; used + need];
        let mut free = 1;
        for root in &mut roots {
            **root = self.forward(**root, &mut to, &mut free);
        }
        let mut scan = 1;
        while scan < free {
            std::mem::swap(&mut self.words, &mut to);
            let size = self.size(scan as u64);
            let references = self.references(scan as u64);
            std::mem::swap(&mut self.words, &mut to);
            for at in references {
                if to[at] != 0 {
                    to[at] = self.forward(to[at], &mut to, &mut free);
                }
            }
            scan += size;
        }
        // Under stress, no slack: a stale reference lands outside.
        let size = if self.stress {
            free + need
        } else {
            ((free + need) * 2).max(SMALLEST)
        };
        to.resize(size, 0);
        self.words = to;
        self.next = free;
    }

    fn forward(&mut self, object: u64, to: &mut [u64], free: &mut usize) -> u64 {
        let first = self.words[index(object)];
        if first & MOVED != 0 {
            return first & !MOVED;
        }
        let size = self.size(object);
        let at = *free;
        to[at..at + size].copy_from_slice(&self.words[index(object)..index(object) + size]);
        *free += size;
        self.words[index(object)] = MOVED | at as u64;
        at as u64
    }

    /// What `emit` prints for the value in `words`.
    #[must_use]
    pub fn show(&self, shapes: &[Shape], shape: u32, words: &[u64]) -> String {
        let mut out = String::new();
        self.write(shapes, &mut out, &shapes[shape as usize], words, 0);
        out
    }

    fn write(
        &self,
        shapes: &[Shape],
        out: &mut String,
        shape: &Shape,
        words: &[u64],
        depth: usize,
    ) {
        if depth > 16 || out.len() > 1 << 20 {
            out.push_str("...");
            return;
        }
        match shape {
            Shape::Int(t) if t.bits == 128 => {
                let v = u128::from(words[0]) | u128::from(words[1]) << 64;
                let _ = if t.signed {
                    write!(out, "{}", v.cast_signed())
                } else {
                    write!(out, "{v}")
                };
            }
            Shape::Quad => {
                let _ = write!(out, "{}", f64_of(words));
            }
            Shape::Identity => {
                out.push_str("{ format: ");
                self.write(shapes, out, &Shape::Str, words, depth + 1);
                out.push_str(" }");
            }
            Shape::Absent(_) => out.push_str("void"),
            Shape::File | Shape::Directory => {
                let paths = &self.paths[usize::from(matches!(shape, Shape::Directory))];
                if let Some(path) = paths.get(words[0] as usize) {
                    out.push_str(path);
                }
            }
            Shape::Handle(name) => out.push_str(name),
            Shape::Behind(inner) => {
                let words = self.lent(inner, words);
                self.write(shapes, out, inner, &words, depth);
            }
            Shape::Maybe(inner) => {
                if words[0] == 0 {
                    out.push_str("void");
                } else {
                    self.write(shapes, out, inner, words, depth);
                }
            }
            Shape::Int(t) if t.signed => {
                let _ = write!(out, "{}", words[0].cast_signed());
            }
            Shape::Int(_) => {
                let _ = write!(out, "{}", words[0]);
            }
            Shape::Float => {
                let _ = write!(out, "{}", f64::from_bits(words[0]));
            }
            Shape::Bool => {
                let _ = write!(out, "{}", words[0] != 0);
            }
            Shape::Str => {
                let text = String::from_utf8_lossy(&self.bytes(words[0])).into_owned();
                let _ = if depth == 0 {
                    write!(out, "{text}")
                } else {
                    write!(out, "{text:?}")
                };
            }
            Shape::Bytes => {
                let b = self.bytes(words[0]);
                if b.iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
                    let _ = write!(out, "b\"{}\"", String::from_utf8_lossy(&b));
                } else if b.len() <= 64 {
                    for byte in b {
                        let _ = write!(out, "{byte:02x}");
                    }
                } else {
                    let _ = write!(out, "{} bytes", b.len());
                }
            }
            Shape::List(item) => {
                out.push('[');
                for at in 0..self.len(words[0]) {
                    if at > 0 {
                        out.push_str(", ");
                    }
                    if out.len() > 1 << 20 {
                        break;
                    }
                    let element: Vec<u64> = (0..item.words())
                        .map(|w| self.get(words[0], at, w))
                        .collect();
                    self.write(shapes, out, item, &element, depth + 1);
                }
                out.push(']');
            }
            Shape::Option(inner, niche) => {
                if words[0] == 0 {
                    out.push_str("None");
                } else {
                    out.push_str("Some(");
                    let rest = if *niche { words } else { &words[1..] };
                    self.write(shapes, out, inner, rest, depth + 1);
                    out.push(')');
                }
            }
            Shape::Tuple(items) => {
                out.push('(');
                let mut at = 0;
                for (n, item) in items.iter().enumerate() {
                    if n > 0 {
                        out.push_str(", ");
                    }
                    self.write(shapes, out, item, &words[at..], depth + 1);
                    at += item.words();
                }
                out.push(')');
            }
            Shape::Struct(name, fields) => {
                out.push_str(name);
                if !name.is_empty() {
                    out.push(' ');
                }
                out.push_str("{ ");
                let mut at = 0;
                for (n, (field, item)) in fields.iter().enumerate() {
                    // What a `format` without `meta` reads has nothing to say.
                    if matches!(item, Shape::Struct(t, f) if t.is_empty() && f.is_empty()) {
                        continue;
                    }
                    if n > 0 {
                        out.push_str(", ");
                    }
                    let _ = write!(out, "{field}: ");
                    self.write(shapes, out, item, &words[at..], depth + 1);
                    at += item.words();
                }
                out.push_str(" }");
            }
            Shape::Variant(name, items) => {
                out.push_str(name);
                if items.is_empty() {
                    return;
                }
                let mut at = 1;
                out.push('(');
                for (n, item) in items.iter().enumerate() {
                    if n > 0 {
                        out.push_str(", ");
                    }
                    self.write(shapes, out, item, &words[at..], depth + 1);
                    at += item.words();
                }
                out.push(')');
            }
            Shape::Object => {
                let object = words[0];
                if let Layout::Fixed { shape, .. } = self.layouts[self.layout(object) as usize] {
                    let start = index(object) + 1;
                    let fields = &self.words[start..index(object) + self.size(object)];
                    self.write(shapes, out, &shapes[shape as usize], fields, depth);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collecting_keeps_what_the_roots_reach_and_nothing_else() {
        let mut heap = Heap::new(vec![
            Layout::Fixed {
                refs: vec![true, false],
                shape: 0,
            },
            Layout::List { data: 2, stride: 1 },
            Layout::Data { refs: vec![true] },
        ]);
        let _garbage = heap.new_fixed(0);
        let leaf = heap.new_fixed(0);
        heap.words[index(leaf) + 2] = 7;
        let mut list = heap.new_list(1);
        heap.extend(list);
        heap.set(list, 0, 0, leaf);
        heap.collect(0, std::iter::once(&mut list));
        // The list, its data and the leaf: 3 + 9 + 3 words after word 0.
        assert_eq!(heap.next, 16);
        let leaf = heap.get(list, 0, 0);
        assert_eq!(heap.words[index(leaf) + 2], 7);
    }
}
