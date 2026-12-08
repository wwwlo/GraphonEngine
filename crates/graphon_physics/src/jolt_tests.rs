//! Тесты паритета jolt-адаптера: те же сценарии и допуски, что в
//! rapier-сьюте (lib.rs::tests) — замена бэкенда не должна менять
//! наблюдаемое поведение движка. Каждый тест помечен именем
//! соответствующего rapier-теста.

use glam::{Mat4, Quat, Vec3};

use crate::jolt_world::PhysicsWorldJolt;
use crate::replay::ReplayWorld;
use crate::{BakedShape, BodyKind, BodyParams, ColliderKind, ContactEventKind, JointKind};

const DT: f32 = 1.0 / 60.0;

fn floor(_t: f32) -> Mat4 {
    // Пол 10×0.2×10 с верхом на y=0 (центр −0.1) — как в rapier-сьюте.
    Mat4::from_translation(Vec3::new(0.0, -0.1, 0.0)) * Mat4::from_scale(Vec3::new(10.0, 0.2, 10.0))
}

fn dyn_params(collider: ColliderKind) -> BodyParams {
    BodyParams {
        kind: BodyKind::Dynamic,
        collider,
        ..Default::default()
    }
}

/// Сила в точке и скорость контакта должны создавать ожидаемый момент.
#[test]
fn jolt_replay_force_at_point_generates_rotation() {
    let mut world = ReplayWorld::new(Vec3::ZERO);
    world.add_body(7, &dyn_params(ColliderKind::Box), Mat4::IDENTITY);
    assert!(world.body_mass(7).unwrap() > 0.0);
    assert_eq!(world.body_velocity_at_point(999, Vec3::X), None);
    assert!(!world.apply_force_at_point(999, Vec3::Y, Vec3::X));
    assert!(!world.apply_force_at_point(7, Vec3::NAN, Vec3::X));
    assert!(world.apply_force_at_point(7, Vec3::Y * 90.0, Vec3::X));
    assert!(matches!(
        world.ops().last(),
        Some(crate::replay::Op::ApplyTorque { id: 7, .. })
    ));
    world.step(DT);
    let (lin, ang) = world.body_velocities(7).unwrap();
    assert!(lin.y > 0.0 && ang.z > 0.0);
    let contact_v = world.body_velocity_at_point(7, Vec3::X).unwrap();
    assert!(contact_v.y > lin.y);
}

/// dynamic_box_lands_on_static_floor
#[test]
fn jolt_dynamic_box_lands_on_static_floor() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(1, &BodyParams::default(), floor(10.0));
    world.add_body(
        2,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)),
    );
    for _ in 0..180 {
        world.step(DT);
    }
    let y = world.body_position(2).unwrap().y;
    assert!(
        (y - 0.5).abs() < 0.05,
        "куб лежит на полу: y = {y}, ожидалось ≈ 0.5"
    );
    assert!((world.body_position(1).unwrap().y + 0.1).abs() < 1e-5);
}

/// Полный оперативный снимок должен воспроизводить последующие
/// шаги с теми же хэшами, включая начало контактов и warm starting.
#[test]
fn jolt_runtime_snapshot_replays_same_contact_sequence() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(1, &BodyParams::default(), floor(10.0));
    world.add_body(
        2,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0)),
    );
    for _ in 0..15 {
        world.step(DT);
    }
    let snapshot = world.snapshot();
    let hash_at_snapshot = world.state_hash();
    let mut original = Vec::new();
    for _ in 0..60 {
        world.step(DT);
        original.push(world.state_hash());
    }
    world.restore_snapshot(&snapshot);
    assert_eq!(world.state_hash(), hash_at_snapshot, "restore exact state");
    for expected in original {
        world.step(DT);
        assert_eq!(
            world.state_hash(),
            expected,
            "identical contact/solver trajectory"
        );
    }
}

/// Полный GPSA-снимок на диск и обратно: joints, mesh BVH,
/// actor-ID mapping, warm-start и contact persistence дают ту же
/// покадровую траекторию после загрузки в НОВЫЙ мир.
#[test]
fn jolt_file_snapshot_roundtrip_restores_exact_trajectory() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(1, &BodyParams::default(), floor(10.0));
    world.add_body(
        2,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)),
    );
    world.add_body(
        3,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(0.6, 4.0, 0.0)),
    );
    world.add_body_mesh(
        4,
        &BodyParams::default(),
        Mat4::from_translation(Vec3::new(-3.0, 0.0, 0.0)),
        &[[-1.0, 0.0, -1.0], [1.0, 0.0, -1.0], [0.0, 0.0, 1.0]],
        &[[0, 1, 2]],
    );
    for _ in 0..18 {
        world.step(DT);
    }
    let bytes = world.snapshot().to_bytes().expect("serialize GPSA");
    assert_eq!(&bytes[..4], b"GPSA");
    let parsed =
        crate::jolt_world::PhysicsWorldSnapshot::from_bytes(&bytes).expect("deserialize GPSA");
    let mut restored = PhysicsWorldJolt::new(Vec3::ZERO);
    restored.restore_snapshot(&parsed);
    assert_eq!(
        restored.state_hash(),
        world.state_hash(),
        "serialized core hash"
    );

    let filename = std::env::temp_dir().join(format!(
        "graphon_physics_snapshot_{}.gpsa",
        std::process::id(),
    ));
    world.save_snapshot_to_file(&filename).expect("save file");
    let mut from_file = PhysicsWorldJolt::new(Vec3::ZERO);
    let load_result = from_file.load_snapshot_from_file(&filename);
    std::fs::remove_file(&filename).ok();
    load_result.expect("load snapshot file");
    assert_eq!(from_file.state_hash(), world.state_hash());

    for frame in 0..90 {
        world.step(DT);
        restored.step(DT);
        from_file.step(DT);
        let expected = world.state_hash();
        assert_eq!(
            restored.state_hash(),
            expected,
            "buffer restore frame {frame}"
        );
        assert_eq!(
            from_file.state_hash(),
            expected,
            "file restore frame {frame}"
        );
    }

    let mut corrupted = bytes;
    corrupted[0] = b'X';
    assert!(crate::jolt_world::PhysicsWorldSnapshot::from_bytes(&corrupted).is_err());
}

/// Принудительный сон/пробуждение изолированного тела записывается в replay.
#[test]
fn jolt_replay_sleep_wake_roundtrip() {
    let mut world = ReplayWorld::new(Vec3::ZERO);
    let params = dyn_params(ColliderKind::Box);
    world.add_body(
        12,
        &params,
        Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)),
    );
    assert!(world.sleep_body(12));
    assert!(world.is_sleeping(12));
    world.step(DT);
    assert!(world.wake_body(12));
    assert!(!world.is_sleeping(12));
    world.step(DT);
    let ops = crate::replay::decode_replay(&crate::replay::encode_replay(world.ops()))
        .expect("encode-decode replay");
    assert_eq!(ops, world.ops());
    assert_eq!(
        crate::replay::replay(&ops).expect("replay deterministic"),
        2
    );
}

#[test]
fn jolt_shape_cast_sphere_hits_box_without_tunneling() {
    let mut world = PhysicsWorldJolt::new(Vec3::ZERO);
    world.add_body(
        11,
        &BodyParams::default(),
        Mat4::from_translation(Vec3::new(3.0, 0.0, 0.0)),
    );
    let (id, toi, normal, _) = world
        .shape_cast_sphere(Vec3::ZERO, 0.5, Vec3::X * 5.0, 0xFFFF, None)
        .expect("sweep hits box along displacement");
    assert_eq!(id, 11);
    assert!((toi - 0.4).abs() < 0.01, "box contact at x=2: toi={toi}");
    assert!(
        normal.dot(Vec3::X) > 0.9,
        "normal toward obstacle: {normal:?}"
    );
    assert!(world
        .shape_cast_sphere(Vec3::ZERO, 0.5, -Vec3::X * 5.0, 0xFFFF, None,)
        .is_none());
    assert!(
        world
            .shape_cast_sphere(Vec3::ZERO, 0.5, Vec3::X * 5.0, 0xFFFF, Some(11),)
            .is_none(),
        "exclude own body"
    );
}

