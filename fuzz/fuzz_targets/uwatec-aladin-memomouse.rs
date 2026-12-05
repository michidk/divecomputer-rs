fn main() {
    loop {
        honggfuzz::fuzz!(|data: &[u8]| {
            divecomputer_fuzz::exercise("uwatec-aladin-memomouse", data);
        });
    }
}
