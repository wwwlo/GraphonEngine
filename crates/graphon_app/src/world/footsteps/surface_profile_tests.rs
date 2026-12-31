use super::*;
use crate::{
    project::{SurfaceDefinition, SurfaceProfile},
    scene::ComponentKind,
};

fn world() -> World {
    let mut world = super::super::surface::tests::world_with_two_surfaces(
        [graphon_render::mesh::VERTEX_COLOR_WHITE; 6],
    );
    let mut base = SurfaceDefinition {
        name: "metal".into(),
        profile: SurfaceProfile {
            uid: 51,
            ..Default::default()
        },
        ..Default::default()
    };
    base.profile.physics.friction = Some(0.82);
    base.profile.impact = SurfaceSoundSet {
        max_distance: 0.0,
        bus: "Contacts".into(),
        clips: vec![SurfaceClip {
            source: GesRef {
                uid: 0,
                path: "procedural:ping".into(),
            },
            weight: 1.0,
            gain: 0.25,
            pitch: 1.0,
            trim_start: 0.0,
            trim_end: 0.0,
        }],
        ..Default::default()
    };
    let mut child = SurfaceDefinition {
        name: "blue metal".into(),
        ..Default::default()
    };
    child.profile.uid = 52;
    child.profile.base_uid = Some(51);
    world.instances[0].sound_surfaces.default = child.binding_key();
    world.instances[0].physics = Some(graphon_physics::BodyParams {
        friction: Some(0.3),
        restitution: Some(0.15),
        ..Default::default()
    });
    world.project.surfaces = vec![base, child];
    world.project.default_surface.clear();
    world.project.footsteps.max_query_distance = 0.0;
    world.project.footsteps.max_new_voices_per_frame = 1;
    world.reload_surface_audio();
    world
}

#[test]
fn surface_profile_inherited_friction_reaches_real_body_and_disable_restores_authored() {
    let mut w = world();
    let mut solver = graphon_physics::ReplayWorld::new(Vec3::NEG_Y);
    let add = |w: &World, solver: &mut graphon_physics::ReplayWorld| {
        assert!(World::add_play_object_body(
            &w.meshes,
            solver,
            &w.instances[0],
            Some(&w.project)
        ));
        solver.body_surface(77).unwrap()
    };
    let (a, b) = add(&w, &mut solver);
    assert!(
        (a - 0.82).abs() < 0.00001 && (b - 0.15).abs() < 0.00001,
        "{a} {b}"
    );
    assert_eq!(w.instances[0].physics.unwrap().friction, Some(0.3));
    let key = w.instances[0]
        .component_rows()
        .into_iter()
        .find(|r| r.kind == ComponentKind::SurfaceBinding)
        .unwrap()
        .key;
    assert!(w.instances[0].set_component_enabled(key, false));
    solver.remove_body(77);
    let (a, b) = add(&w, &mut solver);
    assert!((a - 0.3).abs() < 0.00001 && (b - 0.15).abs() < 0.00001);
}

#[test]
fn surface_profile_started_contact_queues_one_inherited_clip_obeys_budget_and_stopped_silent() {
    let mut w = world();
    let mut event = graphon_physics::CollisionEvent {
        a: 77,
        b: 99,
        kind: graphon_physics::ContactEventKind::Started,
        impulse: 3.0,
        point: Vec3::ZERO,
    };
    assert!(w.emit_contact_surface_sound(&event));
    std::mem::swap(&mut event.a, &mut event.b);
    assert!(!w.emit_contact_surface_sound(&event));
    assert_eq!(w.play_sound_requests.len(), 1);
    assert_eq!(w.play_sound_requests[0].buffer, "procedural:ping");
    assert_eq!(w.play_sound_requests[0].bus, "Contacts");
    assert_eq!(w.play_sound_requests[0].gain, 0.25);
    w.process_footsteps();
    event.kind = graphon_physics::ContactEventKind::Stopped;
    assert!(!w.emit_contact_surface_sound(&event));
    event.kind = graphon_physics::ContactEventKind::Started;
    event.impulse = 0.0;
    assert!(!w.emit_contact_surface_sound(&event));
    assert_eq!(w.play_sound_requests.len(), 1);
}

#[test]
fn surface_profile_static_floor_and_disabled_emitter_never_schedule_step_queries() {
    let mut w = world();
    let movement = graphon_physics::CharacterMove {
        delta: Vec3::X,
        grounded: true,
        ground_normal: Vec3::Y,
        ground_body: None,
        stepped: false,
        hit_ceiling: false,
    };
    w.playing = true;
    w.footstep_movement(77, &movement, 0.1, Vec3::ZERO);
    assert!(w.footsteps.states.is_empty() && w.footsteps.cues.is_empty());
    w.instances[0].footsteps = Some(FootstepRig::default());
    let key = w.instances[0]
        .component_rows()
        .into_iter()
        .find(|r| r.kind == ComponentKind::FootstepEmitter)
        .unwrap()
        .key;
    assert!(w.instances[0].set_component_enabled(key, false));
    w.footstep_movement(77, &movement, 0.1, Vec3::ZERO);
    w.process_footsteps();
    assert!(w.footsteps.cues.is_empty() && w.footsteps.states.is_empty());
    assert_eq!(
        w.footsteps.stats.targeted_queries + w.footsteps.stats.fallback_queries,
        0
    );
}
