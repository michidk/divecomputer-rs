fn main() {
    honggfuzz::fuzz!(|data: &[u8]| {
        divecomputer_fuzz::frames::exercise_frame("core-irda-discovery", data);
    });
}
