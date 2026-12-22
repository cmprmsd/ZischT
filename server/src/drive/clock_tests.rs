use super::*;
use std::sync::Arc;

#[test]
fn clock_never_repeats_or_goes_back() {
    let clock = Clock::new(Timestamp(0));
    let mut last = Timestamp(0);
    for _ in 0..10_000 {
        let next = clock.next();
        assert!(next > last);
        last = next;
    }
    let clock = Arc::new(Clock::new(Timestamp(0)));
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let clock = Arc::clone(&clock);
            std::thread::spawn(move || {
                let mut seen = Vec::new();
                for _ in 0..10_000 {
                    seen.push(clock.next());
                }
                assert!(seen.windows(2).all(|w| w[0] < w[1]));
                seen
            })
        })
        .collect();
    let mut all: Vec<_> = threads
        .into_iter()
        .flat_map(|t| t.join().unwrap())
        .collect();
    let total = all.len();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), total);
}

#[test]
fn clock_stays_above_its_floor() {
    let floor = Timestamp(i64::MAX / 2);
    assert!(Clock::new(floor).next() > floor);
}

#[test]
fn wire_format_has_six_fraction_digits_and_z() {
    let ts = Timestamp(1_797_760_800_500_000);
    assert_eq!(ts.to_wire(), "2026-12-20T10:00:00.500000Z");
    for text in [
        "2026-12-20T10:00:00.500000Z",
        "2026-12-20T10:00:00.5Z",
        "2026-12-20T11:00:00.500000123+01:00",
    ] {
        assert_eq!(Timestamp::parse_wire(text), Some(ts), "{text}");
    }
    assert_eq!(
        Timestamp::parse_wire("2026-12-20T10:00:00Z"),
        Some(Timestamp(1_797_760_800_000_000))
    );
    assert_eq!(Timestamp(0).to_wire(), "1970-01-01T00:00:00.000000Z");
    for bad in [
        "",
        "yesterday",
        "2026-12-20",
        "2026-13-20T10:00:00Z",
        "2026-12-20T10:00:00",
        "2026-12-20T10:00:00.Z",
    ] {
        assert_eq!(Timestamp::parse_wire(bad), None, "{bad}");
    }
}
