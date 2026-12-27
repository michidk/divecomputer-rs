//! Read-only SCSI sectors over USB Bulk-Only Transport.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/transports/usb-storage-mtp.html#2-usb-mass-storage-bulk-only-transport).
//! The host exclusively claims a verified SCSI-transparent BOT interface and
//! selects its LUN and duplex endpoints. This module never sends disk writes.
use crate::error::invalid;
use crate::transport::bulk_input::BulkInput;
use crate::{
    Error, Result,
    bytes::Reader,
    transport::{BulkTransfer, BulkWrite, MonotonicClock, storage::BlockDevice},
};
use core::time::Duration;
const TIMEOUT: Duration = Duration::from_secs(10);
fn malformed() -> Error {
    invalid("USB mass storage command or capacity")
}

/// A read-only disk with a verified standard READ CAPACITY(10) geometry.
/// Only sectors of 512, 1024, 2048 or 4096 bytes are accepted. Failed or canceled
/// transactions poison the disk; recover the borrowed USB handle and close it.
/// This subset has no automatic BOT reset recovery or REQUEST SENSE retry.
pub struct ScsiDisk<L, C> {
    link: L,
    clock: C,
    input: BulkInput,
    lun: u8,
    tag: u32,
    sector_size: usize,
    sectors: u64,
    ready: bool,
}
impl<L, C> ScsiDisk<L, C> {
    /// Recovers the backend for awaited cleanup, including after an error.
    #[must_use]
    pub fn into_inner(self) -> L {
        self.link
    }
}
impl<L: BulkTransfer + BulkWrite, C: MonotonicClock> ScsiDisk<L, C> {
    /// Reads the capacity of an exclusively claimed disk. LUN must be 0..15;
    /// `packet_size` is the actual USB IN maximum packet size, 1..1024 bytes.
    /// Pass a borrowed link so opening failures still permit awaited USB cleanup.
    ///
    /// # Errors
    /// Rejects invalid parameters, unsupported capacity/sector sizes, failed CSWs,
    /// transfer errors, timeouts and malformed response wrappers.
    pub async fn open(link: L, clock: C, lun: u8, packet_size: usize) -> Result<Self> {
        if lun > 15 {
            return Err(Error::Unsupported("USB mass storage LUN"));
        }
        let mut disk = Self {
            link,
            clock,
            input: BulkInput::new(packet_size)?,
            lun,
            tag: 1,
            sector_size: 0,
            sectors: 0,
            ready: true,
        };
        let capacity = disk.command(&[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8).await?;
        let r = Reader::new(&capacity);
        let last = r.u32_be(0)?;
        if last == u32::MAX {
            return Err(Error::Unsupported("SCSI READ CAPACITY(16) required"));
        }
        disk.sector_size = usize::try_from(r.u32_be(4)?).map_err(|_| malformed())?;
        if !matches!(disk.sector_size, 512 | 1024 | 2048 | 4096) {
            return Err(Error::Unsupported("SCSI logical sector size"));
        }
        disk.sectors = u64::from(last).checked_add(1).ok_or_else(malformed)?;
        Ok(disk)
    }
    async fn command(&mut self, cdb: &[u8], size: usize) -> Result<Vec<u8>> {
        if !self.ready {
            return Err(Error::Transport(
                "USB mass storage transaction failed or interrupted; reconnect".into(),
            ));
        }
        if cdb.is_empty() || cdb.len() > 16 || size > 4096 {
            return Err(malformed());
        }
        let mut cbw = Vec::with_capacity(31);
        cbw.extend([0x55, 0x53, 0x42, 0x43]);
        cbw.extend(self.tag.to_le_bytes());
        cbw.extend(u32::try_from(size).map_err(|_| malformed())?.to_le_bytes());
        cbw.extend([
            0x80,
            self.lun,
            u8::try_from(cdb.len()).map_err(|_| malformed())?,
        ]);
        cbw.extend(cdb);
        cbw.resize(31, 0);
        let deadline = self
            .clock
            .now()?
            .checked_add(TIMEOUT)
            .ok_or_else(malformed)?;
        self.ready = false;
        self.link.write_bulk(&cbw, TIMEOUT).await?;
        let bytes = self
            .input
            .exact(&mut self.link, &self.clock, size, deadline)
            .await?;
        let csw = self
            .input
            .exact(&mut self.link, &self.clock, 13, deadline)
            .await?;
        let r = Reader::new(&csw);
        if r.u32_le(0)? != 0x5342_5355
            || r.u32_le(4)? != self.tag
            || r.u32_le(8)? != 0
            || !self.input.is_empty()
        {
            return Err(malformed());
        }
        match r.u8(12)? {
            0 => {}
            1 => {
                return Err(Error::Rejected {
                    command: *cdb.first().ok_or_else(malformed)?,
                    code: 1,
                });
            }
            2 => {
                return Err(invalid("USB BOT phase error; reset recovery required"));
            }
            _ => return Err(malformed()),
        }
        self.tag = self.tag.checked_add(1).ok_or_else(malformed)?;
        self.ready = true;
        Ok(bytes)
    }
}
impl<L: BulkTransfer + BulkWrite, C: MonotonicClock> BlockDevice for ScsiDisk<L, C> {
    fn sector_size(&self) -> usize {
        self.sector_size
    }
    fn sector_count(&self) -> u64 {
        self.sectors
    }
    async fn read_sector(&mut self, lba: u64) -> Result<Vec<u8>> {
        if lba >= self.sectors {
            return Err(malformed());
        }
        let lba = u32::try_from(lba).map_err(|_| malformed())?;
        let mut command = vec![0x28, 0];
        command.extend(lba.to_be_bytes());
        command.extend([0, 0, 1, 0]);
        self.command(&command, self.sector_size).await
    }
}
#[cfg(test)]
mod tests;
