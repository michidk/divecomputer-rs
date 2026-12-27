//! Local calendar times decoded from device fields.
//!
//! Devices store local time without a zone; see the specification's
//! [date and time encodings](https://michidk.github.io/divecomputer-rs/spec/common/datetime.html).

use crate::{Result, error::invalid};
use alloc::format;
use core::fmt::Display;
use jiff::civil::DateTime;

/// Builds a local date and time from decoded fields of any integer width.
///
/// # Errors
/// Returns a protocol error naming the date if a field is out of range or the
/// date does not exist.
pub(crate) fn datetime<Y, F>(
    year: Y,
    month: F,
    day: F,
    hour: F,
    minute: F,
    second: F,
) -> Result<DateTime>
where
    Y: TryInto<i16> + Copy + Display,
    F: TryInto<i8> + Copy + Display,
{
    let error = || {
        invalid(format!(
            "invalid date {year}-{month}-{day} {hour}:{minute}:{second}"
        ))
    };
    let field = |value: F| value.try_into().map_err(|_| error());
    DateTime::new(
        year.try_into().map_err(|_| error())?,
        field(month)?,
        field(day)?,
        field(hour)?,
        field(minute)?,
        field(second)?,
        0,
    )
    .map_err(|_| error())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_widths_and_rejects_impossible_dates() {
        assert_eq!(
            datetime(2024u16, 2u8, 29, 23, 59, 58).map(|d| d.to_string()),
            Ok("2024-02-29T23:59:58".into())
        );
        assert!(datetime(2023u16, 2u8, 29, 0, 0, 0).is_err());
        assert!(datetime(2024u16, 300u16, 1, 0, 0, 0).is_err());
        assert!(datetime(40_000u32, 1u8, 1, 0, 0, 0).is_err());
    }
}