#[test]
fn jolt_shape_cast_sphere_hits_thin_triangle_mesh() {
    let mut world = PhysicsWorldJolt::new(Vec3::ZERO);
    world.add_body_mesh(
        17,
        &BodyParams::default(),
        Mat4::IDENTITY,
        &[[3.0, -2.0, -2.0], [3.0, 2.0, -2.0], [3.0, 0.0, 2.0]],
        &[[0, 1, 2]],
    );
    let (id, toi, normal, _) = world
        .shape_cast_sphere(Vec3::ZERO, 0.25, Vec3::X * 6.0, 0xFFFF, None)
        .expect("continuous sweep hits zero-thickness mesh");
    assert_eq!(id, 17);
    assert!(
        (toi - (2.75 / 6.0)).abs() < 0.015,
        "thin triangle: toi={toi}"
    );
    assert!(normal.dot(Vec3::X) > 0.9, "normal: {normal:?}");
}

#[test]
fn jolt_joint_island_can_sleep_and_wake_atomically() {
    let mut world = ReplayWorld::new(Vec3::ZERO);
    let params = dyn_params(ColliderKind::Box);
    world.add_body(1, &params, Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)));
    world.add_body(2, &params, Mat4::from_translation(Vec3::new(1.0, 3.0, 0.0)));
    assert!(world.add_joint(1, 2, JointKind::Fixed, Vec3::X * 0.5, -Vec3::X * 0.5));
    world.step(DT);
    assert!(!world.sleep_body(1), "partial ragdoll sleep is forbidden");
    assert!(world.sleep_island(1));
    assert!(world.is_sleeping(1) && world.is_sleeping(2));
    world.step(DT);
    assert!(world.wake_island(2));
    assert!(!world.is_sleeping(1) && !world.is_sleeping(2));
    world.step(DT);
    let bytes = crate::replay::encode_replay(world.ops());
    let restored = crate::replay::decode_replay(&bytes).unwrap();
    assert_eq!(restored, world.ops());
    assert_eq!(crate::replay::replay(&restored).unwrap(), 3);
}

#[test]
fn jolt_character_cannot_push_dynamic_body_through_a_wall() {
    let mut world = PhysicsWorldJolt::new(Vec3::ZERO);
    let params = dyn_params(ColliderKind::Box);
    // Неподвижная стена вплотную перед персонажем, коробка за ней.
    world.add_body(
        71,
        &BodyParams::default(),
        Mat4::from_translation(Vec3::new(1.0, 0.0, 0.0)),
    );
    world.add_body(
        72,
        &params,
        Mat4::from_translation(Vec3::new(3.0, 0.0, 0.0)),
    );
    let (_, pushed) = world.move_character_push_ex(
        999,
        Vec3::ZERO,
        Vec3::X * 4.0,
        0.3,
        0.5,
        DT,
        &crate::CharacterSettings::default(),
        300.0,
    );
    assert!(
        pushed.is_none(),
        "blocked character cannot push hidden dynamic body"
    );
    let v = world.body_velocities(72).expect("body velocity").0;
    assert_eq!(v, Vec3::ZERO);
}

#[test]
fn jolt_character_push_impulse_replays_identically() {
    let mut world = ReplayWorld::new(Vec3::ZERO);
    let params = dyn_params(ColliderKind::Box);
    world.add_body(
        22,
        &params,
        Mat4::from_translation(Vec3::new(2.0, 0.0, 0.0)),
    );
    let (movement, applied) = world.move_character_push_ex(
        999,
        Vec3::ZERO,
        Vec3::X * 3.0,
        0.3,
        0.5,
        DT,
        &crate::CharacterSettings::default(),
        300.0,
    );
    let (id, impulse) = applied.unwrap_or_else(|| {
        panic!(
            "capsule sweep did not push dynamic body; character movement delta={:?}",
            movement.delta
        )
    });
    assert_eq!(id, 22);
    assert!(
        impulse.x > 4.0 && impulse.y.abs() < 1e-6,
        "horizontal physical push: {impulse:?}"
    );
    let v = world.body_velocities(22).expect("body velocity").0;
    assert!(v.x > 0.0, "pushed body gains velocity: {v:?}");
    world.step(DT);
    let encoded = crate::replay::encode_replay(world.ops());
    let restored = crate::replay::decode_replay(&encoded).unwrap();
    assert_eq!(world.ops(), &restored);
    assert_eq!(crate::replay::replay(&restored).unwrap(), 1);
}

#[test]
fn jolt_replay_v3_stream_stays_backward_readable() {
    // v3 содержал те же первые 21 опкод, без sleep/wake. Формат v4
    // должен декодировать старый заголовок и воспроизводить его.
    let ops = vec![
        crate::replay::Op::SetGravity(Vec3::new(0.0, -9.81, 0.0)),
        crate::replay::Op::SetLayerMasks([0xFFFF; 16]),
    ];
    let mut previous = crate::replay::encode_replay(&ops);
    previous[4..8].copy_from_slice(&3u32.to_le_bytes());
    assert_eq!(crate::replay::decode_replay(&previous).unwrap(), ops);
}

/// raycast_hits_floor
#[test]
fn jolt_raycast_hits_floor() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(7, &BodyParams::default(), floor(10.0));
    let (id, toi, normal) = world
        .cast_ray(Vec3::new(0.0, 5.0, 0.0), Vec3::NEG_Y, 100.0)
        .expect("рейкаст бьёт пол");
    assert_eq!(id, 7);
    assert!((toi - 5.0).abs() < 1e-3, "дистанция до верха пола: {toi}");
    assert!(normal.y > 0.9, "нормаль вверх: {normal}");
    assert!(world
        .cast_ray(Vec3::new(50.0, 5.0, 0.0), Vec3::NEG_Y, 100.0)
        .is_none());
}

#[test]
fn jolt_batch4_raycast_matches_four_single_casts() {
    let mut world = PhysicsWorldJolt::new(Vec3::ZERO);
    let mut floor_params = BodyParams::default();
    floor_params.friction = Some(0.83);
    world.add_body(7, &floor_params, floor(10.0));

    let origins = [
        Vec3::new(-2.0, 5.0, -2.0),
        Vec3::new(2.0, 4.0, -2.0),
        Vec3::new(-2.0, 3.0, 2.0),
        Vec3::new(50.0, 2.0, 2.0),
    ];
    let rays = std::array::from_fn(|i| {
        (origins[i], Vec3::NEG_Y, 100.0, 0xFFFF, None)
    });
    let batch = world.cast_ray_batch4_masked_ex(rays);
    for i in 0..4 {
        let single = world.cast_ray_masked_ex(
            origins[i],
            Vec3::NEG_Y,
            100.0,
            0xFFFF,
            None,
        );
        match (batch[i], single) {
            (Some((ba, bt, bn)), Some((sa, st, sn))) => {
                assert_eq!(ba, sa, "ray {i} target");
                assert!((bt - st).abs() < 1e-5, "ray {i} distance");
                assert!((bn - sn).length() < 1e-5, "ray {i} normal");
            }
            (None, None) => {}
            other => panic!("batch/single mismatch for ray {i}: {other:?}"),
        }
    }

    let (friction, restitution) = world.body_surface(7).expect("surface properties");
    assert!((friction - 0.83).abs() < 1e-6);
    assert_eq!(restitution, 0.0);
}

/// Луч из собственного тела: без exclude бьёт себя (t=0), с exclude —
/// проходит к цели за ним. Так perceive-LOS не считает свою капсулу стеной.
#[test]
fn jolt_raycast_excludes_own_body() {
    let mut world = PhysicsWorldJolt::new(Vec3::ZERO);
    // Цель — пол с верхом на y=0.
    world.add_body(1, &BodyParams::default(), floor(10.0));
    // «Своё» тело — статичный блок 4×1×4 с центром y=5 (origin внутри).
    world.add_body(
        2,
        &BodyParams::default(),
        Mat4::from_translation(Vec3::new(0.0, 5.0, 0.0))
            * Mat4::from_scale(Vec3::new(4.0, 1.0, 4.0)),
    );
    let origin = Vec3::new(0.0, 5.0, 0.0);
    let (own, own_toi, _) = world
        .cast_ray_masked(origin, Vec3::NEG_Y, 100.0, 0xFFFF)
        .expect("без exclude — попадание в себя");
    assert_eq!(own, 2, "без exclude — попадание в своё тело");
    assert!(own_toi <= 1e-3, "своё тело с t≈0: {own_toi}");
    let (hit, toi, _) = world
        .cast_ray_masked_ex(origin, Vec3::NEG_Y, 100.0, 0xFFFF, Some(2))
        .expect("exclude своего тела — луч доходит до пола");
    assert_eq!(hit, 1, "цель за своим телом");
    assert!((toi - 5.0).abs() < 1e-3, "дистанция до верха пола: {toi}");
}

