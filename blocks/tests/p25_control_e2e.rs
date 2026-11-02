//! `P25ControlDecoder` against a real off-air control channel, with
//! dsd-fme as the oracle.
//!
//! Fixture: `fixtures/p25cc_774206_disc48k.s8` — 40 s of the local P25
//! system's site-2 control channel (774.20625 MHz; WACN BEE00, SYSID 5E4,
//! NAC 5E2, RFSS 1) received 2026-11-01 22:45 UTC on the RSPdx, antenna
//! A, channelised to 48 kHz and FM-discriminated (full scale = 5 kHz
//! deviation), stored as int8. dsd-fme (`-f1 -s 48000`) over the same
//! audio reports the identity above, the channel plan (iden 1 FDMA
//! 762.00625 MHz / 6.25 kHz, iden 3 TDMA 762.00625 MHz / 12.5 kHz,
//! among others), group voice grant updates on Phase II channels
//! (`Channel 1 [3584] Group 1 [1558]`, `[3585] … [1821]`), encrypted
//! group voice grants, adjacent-site and secondary-CC broadcasts.

use std::path::PathBuf;

use ferrite_blocks::P25ControlDecoder;

fn fixture() -> Vec<f32> {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("tests/fixtures/p25cc_774206_disc48k.s8");
    std::fs::read(&p)
        .unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
        .into_iter()
        .map(|b| f32::from(b as i8) / 127.0)
        .collect()
}

fn run(chunk: usize) -> (Vec<ferrite_blocks::p25::TrunkEvent>, P25ControlDecoder) {
    let mut dec = P25ControlDecoder::new(48_000.0, false);
    let mut events = Vec::new();
    for c in fixture().chunks(chunk) {
        events.extend(dec.push(c));
    }
    (events, dec)
}

fn dump(events: &[ferrite_blocks::p25::TrunkEvent], dec: &P25ControlDecoder) -> String {
    let mut out = format!("{:?} {:?}\n", dec.frames.stats, dec.tracker.stats);
    for e in events {
        out.push_str(&serde_json::to_string(e).unwrap());
        out.push('\n');
    }
    out
}

#[test]
fn decodes_the_control_channel_like_dsd_fme() {
    let (events, dec) = run(4_096);
    let d = dump(&events, &dec);

    // Nearly every TSDU block passes its CRC on this strong channel.
    let st = dec.frames.stats;
    assert!(st.tsbk_ok > 1_000, "too few TSBKs:\n{d}");
    assert!(
        st.tsbk_ok * 10 > (st.tsbk_ok + st.tsbk_bad) * 9,
        "CRC pass rate < 90 %:\n{d}"
    );

    // System identity.
    assert!(
        events.iter().any(|e| e.event == "system"
            && e.wacn.as_deref() == Some("BEE00")
            && e.sysid.as_deref() == Some("5E4")
            && e.nac.as_deref() == Some("5E2")
            && e.rfss == Some(1)
            && e.site == Some(2)),
        "system identity missing:\n{d}"
    );

    // Channel plan: iden 1 FDMA and iden 3 Phase II, both from 762.00625.
    let iden = |n: u8| {
        events
            .iter()
            .find(|e| e.event == "iden" && e.iden == Some(n))
    };
    let i1 = iden(1).unwrap_or_else(|| panic!("iden 1 missing:\n{d}"));
    assert_eq!(i1.base_hz, Some(762_006_250.0));
    assert_eq!(i1.spacing_hz, Some(6_250.0));
    assert_eq!(i1.slots, Some(1));
    let i3 = iden(3).unwrap_or_else(|| panic!("iden 3 missing:\n{d}"));
    assert_eq!(i3.base_hz, Some(762_006_250.0));
    assert_eq!(i3.spacing_hz, Some(12_500.0));
    assert_eq!(i3.slots, Some(2));

    // dsd-fme's grant updates: [3584] TG 1558 and [3585] TG 1821 — the two
    // slots of the 770.83125 MHz Phase II carrier.
    let has_call = |tg: u32, ch: &str, slot: u8| {
        events.iter().any(|e| {
            e.event == "call"
                && e.tg == Some(tg)
                && e.ch.as_deref() == Some(ch)
                && e.freq_hz == Some(770_831_250.0)
                && e.slot == Some(slot)
        })
    };
    assert!(has_call(1558, "3584", 0), "TG 1558 on [3584] missing:\n{d}");
    assert!(has_call(1821, "3585", 1), "TG 1821 on [3585] missing:\n{d}");
    // dsd-fme lists encrypted group voice grants; so must we.
    assert!(
        events
            .iter()
            .any(|e| e.event == "call" && e.enc == Some(true) && e.src.is_some()),
        "no encrypted grant with a source unit:\n{d}"
    );

    // Calls end once the control channel stops refreshing them.
    assert!(
        events
            .iter()
            .any(|e| e.event == "end" && e.duration_s.is_some()),
        "no call ended:\n{d}"
    );
    // Sites are announced once each, not on every broadcast.
    let sites = events.iter().filter(|e| e.event == "site").count();
    assert!(sites < 12, "site events repeat ({sites}):\n{d}");
}

#[test]
fn chunking_does_not_change_the_result() {
    let (a, _) = run(4_096);
    let (b, _) = run(997);
    let key = |v: &[ferrite_blocks::p25::TrunkEvent]| {
        v.iter()
            .map(|e| serde_json::to_string(e).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(key(&a), key(&b));
}
