//! Массовый AI-smoke: 64 преследователя на одном навмеше. Проверяет бюджет
//! путей, отсутствие лобового зависания и фактическое движение толпы.

use super::World;
use crate::behavior_graph::{node_from_kind, BehaviorGraph, BgEdge, BgNodeKind, BgParamValue};
use crate::scene::SceneData;

fn chase_graph() -> BehaviorGraph {
    let mut g = BehaviorGraph::new("AI perf: chase");
    let mut chase = node_from_kind(
        BgNodeKind::Chase {
            target_tag: "enemy".into(),
            include_children: false,
            speed: 2.0,
            attack_range: 0.8,
            attack_damage: 1.0,
            attack_rate: 1.0,
            radius: 0.3,
            half_height: 0.6,
            var: "hp".into(),
        },
        2,
        [200.0, 0.0],
    );
    chase
        .params
        .insert("avoid_tag".into(), BgParamValue::Str("ai.enemy".into()));
    g.nodes = vec![node_from_kind(BgNodeKind::OnUpdate, 1, [0.0, 0.0]), chase];
    g.edges = vec![BgEdge {
        from_node: 1,
        from_port: 0,
        to_node: 2,
        to_port: 0,
    }];
    g
}

#[test]
fn ai_64_agents_budget_and_movement_smoke() {
    let started = std::time::Instant::now();
    let mut world = World::from_scene(&SceneData::demo());
    let floor = vec![
        [
            glam::vec3(-12.0, 0.0, -12.0),
            glam::vec3(-12.0, 0.0, 12.0),
            glam::vec3(12.0, 0.0, 12.0),
        ],
        [
            glam::vec3(-12.0, 0.0, -12.0),
            glam::vec3(12.0, 0.0, 12.0),
            glam::vec3(12.0, 0.0, -12.0),
        ],
    ];
    let nav = crate::nav::bake(&floor, &crate::nav::NavBakeConfig::default()).unwrap();
    world.set_navmesh(nav, "nav/ai_perf.genav".into());
    world.behavior_graphs.insert(1, chase_graph());

    let target = world.instances[0].clone();
    let target_id = 10_000;
    world.instances[0].id = target_id;
    world.instances[0].tags = vec!["enemy".into()];
    world.instances[0].instance.transform = glam::Mat4::IDENTITY;
    world.instances[0].local = glam::Mat4::IDENTITY;
    // The demo contains other scripted objects. Isolate this benchmark from
    // unrelated demo behavior to measure precisely 64 spawned agents.
    for instance in &mut world.instances {
        instance.behavior_graph.clear();
    }
    for group in &mut world.groups {
        group.behavior_graph.clear();
    }
    let agent = target;
    let mut starts = Vec::new();
    for i in 0..64u64 {
        let angle = i as f32 / 64.0 * std::f32::consts::TAU;
        let mut agent = agent.clone();
        agent.id = target_id + 1 + i;
        agent.tags = vec!["ai.enemy".into()];
        let pos = glam::vec3(angle.cos() * 8.0, 1.0, angle.sin() * 8.0);
        agent.instance.transform = glam::Mat4::from_translation(pos);
        agent.local = glam::Mat4::from_translation(pos);
        agent.behavior_graph = vec![1];
        starts.push((agent.id, pos));
        world.instances.push(agent);
    }
    world.start_play();
    assert_eq!(world.play_bg.len(), 64, "графы всех агентов назначены");
    world.play_bg_tick(1.0 / 60.0);
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(
        world.nav_paths_processed, 4,
        "бюджет на кадре обработки очереди"
    );
    for _ in 0..15 {
        world.play_bg_tick(1.0 / 60.0);
    }
    assert_eq!(world.nav_paths_processed, 4, "бюджет на 16-м кадре");
    assert!(world.nav_queue.is_empty(), "все 64 пути обработаны");

    for _ in 0..104 {
        world.play_bg_tick(1.0 / 60.0);
    }
    let moved = starts
        .iter()
        .filter(|(id, start)| {
            world
                .bg_self_pos(*id)
                .is_some_and(|pos| (pos - *start).length() > 0.05)
        })
        .count();
    assert!(moved >= 48, "движется минимум 75% агентов: {moved}/64");

    std::fs::create_dir_all("artifacts").unwrap();
    std::fs::write(
        "artifacts/ai_64_agents_perf.csv",
        format!(
            "agents,budget,queue_after_16,moved_after_120,wall_ms\n64,4,{},{},{}\n",
            world.nav_queue.len(),
            moved,
            started.elapsed().as_millis()
        ),
    )
    .unwrap();
}
