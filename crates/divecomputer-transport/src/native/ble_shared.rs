//! UART role selection and bounded notification reads shared by native BLE backends.
use core::time::Duration;
use divecomputer_core::{Error, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::mpsc;
/// Exact UART service and characteristic UUIDs from a device's documented carriage.
/// Unlike property discovery, this can select a UART in a service with other writers.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct BleUartCharacteristics {
    /// Service containing both selected characteristics.
    pub service: uuid::Uuid,
    /// Host-to-device write characteristic.
    pub write: uuid::Uuid,
    /// Device-to-host notification or indication characteristic.
    pub notify: uuid::Uuid,
}
impl BleUartCharacteristics {
    /// Selects exact UUIDs. Connection validates their service membership and properties.
    #[must_use]
    pub const fn new(service: uuid::Uuid, write: uuid::Uuid, notify: uuid::Uuid) -> Self {
        Self {
            service,
            write,
            notify,
        }
    }
}
/// One exact GATT channel in an ordered multi-channel connection.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct BleChannelConfig {
    /// Exact service and characteristic UUIDs.
    pub endpoints: BleUartCharacteristics,
    /// Required write policy.
    pub mode: BleWriteMode,
    /// Host-selected maximum write payload in bytes, from 1 through 512.
    pub write_limit: usize,
}
impl BleChannelConfig {
    /// Describes a channel. Connection validates capacity and characteristic properties.
    #[must_use]
    pub const fn new(
        endpoints: BleUartCharacteristics,
        mode: BleWriteMode,
        write_limit: usize,
    ) -> Self {
        Self {
            endpoints,
            mode,
            write_limit,
        }
    }
    pub(super) fn validate(self) -> Result<()> {
        if !(1..=512).contains(&self.write_limit) {
            return Err(Error::Unsupported(
                "BLE write limit must be between 1 and 512",
            ));
        }
        Ok(())
    }
}
/// GATT write policy for a selected UART carriage.
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub enum BleWriteMode {
    /// Prefer acknowledged writes; allow unacknowledged writes when that is all the characteristic supports.
    #[default]
    PreferResponse,
    /// Require acknowledged writes, for credit/control channels that forbid commands.
    RequireResponse,
    /// Require writes without response, for protocols that specify this behavior.
    WithoutResponse,
}
#[derive(Clone, Debug)]
pub(super) struct Characteristic {
    pub(super) uuid: Option<uuid::Uuid>,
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
    pub(super) without_response: bool,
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
/// Ordered notifications from a single OS stream, collected before subscriptions.
pub(super) struct NotificationInbox {
    incoming: mpsc::Receiver<Vec<u8>>,
    overflow: std::sync::Arc<AtomicBool>,
    listener: tokio::task::JoinHandle<()>,
}
impl NotificationInbox {
    pub(super) fn collect(
        stream: impl futures_util::Stream<Item = Result<Vec<u8>>> + Send + 'static,
    ) -> Self {
        use futures_util::StreamExt;
        let (sender, incoming) = mpsc::channel(256);
        let overflow = std::sync::Arc::new(AtomicBool::new(false));
        let failed = std::sync::Arc::clone(&overflow);
        let listener = tokio::spawn(async move {
            let mut stream = core::pin::pin!(stream);
            while let Some(packet) = stream.next().await {
                let Ok(packet) = packet else {
                    failed.store(true, Ordering::Release);
                    break;
                };
                if packet.is_empty() || packet.len() > 65536 || sender.try_send(packet).is_err() {
                    failed.store(true, Ordering::Release);
                    break;
                }
            }
        });
        Self {
            incoming,
            overflow,
            listener,
        }
    }
    pub(super) fn ready(&self) -> Result<()> {
        if self.overflow.load(Ordering::Acquire) {
            return Err(Error::Transport(
                "BLE merged notification queue failed".into(),
            ));
        }
        Ok(())
    }
    pub(super) async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        receive_packet(&mut self.incoming, &self.overflow, timeout).await
    }
    pub(super) fn purge(&mut self) -> Result<()> {
        for _ in 0..256 {
            if self.incoming.try_recv().is_err() {
                break;
            }
        }
        if self.overflow.load(Ordering::Acquire) || !self.incoming.is_empty() {
            return Err(Error::Transport(
                "BLE merged notification queue failed".into(),
            ));
        }
        Ok(())
    }
    pub(super) fn stop(&self) {
        self.listener.abort();
    }
}
impl Drop for NotificationInbox {
    fn drop(&mut self) {
        self.stop();
    }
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
            BleWriteMode::RequireResponse => value.has("write"),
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
        without_response: write.has("write-without-response"),
    }))
}

