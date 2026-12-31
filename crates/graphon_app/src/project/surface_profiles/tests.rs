use super::*;
use crate::scene::GesRef;

fn profile(name: &str, uid: u64) -> SurfaceDefinition {
    let mut surface = SurfaceDefinition {
        name: name.into(),
        ..Default::default()
    };
    surface.profile.uid = uid;
    surface
}

#[test]
fn legacy_names_and_stable_uid_survive_rename_and_roundtrip() {
    let mut p = ProjectSettings::from_gproj_str("surfaces:\n- name: concrete\n").unwrap();
    assert_eq!(p.surfaces[0].binding_key(), "concrete");
    assert!(!p.to_gproj_string().unwrap().contains("profile:"));
    p.rename_surface(0, "stone").unwrap();
    let key = p.surfaces[0].binding_key();
    assert!(key.starts_with("surface:"));
    let p = ProjectSettings::from_gproj_str(&p.to_gproj_string().unwrap()).unwrap();
    for reference in ["concrete", "stone", key.as_str()] {
        assert_eq!(p.surface_definition(reference).unwrap().name, "stone");
    }
    assert!(p.surface_definition("surface:0000000000000000").is_none());
}

#[test]
fn profile_inherits_sound_and_per_coefficient_physics_but_allows_explicit_silence() {
    let mut p = ProjectSettings::default();
    let mut base = profile("dry", 33);
    base.walk.gain = 0.4;
    base.profile.impact.clips.push(crate::project::SurfaceClip {
        source: GesRef {
            uid: 123,
            path: String::new(),
        },
        weight: 1.0,
        gain: 1.0,
        pitch: 1.0,
        trim_start: 0.0,
        trim_end: 0.0,
    });
    base.profile.physics = SurfacePhysics {
        friction: Some(0.9),
        restitution: Some(0.2),
    };
    let mut child = profile("wet", 22);
    child.profile.base_uid = Some(33);
    child.profile.physics.friction = Some(0.1);
    child.profile.sound_overrides.insert(SurfaceEvent::Run);
    p.surfaces = vec![child, base];
    assert!(
        (p.resolved_surface_sound("wet", SurfaceEvent::Walk)
            .unwrap()
            .gain
            - 0.4)
            .abs()
            < 1e-6
    );
    assert_eq!(
        p.resolved_surface_sound("wet", SurfaceEvent::Impact)
            .unwrap()
            .clips[0]
            .source
            .uid,
        123
    );
    assert_eq!(
        p.resolved_surface_physics("wet"),
        Some(SurfacePhysics {
            friction: Some(0.1),
            restitution: Some(0.2)
        })
    );
    assert_eq!(
        p.surface_audio_refs()
            .iter()
            .map(|r| r.uid)
            .collect::<Vec<_>>(),
        vec![123]
    );
    assert!(p
        .resolved_surface_sound("wet", SurfaceEvent::Run)
        .unwrap()
        .clips
        .is_empty());
}

#[test]
fn cycles_dangling_bases_and_ambiguous_names_fail_without_rewriting() {
    let mut p = ProjectSettings::default();
    p.surfaces = vec![profile("a", 1), profile("b", 2)];
    p.set_surface_parent(0, Some(1)).unwrap();
    assert!(p.set_surface_parent(1, Some(0)).is_err());
    assert_eq!(p.surfaces[1].profile.base_uid, None);
    p.surfaces[1].profile.base_uid = Some(1);
    assert!(p.resolved_surface_sound("a", SurfaceEvent::Walk).is_none());
    p.surfaces[1].profile.base_uid = Some(987);
    assert!(p.resolved_surface_physics("a").is_none());
    p.surfaces[1].profile.aliases.push("a".into());
    assert!(p.surface_definition("a").is_none());
    assert!(p.rename_surface(0, "b").is_err());
    p.surfaces[1].profile.uid = 1;
    assert!(p.surface_definition("surface:0000000000000001").is_none());
}
