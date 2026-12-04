fn main() {
    loop {
        honggfuzz::fuzz!(|data: &[u8]| {
            divecomputer_fuzz::exercise_frame("zeagle-n2ition3", data);
        });
    }
}
