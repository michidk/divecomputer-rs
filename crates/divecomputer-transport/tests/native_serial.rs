//! Real Linux pseudoterminal tests, plus Unix invalid-open tests.
//! serial2 applies IOSSIOSPEED on macOS, which PTYs do not implement.
//! These are not dive-device hardware attestations.
#![cfg(all(
    feature = "serial-native",
    any(target_os = "linux", target_os = "macos")
))]
use core::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
use divecomputer_core::transport::SerialSettings;
#[cfg(target_os = "linux")]
use divecomputer_core::{
    Error,
    transport::{ByteStream, SerialControl},
};
use divecomputer_transport::native::NativeSerial;
#[cfg(target_os = "linux")]
use serial2::SerialPort;
use std::{sync::Arc, task::Wake, thread};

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

#[cfg(target_os = "linux")]
#[test]
fn actual_port_read_write_timeout_purge_and_reconfiguration()
-> Result<(), Box<dyn std::error::Error>> {
    run(async {
        let (port, mut peer) = SerialPort::pair()?;
        let observer = port.try_clone()?;
        peer.set_read_timeout(Duration::from_secs(2))?;
        let mut stream = NativeSerial::from_port(port, Duration::from_secs(2)).await?;
        stream.configure(SerialSettings::new(9600)?).await?;
        assert_eq!(observer.get_configuration()?.get_baud_rate()?, 9600);
        stream.write(b"command").await?;
        let mut sent = [0; 7];
        peer.read_exact(&mut sent)?;
        assert_eq!(&sent, b"command");
        let mut bytes = [0; 32];
        assert!(matches!(
            stream.read(&mut bytes, Duration::from_millis(10)).await,
            Err(Error::Timeout)
        ));
        peer.write_all(b"noise")?;
        stream.purge().await?;
        assert!(matches!(
            stream.read(&mut bytes, Duration::ZERO).await,
            Err(Error::Timeout)
        ));
        peer.write_all(b"reply")?;
        let count = stream.read(&mut bytes, Duration::from_secs(2)).await?;
        assert_eq!(bytes.get(..count), Some(b"reply".as_slice()));
        stream.close().await?;
        Ok(())
    })
}

#[cfg(target_os = "linux")]
#[test]
fn canceled_reads_preserve_late_bytes_and_unread_tails() -> Result<(), Box<dyn std::error::Error>> {
    run(async {
        let (port, peer) = SerialPort::pair()?;
        let mut stream = NativeSerial::from_port(port, Duration::from_secs(2)).await?;
        let mut abandoned = [0; 8];
        let waker = Waker::noop();
        let mut context = Context::from_waker(waker);
        {
            let mut read = pin!(stream.read(&mut abandoned, Duration::from_secs(2)));
            assert!(read.as_mut().poll(&mut context).is_pending());
        }
        let writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            peer.write_all(b"12345678")?;
            Ok::<_, std::io::Error>(peer)
        });
        let mut first = [0; 2];
        let count = stream.read(&mut first, Duration::from_secs(2)).await?;
        assert_eq!(count, 2);
        assert_eq!(&first, b"12");
        let mut tail = [0; 6];
        let count = stream.read(&mut tail, Duration::from_secs(2)).await?;
        assert_eq!(count, 6);
        assert_eq!(&tail, b"345678");
        let _peer = writer.join().map_err(|_| "writer panicked")??;
        stream.close().await?;
        Ok(())
    })
}

#[test]
fn invalid_open_and_timeouts_return_errors() -> Result<(), Box<dyn std::error::Error>> {
    run(async {
        let settings = SerialSettings::new(115_200)?;
        assert!(
            NativeSerial::open(
                "/definitely/not/a/serial-port".into(),
                settings,
                Duration::from_secs(1)
            )
            .await
            .is_err()
        );
        assert!(
            NativeSerial::open(
                "/definitely/not/a/serial-port".into(),
                settings,
                Duration::ZERO
            )
            .await
            .is_err()
        );
        Ok(())
    })
}
