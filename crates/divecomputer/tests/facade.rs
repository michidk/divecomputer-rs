//! Consumer checks using only the facade's public API.

use divecomputer::{Error, RawDive, registry::Family};

#[test]
fn raw_records_and_disabled_family_errors_use_the_shared_model() {
    let raw = RawDive::new(vec![1, 2], vec![3, 4]);
    assert_eq!(raw.fingerprint(), &[1, 2]);
    assert_eq!(raw.data(), &[3, 4]);
    assert!(matches!(
        Family::from_id("not-a-protocol"),
        Err(Error::Unsupported(_))
    ));
}

#[cfg(feature = "shearwater")]
#[test]
fn family_dispatch_and_direct_parser_accept_the_same_bytes() -> divecomputer::Result<()> {
    use divecomputer::{Dive, Result, protocol::shearwater, registry::Parser};

    let family = Family::from_id("shearwater")?;
    assert_eq!(family, Family::Shearwater);
    let direct: Result<Dive> = shearwater::parse(&[]);
    assert_eq!(direct, Parser::Shearwater.parse(&[]));
    assert_eq!(direct, family.parse(&[], None));
    assert!(direct.is_err());
    Ok(())
}

#[cfg(feature = "export")]
#[test]
#[allow(clippy::field_reassign_with_default)]
fn shared_dive_exports_without_separate_model_or_writer_dependencies()
-> Result<(), Box<dyn std::error::Error>> {
    use divecomputer::{
        Dive,
        export::{self, divejson},
    };

    let mut dive = Dive::default();
    let exported_at: divejson::DateTime = "2026-11-25T12:00:00Z".parse()?;
    assert!(matches!(
        export::to_divejson(
            std::slice::from_ref(&dive),
            exported_at.clone(),
            divejson::Generator::new("test")
        ),
        Err(export::Error::MissingStart { index: 0 })
    ));

    dive.start = Some("2026-11-25T10:00:00".parse()?);
    let document = export::to_divejson(&[dive], exported_at, divejson::Generator::new("test"))?;
    let text = divejson::to_string_pretty(&document)?;
    assert_eq!(document.dives.len(), 1);
    assert!(text.contains("2026-11-25T10:00:00"));
    Ok(())
}
