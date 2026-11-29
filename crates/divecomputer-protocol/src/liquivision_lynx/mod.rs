//! Liquivision serial memory downloads and pure profile parsing.
//! [Specification](https://michidk.github.io/divecomputer-rs/spec/families/liquivision-lynx.html).
use alloc::{format, vec, vec::Vec};
use core::{ops::ControlFlow, time::Duration};
use divecomputer_core::{
    Error, Result,
    bytes::Reader,
    checksum::{CRC_16_IBM_3740, CRC_32_BZIP2},
    dive::RawDive,
    ring::Ring,
    transport::{ByteStream, Clock, SerialControl, SerialSettings, read_exact},
};
mod parser;
pub use parser::parse;
fn invalid(message: &str) -> Error {
    Error::Protocol(format!("Liquivision: {message}"))
}
const MEMORY_SIZE: usize = 0x0020_0000;
const PROFILE_BEGIN: u32 = 0x0001_9000;
const PROFILE_END: u32 = 0x001f_4000;
/// Documented device models.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Model {
    /// Xen gauge.
    Xen,
    /// Xeo.
    Xeo,
    /// Lynx.
    Lynx,
    /// Kaon.
    Kaon,
}
impl Model {
    fn header(self) -> usize {
        if self == Self::Xen { 80 } else { 96 }
    }
}
/// Explicit sample size for the conflicting extended-format descriptions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SampleLayout {
    /// Four bytes: depth and temperature.
    Compact,
    /// Sixteen bytes, as the model-specific summary states.
    Extended16,
    /// Four bytes plus fourteen unknown bytes, as the sample table states.
    Extended18,
}
impl SampleLayout {
    fn size(self) -> usize {
        match self {
            Self::Compact => 4,
            Self::Extended16 => 16,
            Self::Extended18 => 18,
        }
    }
}
/// Xen's disputed CRC tail coverage. Other models have established exclusion sizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum XenCrc {
    /// Exclude the last two header bytes.
    ExcludeTwo,
    /// Include the entire header tail.
    WholeTail,
}
/// Format context retained alongside raw records; firmware keys are never substituted.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Context {
    /// Device model.
    pub model: Model,
    /// INFO firmware key, used to seed header CRC.
    pub key: u32,
    /// Explicit profile record size.
    pub samples: SampleLayout,
    /// Selected Xen CRC coverage interpretation.
    pub xen_crc: XenCrc,
}
impl Context {
    /// Validates a documented model/key combination without guessing conflicting sample sizes.
    ///
    /// # Errors
    /// Rejects unsupported key/model combinations and compact records for A variants.
    pub fn new(model: Model, key: u32, samples: SampleLayout, xen_crc: XenCrc) -> Result<Self> {
        let matched = match model {
            Model::Xen => matches!(key, 0x8332_1502 | 0x8332_8401 | 0x8332_8402),
            Model::Xeo => matches!(
                key,
                0x1748_5623 | 0x2748_5623 | 0x1748_8401 | 0x2748_8401 | 0x1748_8402 | 0x2748_8402
            ),
            Model::Lynx => matches!(key, 0x6748_8403..=0x6748_8405),
            Model::Kaon => matches!(key, 0x3748_8402 | 0x4748_8402),
        };
        if !matched {
            return Err(Error::Unsupported("Liquivision model/firmware key"));
        }
        let extended = matches!(
            key,
            0x1748_5623 | 0x1748_8401 | 0x1748_8402 | 0x3748_8402 | 0x4748_8402
        );
        if extended == (samples == SampleLayout::Compact) {
            return Err(invalid("sample layout does not match firmware variant"));
        }
        Ok(Self {
            model,
            key,
            samples,
            xen_crc,
        })
    }
    fn excluded(self) -> usize {
        if matches!(self.key, 0x1748_5623 | 0x2748_5623) {
            6
        } else if self.model == Model::Xen && self.xen_crc == XenCrc::WholeTail {
            0
        } else {
            2
        }
    }
}
/// Encodes one fixed 12-character command in the documented 16-byte envelope.
///
/// # Errors
/// Rejects non-ASCII command text or wrong lengths.
pub fn encode_command(text: &[u8]) -> Result<Vec<u8>> {
    if text.len() != 12 || !text.is_ascii() {
        return Err(invalid("command requires twelve ASCII characters"));
    }
    let mut frame = vec![0, 0xb1];
    frame.extend_from_slice(text);
    frame.extend_from_slice(&[0x0b, 0x0e]);
    Ok(frame)
}
/// Encodes an aligned memory-segment read, validating the two-MiB address space.
///
/// # Errors
/// Rejects unaligned or out-of-range addresses.
pub fn segment_command(address: u32) -> Result<Vec<u8>> {
    if address >= 0x0020_0000 || address % 1024 != 0 {
        return Err(invalid("segment address alignment/range"));
    }
    let page = address / 4096;
    let segment = (address % 4096) / 1024;
    encode_command(format!("PAGE{page:03}{page:03}{segment}{segment}").as_bytes())
}
/// Checks C5 framing, exact length and big-endian reply CRC.
///
/// # Errors
/// Rejects truncated, overlong or corrupt replies.
pub fn decode_reply(frame: &[u8], length: usize) -> Result<&[u8]> {
    let reader = Reader::new(frame);
    if frame.len() != length.saturating_add(3) || reader.u8(0)? != 0xc5 {
        return Err(invalid("reply lead/length"));
    }
    let payload = reader.slice(1, length)?;
    if reader.u16_be(length.saturating_add(1))? != CRC_16_IBM_3740.checksum(payload) {
        return Err(invalid("reply CRC"));
    }
    Ok(payload)
}
/// Verifies the original header fingerprint without modifying its bytes.
///
/// # Errors
/// Rejects wrong lengths and firmware-key-seeded CRC mismatches.
pub fn validate_header(header: &[u8], context: &Context) -> Result<()> {
    if header.len() != context.model.header() {
        return Err(invalid("header size"));
    }
    let mut crc = CRC_32_BZIP2.digest();
    crc.update(&context.key.to_le_bytes());
    crc.update(
        Reader::new(header).slice(
            4,
            header
                .len()
                .saturating_sub(context.excluded())
                .saturating_sub(4),
        )?,
    );
    if crc.finalize() != Reader::new(header).u32_le(0)? {
        return Err(invalid("header CRC"));
    }
    Ok(())
}
/// Live serial session with explicit pacing and format context.
pub struct Session<S, C> {
    stream: S,
    clock: C,
    context: Context,
    failed: bool,
    paced: bool,
}
impl<S: ByteStream, C: Clock> Session<S, C> {
    /// Wraps configured 9600 8N1 with DTR/RTS cleared. Set paced for 10-ms byte pacing.
    pub const fn new(stream: S, clock: C, context: Context, paced: bool) -> Self {
        Self {
            stream,
            clock,
            context,
            failed: false,
            paced,
        }
    }
    /// Wakes the device with 6000 AA bytes, then checks INFO against the supplied context.
    /// Returns the uninterpreted 12-byte MOREINFO, preserving serial and ID-limit words.
    ///
    /// # Errors
    /// Rejects failed/interrupted sessions, mismatched INFO and invalid replies.
    pub async fn identify(&mut self) -> Result<Vec<u8>> {
        if self.failed {
            return Err(invalid("failed session"));
        }
        self.failed = true;
        self.clock.sleep(Duration::from_millis(100)).await;
        self.stream.purge().await?;
        for _ in 0..60 {
            self.stream.write(&[0xaa; 100]).await?;
        }
        self.failed = false;
        let info = self.exchange(b"INFOINFOINFO", 6).await?;
        let reader = Reader::new(&info);
        let model = match self.context.model {
            Model::Xen => 0,
            Model::Xeo => 1,
            Model::Lynx => 2,
            Model::Kaon => 3,
        };
        if reader.u16_le(0)? != model || reader.u32_le(2)? != self.context.key {
            self.failed = true;
            return Err(invalid("INFO disagrees with selected context"));
        }
        self.exchange(b"MOREINFOMORE", 12).await
    }
    async fn exchange(&mut self, text: &[u8], length: usize) -> Result<Vec<u8>> {
        if self.failed {
            return Err(invalid("failed/interrupted session"));
        }
        self.failed = true;
        let command = encode_command(text)?;
        for attempt in 0..3 {
            if self.paced {
                for b in &command {
                    self.stream.write(core::slice::from_ref(b)).await?;
                    self.clock.sleep(Duration::from_millis(10)).await;
                }
            } else {
                self.stream.write(&command).await?;
            }
            let mut frame = vec![0; length.saturating_add(3)];
            let result =
                match read_exact(&mut self.stream, &mut frame, Duration::from_secs(3)).await {
                    Ok(()) => decode_reply(&frame, length).map(<[u8]>::to_vec),
                    Err(error) => Err(error),
                };
            if result.is_ok() {
                self.failed = false;
                return result;
            }
            if attempt == 2 || !matches!(result, Err(Error::Timeout | Error::Protocol(_))) {
                return result;
            }
            self.clock.sleep(Duration::from_millis(100)).await;
            self.stream.purge().await?;
        }
        Err(invalid("command retry exhaustion"))
    }
    /// Dumps all aligned memory segments, checking cancellation before each request.
    ///
    /// # Errors
    /// Reports transport/framing failures; cancellation returns None and poisons the session.
    pub async fn dump(&mut self, mut cancelled: impl FnMut() -> bool) -> Result<Option<Vec<u8>>> {
        let mut image = Vec::with_capacity(MEMORY_SIZE);
        for address in (0u32..0x0020_0000).step_by(1024) {
            if cancelled() {
                self.failed = true;
                return Ok(None);
            }
            let command = segment_command(address)?;
            let text = Reader::new(&command).slice(2, 12)?;
            image.extend_from_slice(&self.exchange(text, 1024).await?);
        }
        Ok(Some(image))
    }
    /// Downloads newest first, stopping on a four-byte fingerprint or callback break.
    ///
    /// # Errors
    /// Reports invalid config/logbook/profile pointers and malformed headers.
    pub async fn download(
        &mut self,
        fingerprint: Option<&[u8]>,
        cancelled: impl FnMut() -> bool,
        mut on_dive: impl FnMut(RawDive) -> ControlFlow<()>,
    ) -> Result<()> {
        if let Some(image) = self.dump(cancelled).await? {
            for dive in extract(&image, &self.context, fingerprint)? {
                if on_dive(dive).is_break() {
                    break;
                }
            }
        }
        Ok(())
    }
    /// Sends FINISH without expecting a reply, even after a failed transfer.
    ///
    /// # Errors
    /// Returns transport write failures. Use `into_inner` to recover the backend after errors.
    pub async fn finish(&mut self) -> Result<()> {
        let command = encode_command(b"FINISHFINISH")?;
        self.stream.write(&command).await
    }
    /// Returns transport and clock for backend disconnection, without sending FINISH.
    pub fn into_inner(self) -> (S, C) {
        (self.stream, self.clock)
    }
}
impl<S: SerialControl, C: Clock> Session<S, C> {
    /// Configures 9600 8N1, clears DTR/RTS and constructs the session.
    ///
    /// # Errors
    /// Propagates unsupported configuration and transport failures.
    pub async fn open_serial(
        mut stream: S,
        clock: C,
        context: Context,
        paced: bool,
    ) -> Result<Self> {
        stream.configure(SerialSettings::new(9600)?).await?;
        stream.set_dtr(false).await?;
        stream.set_rts(false).await?;
        Ok(Self::new(stream, clock, context, paced))
    }
}
/// Extracts original header-plus-profile records using configuration ring pointers.
///
/// # Errors
/// Rejects invalid image size, logbook indices, profile pointers and header CRCs.
pub fn extract(
    image: &[u8],
    context: &Context,
    fingerprint: Option<&[u8]>,
) -> Result<Vec<RawDive>> {
    if image.len() != MEMORY_SIZE || fingerprint.is_some_and(|f| f.len() != 4) {
        return Err(invalid("image/fingerprint length"));
    }
    let reader = Reader::new(image);
    let h = context.model.header();
    let per_page = 4096usize
        .checked_div(h)
        .ok_or_else(|| invalid("zero header size"))?;
    let capacity = 24usize.saturating_mul(per_page);
    let end_index = usize::from(reader.u16_le(0x48)?);
    let begin_index = usize::from(reader.u16_le(0x46)?);
    if end_index >= capacity || begin_index >= capacity {
        return Err(invalid("logbook index"));
    }
    let ring = Ring::new(PROFILE_BEGIN, PROFILE_END)?;
    let profile_begin = reader.u32_le(0x4a)?;
    let mut next = reader.u32_le(0x4e)?;
    if !ring.contains(profile_begin) || !ring.contains(next) {
        return Err(invalid("configuration profile pointers"));
    }
    let mut consumed = 0u32;
    let mut records = Vec::new();
    for i in 0..capacity {
        let index = end_index
            .saturating_add(capacity)
            .saturating_sub(i.saturating_add(1))
            .checked_rem(capacity)
            .ok_or_else(|| invalid("zero logbook capacity"))?;
        let address = 0x1000usize
            .saturating_add(
                (index
                    .checked_div(per_page)
                    .ok_or_else(|| invalid("zero entries per page"))?)
                .saturating_mul(4096),
            )
            .saturating_add(
                (index
                    .checked_rem(per_page)
                    .ok_or_else(|| invalid("zero entries per page"))?)
                .saturating_mul(h),
            );
        let header = reader.slice(address, h)?;
        if header.iter().all(|b| *b == 255) {
            break;
        }
        validate_header(header, context)?;
        let fingerprint_bytes = Reader::new(header).field::<4>(0)?.to_vec();
        if fingerprint == Some(fingerprint_bytes.as_slice()) {
            break;
        }
        let start = Reader::new(header).u32_le(16)?;
        let distance = ring.distance(start, next)?;
        let length = if distance == 0 { ring.len() } else { distance };
        consumed = consumed
            .checked_add(length)
            .ok_or_else(|| invalid("profile total overflow"))?;
        if consumed > ring.len() {
            break;
        }
        let (first, second) = ring.segments(start, length)?;
        let mut data = header.to_vec();
        data.extend_from_slice(
            reader.slice(
                usize::try_from(first.start).map_err(|_| invalid("profile start"))?,
                usize::try_from(first.end.saturating_sub(first.start))
                    .map_err(|_| invalid("profile length"))?,
            )?,
        );
        if let Some(second) = second {
            data.extend_from_slice(
                reader.slice(
                    usize::try_from(second.start).map_err(|_| invalid("profile wrap"))?,
                    usize::try_from(second.end.saturating_sub(second.start))
                        .map_err(|_| invalid("profile length"))?,
                )?,
            );
        }
        records.push(RawDive::new(fingerprint_bytes, data));
        next = start;
    }
    Ok(records)
}
