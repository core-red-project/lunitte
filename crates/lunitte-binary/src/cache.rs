//! Lazy cached reader with snapshot consistency enforcement for `inspect`.

use crate::view::ByteView;
use lunitte_core::{
    BoundsError, ByteCount, HostAdapter, IoError, Length, LunitteError, Offset, ResourceId,
    ResourceStat,
};
use std::collections::BTreeMap;

/// Size of one cached region.
pub const PAGE_SIZE: u64 = 64 * 1024;
const MAX_PAGES: usize = 16;

/// Read-only cached session over a host resource.
///
/// Guarantees:
/// - Reads are performed on demand through a bounded page cache.
/// - Snapshot consistency (`ResourceStat`) is checked whenever the resource is
///   read again; a concurrent modification aborts with
///   `IoError::ConcurrentModification`. Cached pages are what it held before.
#[derive(Debug)]
pub struct BinarySession {
    id: ResourceId,
    initial_stat: ResourceStat,
    pages: BTreeMap<u64, Vec<u8>>,
    /// Where offset 0 of a read is in the resource.
    base: u64,
    /// Holds reads that straddle two pages.
    scratch: Vec<u8>,
}

impl BinarySession {
    /// Opens a lazy inspection session for `id` on `host`.
    pub fn new(host: &dyn HostAdapter, id: ResourceId) -> Result<Self, IoError> {
        let initial_stat = host.stat(id)?;
        Ok(Self {
            id,
            initial_stat,
            pages: BTreeMap::new(),
            base: 0,
            scratch: Vec::new(),
        })
    }

    /// The bytes from the base to the end of the snapshot.
    #[must_use]
    pub const fn size(&self) -> ByteCount {
        ByteCount(self.initial_stat.size.0.saturating_sub(self.base))
    }

    /// Makes offsets count from `base`. The pages read so far are kept.
    pub const fn set_base(&mut self, base: u64) {
        self.base = base;
    }

    /// Fails if the resource changed since the session started.
    pub fn ensure_unchanged(&self, host: &dyn HostAdapter) -> Result<(), IoError> {
        if host.stat(self.id)? == self.initial_stat {
            Ok(())
        } else {
            Err(IoError::ConcurrentModification)
        }
    }

    /// Fills `buf` directly from the host, without caching: for large reads.
    pub fn read_into(
        &mut self,
        host: &mut dyn HostAdapter,
        offset: Offset,
        buf: &mut [u8],
    ) -> Result<(), LunitteError> {
        self.ensure_unchanged(host)?;
        let at = Offset(self.base.saturating_add(offset.0));
        fill(host, self.id, at, buf)?;
        Ok(())
    }

    /// Reads `len` bytes starting at `offset`.
    pub fn read_view(
        &mut self,
        host: &mut dyn HostAdapter,
        offset: Offset,
        len: Length,
    ) -> Result<ByteView<'_>, LunitteError> {
        let out_of_range = BoundsError {
            offset,
            requested: len,
            available: self.size(),
        };
        let size = self.initial_stat.size.0;
        match offset.checked_add(len) {
            Some(end) if end.0 <= self.size().0 => {}
            _ => return Err(out_of_range.into()),
        }
        let byte_len = usize::try_from(len.0).map_err(|_| out_of_range)?;
        let offset = Offset(self.base + offset.0);

        let page = offset.0 / PAGE_SIZE;
        let start = offset.0 % PAGE_SIZE;
        if len.0 == 0 {
            return Ok(ByteView::new(&[]));
        }
        if start + len.0 > PAGE_SIZE {
            self.ensure_unchanged(host)?;
            self.scratch.resize(byte_len, 0);
            fill(host, self.id, offset, &mut self.scratch)?;
            return Ok(ByteView::new(&self.scratch));
        }

        // A page already read is what the file held then, so only going back to
        // the file asks whether it changed. A caller asks again when it is done.
        if !self.pages.contains_key(&page) {
            self.ensure_unchanged(host)?;
            // Parsing is mostly sequential, so the lowest page is the stalest.
            if self.pages.len() >= MAX_PAGES {
                self.pages.pop_first();
            }
            let base = page * PAGE_SIZE;
            let page_len = usize::try_from(PAGE_SIZE.min(size - base)).map_err(|_| out_of_range)?;
            let mut buf = vec![0_u8; page_len];
            fill(host, self.id, Offset(base), &mut buf)?;
            self.pages.insert(page, buf);
        }
        let start = usize::try_from(start).map_err(|_| out_of_range)?;
        let cached = self
            .pages
            .get(&page)
            .and_then(|p| p.get(start..start + byte_len))
            .ok_or(IoError::UnexpectedEof)?;
        Ok(ByteView::new(cached))
    }
}

fn fill(
    host: &mut dyn HostAdapter,
    id: ResourceId,
    offset: Offset,
    buf: &mut [u8],
) -> Result<(), IoError> {
    if host.read_at(id, offset, buf)?.0 < buf.len() as u64 {
        return Err(IoError::UnexpectedEof);
    }
    Ok(())
}
