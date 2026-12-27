//! Shared synthetic transports, clocks and an executor for the integration tests.
//! Each test crate uses a subset, so unused items are expected.
#![allow(
    dead_code,
    clippy::unused_async_trait_impl,
    clippy::panic,
    clippy::unwrap_used
)]
use divecomputer::{
    Error, Result,
    transport::{
        ByteStream, Clock, DataBits, FlowControl, Parity, SerialControl, SerialSettings, StopBits,
    },
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    future::Future,
    ops::ControlFlow,
    pin::pin,
    rc::Rc,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
    time::Duration,
};

/// Drives a future whose synthetic transports never wait for real I/O.
///
/// # Panics
/// If the future is still pending after a generous number of polls.
pub(crate) fn run<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    for _ in 0..100_000 {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
    panic!("synthetic transport blocked");
}

/// A clock whose sleeps return immediately.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct NoDelay;
impl Clock for NoDelay {
    async fn sleep(&self, _: Duration) {}
}

/// A clock that records every requested sleep and returns immediately.
#[derive(Clone, Debug, Default)]
pub(crate) struct RecordingClock(pub(crate) Rc<RefCell<Vec<Duration>>>);
impl RecordingClock {
    pub(crate) fn sleeps(&self) -> Vec<Duration> {
        self.0.borrow().clone()
    }
}
impl Clock for RecordingClock {
    async fn sleep(&self, duration: Duration) {
        self.0.borrow_mut().push(duration);
    }
}

/// Moves up to `limit` queued bytes into `out`, simulating fragmented reads.
pub(crate) fn drain(queue: &mut VecDeque<u8>, out: &mut [u8], limit: usize) -> usize {
    let count = out.len().min(queue.len()).min(limit);
    for (slot, byte) in out.iter_mut().zip(queue.drain(..count)) {
        *slot = byte;
    }
    count
}

/// A stream that checks each write against the expected commands and serves the
/// preloaded input in `chunk`-byte fragments, timing out once it is empty.
pub(crate) struct Scripted {
    pub(crate) input: VecDeque<u8>,
    pub(crate) expected: VecDeque<Vec<u8>>,
    pub(crate) chunk: usize,
}
impl Scripted {
    pub(crate) fn new(
        input: impl Into<VecDeque<u8>>,
        expected: impl Into<VecDeque<Vec<u8>>>,
        chunk: usize,
    ) -> Self {
        Self {
            input: input.into(),
            expected: expected.into(),
            chunk,
        }
    }
}
impl ByteStream for Scripted {
    async fn read(&mut self, out: &mut [u8], _: Duration) -> Result<usize> {
        match drain(&mut self.input, out, self.chunk) {
            0 => Err(Error::Timeout),
            count => Ok(count),
        }
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        assert_eq!(Some(data.to_vec()), self.expected.pop_front());
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        Ok(())
    }
}

/// What a [`Replay`] delivers after a write.
#[derive(Clone)]
pub(crate) enum Reply {
    Bytes(Vec<u8>),
    /// One read times out here, delimiting a response.
    Timeout,
}

/// One expected host write and the device's replies to it.
#[derive(Clone)]
pub(crate) struct Step {
    pub(crate) write: Vec<u8>,
    pub(crate) reply: Vec<Reply>,
}
pub(crate) fn step(write: &[u8], reply: &[u8]) -> Step {
    Step {
        write: write.to_vec(),
        reply: vec![Reply::Bytes(reply.to_vec())],
    }
}
impl From<(Vec<u8>, Vec<u8>)> for Step {
    /// An empty reply queues nothing.
    fn from((write, reply): (Vec<u8>, Vec<u8>)) -> Self {
        let reply = if reply.is_empty() {
            Vec::new()
        } else {
            vec![Reply::Bytes(reply)]
        };
        Self { write, reply }
    }
}

/// A serial-line control operation recorded by [`Replay`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Line {
    Configure(SerialSettings),
    Dtr(bool),
    Rts(bool),
    Break(Duration),
}