/// Слои коллизий (ПР3): паритет API — set_layer_masks + collision_layer
/// в BodyParams фильтруют контакты; касты с маской видят только свои слои.
#[test]
fn jolt_layer_masks_filter_contacts_and_casts() {
    let mut world = PhysicsWorldJolt::new(Vec3::ZERO);
    let mut masks = [0xFFFFu16; 16];
    masks[0] &= !(1 << 1);
    masks[1] &= !(1 << 0);
    world.set_layer_masks(masks);
    let mut p0 = dyn_params(ColliderKind::Box);
    p0.collision_layer = 0;
    let mut p1 = dyn_params(ColliderKind::Box);
    p1.collision_layer = 1;
    world.add_body(1, &p0, Mat4::from_translation(Vec3::new(0.0, 0.0, 0.0)));
    world.add_body(2, &p1, Mat4::from_translation(Vec3::new(0.0, 0.9, 0.0)));
    for _ in 0..4 {
        world.step(DT);
    }
    assert!(
        world.take_collision_events().is_empty(),
        "ячейка слоёв 0/1 выключена — событий контакта нет"
    );
    // Луч проходит сквозь тело чужого слоя и бьёт своё: маска bit0 видит
    // нижнее тело (id 1, слой 0) сквозь верхнее (id 2, слой 1); маска
    // bit1 — верхнее. Мимо — пусто при любой маске.
    let hit0 = world
        .cast_ray_masked(Vec3::new(0.0, 5.0, 0.0), Vec3::NEG_Y, 100.0, masks[0])
        .expect("маска слоя 0 бьёт своё тело сквозь чужой слой");
    assert_eq!(hit0.0, 1, "bit0 → нижнее тело слоя 0: {hit0:?}");
    let hit1 = world
        .cast_ray_masked(Vec3::new(0.0, 5.0, 0.0), Vec3::NEG_Y, 100.0, masks[1])
        .expect("маска слоя 1 бьёт верхнее тело");
    assert_eq!(hit1.0, 2, "bit1 → верхнее тело слоя 1: {hit1:?}");
    assert!(world
        .cast_ray_masked(Vec3::new(50.0, 5.0, 0.0), Vec3::NEG_Y, 100.0, 0xFFFF)
        .is_none());
    // Включаем ячейку — контакт появляется. Адаптерский step очищает
    // буфер каждого шага, поэтому собираем Started по всем 4 шагам
    // (до В2-13 тест проходил «случайно»: manifold глубокого старта
    // мигал и в буфер последнего шага попадал Stopped).
    world.set_layer_masks([0xFFFF; 16]);
    let mut started = false;
    for _ in 0..4 {
        world.step(DT);
        started |= world
            .take_collision_events()
            .iter()
            .any(|e| e.kind == ContactEventKind::Started);
    }
    assert!(started, "ячейка включена — Started контакта есть");
}

/// dynamic_bodies_collide
#[test]
fn jolt_dynamic_bodies_collide() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(1, &BodyParams::default(), floor(10.0));
    world.add_body(
        2,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0)),
    );
    world.add_body(
        3,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(0.0, 2.5, 0.0)),
    );
    for _ in 0..240 {
        world.step(DT);
    }
    let p2 = world.body_position(2).unwrap();
    let p3 = world.body_position(3).unwrap();
    let drift = (p3.x - p2.x).abs() + (p3.z - p2.z).abs();
    let stacked = (p3.y - (p2.y + 1.0)).abs() < 0.15;
    assert!(
        stacked || drift > 0.05,
        "столкновение разрешено: стопка или разъезд (p2={p2}, p3={p3})"
    );
    assert!((p2.y - 0.5).abs() < 0.6, "нижний куб у пола: {p2}");
}

/// body_transform_keeps_scale
#[test]
fn jolt_body_transform_keeps_scale() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(
        1,
        &BodyParams::default(),
        Mat4::from_translation(Vec3::new(0.0, -0.5, 0.0))
            * Mat4::from_scale(Vec3::new(20.0, 1.0, 20.0)),
    );
    world.add_body(
        2,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0))
            * Mat4::from_scale(Vec3::new(3.0, 2.0, 0.5)),
    );
    for (id, want) in [
        (1, Vec3::new(20.0, 1.0, 20.0)),
        (2, Vec3::new(3.0, 2.0, 0.5)),
    ] {
        let m = world.body_transform(id).expect("тело есть");
        // to_scale_rotation_translation → (scale, rotation, translation).
        let (s, _, _) = m.to_scale_rotation_translation();
        assert_eq!(s, want, "масштаб тела {id} до шагов");
    }
    for _ in 0..60 {
        world.step(DT);
    }
    let m = world.body_transform(2).expect("ящик жив");
    let (s, _, _) = m.to_scale_rotation_translation();
    let pos = world.body_position(2).expect("позиция есть");
    assert!(
        (s - Vec3::new(3.0, 2.0, 0.5)).abs().max_element() < 1e-4,
        "масштаб ящика после падения: {s}"
    );
    assert!(
        (pos.y - 1.0).abs() < 0.05,
        "ящик лёг на пол 20×1 (верх y=0, полвысоты 1): {pos}"
    );
}

/// kinematic_delta_and_ground_carry
#[test]
fn jolt_kinematic_delta_and_ground_carry() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    let kin = BodyParams {
        kind: BodyKind::Kinematic,
        collider: ColliderKind::Box,
        mass: 1.0,
        ..Default::default()
    };
    world.add_body(
        1,
        &kin,
        Mat4::from_translation(Vec3::new(0.0, 0.75, 0.0))
            * Mat4::from_scale(Vec3::new(3.0, 0.5, 2.0)),
    );
    let capsule = BodyParams {
        kind: BodyKind::Kinematic,
        collider: ColliderKind::Capsule,
        mass: 1.0,
        ..Default::default()
    };
    world.add_body(
        2,
        &capsule,
        Mat4::from_translation(Vec3::new(0.0, 1.95, 0.0)),
    );

    world.step(DT);
    assert_eq!(
        world.ground_delta(2, Vec3::new(0.0, 1.15, 0.0)),
        Some(Vec3::ZERO),
        "стоит — дельта ноль"
    );

    world.set_kinematic_pose(
        1,
        Mat4::from_translation(Vec3::new(0.05, 0.75, 0.0))
            * Mat4::from_scale(Vec3::new(3.0, 0.5, 2.0)),
    );
    world.step(DT);
    let d = world
        .ground_delta(2, Vec3::new(0.05, 1.15, 0.0))
        .expect("платформа под точкой");
    assert!((d.x - 0.05).abs() < 1e-4, "дельта носителя: {d:?}");
    assert_eq!(
        world.ground_delta(2, Vec3::new(50.0, 1.1, 0.0)),
        None,
        "мимо носителя"
    );
}

#[test]
fn jolt_ground_motion_includes_platform_rotation() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    let platform = BodyParams {
        kind: BodyKind::Kinematic,
        collider: ColliderKind::Box,
        mass: 1.0,
        ..Default::default()
    };
    world.add_body(
        1,
        &platform,
        Mat4::from_translation(Vec3::new(0.0, 0.75, 0.0))
            * Mat4::from_scale(Vec3::new(3.0, 0.5, 2.0)),
    );
    let capsule = BodyParams {
        kind: BodyKind::Kinematic,
        collider: ColliderKind::Capsule,
        mass: 1.0,
        ..Default::default()
    };
    world.add_body(
        2,
        &capsule,
        Mat4::from_translation(Vec3::new(1.0, 1.95, 0.0)),
    );
    world.step(DT);
    world.set_kinematic_pose(
        1,
        Mat4::from_rotation_translation(
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            Vec3::new(0.0, 0.75, 0.0),
        ) * Mat4::from_scale(Vec3::new(3.0, 0.5, 2.0)),
    );
    world.step(DT);
    let point = Vec3::new(1.0, 1.95, 0.0);
    let (carry, linear) = world
        .ground_motion_at(2, Vec3::new(0.0, 1.15, 0.0), point)
        .expect("вращающаяся платформа под ногами");
    assert!(
        carry.distance(Vec3::new(-1.0, 0.0, -1.0)) < 1e-3,
        "carry={carry}"
    );
    assert!(linear.length() < 1e-5, "центр не перемещался: {linear}");
    assert_eq!(
        world.ground_delta(2, Vec3::new(0.0, 1.15, 0.0)),
        Some(Vec3::ZERO),
        "legacy ground_delta остаётся линейным"
    );
}

