use glam::{Quat, Vec3};
use graphon_deform::{
    collision::{CollisionFilter, ContactMaterial},
    coupling::{CharacterProxy, QueryBounds, RigidHistory},
};
fn character(id: u64, x: f32) -> CharacterProxy {
    CharacterProxy {
        entity_id: id,
        position: Vec3::new(x, 0., 0.),
        rotation: Quat::IDENTITY,
        radius: 0.5,
        half_height: 0.8,
        linear_velocity: Vec3::X,
        angular_velocity: Vec3::Y,
        friction: 0.5,
        collision_layer: 0,
        layer_mask: 0xffff,
    }
}
#[test]
fn rigid_history_interpolates_and_removes() {
    let mut history = RigidHistory::default();
    history
        .capture_snapshots(
            0.,
            [character(1, 0.).snapshot(), character(2, 1.).snapshot()],
        )
        .unwrap();
    let mut next = character(1, 2.);
    next.rotation = Quat::from_rotation_y(1.);
    next.linear_velocity = Vec3::X * 3.;
    history.capture_snapshots(1., [next.snapshot()]).unwrap();
    let sample = history.sample(0.5).unwrap();
    assert_eq!(sample.len(), 1);
    assert!((sample[0].position.x - 1.).abs() < 1e-6);
    assert!((sample[0].linear_velocity.x - 2.).abs() < 1e-6);
    assert!(sample[0].rotation.dot(Quat::from_rotation_y(0.5)).abs() > 0.9999);
    history.invalidate_previous(1);
    assert_eq!(history.sample(0.5).unwrap()[0].position.x, 2.);
}
#[test]
fn selects_nearby_and_excludes_owner() {
    let mut history = RigidHistory::default();
    history
        .capture_snapshots(
            0.,
            [
                character(1, 0.).snapshot(),
                character(2, 100.).snapshot(),
                character(3, 1.).snapshot(),
            ],
        )
        .unwrap();
    let bounds = QueryBounds {
        min: Vec3::splat(-0.2),
        max: Vec3::splat(0.2),
        margin: 0.1,
    };
    let packed = history
        .pack_at(
            0.,
            CollisionFilter {
                owner_entity: Some(3),
                ..Default::default()
            },
            ContactMaterial::default(),
            bounds,
        )
        .unwrap();
    assert_eq!(packed.params.count, 1);
    assert_eq!(packed.colliders.len(), 1);
}
#[test]
fn rejects_duplicate_time_and_invalid_bounds() {
    let mut history = RigidHistory::default();
    history
        .capture_snapshots(1., [character(1, 0.).snapshot()])
        .unwrap();
    assert!(history
        .capture_snapshots(1., [character(1, 1.).snapshot()])
        .is_err());
    assert!(QueryBounds {
        min: Vec3::ONE,
        max: Vec3::ZERO,
        margin: 0.
    }
    .validate()
    .is_err());
}

#[test]
fn jolt_two_way_reaction_changes_linear_and_angular_momentum() {
    use glam::Mat4;
    use graphon_deform::coupling::{ReactionConsumer, ReactionLimits, RigidReaction};
    use graphon_physics::{BodyKind, BodyParams, ColliderKind, PhysicsWorld};
    let mut world = PhysicsWorld::new(Vec3::ZERO);
    world.add_body(
        77,
        &BodyParams {
            kind: BodyKind::Dynamic,
            collider: ColliderKind::Box,
            mass: 10.0,
            ..BodyParams::default()
        },
        Mat4::IDENTITY,
    );
    let center = world.body_center_of_mass_world(77).unwrap();
    let mut bridge = ReactionConsumer::default();
    let packet = RigidReaction {
        entity: 77,
        generation: 1,
        tick: 9,
        substep: 0,
        center: center + Vec3::Y,
        impulse: Vec3::X * 2.0,
        angular_impulse: Vec3::ZERO,
    };
    assert!(bridge.apply(&mut world, packet, 10, 1, ReactionLimits::default()));
    let (linear, angular) = world.body_velocities(77).unwrap();
    assert!(linear.x > 0.0);
    assert!(
        angular.z < 0.0,
        "offset reaction must induce angular momentum"
    );
    assert!(
        !bridge.apply(&mut world, packet, 10, 1, ReactionLimits::default()),
        "repeated packet double-applied a contact"
    );
    assert!(bridge.apply(
        &mut world,
        RigidReaction {
            substep: 1,
            ..packet
        },
        10,
        1,
        ReactionLimits::default()
    ));
    assert!(
        !bridge.apply(
            &mut world,
            RigidReaction {
                substep: 2,
                ..packet
            },
            11,
            2,
            ReactionLimits::default()
        ),
        "recreated entity received stale impulse"
    );
    assert!(
        !bridge.apply(
            &mut world,
            RigidReaction { tick: 0, ..packet },
            10,
            1,
            ReactionLimits::default()
        ),
        "old frame impulse must expire"
    );
}

