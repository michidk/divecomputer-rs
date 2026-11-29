# divecomputer-transport

Transport backends for the protocols in `divecomputer-protocol`, part of
[divecomputer-rs](https://github.com/michidk/divecomputer-rs). Each backend implements a
transport trait from `divecomputer-core`.

| Feature | Target | Backend |
| --- | --- | --- |
| `ble` | browser (`wasm32-unknown-unknown`) | Web Bluetooth: `web::WebBluetoothLink` |
| `files` | native / WASI | `files::MountedFiles`, read-only selected directory |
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
