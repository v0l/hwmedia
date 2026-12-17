#[allow(dead_code)]
#[path = "support/windows_hardware.rs"]
mod windows_hardware;

use windows_hardware::{choose, Candidate, Kind};

fn candidate(kind: Kind, nv12: bool, luid: Option<u64>) -> Candidate {
    Candidate {
        name: format!("{kind:?}"),
        kind,
        nv12,
        luid,
    }
}

#[test]
fn adapter_choice_covers_every_kind_feature_and_luid() {
    let kinds = [
        Kind::Discrete,
        Kind::Integrated,
        Kind::Virtual,
        Kind::Software,
        Kind::Other,
    ];
    for kind in kinds {
        for nv12 in [true, false] {
            for luid in [None, Some(7u64)] {
                for want in [None, Some(7u64), Some(9u64)] {
                    let list = [candidate(kind, nv12, luid)];
                    let usable = kind != Kind::Software && nv12 && (want.is_none() || luid == want);
                    let case = format!("{kind:?} nv12 {nv12} luid {luid:?} want {want:?}");
                    match choose(&list, want) {
                        Ok(index) => {
                            assert!(usable, "{case}");
                            assert_eq!(index, 0, "{case}");
                        }
                        Err(reason) => {
                            assert!(!usable, "{case}");
                            assert!(reason.contains(&format!("({kind:?})")), "{reason}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn a_machine_with_only_a_software_adapter_is_refused_with_the_reason() {
    let warp = Candidate {
        name: "Microsoft Basic Render Driver".into(),
        kind: Kind::Software,
        nv12: true,
        luid: Some(1),
    };
    let reason = choose(&[warp], None).unwrap_err();
    assert!(reason.contains("Microsoft Basic Render Driver"), "{reason}");
    assert!(reason.contains("software adapter"), "{reason}");
    assert_eq!(choose(&[], None).unwrap_err(), "no Direct3D 12 adapter");
}

#[test]
fn the_first_usable_adapter_wins_and_the_decoder_luid_picks_among_them() {
    let list = [
        candidate(Kind::Software, true, Some(1)),
        candidate(Kind::Integrated, true, Some(2)),
        candidate(Kind::Discrete, true, Some(3)),
    ];
    assert_eq!(choose(&list, None), Ok(1));
    assert_eq!(choose(&list, Some(3)), Ok(2));
    let reason = choose(&list, Some(4)).unwrap_err();
    assert!(reason.contains("is not the decoder's 0x4"), "{reason}");
}

#[cfg(not(windows))]
#[test]
fn media_foundation_is_absent_off_windows() {
    let reason = windows_hardware::media_foundation(&hwmedia::Codec::H264).unwrap_err();
    assert!(reason.contains("no hardware h264"), "{reason}");
}
