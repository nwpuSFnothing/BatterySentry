use super::{Sample, padded};
pub(super) fn bitmouse(command: u8, destination: u8) -> Vec<u8> {
    let mut bytes = padded(64, &[8, 0, 0x72, 2, 0, destination, command, 1]);
    bytes[1] = bytes[2..].iter().copied().fold(0u8, u8::wrapping_add);
    bytes
}

pub(super) fn decode(b: &[u8]) -> Option<Sample> {
    let n = |index: usize| b.get(index).copied();
    if b.get(..3)? != [8, 0x72, 0] || n(5)? != 7 {
        return None;
    }
    let mv = u16::from_le_bytes([n(8)?, n(9)?]);
    if n(7)? == 0 && mv < 2000 {
        return None;
    }
    Sample::percent(n(7)?, false)
}
