//! The Lunitte heap: a precise, generational, mark and sweep collector.
//!
//! Objects are reached through handles into a slot table, never pointers, so
//! the collector needs no `unsafe`. Precision comes from [`Trace`], and the
//! write barrier is [`Heap::get_mut`]: no store can bypass it.

/// Bytes allocated between collections of the young generation.
const NURSERY: usize = 4 * 1024 * 1024;
/// Allocations between collections, for objects whose size is underestimated.
const NURSERY_OBJECTS: usize = 64 * 1024;
/// The old generation is not collected below this size.
const MIN_MAJOR: usize = 32 * 1024 * 1024;
/// Collections a young object survives before it is old.
const PROMOTE: u8 = 2;
const OLD: u8 = u8::MAX;

/// What the heap needs to know about the objects it holds.
pub trait Trace {
    /// Calls `visit` on every handle stored directly in `self`.
    fn trace(&self, visit: &mut dyn FnMut(Gc));
    /// Approximate bytes held, for deciding when to collect.
    fn size(&self) -> usize;
}

/// Handle to a heap object. The epoch detects use of a collected object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Gc {
    index: u32,
    epoch: u32,
}

#[derive(Debug)]
struct Slot<T> {
    object: Option<T>,
    epoch: u32,
    /// Collections survived, or `OLD`.
    age: u8,
    marked: bool,
    /// Old and possibly pointing at young objects.
    remembered: bool,
}

/// Counters, for tests and tuning.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub minor: u64,
    pub major: u64,
    pub freed: u64,
}

#[derive(Debug)]
pub struct Heap<T> {
    slots: Vec<Slot<T>>,
    free: Vec<u32>,
    young: Vec<u32>,
    remembered: Vec<u32>,
    /// Since the last collection.
    allocated: usize,
    allocations: usize,
    old_bytes: usize,
    major_at: usize,
    stress: bool,
    stats: Stats,
}

impl<T: Trace> Default for Heap<T> {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            young: Vec::new(),
            remembered: Vec::new(),
            allocated: 0,
            allocations: 0,
            old_bytes: 0,
            major_at: MIN_MAJOR,
            stress: false,
            stats: Stats::default(),
        }
    }
}

impl<T: Trace> Heap<T> {
    /// Collects at every opportunity, to expose missing roots in tests.
    pub fn stress(&mut self) {
        self.stress = true;
    }

    #[must_use]
    pub fn is_stressed(&self) -> bool {
        self.stress
    }

    /// Never collects: the caller does that at a point where all roots are known.
    pub fn alloc(&mut self, object: T) -> Gc {
        self.allocated = self.allocated.saturating_add(object.size());
        self.allocations += 1;
        let index = self.free.pop().unwrap_or_else(|| {
            self.slots.push(Slot {
                object: None,
                epoch: 0,
                age: 0,
                marked: false,
                remembered: false,
            });
            u32::try_from(self.slots.len() - 1).unwrap_or(u32::MAX)
        });
        let slot = &mut self.slots[index as usize];
        slot.object = Some(object);
        slot.age = 0;
        self.young.push(index);
        Gc {
            index,
            epoch: slot.epoch,
        }
    }

    /// Counts bytes attached to an object after it was allocated.
    pub fn charge(&mut self, bytes: usize) {
        self.allocated = self.allocated.saturating_add(bytes);
    }

    #[must_use]
    pub fn get(&self, handle: Gc) -> Option<&T> {
        let slot = self.slots.get(handle.index as usize)?;
        slot.object.as_ref().filter(|_| slot.epoch == handle.epoch)
    }

    /// The write barrier: an old object that changes is scanned again.
    pub fn get_mut(&mut self, handle: Gc) -> Option<&mut T> {
        let slot = self.slots.get_mut(handle.index as usize)?;
        if slot.epoch != handle.epoch {
            return None;
        }
        if slot.age == OLD && !slot.remembered {
            slot.remembered = true;
            self.remembered.push(handle.index);
        }
        slot.object.as_mut()
    }

    #[must_use]
    #[inline]
    pub fn should_collect(&self) -> bool {
        self.stress || self.allocated >= NURSERY || self.allocations >= NURSERY_OBJECTS
    }

    #[must_use]
    pub fn live(&self) -> usize {
        self.slots.len() - self.free.len()
    }

    #[must_use]
    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// Frees what `roots` cannot reach: the young generation, or everything
    /// when the old one has grown enough.
    pub fn collect(&mut self, roots: impl Iterator<Item = Gc>) {
        let cycle = self.stats.minor + self.stats.major;
        if self.old_bytes >= self.major_at || (self.stress && cycle % 5 == 4) {
            self.major(roots);
        } else {
            self.minor(roots);
        }
        self.allocated = 0;
        self.allocations = 0;
    }

    fn mark(&mut self, mut pending: Vec<u32>, young_only: bool) {
        while let Some(index) = pending.pop() {
            let slot = &mut self.slots[index as usize];
            if slot.marked || (young_only && slot.age == OLD) {
                continue;
            }
            slot.marked = true;
            if let Some(object) = &slot.object {
                object.trace(&mut |child| pending.push(child.index));
            }
        }
    }

