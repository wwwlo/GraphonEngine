//! Тесты физики: debug_scenarios/v2_*/sensor/shape_stability (этап R11: механический вынос без изменения логики).
use super::*;

#[test]
fn broad_phase_detects_contact_at_tilted_box_extreme_corner() {
    // Старый AABB::transformed перебирал z-углы маской 3 вместо 4:
    // внешний угол наклонного бокса не попадал в broad phase.
    let mut world = PhysicsSystem::new(Vec3::ZERO);
    let rotation = Quat::from_rotation_x(std::f32::consts::FRAC_PI_4);
    let box_id = world.add_body(BodySettings {
        position: Vec3::ZERO,
        rotation,
        shape: Shape::Box {
            half: Vec3::new(0.5, 0.2, 2.0),
        },
        motion_type: MotionType::Static,
        friction: 0.5,
        restitution: 0.0,
        mass_override: None,
        user_id: 1,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
    let pos = rotation * Vec3::new(0.0, 0.12, -1.92);
    let sphere_id = world.add_body(BodySettings {
        position: pos,
        rotation: Quat::IDENTITY,
        shape: Shape::Sphere { radius: 0.1 },
        motion_type: MotionType::Dynamic,
        friction: 0.5,
        restitution: 0.0,
        mass_override: Some(1.0),
        user_id: 2,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
    let a = world.body(box_id).unwrap().bounds;
    let b = world.body(sphere_id).unwrap().bounds;
    assert!(a.overlaps(&b), "broad phase must include tilted box corner");
    world.step(1.0 / 60.0);
    assert!(
        world.debug_manifolds().iter().any(|m| {
            (m.body_a == box_id.0 && m.body_b == sphere_id.0)
                || (m.body_a == sphere_id.0 && m.body_b == box_id.0)
        }),
        "rotated static box and embedded dynamic sphere must collide",
    );
}

#[test]
fn virtual_capsule_wall_resolution_does_not_double_count_manifold_points() {
    let mut world = PhysicsSystem::new(Vec3::ZERO);
    let box_id = world.add_body(BodySettings {
        position: Vec3::new(2.0, 0.0, 0.0),
        rotation: Quat::IDENTITY,
        shape: Shape::Box {
            half: Vec3::splat(0.5),
        },
        motion_type: MotionType::Dynamic,
        friction: 0.5,
        restitution: 0.0,
        mass_override: Some(1.0),
        user_id: 22,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
    let movement = world.move_capsule_ex(
        None,
        Vec3::ZERO,
        Vec3::X * 3.0,
        0.3,
        0.5,
        1.0 / 60.0,
        &crate::CharacterSettings::default(),
    );
    // Стена бокса находится на x=1.5, край капсулы — на x+0.3.
    // Два контакта на одной плоской грани не должны давать
    // двукратную коррекцию и оставлять прежние 0.075 м зазора.
    assert!(
        (movement.delta.x - 1.2).abs() < 0.02,
        "character moved {:?}, expected x≈1.2",
        movement.delta
    );
    assert!(movement.delta.y.abs() < 1e-4);
    assert_eq!(world.body(box_id).unwrap().linear_velocity, Vec3::ZERO);
}

#[test]
fn compound_sweep_prunes_far_leaves_without_missing_nearest_contact() {
    let mut world = PhysicsSystem::new(Vec3::ZERO);
    let box_shape = Shape::Box {
        half: Vec3::splat(0.5),
    };
    let child = |x: f32| crate::shapes::CompoundChild {
        shape: box_shape.clone(),
        translation: Vec3::new(x, 0.0, 0.0),
        rotation: Quat::IDENTITY,
    };
    let body_id = world.add_body(BodySettings {
        position: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        shape: Shape::Compound {
            children: vec![child(-80.0), child(2.0), child(120.0)],
        },
        motion_type: MotionType::Dynamic,
        friction: 0.5,
        restitution: 0.0,
        mass_override: Some(1.0),
        user_id: 7,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
    let moving = Shape::Capsule {
        half_height: 0.5,
        radius: 0.3,
    };
    let hit = world
        .shape_cast_dynamic(
            &moving,
            Vec3::ZERO,
            Quat::IDENTITY,
            Vec3::X * 3.0,
            None,
            0xFFFF,
        )
        .expect("near child is preserved when far compound leaves are culled");
    assert_eq!(hit.body, body_id);
    assert!((hit.toi - 0.4).abs() < 0.002, "toi={}", hit.toi);
    assert!(hit.normal.dot(Vec3::X) > 0.99);
    assert!(world
        .shape_cast_dynamic(
            &moving,
            Vec3::new(0.0, 4.0, 0.0),
            Quat::IDENTITY,
            Vec3::X * 3.0,
            None,
            0xFFFF,
        )
        .is_none());
}

#[test]
fn capsule_shape_cast_box_hits_flat_face_without_gjk_degeneracy() {
    let mut world = PhysicsSystem::new(Vec3::ZERO);
    let box_id = world.add_body(BodySettings {
        position: Vec3::new(2.0, 0.0, 0.0),
        rotation: Quat::IDENTITY,
        shape: Shape::Box {
            half: Vec3::splat(0.5),
        },
        motion_type: MotionType::Dynamic,
        friction: 0.5,
        restitution: 0.0,
        mass_override: Some(1.0),
        user_id: 22,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
    let moving = Shape::Capsule {
        half_height: 0.5,
        radius: 0.3,
    };
    let hit = world
        .shape_cast_dynamic(
            &moving,
            Vec3::ZERO,
            Quat::IDENTITY,
            Vec3::X * 3.0,
            None,
            0xFFFF,
        )
        .expect("capsule must hit moving box without GJK witness stalling");
    assert_eq!(hit.body, box_id);
    assert!((hit.toi - 0.4).abs() < 0.002, "toi={}", hit.toi);
    assert!(hit.normal.dot(Vec3::X) > 0.99);
    assert!(
        world
            .shape_cast_dynamic(
                &moving,
                Vec3::new(0.0, 3.0, 0.0),
                Quat::IDENTITY,
                Vec3::X * 3.0,
                None,
                0xFFFF,
            )
            .is_none(),
        "offset capsule must miss the box"
    );
}

#[test]
fn gpsn_core_snapshot_bytes_restore_joints_and_contact_cache() {
    let mut world = crate::scenes::joint_chain(8);
    for _ in 0..15 {
        world.step(crate::scenes::DT);
    }
    let bytes = world.snapshot().to_bytes().expect("serialize GPSN");
    assert_eq!(&bytes[..4], b"GPSN");
    let parsed = PhysicsSnapshot::from_bytes(&bytes).expect("deserialize GPSN");
    let mut restored = PhysicsSystem::new(Vec3::ZERO);
    restored.restore_snapshot(&parsed);
    assert_eq!(restored.state_hash(), world.state_hash());
    for frame in 0..60 {
        world.step(crate::scenes::DT);
        restored.step(crate::scenes::DT);
        assert_eq!(restored.state_hash(), world.state_hash(), "frame {frame}");
    }
    let mut invalid = bytes;
    invalid[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(PhysicsSnapshot::from_bytes(&invalid).is_err());
}

#[test]
fn shared_query_filter_respects_motion_type_layers_and_sensors() {
    let mut world = PhysicsSystem::new(Vec3::ZERO);
    let add = |world: &mut PhysicsSystem, kind: MotionType, x: f32, sensor: bool, layer: u8| {
        world.add_body(BodySettings {
            position: Vec3::new(x, 0.0, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.25),
            },
            motion_type: kind,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: (x * 10.0) as u64,
            collision_layer: layer,
            layer_mask: 0xFFFF,
            is_sensor: sensor,
        })
    };
    let static_id = add(&mut world, MotionType::Static, 0.0, false, 0);
    let dynamic_id = add(&mut world, MotionType::Dynamic, 0.3, false, 3);
    let kinematic_id = add(&mut world, MotionType::Kinematic, 0.6, false, 0);
    let sensor_id = add(&mut world, MotionType::Static, 0.9, true, 0);
    let shape = Shape::Sphere { radius: 1.0 };
    let full =
        world.overlap_shape_filtered(&shape, Vec3::ZERO, Quat::IDENTITY, QueryFilter::default());
    let full_ids: Vec<_> = full.iter().map(|h| h.body).collect();
    assert_eq!(full_ids, [static_id, dynamic_id, kinematic_id]);
    let dyn_filter = QueryFilter::new(1 << 3, None, false).dynamic_only();
    assert_eq!(
        world
            .overlap_shape_filtered(&shape, Vec3::ZERO, Quat::IDENTITY, dyn_filter)
            .iter()
            .map(|h| h.body)
            .collect::<Vec<_>>(),
        [dynamic_id]
    );
    assert_eq!(
        world.overlap_aabb_filtered(
            crate::math::Aabb::new(Vec3::splat(-1.0), Vec3::splat(1.0)),
            QueryFilter {
                include_sensors: true,
                exclude: Some(dynamic_id),
                ..QueryFilter::default()
            },
        ),
        [static_id, kinematic_id, sensor_id]
    );
    let cast = world
        .shape_cast_filtered(
            &Shape::Sphere { radius: 0.1 },
            Vec3::new(-2.0, 0.0, 0.0),
            Quat::IDENTITY,
            Vec3::X * 4.0,
            dyn_filter,
        )
        .expect("dynamic body remains visible behind static obstacle");
    assert_eq!(cast.body, dynamic_id);
}

mod debug_scenarios {
    use super::super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    /// Отладка: куб падает на пол — траектория, manifold'ы, скорости.
    #[test]
    #[ignore]
    fn debug_box_landing() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, -0.1, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(5.0, 0.1, 5.0),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, 3.0, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(2.0), // shape mass 1 + 1 = 2, как rapier
            user_id: 2,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        for i in 0..180 {
            ps.step(1.0 / 60.0);
            if i % 20 == 0 || i > 160 {
                let b = ps.body(BodyId(1)).unwrap();
                let m = ps
                    .debug_manifolds()
                    .iter()
                    .map(|m| {
                        format!(
                            "({},{})pen{:.4}n{:?}pts{}",
                            m.body_a,
                            m.body_b,
                            m.points[0].penetration,
                            m.points[0].normal,
                            m.points.len()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                let (lv, av) = ps.debug_velocities(BodyId(1)).unwrap();
                println!("step {i}: y={:.4} lv={lv:?} av={av:?} | {m}", b.position.y);
            }
        }
    }

    /// Отладка: маятник — траектория (поиск NaN).
    #[test]
    #[ignore]
    fn debug_pendulum() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, 5.0, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        ps.add_body(BodySettings {
            position: Vec3::new(1.0, 5.0, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(2.0),
            user_id: 2,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        ps.add_joint(
            BodyId(0),
            BodyId(1),
            JointKind::Revolute,
            Vec3::ZERO,
            Vec3::new(-1.0, 0.0, 0.0),
            Vec3::Z,
            None,
            None,
        );
        for i in 0..240 {
            ps.step(1.0 / 60.0);
            if i < 12 {
                let b = ps.body(BodyId(1)).unwrap();
                let (lv, av) = ps.debug_velocities(BodyId(1)).unwrap();
                let man = ps
                    .debug_manifolds()
                    .iter()
                    .map(|m| {
                        format!(
                            "({},{})pts{}pen{:.6}n{:?}",
                            m.body_a,
                            m.body_b,
                            m.points.len(),
                            m.points[0].penetration,
                            m.points[0].normal
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                println!("step {i}: pos=({:.5},{:.5}) lv=({:.5},{:.5},{:.5}) av=({:.5},{:.5},{:.5}) | {man}", b.position.x, b.position.y, lv.x, lv.y, lv.z, av.x, av.y, av.z);
            } else if i % 20 == 0 {
                let b = ps.body(BodyId(1)).unwrap();
                println!("step {i}: pos={:?} rot={:?}", b.position, b.rotation);
            }
        }
    }
}

#[cfg(test)]
mod debug_scenarios2 {
    use super::super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    fn box_body(pos: Vec3, mass: f32, uid: u64) -> BodySettings {
        BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(mass),
            user_id: uid,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    /// Отладка: стопка двух кубов на полу.
    #[test]
    #[ignore]
    fn debug_stack() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, -0.1, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(5.0, 0.1, 5.0),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        ps.add_body(box_body(Vec3::new(0.0, 1.0, 0.0), 2.0, 2));
        ps.add_body(box_body(Vec3::new(0.0, 2.5, 0.0), 2.0, 3));
        for i in 0..120 {
            ps.step(1.0 / 60.0);
            if i % 10 == 0 {
                let b2 = ps.body(BodyId(1)).unwrap();
                let b3 = ps.body(BodyId(2)).unwrap();
                let m = ps
                    .debug_manifolds()
                    .iter()
                    .map(|m| {
                        format!(
                            "({},{})pen{:.4}n{:?}pts{}",
                            m.body_a,
                            m.body_b,
                            m.points[0].penetration,
                            m.points[0].normal,
                            m.points.len()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                println!(
                    "step {i}: b2=({:.3},{:.3},{:.3}) b3=({:.3},{:.3},{:.3}) | {m}",
                    b2.position.x,
                    b2.position.y,
                    b2.position.z,
                    b3.position.x,
                    b3.position.y,
                    b3.position.z
                );
            }
        }
    }
}

#[cfg(test)]
mod debug_joint {
    use super::super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    /// Бисекция: один вызов solve_joint_channels на покоящемся маятнике.
    #[test]
    #[ignore]
    fn debug_joint_one_call() {
        let mut bodies = vec![
            Body::new(BodySettings {
                position: Vec3::new(0.0, 5.0, 0.0),
                rotation: Quat::IDENTITY,
                shape: Shape::Box {
                    half: Vec3::splat(0.5),
                },
                motion_type: MotionType::Static,
                friction: 0.2,
                restitution: 0.0,
                mass_override: None,
                user_id: 1,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            }),
            Body::new(BodySettings {
                position: Vec3::new(1.0, 5.0, 0.0),
                rotation: Quat::IDENTITY,
                shape: Shape::Box {
                    half: Vec3::splat(0.5),
                },
                motion_type: MotionType::Dynamic,
                friction: 0.2,
                restitution: 0.0,
                mass_override: Some(2.0),
                user_id: 2,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            }),
        ];
        bodies[1].linear_velocity = Vec3::new(0.0, -0.1635, 0.0); // после гравитации
        let mut j = JointData {
            body_a: 0,
            body_b: 1,
            kind: JointKind::Revolute,
            anchor_a: Vec3::ZERO,
            anchor_b: Vec3::new(-1.0, 0.0, 0.0),
            axis_a: Vec3::Z,
            limits: None,
            swing_limit: None,
            q0: Quat::IDENTITY,
            d0: 0.0,
            acc: [0.0; 6],
            motor: None,
            spring: None,
            spring_acc: 0.0,
            motor_acc: 0.0,
        };
        for it in 0..3 {
            PhysicsSystem::solve_joint_channels(&mut bodies, &mut j, 1.0 / 60.0);
            println!(
                "iter {it}: lv={:?} av={:?} acc={:?}",
                bodies[1].linear_velocity, bodies[1].angular_velocity, j.acc
            );
        }
        // Теперь тот же сценарий, но с manifold'ом касания (pen=0)
        // между ящиками — как в реальном шаге.
        let mut bodies = vec![
            Body::new(BodySettings {
                position: Vec3::new(0.0, 5.0, 0.0),
                rotation: Quat::IDENTITY,
                shape: Shape::Box {
                    half: Vec3::splat(0.5),
                },
                motion_type: MotionType::Static,
                friction: 0.2,
                restitution: 0.0,
                mass_override: None,
                user_id: 1,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            }),
            Body::new(BodySettings {
                position: Vec3::new(1.0, 5.0, 0.0),
                rotation: Quat::IDENTITY,
                shape: Shape::Box {
                    half: Vec3::splat(0.5),
                },
                motion_type: MotionType::Dynamic,
                friction: 0.2,
                restitution: 0.0,
                mass_override: Some(2.0),
                user_id: 2,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            }),
        ];
        bodies[1].linear_velocity = Vec3::new(0.0, -0.1635, 0.0);
        let mut j = JointData {
            body_a: 0,
            body_b: 1,
            kind: JointKind::Revolute,
            anchor_a: Vec3::ZERO,
            anchor_b: Vec3::new(-1.0, 0.0, 0.0),
            axis_a: Vec3::Z,
            limits: None,
            swing_limit: None,
            q0: Quat::IDENTITY,
            d0: 0.0,
            acc: [0.0; 6],
            motor: None,
            spring: None,
            spring_acc: 0.0,
            motor_acc: 0.0,
        };
        // Manifold касания: 4 точки на плоскости x=0.5, normal из A в B = +X.
        let mut contact = ContactConstraint {
            body_a: 0,
            body_b: 1,
            friction: 0.2,
            restitution: 0.0,
            points: [(-0.5, -0.5), (-0.5, 0.5), (0.5, -0.5), (0.5, 0.5)]
                .iter()
                .map(|&(dy, dz)| {
                    let mid = Vec3::new(0.5, 5.0 + dy, dz);
                    crate::solver::ContactConstraintPoint {
                        position: mid,
                        r_a: mid - bodies[0].position,
                        r_b: mid - bodies[1].position,
                        normal: Vec3::X,
                        penetration: 0.0,
                        t1: Vec3::X.cross(Vec3::Y).normalize_or_zero(),
                        k_n: 1.0,
                        k_t1: 1.0,
                        k_t2: 1.0,
                        acc_n: 0.0,
                        acc_t1: 0.0,
                        acc_t2: 0.0,
                        restitution_target: 0.0,
                        pos_applied: 0.0,
                        feature: 0,
                    }
                })
                .collect(),
            retained: false,
        };
        for it in 0..5 {
            PhysicsSystem::solve_contact_channels(&mut bodies, &mut contact);
            PhysicsSystem::solve_joint_channels(&mut bodies, &mut j, 1.0 / 60.0);
            println!(
                "CJ iter {it}: lv={:?} av={:?}",
                bodies[1].linear_velocity, bodies[1].angular_velocity
            );
        }
    }
}

#[cfg(test)]
mod debug_friction {
    use super::super::*;
    use crate::body::BodySettings;
    use crate::mesh::TriMesh;
    use crate::shapes::Shape;
    use std::sync::Arc;

    /// Трение в чистом виде: куб на полу с начальной скоростью 1 м/с
    /// при μ=0.2 должен остановиться за ~0.51 с (31 шаг).
    #[test]
    #[ignore]
    fn debug_friction_slide() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, -0.1, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(5.0, 0.1, 5.0),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, 0.5, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(2.0),
            user_id: 2,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        ps.body_mut(BodyId(1)).unwrap().linear_velocity = Vec3::new(1.0, 0.0, 0.0);
        for i in 0..80 {
            ps.step(1.0 / 60.0);
            if i % 10 == 0 || i < 3 {
                let b = ps.body(BodyId(1)).unwrap();
                let (nc, acc) = ps.debug_contact_solver();
                println!(
                    "step {i}: x={:.4} vx={:.4} contacts={nc} acc_n={acc:.4}",
                    b.position.x, b.linear_velocity.x
                );
            }
        }
    }

    /// Перенос кинематик-платформой-тримешем: куб стоит, платформа
    /// ползёт +x — печать позиции и manifold'ов.
    #[test]
    #[ignore]
    fn debug_carry() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        let (verts, indices) = crate::mesh::box_trimesh([0.0, 0.2, 0.0], [5.0, 0.2, 1.5]);
        ps.add_body(BodySettings {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            shape: Shape::Mesh {
                mesh: Arc::new(TriMesh::new(verts, indices)),
            },
            motion_type: MotionType::Kinematic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, 0.95, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(2.0),
            user_id: 2,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        for i in 0..40 {
            let x = 0.02 * (i as f32 + 1.0);
            ps.set_kinematic_pose(BodyId(0), Vec3::new(x, 0.0, 0.0), Quat::IDENTITY);
            ps.step(1.0 / 60.0);
            if i < 8 {
                // Прямой прогон narrow phase в обход шага: broad или narrow виноват?
                let (a, b) = (&ps.bodies()[0], &ps.bodies()[1]);
                let direct = crate::narrow::collide_bodies(a, b);
                let (nc, acc) = ps.debug_contact_solver();
                let (lv, _) = ps.debug_velocities(BodyId(1)).unwrap();
                println!(
                    "step {i}: manifolds={} contacts={nc} acc_n={acc:.4} lv={lv:?} direct={:?}",
                    ps.debug_manifolds().len(),
                    direct.map(|m| (m.points.len(), m.points[0].penetration)),
                );
            }
            if i % 5 == 0 {
                let b = ps.body(BodyId(1)).unwrap();
                let (lv, av) = ps.debug_velocities(BodyId(1)).unwrap();
                let info = ps
                    .debug_manifolds()
                    .iter()
                    .map(|m| {
                        format!(
                            "pen{:.4}n{:?}pts{}",
                            m.points[0].penetration,
                            m.points[0].normal,
                            m.points.len()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                println!(
                    "step {i}: cube=({:.3},{:.3},{:.3}) lv={lv:?} av={av:.3?} | {info}",
                    b.position.x, b.position.y, b.position.z
                );
            }
        }
    }
}

#[cfg(test)]
mod debug_joint2 {
    use super::super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    /// Один вызов solve_joint_channels на состоянии с малой rotation
    /// (после интеграции) — проверка канала вне шага.
    #[test]
    #[ignore]
    fn debug_joint_rotated_state() {
        let rot = Quat::from_rotation_z(-0.0023357118);
        let mut bodies = vec![
            Body::new(BodySettings {
                position: Vec3::new(0.0, 5.0, 0.0),
                rotation: Quat::IDENTITY,
                shape: Shape::Box {
                    half: Vec3::splat(0.5),
                },
                motion_type: MotionType::Static,
                friction: 0.2,
                restitution: 0.0,
                mass_override: None,
                user_id: 1,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            }),
            Body::new(BodySettings {
                position: Vec3::new(1.0, 4.99766, -0.00017),
                rotation: rot,
                shape: Shape::Box {
                    half: Vec3::splat(0.5),
                },
                motion_type: MotionType::Dynamic,
                friction: 0.2,
                restitution: 0.0,
                mass_override: Some(2.0),
                user_id: 2,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            }),
        ];
        // Состояние «после warm start» шага 1: пара vy=ωz=-0.2802.
        bodies[1].linear_velocity = Vec3::new(0.0, -0.28028572, 0.0);
        bodies[1].angular_velocity = Vec3::new(0.0, 0.0, -0.2802854);
        let mut j = JointData {
            body_a: 0,
            body_b: 1,
            kind: JointKind::Revolute,
            anchor_a: Vec3::ZERO,
            anchor_b: Vec3::new(-1.0, 0.0, 0.0),
            axis_a: Vec3::Z,
            limits: None,
            swing_limit: None,
            q0: Quat::IDENTITY,
            d0: 0.0,
            acc: [0.0, 0.04671429, 0.0, 0.0, 0.0, 0.0],
            motor: None,
            spring: None,
            spring_acc: 0.0,
            motor_acc: 0.0,
        };
        for it in 0..3 {
            PhysicsSystem::solve_joint_channels(&mut bodies, &mut j, 1.0 / 60.0);
            println!(
                "iter {it}: lv={:?} av={:?} acc={:?}",
                bodies[1].linear_velocity, bodies[1].angular_velocity, j.acc
            );
        }
    }
}

#[cfg(test)]
mod v2_event_and_force_tests {
    use super::super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    const DT: f32 = 1.0 / 60.0;

    fn floor_settings() -> BodySettings {
        BodySettings {
            position: Vec3::new(0.0, -0.1, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(5.0, 0.1, 5.0),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    fn box_settings(y: f32, mass: f32) -> BodySettings {
        BodySettings {
            position: Vec3::new(0.0, y, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(mass),
            user_id: 2,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    /// Started при первом касании, повторных Started нет (покой).
    #[test]
    fn started_fires_once_on_landing() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(floor_settings());
        ps.add_body(box_settings(1.0, 1.0));
        let mut starts = 0;
        let mut first_impulse = 0.0f32;
        for _ in 0..120 {
            for ev in ps.step(DT) {
                if ev.kind == ContactEventKind::Started {
                    starts += 1;
                    if first_impulse == 0.0 {
                        first_impulse = ev.impulse;
                    }
                }
            }
        }
        assert_eq!(starts, 1, "одно касание — один Started");
        // Скорость удара из 0.5 м: √(2·9.81·0.5) ≈ 3.13, импульс ≈ m·v.
        assert!(
            first_impulse > 2.0 && first_impulse < 4.5,
            "импульс касания правдоподобен: {first_impulse}"
        );
    }

    /// Stopped при расхождении пар: пока тела бодрствуют, удаление пола
    /// даёт Stopped; после засыпания пара уже завершилась (Stopped ушёл на
    /// переходе в frozen) — удаление дубля не генерирует.
    #[test]
    fn stopped_fires_when_pair_separates() {
        // Сценарий 1: пары бодрствуют (ударные скорости, сна нет).
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(floor_settings());
        ps.add_body(box_settings(3.0, 1.0)); // падает, контакт ~шаг 42
        let mut touched = false;
        for _ in 0..120 {
            for ev in ps.step(DT) {
                if ev.kind == ContactEventKind::Started {
                    touched = true;
                }
            }
            if touched {
                break;
            }
        }
        assert!(touched, "был контакт");
        assert!(ps.remove_body(BodyId(0)));
        let stopped = ps
            .events
            .iter()
            .filter(|e| e.kind == ContactEventKind::Stopped)
            .count();
        assert_eq!(stopped, 1, "удаление пола будящей пары — Stopped");
        assert_eq!(
            (ps.events[0].body_a, ps.events[0].body_b),
            (0, 1),
            "Stopped по паре (пол, ящик)"
        );

        // Сценарий 2: покой → сон; Stopped приходит переходом в frozen.
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(floor_settings());
        ps.add_body(box_settings(0.5, 1.0));
        let mut sleep_stopped = 0;
        for _ in 0..90 {
            for ev in ps.step(DT) {
                if ev.kind == ContactEventKind::Stopped {
                    sleep_stopped += 1;
                }
            }
        }
        assert_eq!(sleep_stopped, 1, "засыпание завершило пару (Stopped×1)");
        // Повторных Stopped на frozen-шагах нет.
        for _ in 0..10 {
            for ev in ps.step(DT) {
                assert_ne!(ev.kind, ContactEventKind::Stopped, "без дублей");
            }
        }
    }

    /// apply_force тратится за шаг: двойная противогравитационная сила
    /// поднимает покоящийся ящик; без повторного вызова — падает.
    #[test]
    fn apply_force_lifts_and_channel_resets() {
        let g = Vec3::new(0.0, -9.81, 0.0);
        let mut ps = PhysicsSystem::new(g);
        ps.add_body(floor_settings());
        ps.add_body(box_settings(0.5, 2.0));
        for _ in 0..30 {
            ps.step(DT);
        }
        let rest_y = ps.body(BodyId(1)).unwrap().position.y;
        // Двойная против гравитации сила (m·g вверх × 2).
        let lift = -g * 2.0 * 2.0;
        for _ in 0..30 {
            assert!(ps.apply_force(BodyId(1), lift));
            ps.step(DT);
        }
        let lifted_y = ps.body(BodyId(1)).unwrap().position.y;
        assert!(
            lifted_y > rest_y + 0.5,
            "сила подняла ящик: rest={rest_y}, now={lifted_y}"
        );
        // Канал пуст: без apply_force ящик оседает обратно.
        for _ in 0..90 {
            ps.step(DT);
        }
        let settled_y = ps.body(BodyId(1)).unwrap().position.y;
        assert!(
            (settled_y - rest_y).abs() < 0.1,
            "канал сил не залип: вернулся к {settled_y}"
        );
    }

    /// apply_impulse — мгновенный скачок скорости Δv = J/m.
    #[test]
    fn apply_impulse_changes_velocity() {
        let mut ps = PhysicsSystem::new(Vec3::ZERO); // без гравитации
        ps.add_body(box_settings(0.0, 2.0));
        assert!(ps.apply_impulse(BodyId(0), Vec3::new(2.0, 0.0, 0.0)));
        assert!((ps.body(BodyId(0)).unwrap().linear_velocity.x - 1.0).abs() < 1e-5);
        // Не-dynamic: отказ, мир не падает.
        assert!(!ps.apply_impulse(BodyId(9_999), Vec3::X));
        ps.step(DT);
        let x = ps.body(BodyId(0)).unwrap().position.x;
        assert!(
            (x - 1.0 * DT).abs() < 1e-4,
            "скорость проинтегрирована: x={x}"
        );
    }

    /// Сила на static/kinematic — отказ без паники.
    #[test]
    fn forces_reject_non_dynamic() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(floor_settings());
        assert!(!ps.apply_force(BodyId(0), Vec3::Y));
        assert!(!ps.apply_torque(BodyId(0), Vec3::Y));
        assert!(!ps.apply_impulse(BodyId(0), Vec3::Y));
        assert!(!ps.apply_angular_impulse(BodyId(0), Vec3::Y));
    }
}

#[cfg(test)]
mod v2_sleep_tests {
    use super::super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    const DT: f32 = 1.0 / 60.0;

    fn floor_settings() -> BodySettings {
        BodySettings {
            position: Vec3::new(0.0, -0.1, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(5.0, 0.1, 5.0),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    fn box_settings(pos: Vec3, uid: u64) -> BodySettings {
        BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: uid,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    /// Диагностика сна: момент засыпания каждого яруса 3-стопки.
    #[test]
    #[ignore]
    fn debug_sleep_state() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(floor_settings());
        ps.add_body(box_settings(Vec3::new(0.0, 0.5, 0.0), 2));
        ps.add_body(box_settings(Vec3::new(0.0, 1.5, 0.0), 3));
        ps.add_body(box_settings(Vec3::new(0.0, 2.5, 0.0), 4));
        let mut slept_at = [None; 3];
        for i in 0..300 {
            ps.step(DT);
            if (160..250).contains(&i) && i % 5 == 0 {
                let mans: Vec<(u32, u32)> = ps
                    .debug_manifolds()
                    .iter()
                    .map(|m| (m.body_a, m.body_b))
                    .collect();
                let hist: Vec<(u32, u32)> =
                    ps.contact_history.iter().map(|&(a, b, _)| (a, b)).collect();
                println!(
                    "step {i}: mans={mans:?} hist={hist:?} steps={:?}",
                    [
                        ps.body(BodyId(1)).unwrap().sleep_steps,
                        ps.body(BodyId(2)).unwrap().sleep_steps,
                        ps.body(BodyId(3)).unwrap().sleep_steps,
                    ]
                );
            }
            for (k, id) in [BodyId(1), BodyId(2), BodyId(3)].iter().enumerate() {
                let b = ps.body(*id).unwrap();
                if b.sleeping && slept_at[k].is_none() {
                    slept_at[k] = Some(i);
                }
            }
        }
        println!("заснули на шагах: {slept_at:?}");
        for (name, id) in [("низ", BodyId(1)), ("сред", BodyId(2)), ("верх", BodyId(3))]
        {
            let b = ps.body(id).unwrap();
            println!(
                "{name}: lv={:?} av_len={:e} steps={} sleeping={}",
                b.linear_velocity,
                b.angular_velocity.length(),
                b.sleep_steps,
                b.sleeping
            );
        }
        println!("sleep_islands: {:?}", ps.sleep_islands);
        ps.apply_impulse(BodyId(3), Vec3::new(2.0, 0.0, 0.0));
        println!(
            "после импульса: {:?}",
            (1..4)
                .map(|i| ps.body(BodyId(i)).unwrap().sleeping)
                .collect::<Vec<_>>()
        );
        println!("sleep_islands после: {:?}", ps.sleep_islands);
    }

    /// Покоящийся ящик засыпает; импульс будит его сразу (до шага).
    #[test]
    fn resting_box_falls_asleep_and_impulse_wakes() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(floor_settings());
        ps.add_body(box_settings(Vec3::new(0.0, 0.5, 0.0), 2));
        for _ in 0..120 {
            ps.step(DT);
        }
        assert!(ps.is_sleeping(BodyId(1)), "ящик в покое уснул");
        let y_asleep = ps.body(BodyId(1)).unwrap().position.y;
        // Спит дальше: поза не дрейфует под гравитацией.
        for _ in 0..60 {
            ps.step(DT);
        }
        assert_eq!(
            ps.body(BodyId(1)).unwrap().position.y,
            y_asleep,
            "спящий не интегрируется"
        );
        assert!(ps.apply_impulse(BodyId(1), Vec3::new(0.5, 0.0, 0.0)));
        assert!(!ps.is_sleeping(BodyId(1)), "импульс будит немедленно");
    }

    /// Удар по верхнему ящику пары будит оба (один спящий остров).
    #[test]
    fn sleeping_stack_wakes_from_impact() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(floor_settings());
        // Тело 0 — пол; пара — тела 1 (низ) и 2 (верх).
        ps.add_body(box_settings(Vec3::new(0.0, 0.5, 0.0), 10));
        ps.add_body(box_settings(Vec3::new(0.0, 1.5, 0.0), 11));
        for _ in 0..300 {
            ps.step(DT);
        }
        // Пара должна уснуть ОДНИМ островом (если разъехалась — сценарий
        // выродился, см. debug_sleep_state).
        let record = ps
            .sleep_islands
            .iter()
            .find(|m| m.len() > 1 && m.contains(&2))
            .expect("пара уснула одним островом");
        assert!(record.contains(&1), "остров пары: низ+верх");
        // Снаряд в верхний ящик.
        ps.apply_impulse(BodyId(2), Vec3::new(2.0, 0.0, 0.0));
        assert!(
            [1, 2].iter().all(|&i| !ps.is_sleeping(BodyId(i))),
            "удар будит весь остров пары"
        );
        for _ in 0..30 {
            ps.step(DT);
        }
        let moved = ps.body(BodyId(2)).unwrap().position.x;
        assert!(moved > 0.05, "верхний ящик сдвинут ударом: {moved}");
    }

    /// Контакт с бодрствующим будит спящего (снаряд падает на спящий ящик).
    #[test]
    fn contact_with_awake_wakes_sleeping() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(floor_settings());
        ps.add_body(box_settings(Vec3::new(0.0, 0.5, 0.0), 2)); // нижний
        for _ in 0..150 {
            ps.step(DT);
        }
        assert!(ps.is_sleeping(BodyId(1)), "нижний уснул");
        // Снаряд появляется над спящим — падает и будит контактом.
        ps.add_body(box_settings(Vec3::new(0.0, 3.0, 0.0), 3));
        let mut wake_step = None;
        for step in 0..240 {
            ps.step(DT);
            if !ps.is_sleeping(BodyId(1)) {
                wake_step = Some(step);
                break;
            }
        }
        assert!(
            wake_step.is_some(),
            "падение снаряда разбудило спящего контактом"
        );
    }

    /// Стресс: 200 ящиков сеткой засыпают все; шаг в сне существенно
    /// дешевле шага на старте (narrow+solve пропускаются).
    #[test]
    fn stress_200_bodies_sleep_and_step_cheaper() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, -0.1, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(25.0, 0.1, 25.0),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        // Сетка 20×20 = 400 ящиков монослоем на полу (без стопок:
        // стопки при оседании скользят и будят соседей — для тайминга
        // нужен чистый «все спят vs все бодрствуют»).
        let mut uid = 100u64;
        for ix in 0..20 {
            for iz in 0..20 {
                let x = ix as f32 * 2.2 - 21.0;
                let z = iz as f32 * 2.2 - 21.0;
                ps.add_body(box_settings(Vec3::new(x, 0.5, z), uid));
                uid += 1;
            }
        }
        assert_eq!(ps.body_count(), 1 + 400);

        // Замер медианы серии шагов (мс/шаг): 3 серии по n, медиана.
        let time_steps = |ps: &mut PhysicsSystem, n: usize| {
            let mut times = Vec::new();
            for _ in 0..3 {
                let t0 = std::time::Instant::now();
                for _ in 0..n {
                    ps.step(DT);
                }
                times.push(t0.elapsed().as_secs_f64() / n as f64);
            }
            times.sort_by(|a, b| a.total_cmp(b));
            times[1]
        };
        // Фаза 1: всё бодрствует (шаги 0..30 — засыпание раньше ~31 шага
        // невозможно: счётчику нужно 30 тихих шагов). Контакты с полом
        // рождаются и решаются.
        let t_awake = time_steps(&mut ps, 10);

        // Фаза 2: досыпаем до полного сна (бюджет с запасом).
        let mut slept = 0;
        for _ in 0..600 {
            ps.step(DT);
            slept = (1..ps.body_count() as u32)
                .filter(|&i| ps.is_sleeping(BodyId(i)))
                .count();
            if slept == 400 {
                break;
            }
        }
        assert_eq!(slept, 400, "все 400 ящиков уснули");
        // Фаза 2: frozen-шаги (narrow/solve/islands пропущены).
        let t_asleep = time_steps(&mut ps, 20);
        assert!(
            t_asleep < t_awake * 0.5,
            "шаг в сне дешевле: awake={t_awake:.3e}s asleep={t_asleep:.3e}s"
        );
    }
}

#[cfg(test)]
mod v2_ccd_tests {
    use super::super::*;
    use crate::body::BodySettings;
    use crate::mesh::TriMesh;
    use crate::shapes::Shape;
    use std::sync::Arc;

    const DT: f32 = 1.0 / 60.0;

    fn settings(shape: Shape, pos: Vec3, motion_type: MotionType, uid: u64) -> BodySettings {
        BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape,
            motion_type,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: uid,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    /// Стрела-ящик 50 м/с не пролетает сквозь тонкую стену 0.2
    /// (спекулятивный контакт останавливает в том же шаге).
    #[test]
    fn fast_box_stopped_by_thin_wall() {
        let mut ps = PhysicsSystem::new(Vec3::ZERO);
        // Стена 0.2 толщиной: центр x=0, грани ±0.1.
        ps.add_body(settings(
            Shape::Box {
                half: Vec3::new(0.1, 2.0, 2.0),
            },
            Vec3::ZERO,
            MotionType::Static,
            1,
        ));
        // Стрела 0.1 толщиной с x=-2, скорость 50 м/с (+X).
        ps.add_body(settings(
            Shape::Box {
                half: Vec3::splat(0.05),
            },
            Vec3::new(-2.0, 0.0, 0.0),
            MotionType::Dynamic,
            2,
        ));
        ps.body_mut(BodyId(1)).unwrap().linear_velocity = Vec3::new(50.0, 0.0, 0.0);
        for _ in 0..30 {
            ps.step(DT);
        }
        let b = ps.body(BodyId(1)).unwrap();
        assert!(
            b.position.x < -0.05,
            "стрела не прошла сквозь стену: x={}",
            b.position.x
        );
        assert!(
            b.linear_velocity.x <= 0.1,
            "скорость по X погашена: {}",
            b.linear_velocity.x
        );
    }

    /// Быстрая сфера против той же стены (покрытие сфер).
    #[test]
    #[ignore]
    fn debug_fast_sphere_steps() {
        let mut ps = PhysicsSystem::new(Vec3::ZERO);
        ps.add_body(settings(
            Shape::Box {
                half: Vec3::new(0.1, 2.0, 2.0),
            },
            Vec3::ZERO,
            MotionType::Static,
            1,
        ));
        ps.add_body(settings(
            Shape::Sphere { radius: 0.05 },
            Vec3::new(-2.0, 0.0, 0.0),
            MotionType::Dynamic,
            2,
        ));
        ps.body_mut(BodyId(1)).unwrap().linear_velocity = Vec3::new(50.0, 0.0, 0.0);
        for i in 0..8 {
            ps.step(DT);
            let b = ps.body(BodyId(1)).unwrap();
            let mans: Vec<String> = ps
                .debug_manifolds()
                .iter()
                .map(|m| {
                    format!(
                        "({},{})pen{:.4}n{:?}",
                        m.body_a, m.body_b, m.points[0].penetration, m.points[0].normal
                    )
                })
                .collect();
            println!(
                "step {i}: x={:.4} vx={:.2} | {}",
                b.position.x,
                b.linear_velocity.x,
                mans.join(" ")
            );
        }
    }

    /// Быстрая сфера против той же стены (покрытие сфер).
    #[test]
    fn fast_sphere_stopped_by_thin_wall() {
        let mut ps = PhysicsSystem::new(Vec3::ZERO);
        ps.add_body(settings(
            Shape::Box {
                half: Vec3::new(0.1, 2.0, 2.0),
            },
            Vec3::ZERO,
            MotionType::Static,
            1,
        ));
        ps.add_body(settings(
            Shape::Sphere { radius: 0.05 },
            Vec3::new(-2.0, 0.0, 0.0),
            MotionType::Dynamic,
            2,
        ));
        ps.body_mut(BodyId(1)).unwrap().linear_velocity = Vec3::new(50.0, 0.0, 0.0);
        for _ in 0..30 {
            ps.step(DT);
        }
        let b = ps.body(BodyId(1)).unwrap();
        assert!(
            b.position.x < -0.05,
            "сфера не прошла сквозь стену: x={}",
            b.position.x
        );
    }

    /// Быстрый ящик против тримеш-стены — субшаговый откат (clamping).
    #[test]
    fn fast_box_stopped_by_mesh_wall() {
        // Тонкий тримеш-бокс 0.2×4×4 (центр в нуле).
        let (verts, indices) = crate::mesh::box_trimesh([0.0, 0.0, 0.0], [0.1, 2.0, 2.0]);
        let mut ps = PhysicsSystem::new(Vec3::ZERO);
        ps.add_body(settings(
            Shape::Mesh {
                mesh: Arc::new(TriMesh::new(verts, indices)),
            },
            Vec3::ZERO,
            MotionType::Static,
            1,
        ));
        ps.add_body(settings(
            Shape::Box {
                half: Vec3::splat(0.05),
            },
            Vec3::new(-2.0, 0.0, 0.0),
            MotionType::Dynamic,
            2,
        ));
        ps.body_mut(BodyId(1)).unwrap().linear_velocity = Vec3::new(50.0, 0.0, 0.0);
        for _ in 0..30 {
            ps.step(DT);
        }
        let b = ps.body(BodyId(1)).unwrap();
        assert!(
            b.position.x < -0.05,
            "ящик не прошел сквозь меш-стену: x={}",
            b.position.x
        );
    }

    /// Медленное тело не задевает CCD-путь (регресс: обычный контакт).
    #[test]
    fn slow_body_unaffected_by_ccd_path() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(settings(
            Shape::Box {
                half: Vec3::new(5.0, 0.1, 5.0),
            },
            Vec3::new(0.0, -0.1, 0.0),
            MotionType::Static,
            1,
        ));
        ps.add_body(settings(
            Shape::Box {
                half: Vec3::splat(0.5),
            },
            Vec3::new(0.0, 1.0, 0.0),
            MotionType::Dynamic,
            2,
        ));
        for _ in 0..120 {
            ps.step(DT);
        }
        let y = ps.body(BodyId(1)).unwrap().position.y;
        assert!((y - 0.5).abs() < 0.05, "обычное падение не сломано: y={y}");
    }
}

#[cfg(test)]
mod v2_mt_tests {
    use super::super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    const DT: f32 = 1.0 / 60.0;

    /// Локализация расхождения MT vs single: первый расходящийся шаг.
    #[test]
    #[ignore]
    fn debug_mt_divergence() {
        let build = || {
            let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
            ps.add_body(BodySettings {
                position: Vec3::new(0.0, -0.1, 0.0),
                rotation: Quat::IDENTITY,
                shape: Shape::Box {
                    half: Vec3::new(10.0, 0.1, 10.0),
                },
                motion_type: MotionType::Static,
                friction: 0.2,
                restitution: 0.0,
                mass_override: None,
                user_id: 1,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            });
            for i in 0..4 {
                ps.add_body(BodySettings {
                    position: Vec3::new(i as f32 * 3.0, 0.6, 0.0),
                    rotation: Quat::IDENTITY,
                    shape: Shape::Box {
                        half: Vec3::splat(0.5),
                    },
                    motion_type: MotionType::Dynamic,
                    friction: 0.2,
                    restitution: 0.0,
                    mass_override: Some(1.0),
                    user_id: 100 + i,
                    collision_layer: 0,
                    layer_mask: 0xFFFF,
                    is_sensor: false,
                });
            }
            ps
        };
        let mut single = build();
        let mut mt = build();
        mt.set_threads(4);
        for step in 0..60 {
            single.step(DT);
            mt.step(DT);
            for i in 0..single.body_count() as u32 {
                let a = single.body(BodyId(i)).unwrap();
                let b = mt.body(BodyId(i)).unwrap();
                if a.position != b.position || a.linear_velocity != b.linear_velocity {
                    let (ca, aa) = single.debug_contact_solver();
                    let (cb, ab) = mt.debug_contact_solver();
                    println!(
                        "diverge step {step} body {i}:\n  single p={:?} v={:?} contacts={ca} acc={aa:.5}\n  mt     p={:?} v={:?} contacts={cb} acc={ab:.5}",
                        a.position, a.linear_velocity, b.position, b.linear_velocity
                    );
                    let ma: Vec<String> = single
                        .debug_manifolds()
                        .iter()
                        .map(|m| {
                            format!(
                                "({},{})pen{:.4}",
                                m.body_a, m.body_b, m.points[0].penetration
                            )
                        })
                        .collect();
                    let mb: Vec<String> = mt
                        .debug_manifolds()
                        .iter()
                        .map(|m| {
                            format!(
                                "({},{})pen{:.4}",
                                m.body_a, m.body_b, m.points[0].penetration
                            )
                        })
                        .collect();
                    println!("manifolds single: {ma:?}\nmanifolds mt:     {mb:?}");
                    panic!("расхождение");
                }
            }
        }
        println!("60 шагов бит-в-бит совпали");
    }

    fn build_drop_scene() -> PhysicsSystem {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, -0.1, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(40.0, 0.1, 40.0),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        // 500 ящиков решёткой (5 слоёв по 100) — много островов на старте.
        let mut uid = 100u64;
        for layer in 0..5 {
            for ix in 0..10 {
                for iz in 0..10 {
                    ps.add_body(BodySettings {
                        position: Vec3::new(
                            ix as f32 * 2.2 - 10.0,
                            0.6 + layer as f32 * 1.05,
                            iz as f32 * 2.2 - 10.0,
                        ),
                        rotation: Quat::IDENTITY,
                        shape: Shape::Box {
                            half: Vec3::splat(0.5),
                        },
                        motion_type: MotionType::Dynamic,
                        friction: 0.2,
                        restitution: 0.0,
                        mass_override: Some(1.0),
                        user_id: uid,
                        collision_layer: 0,
                        layer_mask: 0xFFFF,
                        is_sensor: false,
                    });
                    uid += 1;
                }
            }
        }
        ps
    }

    fn run_and_collect(ps: &mut PhysicsSystem, steps: usize) -> Vec<(u64, Vec3)> {
        let mut out = Vec::new();
        for _ in 0..steps {
            ps.step(DT);
            ps.take_pending_events();
        }
        for &g in &ps.body_indices() {
            let b = ps.body(BodyId(g)).unwrap();
            out.push((b.user_id, b.position));
        }
        out
    }

    /// Многопоточный шаг бит-в-бит повторяет однопоточный (острова
    /// независимы; порядок операций внутри острова тот же).
    #[test]
    fn multithreaded_step_matches_single_thread_bit_exact() {
        // Быстрая локализация: расхождение с первого шага или накопление?
        for steps in [5, 10, 15, 20, 25, 30, 40, 60, 90] {
            let single = {
                let mut ps = build_drop_scene();
                run_and_collect(&mut ps, steps)
            };
            let mt = {
                let mut ps = build_drop_scene();
                ps.set_threads(4);
                run_and_collect(&mut ps, steps)
            };
            for ((ia, pa), (ib, pb)) in single.iter().zip(mt.iter()) {
                assert_eq!(ia, ib, "порядок тел совпадает (steps={steps})");
                assert_eq!(
                    pa, pb,
                    "позы бит-в-бит: id {ia}, steps={steps}\n single={pa:?}\n mt={pb:?}"
                );
            }
        }
    }

    /// Бенчмарк плана: падение 500 ящиков ускоряется с потоками.
    /// Генеральный прогон (обе фазы по сериям, медиана).
    #[test]
    fn bench_500_boxes_falls_faster_with_threads() {
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .min(8);
        if threads < 4 {
            eprintln!("ядра < 4 — пропуск бенчмарка");
            return;
        }
        let time = |mt: bool| {
            let mut ps = build_drop_scene();
            if mt {
                ps.set_threads(threads);
            }
            // Разогрев 5 шагов вне замера.
            for _ in 0..5 {
                ps.step(DT);
            }
            let mut times = Vec::new();
            for _ in 0..3 {
                let t0 = std::time::Instant::now();
                for _ in 0..40 {
                    ps.step(DT);
                }
                times.push(t0.elapsed().as_secs_f64() / 40.0);
            }
            times.sort_by(|a, b| a.total_cmp(b));
            times[1]
        };
        let single = time(false);
        let mt = time(true);
        eprintln!("500 ящиков: 1 поток {single:.3e} с/шаг, {threads} потоков {mt:.3e} с/шаг");
        assert!(
            mt < single * 0.75,
            "ускорение недостаточно: single={single:.3e} mt={mt:.3e}"
        );
    }
}

#[cfg(test)]
mod v2_robustness_tests {
    use super::super::*;
    use crate::body::BodySettings;
    use crate::mesh::TriMesh;
    use crate::shapes::Shape;
    use std::sync::Arc;

    const DT: f32 = 1.0 / 60.0;

    /// Ящик на тонком меш-слебе: edge-edge контакты (В2-5) дают
    /// manifold больше одной точки — стабильность на тонких стенах.
    #[test]
    fn box_on_mesh_slab_has_edge_contacts() {
        // Слеб 2×0.1×2 (тримеш-бокс).
        let (verts, indices) = crate::mesh::box_trimesh([0.0, -0.05, 0.0], [1.0, 0.05, 1.0]);
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        ps.add_body(BodySettings {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            shape: Shape::Mesh {
                mesh: Arc::new(TriMesh::new(verts, indices)),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        ps.add_body(BodySettings {
            position: Vec3::new(0.0, 0.6, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: 2,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        let mut max_points = 0;
        let mut rest_y = 0.0;
        for _ in 0..60 {
            ps.step(DT);
            for m in ps.debug_manifolds() {
                max_points = max_points.max(m.points.len());
            }
            rest_y = ps.body(BodyId(1)).unwrap().position.y;
        }
        assert!(
            (rest_y - 0.5).abs() < 0.08,
            "ящик лежит на слебе: y={rest_y}"
        );
        assert!(
            max_points >= 2,
            "edge-edge контакты добавляют точки (manifold {max_points} ≥ 2)"
        );
    }
}

#[cfg(test)]
mod v2_actuator_tests {
    //! Моторы и пружины джойнтов (В2-6).
    use super::super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    const DT: f32 = 1.0 / 60.0;

    fn add_box(ps: &mut PhysicsSystem, pos: Vec3, mass: f32, dynamic: bool) -> BodyId {
        ps.add_body(BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: if dynamic {
                MotionType::Dynamic
            } else {
                MotionType::Static
            },
            friction: 0.2,
            restitution: 0.0,
            mass_override: if dynamic { Some(mass) } else { None },
            user_id: 0,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        })
    }

    /// Статичная точка опоры: МАЛЕНЬКИЙ бокс (half=0.1) в начале
    /// координат. Брусок крепится плечом 0.7 (ближняя грань на дистанции
    /// 0.2 от оси — дальше диагонали опоры 0.141): ни в покое, ни при
    /// размахе контакта с опорой нет — иначе контакт дрался бы с
    /// twist-каналом джойнта каждую итерацию.
    fn add_anchor(ps: &mut PhysicsSystem) -> BodyId {
        ps.add_body(BodySettings {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.1),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 0,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        })
    }

    /// Плечо маятника (центр бруска) и локальный якорь бруска.
    const ARM: f32 = 0.7;
    const ANCHOR_B: Vec3 = Vec3::new(-0.7, 0.0, 0.0);

    /// Угол шарнира Revolute между a и b (та же формула, что в лимитах
    /// и актуаторах).
    fn hinge_angle(ps: &PhysicsSystem, ji: usize) -> f32 {
        let j = &ps.joints()[ji];
        let a = &ps.bodies[j.body_a as usize];
        let b = &ps.bodies[j.body_b as usize];
        let q_rel = a.rotation.inverse() * b.rotation;
        let q_delta = q_rel * j.q0.inverse();
        let axis_w = a.rotation * j.axis_a;
        let twist = axis_w.dot(Vec3::new(q_delta.x, q_delta.y, q_delta.z));
        2.0 * twist.atan2(q_delta.w)
    }

    /// Маятник: статика-стойка в начале координат, брусок (m=2) на
    /// шарнире с осью Z. Якоря СОВПАДАЮТ в начале координат (как в
    /// реальных сценах: b центрирован так, что его локальный якорь
    /// (-0.5,0,0) сидит в точке шарнира) — иначе позиционный снап
    /// несовпавших якорей порождает тепловой импульс. В покое брусок
    /// горизонтален, центр на +X. Гравитация крутит его вниз; мотор с
    /// целевым углом 0 обязан держать почти горизонт.
    #[test]
    fn motor_holds_pendulum_against_gravity() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        let a = add_anchor(&mut ps);
        let b = add_box(&mut ps, Vec3::new(ARM, 0.0, 0.0), 2.0, true);
        assert!(ps.add_joint(
            a,
            b,
            JointKind::Revolute,
            Vec3::ZERO,
            ANCHOR_B,
            Vec3::Z,
            None,
            None
        ));
        assert!(ps.set_joint_motor(
            0,
            Some(JointMotor {
                target_velocity: 0.0,
                target_position: Some(0.0),
                position_gain: 12.0,
                max_torque: 500.0,
            })
        ));
        for _ in 0..240 {
            ps.step(DT);
        }
        let theta = hinge_angle(&ps, 0);
        assert!(
            theta.abs() < 0.15,
            "мотор держит брусок против гравитации: |θ| = {}",
            theta.abs()
        );
        // И контроль: без мотора брусок свисает вниз (θ → −π/2). Маятник
        // осциллирует — меряем наиболее низкую точку качания, а не снимок
        // в фиксированный момент.
        let mut ps2 = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        let a2 = add_anchor(&mut ps2);
        let b2 = add_box(&mut ps2, Vec3::new(ARM, 0.0, 0.0), 2.0, true);
        assert!(ps2.add_joint(
            a2,
            b2,
            JointKind::Revolute,
            Vec3::ZERO,
            ANCHOR_B,
            Vec3::Z,
            None,
            None
        ));
        let mut min_theta = 0.0f32;
        for _ in 0..240 {
            ps2.step(DT);
            min_theta = min_theta.min(hinge_angle(&ps2, 0));
        }
        assert!(
            min_theta < -1.2,
            "без мотора маятник проходит низ дуги: min θ = {min_theta}"
        );
    }

    /// Скоростной режим: без гравитации мотор разгоняет брусок до
    /// target_velocity ≈ 2 рад/с вокруг оси шарнира.
    #[test]
    fn motor_spins_to_target_velocity() {
        let mut ps = PhysicsSystem::new(Vec3::ZERO);
        let a = add_anchor(&mut ps);
        let b = add_box(&mut ps, Vec3::new(ARM, 0.0, 0.0), 1.0, true);
        assert!(ps.add_joint(
            a,
            b,
            JointKind::Revolute,
            Vec3::ZERO,
            ANCHOR_B,
            Vec3::Z,
            None,
            None
        ));
        assert!(ps.set_joint_motor(
            0,
            Some(JointMotor {
                target_velocity: 2.0,
                target_position: None,
                position_gain: 0.0,
                max_torque: 100.0,
            })
        ));
        for _ in 0..240 {
            ps.step(DT);
        }
        let j = &ps.joints()[0];
        let w_rel = (ps.bodies[j.body_a as usize].angular_velocity
            - ps.bodies[j.body_b as usize].angular_velocity)
            .dot(j.axis_a);
        assert!(
            (w_rel + 2.0).abs() < 0.2,
            "относительная скорость ≈ −2 рад/с (b крутится +): {w_rel}"
        );
    }

    /// Пружина на Spherical: выведенное из q0 тело возвращается и при
    /// критическом демпфировании не раскачивается. Без гравитации:
    /// равновесие пружины — ровно q0 (с гравитацией был бы статический
    /// прогиб, смешивающий проверку).
    #[test]
    fn spring_returns_and_damps_pendulum() {
        let mut ps = PhysicsSystem::new(Vec3::ZERO);
        let a = add_anchor(&mut ps);
        // b создан повёрнутым на 60° вокруг Z — q0 фиксирует именно это
        // смещение, пружина тянет к нему (а не к нулевой ориентации).
        // Якорь b в начале координат (совпадает с якорем a).
        let rot0 = Quat::from_axis_angle(Vec3::Z, 1.047);
        let b = ps.add_body(BodySettings {
            position: rot0 * Vec3::new(ARM, 0.0, 0.0),
            rotation: rot0,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: 0,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        assert!(ps.add_joint(
            a,
            b,
            JointKind::Spherical,
            Vec3::ZERO,
            ANCHOR_B,
            Vec3::X,
            None,
            None
        ));
        assert!(ps.set_joint_spring(
            0,
            Some(JointSpring {
                frequency: 1.5,
                damping: 1.0,
                max_torque: 0.0
            })
        ));
        // Резкий поворот b на +50° относительно q0 — со сдвигом позиции
        // так, чтобы якорь остался в точке шарнира (без снапа-провала).
        let rot1 = Quat::from_axis_angle(Vec3::Z, 0.873) * rot0;
        ps.bodies[b.0 as usize].rotation = rot1;
        ps.bodies[b.0 as usize].position = rot1 * Vec3::new(ARM, 0.0, 0.0);
        let mut max_dev = 0.0f32;
        for _ in 0..360 {
            ps.step(DT);
            // Отклонение от q0 (мировой угол поворота b против a·q0).
            let j = &ps.joints()[0];
            let a_rot = ps.bodies[j.body_a as usize].rotation;
            let b_rot = ps.bodies[j.body_b as usize].rotation;
            let q_err = (a_rot * j.q0) * b_rot.inverse();
            let dev = 2.0 * q_err.xyz().length().atan2(q_err.w.abs());
            max_dev = max_dev.max(dev);
        }
        let j = &ps.joints()[0];
        let a_rot = ps.bodies[j.body_a as usize].rotation;
        let b_rot = ps.bodies[j.body_b as usize].rotation;
        let q_err = (a_rot * j.q0) * b_rot.inverse();
        let dev_final = 2.0 * q_err.xyz().length().atan2(q_err.w.abs());
        assert!(
            max_dev > 0.2,
            "пружина реально двигает тело (max отклонение {max_dev})"
        );
        assert!(
            dev_final < 0.05,
            "пружина вернула тело к q0: остаток {dev_final}"
        );
    }

    /// max_torque = 0 у мотора: кламп импульса нулевой — привод ничего
    /// не двигает (документируем семантику «0 = выключен»).
    #[test]
    fn motor_zero_max_torque_does_nothing() {
        let mut ps = PhysicsSystem::new(Vec3::ZERO);
        let a = add_anchor(&mut ps);
        let b = add_box(&mut ps, Vec3::new(ARM, 0.0, 0.0), 1.0, true);
        assert!(ps.add_joint(
            a,
            b,
            JointKind::Revolute,
            Vec3::ZERO,
            ANCHOR_B,
            Vec3::Z,
            None,
            None
        ));
        assert!(ps.set_joint_motor(
            0,
            Some(JointMotor {
                target_velocity: 5.0,
                target_position: None,
                position_gain: 0.0,
                max_torque: 0.0,
            })
        ));
        for _ in 0..60 {
            ps.step(DT);
        }
        let w = ps.bodies[b.0 as usize].angular_velocity.length();
        assert!(w < 1e-3, "мотор с max_torque=0 не крутит: |ω| = {w}");
    }

    /// Джойнт с активным мотором не даёт острову заснуть (привод двери
    /// не «замерзает» через SLEEP_STEPS шагов).
    #[test]
    fn motor_keeps_island_awake() {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        let a = add_anchor(&mut ps);
        let b = add_box(&mut ps, Vec3::new(1.0, 0.0, 0.0), 1.0, true);
        assert!(ps.add_joint(
            a,
            b,
            JointKind::Revolute,
            Vec3::ZERO,
            ANCHOR_B,
            Vec3::Z,
            None,
            None
        ));
        assert!(ps.set_joint_motor(
            0,
            Some(JointMotor {
                target_velocity: 0.0,
                target_position: None,
                position_gain: 0.0,
                max_torque: 0.0, // даже «пустой» мотор держит бодрствование
            })
        ));
        for _ in 0..(SLEEP_STEPS as usize + 60) {
            ps.step(DT);
        }
        assert!(!ps.is_sleeping(b), "тело с активным мотором не засыпает");
    }

    /// Слои коллизий (ПР3): выключенная ячейка матрицы роняет пару —
    /// manifold'ов нет и динамики в разных островах; включённая ячейка
    /// даёт контакт и общий остров. Фильтр одноточечный (оба пути
    /// narrow phase едут по одному вектору пар).
    #[test]
    fn layer_matrix_filters_pairs_and_islands() {
        let mut ps = PhysicsSystem::new(Vec3::ZERO);
        let a = add_box(&mut ps, Vec3::new(0.0, 0.0, 0.0), 0.5, true);
        let b = add_box(&mut ps, Vec3::new(0.0, 0.9, 0.0), 0.5, true);
        ps.body_mut(a).unwrap().collision_layer = 0;
        ps.body_mut(b).unwrap().collision_layer = 1;
        // Матрица: 0 ↔ 1 выключено (симметрично, как нормализует проект).
        let mut masks = [0xFFFFu16; 16];
        masks[0] &= !(1 << 1);
        masks[1] &= !(1 << 0);
        ps.set_layer_masks(masks);
        for _ in 0..4 {
            ps.step(DT);
        }
        assert!(
            ps.debug_manifolds().is_empty(),
            "пары слоёв 0/1 нет — manifold'ов нет"
        );
        let (ia, ib) = (ps.body(a).unwrap().island, ps.body(b).unwrap().island);
        assert_ne!(ia, ib, "острова раздельны: {ia} vs {ib}");
        // Включаем ячейку — контакт и общий остров. Солвер разводит
        // кубы за несколько шагов — фиксируем факт контакта на фазе.
        ps.set_layer_masks([0xFFFF; 16]);
        let (mut contacted, mut same_island) = (false, false);
        for _ in 0..4 {
            ps.step(DT);
            contacted |= !ps.debug_manifolds().is_empty();
            same_island |= ps.body(a).unwrap().island == ps.body(b).unwrap().island;
        }
        assert!(contacted, "ячейка включена — контакт есть");
        assert!(same_island, "общий остров у пары с контактом");
    }
}

#[cfg(test)]
#[cfg(test)]
mod shape_stability_tests {
    use super::super::*;
    use crate::body::BodySettings;

    fn settings(shape: Shape, pos: Vec3, motion_type: MotionType) -> BodySettings {
        BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape,
            motion_type,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: 0,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    /// Динамический цилиндр падает на статический ящичный пол и оседает.
    /// shortcut: единичный GJK-контакт (общий fallback narrow.rs) — оседание
    /// менее стабильно, чем у бокса (клиппинг граней); эскалация — парный
    /// cylinder_box по образцу capsule_box, если покой «плывёт» в сценах.
    #[test]
    fn dynamic_cylinder_settles_on_static_floor() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        sys.add_body(settings(
            Shape::Box {
                half: Vec3::new(5.0, 0.5, 5.0),
            },
            Vec3::new(0.0, -0.5, 0.0),
            MotionType::Static,
        ));
        let cyl = sys.add_body(settings(
            Shape::Cylinder {
                half_height: 0.5,
                radius: 0.5,
            },
            Vec3::new(0.0, 2.0, 0.0),
            MotionType::Dynamic,
        ));
        for _ in 0..300 {
            sys.step(1.0 / 60.0);
        }
        let b = sys.body(cyl).expect("тело живо");
        // Осел на полу: нижняя кромка ~0 (пенетрации в пол нет), не укатился.
        assert!(
            b.position.y > 0.3 && b.position.y < 0.7,
            "цилиндр осел на полу: y={}",
            b.position.y
        );
        assert!(
            b.position.x.abs() < 0.3 && b.position.z.abs() < 0.3,
            "не укатился: {:?}",
            b.position
        );
        assert!(
            b.linear_velocity.length() < 0.5,
            "успокоился: v={:?}",
            b.linear_velocity
        );
    }

    /// Конус падает базой вниз на низкую высоту и оседает.
    #[test]
    fn dynamic_cone_settles_on_static_floor() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        sys.add_body(settings(
            Shape::Box {
                half: Vec3::new(5.0, 0.5, 5.0),
            },
            Vec3::new(0.0, -0.5, 0.0),
            MotionType::Static,
        ));
        let cone = sys.add_body(settings(
            Shape::Cone {
                half_height: 0.5,
                radius: 0.5,
            },
            Vec3::new(0.0, 1.2, 0.0),
            MotionType::Dynamic,
        ));
        for _ in 0..300 {
            sys.step(1.0 / 60.0);
        }
        let b = sys.body(cone).expect("тело живо");
        // База на полу: низ ~0 (база в −hh от центра, CoM ниже геомцентра).
        assert!(
            b.position.y > 0.2 && b.position.y < 0.8,
            "конус осел на полу: y={}",
            b.position.y
        );
        assert!(
            b.position.x.abs() < 0.3 && b.position.z.abs() < 0.3,
            "не укатился: {:?}",
            b.position
        );
        assert!(
            b.linear_velocity.length() < 0.5,
            "успокоился: v={:?}",
            b.linear_velocity
        );
    }
}

#[cfg(test)]
mod sensor_tests {
    use super::super::*;
    use crate::body::BodySettings;

    fn settings(shape: Shape, pos: Vec3, motion_type: MotionType) -> BodySettings {
        BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape,
            motion_type,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: 0,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    /// Сенсор-объём: сфера проваливается насквозь, Started/Stopped fire,
    /// импульса нет (пустое ограничение — солвер не решал).
    #[test]
    fn dynamic_body_falls_through_sensor_with_events() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        // Сенсорный объём 4×4×4, центр y=0 (снизу −2, сверху 2).
        let trigger = sys.add_body(BodySettings {
            is_sensor: true,
            ..settings(
                Shape::Box {
                    half: Vec3::splat(2.0),
                },
                Vec3::new(0.0, 0.0, 0.0),
                MotionType::Static,
            )
        });
        let ball = sys.add_body(settings(
            Shape::Sphere { radius: 0.5 },
            Vec3::new(0.0, 6.0, 0.0),
            MotionType::Dynamic,
        ));
        let mut saw_start = false;
        let mut start_impulse = 0.0f32;
        let mut saw_stop = false;
        let mut fell_through = false;
        for step in 0..600 {
            let events = sys.step(1.0 / 60.0);
            for e in events {
                if e.body_a == trigger.0 || e.body_b == trigger.0 {
                    match e.kind {
                        ContactEventKind::Started => {
                            saw_start = true;
                            start_impulse = e.impulse;
                        }
                        ContactEventKind::Stopped => saw_stop = true,
                    }
                }
            }
            let y = sys.body(ball).expect("тело живо").position.y;
            if step > 60 && y < -3.0 {
                fell_through = true;
                break;
            }
        }
        assert!(saw_start, "Started сенсора fire");
        assert!(saw_stop, "Stopped сенсора fire");
        assert!(
            start_impulse.abs() < 1e-6,
            "импульс сенсора 0: {start_impulse}"
        );
        assert!(fell_through, "сфера провалилась сквозь триггер");
    }

    /// Сенсор-сенсор: пары не строятся — событий нет.
    #[test]
    fn sensor_sensor_pair_is_silent() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        let sensorize = |s: BodySettings| BodySettings {
            is_sensor: true,
            ..s
        };
        sys.add_body(sensorize(settings(
            Shape::Box {
                half: Vec3::splat(2.0),
            },
            Vec3::ZERO,
            MotionType::Static,
        )));
        // Kinematic-сенсор опускается внутрь статического.
        sys.add_body(sensorize(settings(
            Shape::Box {
                half: Vec3::splat(0.5),
            },
            Vec3::new(0.0, 3.0, 0.0),
            MotionType::Kinematic,
        )));
        let mut any_event = false;
        for _ in 0..120 {
            let events = sys.step(1.0 / 60.0);
            if !events.is_empty() {
                any_event = true;
            }
        }
        assert!(!any_event, "сенсор-сенсор молчит");
    }

    /// Лучи не видят сенсоры.
    #[test]
    fn cast_ray_ignores_sensors() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        sys.add_body(BodySettings {
            is_sensor: true,
            ..settings(
                Shape::Box {
                    half: Vec3::splat(2.0),
                },
                Vec3::ZERO,
                MotionType::Static,
            )
        });
        // Луч горизонтально через центр сенсора — промах.
        let hit = sys.cast_ray(Vec3::new(-5.0, 0.0, 0.0), Vec3::X, 100.0, None, 0xFFFF);
        assert!(hit.is_none(), "сенсор прозрачен для луча");
        // Контроль: твёрдый бокс на том же месте бьётся.
        sys.add_body(settings(
            Shape::Box {
                half: Vec3::splat(2.0),
            },
            Vec3::new(0.0, 10.0, 0.0),
            MotionType::Static,
        ));
        let hit = sys.cast_ray(Vec3::new(-5.0, 10.0, 0.0), Vec3::X, 100.0, None, 0xFFFF);
        assert!(hit.is_some(), "твёрдое тело бьётся лучом");
    }

    /// Сенсор не будит спящее тело: спящая сфера внутри триггер-объёма
    /// остаётся спящей (манифолд есть, пробуждения нет).
    #[test]
    fn sensor_does_not_wake_sleeping_body() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        let floor = sys.add_body(settings(
            Shape::Box {
                half: Vec3::new(5.0, 0.5, 5.0),
            },
            Vec3::new(0.0, -0.5, 0.0),
            MotionType::Static,
        ));
        let ball = sys.add_body(settings(
            Shape::Sphere { radius: 0.5 },
            Vec3::new(0.0, 2.0, 0.0),
            MotionType::Dynamic,
        ));
        // Осыпание и засыпание на полу.
        for _ in 0..600 {
            sys.step(1.0 / 60.0);
        }
        assert!(
            sys.body(ball).expect("тело живо").sleeping,
            "сфера уснула на полу"
        );
        // Сенсор накрывает спящую сферу сверху.
        let trigger = sys.add_body(BodySettings {
            is_sensor: true,
            ..settings(
                Shape::Box {
                    half: Vec3::splat(2.0),
                },
                Vec3::new(0.0, 3.0, 0.0),
                MotionType::Static,
            )
        });
        let _ = floor;
        for _ in 0..60 {
            sys.step(1.0 / 60.0);
            assert!(
                sys.body(ball).expect("тело живо").sleeping,
                "сенсор не будит спящую сферу"
            );
        }
        let _ = trigger;
    }
}

mod v2_capsule_manifold_tests {
    use super::super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    const DT: f32 = 1.0 / 60.0;
    const R: f32 = 0.2;
    const HH: f32 = 0.3;

    fn floor() -> BodySettings {
        BodySettings {
            position: Vec3::new(0.0, -0.1, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(10.0, 0.1, 10.0),
            },
            motion_type: MotionType::Static,
            friction: 0.6,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    /// Лежачая капсула (ось — X или Z через `rot`), динамическая.
    fn cap(pos: Vec3, rot: Quat, uid: u64) -> BodySettings {
        BodySettings {
            position: pos,
            rotation: rot,
            shape: Shape::Capsule {
                half_height: HH,
                radius: R,
            },
            motion_type: MotionType::Dynamic,
            friction: 0.6,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: uid,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    /// Нижняя точка капсулы (центр минус полувысота вдоль оси и радиус).
    fn bottom(body: &crate::body::Body) -> f32 {
        let axis = body.rotation * Vec3::Y;
        body.position.y - (HH * axis.y.abs() + R)
    }

    /// Пирамида из лежачих капсул 3-2-1 (слои перпендикулярны, как брёвна
    /// в шалаше; геометрия без начальных пересечений, зазоры ~3 см).
    /// Возвращает (система, id тел в слоях 0..2).
    fn pyramid(reverse: bool) -> (PhysicsSystem, Vec<BodyId>) {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        sys.add_body(floor());
        let x90 = Quat::from_rotation_x(90.0f32.to_radians());
        let z90 = Quat::from_rotation_z(90.0f32.to_radians());
        // Слой 0: оси X, ряд по Z (шаг 0.42 > 2r=0.4).
        let layer0: Vec<BodySettings> = [-0.42f32, 0.0, 0.42]
            .iter()
            .enumerate()
            .map(|(i, &z)| cap(Vec3::new(0.0, R, z), z90, 100 + i as u64))
            .collect();
        // Слой 1: оси Z, в впадинах слоя 0 (y — касание торцевых дуг:
        // dy² + 0.12² = 0.4² ⇒ dy ≈ 0.3816, +зазор).
        let layer1: Vec<BodySettings> = [-0.42f32, 0.42]
            .iter()
            .enumerate()
            .map(|(i, &x)| cap(Vec3::new(x, 0.595, 0.0), x90, 200 + i as u64))
            .collect();
        // Слой 2: ось X, в стыке слоя 1.
        let layer2 = cap(Vec3::new(0.0, 0.98, 0.0), z90, 300);
        let mut ids = Vec::new();
        if reverse {
            for s in [vec![layer2], layer1, layer0] {
                for s in s {
                    ids.push(sys.add_body(s));
                }
            }
        } else {
            for s in layer0 {
                ids.push(sys.add_body(s));
            }
            for s in layer1 {
                ids.push(sys.add_body(s));
            }
            ids.push(sys.add_body(layer2));
        }
        (sys, ids)
    }

    /// Репро находки В2-12: капсулы пирамиды на полу клинит сквозь пол
    /// (точечные контакты капсул при опрокидывании давят вглубь).
    /// Пирамида из гладких капсул физически рассыпается (бревно на
    /// выпуклом стыке законно катится, спин вокруг оси трением не
    /// гасится — контактная точка неподвижна), поэтому критерий —
    /// не «стоит», а «не тоннелирует»: пик проникновения ограничен
    /// глубиной, из которой позиционный проход вытаскивает за 1–2
    /// шага. До фиксов пик был −0.25 и капсулы уходили глубже
    /// (клин точечного контакта); ротационные спекулятивные контакты
    /// (В2-13) срезали ударные скорости дуг 2.7 → 1.3 м/с.
    #[test]
    fn capsule_pyramid_does_not_tunnel() {
        for reverse in [false, true] {
            let (mut sys, ids) = pyramid(reverse);
            let mut min_bottom = f32::MAX;
            for _ in 0..600 {
                sys.step(DT);
                for &id in &ids {
                    let b = sys.body(id).expect("тело живо");
                    min_bottom = min_bottom.min(bottom(b));
                }
            }
            assert!(
                min_bottom > -0.16,
                "пирамида капсул тоннелирует сквозь пол (reverse={reverse}): min_bottom={min_bottom}"
            );
        }
    }

    /// Базовый инвариант капсульных контактов (В2-13): один ярус
    /// лежачих капсул ложится на пол и НЕ проникает глубже slop —
    /// многоточечный контакт капсула-бокс держит вес без клина.
    #[test]
    fn capsule_row_settles_on_floor() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        sys.add_body(floor());
        let z90 = Quat::from_rotation_z(90.0f32.to_radians());
        let mut ids = Vec::new();
        for (i, &z) in [-0.42f32, 0.0, 0.42].iter().enumerate() {
            ids.push(sys.add_body(cap(Vec3::new(0.0, R + 0.01, z), z90, 100 + i as u64)));
        }
        let mut min_bottom = f32::MAX;
        for _ in 0..600 {
            sys.step(DT);
            for &id in &ids {
                let b = sys.body(id).expect("тело живо");
                min_bottom = min_bottom.min(bottom(b));
            }
        }
        assert!(
            min_bottom > -0.03,
            "ряд капсул провалился сквозь пол: min_bottom={min_bottom}"
        );
    }
}

mod v2_capsule_diag {
    use super::super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    const DT: f32 = 1.0 / 60.0;

    /// Отладчик пирамиды капсул (В2-13): первые шаги с проникновением
    /// глубже 1 см — какая капсула, вертикальная скорость, спин.
    /// Запуск: --ignored --nocapture.
    #[test]
    #[ignore]
    fn debug_capsule_pyramid_sink() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        sys.add_body(BodySettings {
            position: Vec3::new(0.0, -0.1, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::new(10.0, 0.1, 10.0),
            },
            motion_type: MotionType::Static,
            friction: 0.6,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        let r = 0.2f32;
        let hh = 0.3f32;
        let x90 = Quat::from_rotation_x(90.0f32.to_radians());
        let z90 = Quat::from_rotation_z(90.0f32.to_radians());
        let mut caps = Vec::new();
        for (i, &z) in [-0.42f32, 0.0, 0.42].iter().enumerate() {
            caps.push(sys.add_body(BodySettings {
                position: Vec3::new(0.0, r, z),
                rotation: z90,
                shape: Shape::Capsule {
                    half_height: hh,
                    radius: r,
                },
                motion_type: MotionType::Dynamic,
                friction: 0.6,
                restitution: 0.0,
                mass_override: Some(1.0),
                user_id: 100 + i as u64,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            }));
        }
        for (i, &x) in [-0.42f32, 0.42].iter().enumerate() {
            caps.push(sys.add_body(BodySettings {
                position: Vec3::new(x, 0.595, 0.0),
                rotation: x90,
                shape: Shape::Capsule {
                    half_height: hh,
                    radius: r,
                },
                motion_type: MotionType::Dynamic,
                friction: 0.6,
                restitution: 0.0,
                mass_override: Some(1.0),
                user_id: 200 + i as u64,
                collision_layer: 0,
                layer_mask: 0xFFFF,
                is_sensor: false,
            }));
        }
        caps.push(sys.add_body(BodySettings {
            position: Vec3::new(0.0, 0.98, 0.0),
            rotation: z90,
            shape: Shape::Capsule {
                half_height: hh,
                radius: r,
            },
            motion_type: MotionType::Dynamic,
            friction: 0.6,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: 300,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }));
        let bottom = |b: &crate::body::Body| {
            let axis = b.rotation * Vec3::Y;
            b.position.y - (hh * axis.y.abs() + r)
        };
        let mut logged = 0;
        for step in 0..600 {
            sys.step(DT);
            let mut worst = (f32::MAX, usize::MAX);
            for (i, &id) in caps.iter().enumerate() {
                let b = sys.body(id).unwrap();
                let bt = bottom(b);
                if bt < worst.0 {
                    worst = (bt, i);
                }
            }
            if worst.0 < -0.01 && logged < 40 {
                let b = sys.body(caps[worst.1]).unwrap();
                println!(
                    "step {:3} cap#{} bottom={:+.4} y={:+.4} vy={:+.3} wz={:+.2}",
                    step, worst.1, worst.0, b.position.y, b.linear_velocity.y, b.angular_velocity.z
                );
                logged += 1;
            }
        }
    }
}

mod v2_overlap_tests {
    use super::super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;

    fn bx(pos: Vec3, uid: u64) -> BodySettings {
        BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.5),
            },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: uid,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    /// Локализация регрессии jolt_layer_masks (В2-13): два dynamic
    /// бокса стартуют пересечёнными на 0.1, гравитация ноль — manifold
    /// и Started должны появиться с первого шага.
    #[test]
    fn overlapping_boxes_make_contact_zero_gravity() {
        let mut sys = PhysicsSystem::new(Vec3::ZERO);
        sys.add_body(bx(Vec3::new(0.0, 0.0, 0.0), 1));
        let mut upper = bx(Vec3::new(0.0, 0.9, 0.0), 2);
        upper.collision_layer = 1;
        sys.add_body(upper);
        // Сценарий адаптерного теста: ячейка слоёв выключена, потом
        // включена. Тела в слоях 0 и 1.
        let mut masks = [0xFFFFu16; 16];
        masks[0] &= !(1 << 1);
        masks[1] &= !(1 << 0);
        sys.set_layer_masks(masks);
        let _ = sys.take_pending_events();
        for k in 0..4 {
            sys.step(1.0 / 60.0);
            eprintln!(
                "DBG step {k}: ev={:?} mf={:?}",
                sys.take_pending_events(),
                sys.debug_manifolds()
                    .iter()
                    .map(|m| (m.body_a, m.body_b))
                    .collect::<Vec<_>>()
            );
        }
        sys.set_layer_masks([0xFFFF; 16]);
        let mut got = vec![];
        for i in 0..4 {
            sys.step(1.0 / 60.0);
            if i == 0 {
                eprintln!(
                    "DBG manifolds: {:?}",
                    sys.debug_manifolds()
                        .iter()
                        .map(|m| (m.body_a, m.body_b, m.points.len(), m.is_sensor, m.retained))
                        .collect::<Vec<_>>()
                );
            }
            got.extend(sys.take_pending_events());
        }
        assert!(
            !got.is_empty(),
            "Started за 4 шага после включения: {got:?}"
        );
    }
}

mod v2_slider_distance_tests {
    use super::super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;
    use crate::solver::JointKind as CoreJoint;

    const DT: f32 = 1.0 / 60.0;

    fn body(shape: Shape, pos: Vec3, mt: MotionType, uid: u64) -> BodySettings {
        BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape,
            motion_type: mt,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: uid,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        }
    }

    /// Slider (В2-14): ящик на вертикальном рельсе со свободой вдоль
    /// Y и лимитами хода [−0.5, 0.0] относительно якоря статики в
    /// (0,3,0). Гравитация тянет вниз — упор в нижний лимит; поперёк
    /// (x/z) джойнт держит жёстко.
    #[test]
    fn slider_holds_box_on_vertical_rail() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        // Геометрия БЕЗ пересечения с якорем (half 0.1 у статика,
        // старт ящика ниже его нижней грани) — иначе контакт держит
        // ящик, а не лимит джойнта (ловушка первой версии теста).
        let a = sys.add_body(body(
            Shape::Box {
                half: Vec3::splat(0.1),
            },
            Vec3::new(0.0, 3.5, 0.0),
            MotionType::Static,
            1,
        ));
        let b = sys.add_body(body(
            Shape::Box {
                half: Vec3::splat(0.5),
            },
            Vec3::new(0.0, 2.85, 0.0),
            MotionType::Dynamic,
            2,
        ));
        assert!(sys.add_joint(
            a,
            b,
            CoreJoint::Slider,
            Vec3::ZERO,
            Vec3::ZERO,
            Vec3::Y,
            Some((-1.0, 0.0)),
            None
        ));
        let mut min_y = f32::MAX;
        let mut max_off_axis = 0.0f32;
        for _ in 0..300 {
            sys.step(DT);
            let bb = sys.body(b).unwrap();
            min_y = min_y.min(bb.position.y);
            max_off_axis = max_off_axis
                .max(bb.position.x.abs())
                .max(bb.position.z.abs());
        }
        let bb = sys.body(b).unwrap();
        // Упёрся в нижний лимит: ход = y − 3.5 ≈ −1.0.
        assert!(
            (bb.position.y - 2.5).abs() < 0.06,
            "ход ограничен −1.0: y={}",
            bb.position.y
        );
        assert!(min_y > 2.35, "не провалился сквозь лимит: {min_y}");
        assert!(
            max_off_axis < 0.02,
            "поперёк оси держит: max_off_axis={max_off_axis}"
        );
    }

    /// Свободный slider (без лимитов): ящик падает вдоль оси, не
    /// сносясь поперёк (рельс без трения поперёчного нет — держит
    /// только джойнт).
    #[test]
    fn slider_free_fall_along_axis_no_drift() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        let a = sys.add_body(body(
            Shape::Box {
                half: Vec3::splat(0.1),
            },
            Vec3::new(0.0, 3.0, 0.0),
            MotionType::Static,
            1,
        ));
        let b = sys.add_body(body(
            Shape::Box {
                half: Vec3::splat(0.5),
            },
            Vec3::new(0.0, 3.0, 0.0),
            MotionType::Dynamic,
            2,
        ));
        assert!(sys.add_joint(
            a,
            b,
            CoreJoint::Slider,
            Vec3::ZERO,
            Vec3::ZERO,
            Vec3::Y,
            None,
            None
        ));
        let mut max_off_axis = 0.0f32;
        for _ in 0..120 {
            sys.step(DT);
            let bb = sys.body(b).unwrap();
            max_off_axis = max_off_axis
                .max(bb.position.x.abs())
                .max(bb.position.z.abs());
        }
        let bb = sys.body(b).unwrap();
        assert!(bb.position.y < 1.5, "падает вдоль оси: y={}", bb.position.y);
        assert!(
            max_off_axis < 0.02,
            "поперёчного сноса нет: max_off_axis={max_off_axis}"
        );
    }

    /// Distance (В2-14): маятник — груз на жёсткой дистанции 1 м от
    /// статического якоря (min=max=0 → d0 из позы создания). Толчок
    /// вниз — качается; расстояние держится.
    #[test]
    fn distance_pendulum_holds_length() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        let a = sys.add_body(body(
            Shape::Box {
                half: Vec3::splat(0.1),
            },
            Vec3::new(0.0, 3.0, 0.0),
            MotionType::Static,
            1,
        ));
        let b = sys.add_body(body(
            Shape::Sphere { radius: 0.2 },
            Vec3::new(1.0, 3.0, 0.0),
            MotionType::Dynamic,
            2,
        ));
        assert!(sys.add_joint(
            a,
            b,
            CoreJoint::Distance,
            Vec3::ZERO,
            Vec3::ZERO,
            Vec3::X,
            None,
            None
        ));
        sys.body_mut(b).unwrap().linear_velocity = Vec3::new(0.0, -1.0, 0.0);
        let mut max_dev = 0.0f32;
        let mut min_y = f32::MAX;
        for _ in 0..300 {
            sys.step(DT);
            let (ba, bb) = (sys.body(a).unwrap(), sys.body(b).unwrap());
            let d = (bb.position - ba.position).length();
            max_dev = max_dev.max((d - 1.0).abs());
            min_y = min_y.min(bb.position.y);
        }
        assert!(max_dev < 0.02, "дистанция 1 м держится: max_dev={max_dev}");
        assert!(min_y > 1.5, "груз не провалился: min_y={min_y}");
    }

    /// Distance с пределами [0.5, 1.5]: толчок от центра — расстояние
    /// клампится на 1.5, не улетая.
    #[test]
    fn distance_limits_clamp() {
        let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        let a = sys.add_body(body(
            Shape::Box {
                half: Vec3::splat(0.1),
            },
            Vec3::new(0.0, 3.0, 0.0),
            MotionType::Static,
            1,
        ));
        let b = sys.add_body(body(
            Shape::Sphere { radius: 0.2 },
            Vec3::new(1.0, 3.0, 0.0),
            MotionType::Dynamic,
            2,
        ));
        assert!(sys.add_joint(
            a,
            b,
            CoreJoint::Distance,
            Vec3::ZERO,
            Vec3::ZERO,
            Vec3::X,
            Some((0.5, 1.5)),
            None
        ));
        sys.body_mut(b).unwrap().linear_velocity = Vec3::new(2.0, 0.5, 0.0);
        let mut max_d = 0.0f32;
        let mut min_d = f32::MAX;
        for _ in 0..180 {
            sys.step(DT);
            let (ba, bb) = (sys.body(a).unwrap(), sys.body(b).unwrap());
            let d = (bb.position - ba.position).length();
            max_d = max_d.max(d);
            min_d = min_d.min(d);
        }
        assert!(max_d < 1.56, "верхний предел 1.5: max_d={max_d}");
        assert!(min_d > 0.44, "нижний предел 0.5: min_d={min_d}");
    }
}

mod v2_slider_debug {
    use super::super::*;
    use crate::body::BodySettings;
    use crate::shapes::Shape;
    use crate::solver::JointKind as CoreJoint;

    /// Отладчик distance-джойнта (В2-14): орбита/маятник с выводом
    /// позиции, скорости, d и накопителя. Флаги: JOLT_NO_G=1 (без
    /// гравитации), JOLT_V0=<скорость>. Ограничение канала: линейный
    /// constraint вдоль вращающейся нормали с warm starting накачивает
    /// энергию при экстремальных центростремительных ускорениях
    /// (v²/r ≳ 16 м/с² на длине 1 м) — для маятников/подвесов
    /// (умеренные скорости) стабилен, регрессия покрыта
    /// distance_pendulum_holds_length.
    #[test]
    #[ignore]
    fn debug_distance_blowup() {
        let g = if std::env::var("JOLT_NO_G").is_ok() {
            Vec3::ZERO
        } else {
            Vec3::new(0.0, -9.81, 0.0)
        };
        let mut sys = PhysicsSystem::new(g);
        let a = sys.add_body(BodySettings {
            position: Vec3::new(0.0, 3.0, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Box {
                half: Vec3::splat(0.1),
            },
            motion_type: MotionType::Static,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        let b = sys.add_body(BodySettings {
            position: Vec3::new(1.0, 3.0, 0.0),
            rotation: Quat::IDENTITY,
            shape: Shape::Sphere { radius: 0.2 },
            motion_type: MotionType::Dynamic,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: 2,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        });
        assert!(sys.add_joint(
            a,
            b,
            CoreJoint::Distance,
            Vec3::ZERO,
            Vec3::ZERO,
            Vec3::X,
            None,
            None
        ));
        let v0 = std::env::var("JOLT_V0")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(1.0);
        sys.body_mut(b).unwrap().linear_velocity = if g == Vec3::ZERO {
            Vec3::new(0.0, v0, 0.0)
        } else {
            Vec3::new(0.0, -1.0, 0.0)
        };
        for step in 0..300 {
            sys.step(1.0 / 60.0);
            let bb = sys.body(b).unwrap();
            let d = (bb.position - sys.body(a).unwrap().position).length();
            if step % 50 == 0 {
                println!(
                    "step {:3} pos=({:+.4},{:+.4}) v=({:+.3},{:+.3}) d={:.6} acc0={:+.4}",
                    step,
                    bb.position.x,
                    bb.position.y,
                    bb.linear_velocity.x,
                    bb.linear_velocity.y,
                    d,
                    sys.joints()[0].acc[0]
                );
            }
        }
    }
}

/// (θ_twist, θ_swing) джойнта относительно q0 (та же декомпозиция, что
/// в солвере).
fn swing_twist_thetas(sys: &PhysicsSystem, joint: usize) -> (f32, f32) {
    let j = &sys.joints()[joint];
    let a = sys.body(crate::BodyId(j.body_a)).unwrap();
    let b = sys.body(crate::BodyId(j.body_b)).unwrap();
    let q_delta = (a.rotation.inverse() * b.rotation) * j.q0.inverse();
    let (t, s, _) = crate::solver::swing_twist_decompose(q_delta, j.axis_a);
    (t, s)
}

/// Якорь джойнта в локале тела (как ragdoll::build).
fn anchor_in(sys: &PhysicsSystem, body: crate::BodyId, at: Vec3) -> Vec3 {
    let b = sys.body(body).unwrap();
    b.rotation.inverse() * (at - b.position)
}

/// Сцена для swing-twist тестов: статичный якорь и горизонтальное
/// «плечо»-капсула вдоль X (twist-ось — вдоль плеча); гравитация крутит
/// вниз вокруг Z — это swing. Возвращает (sys, anchor, bob).
fn swing_twist_pendulum(
    swing: Option<f32>,
    twist: Option<(f32, f32)>,
) -> (PhysicsSystem, crate::BodyId, crate::BodyId) {
    use crate::body::{BodySettings, MotionType};
    use crate::shapes::Shape;
    let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
    let anchor = sys.add_body(BodySettings {
        position: Vec3::new(0.0, 3.0, 0.0),
        rotation: Quat::IDENTITY,
        shape: Shape::Box {
            half: Vec3::new(0.3, 0.05, 0.3),
        },
        motion_type: MotionType::Static,
        friction: 0.5,
        restitution: 0.0,
        mass_override: None,
        user_id: 1,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
    // Капсула-плечо: локальная ось Y повёрнута вдоль X, спан x 0.35..0.95.
    let bob = sys.add_body(BodySettings {
        position: Vec3::new(0.65, 3.0, 0.0),
        rotation: Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
        shape: Shape::Capsule {
            half_height: 0.3,
            radius: 0.1,
        },
        motion_type: MotionType::Dynamic,
        friction: 0.5,
        restitution: 0.0,
        mass_override: Some(1.0),
        user_id: 2,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
    let at = Vec3::new(0.35, 3.0, 0.0);
    assert!(sys.add_joint(
        anchor,
        bob,
        crate::solver::JointKind::SwingTwist,
        anchor_in(&sys, anchor, at),
        anchor_in(&sys, bob, at),
        Vec3::X,
        twist,
        swing,
    ));
    (sys, anchor, bob)
}

/// Разложение swing-twist: чистый twist вокруг оси даёт θ_swing ≈ 0,
/// чистый swing ⊥ оси — θ_twist ≈ 0, произведение q_swing·q_twist
/// восстанавливает исходный кватернион.
#[test]
fn swing_twist_decompose_splits_axes() {
    use crate::solver::swing_twist_decompose;
    let axis = Vec3::Y;
    let q_twist = Quat::from_axis_angle(axis, 0.6);
    let (t, s, _) = swing_twist_decompose(q_twist, axis);
    assert!((t - 0.6).abs() < 1e-4, "twist вокруг оси: {t}");
    assert!(s.abs() < 1e-4, "swing чистого twist ≈ 0: {s}");
    let q_swing = Quat::from_axis_angle(Vec3::X, -0.5);
    let (t, s, _) = swing_twist_decompose(q_swing, axis);
    assert!(t.abs() < 1e-4, "twist чистого swing ≈ 0: {t}");
    assert!((s - 0.5).abs() < 1e-4, "swing ⊥ оси: {s}");
    let q = q_swing * q_twist;
    let (t, s, sa) = swing_twist_decompose(q, axis);
    let rebuilt = Quat::from_axis_angle(sa, s) * Quat::from_axis_angle(axis, t);
    let err = 1.0 - rebuilt.dot(q).abs();
    assert!(err < 1e-5, "q_swing·q_twist восстанавливает q: {err}");
    // Нулевая ротация — нулевые углы, вырожденная ось не NaN.
    let (t, s, sa) = swing_twist_decompose(Quat::IDENTITY, axis);
    assert_eq!((t, s), (0.0, 0.0));
    assert!(sa.is_finite());
}

/// Swing-конус держит падающее плечо: гравитация крутит капсулу вниз
/// (swing вокруг Z), конус 0.3 рад останавливает падение у границы.
#[test]
fn swing_twist_swing_limit_stops_fall() {
    let (mut sys, _anchor, bob) = swing_twist_pendulum(Some(0.3), None);
    let mut max_s = 0.0f32;
    for _ in 0..400 {
        sys.step(1.0 / 60.0);
        let (_, s) = swing_twist_thetas(&sys, 0);
        assert!(s.is_finite() && s >= 0.0, "swing конечен: {s}");
        max_s = max_s.max(s);
        let b = sys.body(bob).unwrap();
        assert!(b.linear_velocity.is_finite() && b.angular_velocity.is_finite());
    }
    assert!(
        max_s < 0.38,
        "конус держит падение: max swing={max_s} против границы 0.3"
    );
    let (_, s) = swing_twist_thetas(&sys, 0);
    assert!(
        s > 0.1,
        "плечо реально упало и лежит на лимите (а не висит в покое): {s}"
    );
}

/// Лимиты не дёргаются внутри конуса: широкий конус 1.2 рад — плечо
/// свободно проваливается на >0.6 (за границу узкого теста выше).
#[test]
fn swing_twist_free_inside_wide_cone() {
    let (mut sys, _anchor, _bob) = swing_twist_pendulum(Some(1.2), None);
    let mut max_s = 0.0f32;
    for _ in 0..400 {
        sys.step(1.0 / 60.0);
        let (_, s) = swing_twist_thetas(&sys, 0);
        max_s = max_s.max(s);
    }
    assert!(
        max_s > 0.6,
        "внутри конуса свободно: max swing={max_s} (предел 1.2)"
    );
    assert!(max_s < 1.35, "без взрыва за конусом: {max_s}");
}

/// Twist-диапазон держит скручивание: висящая под якорем капсула
/// получает начальную угловую скорость вокруг своей оси (= twist-ось
/// кости), разгоняется и упирается в лимит ±0.3 (swing при этом тоже
/// ограничен — качается мало, сцена не кувыркается).
#[test]
fn swing_twist_twist_limit_holds_impulse() {
    use crate::body::{BodySettings, MotionType};
    use crate::shapes::Shape;
    let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
    let anchor = sys.add_body(BodySettings {
        position: Vec3::new(0.0, 3.0, 0.0),
        rotation: Quat::IDENTITY,
        shape: Shape::Box {
            half: Vec3::new(0.3, 0.05, 0.3),
        },
        motion_type: MotionType::Static,
        friction: 0.5,
        restitution: 0.0,
        mass_override: None,
        user_id: 1,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
    // Висящая капсула: сустав на её верхнем торце, покой = q0.
    let bob = sys.add_body(BodySettings {
        position: Vec3::new(0.0, 2.53, 0.0),
        rotation: Quat::IDENTITY,
        shape: Shape::Capsule {
            half_height: 0.3,
            radius: 0.1,
        },
        motion_type: MotionType::Dynamic,
        friction: 0.5,
        restitution: 0.0,
        mass_override: Some(1.0),
        user_id: 2,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
    assert!(sys.add_joint(
        anchor,
        bob,
        crate::solver::JointKind::SwingTwist,
        Vec3::new(0.0, -0.1, 0.0),
        Vec3::new(0.0, 0.37, 0.0),
        Vec3::Y,
        Some((-0.3, 0.3)),
        Some(1.0),
    ));
    sys.body_mut(bob).unwrap().angular_velocity = Vec3::new(0.0, 2.0, 0.0);
    let mut max_t = 0.0f32;
    for _ in 0..400 {
        sys.step(1.0 / 60.0);
        let (t, _s) = swing_twist_thetas(&sys, 0);
        assert!(t.is_finite(), "twist конечен: {t}");
        max_t = max_t.max(t.abs());
    }
    assert!(
        max_t < 0.38,
        "twist-диапазон держит: |θ|max={max_t} против границы 0.3"
    );
    let (t, _s) = swing_twist_thetas(&sys, 0);
    assert!(t.abs() > 0.05, "скручивание реально происходило: {t}");
}

/// Связка капсул с swing-twist-лимитами на всех суставах (модель
/// рэгдолла). Как и у revolute-цепочки: инвариант — отсутствие взрывного
/// роста и удержание углов в пределах лимита с допуском на импульсный
/// перелёт границы.
#[test]
fn swing_twist_ragdoll_chain_is_stable() {
    use crate::body::{BodySettings, MotionType};
    use crate::shapes::Shape;
    const DT: f32 = 1.0 / 60.0;
    let mut sys = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
    let cap = |sys: &mut PhysicsSystem, r: f32, hh: f32, pos: Vec3, uid: u64| {
        sys.add_body(BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape: Shape::Capsule {
                half_height: hh,
                radius: r,
            },
            motion_type: MotionType::Dynamic,
            friction: 0.6,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: uid,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        })
    };
    // SwingTwist: ось — вдоль кости (мир==локаль у identity-поз), лимиты
    // как у ragdoll::limits_for_bone (голень жёстче бедра).
    let jn = |sys: &mut PhysicsSystem,
              a: crate::BodyId,
              b: crate::BodyId,
              at: Vec3,
              swing: f32,
              twist: f32| {
        assert!(sys.add_joint(
            a,
            b,
            crate::solver::JointKind::SwingTwist,
            at - sys.body(a).unwrap().position,
            at - sys.body(b).unwrap().position,
            Vec3::Y,
            Some((-twist, twist)),
            Some(swing),
        ));
    };
    let anchor = sys.add_body(BodySettings {
        position: Vec3::new(0.0, 3.9, 0.0),
        rotation: Quat::IDENTITY,
        shape: Shape::Box {
            half: Vec3::new(0.3, 0.05, 0.3),
        },
        motion_type: MotionType::Static,
        friction: 0.5,
        restitution: 0.0,
        mass_override: None,
        user_id: 9,
        collision_layer: 0,
        layer_mask: 0xFFFF,
        is_sensor: false,
    });
    let torso = cap(&mut sys, 0.16, 0.33, Vec3::new(0.0, 3.0, 0.0), 10);
    let head = cap(&mut sys, 0.12, 0.02, Vec3::new(0.0, 3.63, 0.0), 11);
    assert!(sys.add_joint(
        anchor,
        torso,
        crate::solver::JointKind::Fixed,
        Vec3::new(0.0, -0.05, 0.0),
        Vec3::new(0.0, 0.87, 0.0),
        Vec3::Z,
        None,
        None,
    ));
    jn(&mut sys, torso, head, Vec3::new(0.0, 3.54, 0.0), 0.4, 0.3);
    let mut limits: Vec<(usize, f32, f32)> = vec![(1, 0.4, 0.3)];
    for sx in [-1.0f32, 1.0] {
        let arm = cap(&mut sys, 0.05, 0.13, Vec3::new(sx * 0.21, 3.19, 0.0), 12);
        let fore = cap(&mut sys, 0.045, 0.14, Vec3::new(sx * 0.21, 2.92, 0.0), 13);
        let thigh = cap(&mut sys, 0.07, 0.17, Vec3::new(sx * 0.23, 2.55, 0.0), 14);
        let shin = cap(&mut sys, 0.055, 0.16, Vec3::new(sx * 0.23, 2.22, 0.0), 15);
        jn(
            &mut sys,
            torso,
            arm,
            Vec3::new(sx * 0.16, 3.32, 0.0),
            1.0,
            0.6,
        );
        let ji = sys.joint_count() - 1;
        jn(
            &mut sys,
            arm,
            fore,
            Vec3::new(sx * 0.21, 3.06, 0.0),
            1.0,
            0.6,
        );
        jn(
            &mut sys,
            torso,
            thigh,
            Vec3::new(sx * 0.16, 2.72, 0.0),
            0.9,
            0.4,
        );
        jn(
            &mut sys,
            thigh,
            shin,
            Vec3::new(sx * 0.23, 2.38, 0.0),
            0.8,
            0.2,
        );
        limits.push((ji, 1.0, 0.6));
        limits.push((ji + 1, 1.0, 0.6));
        limits.push((ji + 2, 0.9, 0.4));
        limits.push((ji + 3, 0.8, 0.2));
    }
    let mut peak = 0.0f32;
    for step in 0..600 {
        sys.step(DT);
        for i in 0..sys.body_count() as u32 {
            let b = sys.body(crate::BodyId(i)).unwrap();
            assert!(b.position.is_finite(), "поза конечна (тело {i})");
            assert!(
                b.position.y > 1.5 && b.position.y < 4.5,
                "тело не покидает мир: y={}",
                b.position.y
            );
            assert!(b.linear_velocity.is_finite() && b.angular_velocity.is_finite());
            peak = peak.max(b.linear_velocity.length().max(b.angular_velocity.length()));
        }
        // Углы в пределах лимита + допуск на импульсный перелёт границы.
        if step > 60 {
            for &(ji, smax, tmax) in &limits {
                let (t, s) = swing_twist_thetas(&sys, ji);
                assert!(
                    s <= smax + 0.25,
                    "joint {ji}: swing {s} в пределах {smax}+tol (шаг {step})"
                );
                assert!(
                    t.abs() <= tmax + 0.25,
                    "joint {ji}: twist {t} в пределах ±{tmax}+tol (шаг {step})"
                );
            }
        }
    }
    assert!(
        peak < 100.0,
        "пики скоростей ограничены: {peak} (взрыв ~1e18)"
    );
}
