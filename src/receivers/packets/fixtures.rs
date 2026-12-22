//! Synthetic wire examples, not hardware captures. No physical identifiers.
use super::*;

fn fixture(kind: Kind) -> (Interface, Adapter<'static>) {
    (
        Interface {
            path: String::new(),
            vid: 0,
            pid: 0,
            page: 0xff05,
            usage: 0,
            input_len: 64,
            output_len: 64,
            feature_len: 8,
            product: String::new(),
            battery_features: vec![],
        },
        Adapter {
            kind,
            name: "fixture",
            model: None,
        },
    )
}

#[test]
fn bitmouse_request_and_reply() {
    let (i, a) = fixture(Kind::BitMouse);
    let mut expected = vec![0; 64];
    expected[..8].copy_from_slice(&[8, 0x7d, 0x72, 2, 0, 1, 7, 1]);
    assert_eq!(command(&i, a), (expected, None));
    let mut bytes = [8, 0x72, 0, 0, 0, 7, 0, 81, 0x74, 0x0e];
    assert_eq!(decode(a, &i, &bytes), Sample::percent(81, false));
    for n in 0..bytes.len() {
        assert_eq!(decode(a, &i, &bytes[..n]), None);
    }
    bytes[7] = 101;
    assert_eq!(decode(a, &i, &bytes), None);
    bytes[7] = 81;
    bytes[0] = 7;
    assert_eq!(decode(a, &i, &bytes), None);
}

#[test]
fn feature_report_preserves_wait_and_approximation() {
    let (i, a) = fixture(Kind::Vaxee);
    assert_eq!(
        command(&i, a),
        (
            vec![14, 165, 11, 1, 1, 0, 0, 0],
            Some(Duration::from_millis(120))
        )
    );
    let s = decode(a, &i, &[14, 0, 0, 0, 0, 12]).unwrap();
    assert_eq!(s.percent, Some(60));
    assert!(s.approximate);
    assert_eq!(decode(a, &i, &[14, 0, 0, 0, 0, 21]), None);
}

#[test]
fn headset_levels_and_charging() {
    assert_eq!(
        headsets::request(0),
        (&[6, 0x18][..], 2, "SteelSeries Arctis 7")
    );
    assert_eq!(headset_sample(0, &[6, 0, 99]), Sample::percent(99, false));
    assert_eq!(headset_sample(0, &[6, 0, 101]), None);
    assert_eq!(headset_sample(0, &[6, 0]), None);
    let s = headset_sample(3, &[0, 0, 3, 1]).unwrap();
    assert_eq!(s.percent, Some(75));
    assert!(s.charging && s.approximate);
}
