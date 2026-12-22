use super::Sample;
pub(super) fn headset_sample(k: u8, b: &[u8]) -> Option<Sample> {
    let n = |at: usize| b.get(at).copied();
    let (level, charging, approximate) = match k {
        0 if n(0)? == 6 => (n(2)?, false, false),
        1 if (0x64..=0x9a).contains(&n(3)?) => (
            (((u16::from(n(3)?) - 100) * 100 + 27) / 54) as u8,
            n(4)? == 1,
            true,
        ),
        2 if n(3)? != 0 => (n(2)?, matches!(n(3)?, 1 | 2), false),
        3 if n(3)? != 0 && n(2)? <= 4 => (n(2)? * 25, matches!(n(3)?, 1 | 2), true),
        4 if n(0)? == 6 && n(15)? != 1 && n(6)? <= 8 => (
            (f32::from(n(6)?) * 12.5).round_ties_even() as u8,
            n(15)? == 2,
            true,
        ),
        5 if b.starts_with(&[0x21, 0xbb, 0x0b]) => (n(3)?, false, false),
        6 if b.starts_with(&[6, 0xff, 0xbb, 2]) => (n(7)?, false, false),
        7 if b.starts_with(&[0x21, 0xff, 5]) => {
            let mv = u16::from_be_bytes([n(3)?, n(4)?]);
            if mv <= 3000 {
                return None;
            }
            return Some(Sample {
                percent: if mv > 4107 {
                    None
                } else {
                    Some(
                        ((f64::from(mv) - 3648.0) * 100.0 / 327.0)
                            .round()
                            .clamp(0.0, 100.0) as u8,
                    )
                },
                charging: mv > 4107,
                approximate: true,
                ..Sample::default()
            });
        }
        8 if b.starts_with(&[0x55, 0x65]) && n(3)? == 2 => (n(2)?, false, false),
        9 if n(0)? == 0x66 && matches!(n(1)?, 0x89 | 0x0d) && (n(2)? != 0 || n(3)? != 0) => {
            (n(4)?, false, false)
        }
        10 if n(0)? == 0x0c && n(5)? == 6 => (n(6)?, false, false),
        10 if n(0)? == 0x0d && n(4)? == 1 => (n(5)?, false, false),
        11 if b.starts_with(&[0x51, 2]) => (n(2)?, n(6)? & 0x80 != 0, false),
        _ => return None,
    };
    Some(Sample {
        approximate,
        ..Sample::percent(level, charging)?
    })
}

pub(super) fn request(k: u8) -> (&'static [u8], usize, &'static str) {
    match k {
        0 => (&[6, 0x18], 2, "SteelSeries Arctis 7"),
        1 => (&[0, 0x20], 2, "SteelSeries Arctis 9"),
        2 | 3 => (&[0, 0xb0], 2, "SteelSeries Arctis Nova 7"),
        4 => (&[6, 0xb0], 31, "SteelSeries Arctis Nova Pro Wireless"),
        5 => (&[0x21, 0xbb, 0x0b], 31, "HyperX Cloud Alpha Wireless"),
        6 => (&[6, 0xff, 0xbb, 2], 52, "HyperX Cloud II Wireless"),
        7 => (&[0x21, 0xff, 5], 20, "HyperX Cloud Flight"),
        8 => (&[0x55, 0x65, 1], 64, "MCHOSE X9"),
        9 => (&[0x66, 0x89], 62, "HyperX Cloud III Wireless"),
        10 => (&[0x0c, 2, 3, 1, 0, 6], 64, "HyperX Cloud III S Wireless"),
        _ => (&[0x50, 2], 64, "HyperX Cloud Alpha 2"),
    }
}