/// box_slides_down_ramp
#[test]
fn jolt_box_slides_down_ramp() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    let ramp =
        Mat4::from_rotation_translation(Quat::from_rotation_z(-0.3), Vec3::new(0.0, 0.75, 0.0))
            * Mat4::from_scale(Vec3::new(5.0, 0.4, 2.5));
    world.add_body(1, &BodyParams::default(), ramp);
    world.add_body(
        2,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(-1.5, 1.6, 0.0)),
    );
    for _ in 0..120 {
        world.step(DT);
    }
    let p = world.body_position(2).expect("ящик жив");
    assert!(p.x > 0.2, "ящик съезжает к +X: {p:?}");
    assert!(p.y > 0.5, "ещё на пандусе, не сорвался: y = {p:?}");
}

/// remove_body_clears_collision
#[test]
fn jolt_remove_body_clears_collision() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(
        5,
        &BodyParams::default(),
        Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0))
            * Mat4::from_scale(Vec3::new(1.0, 2.0, 1.0)),
    );
    assert!(world
        .cast_ray(Vec3::new(-5.0, 1.0, 0.0), Vec3::X, 50.0)
        .is_some());
    assert!(world.remove_body(5));
    assert!(!world.remove_body(5), "повторное удаление — false");
    assert!(world.is_empty());
    assert!(world
        .cast_ray(Vec3::new(-5.0, 1.0, 0.0), Vec3::X, 50.0)
        .is_none());
}

/// collision_start_events_fire
#[test]
fn jolt_collision_start_events_fire() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(1, &BodyParams::default(), floor(10.0));
    world.add_body(
        2,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(0.0, 1.2, 0.0)),
    );
    let mut seen = false;
    for _ in 0..90 {
        world.step(DT);
        for ev in world.take_collision_events() {
            if ev.kind != ContactEventKind::Started {
                continue;
            }
            if (ev.a == 1 && ev.b == 2) || (ev.a == 2 && ev.b == 1) {
                seen = true;
            }
        }
        if seen {
            break;
        }
    }
    assert!(seen, "столкновение куб-пол поймано");
}

/// collision_stop_events_fire: удаление пола при бодрствующем контакте
/// завершает пару (Stopped ×1). В покое пара завершается самим засыпанием.
#[test]
fn jolt_collision_stop_events_fire() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(1, &BodyParams::default(), floor(10.0));
    // Падающий ящик: контакт ~шаг 40, удаляем пол до засыпания.
    world.add_body(
        2,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)),
    );
    let mut touched = false;
    for _ in 0..120 {
        world.step(DT);
        for ev in world.take_collision_events() {
            if ev.kind == ContactEventKind::Started {
                touched = true;
            }
        }
        if touched {
            break;
        }
    }
    assert!(touched, "контакт был");
    assert!(world.remove_body(1));
    let stops = world
        .take_collision_events()
        .into_iter()
        .filter(|e| e.kind == ContactEventKind::Stopped)
        .count();
    assert_eq!(stops, 1, "ровно один Stopped (куб-пол)");
}

/// collision_impulse_reported: Started несёт импульс удара (~m·v удара).
#[test]
fn jolt_collision_impulse_reported() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(1, &BodyParams::default(), floor(10.0));
    // Масса dyn_params: форма 1 + additional 1 = 2. Падение центра на ~1 м:
    // v ≈ √(2·9.81·1) ≈ 4.43, импульс ≈ m·v ≈ 8.9.
    world.add_body(
        2,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(0.0, 1.5, 0.0)),
    );
    let mut impulse = 0.0f32;
    for _ in 0..120 {
        world.step(DT);
        for ev in world.take_collision_events() {
            if ev.kind == ContactEventKind::Started {
                impulse = impulse.max(ev.impulse);
            }
        }
    }
    assert!(
        impulse > 5.5 && impulse < 11.5,
        "импульс падения с 1.5 м (масса 2) правдоподобен: {impulse}"
    );
}

/// sleeping: покоящееся тело засыпает, apply_impulse будит.
#[test]
fn jolt_sleeping_island_wakes_on_impulse() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(1, &BodyParams::default(), floor(10.0));
    world.add_body(
        2,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(0.0, 0.5, 0.0)),
    );
    for _ in 0..150 {
        world.step(DT);
        world.take_collision_events();
    }
    assert!(world.is_sleeping(2), "ящик уснул");
    let y = world.body_position(2).unwrap().y;
    for _ in 0..30 {
        world.step(DT);
    }
    assert_eq!(
        world.body_position(2).unwrap().y,
        y,
        "спящий не дрейфует под гравитацией"
    );
    assert!(world.apply_impulse(2, Vec3::new(1.0, 0.0, 0.0)));
    assert!(!world.is_sleeping(2), "импульс будит");
    assert!(!world.is_sleeping(999), "нет тела — false без паники");
}

/// apply_force/apply_impulse через адаптер: подъём против гравитации и
/// канальная трата силы.
#[test]
fn jolt_apply_force_and_impulse() {
    let g = Vec3::new(0.0, -9.81, 0.0);
    let mut world = PhysicsWorldJolt::new(g);
    world.add_body(1, &BodyParams::default(), floor(10.0));
    world.add_body(
        2,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(0.0, 0.5, 0.0)),
    );
    for _ in 0..30 {
        world.step(DT);
    }
    let rest_y = world.body_position(2).unwrap().y;
    // Плотность 1, полуразмер 0.5: масса формы 1; additional mass по
    // дефолту dyn_params — 1 → итог ~2. Сила вверх 2·m·|g|.
    let lift = -g * 4.0;
    for _ in 0..30 {
        assert!(world.apply_force(2, lift));
        world.step(DT);
    }
    assert!(
        world.body_position(2).unwrap().y > rest_y + 0.5,
        "apply_force поднял ящик"
    );
    // Импульс вбок: скорость меняется сразу.
    assert!(world.apply_impulse(2, Vec3::new(1.0, 0.0, 0.0)));
    assert!(world.body_position(2).is_some());
    // Неизвестная сущность — false без паники.
    assert!(!world.apply_force(999, Vec3::Y));
    assert!(!world.apply_impulse(999, Vec3::Y));
}

/// character_walks_on_floor
#[test]
fn jolt_character_walks_on_floor() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(1, &BodyParams::default(), floor(10.0));
    let mut pos = Vec3::new(0.0, 3.0, 0.0);
    let mut grounded = false;
    for _ in 0..120 {
        let (d, g) = world.move_character(99, pos, Vec3::new(0.0, -9.81 * DT, 0.0), 0.4, 0.5, DT);
        pos += d;
        grounded = g;
    }
    assert!(grounded, "персонаж на земле");
    assert!((pos.y - 0.9).abs() < 0.1, "стоп в полу: y = {pos}");
    let before = pos;
    let (d, _) = world.move_character(99, pos, Vec3::new(2.0 * DT, 0.0, 0.0), 0.4, 0.5, DT);
    pos += d;
    assert!(
        pos.x > before.x + 0.02,
        "ходьба работает: dx = {}",
        pos.x - before.x
    );
}

/// character_ground_entity
#[test]
fn character_ground_entity_maps_to_author_id() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(7, &BodyParams::default(), floor(10.0));
    let settings = crate::CharacterSettings::default();
    let mut pos = Vec3::new(0.0, 3.0, 0.0);
    let mut landed = None;
    for _ in 0..120 {
        let m = world.move_character_ex(
            99,
            pos,
            Vec3::new(0.0, -9.81 * DT, 0.0),
            0.4,
            0.5,
            DT,
            &settings,
        );
        pos += m.delta;
        landed = Some(m);
    }
    let landed = landed.expect("ход был");
    assert!(landed.grounded, "персонаж на земле");
    assert_eq!(
        world.character_ground_entity(&landed),
        Some(7),
        "тело опоры маппится в авторский id"
    );

    // В воздухе grounded=false — None.
    let air = world.move_character_ex(
        99,
        Vec3::new(0.0, 5.0, 0.0),
        Vec3::new(0.0, -9.81 * DT, 0.0),
        0.4,
        0.5,
        DT,
        &settings,
    );
    assert!(!air.grounded, "опоры нет");
    assert_eq!(world.character_ground_entity(&air), None);

    // grounded без тела опоры — тоже None.
    let mut no_ground = landed;
    no_ground.grounded = true;
    no_ground.ground_body = None;
    assert_eq!(world.character_ground_entity(&no_ground), None);
}