#[test]
fn jolt_rigid_export_preserves_authoritative_mass_and_kinematics() {
    use glam::Mat4;
    use graphon_deform::coupling::jolt_bridge::capture_jolt_bodies;
    use graphon_physics::{BodyKind, BodyParams, ColliderKind, PhysicsWorld};
    use std::collections::BTreeMap;
    let mut world = PhysicsWorld::new(Vec3::ZERO);
    world.add_body(
        7,
        &BodyParams {
            kind: BodyKind::Dynamic,
            collider: ColliderKind::Box,
            mass: 20.0,
            ..BodyParams::default()
        },
        Mat4::from_translation(Vec3::new(1.0, 3.0, 0.0)),
    );
    world.add_body(
        9,
        &BodyParams {
            kind: BodyKind::Kinematic,
            collider: ColliderKind::Sphere,
            ..BodyParams::default()
        },
        Mat4::IDENTITY,
    );
    assert!(world.set_body_velocities(7, Vec3::X * 2.0, Vec3::Y));
    let generations = BTreeMap::from([(7, 3), (9, 4)]);
    let (bodies, targets) = capture_jolt_bodies(&world, &[9, 7], &generations).unwrap();
    assert_eq!(bodies.len(), 2);
    assert_eq!((targets[0].entity, targets[0].generation), (9, 4));
    assert_eq!(bodies[0].pos_invm[3], 0.0, "kinematic rigid gets force");
    assert!((bodies[1].pos_invm[3] - world.body_mass(7).unwrap().recip()).abs() < 1e-6);
    assert!((bodies[1].vel_rad[0] - 2.0).abs() < 1e-6);
    assert!(capture_jolt_bodies(&world, &[7, 7], &generations).is_err());
    assert!(capture_jolt_bodies(&world, &[7, 10], &generations).is_err());
}

#[test]
fn rigid_coupling_wgsl_parses_and_validates() {
    use graphon_deform::coupling::rigid_gpu::SOURCE;
    let module = naga::front::wgsl::parse_str(SOURCE).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
    for entry in [
        "rigid_clear_forces",
        "rigid_contact_couple",
        "rigid_project_sdf",
        "rigid_integrate",
    ] {
        assert!(
            module.entry_points.iter().any(|ep| ep.name == entry),
            "{entry}"
        );
    }
    use graphon_deform::coupling::rigid_gpu::{RigidBody, RigidParams};
    assert_eq!(std::mem::size_of::<RigidBody>(), 80);
    assert_eq!(std::mem::size_of::<RigidParams>(), 48);
    for (_, ty) in module.types.iter() {
        let expected = match ty.name.as_deref() {
            Some("RigidBody") => 80,
            Some("RigidParams") => 48,
            _ => continue,
        };
        let naga::TypeInner::Struct { span, .. } = &ty.inner else {
            panic!("rigid ABI type must be a WGSL struct");
        };
        assert_eq!(*span, expected, "{:?}", ty.name);
    }
}
