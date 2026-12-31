//! Copying: the collector and deep clones.

use super::{Heap, Layout, MOVED, SMALLEST, index, size_of, slots};

/// Where `object` is in `to`, copying it there the first time.
pub(super) fn forward(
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

impl Heap {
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
    pub(super) fn copy_list(&mut self, object: u64) -> u64 {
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

    /// A copy of an object and all it holds.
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
}
