//! `NiTek` Q whole-memory serial download and tagged profile decoder.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/diverite-nitekq.html).
#![forbid(unsafe_code)]
// Memory ranges are checked before arithmetic; profile cursors remain within 32 KiB.
#![allow(clippy::arithmetic_side_effects)]
use alloc::{format, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
use divecomputer_core::{
    Error, Result,
    bytes::Reader,
    dive::{Dive, DiveMode, Event, EventKind, GasMix, RawDive, Sample},
    ring::Ring,
    transport::{Clock, SerialControl, SerialSettings, read_exact},
    units::{Depth, GasFraction, Pressure},
};
const MEMORY_SIZE: usize = 32768;
const RING_START: u32 = 0x3e8;
const RING_END: u32 = 0x8000;
const TIMEOUT: Duration = Duration::from_secs(1);
fn invalid(s: &str) -> Error {
    Error::Protocol(format!("NiTek Q: {s}"))
}
/// Device's complete handshake block. Bytes not understood stay available.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// Serial reported as a big-endian u32 at offset 0x0a.
    pub serial: u32,
    /// Complete 32-byte identity response.
    pub raw: [u8; 32],
}
/// Complete upload response and memory, including every undecoded checksum byte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryImage {
    /// Full 258-byte U response. Its purpose/checksum are unknown.
    pub upload: [u8; 258],
    /// Concatenated 128 data blocks.
    pub memory: Vec<u8>,
    /// Two trailing bytes for each 256-byte memory block, in wire order.
    pub checksums: Vec<[u8; 2]>,
}
/// Serial session. The unknown block integrity algorithm cannot be validated.
pub struct Session<S, C> {
    stream: S,
    _clock: C,
    identity: Identity,
    failed: bool,
}
impl<S: SerialControl, C: Clock> Session<S, C> {
    /// Configures 9600 8N1, settles/purges and performs the H handshake.
    /// # Errors
    /// Returns transport failures or truncated identity errors. Attempts D on failure.
    pub async fn open(mut stream: S, clock: C) -> Result<Self> {
        let result = async {
            stream.configure(SerialSettings::new(9600)?).await?;
            clock.sleep(Duration::from_millis(100)).await;
            stream.purge().await?;
            stream.write(&[0x48]).await?;
            let mut raw = [0; 32];
            read_exact(&mut stream, &mut raw, TIMEOUT).await?;
            Ok(Identity {
                serial: Reader::new(&raw).u32_be(0x0a)?,
                raw,
            })
        }
        .await;
        match result {
            Ok(identity) => Ok(Self {
                stream,
                _clock: clock,
                identity,
                failed: false,
            }),
            Err(e) => {
                let _ = stream.write(&[0x44]).await;
                Err(e)
            }
        }
    }
    /// Handshake identity, including uninterpreted bytes.
    pub const fn identity(&self) -> &Identity {
        &self.identity
    }
    /// Performs U, resets with R, then reads all 128 B blocks. Unknown checksum bytes
    /// are retained and never described as validated.
    /// # Errors
    /// Returns transport/truncated response errors. Reconnect after failure.
    pub async fn dump(&mut self) -> Result<MemoryImage> {
        if self.failed {
            return Err(invalid("session failed; reconnect"));
        }
        self.failed = true;
        self.stream.write(&[0x55]).await?;
        let mut upload = [0; 258];
        read_exact(&mut self.stream, &mut upload, TIMEOUT).await?;
        self.stream.write(&[0x52]).await?;
        let mut memory = Vec::with_capacity(MEMORY_SIZE);
        let mut checksums = Vec::with_capacity(128);
        for _ in 0..128 {
            self.stream.write(&[0x42]).await?;
            let mut block = [0; 258];
            read_exact(&mut self.stream, &mut block, TIMEOUT).await?;
            let r = Reader::new(&block);
            memory.extend_from_slice(r.slice(0, 256)?);
            checksums.push(r.field(256)?);
        }
        self.failed = false;
        Ok(MemoryImage {
            upload,
            memory,
            checksums,
        })
    }
    /// Downloads all memory, then emits newest-first dives until a six-byte
    /// fingerprint matches or the callback breaks. Returns the evidence image,
    /// including all block-checksum bytes, even after callback cancellation.
    /// # Errors
    /// Returns download or malformed ring/logbook errors.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        mut on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<MemoryImage> {
        validate_fp(fingerprint)?;
        let image = self.dump().await?;
        for dive in extract(&image.memory, fingerprint)? {
            if on_dive(dive).is_break() {
                break;
            }
        }
        Ok(image)
    }
    /// Sends D and returns the stream, including after earlier failure.
    /// # Errors
    /// Returns backend write errors.
    pub async fn close(mut self) -> Result<S> {
        self.stream.write(&[0x44]).await?;
        Ok(self.stream)
    }
}
fn validate_fp(fp: Option<&[u8]>) -> Result<()> {
    if fp.is_some_and(|f| f.len() != 6) {
        return Err(invalid("fingerprint must contain six bytes"));
    }
    Ok(())
}
/// Extracts up to ten chronological records, preserving each six-byte logbook prefix.
/// # Errors
/// Rejects invalid image length/pointers, overlapping records and fingerprints.
pub fn extract(memory: &[u8], fingerprint: Option<&[u8]>) -> Result<Vec<RawDive>> {
    validate_fp(fingerprint)?;
    if memory.len() != MEMORY_SIZE {
        return Err(invalid("memory size"));
    }
    let r = Reader::new(memory);
    let ring = Ring::new(RING_START, RING_END)?;
    let mut end = u32::from(r.u16_be(0x3e6)?);
    if !ring.contains(end) {
        return Err(invalid("end pointer outside ring"));
    }
    let mut out = Vec::new();
    let mut occupied = 0u32;
    for slot in 0..10 {
        let log = r.slice(0x320 + slot * 6, 6)?;
        if log.iter().all(|b| *b == 0) {
            break;
        }
        let start = u32::from(r.u16_be(0x384 + slot * 2)?);
        if !ring.contains(start) {
            return Err(invalid("profile pointer outside ring"));
        }
        if fingerprint == Some(log) {
            break;
        }
        let n = ring.distance(start, end)?;
        occupied = occupied
            .checked_add(n)
            .ok_or_else(|| invalid("ring occupancy overflow"))?;
        if occupied > ring.len() {
            return Err(invalid("profile records overlap"));
        }
        let mut data = log.to_vec();
        let (a, b) = ring.segments(start, n)?;
        for part in [Some(a), b].into_iter().flatten() {
            let at = usize::try_from(part.start).map_err(|_| invalid("segment start"))?;
            let n =
                usize::try_from(part.end - part.start).map_err(|_| invalid("segment length"))?;
            data.extend_from_slice(r.slice(at, n)?);
        }
        out.push(RawDive::new(log.to_vec(), data));
        end = start;
    }
    Ok(out)
}
/// Parses a chronological logbook prefix followed by tagged profile records.
/// Unknown settings and tag bytes remain in the caller's original raw record.
/// # Errors
/// Rejects invalid dates, unknown/truncated tags, samples before settings/mode,
/// zero intervals, invalid gas mixtures and more than seven distinct gases.
pub fn parse(data: &[u8]) -> Result<Dive> {
    if data.len() > MEMORY_SIZE + 6 {
        return Err(invalid("record exceeds memory"));
    }
    let r = Reader::new(data);
    let cv = |p| -> Result<i8> { i8::try_from(r.u8(p)?).map_err(|_| invalid("date component")) };
    let mut dive = Dive::default();
    dive.device.brand = Some("Dive Rite".into());
    dive.device.model = Some("NiTek Q".into());
    dive.start = Some(
        jiff::civil::DateTime::new(
            2000 + i16::from(r.u8(0)?),
            cv(1)?,
            cv(2)?,
            cv(3)?,
            cv(4)?,
            cv(5)?,
            0,
        )
        .map_err(|_| invalid("local date"))?,
    );
    let mut p = 6;
    let mut settings = None;
    let mut cc = None;
    let mut ever_cc = false;
    let mut elapsed = 0u64;
    let mut max_depth = None::<f64>;
    while p < data.len() {
        if r.u8(p)? == 0xff {
            let kind = r.u8(p + 1)?;
            let n = match kind {
                1 => 27,
                2 | 3 => 2,
                4 => 7,
                _ => return Err(invalid("unknown profile tag")),
            };
            let tag = Reader::new(r.slice(p, n)?);
            match kind {
                1 => {
                    let interval = tag.u8(0x11)?;
                    if interval == 0 {
                        return Err(invalid("zero sample interval"));
                    }
                    settings = Some((tag.u8(0x10)? & 4 != 0, u64::from(interval)));
                }
                2 | 3 => {
                    cc = Some(kind == 3);
                }
                4 => {
                    gas_change(tag, elapsed, &mut dive)?;
                }
                _ => {}
            }
            p += n;
            continue;
        }
        let (metric, interval) = settings.ok_or_else(|| invalid("sample before settings"))?;
        let closed = cc.ok_or_else(|| invalid("sample before mode"))?;
        let raw = r.u16_be(p)?;
        let depth = if metric {
            Depth::from_metres(f64::from(raw) / 10.0)
        } else {
            Depth::from_feet(f64::from(raw) / 10.0)
        };
        let ppo2 = if closed {
            Some(Pressure::from_bar(f64::from(r.u8(p + 2)?) / 100.0))
        } else {
            None
        };
        elapsed = elapsed
            .checked_add(interval)
            .ok_or_else(|| invalid("sample time overflow"))?;
        let mut sample = Sample::default();
        sample.time = Duration::from_secs(elapsed);
        sample.depth = Some(depth);
        sample.ppo2 = ppo2;
        dive.samples.push(sample);
        max_depth = Some(max_depth.map_or(depth.metres(), |v| v.max(depth.metres())));
        ever_cc |= closed;
        p += if closed { 3 } else { 2 };
    }
    dive.mode = Some(if ever_cc {
        DiveMode::ClosedCircuit
    } else {
        DiveMode::OpenCircuit
    });
    dive.duration = Some(Duration::from_secs(elapsed));
    dive.max_depth = max_depth.map(Depth::from_metres);
    Ok(dive)
}

fn gas_change(tag: Reader<'_>, elapsed: u64, dive: &mut Dive) -> Result<()> {
    let oxygen = tag.u8(5)?;
    let helium = tag.u8(6)?;
    if oxygen == 0 || u16::from(oxygen) + u16::from(helium) > 100 {
        return Err(invalid("gas composition"));
    }
    let gas = GasMix::new(
        GasFraction::from_percent(f64::from(oxygen)),
        GasFraction::from_percent(f64::from(helium)),
        None,
    );
    let index = if let Some(i) = dive.gas_mixes.iter().position(|g| *g == gas) {
        i
    } else {
        if dive.gas_mixes.len() >= 7 {
            return Err(invalid("more than seven mixes"));
        }
        dive.gas_mixes.push(gas);
        dive.gas_mixes.len() - 1
    };
    dive.events.push(Event::new(
        Duration::from_secs(elapsed),
        EventKind::GasSwitch { gas_mix: index },
    ));
    Ok(())
}
