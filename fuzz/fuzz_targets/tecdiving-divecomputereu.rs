fn main() {
    loop {
        honggfuzz::fuzz!(|data: &[u8]| {
            divecomputer_fuzz::exercise("tecdiving-divecomputereu", data);
        });
    }
}