/// sphere_shape_works
#[test]
fn jolt_sphere_shape_works() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(1, &BodyParams::default(), floor(10.0));
    let sphere = BodyParams {
        kind: BodyKind::Dynamic,
        collider: ColliderKind::Sphere,
        mass: 2.0,
        ..Default::default()
    };
    world.add_body(2, &sphere, Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0)));
    for _ in 0..120 {
        world.step(DT);
    }
    let y = world.body_position(2).unwrap().y;
    assert!((y - 1.0).abs() < 0.05, "сфера на полу: y = {y}");
}

/// Авторский размер коллайдера (оверрайд scale): box лежит на полу по
/// полуразмеру из size, а не из масштаба ноды; sphere — по радиусу из
/// size.x; capsule — по полувысоте size.y.
#[test]
fn jolt_size_override_shapes_body() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(1, &BodyParams::default(), floor(10.0));
    // Нода unit-масштаба, но бокс растянут оверрайдом до полуразмеров
    // (0.5, 2.0, 0.5): лёг на пол — центр на y=2.0, а не 0.5.
    let flat_tower = BodyParams {
        kind: BodyKind::Dynamic,
        collider: ColliderKind::Box,
        size: Some([0.5, 2.0, 0.5]),
        ..Default::default()
    };
    world.add_body(
        2,
        &flat_tower,
        Mat4::from_translation(Vec3::new(0.0, 4.0, 0.0)),
    );
    // Сфера unit-ноды с радиусом 0.25 из size.x.
    let small_ball = BodyParams {
        kind: BodyKind::Dynamic,
        collider: ColliderKind::Sphere,
        size: Some([0.25, 0.0, 0.0]),
        ..Default::default()
    };
    world.add_body(
        3,
        &small_ball,
        Mat4::from_translation(Vec3::new(2.0, 3.0, 0.0)),
    );
    // Капсула unit-ноды: радиус 0.3 (x), полувысота 0.9 (y). Динамически
    // упавшая капсула — неустойчивое равновесие (опрокидывается за шаги),
    // поэтому форма проверяется рейкастом по kinematic-телу: хит сверху на
    // высоте half_height + radius = 1.2, а не дефолтных 0.9 из масштаба.
    let capsule = BodyParams {
        kind: BodyKind::Kinematic,
        collider: ColliderKind::Capsule,
        size: Some([0.3, 0.9, 0.0]),
        ..Default::default()
    };
    world.add_body(
        4,
        &capsule,
        Mat4::from_translation(Vec3::new(-2.0, 0.0, 0.0)),
    );
    let (_id, t, _n) = world
        .cast_ray(Vec3::new(-2.0, 5.0, 0.0), Vec3::NEG_Y, 100.0)
        .expect("рейкаст по капсуле");
    let hit_y = 5.0 - t;
    assert!(
        (hit_y - 1.2).abs() < 0.05,
        "капсула по size: верх на y = {hit_y}, ожидалось 1.2"
    );
    for _ in 0..240 {
        world.step(DT);
    }
    let y2 = world.body_position(2).unwrap().y;
    assert!((y2 - 2.0).abs() < 0.08, "бокс по size.y: y = {y2}");
    let y3 = world.body_position(3).unwrap().y;
    assert!((y3 - 0.25).abs() < 0.05, "сфера по size.x: y = {y3}");
}

/// baked_shapes_compound_collides
#[test]
fn jolt_baked_shapes_compound_collides() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    let shapes = vec![
        BakedShape::Box {
            center: [0.0, -0.1, 0.0],
            half: [5.0, 0.1, 5.0],
        },
        BakedShape::Box {
            center: [3.0, 0.5, 0.0],
            half: [0.5, 0.5, 0.5],
        },
    ];
    world.add_body_shapes(1, &BodyParams::default(), Mat4::IDENTITY, &shapes);
    world.add_body(
        2,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)),
    );
    for _ in 0..180 {
        world.step(DT);
    }
    let y = world.body_position(2).unwrap().y;
    assert!((y - 0.5).abs() < 0.05, "куб на полу из COLS: y = {y}");
    for (x, hit) in [(-2.0, true), (3.0, true), (50.0, false)] {
        let got = world.cast_ray(Vec3::new(x, 5.0, 0.0), Vec3::NEG_Y, 100.0);
        assert_eq!(got.is_some(), hit, "рейкаст x={x}: {got:?}");
        if let Some((id, _, _)) = got {
            assert_eq!(id, 1);
        }
    }
    // Вырожденный hull — не паника: тело создаётся.
    world.add_body_shapes(
        3,
        &BodyParams::default(),
        Mat4::IDENTITY,
        &[BakedShape::Hull(vec![
            [0.0; 3],
            [1.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
        ])],
    );
    assert_eq!(world.body_ids().len(), 3, "id 3 добавлен");
}

/// 52a: kinematic_mesh_moves_and_raycast_follows
#[test]
fn jolt_kinematic_mesh_moves_and_raycast_follows() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    let (verts, indices) = box_trimesh([0.0, 1.0, 0.0], [0.5, 1.0, 0.5]);
    let kin_mesh = BodyParams {
        kind: BodyKind::Kinematic,
        collider: ColliderKind::Mesh,
        ..Default::default()
    };
    world.add_body_mesh(1, &kin_mesh, Mat4::IDENTITY, &verts, &indices);
    assert!(
        world
            .cast_ray(Vec3::new(-5.0, 1.0, 0.0), Vec3::X, 50.0)
            .is_some(),
        "стена на месте"
    );
    world.set_kinematic_pose(1, Mat4::from_translation(Vec3::new(6.0, 0.0, 0.0)));
    world.step(DT);
    assert!(
        world
            .cast_ray(Vec3::new(-5.0, 1.0, 0.0), Vec3::X, 4.0)
            .is_none(),
        "на старом месте пусто"
    );
    assert!(
        world
            .cast_ray(Vec3::new(2.0, 1.0, 0.0), Vec3::X, 50.0)
            .is_some(),
        "рейкаст следует за сеткой"
    );
}

/// 52a: dynamic_cube_carried_by_kinematic_mesh
#[test]
fn jolt_dynamic_cube_carried_by_kinematic_mesh() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    let (pverts, pinds) = box_trimesh([0.0, 0.2, 0.0], [5.0, 0.2, 1.5]);
    let kin_mesh = BodyParams {
        kind: BodyKind::Kinematic,
        collider: ColliderKind::Mesh,
        ..Default::default()
    };
    world.add_body_mesh(1, &kin_mesh, Mat4::IDENTITY, &pverts, &pinds);
    world.add_body(
        2,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(0.0, 0.95, 0.0)),
    );
    // Платформа ползёт +0.02 за шаг (1.2 м/с), полтора метра пути.
    for i in 0..90 {
        let x = 0.02 * (i as f32 + 1.0);
        world.set_kinematic_pose(1, Mat4::from_translation(Vec3::new(x, 0.0, 0.0)));
        world.step(DT);
    }
    let p = world.body_position(2).unwrap();
    assert!(p.x > 0.5, "куб утащен платформой: {p:?}");
    assert!(p.y > 0.4 && p.y < 2.0, "куб на платформе, не сквозь: {p:?}");
}

/// 52b: restitution_params_apply
#[test]
fn jolt_restitution_params_apply() {
    let floor_m = floor(10.0);
    let drop = |restitution: Option<f32>| {
        let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
        world.add_body(1, &BodyParams::default(), floor_m);
        let params = BodyParams {
            kind: BodyKind::Dynamic,
            collider: ColliderKind::Sphere,
            restitution,
            ..Default::default()
        };
        world.add_body(2, &params, Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)));
        let mut touched = false;
        let mut rebound = 0.0f32;
        for _ in 0..240 {
            world.step(DT);
            let y = world.body_position(2).unwrap().y;
            let was = touched;
            if y < 1.1 {
                touched = true;
            }
            if was {
                rebound = rebound.max(y);
            }
        }
        (touched, rebound)
    };
    let (touched, bounce) = drop(Some(0.8));
    assert!(touched, "мяч коснулся пола");
    assert!(bounce > 1.2, "отскок с restitution 0.8: {bounce}");
    let (_, dead) = drop(None);
    assert!(
        dead < 1.05,
        "без упругости отскока нет (покой ~1.0): {dead}"
    );
}

