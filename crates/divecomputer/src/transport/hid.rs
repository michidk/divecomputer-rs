//! Shared HID report conventions from the USB HID transport specification.
/// Report-ID conventions from the USB HID transport specification.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum HidReports {
    /// Numbered report 3F, 64 wire bytes including its ID in both directions.
    Suunto,
    /// Unnumbered reports, 32 output bytes and 64 input bytes, excluding API ID zero.
    Uwatec,
}
impl HidReports {
    /// Report identifier supplied to OS HID APIs.
    #[must_use]
    pub fn report_id(self) -> u8 {
        match self {
            Self::Suunto => 0x3f,
            Self::Uwatec => 0,
        }
    }
    /// Output packet length in protocol bytes, including Suunto report ID.
    #[must_use]
    pub fn output_size(self) -> usize {
        match self {
            Self::Suunto => 64,
            Self::Uwatec => 32,
        }
    }
    /// Input payload length excluding the report ID supplied by WebHID.
    #[must_use]
    pub fn input_size(self) -> usize {
        match self {
            Self::Suunto => 63,
            Self::Uwatec => 64,
        }
    }
}
