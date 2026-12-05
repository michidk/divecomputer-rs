//! Synthetic replay infrastructure, shared by the three Cressi integration tests.
#![allow(dead_code, clippy::unused_async_trait_impl)]
use core::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
use divecomputer_core::{
    Error, Result,
    transport::{ByteStream, Clock, DataBits, FlowControl, Parity, SerialSettings, StopBits},
};
use divecomputer_protocol::cressi_goa::SerialPort;
use std::{collections::VecDeque, vec::Vec};
pub(crate) fn run<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
}
pub(crate) struct Timer;
impl Clock for Timer {
    async fn sleep(&self, _: Duration) {}
}
pub(crate) struct Replay {
    pub(crate) exchanges: VecDeque<(Vec<u8>, Vec<u8>)>,
    pub(crate) input: VecDeque<u8>,
    pub(crate) configurations: Vec<(u32, bool, bool)>,
}
impl Replay {
    pub(crate) fn new(exchanges: Vec<(Vec<u8>, Vec<u8>)>) -> Self {
        Self {
            exchanges: exchanges.into(),
            input: VecDeque::new(),
            configurations: Vec::new(),
        }
    }
    pub(crate) fn finished(&self) {
        assert!(self.exchanges.is_empty());
        assert!(self.input.is_empty());
    }
}
impl ByteStream for Replay {
    async fn read(&mut self, buf: &mut [u8], _: Duration) -> Result<usize> {
        let dest = buf.first_mut().ok_or(Error::Disconnected)?;
        *dest = self.input.pop_front().ok_or(Error::Timeout)?;
        Ok(1)
    }
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        assert!(self.input.is_empty());
        let (expected, response) = self.exchanges.pop_front().ok_or(Error::Disconnected)?;
        assert_eq!(expected, data);
        self.input.extend(response);
        Ok(())
    }
    async fn purge(&mut self) -> Result<()> {
        self.input.clear();
        Ok(())
    }
}
impl SerialPort for Replay {
    async fn configure(&mut self, settings: SerialSettings) -> Result<()> {
        assert_eq!(settings.data_bits, DataBits::Eight);
        assert_eq!(settings.parity, Parity::None);
        assert_eq!(settings.stop_bits, StopBits::One);
        assert_eq!(settings.flow_control, FlowControl::None);
        self.configurations
            .push((settings.baud_rate(), false, false));
        Ok(())
    }
    async fn set_dtr(&mut self, level: bool) -> Result<()> {
        self.configurations.last_mut().ok_or(Error::Disconnected)?.1 = level;
        Ok(())
    }
    async fn set_rts(&mut self, level: bool) -> Result<()> {
        self.configurations.last_mut().ok_or(Error::Disconnected)?.2 = level;
        Ok(())
    }
    async fn send_break(&mut self, _: Duration) -> Result<()> {
        Err(Error::Unsupported("Cressi replay has no break operation"))
    }
}