/// 52d: fixed_joint_holds_and_cleans_up
#[test]
fn jolt_fixed_joint_holds_and_cleans_up() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(
        1,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(0.0, 5.0, 0.0)),
    );
    world.add_body(
        2,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(1.0, 5.0, 0.0)),
    );
    assert!(world.add_joint(
        1,
        2,
        JointKind::Fixed,
        Vec3::new(0.5, 0.0, 0.0),
        Vec3::new(-0.5, 0.0, 0.0)
    ));
    assert!(
        !world.add_joint(1, 99, JointKind::Fixed, Vec3::ZERO, Vec3::ZERO),
        "нет второго тела — false"
    );
    for _ in 0..60 {
        world.step(DT);
    }
    let (p1, p2) = (
        world.body_position(1).unwrap(),
        world.body_position(2).unwrap(),
    );
    let d = (p2 - p1).length();
    assert!((d - 1.0).abs() < 0.15, "fixed держит дистанцию: {d}");
    assert_eq!(world.joint_count(), 1);
    assert!(world.remove_body(2));
    assert_eq!(world.joint_count(), 0, "джойнт ушёл вместе с телом");
}

/// 52d: revolute_pendulum_swing
#[test]
fn jolt_revolute_pendulum_swing() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    // Якорь маятника — на центре грани опорного бокса; груз смещён по Z
    // на целую ширину бокса: иначе при повороте груза его ребро реально
    // врезается в опорный бокс (rapier такой manifold не строит и тест
    // проходил «мимо» интерференции — см. решение в коммите паритета).
    // Динамика шарнира проверяется та же: качание в плоскости XY.
    world.add_body(
        1,
        &BodyParams::default(),
        Mat4::from_translation(Vec3::new(0.0, 5.0, 0.0)),
    );
    world.add_body(
        2,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(1.0, 5.0, 1.0)),
    );
    assert!(world.add_joint(
        1,
        2,
        JointKind::Revolute {
            axis: Vec3::Z,
            limits: None,
        },
        Vec3::ZERO,
        Vec3::new(-1.0, 0.0, -1.0),
    ));
    // Период маятника L=1 ~ 2 с: следим, что груз проходил низ дуги
    // (якорь на y=5, низ y=4) и длина связки сохраняется.
    let mut min_y = f32::MAX;
    for _ in 0..240 {
        world.step(DT);
        min_y = min_y.min(world.body_position(2).unwrap().y);
    }
    let p2 = world.body_position(2).unwrap();
    // Длина связки = |anchor_b| = √2 (груз смещён по Z).
    let reach = (p2 - Vec3::new(0.0, 5.0, 0.0)).length();
    assert!(
        (reach - std::f32::consts::SQRT_2).abs() < 0.2,
        "маятник держит длину: {reach}"
    );
    assert!(min_y < 4.1, "груз проходил низ дуги: {min_y}");
}

/// SwingTwist-джойнт: «плечо»-капсула вдоль X падает под гравитацией и
/// упирается в swing-конус 0.3 рад (модель сустава куклы: лимиты
/// ragdoll.rs). Проверка по позе груза: свободный провал дал бы y≈2.7,
/// лимит держит на наклоне ~0.3 рад от горизонтали.
#[test]
fn jolt_swing_twist_limits_hold() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(
        1,
        &BodyParams::default(),
        Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)),
    );
    let mut bob = dyn_params(ColliderKind::Capsule);
    // Авторский размер: x — радиус, y — полувысота.
    bob.size = Some([0.1, 0.3, 0.0]);
    world.add_body(
        2,
        &bob,
        Mat4::from_rotation_translation(
            Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
            Vec3::new(0.65, 3.0, 0.0),
        ),
    );
    // anchor_b — в локале груза (повёрнут на 90° вокруг Z): мировой
    // (−0.3, 0, 0) → локальный (0, 0.3, 0).
    assert!(world.add_joint(
        1,
        2,
        JointKind::SwingTwist {
            axis: Vec3::X,
            swing: Some(0.3),
            twist: Some((-0.4, 0.4)),
        },
        Vec3::new(0.35, 0.0, 0.0),
        Vec3::new(0.0, 0.3, 0.0),
    ));
    for _ in 0..300 {
        world.step(DT);
    }
    let (_, _, pos) = world
        .body_transform(2)
        .expect("тело живо")
        .to_scale_rotation_translation();
    // Покой на лимите: плечо под ~0.3 рад от горизонтали → центр на
    // (0.35+0.3·cos0.3, 3−0.3·sin0.3) ≈ (0.637, 2.911).
    assert!(
        (pos.x - 0.637).abs() < 0.06 && pos.y > 2.85 && pos.y < 2.95,
        "swing-конус держит падение: pos={pos:?}"
    );
}

/// Детерминизм ядра: два независимых прогона одной сцены дают
/// бит-в-бит одинаковые позы (скалярный f32, фиксированный порядок).
#[test]
fn jolt_determinism_two_runs_match() {
    let run = || {
        let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
        world.add_body(1, &BodyParams::default(), floor(10.0));
        for (i, (x, z)) in [(0.0f32, 0.0f32), (0.3, 0.1), (-0.2, 0.4), (0.1, -0.3)]
            .iter()
            .enumerate()
        {
            world.add_body(
                10 + i as u64,
                &dyn_params(ColliderKind::Box),
                Mat4::from_translation(Vec3::new(*x, 1.5 + i as f32, *z)),
            );
        }
        for _ in 0..300 {
            world.step(DT);
        }
        world
            .body_ids()
            .iter()
            .filter_map(|&id| world.body_position(id).map(|p| (id, p)))
            .collect::<Vec<_>>()
    };
    let a = run();
    let b = run();
    assert_eq!(a.len(), b.len());
    for ((ia, pa), (ib, pb)) in a.iter().zip(b.iter()) {
        assert_eq!(ia, ib, "порядок тел совпадает");
        assert_eq!(*pa, *pb, "позы бит-в-бит: id {ia}");
    }
}

/// Многопоточный фасад (этап 3): тот же мир через `set_threads` даёт
/// бит-в-бит тот же `state_hash` после 300 фиксированных шагов, что и
/// serial-прогон. Пул реально включается (threads() > 1, доступен
/// через фасад), но острова независимы — результат не меняется.
#[test]
fn jolt_facade_threads_match_single_state_hash() {
    let run = |threads: usize| {
        let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
        world.set_threads(threads);
        assert_eq!(world.threads(), threads, "фасад выставляет число потоков");
        world.add_body(1, &BodyParams::default(), floor(10.0));
        for (i, (x, z)) in [(0.0f32, 0.0f32), (0.3, 0.1), (-0.2, 0.4), (0.1, -0.3)]
            .iter()
            .enumerate()
        {
            world.add_body(
                10 + i as u64,
                &dyn_params(ColliderKind::Box),
                Mat4::from_translation(Vec3::new(*x, 1.5 + i as f32, *z)),
            );
        }
        for _ in 0..300 {
            world.step(DT);
        }
        world.state_hash()
    };
    let single = run(1);
    let mt = run(4);
    assert_eq!(single, mt, "300 шагов: ST и MT (4 потока) бит-в-бит");
}

/// Реплей-делегат (этап 3): `ReplayWorld::set_threads` меняет конфигурацию
/// исполнения, но НЕ пишет её в оп-лог — поток не часть состояния
/// симуляции и не должен влиять на воспроизведение `.grpl`.
#[test]
fn jolt_replay_set_threads_is_not_recorded() {
    let mut world = ReplayWorld::new(Vec3::new(0.0, -9.81, 0.0));
    let before = world.ops().len();
    world.set_threads(4);
    assert_eq!(
        world.ops().len(),
        before,
        "конфигурация потоков не в оп-логе"
    );
    assert_eq!(world.threads(), 4, "делегат доходит до ядра");
    world.step(DT);
    assert_eq!(
        world.ops().last(),
        Some(&crate::replay::Op::Step {
            dt: DT,
            hash: world.state_hash()
        }),
        "оп-лог по-прежнему только симуляционные опы"
    );
}

