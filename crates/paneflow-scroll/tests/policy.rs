#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use paneflow_scroll::{Behavior, FlingSource, InputKind, Platform, Situation, behavior};

fn ask(platform: Platform, kind: InputKind) -> Behavior {
    behavior(Situation {
        platform,
        kind,
        reduce_motion: false,
        program_reads_wheel: false,
    })
}

#[test]
fn linux_wayland_glides_notches_resamples_precise_input_and_flings_itself() {
    assert_eq!(
        ask(Platform::LinuxWayland, InputKind::Notch),
        Behavior::Glide
    );
    assert_eq!(
        ask(Platform::LinuxWayland, InputKind::Precise),
        Behavior::Resample(FlingSource::Paneflow)
    );
}

#[test]
fn linux_x11_glides_notches_and_resamples_finger_input_with_its_own_fling() {
    assert_eq!(ask(Platform::LinuxX11, InputKind::Notch), Behavior::Glide);
    assert_eq!(
        ask(Platform::LinuxX11, InputKind::Precise),
        Behavior::Resample(FlingSource::Paneflow)
    );
}

#[test]
fn macos_moves_notches_instantly_and_leaves_the_fling_to_the_system() {
    assert_eq!(ask(Platform::MacOs, InputKind::Notch), Behavior::Instant);
    assert_eq!(
        ask(Platform::MacOs, InputKind::Precise),
        Behavior::Resample(FlingSource::System)
    );
}

#[test]
fn windows_glides_notches_and_leaves_the_fling_to_the_system() {
    assert_eq!(ask(Platform::Windows, InputKind::Notch), Behavior::Glide);
    assert_eq!(
        ask(Platform::Windows, InputKind::Precise),
        Behavior::Resample(FlingSource::System)
    );
}

#[test]
fn reduce_motion_turns_every_animation_off_on_every_platform() {
    for platform in Platform::ALL {
        let reduced = |kind| {
            behavior(Situation {
                platform,
                kind,
                reduce_motion: true,
                program_reads_wheel: false,
            })
        };
        assert_eq!(reduced(InputKind::Notch), Behavior::Instant, "{platform:?}");
        assert_eq!(
            reduced(InputKind::Precise),
            Behavior::Direct,
            "{platform:?}"
        );
    }
}

#[test]
fn a_program_that_reads_the_wheel_receives_it_without_a_glide() {
    for platform in Platform::ALL {
        for kind in InputKind::ALL {
            for reduce_motion in [false, true] {
                let answer = behavior(Situation {
                    platform,
                    kind,
                    reduce_motion,
                    program_reads_wheel: true,
                });
                assert_eq!(answer, Behavior::ForwardToProgram);
                assert!(!answer.animates());
            }
        }
    }
}

#[test]
fn every_combination_has_exactly_one_defined_behavior() {
    let mut seen = std::collections::HashMap::new();
    for platform in Platform::ALL {
        for kind in InputKind::ALL {
            for reduce_motion in [false, true] {
                for program_reads_wheel in [false, true] {
                    let situation = Situation {
                        platform,
                        kind,
                        reduce_motion,
                        program_reads_wheel,
                    };
                    let first = behavior(situation);
                    assert_eq!(behavior(situation), first);
                    assert!(seen.insert(situation, first).is_none());
                }
            }
        }
    }
    assert_eq!(seen.len(), 5 * 2 * 2 * 2);
}

#[test]
fn an_unrecognized_platform_falls_back_to_instant_direct_and_no_fling() {
    let platform = Platform::detect("plan9", false);
    assert_eq!(platform, Platform::Other);
    assert_eq!(ask(platform, InputKind::Notch), Behavior::Instant);
    assert_eq!(ask(platform, InputKind::Precise), Behavior::Direct);
}

#[test]
fn platforms_are_recognized_from_the_os_and_the_session() {
    assert_eq!(Platform::detect("linux", true), Platform::LinuxWayland);
    assert_eq!(Platform::detect("linux", false), Platform::LinuxX11);
    assert_eq!(Platform::detect("macos", false), Platform::MacOs);
    assert_eq!(Platform::detect("windows", false), Platform::Windows);
}
