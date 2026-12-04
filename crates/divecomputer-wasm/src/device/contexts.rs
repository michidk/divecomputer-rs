//! Lossless reconstruction of download context carried alongside raw browser records.
use divecomputer_core::{Error, Result, bytes::Reader, dive::Dive};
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
