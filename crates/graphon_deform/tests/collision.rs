use glam::{Mat4, Quat, Vec3};
use graphon_deform::collision::{
    ColliderProxy, CollisionFilter, CollisionScene, CollisionShape, ContactMaterial,
};
use graphon_physics::{BakedShape, BodyParams, ColliderKind, PhysicsWorld};

fn proxy(shape: CollisionShape) -> ColliderProxy {
    ColliderProxy {
        entity_id: 7,
        position: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        motion_origin: Vec3::ZERO,
        linear_velocity: Vec3::ZERO,
        angular_velocity: Vec3::ZERO,
        layer_mask: u16::MAX,
        material: ContactMaterial::default(),
        shape,
    }
}

#[test]
fn analytical_primitives_have_signed_distance() {
    let cases = [
        (
            CollisionShape::Sphere { radius: 1.0 },
            Vec3::new(1.25, 0.0, 0.0),
            0.25,
        ),
        (
            CollisionShape::Capsule {
                half_height: 1.0,
                radius: 0.5,
            },
            Vec3::new(0.75, 0.0, 0.0),
            0.25,
        ),
        (
            CollisionShape::Box { half: Vec3::ONE },
            Vec3::new(1.25, 0.0, 0.0),
            0.25,
        ),
        (
            CollisionShape::Cylinder {
                half_height: 1.0,
                radius: 1.0,
            },
            Vec3::new(1.25, 0.0, 0.0),
            0.25,
        ),
    ];
    for (shape, point, expected) in cases {
        let sample = proxy(shape).sample(point).unwrap();
        assert!((sample.signed_distance - expected).abs() < 1.0e-5);
        assert!(sample.normal.is_finite());
    }

    let cone = proxy(CollisionShape::Cone {
        half_height: 1.0,
        radius: 1.0,
    });
    let cone_sample = cone.sample(Vec3::new(0.0, 1.25, 0.0)).unwrap();
    assert!(cone_sample.signed_distance > 0.0);
    assert!(cone_sample.normal.is_finite());

    let plane = ColliderProxy::plane(
        9,
        Vec3::new(0.0, 2.0, 0.0),
        Vec3::Y,
        u16::MAX,
        ContactMaterial::default(),
    )
    .unwrap();
    assert!(
        (plane
            .sample(Vec3::new(0.0, 2.5, 0.0))
            .unwrap()
            .signed_distance
            - 0.5)
            .abs()
            < 1.0e-6
    );
    assert!(
        (plane
            .sample(Vec3::new(0.0, 1.5, 0.0))
            .unwrap()
            .signed_distance
            + 0.5)
            .abs()
            < 1.0e-6
    );
}

#[test]
fn physics_capsules_are_not_truncated_to_32() {
    let mut physics = PhysicsWorld::new(Vec3::ZERO);
    let params = BodyParams {
        collider: ColliderKind::Capsule,
        size: Some([0.5, 2.0, 0.5]),
        ..BodyParams::default()
    };
    for index in 0..40_u64 {
        physics.add_body(
            index + 1,
            &params,
            Mat4::from_translation(Vec3::new(index as f32 * 2.0, 0.0, 0.0)),
        );
    }

    let scene = CollisionScene::from_physics(
        &physics,
        CollisionFilter::default(),
        ContactMaterial::default(),
    )
    .unwrap();
    assert_eq!(scene.len(), 40);

    let packed = scene.pack().unwrap();
    assert_eq!(packed.params.count, 40);
    assert_eq!(packed.colliders.len(), 40);
}

#[test]
fn compound_is_flattened_and_entity_filter_is_applied() {
    let mut physics = PhysicsWorld::new(Vec3::ZERO);
    let params = BodyParams::default();
    let shapes = [
        BakedShape::Sphere {
            center: [-1.0, 0.0, 0.0],
            radius: 0.5,
        },
        BakedShape::Box {
            center: [1.0, 0.0, 0.0],
            half: [0.5, 0.5, 0.5],
        },
    ];
    physics.add_body_shapes(100, &params, Mat4::IDENTITY, &shapes);

    let scene = CollisionScene::from_physics(
        &physics,
        CollisionFilter::default(),
        ContactMaterial::default(),
    )
    .unwrap();
    assert_eq!(scene.len(), 2);

    let filtered = CollisionScene::from_physics(
        &physics,
        CollisionFilter {
            owner_entity: Some(100),
            ..CollisionFilter::default()
        },
        ContactMaterial::default(),
    )
    .unwrap();
    assert!(filtered.is_empty());
}

