//! Read-only standard PTP/MTP file access over a selected duplex USB interface.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/transports/usb-storage-mtp.html#5-mtp).
//! The host verifies the still-image interface and endpoints, owns cleanup, and
//! must provide reusable bulk reads. Interrupted transactions require reconnecting.
use core::time::Duration;
use divecomputer_core::{
    Error, Result,
    bytes::Reader,
    transport::{
        BulkTransfer, BulkWrite, MonotonicClock,
        storage::{DirectoryEntry, EntryKind, FileStore, is_component},
    },
};
use std::collections::BTreeSet;

// Read-only operations from transport specification section 5.
const OPEN_SESSION: u16 = 0x1002;
const CLOSE_SESSION: u16 = 0x1003;
const STORAGE_IDS: u16 = 0x1004;
const OBJECT_HANDLES: u16 = 0x1007;
const OBJECT_INFO: u16 = 0x1008;
const GET_OBJECT: u16 = 0x1009;
const SUCCESS: u16 = 0x2001;
const TIMEOUT: Duration = Duration::from_secs(10);
const ROOT: u32 = u32::MAX;
fn invalid() -> Error {
    Error::Protocol("MTP container, metadata or directory mismatch".into())
}

pub use divecomputer_core::transport::storage::mtp::ObjectInfo;

