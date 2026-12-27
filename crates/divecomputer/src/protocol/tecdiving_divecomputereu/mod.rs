//! Tecdiving serial/SPP protocol and pure big-endian log parser.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/tecdiving-divecomputereu.html).
use crate::DownloadOutcome;
use crate::civil::datetime;
use crate::download::Delivery;
use crate::error::invalid;
use crate::{
    Result,
    bytes::Reader,
    dive::{Dive, RawDive, Sample},
    frame::encode_xmodem32,
    transport::{ByteStream, Clock},
    units::{Depth, Pressure, Temperature},
};
use alloc::vec::Vec;
use core::{ops::ControlFlow, time::Duration};
/// Connected stream session. Configure a real serial adapter for 115200 8N1 externally.
pub struct Session<S, C> {
    stream: S,
    clock: C,
    serial: u32,
    ready: bool,
    max_samples: u32,
}
impl<S: ByteStream, C: Clock> Session<S, C> {
    /// Initializes the device and validates the 56-byte identity.
    /// `max_samples` bounds the device-controlled profile allocation.
    ///
    /// # Errors
    /// Rejects zero sample limits and malformed identity replies or transport errors.
    pub async fn connect(mut stream: S, clock: C, max_samples: u32) -> Result<Self> {
        if max_samples == 0 {
            return Err(invalid("zero sample limit"));
        }
        clock.sleep(Duration::from_millis(100)).await;
        stream.purge().await?;
        let mut session = Self {
            stream,
            clock,
            serial: 0,
            ready: false,
            max_samples,
        };
        session.send(0x53, &[]).await?;
        let identity = session.receive(0x56, 56).await?;
        if identity.len() != 56 {
            return Err(invalid("identity length"));
        }
        let r = Reader::new(&identity);
        session.serial = (u32::from(r.u16_be(0x22)?) << 16) | u32::from(r.u16_be(0x26)?);
        session.ready = true;
        Ok(session)
    }
    /// Combined high/low half serial from the init response.
    #[must_use]
    pub const fn serial(&self) -> u32 {
        self.serial
    }
    async fn send(&mut self, command: u8, payload: &[u8]) -> Result<()> {
        self.clock.sleep(Duration::from_millis(300)).await;
        self.stream
            .write(&encode_xmodem32(command, payload, 2)?)
            .await
    }
    async fn receive(&mut self, command: u8, maximum: usize) -> Result<Vec<u8>> {
        crate::frame::read_xmodem32(&mut self.stream, command, maximum).await
    }
    async fn logbook(&mut self) -> Result<Vec<u8>> {
        self.send(0x57, &[]).await?;
        let log = self.receive(0x57, 458_747).await?;
        if log.len()
            != usize::from(Reader::new(&log).u16_be(0)?)
                .saturating_mul(7)
                .saturating_add(2)
        {
            return Err(invalid("logbook count"));
        }
        Ok(log)
    }
    async fn record(&mut self, index: u16, summary: &[u8]) -> Result<RawDive> {
        self.send(0x58, &index.to_be_bytes()).await?;
        let mut data = self.receive(0x51, 100).await?;
        let r = Reader::new(&data);
        if data.len() != 100 || r.slice(0, 7)? != summary {
            return Err(invalid("dive header/summary mismatch"));
        }
        let count = r.u32_be(0x24)?;
        if count > self.max_samples {
            return Err(invalid("sample count exceeds host limit"));
        }
        let length = usize::try_from(count)
            .ok()
            .and_then(|v| v.checked_mul(8))
            .and_then(|v| v.checked_add(100))
            .ok_or_else(|| invalid("profile length overflow"))?;
        while data.len() < length {
            let need = length.saturating_sub(data.len()).min(8000);
            let chunk = self.receive(0x52, need).await?;
            if chunk.len() != need {
                return Err(invalid("profile chunk length"));
            }
            data.extend(chunk);
        }
        Ok(RawDive::new(summary.to_vec(), data))
    }
    /// Downloads newest-first using seven-byte summary fingerprints.
    /// A callback break prevents the next dive request. Errors poison the session.
    ///
    /// # Errors
    /// Rejects reuse after failure, malformed fingerprints and invalid replies/counts.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let delivery = Delivery::new(cancelled, on_dive);
        if !self.ready {
            return Err(invalid("failed session"));
        }
        if fingerprint.is_some_and(|v| v.len() != 7) {
            return Err(invalid("fingerprint length"));
        }
        self.ready = false;
        let log = self.logbook().await?;
        for (i, summary) in Reader::new(&log)
            .slice(2, log.len().saturating_sub(2))?
            .as_chunks::<7>()
            .0
            .iter()
            .enumerate()
        {
            if fingerprint == Some(summary) {
                break;
            }
            let index = u16::try_from(i.saturating_add(1)).map_err(|_| invalid("logbook index"))?;
            if delivery.push(self.record(index, summary).await?).is_break() {
                break;
            }
        }
        self.ready = true;
        Ok(delivery.finish())
    }
    /// Sends exit even after failure and returns the link.
    ///
    /// # Errors
    /// Propagates transport failures.
    pub async fn close(mut self) -> Result<S> {
        self.send(0x59, &[]).await?;
        Ok(self.stream)
    }
}
/// Parses a complete 100-byte header and eight-byte sample sequence.
/// Undocumented gas/mode fields stay absent. Local calendar time has no UTC offset.
///
/// # Errors
/// Rejects sample count/length mismatch, invalid calendars and zero sample intervals.
pub fn parse(data: &[u8]) -> Result<Dive> {
    let r = Reader::new(data);
    let count = usize::try_from(r.u32_be(0x24)?).map_err(|_| invalid("sample count"))?;
    if count.checked_mul(8).and_then(|v| v.checked_add(100)) != Some(data.len()) {
        return Err(invalid("record length"));
    }
    let interval = r.u8(0x2f)?;
    if interval == 0 {
        return Err(invalid("sample interval"));
    }
    let field = |offset| -> Result<i8> {
        i8::try_from(r.u8(offset)?).map_err(|_| invalid("calendar field"))
    };
    let start = datetime(
        2000i16.saturating_add(i16::from(r.u8(2)?)),
        field(3)?,
        field(4)?,
        field(5)?,
        field(6)?,
        field(7)?,
    )?;
    let signed = |offset| -> Result<f64> { Ok(f64::from(i8::from_ne_bytes([r.u8(offset)?]))) };
    let mut dive = Dive::default();
    dive.start = Some(start);
    dive.device.brand = Some("Tecdiving".into());
    dive.device.model = Some("DiveComputer.eu".into());
    dive.surface_pressure = Some(Pressure::from_bar(f64::from(r.u16_be(0x0e)?) / 1000.0));
    dive.duration = Some(Duration::from_secs(
        u64::from(r.u16_be(0x17)?).saturating_mul(60),
    ));
    dive.avg_depth = Some(Depth::from_metres(f64::from(r.u16_be(0x1b)?) / 100.0));
    dive.max_depth = Some(Depth::from_metres(f64::from(r.u16_be(0x1d)?) / 10.0));
    dive.min_temperature = Some(Temperature::from_celsius(signed(0x29)?));
    dive.max_temperature = Some(Temperature::from_celsius(signed(0x2a)?));
    for (i, bytes) in Reader::new(data)
        .slice(100, count.saturating_mul(8))?
        .as_chunks::<8>()
        .0
        .iter()
        .enumerate()
    {
        let s = Reader::new(bytes);
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(
            u64::try_from(i)
                .map_err(|_| invalid("sample count"))?
                .saturating_add(1)
                .saturating_mul(u64::from(interval)),
        );
        sample.temperature = Some(Temperature::from_celsius(f64::from(i8::from_ne_bytes([
            s.u8(0)?
        ]))));
        sample.ppo2 = Some(Pressure::from_bar(f64::from(s.u8(1)?) / 10.0));
        sample.depth = Some(Depth::from_metres(f64::from(s.u16_be(2)?) / 10.0));
        sample.setpoint = Some(Pressure::from_bar(f64::from(s.u8(4)?) / 10.0));
        dive.samples.push(sample);
    }
    Ok(dive)
}
