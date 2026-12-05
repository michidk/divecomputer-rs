//! Web Serial byte streams and modem-line control.
use std::time::Duration;

use super::{clock::sleep, js_error};
use divecomputer_core::{
    Error, Result,
    transport::{
        ByteStream, DataBits, FlowControl, Parity, SerialControl, SerialSettings, StopBits,
    },
};
use js_sys::{Array, Promise, Reflect, Uint8Array};
use wasm_bindgen::JsCast;
use web_sys::{
    FlowControlType, ParityType, ReadableStreamDefaultReader, SerialOptions, SerialOutputSignals,
    SerialPort, WritableStreamDefaultWriter,
};

struct OpenPort {
    reader: ReadableStreamDefaultReader,
    writer: WritableStreamDefaultWriter,
    // A timed-out read stays pending. Starting another would lose the next bytes.
    read: Option<Promise>,
    buffered: Vec<u8>,
    offset: usize,
    settings: SerialSettings,
}
/// A user-selected Web Serial port with explicit asynchronous cleanup.
/// Protocols configure its baud/framing and modem lines through `SerialControl`.
/// `close` must be awaited after success or failure to release browser stream locks.
pub struct WebSerialStream {
    port: SerialPort,
    open: Option<OpenPort>,
}
impl WebSerialStream {
    /// Takes an unopened port selected by `navigator.serial.requestPort()`.
    /// Opening it is deferred until the protocol supplies its serial settings.
    #[must_use]
    pub const fn new(port: SerialPort) -> Self {
        Self { port, open: None }
    }
    /// Cancels pending reads, drains accepted writes, releases locks and closes the port.
    /// The port remains reopenable by the user after this method returns.
    ///
    /// # Errors
    /// Returns browser cancellation, writer or port-close failures after attempting cleanup.
    pub async fn close(&mut self) -> Result<()> {
        let Some(open) = self.open.take() else {
            return Ok(());
        };
        close_port(&self.port, open).await
    }