/// A read-only `FileStore` rooted at one explicitly selected MTP storage.
/// Each directory and identifier array is limited to `max_entries`. Paths have
/// at most 32 components. No outbound file writes or deletes are implemented.
pub struct Mtp<L, C> {
    link: L,
    clock: C,
    packet_size: usize,
    pending: Vec<u8>,
    offset: usize,
    transaction: u32,
    storage: u32,
    max_entries: usize,
    ready: bool,
}
impl<L, C> Mtp<L, C> {
    /// Returns the USB backend for awaited cleanup, also after transaction failure.
    #[must_use]
    pub fn into_inner(self) -> L {
        self.link
    }
    /// Returns the selected storage identifier.
    #[must_use]
    pub const fn storage_id(&self) -> u32 {
        self.storage
    }
}
impl<L: BulkTransfer + BulkWrite, C: MonotonicClock> Mtp<L, C> {
    /// Opens a nonzero session and selects a storage. `None` requires exactly one
    /// advertised storage. USB IN packet size must be 1..1024; `max_entries` must
    /// be 1..65536. The caller must exclusively own the interface/session.
    /// Pass a borrowed backend so the host can await USB cleanup if opening
    /// fails or is canceled before returning a session.
    ///
    /// # Errors
    /// Rejects invalid limits before I/O, ambiguous/missing storage, malformed
    /// replies, non-success response codes, timeouts and backend failures.
    pub async fn open(
        link: L,
        clock: C,
        packet_size: usize,
        session: u32,
        storage: Option<u32>,
        max_entries: usize,
    ) -> Result<Self> {
        if !(1..=1024).contains(&packet_size) || !(1..=65536).contains(&max_entries) || session == 0
        {
            return Err(Error::Unsupported("MTP packet, session or directory limit"));
        }
        let mut this = Self {
            link,
            clock,
            packet_size,
            pending: Vec::new(),
            offset: 0,
            transaction: 0,
            storage: 0,
            max_entries,
            ready: true,
        };
        this.command(OPEN_SESSION, &[session], None).await?;
        let limit = max_entries
            .checked_mul(4)
            .and_then(|n| n.checked_add(4))
            .ok_or_else(invalid)?;
        let data = this.command(STORAGE_IDS, &[], Some(limit)).await?;
        let ids = identifiers(&data, max_entries)?;
        this.storage = match storage {
            Some(id) if ids.contains(&id) => id,
            None if ids.len() == 1 => *ids.first().ok_or_else(invalid)?,
            _ => return Err(Error::Unsupported("select one advertised MTP storage")),
        };
        Ok(this)
    }
    /// Closes a healthy session. On failure or cancellation, recover the underlying
    /// backend with `into_inner` and close it instead of reusing this session.
    ///
    /// # Errors
    /// Returns transaction, timeout or backend errors. Closing twice is rejected.
    pub async fn close(&mut self) -> Result<()> {
        self.command(CLOSE_SESSION, &[], None).await?;
        self.ready = false;
        Ok(())
    }
    async fn exact(&mut self, count: usize, deadline: Duration) -> Result<Vec<u8>> {
        let mut data = Vec::with_capacity(count);
        let mut empty = 0u8;
        while data.len() < count {
            let wait = deadline.saturating_sub(self.clock.now()?);
            if wait.is_zero() {
                return Err(Error::Timeout);
            }
            let tail = self.pending.get(self.offset..).ok_or_else(invalid)?;
            if tail.is_empty() {
                self.pending = vec![0; self.packet_size];
                let size = self.link.read_bulk(&mut self.pending, wait).await?;
                if size > self.pending.len() {
                    return Err(invalid());
                }
                self.pending.truncate(size);
                self.offset = 0;
                if size == 0 {
                    empty = empty.checked_add(1).ok_or_else(invalid)?;
                    if empty > 32 {
                        return Err(invalid());
                    }
                }
                continue;
            }
            let size = tail.len().min(count.saturating_sub(data.len()));
            data.extend_from_slice(tail.get(..size).ok_or_else(invalid)?);
            self.offset = self.offset.checked_add(size).ok_or_else(invalid)?;
        }
        Ok(data)
    }
    async fn container(
        &mut self,
        maximum: usize,
        deadline: Duration,
    ) -> Result<(u16, u16, Vec<u8>)> {
        let header = self.exact(12, deadline).await?;
        let r = Reader::new(&header);
        let total = usize::try_from(r.u32_le(0)?).map_err(|_| invalid())?;
        let size = total.checked_sub(12).ok_or_else(invalid)?;
        if size > maximum || r.u32_le(8)? != self.transaction {
            return Err(invalid());
        }
        Ok((
            r.u16_le(4)?,
            r.u16_le(6)?,
            self.exact(size, deadline).await?,
        ))
    }
    async fn command(
        &mut self,
        code: u16,
        parameters: &[u32],
        limit: Option<usize>,
    ) -> Result<Vec<u8>> {
        if !self.ready {
            return Err(Error::Transport(
                "MTP transaction failed or interrupted; reconnect".into(),
            ));
        }
        if parameters.len() > 5 {
            return Err(invalid());
        }
        let length = 12usize
            .checked_add(parameters.len().checked_mul(4).ok_or_else(invalid)?)
            .ok_or_else(invalid)?;
        let mut command = u32::try_from(length)
            .map_err(|_| invalid())?
            .to_le_bytes()
            .to_vec();
        command.extend(1u16.to_le_bytes());
        command.extend(code.to_le_bytes());
        command.extend(self.transaction.to_le_bytes());
        for p in parameters {
            command.extend(p.to_le_bytes());
        }
        let deadline = self.clock.now()?.checked_add(TIMEOUT).ok_or_else(invalid)?;
        self.ready = false;
        self.link.write_bulk(&command, TIMEOUT).await?;
        let (kind, response, mut data) =
            self.container(limit.unwrap_or(0).max(20), deadline).await?;
        if kind == 2 {
            if limit.is_none_or(|n| data.len() > n) || response != code {
                return Err(invalid());
            }
            let (kind, status, parameters) = self.container(20, deadline).await?;
            if kind != 3 || status != SUCCESS || !parameters.is_empty() {
                return Err(invalid());
            }
        } else if kind == 3 && response == SUCCESS && data.is_empty() && limit.is_none() {
            data.clear();
        } else {
            return Err(Error::Protocol(format!(
                "MTP operation {code:04x}: response {response:04x}"
            )));
        }
        if self.offset != self.pending.len() {
            return Err(invalid());
        }
        self.transaction = self.transaction.checked_add(1).ok_or_else(invalid)?;
        self.ready = true;
        Ok(data)
    }
    async fn children(&mut self, parent: u32) -> Result<Vec<(u32, ObjectInfo)>> {
        let limit = self
            .max_entries
            .checked_mul(4)
            .and_then(|n| n.checked_add(4))
            .ok_or_else(invalid)?;
        let data = self
            .command(OBJECT_HANDLES, &[self.storage, 0, parent], Some(limit))
            .await?;
        let handles = identifiers(&data, self.max_entries)?;
        let mut result = Vec::new();
        let mut names = BTreeSet::new();
        for handle in handles {
            if handle == 0 || handle == ROOT {
                return Err(invalid());
            }
            let bytes = self.command(OBJECT_INFO, &[handle], Some(4096)).await?;
            let info = ObjectInfo::decode(&bytes)?;
            let expected_parent = if parent == ROOT { 0 } else { parent };
            if info.storage != self.storage
                || info.parent != expected_parent
                || !names.insert(info.name.to_ascii_lowercase())
            {
                return Err(invalid());
            }
            result.push((handle, info));
        }
        Ok(result)
    }
    async fn resolve(&mut self, path: &str) -> Result<(u32, Option<ObjectInfo>)> {
        if path.is_empty() {
            return Ok((ROOT, None));
        }
        let components: Vec<_> = path.split('/').collect();
        if components.len() > 32 || components.iter().any(|p| !is_component(p)) {
            return Err(invalid());
        }
        let mut parent = ROOT;
        let mut previous = None;
        for component in components {
            if previous
                .as_ref()
                .is_some_and(|info: &ObjectInfo| info.kind != EntryKind::Directory)
            {
                return Err(invalid());
            }
            let (handle, info) = self
                .children(parent)
                .await?
                .into_iter()
                .find(|(_, info)| info.name.eq_ignore_ascii_case(component))
                .ok_or_else(invalid)?;
            parent = handle;
            previous = Some(info);
        }
        Ok((parent, previous))
    }
}
impl<L: BulkTransfer + BulkWrite, C: MonotonicClock> FileStore for Mtp<L, C> {
    async fn list(&mut self, path: &str) -> Result<Vec<DirectoryEntry>> {
        let (parent, info) = self.resolve(path).await?;
        if info.is_some_and(|i| i.kind != EntryKind::Directory) {
            return Err(invalid());
        }
        Ok(self
            .children(parent)
            .await?
            .into_iter()
            .map(|(_, i)| DirectoryEntry::new(i.name, i.kind))
            .collect())
    }
    async fn read(&mut self, path: &str, limit: usize) -> Result<Vec<u8>> {
        let (handle, info) = self.resolve(path).await?;
        let info = info.ok_or_else(invalid)?;
        let size = usize::try_from(info.size).map_err(|_| invalid())?;
        if info.kind != EntryKind::File || size > limit {
            return Err(invalid());
        }
        let data = self.command(GET_OBJECT, &[handle], Some(size)).await?;
        if data.len() != size {
            return Err(invalid());
        }
        Ok(data)
    }
}
fn identifiers(data: &[u8], limit: usize) -> Result<Vec<u32>> {
    let r = Reader::new(data);
    let count = usize::try_from(r.u32_le(0)?).map_err(|_| invalid())?;
    let length = count
        .checked_mul(4)
        .and_then(|n| n.checked_add(4))
        .ok_or_else(invalid)?;
    if count > limit || length != data.len() {
        return Err(invalid());
    }
    let mut seen = BTreeSet::new();
    for item in data.get(4..).ok_or_else(invalid)?.chunks_exact(4) {
        if !seen.insert(Reader::new(item).u32_le(0)?) {
            return Err(invalid());
        }
    }
    Ok(seen.into_iter().collect())
}
#[cfg(test)]
mod tests;
