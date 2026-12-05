# Bluetooth classic transport (RFCOMM / SPP)

Dive computers with Bluetooth classic expose the Serial Port Profile. Once connected, the
link is a reliable, ordered byte stream and the family's serial protocol runs over it
unchanged, except that line settings (baud, parity) and modem-control lines have no effect.

## 1. Discovery and connection

1. **Inquiry.** Standard BR/EDR inquiry; each inquiry period is 1.28 s, and hosts typically
   run up to about 8 periods (~10 s). Filter results by device name (section 2).
2. **Service lookup.** Query the remote SDP server for the Serial Port service class
   (16-bit UUID `0x1101`, full form `00001101-0000-1000-8000-00805F9B34FB`) and read the
   RFCOMM channel number from its protocol descriptor list. If the family document gives a
   fixed channel, the SDP step MAY be skipped.
3. **Connect** an RFCOMM socket to that channel.
4. **Pairing.** Devices that require pairing use legacy PIN pairing or Secure Simple Pairing.
   A fixed PIN `0000` is commonly accepted where a PIN is asked for (one source enters it
   automatically for HW OSTC devices). Some devices (Shearwater, newer HW OSTC, Ratio,
   Pelagic) are reached with an **unauthenticated ("insecure") RFCOMM socket**; requesting
   authentication on these can make the connection fail.

One reference implementation waits about 500 ms between cancelling discovery, creating the
socket, connecting and opening the streams; the delays are not known to be required by any
device.

**Confidence:** likely.

## 2. Name filters

Name matching is case-insensitive. "Prefix" means the advertised name starts with the
string; "prefix + digits" means the remainder after the prefix consists only of decimal
digits; "exact" means the whole name.

| Vendor / family | Names | Match |
|-----------------|-------|-------|
| Heinrichs Weikamp (Frog, OSTC 2/3/cR/Plus/Sport/4/5) | `OSTC`, `FROG` | prefix |
| Heinrichs Weikamp, variants seen in another source | `OSTCs`, `BM+SR`, `OSTC #`, `OSTC2`, `OSTC+`, `OSTC3#`, `OSTC4` | prefix |
| Shearwater (Predator, Petrel, Petrel 2, Nerd, Perdix) | `Predator`, `Petrel`, `Petrel 3`, `NERD`, `NERD 2`, `Perdix`, `Perdix 2`, `Perdix 3`, `Teric`, `Peregrine`, `Peregrine TX`, `Tern` | exact in one source, prefix in another |
| Ratio / DiveSystem (iX3M GPS generation) | `DS`, `IX5M`, `RATIO-` | prefix + digits (one source: prefix `IX3M` or `DS`) |
| Tecdiving DiveComputer.eu | `DiveComputer` | exact |
| McLean Extreme | `McLean Extreme` | exact |
| Oceanic VTX (Pelagic) | `EW` | prefix |

The Bluetooth address of the chosen device SHOULD be remembered; several devices of the same
model in range are otherwise indistinguishable.

**Confidence:** likely.

## 3. Behaviour on the link

- Hosts write commands as-is; RFCOMM may split or merge writes, so the family protocol MUST
  NOT rely on write boundaries being preserved.
- Read timeouts from the family's serial description apply. Add margin for radio latency
  (round trips of 30-100 ms are normal).
- Serial `configure`, DTR, RTS and break calls are no-ops. Families whose serial protocol
  needs a baud-rate change mid-session (HW OSTC, Cochran) skip that step over Bluetooth.

**Confidence:** likely.

## 4. Web notes

Chromium desktop exposes paired RFCOMM devices as serial ports through Web Serial
(`navigator.serial.requestPort({allowedBluetoothServiceClassIds:
['00001101-0000-1000-8000-00805f9b34fb']})`). Pairing must be done in the operating system;
there is no browser API for inquiry or PIN entry. Web Bluetooth does not support classic
links.

**Confidence:** likely.

## 5. Direct native sockets

Linux exposes RFCOMM as `AF_BLUETOOTH`, `SOCK_STREAM`, `BTPROTO_RFCOMM`.
The destination `sockaddr_rc` contains a Bluetooth address and a server channel.
Windows exposes `AF_BTH`, `SOCK_STREAM`, `BTHPROTO_RFCOMM`; its `SOCKADDR_BTH`
accepts a Bluetooth address and a server channel in `port`. A zero service-class
UUID together with an explicit channel selects that channel without a service
lookup. RFCOMM server channels range from 1 through 30.

**Confidence:** verified for the platform interfaces, from the OS documentation
and published SDK declarations. Device-specific channel assignments still require
SDP or an independently documented assignment. The availability of a native
socket API does not establish support for any particular dive computer.

The Rust transport's `rfcomm-native` feature implements these Linux and Windows
socket paths. The caller supplies both fields, handles OS pairing and selects the
family protocol. It does not perform inquiry, SDP or authentication policy changes.
Connect and each read are deadline-bounded; each complete write uses one deadline.
Canceled reads retain late bytes and unread tails. Failed or canceled writes
require reconnecting. Awaited close waits for workers and releases the socket.
The implementation and its loopback lifecycle tests have no captured Bluetooth
device evidence. Direct macOS RFCOMM and automatic family routing remain open.

## References

- libdivecomputer (LGPL-2.1), used as a factual reference; no code copied. https://www.libdivecomputer.org/
- Bluetooth Core Specification (inquiry, SDP) and Serial Port Profile 1.2, https://www.bluetooth.com/specifications/specs/
- Bluetooth SIG Assigned Numbers (service class `0x1101`), https://www.bluetooth.com/specifications/assigned-numbers/
- Web Serial API, https://wicg.github.io/serial/

- Linux Bluetooth RFCOMM manual, https://manpages.debian.org/bookworm/libbluetooth-dev/rfcomm.7.en.html
- Microsoft Bluetooth `SOCKADDR_BTH` structure, https://learn.microsoft.com/en-us/windows/win32/bluetooth/bluetooth-and-bind
- Microsoft Bluetooth and `socket`, https://learn.microsoft.com/en-us/windows/win32/bluetooth/bluetooth-and-socket
- Windows SDK Rust declarations, https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Devices/Bluetooth/struct.SOCKADDR_BTH.html
