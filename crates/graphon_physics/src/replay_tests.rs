//! Тесты реплея (В2-12): round-trip оп-лога (память и файл), бит-в-бит
//! воспроизведение сценария с силами/импульсами/kinematic-позой/спавном
//! посреди Play, негативная детекция подпорченного опа.

use glam::{Mat4, Vec3};

use crate::replay::{self, Op, ReplayWorld};
use crate::{BodyKind, BodyParams, ColliderKind, JointKind};

const DT: f32 = 1.0 / 60.0;

fn floor() -> Mat4 {
    Mat4::from_translation(Vec3::new(0.0, -0.1, 0.0)) * Mat4::from_scale(Vec3::new(10.0, 0.2, 10.0))
}

/// Сценарий, покрывающий всю мутирующую поверхность адаптера.
fn scripted_world() -> ReplayWorld {
    let mut w = ReplayWorld::new(Vec3::new(0.0, -9.81, 0.0));
    w.add_body(1, &BodyParams::default(), floor());
    let dyn_box = BodyParams {
        kind: BodyKind::Dynamic,
        collider: ColliderKind::Box,
        ..Default::default()
    };
    w.add_body(
        2,
        &dyn_box,
        Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)),
    );
    w.add_body(
        3,
        &dyn_box,
        Mat4::from_translation(Vec3::new(0.6, 3.0, 0.0)),
    );
    // Тело с авторским размером коллайдера (v2 формата): round-trip
    // сериализации params покрывает флаг size + 3×f32.
    let sized_box = BodyParams {
        size: Some([0.4, 1.5, 0.4]),
        ..dyn_box
    ,
            ..Default::default()
};
    w.add_body(
        6,
        &sized_box,
        Mat4::from_translation(Vec3::new(-1.0, 3.0, 0.0)),
    );
    assert!(
        w.add_joint(
            2,
            3,
            JointKind::Spherical,
            Vec3::new(0.3, 0.0, 0.0),
            Vec3::new(-0.3, 0.0, 0.0)
        ),
        "джойнт добавлен"
    );
    // SwingTwist (лимиты куклы): покрывает тег 5 кодека joint kind.
    w.add_body(
        7,
        &dyn_box,
        Mat4::from_translation(Vec3::new(-2.0, 3.0, 0.0)),
    );
    w.add_body(
        8,
        &dyn_box,
        Mat4::from_translation(Vec3::new(-2.0, 4.0, 0.0)),
    );
    assert!(
        w.add_joint(
            7,
            8,
            JointKind::SwingTwist {
                axis: Vec3::Y,
                swing: Some(0.6),
                twist: Some((-0.4, 0.4)),
            },
            Vec3::new(0.0, 0.3, 0.0),
            Vec3::new(0.0, -0.3, 0.0),
        ),
        "swing-twist добавлен"
    );
    for i in 0..120 {
        w.apply_force(2, Vec3::new(2.0, 0.0, 0.0));
        w.apply_torque(3, Vec3::new(0.0, 0.0, 0.1));
        if i == 30 {
            w.apply_impulse(3, Vec3::new(0.0, 4.0, 0.0));
            w.apply_angular_impulse(2, Vec3::new(0.1, 0.0, 0.0));
        }
        if i == 60 {
            w.set_joint_motor(0, 1.5, None, 4.0, 50.0);
            w.set_joint_spring(0, 2.0, 0.7, 30.0);
        }
        if i == 90 {
            w.clear_joint_motor(0);
            w.clear_joint_spring(0);
        }
        w.step(DT);
        w.take_collision_events();
    }
    // Спавн и удаление посреди Play.
    w.add_body(
        4,
        &dyn_box,
        Mat4::from_translation(Vec3::new(0.0, 5.0, 0.0)),
    );
    w.remove_body(4);
    w.step(DT);
    w
}

#[test]
fn replay_round_trip_bit_exact() {
    let w = scripted_world();
    let ops = w.ops().to_vec();
    let bytes = replay::encode_replay(&ops);
    let back = replay::decode_replay(&bytes).expect("decode");
    assert_eq!(back, ops, "опы round-trip побитово");
    let steps = replay::replay(&back).expect("проигрывание без расхождений");
    let recorded = ops.iter().filter(|o| matches!(o, Op::Step { .. })).count();
    assert_eq!(steps, recorded);
}

#[test]
fn replay_write_read_file_round_trip() {
    let w = scripted_world();
    let path = std::env::temp_dir().join("graphon_replay_test.grpl");
    w.write_to(&path).unwrap();
    let ops = replay::read_replay(&path).unwrap();
    assert_eq!(ops, w.ops(), "файл .grpl round-trip");
    replay::replay(&ops).expect("проигрывание файла");
}

#[test]
fn replay_detects_tampered_op() {
    let w = scripted_world();
    let mut ops = w.ops().to_vec();
    let idx = ops
        .iter()
        .position(|o| matches!(o, Op::ApplyForce { .. }))
        .expect("есть ApplyForce в сценарии");
    ops[idx] = Op::ApplyForce {
        id: 2,
        force: Vec3::new(-9.0, 0.0, 0.0),
    };
    let d = replay::replay(&ops).expect_err("подпорченный оп даёт расхождение");
    assert!(
        d.step >= 1,
        "расхождение с первого применённого шага: {d:?}"
    );
}

#[test]
fn replay_world_deref_reads_see_world() {
    let mut w = scripted_world();
    assert!(w.body_position(2).is_some(), "поза тела через Deref");
    assert!(w.body_transform(1).is_some());
    assert!(w.len() >= 3);
    let events = w.take_collision_events();
    let _ = events;
}

#[test]
fn replay_records_failed_mutations_as_noops() {
    // Неуспешные мутации (нет тела) не пишутся — реплей чистый.
    let mut w = ReplayWorld::new(Vec3::ZERO);
    w.add_body(1, &BodyParams::default(), floor());
    assert!(!w.apply_force(999, Vec3::X), "нет тела — false");
    assert!(!w.remove_body(999), "нет тела — false");
    w.step(DT);
    assert!(
        w.ops().iter().all(|o| !matches!(
            o,
            Op::ApplyForce { id: 999, .. } | Op::RemoveBody { id: 999 }
        )),
        "неудачные мутации в оп-логе отсутствуют"
    );
}
