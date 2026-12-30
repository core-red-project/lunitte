//! A copying collector over one array of words. An object is a header (its
//! layout and a count) followed by its words; a reference is the index of the
//! header. Nothing here recurses on what the heap holds, so no shape of data
//! can exhaust the stack. Compiled code reads the array directly.

use crate::ir::{CmpOp, IntTy};
use std::cmp::Ordering;
use std::collections::HashSet;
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

/// What a handle numbers, in the runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Cursor,
    Stream,
    Digest,
    Directory,
    Archive,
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
    /// A value, or nothing when its first word is 0.
    Maybe(Box<Shape>),
    /// A word that says whether there is a value, then its words.
    Held(Box<Shape>),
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
            Self::Maybe(inner) => inner.words(),
            Self::Held(inner) => 1 + inner.words(),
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

fn f64_of(words: &[u64]) -> f64 {
    lunitte_formats::quad_to_f64(u128::from(words[0]) | u128::from(words[1]) << 64)
}

/// A header whose object is elsewhere; the rest of it says where.
const MOVED: u64 = 1 << 63;
/// Where the count starts in a header, above the number of the layout.
pub const COUNT_SHIFT: u8 = 24;
const SMALLEST: usize = 1 << 17;

fn header(layout: u32, count: usize) -> u64 {
    u64::from(layout) | (count as u64) << COUNT_SHIFT
}

fn layout_of(header: u64) -> usize {
    (header & ((1 << COUNT_SHIFT) - 1)) as usize
}

fn count_of(header: u64) -> usize {
    index((header & !MOVED) >> COUNT_SHIFT)
}

/// Words an object takes, its header included.
fn size_of(layouts: &[Layout], header: u64) -> usize {
    let count = count_of(header);
    match &layouts[layout_of(header)] {
        Layout::Fixed { refs, .. } => 1 + refs.len(),
        Layout::List { .. } => 3,
        Layout::Data { refs } => 1 + count * refs.len(),
        Layout::Bytes => 1 + count.div_ceil(8),
    }
}

/// The references of the object at `object`, as word indices.
fn slots(layouts: &[Layout], header: u64, object: usize) -> impl Iterator<Item = usize> + '_ {
    let (times, refs): (usize, &[bool]) = match &layouts[layout_of(header)] {
        Layout::Fixed { refs, .. } => (1, refs),
        // Its length, then its data.
        Layout::List { .. } => (1, &[false, true]),
        Layout::Data { refs } if refs.contains(&true) => (count_of(header), refs),
        _ => (0, &[]),
    };
    (0..times).flat_map(move |n| {
        let base = object + 1 + n * refs.len();
        refs.iter()
            .enumerate()
            .filter(|r| *r.1)
            .map(move |r| base + r.0)
    })
}

/// Where `object` is in `to`, copying it there the first time.
fn forward(
    from: &mut [u64],
    layouts: &[Layout],
    to: &mut [u64],
    free: &mut usize,
    object: u64,
) -> u64 {
    let old = index(object);
    let first = from[old];
    if first & MOVED != 0 {
        return first & !MOVED;
    }
    let size = size_of(layouts, first);
    let at = *free;
    to[at..at + size].copy_from_slice(&from[old..old + size]);
    *free += size;
    from[old] = MOVED | at as u64;
    at as u64
}

fn index(word: u64) -> usize {
    usize::try_from(word).unwrap_or(usize::MAX)
}

/// Two values elsewhere still to be compared.
enum Far<'s> {
    Object(u64, u64),
    List(&'s Shape, u64, u64),
    Behind(&'s Shape, [u64; 2], [u64; 2]),
}

#[derive(Default)]
struct Pending<'s> {
    todo: Vec<Far<'s>>,
    seen: HashSet<[u64; 4]>,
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
    /// The layout of a handle: one word, its number in the runtime.
    boxed: u32,
    /// The handles that the last collection kept, and those made since.
    handles: Vec<(u64, Kind)>,
    /// Words the program may hold.
    limit: usize,
    /// Set by a collection: what no handle refers to any more can be freed.
    pub collected: bool,
}