#[test]
fn collision_layers_and_motion_are_preserved() {
    let mut physics = PhysicsWorld::new(Vec3::ZERO);
    let mut params = BodyParams {
        collider: ColliderKind::Sphere,
        collision_layer: 3,
        friction: Some(0.73),
        ..BodyParams::default()
    };
    physics.add_body(11, &params, Mat4::IDENTITY);
    let mut masks = [u16::MAX; 16];
    masks[3] = 1u16 << 2;
    physics.set_layer_masks(masks);
    physics.set_body_velocities(11, Vec3::new(2.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0));

    let scene = CollisionScene::from_physics(
        &physics,
        CollisionFilter {
            collision_layer: 2,
            ..CollisionFilter::default()
        },
        ContactMaterial {
            stiffness: 42_000.0,
            thickness: 0.02,
            ..ContactMaterial::default()
        },
    )
    .unwrap();
    assert_eq!(scene.len(), 1);
    let collider = &scene.colliders()[0];
    assert!((collider.material.friction - 0.73).abs() < 1.0e-6);
    assert_eq!(collider.material.stiffness, 42_000.0);
    assert_eq!(collider.material.thickness, 0.02);
    assert_eq!(collider.linear_velocity, Vec3::new(2.0, 0.0, 0.0));

    params.collision_layer = 4;
    physics.add_body(12, &params, Mat4::IDENTITY);
    masks[4] = 0;
    physics.set_layer_masks(masks);
    let blocked = CollisionScene::from_physics(
        &physics,
        CollisionFilter {
            collision_layer: 5,
            ..CollisionFilter::default()
        },
        ContactMaterial::default(),
    )
    .unwrap();
    assert!(blocked.is_empty());
}

#[test]
fn all_stage16_shape_kinds_pack_without_legacy_capsule_limit() {
    use graphon_deform::collision::{
        KIND_BOX, KIND_CAPSULE, KIND_CONE, KIND_CYLINDER, KIND_HULL, KIND_MESH, KIND_PLANE,
        KIND_SPHERE,
    };

    let mut scene = CollisionScene::new(CollisionFilter::default()).unwrap();
    let shapes = vec![
        CollisionShape::Sphere { radius: 1.0 },
        CollisionShape::Capsule {
            half_height: 1.0,
            radius: 0.5,
        },
        CollisionShape::Box { half: Vec3::ONE },
        CollisionShape::Plane { normal: Vec3::Y },
        CollisionShape::Cylinder {
            half_height: 1.0,
            radius: 0.5,
        },
        CollisionShape::Cone {
            half_height: 1.0,
            radius: 0.5,
        },
        CollisionShape::Hull {
            vertices: vec![
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
                Vec3::new(0.0, 0.0, 1.0),
            ],
            triangles: vec![[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]],
        },
        CollisionShape::Mesh {
            vertices: vec![
                Vec3::new(-1.0, 0.0, -1.0),
                Vec3::new(1.0, 0.0, -1.0),
                Vec3::new(0.0, 0.0, 1.0),
            ],
            triangles: vec![[0, 1, 2]],
        },
    ];

    for (index, shape) in shapes.into_iter().enumerate() {
        let mut collider = proxy(shape);
        collider.entity_id = 100 + index as u64;
        scene.push(collider).unwrap();
    }

    let packed = scene.pack().unwrap();
    let kinds: Vec<u32> = packed
        .colliders
        .iter()
        .map(|collider| collider.meta[0])
        .collect();
    assert_eq!(
        kinds,
        vec![
            KIND_SPHERE,
            KIND_CAPSULE,
            KIND_BOX,
            KIND_PLANE,
            KIND_CYLINDER,
            KIND_CONE,
            KIND_HULL,
            KIND_MESH,
        ]
    );
    assert_eq!(packed.params.count, 8);
    assert_eq!(packed.triangles.len(), 5);
}

#[test]
fn degenerate_hull_does_not_create_a_cpu_contact() {
    let collider = proxy(CollisionShape::Hull {
        vertices: vec![Vec3::ZERO, Vec3::X, Vec3::Y],
        triangles: Vec::new(),
    });
    assert!(collider.sample(Vec3::ZERO).is_none());
}
