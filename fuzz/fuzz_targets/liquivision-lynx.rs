fn main() {
    loop {
        honggfuzz::fuzz!(|data: &[u8]| {
            divecomputer_fuzz::exercise("liquivision-lynx", data);
        });
    }
}