pub(super) fn select_explicit_roles(
    characteristics: &[Characteristic],
    endpoints: BleUartCharacteristics,
    mode: BleWriteMode,
) -> Result<Roles> {
    let find = |uuid| {
        let mut matches = characteristics
            .iter()
            .filter(|item| item.uuid == Some(uuid));
        let item = matches
            .next()
            .ok_or(Error::Unsupported("BLE selected characteristic missing"))?;
        if matches.next().is_some() {
            return Err(Error::Unsupported(
                "BLE selected characteristic UUID is duplicated",
            ));
        }
        Ok(item)
    };
    let write = find(endpoints.write)?;
    let notify = find(endpoints.notify)?;
    let command = match mode {
        BleWriteMode::PreferResponse | BleWriteMode::RequireResponse if write.has("write") => false,
        BleWriteMode::RequireResponse => {
            return Err(Error::Unsupported(
                "BLE selected writer requires acknowledged writes",
            ));
        }
        _ if write.has("write-without-response") => true,
        _ => {
            return Err(Error::Unsupported(
                "BLE selected writer lacks required write property",
            ));
        }
    };
    if !notify.has("notify") && !notify.has("indicate") {
        return Err(Error::Unsupported(
            "BLE selected reader cannot notify or indicate",
        ));
    }
    Ok(Roles {
        write: write.path.clone(),
        notify: notify.path.clone(),
        command,
        without_response: write.has("write-without-response"),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use core::future::Future;
    fn characteristic(path: &str, flags: &[&str]) -> Characteristic {
        Characteristic {
            uuid: None,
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
            && roles.without_response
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
    fn exact_roles_validate_uuid_uniqueness_and_properties() {
        let endpoints = BleUartCharacteristics::new(
            uuid::Uuid::from_u128(1),
            uuid::Uuid::from_u128(2),
            uuid::Uuid::from_u128(3),
        );
        let mut values = [
            characteristic("/write", &["write"]),
            characteristic("/notify", &["indicate"]),
            characteristic("/other", &["write"]),
        ];
        values.get_mut(0).unwrap().uuid = Some(endpoints.write);
        values.get_mut(1).unwrap().uuid = Some(endpoints.notify);
        assert!(select_roles(&values, BleWriteMode::PreferResponse).is_err());
        assert!(
            select_explicit_roles(&values, endpoints, BleWriteMode::PreferResponse).is_ok_and(
                |roles| roles.write == "/write"
                    && roles.notify == "/notify"
                    && !roles.command
                    && !roles.without_response
            )
        );
        assert!(select_explicit_roles(&values, endpoints, BleWriteMode::WithoutResponse).is_err());
        values.get_mut(2).unwrap().uuid = Some(endpoints.write);
        assert!(select_explicit_roles(&values, endpoints, BleWriteMode::PreferResponse).is_err());
        values.get_mut(2).unwrap().uuid = None;
        values.get_mut(1).unwrap().flags.clear();
        assert!(select_explicit_roles(&values, endpoints, BleWriteMode::PreferResponse).is_err());
        values.get_mut(1).unwrap().uuid = None;
        assert!(select_explicit_roles(&values, endpoints, BleWriteMode::PreferResponse).is_err());
    }
    #[test]
    fn required_response_never_falls_back_to_commands() {
        let endpoints = BleUartCharacteristics::new(
            uuid::Uuid::nil(),
            uuid::Uuid::from_u128(2),
            uuid::Uuid::from_u128(2),
        );
        let mut value = characteristic("/credit", &["write-without-response", "notify"]);
        value.uuid = Some(endpoints.write);
        assert!(
            select_roles(core::slice::from_ref(&value), BleWriteMode::RequireResponse)
                .unwrap()
                .is_none()
        );
        assert!(
            select_explicit_roles(
                core::slice::from_ref(&value),
                endpoints,
                BleWriteMode::RequireResponse
            )
            .is_err()
        );
        value.flags.push("write".into());
        assert!(
            !select_explicit_roles(&[value], endpoints, BleWriteMode::RequireResponse)
                .unwrap()
                .command
        );
    }
    #[test]
    fn ordered_inbox_drains_small_os_buffer_during_subscription() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            // Match an OS notification stream with a small broadcast queue whose
            // adapter hides lag errors. The collector must run during setup.
            let (sender, receiver) = tokio::sync::broadcast::channel(16);
            let source = futures_util::stream::unfold(receiver, |mut receiver| async {
                receiver
                    .recv()
                    .await
                    .ok()
                    .map(|packet| (Ok(packet), receiver))
            });
            let mut inbox = NotificationInbox::collect(source);
            for value in 0..64u8 {
                sender.send(vec![value]).unwrap();
                tokio::task::yield_now().await;
            }
            for value in 0..64u8 {
                assert_eq!(
                    inbox.receive(Duration::from_secs(1)).await.unwrap(),
                    [value]
                );
            }
        });
    }
    #[test]
    fn ordered_inbox_reports_overflow_before_delivering_a_partial_response() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let source = futures_util::stream::iter((0..257).map(|_| Ok(vec![1])));
            let mut inbox = NotificationInbox::collect(source);
            tokio::task::yield_now().await;
            assert!(inbox.ready().is_err());
            assert!(inbox.receive(Duration::from_secs(1)).await.is_err());
        });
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
