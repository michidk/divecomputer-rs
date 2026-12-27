//! The download contract shared by every protocol family.
//!
//! Each family's `download` takes the fingerprint of the newest dive already
//! stored, a cancellation check and a consumer, and reports why it stopped.

use crate::{Result, error::invalid};
use alloc::format;
use core::{cell::Cell, cell::RefCell, ops::ControlFlow};

/// Why a download returned without an error. The session stays usable for `close`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum DownloadOutcome {
    /// Every new dive was delivered, or the stored fingerprint was reached.
    #[default]
    Complete,
    /// The cancellation check returned `true`.
    Cancelled,
    /// The consumer returned [`ControlFlow::Break`].
    Stopped,
}

/// Feeds dives to the consumer and records why delivery ended.
///
/// Methods take `&self` so a family can hand the cancellation check and the
/// consumer to separate helpers.
pub(crate) struct Delivery<C, F> {
    cancelled: RefCell<C>,
    on_dive: RefCell<F>,
    outcome: Cell<DownloadOutcome>,
}

impl<C: FnMut() -> bool, F> Delivery<C, F> {
    pub(crate) const fn new(cancelled: C, on_dive: F) -> Self {
        Self {
            cancelled: RefCell::new(cancelled),
            on_dive: RefCell::new(on_dive),
            outcome: Cell::new(DownloadOutcome::Complete),
        }
    }

    /// Asks the caller whether to stop; call between I/O operations.
    pub(crate) fn cancelled(&self) -> bool {
        let cancelled = (self.cancelled.borrow_mut())();
        if cancelled {
            self.outcome.set(DownloadOutcome::Cancelled);
        }
        cancelled
    }

    /// Delivers one dive unless the caller cancelled; `Break` ends the download.
    pub(crate) fn push<T>(&self, dive: T) -> ControlFlow<()>
    where
        F: FnMut(T) -> ControlFlow<()>,
    {
        if self.cancelled() {
            return ControlFlow::Break(());
        }
        let flow = (self.on_dive.borrow_mut())(dive);
        if flow.is_break() {
            self.outcome.set(DownloadOutcome::Stopped);
        }
        flow
    }

    pub(crate) fn finish(&self) -> DownloadOutcome {
        self.outcome.get()
    }
}

/// Checks that a stored fingerprint has the family's exact width.
///
/// # Errors
/// Returns a protocol error naming the expected width.
pub(crate) fn fingerprint<const N: usize>(fingerprint: Option<&[u8]>) -> Result<Option<[u8; N]>> {
    fingerprint
        .map(|bytes| {
            bytes
                .try_into()
                .map_err(|_| invalid(format!("fingerprint must contain {N} bytes")))
        })
        .transpose()
}

/// Decodes a fingerprint that is a little-endian `u32` device timestamp.
///
/// # Errors
/// Returns a protocol error unless the fingerprint has four bytes.
pub(crate) fn since(stored: Option<&[u8]>) -> Result<Option<u32>> {
    Ok(fingerprint(stored)?.map(u32::from_le_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn records_complete_stopped_and_cancelled() {
        let mut seen = Vec::new();
        let delivery = Delivery::new(
            || false,
            |dive: u8| {
                seen.push(dive);
                if dive == 2 {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
        );
        assert!(delivery.push(1).is_continue());
        assert_eq!(delivery.finish(), DownloadOutcome::Complete);
        assert!(delivery.push(2).is_break());
        assert_eq!(delivery.finish(), DownloadOutcome::Stopped);
        assert_eq!(seen, [1, 2]);

        let delivery = Delivery::new(|| true, |_: u8| ControlFlow::Continue(()));
        assert!(delivery.push(1).is_break());
        assert_eq!(delivery.finish(), DownloadOutcome::Cancelled);
    }

    #[test]
    fn fingerprints_need_their_exact_width() {
        assert_eq!(since(None), Ok(None));
        assert_eq!(since(Some(&[1, 0, 0, 0])), Ok(Some(1)));
        assert!(since(Some(&[1, 0, 0])).is_err());
        assert_eq!(fingerprint::<2>(Some(&[7, 8])), Ok(Some([7, 8])));
    }
}
