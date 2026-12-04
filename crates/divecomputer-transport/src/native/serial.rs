//! Native serial I/O with bounded worker operations and retained canceled reads.
use core::{future::Future, pin::Pin, time::Duration};
use divecomputer_core::{
    Error, Result,
    transport::{
        ByteStream, DataBits, FlowControl, Parity, SerialControl, SerialSettings, StopBits,
    },
};
use serial2::SerialPort;
use std::{
    io,
    path::PathBuf,
    sync::{Arc, Mutex},
};

type ReadTask = Pin<Box<dyn Future<Output = Result<Vec<u8>>> + Send>>;
const MAX_CHUNK: usize = 65536;

/// Native Linux, macOS and Windows serial stream, including OS-exposed SPP ports.
/// Reads and writes run off the caller's executor. A canceled read remains owned
/// by the stream and its bytes are delivered on the next read. An interrupted or
/// failed mutation poisons the stream; close and reopen it before continuing.
/// Await [`Self::close`] to finish pending I/O and release the port.
pub struct NativeSerial {
    port: Arc<Mutex<Option<SerialPort>>>,
    write_timeout: Duration,
    read: Option<ReadTask>,
    pending: Vec<u8>,
    offset: usize,
    poisoned: bool,
}
impl NativeSerial {
    /// Opens an OS port with explicit framing and a positive write timeout.
    /// Names use the OS convention, such as `/dev/ttyUSB0` or `COM5`.
    ///
    /// # Errors
    /// Invalid timeout, unsupported settings, permissions or OS open failure.
    pub async fn open(
        path: PathBuf,
        settings: SerialSettings,
        write_timeout: Duration,
    ) -> Result<Self> {
        valid_timeout(write_timeout)?;
        let port = blocking::unblock(move || {
            let mut port =
                SerialPort::open(path, settings.baud_rate()).map_err(|error| io_error(&error))?;
            configure(&mut port, settings)?;
            port.set_write_timeout(write_timeout)
                .map_err(|error| io_error(&error))?;
            Ok::<_, Error>(port)
        })
        .await?;
        Ok(Self::wrap(port, write_timeout))
    }