/// Тримеш бокса (центр, полуразмеры): 8 вершин / 12 треугольников.
fn box_trimesh(center: [f32; 3], half: [f32; 3]) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
    let [cx, cy, cz] = center;
    let [hx, hy, hz] = half;
    let verts = vec![
        [cx - hx, cy - hy, cz - hz],
        [cx + hx, cy - hy, cz - hz],
        [cx + hx, cy + hy, cz - hz],
        [cx - hx, cy + hy, cz - hz],
        [cx - hx, cy - hy, cz + hz],
        [cx + hx, cy - hy, cz + hz],
        [cx + hx, cy + hy, cz + hz],
        [cx - hx, cy + hy, cz + hz],
    ];
    let indices = vec![
        [0, 2, 1],
        [0, 3, 2],
        [4, 5, 6],
        [4, 6, 7],
        [0, 4, 7],
        [0, 7, 3],
        [1, 2, 6],
        [1, 6, 5],
        [0, 1, 5],
        [0, 5, 4],
        [3, 7, 6],
        [3, 6, 2],
    ];
    (verts, indices)
}

/// Цилиндр и конус через BodyParams (size override радиус/полувысота):
/// динамическое оседание на полу — прокси-путь ядра устойчив, не проваливается.
#[test]
fn jolt_cylinder_and_cone_settle_on_floor() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(1, &BodyParams::default(), floor(10.0));
    // Цилиндр: радиус 0.5 (x), полувысота 0.6 (y) → центр покоя y ≈ 0.6.
    let cylinder = BodyParams {
        kind: BodyKind::Dynamic,
        collider: ColliderKind::Cylinder,
        size: Some([0.5, 0.6, 0.0]),
        ..Default::default()
    };
    world.add_body(
        2,
        &cylinder,
        Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)),
    );
    // Конус: радиус базы 0.5 (x), полувысота 0.5 (y).
    let cone = BodyParams {
        kind: BodyKind::Dynamic,
        collider: ColliderKind::Cone,
        size: Some([0.5, 0.5, 0.0]),
        ..Default::default()
    };
    world.add_body(3, &cone, Mat4::from_translation(Vec3::new(3.0, 3.0, 0.0)));
    for _ in 0..300 {
        world.step(DT);
    }
    let cyl_y = world.body_transform(2).expect("цилиндр жив").w_axis[1];
    let cone_y = world.body_transform(3).expect("конус жив").w_axis[1];
    assert!(
        (cyl_y - 0.6).abs() < 0.15,
        "цилиндр осел на полу: y={cyl_y}"
    );
    assert!(
        (cone_y - 0.5).abs() < 0.2,
        "конус осел базой на полу: y={cone_y}"
    );
    // Рейкаст бьёт в крышку цилиндра (центр 0.6 + полувысота 0.6 = 1.2).
    let (_id, t, n) = world
        .cast_ray(Vec3::new(0.0, 5.0, 0.0), Vec3::NEG_Y, 100.0)
        .expect("луч в цилиндр");
    assert!((5.0 - t - 1.2).abs() < 0.1, "крышка на 1.2: t={t}");
    assert!(n.y > 0.9, "нормаль крышки вверх: {n:?}");
}

/// Hull-коллайдер из вершин куба (add_body_hull): оседание на полу и
/// лучевой хит — оболочка из точек работает как коллайдер.
#[test]
fn jolt_hull_from_vertices_collides() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    world.add_body(1, &BodyParams::default(), floor(10.0));
    // Куб-оболочка: полуразмер 0.5, центр покоя y ≈ 0.5.
    let (verts, _idx) = box_trimesh([0.0; 3], [0.5, 0.5, 0.5]);
    let params = BodyParams {
        kind: BodyKind::Dynamic,
        collider: ColliderKind::Hull,
        ..Default::default()
    };
    world.add_body_hull(
        2,
        &params,
        Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)),
        &verts,
    );
    for _ in 0..300 {
        world.step(DT);
    }
    let y = world.body_transform(2).expect("hull жив").w_axis[1];
    assert!((y - 0.5).abs() < 0.15, "hull осел на полу: y={y}");
    let y = world.body_transform(2).expect("hull жив").w_axis[1];
    let (id, t, n) = world
        .cast_ray(Vec3::new(0.0, 5.0, 0.0), Vec3::NEG_Y, 100.0)
        .expect("луч в hull");
    assert_eq!(id, 2, "луч должен попасть в hull, а не в пол");
    let hit_y = 5.0 - t;
    assert!(
        (hit_y - (y + 0.5)).abs() < 0.15,
        "хит близок к верхней грани осевшего hull: hit_y={hit_y}, y={y}"
    );
    assert!(n.y > 0.85, "нормаль верхней грани hull: {n:?}");

    // Отдельно проверяем точность на осевом кубе без влияния солвера.
    let mut static_world = PhysicsWorldJolt::new(Vec3::ZERO);
    let params = BodyParams {
        collider: ColliderKind::Hull,
        ..Default::default()
    };
    static_world.add_body_hull(
        9,
        &params,
        Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)),
        &verts,
    );
    let (hit_id, t, n) = static_world
        .cast_ray(Vec3::new(0.0, 5.0, 0.0), Vec3::NEG_Y, 10.0)
        .expect("луч в центр плоской грани");
    assert_eq!(hit_id, 9);
    assert!((t - 1.5).abs() < 1e-4, "точное попадание: t={t}");
    assert!(n.dot(Vec3::Y) > 0.999, "точная нормаль грани: {n:?}");
}

/// Сенсор end-to-end через публичный API: тело проваливается сквозь
/// триггер, события Started/Stopped fire, луч триггер игнорирует.
#[test]
fn jolt_overlap_queries_filter_layers_sensors_and_excluded() {
    let mut world = PhysicsWorldJolt::new(Vec3::ZERO);
    let at = |x: f32| Mat4::from_translation(Vec3::new(x, 0.0, 0.0));
    world.add_body(1, &BodyParams::default(), at(0.0));
    world.add_body(
        2,
        &BodyParams {
            sensor: true,
            ..Default::default()
        },
        at(0.1),
    );
    world.add_body(
        3,
        &BodyParams {
            collision_layer: 3,
            ..Default::default()
        },
        at(0.2),
    );
    world.add_body(4, &BodyParams::default(), at(12.0));

    let ids = |hits: Vec<(u64, f32)>| -> Vec<u64> {
        assert!(hits.iter().all(|&(_, depth)| depth > 0.0));
        hits.into_iter().map(|(id, _)| id).collect()
    };
    assert_eq!(
        ids(world.overlap_sphere(Vec3::ZERO, 0.5, 0xFFFF, false, None)),
        vec![1, 3],
    );
    assert_eq!(
        ids(world.overlap_sphere(Vec3::ZERO, 0.5, 0xFFFF, true, None)),
        vec![1, 2, 3],
    );
    assert_eq!(
        ids(world.overlap_sphere(Vec3::ZERO, 0.5, 1 << 3, true, None)),
        vec![3],
    );
    assert_eq!(
        ids(world.overlap_sphere(Vec3::ZERO, 0.5, 0xFFFF, true, Some(1))),
        vec![2, 3],
    );
    assert_eq!(
        world.overlap_aabb(Vec3::splat(-0.2), Vec3::splat(0.2), 0xFFFF, false, None),
        vec![1, 3],
    );
    assert_eq!(
        ids(world.overlap_box(
            Vec3::ZERO,
            Vec3::splat(0.2),
            Quat::IDENTITY,
            0xFFFF,
            false,
            None,
        )),
        vec![1, 3],
    );
}

#[test]
fn jolt_sensor_trigger_falls_through_with_events() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    let trigger = BodyParams {
        sensor: true,
        ..Default::default()
    };
    // Бокс-триггер 4×4×4, центр y=0 (низ на −2).
    let t_mat =
        Mat4::from_translation(Vec3::new(0.0, 0.0, 0.0)) * Mat4::from_scale(Vec3::splat(4.0));
    world.add_body(1, &trigger, t_mat);
    let ball = BodyParams {
        kind: BodyKind::Dynamic,
        collider: ColliderKind::Sphere,
        ..Default::default()
    };
    world.add_body(2, &ball, Mat4::from_translation(Vec3::new(0.0, 6.0, 0.0)));
    // Луч через триггер до появления твердых тел — промах.
    assert!(
        world
            .cast_ray(Vec3::new(-6.0, 0.0, 0.0), Vec3::X, 100.0)
            .is_none(),
        "сенсор прозрачен для луча"
    );
    let mut saw_start = false;
    let mut saw_stop = false;
    for _ in 0..600 {
        world.step(DT);
        for ev in world.take_collision_events() {
            if (ev.a == 1 && ev.b == 2) || (ev.a == 2 && ev.b == 1) {
                match ev.kind {
                    ContactEventKind::Started => saw_start = true,
                    ContactEventKind::Stopped => saw_stop = true,
                }
            }
        }
    }
    let y = world.body_transform(2).expect("шар жив").w_axis[1];
    assert!(saw_start, "Started триггера fire");
    assert!(saw_stop, "Stopped триггера fire");
    assert!(y < -3.0, "шар провалился сквозь триггер: y={y}");
}

