//! The only unsafe boundary: constructing OS RFCOMM socket addresses.
//!
//! Layouts follow Linux `sockaddr_rc` and Windows SDK `SOCKADDR_BTH`.
use super::{BluetoothAddress, RfcommChannel};
use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use std::io;

#[cfg(target_os = "linux")]
#[repr(C)]
struct Address {
    family: u16,
    address: [u8; 6],
    channel: u8,
    reserved: u8,
}

pub(super) fn socket_address(
    address: BluetoothAddress,
    channel: RfcommChannel,
) -> io::Result<(Socket, SockAddr)> {
    let (domain, protocol, address) = address_value(address, channel)?;
    Ok((Socket::new(domain, Type::STREAM, Some(protocol))?, address))
}

fn address_value(
    address: BluetoothAddress,
    channel: RfcommChannel,
) -> io::Result<(Domain, Protocol, SockAddr)> {
    #[cfg(target_os = "linux")]
    let (domain, protocol, native) = {
        let mut bytes = address.0;
        bytes.reverse();
        (
            31, // Linux AF_BLUETOOTH.
            3,  // Linux BTPROTO_RFCOMM.
            Address {
                family: 31,
                address: bytes,
                channel: channel.0,
                reserved: 0,
            },
        )
    };
    #[cfg(target_os = "windows")]
    let (domain, protocol, native) = {
        use windows_sys::Win32::Devices::Bluetooth::{AF_BTH, BTHPROTO_RFCOMM, SOCKADDR_BTH};
        let value = address
            .0
            .into_iter()
            .fold(0_u64, |value, byte| (value << 8) | u64::from(byte));
        let native = SOCKADDR_BTH {
            addressFamily: AF_BTH,
            btAddr: value,
            serviceClassId: windows_sys::core::GUID::from_u128(0),
            port: u32::from(channel.0),
        };
        (
            i32::from(AF_BTH),
            i32::try_from(BTHPROTO_RFCOMM).map_err(io::Error::other)?,
            native,
        )
    };
    // SAFETY: socket2 supplies zeroed, aligned sockaddr_storage with sufficient
    // capacity. The native structure has the matching OS RFCOMM address family
    // and ABI, and the length is its exact size. No pointer escapes this closure.
    let (_, address) = unsafe {
        SockAddr::try_init(|storage, len| {
            *len = core::mem::size_of_val(&native)
                .try_into()
                .map_err(io::Error::other)?;
            #[cfg(target_os = "linux")]
            storage.cast::<Address>().write(native);
            #[cfg(target_os = "windows")]
            storage
                .cast::<windows_sys::Win32::Devices::Bluetooth::SOCKADDR_BTH>()
                .write(native);
            Ok(())
        })
    }?;
    Ok((Domain::from(domain), Protocol::from(protocol), address))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_address_and_channel_have_os_socket_layout() -> io::Result<()> {
        let (_, _, address) = address_value(
            BluetoothAddress::new([1, 0x23, 0x45, 0x67, 0x89, 0xab]),
            RfcommChannel(17),
        )?;
        #[cfg(target_os = "linux")]
        {
            assert_eq!(address.family(), 31);
            assert_eq!(address.len(), 10);
            // SAFETY: address_value constructed this exact Linux structure above.
            let native = unsafe { &*address.as_ptr().cast::<Address>() };
            assert_eq!(native.address, [0xab, 0x89, 0x67, 0x45, 0x23, 1]);
            assert_eq!(native.channel, 17);
        }
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::Devices::Bluetooth::SOCKADDR_BTH;
            assert_eq!(address.family(), 32);
            assert_eq!(
                usize::try_from(address.len()).map_err(io::Error::other)?,
                core::mem::size_of::<SOCKADDR_BTH>()
            );
            // SAFETY: address_value constructed this exact Windows SDK structure.
            let native = unsafe { &*address.as_ptr().cast::<SOCKADDR_BTH>() };
            // Copy packed SDK fields before assertions borrow them.
            let bluetooth_address = native.btAddr;
            let port = native.port;
            let service = native.serviceClassId;
            assert_eq!(bluetooth_address, 0x0123_4567_89ab);
            assert_eq!(port, 17);
            assert_eq!(service.data1, 0);
            assert_eq!(service.data4, [0; 8]);
        }
        Ok(())
    }
}
