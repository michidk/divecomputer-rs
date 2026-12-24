//! Direct RFCOMM byte streams. See `docs/spec/transports/bluetooth-classic.md`.
use core::{future::Future, pin::Pin, time::Duration};
use divecomputer_core::{Error, Result, transport::ByteStream};
use socket2::Socket;
use std::{
    fmt,
    io::{self, Read, Write},
    net::Shutdown,
    str::FromStr,
    sync::{Arc, Mutex},
    time::Instant,
};

// socket2 has no safe constructor for Bluetooth addresses. Keep that exception
// private; all lifecycle and I/O code stays under the workspace unsafe-code deny.
#[allow(unsafe_code)]
mod platform;

const MAX_CHUNK: usize = 65_536;
const MAX_TIMEOUT: Duration = Duration::from_secs(60);
type ReadTask = Pin<Box<dyn Future<Output = Result<Vec<u8>>> + Send>>;

/// Bluetooth address bytes in conventional display order, most significant first.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BluetoothAddress([u8; 6]);
impl BluetoothAddress {
    /// Constructs an address supplied by the host, without device discovery.
    #[must_use]
    pub const fn new(bytes: [u8; 6]) -> Self {
        Self(bytes)
    }
    /// Returns bytes in conventional display order.
    #[must_use]
    pub const fn bytes(self) -> [u8; 6] {
        self.0
    }
}
impl FromStr for BluetoothAddress {
    type Err = Error;
    /// Parses six colon-separated hexadecimal octets, such as `01:23:45:67:89:AB`.
    fn from_str(value: &str) -> Result<Self> {
        let mut bytes = [0; 6];
        let mut parts = value.split(':');
        for byte in &mut bytes {
            let part = parts
                .next()
                .ok_or(Error::Unsupported("invalid Bluetooth address"))?;
            if part.len() != 2 || !part.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(Error::Unsupported("invalid Bluetooth address"));
            }
            *byte = u8::from_str_radix(part, 16)
                .map_err(|_| Error::Unsupported("invalid Bluetooth address"))?;
        }
        if parts.next().is_some() {
            return Err(Error::Unsupported("invalid Bluetooth address"));
        }
        Ok(Self(bytes))
    }
}
impl fmt::Display for BluetoothAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, byte) in self.0.iter().enumerate() {
            if index != 0 {
                formatter.write_str(":")?;
            }
            write!(formatter, "{byte:02X}")?;
        }
        Ok(())
    }
}