    fn current(&mut self) -> Result<&mut OpenPort> {
        self.open.as_mut().ok_or(Error::Disconnected)
    }
    async fn signals(&self, signals: &SerialOutputSignals) -> Result<()> {
        if self.open.is_none() {
            return Err(Error::Disconnected);
        }
        self.port
            .set_signals_with_signals(signals)
            .await
            .map_err(js_error)?;
        Ok(())
    }
}
impl ByteStream for WebSerialStream {
    async fn read(&mut self, output: &mut [u8], timeout: Duration) -> Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        let open = self.current()?;
        if open.offset == open.buffered.len() {
            let read = open.read.get_or_insert_with(|| open.reader.read());
            // A timer resolves undefined; a stream read resolves an object. Preserve
            // the outstanding read on timeout rather than cancelling the stream.
            let value = Promise::race(&Array::of2(read, &sleep(timeout)))
                .await
                .map_err(js_error)?;
            if value.is_undefined() {
                return Err(Error::Timeout);
            }
            open.read = None;
            if Reflect::get(&value, &"done".into())
                .map_err(js_error)?
                .as_bool()
                == Some(true)
            {
                return Err(Error::Disconnected);
            }
            let bytes = Reflect::get(&value, &"value".into())
                .map_err(js_error)?
                .dyn_into::<Uint8Array>()
                .map_err(|_| Error::Transport("serial reader returned non-byte data".into()))?;
            if bytes.length() == 0 || bytes.length() > 65_536 {
                return Err(Error::Transport(
                    "serial read chunk outside 1..65536 bytes".into(),
                ));
            }
            open.buffered = bytes.to_vec();
            open.offset = 0;
        }
        let tail = open
            .buffered
            .get(open.offset..)
            .ok_or_else(|| Error::Transport("serial buffer cursor".into()))?;
        let count = output.len().min(tail.len());
        output
            .get_mut(..count)
            .ok_or_else(|| Error::Transport("serial output range".into()))?
            .copy_from_slice(
                tail.get(..count)
                    .ok_or_else(|| Error::Transport("serial input range".into()))?,
            );
        open.offset = open.offset.saturating_add(count);
        Ok(count)
    }
    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let writer = &self.current()?.writer;
        for chunk in bytes.chunks(4096) {
            writer
                .write_with_chunk(&Uint8Array::from(chunk))
                .await
                .map_err(js_error)?;
        }
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        // Web Serial has no driver flush API. Drain already available input with a
        // zero-duration read, leaving one pending read for the next command.
        let mut bytes = [0; 4096];
        for _ in 0..256 {
            match self.read(&mut bytes, Duration::ZERO).await {
                Err(Error::Timeout) => return Ok(()),
                Ok(_) => {}
                Err(error) => return Err(error),
            }
        }
        Err(Error::Transport(
            "serial input did not become idle within 1 MiB".into(),
        ))
    }
}
impl SerialControl for WebSerialStream {
    async fn configure(&mut self, settings: SerialSettings) -> Result<()> {
        if self
            .open
            .as_ref()
            .is_some_and(|open| open.settings == settings)
        {
            return Ok(());
        }
        let options = SerialOptions::new(settings.baud_rate());
        options.set_data_bits(match settings.data_bits {
            DataBits::Seven => 7,
            DataBits::Eight => 8,
            _ => {
                return Err(Error::Unsupported(
                    "Web Serial supports only 7 or 8 data bits",
                ));
            }
        });
        options.set_parity(match settings.parity {
            Parity::None => ParityType::None,
            Parity::Even => ParityType::Even,
            Parity::Odd => ParityType::Odd,
            _ => return Err(Error::Unsupported("Web Serial parity")),
        });
        options.set_stop_bits(match settings.stop_bits {
            StopBits::One => 1,
            StopBits::Two => 2,
            _ => return Err(Error::Unsupported("Web Serial stop bits")),
        });
        options.set_flow_control(match settings.flow_control {
            FlowControl::None => FlowControlType::None,
            FlowControl::RtsCts => FlowControlType::Hardware,
            _ => {
                return Err(Error::Unsupported(
                    "Web Serial cannot apply software flow control",
                ));
            }
        });
        options.set_buffer_size(4096);
        self.close().await?;
        self.port.open(&options).await.map_err(js_error)?;
        let reader = match ReadableStreamDefaultReader::new(&self.port.readable()) {
            Ok(reader) => reader,
            Err(error) => {
                let _ = self.port.close().await;
                return Err(js_error(error));
            }
        };
        let writer = match WritableStreamDefaultWriter::new(&self.port.writable()) {
            Ok(writer) => writer,
            Err(error) => {
                let _ = reader.cancel().await;
                reader.release_lock();
                let _ = self.port.close().await;
                return Err(js_error(error));
            }
        };
        self.open = Some(OpenPort {
            reader,
            writer,
            read: None,
            buffered: Vec::new(),
            offset: 0,
            settings,
        });
        Ok(())
    }
    async fn set_dtr(&mut self, level: bool) -> Result<()> {
        let signals = SerialOutputSignals::new();
        signals.set_data_terminal_ready(level);
        self.signals(&signals).await
    }
    async fn set_rts(&mut self, level: bool) -> Result<()> {
        let signals = SerialOutputSignals::new();
        signals.set_request_to_send(level);
        self.signals(&signals).await
    }
    async fn send_break(&mut self, duration: Duration) -> Result<()> {
        let signals = SerialOutputSignals::new();
        signals.set_break(true);
        self.signals(&signals).await?;
        sleep(duration).await.map_err(js_error)?;
        signals.set_break(false);
        self.signals(&signals).await
    }
}

async fn close_port(port: &SerialPort, open: OpenPort) -> Result<()> {
    let read = open.reader.cancel().await.map_err(js_error);
    open.reader.release_lock();
    let write = open.writer.close().await.map_err(js_error);
    open.writer.release_lock();
    let closed = port.close().await.map_err(js_error);
    read?;
    write?;
    closed?;
    Ok(())
}
impl Drop for WebSerialStream {
    fn drop(&mut self) {
        if let Some(open) = self.open.take() {
            let port = self.port.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let _ = close_port(&port, open).await;
            });
        }
    }
}
