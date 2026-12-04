#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    divecomputer_fuzz::exercise("pelagic-atom2", data);
});