/// Explicit RFCOMM server channel in the Bluetooth range 1 through 30.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RfcommChannel(u8);
impl RfcommChannel {
    /// Validates a channel obtained from SDP or documented device configuration.
    ///
    /// # Errors
    /// Returns an error outside 1..=30. No default channel is selected.
    pub fn new(channel: u8) -> Result<Self> {
        if (1..=30).contains(&channel) {
            Ok(Self(channel))
        } else {
            Err(Error::Unsupported("RFCOMM channel must be 1..=30"))
        }
    }
    /// Returns the selected server channel.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

/// Linux and Windows RFCOMM socket with worker-based, bounded I/O.
///
/// The host supplies the exact address/channel and handles OS pairing. Canceled
/// reads retain their result and unread tails. Failed or canceled writes require
/// reconnecting. Await [`Self::close`] even after protocol errors. This stream
/// supplies no serial modem-line or baud-rate controls.
pub struct NativeRfcomm {
    socket: Arc<Mutex<Option<Socket>>>,
    write_timeout: Duration,
    read: Option<ReadTask>,
    pending: Vec<u8>,
    offset: usize,
    poisoned: bool,
}
impl NativeRfcomm {
    /// Connects directly without inquiry, SDP lookup or an OS serial-port mapping.
    /// Both timeouts must be 1 ms through 60 s. OS security policy remains in effect;
    /// this constructor does not request authentication or change pairing settings.
    ///
    /// # Errors
    /// Invalid timeout, unsupported OS Bluetooth stack, access denied, disconnected
    /// peer, connection timeout or another OS socket error.
    pub async fn connect(
        address: BluetoothAddress,
        channel: RfcommChannel,
        connect_timeout: Duration,
        write_timeout: Duration,
    ) -> Result<Self> {
        valid_timeout(connect_timeout)?;
        valid_timeout(write_timeout)?;
        let socket = within(
            blocking::unblock(move || {
                let (socket, address) =
                    platform::socket_address(address, channel).map_err(|error| io_error(&error))?;
                socket
                    .connect_timeout(&address, connect_timeout)
                    .map_err(|error| io_error(&error))?;
                Ok::<_, Error>(socket)
            }),
            connect_timeout,
        )
        .await
        .ok_or(Error::Timeout)??;
        Ok(Self::wrap(socket, write_timeout))
    }
    fn wrap(socket: Socket, write_timeout: Duration) -> Self {
        Self {
            socket: Arc::new(Mutex::new(Some(socket))),
            write_timeout,
            read: None,
            pending: Vec::new(),
            offset: 0,
            poisoned: false,
        }
    }
    fn ready(&self) -> Result<()> {
        if self.poisoned {
            Err(Error::Transport(
                "RFCOMM operation failed or was interrupted; reconnect".into(),
            ))
        } else {
            Ok(())
        }
    }
    async fn operation<T: Send + 'static>(
        &self,
        action: impl FnOnce(&Socket) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let socket = Arc::clone(&self.socket);
        blocking::unblock(move || {
            let guard = socket
                .lock()
                .map_err(|_| Error::Transport("RFCOMM worker lock poisoned".into()))?;
            action(guard.as_ref().ok_or(Error::Disconnected)?)
        })
        .await
    }
    /// Waits for retained reads and canceled worker writes, then releases the socket.
    /// Pending I/O is bounded by the timeout supplied when it began. Dropping without
    /// awaiting close releases the socket only after any outstanding worker finishes.
    ///
    /// # Errors
    /// Worker-lock or OS shutdown failure. The socket is dropped after shutdown
    /// failure as well, and previous I/O errors never skip resource release.
    pub async fn close(mut self) -> Result<()> {
        if let Some(read) = self.read.take() {
            let _ = read.await;
        }
        let socket = Arc::clone(&self.socket);
        blocking::unblock(move || {
            // Recover poisoned locks solely to release their OS resource.
            let mut guard = socket
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(socket) = guard.take() else {
                return Ok(());
            };
            match socket.shutdown(Shutdown::Both) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotConnected => Ok(()),
                Err(error) => Err(io_error(&error)),
            }
        })
        .await
    }
}
impl ByteStream for NativeRfcomm {
    async fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize> {
        self.ready()?;
        valid_timeout(timeout)?;
        if buffer.is_empty() {
            return Err(Error::Unsupported("RFCOMM read buffer is empty"));
        }
        if self.offset == self.pending.len() {
            if self.read.is_none() {
                let size = buffer.len().min(MAX_CHUNK);
                let socket = Arc::clone(&self.socket);
                let deadline = Instant::now().checked_add(timeout).ok_or(Error::Timeout)?;
                self.read = Some(Box::pin(blocking::unblock(move || {
                    let guard = socket
                        .lock()
                        .map_err(|_| Error::Transport("RFCOMM worker lock poisoned".into()))?;
                    let mut socket = guard.as_ref().ok_or(Error::Disconnected)?;
                    socket
                        .set_read_timeout(Some(remaining(deadline)?))
                        .map_err(|error| io_error(&error))?;
                    let mut bytes = vec![0; size];
                    let count = socket.read(&mut bytes).map_err(|error| io_error(&error))?;
                    if count == 0 {
                        return Err(Error::Disconnected);
                    }
                    bytes.truncate(count);
                    Ok(bytes)
                })));
            }
            // A shorter retry deadline must not discard the original OS read.
            let result = within(self.read.as_mut().ok_or(Error::Disconnected)?, timeout)
                .await
                .ok_or(Error::Timeout)?;
            self.read = None;
            self.pending = match result {
                Ok(bytes) => bytes,
                Err(Error::Timeout) => return Err(Error::Timeout),
                Err(error) => {
                    self.poisoned = true;
                    return Err(error);
                }
            };
            self.offset = 0;
        }
        let unread = self.pending.get(self.offset..).ok_or(Error::Disconnected)?;
        let count = unread.len().min(buffer.len());
        buffer
            .get_mut(..count)
            .ok_or(Error::Disconnected)?
            .copy_from_slice(unread.get(..count).ok_or(Error::Disconnected)?);
        self.offset = self.offset.saturating_add(count);
        Ok(count)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        self.ready()?;
        if data.is_empty() {
            return Ok(());
        }
        let deadline = Instant::now()
            .checked_add(self.write_timeout)
            .ok_or(Error::Timeout)?;
        self.poisoned = true;
        for chunk in data.chunks(MAX_CHUNK) {
            let bytes = chunk.to_vec();
            within(
                self.operation(move |mut socket| {
                    let mut unsent = bytes.as_slice();
                    while !unsent.is_empty() {
                        socket
                            .set_write_timeout(Some(remaining(deadline)?))
                            .map_err(|error| io_error(&error))?;
                        match socket.write(unsent) {
                            Ok(0) => return Err(Error::Disconnected),
                            Ok(count) => unsent = unsent.get(count..).ok_or(Error::Disconnected)?,
                            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                            Err(error) => return Err(io_error(&error)),
                        }
                    }
                    Ok(())
                }),
                remaining(deadline)?,
            )
            .await
            .ok_or(Error::Timeout)??;
        }
        self.poisoned = false;
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        self.ready()?;
        if let Some(read) = self.read.as_mut() {
            let _ = read.await;
        }
        self.read = None;
        self.pending.clear();
        self.offset = 0;
        self.poisoned = true;
        self.operation(|mut socket| {
            socket
                .set_nonblocking(true)
                .map_err(|error| io_error(&error))?;
            let result = (|| {
                let mut buffer = [0; 4_096];
                for _ in 0..256 {
                    match socket.read(&mut buffer) {
                        Ok(0) => return Err(Error::Disconnected),
                        Ok(_) => {}
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(error) => return Err(io_error(&error)),
                    }
                }
                Err(Error::Transport(
                    "RFCOMM purge did not become idle within 256 reads".into(),
                ))
            })();
            let restore = socket
                .set_nonblocking(false)
                .map_err(|error| io_error(&error));
            result.and(restore)
        })
        .await?;
        self.poisoned = false;
        Ok(())
    }
}
fn valid_timeout(timeout: Duration) -> Result<()> {
    if (Duration::from_millis(1)..=MAX_TIMEOUT).contains(&timeout) {
        Ok(())
    } else {
        Err(Error::Unsupported("RFCOMM timeout must be 1 ms..=60 s"))
    }
}
fn remaining(deadline: Instant) -> Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|duration| !duration.is_zero())
        .ok_or(Error::Timeout)
}
fn io_error(error: &io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Error::Timeout,
        io::ErrorKind::NotConnected
        | io::ErrorKind::BrokenPipe
        | io::ErrorKind::UnexpectedEof
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted => Error::Disconnected,
        _ => Error::Transport(error.to_string()),
    }
}

