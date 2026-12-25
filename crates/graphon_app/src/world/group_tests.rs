//! Тесты этапа «Отряды и восприятие» на уровне мира: жизнеспособность
//! цели, очистка групповых ссылок при удалении и TTL-заявки слотов.

use super::World;
use crate::behavior_graph::BgValue;
use crate::scene::SceneData;
use glam::Vec3;
use graphon_behavior::{BgHost, BgSlotClaim};

fn demo_world() -> World {
    World::from_scene(&SceneData::demo())
}

#[test]
fn entity_targetable_requires_alive_and_enabled() {
    let mut w = demo_world();
    let id = w.instances[0].id;
    assert!(w.entity_targetable(id), "живая включённая сущность — цель");
    w.instances[0].enabled = false;
    assert!(!w.entity_targetable(id), "выключенная — не цель");
    assert!(
        !w.entity_targetable(id.wrapping_add(999_999)),
        "нет сущности — не цель"
    );
}

#[test]
fn remove_gameplay_object_forgets_group_refs_and_slots() {
    let mut w = demo_world();
    let id = w.instances[0].id;
    let other = w.instances[1].id;
    w.bg_group_vars
        .insert(("enemy".into(), "target".into()), BgValue::Entity(id));
    w.bg_group_vars
        .insert(("enemy".into(), "wave".into()), BgValue::F32(3.0));
    w.bg_slots.insert(
        id,
        vec![BgSlotClaim {
            claimant: other,
            index: 0,
            expires: 10.0,
        }],
    );
    // Заявка удалённой сущности у чужой цели.
    w.bg_slots.insert(
        other,
        vec![
            BgSlotClaim {
                claimant: id,
                index: 1,
                expires: 10.0,
            },
            BgSlotClaim {
                claimant: 12345,
                index: 0,
                expires: 10.0,
            },
        ],
    );
    assert!(w.remove_gameplay_object(id));
    assert!(
        !w.bg_group_vars
            .contains_key(&("enemy".into(), "target".into())),
        "Entity-ссылка на удалённую сущность очищена"
    );
    assert_eq!(
        w.bg_group_vars
            .get(&("enemy".into(), "wave".into()))
            .cloned(),
        Some(BgValue::F32(3.0)),
        "прочие переменные не тронуты"
    );
    assert!(!w.bg_slots.contains_key(&id), "слоты удалённой цели сняты");
    let claims = w.bg_slots.get(&other).expect("слоты чужой цели живы");
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].claimant, 12345, "заявка удалённого агента снята");
}

#[test]
fn removing_other_entity_keeps_slot_claims() {
    let mut w = demo_world();
    let target = w.instances[1].id;
    let target_pos = BgHost::entity_position(&w, target).expect("цель в мире");
    let pos = BgHost::claim_slot(&mut w, target, 2, 2.0, 5.0, 7).expect("слот");
    assert!((pos - target_pos).length() < 2.5);
    let removed = w.instances[0].id;
    w.remove_gameplay_object(removed);
    assert_eq!(w.bg_slots.get(&target).map(Vec::len), Some(1));
}

#[test]
fn spatial_query_filters_distance_height_and_tag() {
    let mut w = demo_world();
    let a = w.instances[0].id;
    let b = w.instances[1].id;
    w.instances[0].instance.transform = glam::Mat4::IDENTITY;
    w.instances[0].local = glam::Mat4::IDENTITY;
    w.instances[1].instance.transform = glam::Mat4::from_translation(Vec3::new(0.5, 0.0, 0.0));
    w.instances[1].local = glam::Mat4::from_translation(Vec3::new(0.5, 0.0, 0.0));
    w.instances[0].tags = vec!["ai.enemy".into()];
    w.instances[1].tags = vec!["ai.enemy".into()];
    let near = w.bg_nearby_entities(Vec3::ZERO, 1.2, "ai.enemy", false);
    assert_eq!(near, vec![a, b]);

    w.instances[1].instance.transform = glam::Mat4::from_translation(Vec3::new(0.5, 3.0, 0.0));
    w.instances[1].local = glam::Mat4::from_translation(Vec3::new(0.5, 3.0, 0.0));
    w.play_time_s += 1.0;
    assert_eq!(
        w.bg_nearby_entities(Vec3::ZERO, 1.2, "ai.enemy", false),
        vec![a],
        "высокий сосед отфильтрован, сам запрашивающий остаётся"
    );
    assert!(w
        .bg_nearby_entities(Vec3::ZERO, 1.2, "other", false)
        .is_empty());
}

#[test]
fn targetable_requires_position_and_failed_removal_preserves_group_refs() {
    let mut w = demo_world();
    let camera = 9000;
    w.cameras.push(crate::world::CameraNode {
        tags: Vec::new(),
        id: camera,
        name: "AI LOD camera".into(),
        parent: None,
        local: glam::Mat4::IDENTITY,
        transform: glam::Mat4::IDENTITY,
        fov: 60.0,
        near: 0.1,
        far: 100.0,
        fly: true,
        speed: 6.0,
        sensitivity: 2.2,
        projection: crate::scene::CamProjection::Perspective,
        post_stack: Vec::new(),
        ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
        active: true,
        behavior_graph: Vec::new(),
        script_params: Default::default(),
        canvas: None,
    });
    assert!(w.entity_targetable(camera), "камера имеет позицию");
    let decal = w.decals[0].id;
    assert!(!w.entity_targetable(decal), "декаль без позиции не цель");

    w.bg_group_vars
        .insert(("enemy".into(), "target".into()), BgValue::Entity(camera));
    assert!(!w.remove_gameplay_object(camera), "камера не удаляется");
    assert_eq!(
        w.bg_group_vars
            .get(&("enemy".into(), "target".into()))
            .cloned(),
        Some(BgValue::Entity(camera)),
        "неудачное удаление не стирает групповую ссылку"
    );
}

#[test]
fn nav_capsule_is_checked_against_bake_config() {
    let floor = vec![
        [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(0.0, 0.0, 4.0),
            Vec3::new(4.0, 0.0, 4.0),
        ],
        [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(4.0, 0.0, 4.0),
            Vec3::new(4.0, 0.0, 0.0),
        ],
    ];
    let nav = crate::nav::bake(&floor, &crate::nav::NavBakeConfig::default()).unwrap();
    let mut w = World::new();
    w.navmesh = Some(std::sync::Arc::new(nav));
    assert_eq!(BgHost::nav_capsule_supported(&w, 0.3, 0.6), Some(true));
    assert_eq!(BgHost::nav_capsule_supported(&w, 0.4, 0.5), Some(true));
    assert_eq!(BgHost::nav_capsule_supported(&w, 0.8, 0.5), Some(false));
    assert_eq!(BgHost::nav_capsule_supported(&w, 0.3, 1.0), Some(false));
}