/// Serial control history shared with the test after the session takes the stream.
#[derive(Default)]
pub(crate) struct SerialLog(pub(crate) Vec<Line>);
impl SerialLog {
    pub(crate) fn settings(&self) -> Vec<SerialSettings> {
        self.0
            .iter()
            .filter_map(|line| match line {
                Line::Configure(settings) => Some(*settings),
                _ => None,
            })
            .collect()
    }
    pub(crate) fn dtr(&self) -> Vec<bool> {
        self.0
            .iter()
            .filter_map(|line| match line {
                Line::Dtr(level) => Some(*level),
                _ => None,
            })
            .collect()
    }
    pub(crate) fn rts(&self) -> Vec<bool> {
        self.0
            .iter()
            .filter_map(|line| match line {
                Line::Rts(level) => Some(*level),
                _ => None,
            })
            .collect()
    }
    /// Baud rate with the DTR and RTS levels last set after each configuration.
    pub(crate) fn configurations(&self) -> Vec<(u32, bool, bool)> {
        let mut out: Vec<(u32, bool, bool)> = Vec::new();
        for line in &self.0 {
            match (*line, out.last_mut()) {
                (Line::Configure(settings), _) => out.push((settings.baud_rate(), false, false)),
                (Line::Dtr(level), Some(last)) => last.1 = level,
                (Line::Rts(level), Some(last)) => last.2 = level,
                _ => {}
            }
        }
        out
    }
    /// Asserts every configuration used 8 data bits, no parity, one stop bit, no flow control.
    pub(crate) fn assert_8n1(&self) {
        for settings in self.settings() {
            assert_eq!(settings.data_bits, DataBits::Eight);
            assert_eq!(settings.parity, Parity::None);
            assert_eq!(settings.stop_bits, StopBits::One);
            assert_eq!(settings.flow_control, FlowControl::None);
        }
    }
}

/// A lockstep serial replay: every write must match the next step, and its replies
/// are delivered one byte per read.
pub(crate) struct Replay {
    pub(crate) steps: VecDeque<Step>,
    incoming: VecDeque<Reply>,
    pub(crate) serial: Arc<Mutex<SerialLog>>,
}
impl Replay {
    pub(crate) fn new<S: Into<Step>>(steps: impl IntoIterator<Item = S>) -> Self {
        Self {
            steps: steps.into_iter().map(Into::into).collect(),
            incoming: VecDeque::new(),
            serial: Arc::default(),
        }
    }
    /// Asserts that every step ran and every reply byte was read.
    pub(crate) fn finished(&self) {
        assert!(self.steps.is_empty(), "unconsumed steps");
        assert!(self.incoming.is_empty(), "unread replies");
    }
    /// [`Self::finished`], and every serial configuration was 8N1 without flow control.
    pub(crate) fn finished_8n1(&self) {
        self.finished();
        self.serial().assert_8n1();
    }
    pub(crate) fn serial(&self) -> std::sync::MutexGuard<'_, SerialLog> {
        self.serial.lock().unwrap()
    }
    fn log(&self, line: Line) {
        self.serial.lock().unwrap().0.push(line);
    }
}
impl ByteStream for Replay {
    async fn read(&mut self, buf: &mut [u8], _: Duration) -> Result<usize> {
        let slot = buf.first_mut().ok_or(Error::Disconnected)?;
        match self.incoming.pop_front() {
            Some(Reply::Timeout) | None => Err(Error::Timeout),
            Some(Reply::Bytes(mut bytes)) => {
                if bytes.is_empty() {
                    return Ok(0);
                }
                *slot = bytes.remove(0);
                if !bytes.is_empty() {
                    self.incoming.push_front(Reply::Bytes(bytes));
                }
                Ok(1)
            }
        }
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        assert!(self.incoming.is_empty(), "write before draining reply");
        let step = self.steps.pop_front().ok_or(Error::Disconnected)?;
        assert_eq!(data, step.write);
        self.incoming.extend(step.reply);
        Ok(())
    }
    /// Keeps queued replies: sessions purge between a command and its reply, and the
    /// lockstep write check already rejects stale input.
    async fn purge(&mut self) -> Result<()> {
        Ok(())
    }
}
impl SerialControl for Replay {
    async fn configure(&mut self, settings: SerialSettings) -> Result<()> {
        self.log(Line::Configure(settings));
        Ok(())
    }
    async fn set_dtr(&mut self, level: bool) -> Result<()> {
        self.log(Line::Dtr(level));
        Ok(())
    }
    async fn set_rts(&mut self, level: bool) -> Result<()> {
        self.log(Line::Rts(level));
        Ok(())
    }
    async fn send_break(&mut self, duration: Duration) -> Result<()> {
        self.log(Line::Break(duration));
        Ok(())
    }
}

/// A download consumer that stops at the first dive.
pub(crate) fn stop<T>(_: T) -> ControlFlow<()> {
    ControlFlow::Break(())
}

/// A download consumer that appends every dive to `into`.
pub(crate) fn collect<T>(into: &mut Vec<T>) -> impl FnMut(T) -> ControlFlow<()> + '_ {
    move |item| {
        into.push(item);
        ControlFlow::Continue(())
    }
}

/// A cancellation check that never cancels.
pub(crate) fn never() -> bool {
    false
}

/// Evaluates a download call with a collecting consumer bound to the named sink and
/// returns the delivered dives: `collected!(|sink| run(session.download(None, never, sink)))`.
#[allow(unused_macros)]
macro_rules! collected {
    (|$sink:ident| $call:expr) => {{
        let mut dives = Vec::new();
        let $sink = $crate::common::collect(&mut dives);
        let result = $call;
        result.map(|_| dives)
    }};
}
#[allow(unused_imports)]
pub(crate) use collected;
