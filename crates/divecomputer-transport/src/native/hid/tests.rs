//! Synthetic HID API tests. These do not assert hardware support.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::*;
use core::{
    pin::pin,
    task::{Context, Poll, Waker},
};
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicBool, Ordering},
    task::Wake,
    thread,
};

struct Notify(thread::Thread);
impl Wake for Notify {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}
fn run<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    let waker = Waker::from(Arc::new(Notify(thread::current())));
    let mut context = Context::from_waker(&waker);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => return value,
            Poll::Pending => thread::park(),
        }
    }
}
#[derive(Default)]
struct State {
    incoming: VecDeque<Vec<u8>>,
    writes: Vec<Vec<u8>>,
    short_write: bool,
    delay: Duration,
}
struct Fake {
    state: Arc<Mutex<State>>,
    dropped: Arc<AtomicBool>,
}
impl Drop for Fake {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}
impl Device for Fake {
    fn write(&self, bytes: &[u8]) -> Result<usize> {
        let mut state = self.state.lock().unwrap();
        state.writes.push(bytes.to_vec());
        Ok(if state.short_write { 0 } else { bytes.len() })
    }
    fn read(&self, bytes: &mut [u8], _timeout: i32) -> Result<usize> {
        let mut state = self.state.lock().unwrap();
        thread::sleep(state.delay);
        if let Some(packet) = state.incoming.pop_front() {
            if let Some(output) = bytes.get_mut(..packet.len()) {
                output.copy_from_slice(&packet);
            }
            Ok(packet.len())
        } else {
            Ok(0)
        }
    }
}
fn fake(reports: HidReports) -> (Worker<Fake>, Arc<Mutex<State>>, Arc<AtomicBool>) {
    let state = Arc::new(Mutex::new(State::default()));
    let dropped = Arc::new(AtomicBool::new(false));
    (
        Worker::new(
            Fake {
                state: Arc::clone(&state),
                dropped: Arc::clone(&dropped),
            },
            reports,
        ),
        state,
        dropped,
    )
}
#[test]
fn exact_report_conventions_and_close() {
    run(async {
        for reports in [HidReports::Suunto, HidReports::Uwatec] {
            let (mut link, state, dropped) = fake(reports);
            let mut output = vec![0; reports.output_size()];
            if matches!(reports, HidReports::Suunto) {
                *output.first_mut().unwrap() = 0x3f;
            }
            link.send(&output).await.unwrap();
            let expected = if matches!(reports, HidReports::Uwatec) {
                [vec![0], output.clone()].concat()
            } else {
                output.clone()
            };
            assert_eq!(state.lock().unwrap().writes, vec![expected]);
            let mut input = vec![0; 64];
            if matches!(reports, HidReports::Suunto) {
                *input.first_mut().unwrap() = 0x3f;
            }
            state.lock().unwrap().incoming.push_back(input.clone());
            assert_eq!(
                link.receive(Duration::from_millis(10)).await.unwrap(),
                input
            );
            assert!(matches!(
                link.receive(Duration::ZERO).await,
                Err(Error::Timeout)
            ));
            assert!(link.send(&[]).await.is_err());
            link.close().await.unwrap();
            assert!(dropped.load(Ordering::SeqCst));
        }
    });
}
#[test]
fn canceled_receive_keeps_the_packet_and_purge_drains() {
    run(async {
        let (mut link, state, _) = fake(HidReports::Uwatec);
        state.lock().unwrap().delay = Duration::from_millis(20);
        state.lock().unwrap().incoming.push_back(vec![7; 64]);
        {
            let mut future = pin!(link.receive(Duration::from_secs(1)));
            assert!(
                future
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        assert_eq!(link.receive(Duration::ZERO).await.unwrap(), vec![7; 64]);
        state
            .lock()
            .unwrap()
            .incoming
            .extend([vec![8; 64], vec![9; 64]]);
        link.purge().await.unwrap();
        assert!(matches!(
            link.receive(Duration::ZERO).await,
            Err(Error::Timeout)
        ));
        link.close().await.unwrap();
    });
}
#[test]
fn malformed_reports_and_short_writes_poison_the_link() {
    run(async {
        for packet in [vec![0; 63], vec![0; 65], vec![0; 64]] {
            let (mut link, state, _) = fake(HidReports::Suunto);
            state.lock().unwrap().incoming.push_back(packet);
            assert!(link.receive(Duration::ZERO).await.is_err());
            assert!(link.purge().await.is_err());
            link.close().await.unwrap();
        }
        let (mut link, state, _) = fake(HidReports::Uwatec);
        state.lock().unwrap().short_write = true;
        assert!(link.send(&[0; 32]).await.is_err());
        assert!(link.receive(Duration::ZERO).await.is_err());
        link.close().await.unwrap();
    });
}
#[test]
fn purge_is_bounded_and_timeout_never_becomes_infinite() {
    run(async {
        let (mut link, state, _) = fake(HidReports::Uwatec);
        state
            .lock()
            .unwrap()
            .incoming
            .extend((0..256).map(|_| vec![0; 64]));
        assert!(link.purge().await.is_err());
        link.close().await.unwrap();
    });
    assert_eq!(timeout_millis(Duration::ZERO).unwrap(), 0);
    assert_eq!(timeout_millis(Duration::from_nanos(1)).unwrap(), 1);
    assert!(timeout_millis(Duration::MAX).is_err());
}
#[test]
fn missing_os_path_returns_an_error() {
    run(async {
        assert!(
            NativeHid::open(
                CString::new("/definitely/not/a/hid-device").unwrap(),
                HidReports::Suunto
            )
            .await
            .is_err()
        );
    });
}

#[test]
fn canceled_writes_require_reconnect_and_close_still_releases_handle() {
    run(async {
        let (mut link, state, dropped) = fake(HidReports::Uwatec);
        let guard = state.lock().unwrap();
        {
            let mut future = pin!(link.send(&[0; 32]));
            // Hold the fake OS call until the send future has been canceled.
            assert!(
                future
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        drop(guard);
        assert!(link.receive(Duration::ZERO).await.is_err());
        link.close().await.unwrap();
        assert!(dropped.load(Ordering::SeqCst));
    });
}
