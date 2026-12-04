//! Lossless reconstruction of download context carried alongside raw browser records.
use divecomputer_core::{
    Error, Result,
    bytes::Reader,
    dive::{Dive, RawDive},
};
use divecomputer_protocol::cressi_goa;

pub(super) fn parse_goa(identity: &[u8; 11], data: &[u8]) -> Result<Dive> {
    let identity = cressi_goa::Identity::parse(identity)?;
    let index_size = if identity.format < 4 { 23 } else { 15 };
    let reader = Reader::new(data);
    let entry = cressi_goa::index(&identity, reader.slice(0, index_size)?)?
        .into_iter()
        .next()
        .ok_or(Error::Unsupported("Goa backup missing index entry"))?;
    let bytes = data
        .get(index_size..)
        .ok_or(Error::Unsupported("Goa backup missing log bytes"))?;
    cressi_goa::parse(&cressi_goa::Record::new(&identity, entry, bytes.to_vec())?)
}

pub(super) fn sensus_model(
    code: Option<u16>,
) -> Result<divecomputer_protocol::reefnet_sensus::Model> {
    use divecomputer_protocol::reefnet_sensus::Model;
    match code {
        Some(1) => Ok(Model::Original),
        Some(2) => Ok(Model::Pro),
        Some(3) => Ok(Model::Ultra),
        _ => Err(Error::Unsupported(
            "Sensus backup requires modelCode 1, 2 or 3",
        )),
    }
}
pub(super) fn clock_millis() -> Result<i64> {
    js_sys::Date::now()
        .to_string()
        .parse()
        .map_err(|_| Error::Unsupported("browser clock integer milliseconds"))
}
pub(super) fn parse_sensus(
    metadata: &super::RawMetadata,
    firmware: u8,
    device_seconds: u32,
    host_unix_millis: i64,
    data: &[u8],
) -> Result<Dive> {
    use divecomputer_protocol::reefnet_sensus::{Identity, ParseOptions, parse};
    let serial = metadata
        .serial
        .as_ref()
        .and_then(|serial| serial.parse::<u16>().ok())
        .ok_or(Error::Unsupported(
            "Sensus backup requires a 16-bit decimal serial",
        ))?;
    let timestamp = jiff::Timestamp::from_millisecond(host_unix_millis)
        .map_err(|_| Error::Unsupported("Sensus host clock range"))?;
    let host = jiff::tz::Offset::UTC.to_datetime(timestamp);
    let identity = Identity::new(
        sensus_model(metadata.model_code)?,
        firmware,
        serial,
        device_seconds,
    );
    let mut dive = parse(data, &ParseOptions::new(identity, host))?;
    dive.utc_offset = Some(0);
    Ok(dive)
}

pub(super) fn goa_identity(identity: &cressi_goa::Identity) -> Result<[u8; 11]> {
    Reader::new(&identity.raw)
        .slice(0, 9)?
        .iter()
        .copied()
        .chain(identity.format.to_le_bytes())
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| Error::Unsupported("Goa identity context length"))
}
pub(super) fn goa_backup(record: cressi_goa::Record) -> RawDive {
    let mut bytes = record.entry.raw;
    bytes.extend_from_slice(record.dive.data());
    RawDive::new(record.dive.fingerprint().to_vec(), bytes)
}