    /// Takes ownership of an already opened port, preserving its framing.
    ///
    /// # Errors
    /// Invalid timeout or a failed OS timeout configuration.
    pub async fn from_port(mut port: SerialPort, write_timeout: Duration) -> Result<Self> {
        valid_timeout(write_timeout)?;
        let port = blocking::unblock(move || {
            port.set_write_timeout(write_timeout)
                .map_err(|error| io_error(&error))?;
            Ok::<_, Error>(port)
        })
        .await?;
        Ok(Self::wrap(port, write_timeout))
    }
    fn wrap(port: SerialPort, write_timeout: Duration) -> Self {
        Self {
            port: Arc::new(Mutex::new(Some(port))),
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
                "serial operation failed or was interrupted; reconnect".into(),
            ))
        } else {
            Ok(())
        }
    }
    async fn operation<T: Send + 'static>(
        &self,
        action: impl FnOnce(&mut SerialPort) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let port = Arc::clone(&self.port);
        blocking::unblock(move || {
            let mut guard = port
                .lock()
                .map_err(|_| Error::Transport("serial worker lock poisoned".into()))?;
            action(guard.as_mut().ok_or(Error::Disconnected)?)
        })
        .await
    }
    async fn mutate(
        &mut self,
        action: impl FnOnce(&mut SerialPort) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        self.ready()?;
        self.poisoned = true;
        self.operation(action).await?;
        self.poisoned = false;
        Ok(())
    }
    /// Finishes any pending read, closes the OS handle on a worker and rejects reuse.
    /// A pending read is bounded by the timeout supplied when it began.
    ///
    /// # Errors
    /// OS close or worker-lock failure. A prior read error does not prevent close.
    pub async fn close(mut self) -> Result<()> {
        if let Some(read) = self.read.take() {
            let _ = read.await;
        }
        let port = Arc::clone(&self.port);
        blocking::unblock(move || {
            let mut guard = port
                .lock()
                .map_err(|_| Error::Transport("serial worker lock poisoned".into()))?;
            if let Some(port) = guard.take() {
                port.close().map_err(|error| io_error(&error))?;
            }
            Ok(())
        })
        .await
    }
}
impl ByteStream for NativeSerial {
    async fn read(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize> {
        self.ready()?;
        if buffer.is_empty() {
            return Err(Error::Unsupported("serial read buffer is empty"));
        }
        if self.offset == self.pending.len() {
            if self.read.is_none() {
                let size = buffer.len().min(MAX_CHUNK);
                let port = Arc::clone(&self.port);
                self.read = Some(Box::pin(blocking::unblock(move || {
                    let mut guard = port
                        .lock()
                        .map_err(|_| Error::Transport("serial worker lock poisoned".into()))?;
                    let port = guard.as_mut().ok_or(Error::Disconnected)?;
                    port.set_read_timeout(timeout)
                        .map_err(|error| io_error(&error))?;
                    let mut bytes = vec![0; size];
                    let count = port.read(&mut bytes).map_err(|error| io_error(&error))?;
                    if count == 0 {
                        return Err(Error::Disconnected);
                    }
                    bytes.truncate(count);
                    Ok(bytes)
                })));
            }
            let result = self.read.as_mut().ok_or(Error::Disconnected)?.await;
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
        // Bound each allocation and OS write. The timeout applies to each chunk.
        for chunk in data.chunks(MAX_CHUNK) {
            let bytes = chunk.to_vec();
            let timeout = self.write_timeout;
            self.mutate(move |port| {
                port.set_write_timeout(timeout)
                    .map_err(|error| io_error(&error))?;
                port.write_all(&bytes).map_err(|error| io_error(&error))
            })
            .await?;
        }
        self.ready()
    }
    async fn purge(&mut self) -> Result<()> {
        self.ready()?;
        if let Some(read) = self.read.as_mut() {
            let _ = read.await;
        }
        self.read = None;
        self.pending.clear();
        self.offset = 0;
        self.mutate(|port| {
            port.discard_input_buffer()
                .map_err(|error| io_error(&error))
        })
        .await
    }
}
impl SerialControl for NativeSerial {
    async fn configure(&mut self, settings: SerialSettings) -> Result<()> {
        self.mutate(move |port| configure(port, settings)).await
    }
    async fn set_dtr(&mut self, level: bool) -> Result<()> {
        self.mutate(move |port| port.set_dtr(level).map_err(|error| io_error(&error)))
            .await
    }
    async fn set_rts(&mut self, level: bool) -> Result<()> {
        self.mutate(move |port| port.set_rts(level).map_err(|error| io_error(&error)))
            .await
    }
    async fn send_break(&mut self, duration: Duration) -> Result<()> {
        self.mutate(move |port| {
            port.set_break(true).map_err(|error| io_error(&error))?;
            std::thread::sleep(duration);
            port.set_break(false).map_err(|error| io_error(&error))
        })
        .await
    }
}
fn valid_timeout(timeout: Duration) -> Result<()> {
    if timeout.is_zero() {
        Err(Error::Unsupported("serial write timeout must be positive"))
    } else {
        Ok(())
    }
}
fn io_error(error: &io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Error::Timeout,
        io::ErrorKind::NotConnected | io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof => {
            Error::Disconnected
        }
        _ => Error::Transport(error.to_string()),
    }
}
fn configure(port: &mut SerialPort, settings: SerialSettings) -> Result<()> {
    let mut native = port.get_configuration().map_err(|error| io_error(&error))?;
    native.set_raw();
    native
        .set_baud_rate(settings.baud_rate())
        .map_err(|error| io_error(&error))?;
    native.set_char_size(match settings.data_bits {
        DataBits::Five => serial2::CharSize::Bits5,
        DataBits::Six => serial2::CharSize::Bits6,
        DataBits::Seven => serial2::CharSize::Bits7,
        DataBits::Eight => serial2::CharSize::Bits8,
        _ => return Err(Error::Unsupported("serial data bits")),
    });
    native.set_parity(match settings.parity {
        Parity::None => serial2::Parity::None,
        Parity::Even => serial2::Parity::Even,
        Parity::Odd => serial2::Parity::Odd,
        _ => return Err(Error::Unsupported("serial parity")),
    });
    native.set_stop_bits(match settings.stop_bits {
        StopBits::One => serial2::StopBits::One,
        StopBits::Two => serial2::StopBits::Two,
        _ => return Err(Error::Unsupported("serial stop bits")),
    });
    native.set_flow_control(match settings.flow_control {
        FlowControl::None => serial2::FlowControl::None,
        FlowControl::RtsCts => serial2::FlowControl::RtsCts,
        FlowControl::XonXoff => serial2::FlowControl::XonXoff,
        _ => return Err(Error::Unsupported("serial flow control")),
    });
    port.set_configuration(&native)
        .map_err(|error| io_error(&error))
}