impl Heap {
    #[must_use]
    pub fn new(mut layouts: Vec<Layout>) -> Self {
        let boxed = layouts.len() as u32;
        layouts.push(Layout::Fixed {
            refs: vec![false],
            shape: 0,
        });
        Self {
            boxed,
            handles: Vec::new(),
            collected: false,
            words: vec![0; SMALLEST.min(crate::limits::words()).max(1)],
            limit: crate::limits::words(),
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
        layout_of(self.words[index(object)]) as u32
    }

    fn count(&self, object: u64) -> usize {
        count_of(self.words[index(object)])
    }

    /// The class of an object, as a layout.
    #[must_use]
    pub fn class(&self, object: u64) -> u32 {
        self.layout(object)
    }

    /// Words an object takes, its header included.
    fn size(&self, object: u64) -> usize {
        size_of(&self.layouts, self.words[index(object)])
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

    /// Words a new handle takes.
    pub const HANDLE: usize = 2;

    /// A reference that stands for `number`, for as long as one is held.
    pub fn new_handle(&mut self, kind: Kind, number: u64) -> u64 {
        let object = self.take(self.boxed, 0, 1);
        self.words[index(object) + 1] = number;
        self.handles.push((object, kind));
        object
    }

    /// The number a handle stands for; one that no table has for no handle.
    #[must_use]
    pub fn number(&self, handle: u64) -> u64 {
        if handle == 0 {
            u64::MAX
        } else {
            self.words[index(handle) + 1]
        }
    }

    /// What every handle that may still be held stands for.
    pub fn held(&self) -> impl Iterator<Item = (Kind, u64)> + '_ {
        self.handles.iter().map(|h| (h.1, self.number(h.0)))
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
        // Whole words are moved as words, not as eight bytes each.
        let (whole, rest) = content.as_chunks::<8>();
        for (word, eight) in to.iter_mut().zip(whole) {
            *word = u64::from_le_bytes(*eight);
        }
        if !rest.is_empty() {
            let mut full = [0; 8];
            full[..rest.len()].copy_from_slice(rest);
            to[whole.len()] = u64::from_le_bytes(full);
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

    /// The object holding the elements of a list, 0 if it never had any.
    pub(crate) fn data(&self, list: u64) -> u64 {
        self.words[index(list) + 2]
    }

    pub(crate) fn byte_at(&self, data: u64, at: usize) -> u64 {
        u64::from(self.byte(data, at))
    }

    fn byte(&self, data: u64, at: usize) -> u8 {
        (self.words[index(data) + 1 + at / 8] >> ((at % 8) * 8)) as u8
    }

    /// The words holding the content of a byte string. Bytes past the end of
    /// the last one are zero: a list never gets shorter.
    fn packed(&self, list: u64) -> &[u64] {
        let data = index(self.words[index(list) + 2]);
        let len = self.len(list);
        if len == 0 {
            &[]
        } else {
            &self.words[data + 1..data + 1 + len.div_ceil(8)]
        }
    }

    /// The content of a byte string.
    #[must_use]
    pub fn bytes(&self, list: u64) -> Vec<u8> {
        let mut out: Vec<u8> = self
            .packed(list)
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        out.truncate(self.len(list));
        out
    }

    /// Whether two byte strings hold the same bytes.
    #[must_use]
    pub fn same_bytes(&self, a: u64, b: u64) -> bool {
        self.len(a) == self.len(b) && self.packed(a) == self.packed(b)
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

    /// Whether the values at `a` and `b` compare as `op`.
    #[must_use]
    pub fn compare(&self, shapes: &[Shape], shape: u32, op: CmpOp, words: &[u64]) -> bool {
        let shape = &shapes[shape as usize];
        let (a, b) = words.split_at(words.len() / 2);
        match op {
            CmpOp::Eq => self.equal(shapes, shape, a, b),
            CmpOp::Ne => !self.equal(shapes, shape, a, b),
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
        }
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

    fn element(&self, list: u64, at: usize, item: &Shape) -> Vec<u64> {
        (0..item.words()).map(|w| self.get(list, at, w)).collect()
    }

    /// Follows what is elsewhere from a list of its own, and takes a pair of
    /// objects it meets again as equal: they are unless something else that
    /// is reached from them is not. So cycles end, however long.
    fn equal<'s>(&'s self, shapes: &'s [Shape], shape: &'s Shape, a: &[u64], b: &[u64]) -> bool {
        let mut pending = Pending::default();
        if !self.same(shape, a, b, &mut pending) {
            return false;
        }
        while let Some(next) = pending.todo.pop() {
            let same = match next {
                Far::Object(a, b) => {
                    // Each class and each variant has a layout of its own.
                    self.layout(a) == self.layout(b) && {
                        let (items, x) = self.fields(shapes, a);
                        let (_, y) = self.fields(shapes, b);
                        self.each(items.into_iter(), x, y, &mut pending)
                    }
                }
                Far::List(item, a, b) => {
                    let len = self.len(a);
                    len == self.len(b)
                        && (0..len).all(|at| {
                            let (x, y) = (self.element(a, at, item), self.element(b, at, item));
                            self.same(item, &x, &y, &mut pending)
                        })
                }
                Far::Behind(inner, a, b) => {
                    let (x, y) = (self.lent(inner, &a), self.lent(inner, &b));
                    self.same(inner, &x, &y, &mut pending)
                }
            };
            if !same {
                return false;
            }
        }
        true
    }

    fn each<'s>(
        &'s self,
        items: impl Iterator<Item = &'s Shape>,
        a: &[u64],
        b: &[u64],
        pending: &mut Pending<'s>,
    ) -> bool {
        let mut at = 0;
        for item in items {
            if !self.same(item, &a[at..], &b[at..], pending) {
                return false;
            }
            at += item.words();
        }
        true
    }

    /// Compares what two values hold themselves, and leaves in `pending` what
    /// they only refer to. It recurses on the shape, which is finite.
    fn same<'s>(
        &'s self,
        shape: &'s Shape,
        a: &[u64],
        b: &[u64],
        pending: &mut Pending<'s>,
    ) -> bool {
        match shape {
            // A layer no clause asked for holds zeros.
            Shape::Int(_) | Shape::Bool => a[..shape.words()] == b[..shape.words()],
            // Two handles can stand for the same number.
            Shape::File | Shape::Directory | Shape::Handle(_) => {
                self.number(a[0]) == self.number(b[0])
            }
            Shape::Quad => f64_of(a) == f64_of(b),
            Shape::Float => f64::from_bits(a[0]) == f64::from_bits(b[0]),
            Shape::Str | Shape::Bytes | Shape::Identity => self.same_bytes(a[0], b[0]),
            Shape::Tuple(items) => self.each(items.iter(), a, b, pending),
            Shape::Struct(_, fields) => self.each(fields.iter().map(|f| &f.1), a, b, pending),
            Shape::Held(inner) => {
                if a[0] == 0 || b[0] == 0 {
                    a[0] == b[0]
                } else {
                    self.same(inner, &a[1..], &b[1..], pending)
                }
            }
            Shape::Maybe(inner) => {
                if a[0] == 0 || b[0] == 0 {
                    a[0] == b[0]
                } else {
                    self.same(inner, a, b, pending)
                }
            }
            Shape::Option(inner, niche) => {
                let rest = usize::from(!niche);
                if a[0] == 0 || b[0] == 0 {
                    a[0] == b[0]
                } else {
                    self.same(inner, &a[rest..], &b[rest..], pending)
                }
            }
            Shape::List(item) => {
                pending.todo.push(Far::List(item, a[0], b[0]));
                true
            }
            Shape::Behind(inner) => {
                if pending.seen.insert([a[0], a[1], b[0], b[1]]) {
                    let (a, b) = ([a[0], a[1]], [b[0], b[1]]);
                    pending.todo.push(Far::Behind(inner, a, b));
                }
                true
            }
            // An object equals itself, however it refers back to itself.
            Shape::Object | Shape::Variant(..) => {
                if a[0] != b[0] && pending.seen.insert([a[0], u64::MAX, b[0], u64::MAX]) {
                    pending.todo.push(Far::Object(a[0], b[0]));
                }
                true
            }
        }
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

    fn is_list(&self, object: u64) -> bool {
        object != 0
            && matches!(
                self.layouts[self.layout(object) as usize],
                Layout::List { .. }
            )
    }

    /// Words a deep copy of `object` takes: lists are copied, along with the
    /// lists inside them; instances are shared.
    #[must_use]
    pub fn clone_needs(&self, object: u64) -> usize {
        let mut total = 0;
        let mut todo = vec![object];
        while let Some(list) = todo.pop() {
            if !self.is_list(list) {
                continue;
            }
            total += 3;
            let data = self.words[index(list) + 2];
            if data != 0 {
                total += self.size(data);
                let header = self.words[index(data)];
                todo.extend(slots(&self.layouts, header, index(data)).map(|at| self.words[at]));
            }
        }
        total
    }

    /// Copies one list and its data, whose lists are still those of the
    /// original.
    fn copy_list(&mut self, object: u64) -> u64 {
        let list = self.take(self.layout(object), 0, 2);
        self.words[index(list) + 1] = self.words[index(object) + 1];
        let old = self.words[index(object) + 2];
        if old != 0 {
            let words = self.size(old) - 1;
            let data = self.take(self.layout(old), self.count(old), words);
            let from = index(old) + 1;
            self.words.copy_within(from..from + words, index(data) + 1);
            self.words[index(list) + 2] = data;
        }
        list
    }

    pub fn deep_clone(&mut self, object: u64) -> u64 {
        if !self.is_list(object) {
            return object;
        }
        let first = self.copy_list(object);
        let mut todo = vec![first];
        while let Some(list) = todo.pop() {
            let data = self.words[index(list) + 2];
            if data == 0 {
                continue;
            }
            let header = self.words[index(data)];
            let inner: Vec<usize> = slots(&self.layouts, header, index(data))
                .filter(|at| self.is_list(self.words[*at]))
                .collect();
            for at in inner {
                self.words[at] = self.copy_list(self.words[at]);
                todo.push(self.words[at]);
            }
        }
        first
    }

    /// Keeps what `roots` reach, moving it and updating every reference, and
    /// leaves room for `need` words. False when what is live and `need` do not
    /// fit in the limit.
    #[must_use]
    pub fn collect<'a>(&mut self, need: usize, roots: impl Iterator<Item = &'a mut u64>) -> bool {
        if need >= self.limit {
            return false;
        }
        // Everything may survive; the space is trimmed afterwards. Room for the
        // largest it can end up, so that trimming never copies again: pages
        // nothing writes are not given by the system. Under a limit, only what
        // the copy itself can fill.
        let room = ((self.next + need) * 2)
            .max(SMALLEST)
            .min(self.limit.max(self.next + need));
        let mut to = vec![0; room];
        let mut free = 1;
        for root in roots.filter(|r| **r != 0) {
            *root = forward(&mut self.words, &self.layouts, &mut to, &mut free, *root);
        }
        let mut scan = 1;
        while scan < free {
            let header = to[scan];
            for at in slots(&self.layouts, header, scan) {
                if to[at] != 0 {
                    let object = to[at];
                    to[at] = forward(&mut self.words, &self.layouts, &mut to, &mut free, object);
                }
            }
            scan += size_of(&self.layouts, header);
        }
        // A handle that was not moved is one nothing refers to.
        self.handles.retain_mut(|(object, _)| {
            let header = self.words[index(*object)];
            *object = header & !MOVED;
            header & MOVED != 0
        });
        self.collected = true;
        // A heap that is all but full would be copied at nearly every
        // allocation: the last sixteenth is not given out.
        let fits = free + need <= self.limit - self.limit / 16;
        // Under stress, no slack: a stale reference lands outside.
        let size = if self.stress {
            free + need
        } else {
            ((free + need) * 2).max(SMALLEST).min(self.limit).max(free)
        };
        to.resize(size, 0);
        self.words = to;
        self.next = free;
        fits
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
            Shape::File | Shape::Directory => {
                let paths = &self.paths[usize::from(matches!(shape, Shape::Directory))];
                if let Some(path) = paths.get(index(self.number(words[0]))) {
                    out.push_str(path);
                }
            }
            Shape::Handle(name) => out.push_str(name),
            Shape::Behind(inner) => {
                let words = self.lent(inner, words);
                self.write(shapes, out, inner, &words, depth);
            }
            Shape::Held(inner) => {
                if words[0] == 0 {
                    out.push_str("void");
                } else {
                    self.write(shapes, out, inner, &words[1..], depth);
                }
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
        assert!(heap.collect(0, std::iter::once(&mut list)));
        // The list, its data and the leaf: 3 + 9 + 3 words after word 0.
        assert_eq!(heap.next, 16);
        let leaf = heap.get(list, 0, 0);
        assert_eq!(heap.words[index(leaf) + 2], 7);
    }

    #[test]
    fn a_header_holds_any_count_and_still_tells_it_has_not_moved() {
        for count in [0, 1 << 31, 1 << 32, (1 << 39) - 1] {
            let word = header(5, count);
            assert_eq!(
                (layout_of(word), count_of(word), word & MOVED),
                (5, count, 0)
            );
        }
    }
}
