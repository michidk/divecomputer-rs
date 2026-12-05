//! UART role selection and bounded notification reads shared by native BLE backends.
use core::time::Duration;
use divecomputer_core::{Error, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::mpsc;
/// GATT write policy for a selected UART carriage.
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub enum BleWriteMode {
    /// Prefer acknowledged writes; allow unacknowledged writes when that is all the characteristic supports.
    #[default]
    PreferResponse,
    /// Require writes without response, for protocols that specify this behavior.
    WithoutResponse,
}
#[derive(Clone, Debug)]
pub(super) struct Characteristic {
    pub(super) path: String,
    pub(super) flags: Vec<String>,
}
impl Characteristic {
    fn has(&self, flag: &str) -> bool {
        self.flags.iter().any(|item| item == flag)
    }
}
pub(super) struct Roles {
    pub(super) write: String,
    pub(super) notify: String,
    pub(super) command: bool,
}
pub(super) async fn receive_packet(
    incoming: &mut mpsc::Receiver<Vec<u8>>,
    overflow: &AtomicBool,
    timeout: Duration,
) -> Result<Vec<u8>> {
    if overflow.load(Ordering::Acquire) {
        return Err(Error::Transport("BLE notification queue failed".into()));
    }
    let packet = tokio::time::timeout(timeout, incoming.recv())
        .await
        .map_err(|_| Error::Timeout)?;
    if overflow.load(Ordering::Acquire) {
        return Err(Error::Transport("BLE notification queue failed".into()));
    }
    packet.ok_or(Error::Disconnected)
}
pub(super) fn select_roles(
    characteristics: &[Characteristic],
    mode: BleWriteMode,
) -> Result<Option<Roles>> {
    let writers: Vec<_> = characteristics
        .iter()
        .filter(|value| match mode {
            BleWriteMode::PreferResponse => {
                value.has("write") || value.has("write-without-response")
            }
            BleWriteMode::WithoutResponse => value.has("write-without-response"),
        })
        .collect();
    let readers: Vec<_> = characteristics
        .iter()
        .filter(|value| value.has("notify") || value.has("indicate"))
        .collect();
    if writers.is_empty() || readers.is_empty() {
        return Ok(None);
    }
    if writers.len() != 1 || readers.len() != 1 {
        return Err(Error::Unsupported("BLE characteristic roles are ambiguous"));
    }
    let write = writers.first().ok_or(Error::Disconnected)?;
    let notify = readers.first().ok_or(Error::Disconnected)?;
    Ok(Some(Roles {
        write: write.path.clone(),
        notify: notify.path.clone(),
        command: matches!(mode, BleWriteMode::WithoutResponse) || !write.has("write"),
    }))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use core::future::Future;
    fn characteristic(path: &str, flags: &[&str]) -> Characteristic {
        Characteristic {
            path: path.into(),
            flags: flags.iter().map(|value| (*value).into()).collect(),
        }
    }
    #[test]
    fn uart_roles_prefer_acknowledged_writes_and_allow_one_shared_characteristic() {
        let values = [
            characteristic("/write", &["write", "write-without-response"]),
            characteristic("/notify", &["notify"]),
        ];
        let roles = select_roles(&values, BleWriteMode::PreferResponse)
            .ok()
            .flatten();
        assert!(roles.as_ref().is_some_and(|roles| !roles.command
            && roles.write == "/write"
            && roles.notify == "/notify"));
        assert!(
            select_roles(&values, BleWriteMode::WithoutResponse)
                .ok()
                .flatten()
                .is_some_and(|roles| roles.command)
        );
        let values = [characteristic(
            "/shared",
            &["write-without-response", "indicate"],
        )];
        assert!(
            select_roles(&values, BleWriteMode::PreferResponse)
                .ok()
                .flatten()
                .is_some_and(|roles| roles.command && roles.write == roles.notify)
        );
    }
    #[test]
    fn missing_and_ambiguous_roles_never_choose_the_first_characteristic() {
        assert!(
            select_roles(&[], BleWriteMode::PreferResponse)
                .ok()
                .flatten()
                .is_none()
        );
        let values = [
            characteristic("/one", &["write", "notify"]),
            characteristic("/two", &["write"]),
        ];
        assert!(select_roles(&values, BleWriteMode::PreferResponse).is_err());
        assert!(
            select_roles(&values, BleWriteMode::WithoutResponse)
                .ok()
                .flatten()
                .is_none()
        );
        let values = [
            characteristic("/one", &["write", "notify"]),
            characteristic("/two", &["indicate"]),
        ];
        assert!(select_roles(&values, BleWriteMode::PreferResponse).is_err());
    }
    #[test]
    fn notification_receive_cancellation_retains_packet_boundaries() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (sender, mut receiver) = mpsc::channel(2);
            let failed = AtomicBool::new(false);
            {
                let mut future = core::pin::pin!(receive_packet(
                    &mut receiver,
                    &failed,
                    Duration::from_secs(1)
                ));
                assert!(
                    future
                        .as_mut()
                        .poll(&mut core::task::Context::from_waker(
                            core::task::Waker::noop()
                        ))
                        .is_pending()
                );
            }
            assert!(sender.try_send(vec![1, 2, 3]).is_ok());
            assert_eq!(
                receive_packet(&mut receiver, &failed, Duration::ZERO)
                    .await
                    .ok(),
                Some(vec![1, 2, 3])
            );
            assert!(matches!(
                receive_packet(&mut receiver, &failed, Duration::ZERO).await,
                Err(Error::Timeout)
            ));
            failed.store(true, Ordering::Release);
            assert!(matches!(
                receive_packet(&mut receiver, &failed, Duration::ZERO).await,
                Err(Error::Transport(_))
            ));
            failed.store(false, Ordering::Release);
            drop(sender);
            assert!(matches!(
                receive_packet(&mut receiver, &failed, Duration::ZERO).await,
                Err(Error::Disconnected)
            ));
        });
    }
}
