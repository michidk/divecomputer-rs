#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    divecomputer_fuzz::exercise("oceans-s1", data);
});