    fn release(&mut self, index: u32) {
        let slot = &mut self.slots[index as usize];
        slot.object = None;
        slot.remembered = false;
        slot.epoch = slot.epoch.wrapping_add(1);
        self.free.push(index);
        self.stats.freed += 1;
    }

    fn has_young_child(&self, index: u32) -> bool {
        let mut found = false;
        if let Some(object) = &self.slots[index as usize].object {
            object.trace(&mut |child| found |= self.slots[child.index as usize].age != OLD);
        }
        found
    }

    fn minor(&mut self, roots: impl Iterator<Item = Gc>) {
        self.stats.minor += 1;
        let mut pending: Vec<u32> = roots.map(|r| r.index).collect();
        for &index in &self.remembered {
            if let Some(object) = &self.slots[index as usize].object {
                object.trace(&mut |child| pending.push(child.index));
            }
        }
        self.mark(pending, true);

        for index in std::mem::take(&mut self.young) {
            let slot = &mut self.slots[index as usize];
            if !std::mem::take(&mut slot.marked) {
                self.release(index);
                continue;
            }
            slot.age += 1;
            if slot.age < PROMOTE {
                self.young.push(index);
            } else {
                slot.age = OLD;
                slot.remembered = true;
                self.old_bytes += slot.object.as_ref().map_or(0, Trace::size);
                self.remembered.push(index);
            }
        }
        for index in std::mem::take(&mut self.remembered) {
            if self.has_young_child(index) {
                self.remembered.push(index);
            } else {
                self.slots[index as usize].remembered = false;
            }
        }
    }

    fn major(&mut self, roots: impl Iterator<Item = Gc>) {
        self.stats.major += 1;
        self.mark(roots.map(|r| r.index).collect(), false);
        self.young.clear();
        self.remembered.clear();
        self.old_bytes = 0;
        for index in 0..u32::try_from(self.slots.len()).unwrap_or(u32::MAX) {
            let slot = &mut self.slots[index as usize];
            if slot.object.is_none() {
                continue;
            }
            if std::mem::take(&mut slot.marked) {
                slot.age = OLD;
                slot.remembered = false;
                self.old_bytes += slot.object.as_ref().map_or(0, Trace::size);
            } else {
                self.release(index);
            }
        }
        self.major_at = self.old_bytes.saturating_mul(2).max(MIN_MAJOR);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Node(Vec<Gc>);

    impl Trace for Node {
        fn trace(&self, visit: &mut dyn FnMut(Gc)) {
            self.0.iter().copied().for_each(visit);
        }
        fn size(&self) -> usize {
            size_of::<Self>() + self.0.len() * size_of::<Gc>()
        }
    }

    #[test]
    fn frees_the_unreachable_and_keeps_the_rest() {
        let mut heap = Heap::default();
        let leaf = heap.alloc(Node::default());
        let root = heap.alloc(Node(vec![leaf]));
        let lost = heap.alloc(Node::default());
        heap.collect([root].into_iter());
        assert!(heap.get(root).is_some() && heap.get(leaf).is_some());
        assert!(heap.get(lost).is_none());
        assert_eq!(heap.live(), 2);
    }

    #[test]
    fn a_stale_handle_never_reaches_the_new_object() {
        let mut heap = Heap::default();
        let old = heap.alloc(Node::default());
        heap.collect(std::iter::empty());
        let new = heap.alloc(Node::default());
        assert_eq!(old.index, new.index);
        assert!(heap.get(old).is_none() && heap.get(new).is_some());
    }

    #[test]
    fn the_write_barrier_keeps_young_objects_reached_from_old_ones() {
        let mut heap = Heap::default();
        let root = heap.alloc(Node::default());
        for _ in 0..PROMOTE {
            heap.collect([root].into_iter());
        }
        let young = heap.alloc(Node::default());
        heap.get_mut(root).into_iter().for_each(|n| n.0.push(young));
        // Only the old object refers to it.
        for _ in 0..4 {
            heap.collect([root].into_iter());
        }
        assert!(heap.get(young).is_some());
        assert_eq!(heap.stats().major, 0);
    }

    #[test]
    fn a_major_collection_frees_old_cycles() {
        let mut heap = Heap::default();
        let a = heap.alloc(Node::default());
        let b = heap.alloc(Node(vec![a]));
        heap.get_mut(a).into_iter().for_each(|n| n.0.push(b));
        for _ in 0..PROMOTE {
            heap.collect([a].into_iter());
        }
        heap.collect(std::iter::empty());
        assert_eq!(heap.live(), 2, "a minor collection leaves old objects");
        heap.major(std::iter::empty());
        assert_eq!(heap.live(), 0);
    }

    #[test]
    fn repeated_collections_keep_memory_bounded() {
        let mut heap = Heap::default();
        for _ in 0..1_000_000 {
            heap.alloc(Node::default());
            if heap.should_collect() {
                heap.collect(std::iter::empty());
            }
        }
        assert!(heap.slots.len() <= NURSERY_OBJECTS + 1);
    }
}