/// Slider (В2-14): ящик на вертикальном рельсе с лимитами хода
/// [−0.5, 0] держится поперёк и упирается в нижний предел; distance:
/// маятник держит дистанцию 1 м. Паритет API адаптера.
#[test]
fn jolt_slider_and_distance_joints() {
    let mut world = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    // Геометрия без пересечения с якорем (маленький статик, зазор
    // 0.05) — иначе ящик держит контакт, а не лимит джойнта (ловушка
    // первой версии теста).
    let mut anchor = BodyParams::default();
    anchor.size = Some([0.1, 0.1, 0.1]);
    world.add_body(1, &anchor, Mat4::from_translation(Vec3::new(0.0, 3.5, 0.0)));
    world.add_body(
        2,
        &dyn_params(ColliderKind::Box),
        Mat4::from_translation(Vec3::new(0.0, 2.85, 0.0)),
    );
    assert!(world.add_joint(
        1,
        2,
        JointKind::Slider {
            axis: Vec3::Y,
            limits: Some((-1.0, 0.0)),
        },
        Vec3::ZERO,
        Vec3::ZERO,
    ));
    for k in 0..240 {
        world.step(DT);
        if k % 30 == 0 {
            let t = world.body_transform(2).unwrap();
            let (_, _, pos) = t.to_scale_rotation_translation();
            eprintln!(
                "DBG step {k}: pos=({:+.3},{:+.3},{:+.3})",
                pos.x, pos.y, pos.z
            );
        }
    }
    let t = world.body_transform(2).expect("тело живо");
    // to_scale_rotation_translation → (scale, rotation, translation):
    // позиция — ТРЕТИЙ компонент (первая версия теста читала scale).
    let (_, _, pos) = t.to_scale_rotation_translation();
    assert!(
        (pos.y - 2.5).abs() < 0.08,
        "slider упирается в нижний лимит −1.0: y={}",
        pos.y
    );
    assert!(
        pos.x.abs() < 0.03 && pos.z.abs() < 0.03,
        "slider держит поперёк: x={} z={}",
        pos.x,
        pos.z
    );

    // Маятник: отдельный мир, чтобы не мешать сцене слайдера.
    let mut pend = PhysicsWorldJolt::new(Vec3::new(0.0, -9.81, 0.0));
    pend.add_body(
        1,
        &BodyParams::default(),
        Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)),
    );
    pend.add_body(
        2,
        &dyn_params(ColliderKind::Sphere),
        Mat4::from_translation(Vec3::new(1.0, 3.0, 0.0)),
    );
    assert!(pend.add_joint(
        1,
        2,
        JointKind::Distance { min: 0.0, max: 0.0 },
        Vec3::ZERO,
        Vec3::ZERO,
    ));
    for _ in 0..240 {
        pend.step(DT);
        let (ta, tb) = (
            pend.body_transform(1).unwrap(),
            pend.body_transform(2).unwrap(),
        );
        let (_, _, pa) = ta.to_scale_rotation_translation();
        let (_, _, pb) = tb.to_scale_rotation_translation();
        let d = (pb - pa).length();
        assert!(
            (d - 1.0).abs() < 0.03,
            "distance держит дистанцию 1 м: d={d}"
        );
    }
}

#[test]
fn jolt_vehicle_com_offset_changes_real_contact_lever_arm() {
    let params = dyn_params(ColliderKind::Box);
    let mut baseline = ReplayWorld::new(Vec3::ZERO);
    let mut shifted = ReplayWorld::new(Vec3::ZERO);
    baseline.add_body(7, &params, Mat4::IDENTITY);
    shifted.add_body(7, &params, Mat4::IDENTITY);
    assert!(shifted.set_mass_distribution(
        7, Vec3::new(0.25, -0.3, 0.0), Vec3::ONE,
    ));
    assert!(!shifted.set_mass_distribution(
        7, Vec3::ZERO, Vec3::new(-1.0, 1.0, 1.0),
    ));
    assert_eq!(baseline.body_position(7), shifted.body_position(7));
    assert_eq!(
        shifted.body_center_of_mass_world(7),
        Some(Vec3::new(0.25, -0.3, 0.0)),
    );
    // A force through the geometric origin is torque-free for the baseline
    // but rotates a body with an offset true mass centre.
    assert!(baseline.apply_force_at_point(7, Vec3::Y * 100.0, Vec3::ZERO));
    assert!(shifted.apply_force_at_point(7, Vec3::Y * 100.0, Vec3::ZERO));
    baseline.step(DT);
    shifted.step(DT);
    assert!(baseline.body_velocities(7).unwrap().1.z.abs() < 1e-5);
    assert!(shifted.body_velocities(7).unwrap().1.z < -0.1);
    let centre = shifted.body_center_of_mass_world(7).unwrap();
    let at_origin = shifted.body_velocity_at_point(7, Vec3::ZERO).unwrap();
    let (com_velocity, omega) = shifted.body_velocities(7).unwrap();
    assert!((at_origin - (com_velocity + omega.cross(-centre))).length() < 1e-5);
}

#[test]
fn jolt_vehicle_inertia_scale_changes_real_angular_acceleration() {
    let params = dyn_params(ColliderKind::Box);
    let mut normal = PhysicsWorldJolt::new(Vec3::ZERO);
    let mut scaled = PhysicsWorldJolt::new(Vec3::ZERO);
    normal.add_body(8, &params, Mat4::IDENTITY);
    scaled.add_body(8, &params, Mat4::IDENTITY);
    let (_, initial_inertia, _) = normal.body_mass_properties(8).unwrap();
    assert!(scaled.set_mass_distribution(8, Vec3::ZERO, Vec3::new(2.0, 1.0, 4.0)));
    let (_, changed_inertia, _) = scaled.body_mass_properties(8).unwrap();
    assert!((changed_inertia.x / initial_inertia.x - 2.0).abs() < 1e-4);
    assert!((changed_inertia.y / initial_inertia.y - 1.0).abs() < 1e-4);
    assert!((changed_inertia.z / initial_inertia.z - 4.0).abs() < 1e-4);
    normal.apply_torque(8, Vec3::Z * 40.0);
    scaled.apply_torque(8, Vec3::Z * 40.0);
    normal.step(DT);
    scaled.step(DT);
    let omega_a = normal.body_velocities(8).unwrap().1.z;
    let omega_b = scaled.body_velocities(8).unwrap().1.z;
    assert!((omega_a / omega_b - 4.0).abs() < 1e-3);
}

#[test]
fn jolt_vehicle_mass_configuration_snapshot_and_replay_are_deterministic() {
    let mut replay_world = ReplayWorld::new(Vec3::ZERO);
    replay_world.add_body(15, &dyn_params(ColliderKind::Box), Mat4::IDENTITY);
    assert!(replay_world.set_mass_distribution(
        15, Vec3::new(0.0, -0.2, 0.0), Vec3::new(1.3, 0.9, 1.6),
    ));
    for _ in 0..15 {
        assert!(replay_world.apply_force_at_point(
            15, Vec3::new(0.0, 3.0, -2.0), Vec3::new(0.8, 0.0, 0.5),
        ));
        replay_world.step(DT);
    }
    let bytes = crate::replay::encode_replay(replay_world.ops());
    let ops = crate::replay::decode_replay(&bytes).unwrap();
    assert!(ops.iter().any(|op| matches!(
        op, crate::replay::Op::SetMassDistribution { id: 15, .. },
    )));
    assert_eq!(crate::replay::replay(&ops), Ok(15));

    let snapshot = replay_world.snapshot();
    let old_hash = replay_world.state_hash();
    let bytes = snapshot.to_bytes().unwrap();
    let loaded = crate::jolt_world::PhysicsWorldSnapshot::from_bytes(&bytes).unwrap();
    let mut restored = PhysicsWorldJolt::new(Vec3::ZERO);
    restored.restore_snapshot(&loaded);
    assert_eq!(restored.state_hash(), old_hash);
    for _ in 0..10 {
        replay_world.step(DT);
        restored.step(DT);
        assert_eq!(replay_world.state_hash(), restored.state_hash());
    }
}
