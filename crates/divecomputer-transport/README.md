# divecomputer-transport

Transport backends for the protocols in `divecomputer-protocol`, part of
[divecomputer-rs](https://github.com/michidk/divecomputer-rs). Each backend implements a
transport trait from `divecomputer-core`.

Applications should use the [`divecomputer` facade](https://github.com/michidk/divecomputer-rs/tree/main/crates/divecomputer), which
exposes these backends under `transport` through its transport feature flags.

| Feature | Target | Backend |
| --- | --- | --- |
| `ble-native` | Linux / macOS / Windows | `native::NativeBle`, OS GATT UART carriage |
| `usb-native` | Linux / macOS / Windows | `native::NativeUsbBulk`, control OUT and bulk IN |
| `hid-native` | Linux / macOS / Windows | `native::NativeHid`, shared `hid::HidReports` |
| `rfcomm-native` | Linux / Windows | `native::NativeRfcomm`, direct classic Bluetooth address/channel sockets |
| `serial-native` | Linux / macOS / Windows | `native::NativeSerial` and `NativeClock` |
| `ble` | browser (`wasm32-unknown-unknown`) | Web Bluetooth: `web::WebBluetoothLink` |
| `usb` | browser | `web::WebUsbBulk`, vendor control writes and bulk input |
| `hid` | browser | `web::WebHidLink`, Suunto EON and Uwatec Smart report conventions |
| `mass-storage` | native with duplex bulk backend | `mass_storage::ScsiDisk`, read-only SCSI sectors |
| `mtp` | native / browser with duplex bulk backend | `mtp::Mtp`, read-only standard PTP/MTP `FileStore` |
| `files` | native / WASI | `files::MountedFiles`, read-only selected directory |
| `files` | browser | `web::WebFileStore`, validated directory-upload Files |
| — | browser | `web::WebClock` (`setTimeout`) |

Browser builds need `--cfg=web_sys_unstable_apis` in `RUSTFLAGS`;
the repository's `.cargo/config.toml` sets it.

`MountedFiles::open(root, max_entries)` implements the core `FileStore` trait.
Pass it to `garmin_descent::download_files` for mounted Garmin activity downloads.
File reads and directory enumeration are bounded and reject symlinks and unsafe
relative paths. This backend uses blocking OS calls; run it on a worker thread
when an application needs to keep its event loop responsive. It provides mounted
filesystem access, not a USB mass-storage driver or MTP. The mounted directory must
not be concurrently modified by an untrusted process.

Licensed under either of Apache License, Version 2.0 or MIT license at your option.

## Web Serial

The `serial` feature exports `web::WebSerialStream`. Pass an unopened browser
`SerialPort` selected from a user gesture. A family session supplies settings and
line control through core `SerialControl`. Await `close` after each operation;
dropping the stream also schedules best-effort cleanup. Timeouts retain the
outstanding read so late data cannot disappear into an abandoned reader.
Reconfiguration closes and reopens the port after releasing both stream locks.
Browser APIs have no driver-level flush; purge drains up to 1 MiB until idle.
This backend does not claim to implement native OS serial access.

## WebHID

The `hid` feature exports `web::WebHidLink` and `HidReports`. Choose the device
with `navigator.hid.requestDevice()` in a user gesture, then select the family’s
report convention. The backend strips and restores Suunto report ID `3F` and
uses API report ID zero for unnumbered Uwatec reports. Its input queue is bounded;
overflow and malformed report lengths fail the session. Await `close()` even
when the protocol fails. Dropping detaches events but cannot await device release.

## Browser folders

`WebFileStore::new(files, max_entries)` indexes a directory-upload selection
without reading its file contents. All `webkitRelativePath` values must share
one root. Unsafe components, mixed roots, duplicate paths and ambiguous casing
are rejected. Reads check file size before requesting its ArrayBuffer. Pass this
store to the Garmin, Divesoft or Black mounted-file protocols. MTP devices need
their files copied to a local folder first.

## WebUSB

The `usb` feature exports `web::WebUsbBulk`. Supply the documented configuration,
interface and input endpoint number for a browser-selected device. Control writes
validate direction, request type, recipient and written length. Bulk input preserves
short transfers and checks status and capacity. Transfer timeouts close the device
to cancel pending I/O; the link then rejects reuse. Await `close()` to release the
interface and close the device. Native USB and USB-serial chip drivers remain open.

## Native serial

Enable `serial-native` on Linux, macOS or Windows. Open `NativeSerial` with an OS
path, core `SerialSettings` and a positive write timeout, then pass it to the same
protocol sessions used by browser serial. It also handles Bluetooth classic ports
that the operating system exposes as serial ports; direct RFCOMM discovery is separate.
OS operations run on workers so they do not block the caller's executor. Canceled
reads retain their bytes. Interrupted writes or configuration changes require a
reconnect. Always await `close()` after download failures. A pending read can delay
close until the original read timeout expires. Use `NativeClock` for protocol timing.
USB-serial chip drivers must already be installed in the operating system.


## Native HID

Enable `hid-native` for `NativeHid::devices()` and `NativeHid::open(path, reports)`.
Select an exact enumerated interface by USB identity and path, then pass the link
to the Suunto EON or Uwatec HID session. The shared `hid::HidReports` convention
includes the Suunto report ID in protocol packets and adds HIDAPI's zero byte only
at the OS boundary for Uwatec output. Input reports must be exactly 64 bytes.
Canceled receives retain the complete report; short writes and malformed input
require reconnecting. Purge stops after 256 reports to bound noisy-device work.
Await `close()` even after errors. Reads have explicit timeouts; HIDAPI has no
portable write timeout, so close can wait for an outstanding OS write. Linux uses
hidraw with permissive basic-udev, without linking libudev or libusb. OS device
permissions still apply. Synthetic tests validate report conventions and lifecycle;
they do not establish device or firmware compatibility.


## Native USB

Enable `usb-native`, enumerate `NativeUsbBulk::devices()` and open the exact selected
`UsbDeviceInfo` with configuration, interface and full bulk IN endpoint address.
Atomic Cobalt uses USB identity `0471:0888`, configuration 1, interface 0 and endpoint
`0x82`. Pass the link directly to the Cobalt protocol session. Windows needs WinUSB
on that interface. The backend never detaches a kernel driver automatically.
Reads preserve short-transfer boundaries, including empty transfers, and require
an exact endpoint-packet multiple up to 64 KiB. Canceled reads retain their whole
transfer. A smaller replacement buffer is rejected without discarding the transfer.
Control setup fields and data length are checked before I/O. Failed transfers and
canceled control writes require reconnecting. Await `close()` to finish retained
reads, drop endpoints and release the interface. nusb uses OS USB APIs without
linking libusb. Native hardware traffic has not been validated.


## Native Linux BLE

Enable `ble-native` and use a Tokio runtime with I/O and time enabled.
`NativeBle::devices()` lists the BlueZ device cache; discovery and pairing can be
performed through the system Bluetooth UI. Connect an exact device path with an
optional service UUID, explicit write mode, payload limit and operation timeout.
For UART protocols whose UUIDs are unknown, omit the service restriction. The
backend requires exactly one service with one writable and one notifying or
indicating characteristic, which may be the same characteristic. Ambiguity fails
before commands. An explicit service UUID limits this search. The payload limit
is a host choice, not a reported MTU. `PreferResponse` uses acknowledged writes
when available; `WithoutResponse` requires that property.

Pass the packet link to a packet session, or wrap it in core `PacketStream` for a
stream session such as COSMIQ. This exposes transport capability; it does not
select the correct family or validate a device identity for the caller. Credit
channels and multi-characteristic protocols need separate host integration.
Notifications are bounded to 256 queued packets. Cancellation retains unread
packets; overflow, malformed notification values and interrupted writes require a
reconnect. Await `close()` for unsubscribe and disconnect. Drop attempts cleanup
only while a Tokio runtime remains available. The backend uses BlueZ's system
D-Bus API through MIT-licensed zbus, without linking libdbus. Windows and macOS use optional permissively licensed `btleplug` OS adapters. Role selection and receive lifecycle tests are
synthetic; hardware BLE traffic remains unverified.


## Direct USB serial bridges

Enable `usb-serial` for `UsbSerial`, which implements the shared `ByteStream` and
`SerialControl` traits over bulk input/output and control transfers. `Bridge`
selects FT232B/R-compatible FTDI, CP210x or CDC ACM explicitly. The host chooses
USB identity, interface and endpoints from descriptors. No chip fallback or driver
detachment happens automatically. PL2303 uses a separate `Pl2303::open` constructor with explicit
legacy/HX generation and full bulk endpoint addresses. The backend must implement
`EndpointReset`, which clears both host and device toggles through the USB API. It performs checked vendor
initialization, variant-specific pipe reset, common CDC line coding and read-modify-write
flow-control disabling. It supports a documented subset of standard baud rates.
Select `Pl2303Generation::Hxn` only for an independently identified HXN chip.
Its distinct vendor register/reset conventions are implemented and covered by
synthetic replay tests. Multi-port PL2303 and other FTDI generations remain open.

For native USB, open `NativeUsbBulk::open_duplex` with the full IN address and OUT
address, obtain its `packet_size()`, and pass a borrowed link plus `NativeClock` to
`UsbSerial::new`. For CDC, call `claim_control_interface` first when the communications
interface differs from the bulk data interface. Configure serial settings before
starting the family session. Always drop the borrowed adapter and await link close.
Windows requires WinUSB on every claimed interface. Browser `WebUsbBulk::open_duplex`
uses endpoint numbers without the direction bit. The browser currently closes on
transfer timeout, so CDC's idle-drain purge requires a backend that preserves a
completed read timeout, such as the native backend.

FTDI input removes the two-byte status header from every USB packet and rejects
line errors. CP210x purge restores baud, framing, disabled automatic flow control
and modem outputs for CP2102N. CDC sends class line-coding and modem requests and
bounds its host input drain. Automatic flow control is unsupported. Canceled
adapter reads or writes require reconnecting; a completed native input timeout can
be retried, and bytes delivered with that completed timeout are retained. The
adapter allocates one actual endpoint packet per read and keeps unread tails.
Its clock must implement `MonotonicClock`; native and browser clocks provide it.
FTDI idle status packets do not end a read before its original total deadline.
Synthetic request replays cover configuration, framing, modem lines, BREAK, purge,
timeouts and cancellation. Hardware traffic remains unverified.

## USB IrDA bridges

Enable `irda` for `irda::ClassBridge`. Open an exact duplex native USB interface,
verify its IrDA class descriptor and maximum frame length, and pass the backend's
packet size to the adapter. `Header::Standard` uses the USB class's one-byte
header. `Header::Stir421xExperimental` selects the documented provisional
three-byte convention explicitly. The latter is single-source and unverified.

The adapter implements `divecomputer_core::irda::link::Physical`. Use `discover`
with a caller-generated four-byte host address, then `Stream::connect` with a
selected remote address, connection number and local LSAP. The stream implements
`ByteStream` and can feed `uwatec_smart::Irda`. Await stream close, drop borrowed
adapters and await native USB close on every exit path. The current link offers
115200 baud, 64-byte information fields, window one and unsegmented TinyTP.

The current WebUSB backend closes on read timeout, so it cannot perform the idle
reads required by discovery and purge. Raw dongles use the separate `RawSir` adapter. Select `Stir4200::Standard`
or `Stir4200::Compatible1685` explicitly from the verified USB identity. These
register sequences remain single-source. The adapter wraps SIR frames, validates
FCS, waits for TX FIFO completion and preserves receive fragments across completed
timeouts.

`RawSir::mcs7780_transfer_experimental` selects the documented MosChip register
sequence and a separate receive convention explicitly: one complete short USB
transfer contains an escaped frame body and FCS without BOF/EOF. The adapter
rejects truncated/full buffers and validates the whole body through core SIR.
It supports 9600..115200 baud and frame limits 66..1024 bytes. This boundary
convention and the register sequence remain hardware-unverified; MIR/FIR support
is not implemented. Synthetic tests cover USB headers, settings, idle reads,
cancellation, purge bounds and an entire core link exchange through this adapter.
They do not establish device compatibility.

## Direct MTP

Enable `mtp` and pass a borrowed duplex bulk backend to
`Mtp::open(link, clock, packet_size, session_id, storage_id, max_entries)`.
The host selects and claims the still-image USB interface and both endpoints.
A missing storage selection is accepted only when the device advertises exactly
one storage. The resulting `FileStore` can feed `garmin_descent::download_files`.
It preserves standard ObjectInfo names, parent handles and sizes, bounds listings
and rejects ambiguous names. Read limits apply before the object data request.
Await session close, then release the underlying USB interface on every path.

This subset supports standard 32-bit ObjectInfo sizes, generic folder associations
and inbound data operations. Extended object sizes, outbound data, event handling
and automatic device selection remain open. Tests use synthetic USB transactions;
no Garmin MTP hardware compatibility is claimed. Browser use additionally requires
permission to claim the interface; operating-system MTP drivers may already own it.

## Direct USB mass storage

Enable `mass-storage` for `ScsiDisk::open(link, clock, lun, packet_size)`.
Pass a borrowed, exclusively claimed SCSI-transparent Bulk-Only Transport backend.
The adapter implements the core `BlockDevice` trait, checks READ CAPACITY(10),
and reads one logical sector per READ(10). It validates CSW signatures, tags,
residue and status. Logical sectors are limited to 512, 1024, 2048 or 4096 bytes.
Failures and cancellation require reconnecting; this subset does not perform
REQUEST SENSE retries, BOT reset recovery or READ CAPACITY(16).

Wrap this sector backend in core `storage::fat::Fat` for read-only FAT12/16/32
file traversal, then pass it to the Garmin, Divesoft or Black file downloader.
The host selects the partition start and traversal limits. Normal USB mass-storage class
interfaces are protected in WebUSB, so this is primarily a native route. Release
the USB backend explicitly on every exit path. Synthetic tests establish framing
behavior only; hardware compatibility remains unverified.

## Native Windows and macOS BLE

Enable `ble-native` with a Tokio runtime. Call `NativeBle::scan(duration, timeout)`
and pass a selected `BleDeviceInfo` to `NativeBle::connect_device`. Scan results
retain the adapter and exact peripheral handle. The OS handles pairing and application
Bluetooth permissions. Scanning stops before results return; cancellation schedules
cleanup on the active runtime. Each duration is positive and at most 60 seconds.

Connection uses the same UART role and write-mode rules as Linux. The requested
1..=512-byte write limit is also capped by the OS-reported ATT MTU minus three.
Notification queues, interrupted-write poisoning and awaited cleanup follow the
Linux contract. Multi-channel credit/control protocols need separate host integration.
Synthetic role/limit tests and native CI builds do not establish device compatibility.

Native BLE also accepts exact UART UUIDs through `BleUartCharacteristics`.
Use `connect_characteristics` on Linux or `connect_device_characteristics` on
Windows/macOS. Both selected characteristics must belong to the selected service;
the writer must support the requested write mode and the reader must notify or
indicate. Other characteristics do not create discovery ambiguity. Duplicate UUIDs
fail. This single UART route does not implement credit/control channels.

Native BLE can also open two exact GATT channels on the same connection. Use
`NativeBle::connect_channels` on Linux or `NativeBle::connect_device_channels` on
Windows/macOS with two `BleChannelConfig` values. Subscriptions complete in the
supplied order. Borrow them with `channels()` and pass the credit/data links to
`divecomputer_protocol::hw_ostc3::ble::CreditStream::from_subscribed_channels` for
an OSTC radio. Configure the credit channel with `BleWriteMode::RequireResponse`
and the data channel with `BleWriteMode::WithoutResponse`. Release the borrowed
stream before awaiting the owning connection's `close()`, including after errors.
The host selects documented service/characteristic UUIDs; automatic family
selection and hardware validation remain open.


For data and control characteristics that form one incoming byte stream, use
`NativeBle::connect_auxiliary_channels` on Linux or
`NativeBle::connect_device_auxiliary` on Windows/macOS. The second channel requires
`BleWriteMode::WithoutResponse`. Both notification characteristics feed the same
ordered inbox, including packets arriving during subscription. Pass a borrowed
connection through `tusa_dc_solar_link::AuxiliaryLink` for Solar Link/Z1 sessions,
then await the owning connection's `close()` after success or failure. Unlike the
credit-channel constructor, this route does not expose separate channel reads.


## Direct native Bluetooth classic

Enable `rfcomm-native` on Linux or Windows. This opens an RFCOMM socket directly,
without an OS serial-port mapping. The host chooses the address and server channel
from SDP or independently documented device configuration, and handles pairing in
the operating system. Inquiry, SDP and automatic family selection are separate.
No device name, channel or security exception is inferred.

```rust,no_run
use core::time::Duration;
use divecomputer_core::Result;
use divecomputer_transport::native::{BluetoothAddress, NativeRfcomm, RfcommChannel};

async fn open_selected_device(address: BluetoothAddress, channel: RfcommChannel) -> Result<()> {
    let stream = NativeRfcomm::connect(
        address, channel, Duration::from_secs(10), Duration::from_secs(5),
    ).await?;
    // Pass the stream to the selected family's byte-stream session.
    stream.close().await
}
```

Addresses parse from six colon-separated hexadecimal octets. Channels are validated
in 1..=30. Connect, read and write timeouts must be 1 ms through 60 s. A write's
single deadline covers its entire payload, including worker queueing. Canceled
reads keep their original OS operation and bytes, and later reads preserve any
unread tail. A shorter retry timeout returns without discarding that operation.
Failed or canceled writes poison the connection; reconnect before sending again.
Purge drains at most 1 MiB and fails if the peer keeps sending.

Always await `close()` after success or failure. It waits for retained reads and
outstanding workers before shutting down and releasing the socket. Cleanup can
wait for the original bounded OS read timeout. Drop alone releases the socket
after pending workers finish. This backend implements `ByteStream`, with no baud,
DTR, RTS or BREAK controls. It uses MIT/Apache-2.0 `socket2` and `async-io` without
requiring an application runtime, BlueZ D-Bus or linking libbluetooth. Windows uses
permissive `windows-sys` SDK declarations. macOS direct RFCOMM remains unsupported;
use `NativeSerial` when the OS exposes a classic Bluetooth serial port.

Tests use loopback TCP sockets for lifecycle behavior and synthetic OS address
layouts. Bluetooth hardware, OS pairing and family compatibility remain unverified.
