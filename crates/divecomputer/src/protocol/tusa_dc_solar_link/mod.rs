//! Provisional Tusa IQ1204 / Scubapro Z1 protocol.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/tusa-dc-solar-link.html).
//! Index offsets and marker interpretation require explicit caller choices because
//! the available source does not establish them for every device.
use crate::DownloadOutcome;
use crate::civil::datetime;
use crate::download::Delivery;
use crate::error::invalid;
use crate::{
    Error, Result,
    bytes::Reader,
    dive::{Dive, Event, EventKind, GasMix, RawDive, Sample},
    transport::{Clock, PacketLink},
    units::{Depth, GasFraction, Temperature},
};
use alloc::{format, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
/// Writes to the distinct session-control characteristic, without response.
#[allow(async_fn_in_trait)]
pub trait ControlLink: PacketLink {
    /// Writes one session control byte (`01` start or `02` end).
    ///
    /// # Errors
    /// Propagates control-characteristic or transport errors.
    async fn control(&mut self, value: u8) -> Result<()>;
}
/// Solar session adapter over a transport with a shared-inbox control channel.
/// Pass a borrowed transport to retain ownership for awaited cleanup on errors.
pub struct AuxiliaryLink<L>(L);
impl<L> AuxiliaryLink<L> {
    /// Wraps an already subscribed transport. This does not start a session.
    #[must_use]
    pub const fn new(link: L) -> Self {
        Self(link)
    }
    /// Returns the transport for host cleanup.
    #[must_use]
    pub fn into_inner(self) -> L {
        self.0
    }
}
impl<L: crate::transport::AuxiliaryPacketLink> PacketLink for AuxiliaryLink<L> {
    fn max_packet_len(&self) -> usize {
        self.0.max_packet_len()
    }
    async fn send(&mut self, packet: &[u8]) -> Result<()> {
        self.0.send(packet).await
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Vec<u8>> {
        self.0.receive(timeout).await
    }
    async fn purge(&mut self) -> Result<()> {
        self.0.purge().await
    }
}
impl<L: crate::transport::AuxiliaryPacketLink> ControlLink for AuxiliaryLink<L> {
    async fn control(&mut self, value: u8) -> Result<()> {
        self.0.send_auxiliary(&[value]).await
    }
}
/// Model-specific index and record prefixes.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Model {
    /// Tusa IQ1204, five-byte index entries.
    Iq1204,
    /// Scubapro Z1, eight-byte entries and an eight-byte record prefix.
    Z1,
}
impl Model {
    const fn entry_size(self) -> usize {
        match self {
            Self::Iq1204 => 5,
            Self::Z1 => 8,
        }
    }
}
/// Caller-selected treatment of undocumented 50xx profile markers.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Markers {
    /// Preserve the observed numeric interpretation and emit a vendor event.
    Retain,
    /// Skip the marker's measurements, while keeping its elapsed sample slot.
    Skip,
}
/// Validated encoded notification line. Encoding carries a length but no checksum.
///
/// # Errors
/// Rejects invalid hexadecimal lengths, truncated groups, nonprintable characters,
/// misplaced terminators and decoded output longer than `maximum`.
pub fn decode(line: &[u8], maximum: usize) -> Result<Vec<u8>> {
    let r = Reader::new(line);
    let length = core::str::from_utf8(r.slice(1, 4)?)
        .ok()
        .and_then(|s| usize::from_str_radix(s, 16).ok())
        .ok_or_else(|| invalid("encoded length"))?;
    if length > maximum || line.last() != Some(&13) {
        return Err(invalid("reply length or terminator"));
    }
    let encoded = r.slice(5, line.len().saturating_sub(6))?;
    let needed = length
        .saturating_add(2)
        .checked_div(3)
        .ok_or_else(|| invalid("encoded width"))?
        .saturating_mul(4);
    if encoded.len() != needed {
        return Err(invalid("encoded character count"));
    }
    let mut output = Vec::with_capacity(length);
    for chars in encoded.as_chunks::<4>().0 {
        let mut values = [0u8; 4];
        for (output, input) in values.iter_mut().zip(chars) {
            if !(0x20..=0x7e).contains(input) {
                return Err(invalid("nonprintable encoded character"));
            }
            *output = input.saturating_sub(0x20) & 0x3f;
        }
        let [first, second, third, fourth] = values;
        output.extend([
            (first << 2) | (second >> 4),
            ((second & 15) << 4) | (third >> 2),
            ((third & 3) << 6) | fourth,
        ]);
    }
    output.truncate(length);
    Ok(output)
}
/// Session with explicit model, unconfirmed index entry offset and decoded byte limit.
pub struct Session<P> {
    link: P,
    model: Model,
    index_offset: usize,
    limit: usize,
    ready: bool,
}
impl<P: ControlLink> Session<P> {
    /// Purges input, starts the control channel and waits 100 ms.
    /// `index_offset` is deliberately required; byte one is plausible but unconfirmed.
    ///
    /// # Errors
    /// Rejects offset zero and byte limits below a header; propagates link errors.
    pub async fn connect(
        mut link: P,
        clock: impl Clock,
        model: Model,
        index_offset: usize,
        limit: usize,
    ) -> Result<Self> {
        if index_offset == 0 || limit < 24 {
            return Err(invalid("index offset or reply limit"));
        }
        link.purge().await?;
        link.control(1).await?;
        clock.sleep(Duration::from_millis(100)).await;
        Ok(Self {
            link,
            model,
            index_offset,
            limit,
            ready: true,
        })
    }
    async fn reply(&mut self, command: &[u8]) -> Result<Vec<u8>> {
        self.link.send(command).await?;
        let mut line = Vec::new();
        let mut idle = 0u8;
        loop {
            let packet = match self.link.receive(Duration::from_millis(600)).await {
                Err(Error::Timeout) if idle < 19 => {
                    idle = idle.saturating_add(1);
                    continue;
                }
                result => result?,
            };
            idle = 0;
            if packet.is_empty() {
                return Err(invalid("empty notification"));
            }
            let maximum = self
                .limit
                .saturating_add(2)
                .saturating_mul(4)
                .checked_div(3)
                .ok_or_else(|| invalid("line limit"))?
                .saturating_add(6);
            if line
                .len()
                .checked_add(packet.len())
                .is_none_or(|n| n > maximum)
            {
                return Err(invalid("encoded reply limit"));
            }
            line.extend(packet);
            if let Some(index) = line.iter().position(|b| *b == 13) {
                if index.saturating_add(1) != line.len() {
                    return Err(invalid("bytes after reply terminator"));
                }
                return decode(&line, self.limit);
            }
        }
    }
    /// Downloads dated index entries newest first and requires returned dates to match.
    /// Fingerprints are the five date bytes in the index. Errors poison the session.
    ///
    /// # Errors
    /// Rejects inferred-layout mismatches, invalid dates, malformed replies and limits.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<DownloadOutcome> {
        let fingerprint = crate::download::fingerprint::<5>(fingerprint)?;
        let delivery = Delivery::new(cancelled, on_dive);
        if !self.ready {
            return Err(invalid("failed session"));
        }
        let known = fingerprint.map(|v| date(&v, false)).transpose()?;
        self.ready = false;
        let data = self.reply(&[0x69, 13, 0, 0, 0]).await?;
        let r = Reader::new(&data);
        let count = usize::from(r.u8(0)?);
        let size = self.model.entry_size();
        if data.len() != self.index_offset.saturating_add(count.saturating_mul(size)) {
            return Err(invalid("explicit index layout does not match response"));
        }
        let mut entries = Vec::new();
        for (i, entry) in r
            .slice(self.index_offset, count.saturating_mul(size))?
            .chunks_exact(size)
            .enumerate()
        {
            let mark = Reader::new(entry).field::<5>(0)?;
            let start = date(&mark, false)?;
            if known.is_none_or(|value| start > value) {
                entries.push((start, i, mark));
            }
        }
        entries.sort_by_key(|entry| core::cmp::Reverse(entry.0));
        for (_, i, mark) in entries {
            let number = u8::try_from(i.saturating_add(1)).map_err(|_| invalid("dive index"))?;
            let request = format!("l{number:02X}\r\0\0\0");
            let raw = self.reply(request.as_bytes()).await?;
            let offset = match self.model {
                Model::Iq1204 => 0,
                Model::Z1 => 8,
            };
            if date(Reader::new(&raw).slice(offset, 5)?, true)? != date(&mark, false)? {
                return Err(invalid("returned dive date differs from index"));
            }
            if delivery.push(RawDive::new(mark.to_vec(), raw)).is_break() {
                break;
            }
        }
        self.ready = true;
        Ok(delivery.finish())
    }
    /// Ends the control session even after a failed download.
    ///
    /// # Errors
    /// Propagates control-characteristic errors.
    pub async fn close(mut self) -> Result<P> {
        self.link.control(2).await?;
        Ok(self.link)
    }
}
fn date(data: &[u8], masked: bool) -> Result<jiff::civil::DateTime> {
    let r = Reader::new(data);
    let masks = if masked {
        [0x0f, 0x1f, 0x1f, 0x3f]
    } else {
        [0xff; 4]
    };
    let mut fields = [0i8; 4];
    for (i, (field, mask)) in fields.iter_mut().zip(masks).enumerate() {
        *field =
            i8::try_from(r.u8(i.saturating_add(1))? & mask).map_err(|_| invalid("date field"))?;
    }
    let [month, day, hour, minute] = fields;
    datetime(
        2000i16.saturating_add(i16::from(r.u8(0)?)),
        month,
        day,
        hour,
        minute,
        0,
    )
}
/// Parses the provisional documented header/sample interpretation with explicit marker policy.
/// Uncertain temperature/depth offsets follow the specification and require real captures
/// before claiming device compatibility. Raw bytes remain available to the host.
///
/// # Errors
/// Rejects malformed header/sample lengths, zero intervals, invalid dates/gases and duration.
pub fn parse(data: &[u8], model: Model, markers: Markers) -> Result<Dive> {
    let offset = match model {
        Model::Iq1204 => 0,
        Model::Z1 => 8,
    };
    let data = data
        .get(offset..)
        .ok_or_else(|| invalid("model record prefix"))?;
    let r = Reader::new(data);
    r.slice(0, 24)?;
    if data.len().saturating_sub(24) % 4 != 0 || r.u8(15)? == 0 || r.u8(6)? >= 60 {
        return Err(invalid("record geometry or duration"));
    }
    let mut dive = Dive::default();
    dive.start = Some(date(data, true)?);
    dive.device.brand = Some(
        match model {
            Model::Iq1204 => "Tusa",
            Model::Z1 => "Scubapro",
        }
        .into(),
    );
    dive.device.model = Some(
        match model {
            Model::Iq1204 => "DC Solar Link",
            Model::Z1 => "Z1",
        }
        .into(),
    );
    dive.duration = Some(Duration::from_secs(
        (u64::from(r.u8(5)?)
            .saturating_mul(60)
            .saturating_add(u64::from(r.u8(6)?)))
        .saturating_mul(60),
    ));
    dive.max_depth = Some(Depth::from_metres(f64::from(r.u16_be(8)?) / 10.0));
    dive.avg_depth = Some(Depth::from_metres(f64::from(r.u16_be(13)?) / 10.0));
    let temp = (u16::from((r.u8(11)? >> 1) & 1) << 8) | u16::from(r.u8(12)?);
    dive.min_temperature = Some(Temperature::from_celsius(
        f64::from(temp.saturating_add(56)) / 10.0,
    ));
    for oxygen in r.slice(18, 4)? {
        if *oxygen > 100 {
            return Err(invalid("oxygen percent"));
        }
        dive.gas_mixes.push(GasMix::new(
            GasFraction::from_percent(f64::from(*oxygen)),
            GasFraction::from_percent(0.0),
            None,
        ));
    }
    let mut previous = None;
    for (i, bytes) in data
        .get(24..)
        .ok_or_else(|| invalid("samples"))?
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
    {
        let s = Reader::new(bytes);
        let word = s.u16_be(0)?;
        let time = Duration::from_secs(
            u64::try_from(i)
                .map_err(|_| invalid("sample count"))?
                .saturating_add(1)
                .saturating_mul(u64::from(r.u8(15)?)),
        );
        if word & 0xff00 == 0x5000 {
            dive.events.push(Event::new(
                time,
                EventKind::Vendor {
                    code: 0x5000,
                    value: u32::from(word),
                },
            ));
            if matches!(markers, Markers::Skip) {
                continue;
            }
        }
        let gas = usize::from(((word >> 10) & 3).saturating_sub(1));
        let mut sample = Sample::default();
        sample.time = time;
        sample.depth = Some(Depth::from_metres(
            f64::from(word & if i == 0 { 0xff } else { 0x03ff }) / 10.0,
        ));
        let temperature = ((word >> 5) & 0x0100) | u16::from(s.u8(2)?);
        if temperature > 1 {
            sample.temperature = Some(Temperature::from_celsius(
                f64::from(temperature.saturating_add(56)) / 10.0,
            ));
        }
        if previous != Some(gas) {
            dive.events
                .push(Event::new(time, EventKind::GasSwitch { gas_mix: gas }));
            previous = Some(gas);
        }
        dive.samples.push(sample);
    }
    Ok(dive)
}
