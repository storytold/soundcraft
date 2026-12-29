/// A `.vstpreset` holding `gain` as the test plugin's component state.
pub fn vst3_preset(class: &str, gain: f64) -> Vec<u8> {
    let mut class = class.to_string();
    if cfg!(windows) {
        let pair = |i: usize| class[i * 2..i * 2 + 2].to_string();
        class = [3, 2, 1, 0, 5, 4, 7, 6].map(pair).concat() + &class[16..];
    }
    let (at, size) = (48i64.to_le_bytes(), 8i64.to_le_bytes());
    [b"VST3\x01\0\0\0", class.as_bytes(), &56i64.to_le_bytes(), &gain.to_le_bytes(), b"List\x01\0\0\0Comp", &at, &size].concat()
}
