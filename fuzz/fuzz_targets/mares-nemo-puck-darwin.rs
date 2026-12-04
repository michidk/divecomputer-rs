fn main() {
    loop {
        honggfuzz::fuzz!(|data: &[u8]| {
            divecomputer_fuzz::exercise("mares-nemo-puck-darwin", data);
        });
    }
}
