//! Synthetic byte streams: one-byte fragmentation and explicit timeout delimiters.
#![allow(dead_code)]
use divecomputer_core::{
    Error, Result,
    transport::{ByteStream, Clock, SerialControl, SerialSettings},
};
use std::{
    collections::VecDeque,
    future::Future,
    ops::ControlFlow,
    pin::pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
    time::Duration,
};
pub(crate) fn run<F: Future>(future: F) -> F::Output {
    let mut f = pin!(future);
    match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("replay cannot wait"),
    }
}
pub(crate) struct NoDelay;
impl Clock for NoDelay {
    async fn sleep(&self, _: Duration) {}
}
pub(crate) enum Reply {
    Bytes(Vec<u8>),
    Timeout,
}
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
#[derive(Default)]
pub(crate) struct State {
    pub(crate) dtr: Vec<bool>,
    pub(crate) rts: Vec<bool>,
    pub(crate) settings: Vec<SerialSettings>,
}
pub(crate) struct Replay {
    pub(crate) steps: VecDeque<Step>,
    incoming: VecDeque<Reply>,
    pub(crate) state: Arc<Mutex<State>>,
}
impl Replay {
    pub(crate) fn new(steps: Vec<Step>) -> Self {
        Self {
            steps: steps.into(),
            incoming: VecDeque::new(),
            state: Arc::default(),
        }
    }
    pub(crate) fn done(&self) {
        assert!(self.steps.is_empty());
        assert!(self.incoming.is_empty());
    }
}
impl ByteStream for Replay {
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        let step = self.steps.pop_front().expect("unexpected write");
        assert_eq!(data, step.write);
        assert!(self.incoming.is_empty(), "write before draining reply");
        self.incoming.extend(step.reply);
        Ok(())
    }
    async fn read(&mut self, buf: &mut [u8], _: Duration) -> Result<usize> {
        match self.incoming.pop_front() {
            Some(Reply::Timeout) | None => Err(Error::Timeout),
            Some(Reply::Bytes(mut bytes)) => {
                if bytes.is_empty() {
                    return Ok(0);
                }
                buf[0] = bytes.remove(0);
                if !bytes.is_empty() {
                    self.incoming.push_front(Reply::Bytes(bytes));
                }
                Ok(1)
            }
        }
    }
    async fn purge(&mut self) -> Result<()> {
        Ok(())
    }
}
impl SerialControl for Replay {
    async fn configure(&mut self, settings: SerialSettings) -> Result<()> {
        self.state.lock().unwrap().settings.push(settings);
        Ok(())
    }
    async fn set_dtr(&mut self, b: bool) -> Result<()> {
        self.state.lock().unwrap().dtr.push(b);
        Ok(())
    }
    async fn set_rts(&mut self, b: bool) -> Result<()> {
        self.state.lock().unwrap().rts.push(b);
        Ok(())
    }
    async fn send_break(&mut self, _: Duration) -> Result<()> {
        Ok(())
    }
}
pub(crate) fn cancelled<T>(_: T) -> ControlFlow<()> {
    ControlFlow::Break(())
}
