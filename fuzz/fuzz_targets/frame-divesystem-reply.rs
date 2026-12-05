fn main() {
    loop {
        honggfuzz::fuzz!(|data: &[u8]| {
            divecomputer_fuzz::exercise_frame("divesystem-reply", data);
        });
    }
}
