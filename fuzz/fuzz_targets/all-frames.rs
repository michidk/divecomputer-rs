fn main() {
    loop {
        honggfuzz::fuzz!(|data: &[u8]| {
            divecomputer_fuzz::exercise_all_frames(data);
        });
    }
}