// A reactor timer bounds the caller even when a worker is queued behind an
// abandoned read. Only read futures are retained; timed-out mutations stay poisoned.
async fn within<F: Future>(future: F, timeout: Duration) -> Option<F::Output> {
    let mut future = core::pin::pin!(future);
    let mut timer = core::pin::pin!(async_io::Timer::after(timeout));
    core::future::poll_fn(|context| {
        if let core::task::Poll::Ready(result) = future.as_mut().poll(context) {
            return core::task::Poll::Ready(Some(result));
        }
        if timer.as_mut().poll(context).is_ready() {
            core::task::Poll::Ready(None)
        } else {
            core::task::Poll::Pending
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        net::{TcpListener, TcpStream},
        task::{Context, Poll, Wake, Waker},
    };
    const TIMEOUT: Duration = Duration::from_secs(2);
    struct ThreadWake(std::thread::Thread);
    impl Wake for ThreadWake {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.unpark();
        }
    }
    fn block_on<T>(future: impl Future<Output = T>) -> T {
        let waker = Waker::from(Arc::new(ThreadWake(std::thread::current())));
        let mut context = Context::from_waker(&waker);
        let mut future = core::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut context) {
                Poll::Ready(value) => return value,
                Poll::Pending => std::thread::park(),
            }
        }
    }
    fn pair() -> Result<(NativeRfcomm, TcpStream)> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|error| io_error(&error))?;
        let peer = TcpStream::connect(listener.local_addr().map_err(|error| io_error(&error))?)
            .map_err(|error| io_error(&error))?;
        let (stream, _) = listener.accept().map_err(|error| io_error(&error))?;
        peer.set_read_timeout(Some(TIMEOUT))
            .map_err(|error| io_error(&error))?;
        Ok((NativeRfcomm::wrap(Socket::from(stream), TIMEOUT), peer))
    }
    fn start(future: Pin<&mut impl Future>) -> bool {
        let waker = Waker::from(Arc::new(ThreadWake(std::thread::current())));
        future.poll(&mut Context::from_waker(&waker)).is_pending()
    }
    #[test]
    fn address_channel_and_timeout_validation() -> Result<()> {
        let address: BluetoothAddress = "01:23:45:67:89:ab".parse()?;
        assert_eq!(address.bytes(), [1, 0x23, 0x45, 0x67, 0x89, 0xab]);
        assert_eq!(address.to_string(), "01:23:45:67:89:AB");
        for invalid in [
            "1:23:45:67:89:AB",
            "01:23:45:67:89:AB:CD",
            "01:23:45:67:89:GG",
        ] {
            assert!(invalid.parse::<BluetoothAddress>().is_err());
        }
        assert!(RfcommChannel::new(0).is_err());
        assert_eq!(RfcommChannel::new(30)?.get(), 30);
        assert!(RfcommChannel::new(31).is_err());
        assert!(valid_timeout(Duration::ZERO).is_err());
        assert!(valid_timeout(Duration::from_secs(61)).is_err());
        Ok(())
    }
    #[test]
    fn canceled_read_keeps_bytes_and_smaller_buffer_tails() -> Result<()> {
        let (mut link, mut peer) = pair()?;
        let mut abandoned = [0; 8];
        {
            let mut read = core::pin::pin!(link.read(&mut abandoned, TIMEOUT));
            assert!(start(read.as_mut()));
        }
        peer.write_all(b"abcd").map_err(|error| io_error(&error))?;
        let mut bytes = [0; 2];
        assert_eq!(block_on(link.read(&mut bytes, TIMEOUT))?, 2);
        assert_eq!(&bytes, b"ab");
        assert_eq!(block_on(link.read(&mut bytes, TIMEOUT))?, 2);
        assert_eq!(&bytes, b"cd");
        block_on(link.close())?;
        let mut byte = [0];
        assert_eq!(peer.read(&mut byte).map_err(|error| io_error(&error))?, 0);
        Ok(())
    }
    #[test]
    fn shorter_retry_timeout_preserves_outstanding_read() -> Result<()> {
        let (mut link, mut peer) = pair()?;
        let mut bytes = [0; 8];
        {
            let mut read = core::pin::pin!(link.read(&mut bytes, TIMEOUT));
            assert!(start(read.as_mut()));
        }
        assert!(matches!(
            block_on(link.read(&mut bytes, Duration::from_millis(10))),
            Err(Error::Timeout)
        ));
        assert!(link.read.is_some());
        peer.write_all(b"late").map_err(|error| io_error(&error))?;
        assert_eq!(block_on(link.read(&mut bytes, TIMEOUT))?, 4);
        assert_eq!(bytes.get(..4), Some(b"late".as_slice()));
        block_on(link.close())
    }
    #[test]
    fn completed_timeout_is_reusable_and_purge_drains_input() -> Result<()> {
        let (mut link, mut peer) = pair()?;
        let mut bytes = [0; 8];
        assert!(matches!(
            block_on(link.read(&mut bytes, Duration::from_millis(10))),
            Err(Error::Timeout)
        ));
        // A pending timeout must finish before the next worker read starts.
        if link.read.is_some() {
            assert!(matches!(
                block_on(link.read(&mut bytes, TIMEOUT)),
                Err(Error::Timeout)
            ));
        }
        peer.write_all(b"stale").map_err(|error| io_error(&error))?;
        let mut prefix = [0; 3];
        assert_eq!(block_on(link.read(&mut prefix, TIMEOUT))?, 3);
        assert_eq!(&prefix, b"sta");
        // Two unread bytes remain in the OS receive queue.
        block_on(link.purge())?;
        peer.write_all(b"new").map_err(|error| io_error(&error))?;
        assert_eq!(block_on(link.read(&mut bytes, TIMEOUT))?, 3);
        assert_eq!(bytes.get(..3), Some(b"new".as_slice()));
        block_on(link.close())
    }
    #[test]
    fn canceled_write_is_poisoned_and_close_releases_worker_socket() -> Result<()> {
        let (mut link, mut peer) = pair()?;
        let socket = Arc::clone(&link.socket);
        let guard = socket.lock().map_err(|_| Error::Disconnected)?;
        let mut bytes = [0; 8];
        {
            let mut read = core::pin::pin!(link.read(&mut bytes, TIMEOUT));
            assert!(start(read.as_mut()));
        }
        // A retained read keeps the worker socket occupied. The write is canceled
        // whether its worker was queued or already started; retries must fail.
        {
            let mut write = core::pin::pin!(link.write(b"command"));
            let _ = start(write.as_mut());
        }
        drop(guard);
        assert!(link.poisoned);
        assert!(block_on(link.write(b"retry")).is_err());
        peer.write_all(b"reply").map_err(|error| io_error(&error))?;
        block_on(link.close())
    }
    #[test]
    fn failed_write_is_poisoned_and_successful_write_reaches_peer() -> Result<()> {
        let (mut link, mut peer) = pair()?;
        block_on(link.write(b"command"))?;
        let mut bytes = [0; 7];
        peer.read_exact(&mut bytes)
            .map_err(|error| io_error(&error))?;
        assert_eq!(&bytes, b"command");
        {
            let guard = link.socket.lock().map_err(|_| Error::Disconnected)?;
            guard
                .as_ref()
                .ok_or(Error::Disconnected)?
                .shutdown(Shutdown::Write)
                .map_err(|error| io_error(&error))?;
        }
        assert!(block_on(link.write(b"fails")).is_err());
        assert!(link.poisoned);
        block_on(link.close())
    }
    #[test]
    fn write_deadline_includes_queue_behind_abandoned_read() -> Result<()> {
        let (mut link, mut peer) = pair()?;
        link.write_timeout = Duration::from_millis(10);
        let socket = Arc::clone(&link.socket);
        let guard = socket.lock().map_err(|_| Error::Disconnected)?;
        let mut bytes = [0; 8];
        {
            let mut read = core::pin::pin!(link.read(&mut bytes, TIMEOUT));
            assert!(start(read.as_mut()));
        }
        // The held mutex makes worker queuing deterministic.
        assert!(matches!(block_on(link.write(b"late")), Err(Error::Timeout)));
        drop(guard);
        peer.write_all(b"reply").map_err(|error| io_error(&error))?;
        block_on(link.close())
    }
}
