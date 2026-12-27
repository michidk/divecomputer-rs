//! Serial line capabilities kept separate from a plain byte stream.

use super::ByteStream;
use crate::Result;
use crate::error::invalid;
use core::{num::NonZeroU32, time::Duration};

/// Number of payload bits per serial character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DataBits {
    /// Five data bits.
    Five,
    /// Six data bits.
    Six,
    /// Seven data bits.
    Seven,
    /// Eight data bits.
    Eight,
}

/// Serial parity bit policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Parity {
    /// No parity bit.
    None,
    /// Even parity.
    Even,
    /// Odd parity.
    Odd,
}

/// Number of stop bits per serial character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StopBits {
    /// One stop bit.
    One,
    /// Two stop bits.
    Two,
}

/// Serial flow-control policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FlowControl {
    /// No flow control.
    None,
    /// Hardware request-to-send and clear-to-send flow control.
    RtsCts,
    /// Software XON/XOFF flow control.
    XonXoff,
}

/// Validated serial character framing and a positive baud rate.
/// Modem-control lines are set separately through [`SerialControl`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SerialSettings {
    baud_rate: NonZeroU32,
    /// Payload width.
    pub data_bits: DataBits,
    /// Parity policy.
    pub parity: Parity,
    /// Stop-bit count.
    pub stop_bits: StopBits,
    /// Flow-control policy.
    pub flow_control: FlowControl,
}

impl SerialSettings {
    /// Creates 8N1 settings without flow control at the requested bits per second.
    ///
    /// # Errors
    /// Rejects a zero baud rate. Backends may reject unsupported positive rates.
    pub fn new(baud_rate: u32) -> Result<Self> {
        let baud_rate = NonZeroU32::new(baud_rate)
            .ok_or_else(|| invalid("serial baud rate must be positive"))?;
        Ok(Self {
            baud_rate,
            data_bits: DataBits::Eight,
            parity: Parity::None,
            stop_bits: StopBits::One,
            flow_control: FlowControl::None,
        })
    }

    /// Requested baud rate in bits per second, always positive.
    #[must_use]
    pub const fn baud_rate(self) -> u32 {
        self.baud_rate.get()
    }
}

/// Serial-specific capabilities supplied by OS serial or USB-serial backends.
/// A BLE stream cannot implement these methods by silently ignoring settings.
#[allow(async_fn_in_trait)]
pub trait SerialControl: ByteStream {
    /// Applies all character framing settings before returning.
    ///
    /// # Errors
    /// Returns `Unsupported` for settings the backend cannot apply, or a transport error.
    async fn configure(&mut self, settings: SerialSettings) -> Result<()>;

    /// Sets the data-terminal-ready output line to high when `level` is true.
    ///
    /// # Errors
    /// Returns unsupported line control or transport errors.
    async fn set_dtr(&mut self, level: bool) -> Result<()>;

    /// Sets the request-to-send output line to high when `level` is true.
    ///
    /// # Errors
    /// Returns unsupported line control or transport errors.
    async fn set_rts(&mut self, level: bool) -> Result<()>;

    /// Holds the serial break condition for the requested duration before returning.
    ///
    /// # Errors
    /// Returns unsupported break control or transport errors.
    async fn send_break(&mut self, duration: Duration) -> Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_validates_rate_and_preserves_framing() -> Result<()> {
        assert!(SerialSettings::new(0).is_err());
        let mut settings = SerialSettings::new(115_200)?;
        assert_eq!(settings.baud_rate(), 115_200);
        assert_eq!(settings.data_bits, DataBits::Eight);
        assert_eq!(settings.parity, Parity::None);
        assert_eq!(settings.flow_control, FlowControl::None);
        settings.parity = Parity::Odd;
        settings.stop_bits = StopBits::Two;
        assert_eq!(settings.parity, Parity::Odd);
        assert_eq!(settings.stop_bits, StopBits::Two);
        Ok(())
    }
}
