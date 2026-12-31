//! Навмеш в мире: загрузка .genav, поиск путей для behavior-нод
//! навигации и сбор треугольников статики для запекания (окно «Навмеш»).
//!
//! Источник геометрии запекания — включённые объекты со статическим
//! несенсорным телом; треугольники берутся из грубейшего LOD (тот же
//! выбор, что у физики — play.rs), трансформ инстанса уже мировой
//! (recompute_hierarchy его предкомпонует).

use glam::Vec3;

use super::World;

/// Read-only снимок навигации ИИ для вьюпорта. Собирается из живого
/// состояния behavior-нод и не участвует в симуляции или сейвах.
#[derive(Clone, Debug, Default)]
pub struct AiDebugSnapshot {
    pub agents: Vec<AiDebugAgent>,
    pub queued: usize,
    pub ready: usize,
    pub processed: usize,
    pub budget: usize,
}

#[derive(Clone, Debug)]
pub struct AiDebugAgent {
    pub entity: u64,
    pub node: u64,
    pub name: String,
    pub position: Vec3,
    pub target_entity: Option<u64>,
    pub target: Option<Vec3>,
    pub waypoints: Vec<Vec3>,
    pub current_waypoint: usize,
    pub complete: bool,
    pub moving: bool,
    pub blocked: bool,
    pub stuck_s: f32,
    pub retries: u8,
    pub nav_fails: u8,
    /// До повторного запроса после Ready(None); None — не состояние отказа.
    pub retry_in_s: Option<f32>,
    pub traversals: Vec<graphon_behavior::BgOffMeshTraversal>,
    pub active_jump: Option<(Vec3, Vec3)>,
}

impl World {
    /// Текущие пути MoveTo/Chase и состояние общей очереди A*. Порядок
    /// стабилен, несмотря на HashMap локальных состояний runtime.
    pub fn ai_debug_snapshot(&self) -> AiDebugSnapshot {
        let mut snapshot = AiDebugSnapshot {
            queued: self.nav_queue.len(),
            ready: self.nav_ready.len(),
            processed: self.nav_paths_processed,
            budget: self.nav_path_budget,
            ..Default::default()
        };
        for play in &self.play_bg {
            let Some(position) = self.world_transform_of(play.entity) else {
                continue;
            };
            let position = position.w_axis.truncate();
            let name = self
                .entity_name_of(play.entity)
                .unwrap_or_else(|| format!("#{}", play.entity));
            for (&node, local) in &play.rt.local {
                if let Some(path) = local.downcast_ref::<crate::behavior_graph::MoveToPathState>() {
                    snapshot.agents.push(AiDebugAgent {
                        entity: play.entity,
                        node,
                        name: name.clone(),
                        position,
                        target_entity: None,
                        target: Some(path.target),
                        current_waypoint: path.idx,
                        complete: path.complete,
                        moving: path.idx < path.waypoints.len(),
                        blocked: path.needs_replan,
                        stuck_s: path.stuck,
                        retries: path.tries,
                        nav_fails: 0,
                        retry_in_s: None,
                        active_jump: path.jump.as_ref().map(|jump| (jump.start, jump.end)),
                        waypoints: path.waypoints.clone(),
                        traversals: path.traversals.clone(),
                    });
                }
                if let Some(retry) = local.downcast_ref::<crate::behavior_graph::MoveToRetry>() {
                    snapshot.agents.push(AiDebugAgent {
                        entity: play.entity,
                        node,
                        name: name.clone(),
                        position,
                        target_entity: None,
                        target: Some(retry.target),
                        waypoints: Vec::new(),
                        current_waypoint: 0,
                        complete: false,
                        moving: false,
                        blocked: true,
                        stuck_s: 0.0,
                        retries: 0,
                        nav_fails: 0,
                        retry_in_s: Some((retry.retry_at - self.play_time_s).max(0.0)),
                        traversals: Vec::new(),
                        active_jump: None,
                    });
                }
                if let Some(chase) = local.downcast_ref::<crate::behavior_graph::ChaseState>() {
                    let path = chase.path.as_ref();
                    let target_entity = (chase.target != 0).then_some(chase.target);
                    // Пунктир ведёт к текущей сущности; точка последнего
                    // плана — fallback для уже удалённой цели.
                    let target = target_entity
                        .and_then(|target| {
                            self.world_transform_of(target)
                                .map(|transform| transform.w_axis.truncate())
                        })
                        .or_else(|| path.map(|path| path.target));
                    snapshot.agents.push(AiDebugAgent {
                        entity: play.entity,
                        node,
                        name: name.clone(),
                        position,
                        target_entity,
                        target,
                        current_waypoint: path.map_or(0, |path| path.idx),
                        complete: path.is_none_or(|path| path.complete),
                        moving: chase.moving,
                        blocked: chase.blocked,
                        stuck_s: path.map_or(chase.stuck, |path| chase.stuck.max(path.stuck)),
                        retries: path.map_or(chase.replans, |path| chase.replans.max(path.tries)),
                        nav_fails: chase.nav_fails,
                        retry_in_s: None,
                        waypoints: path.map_or_else(Vec::new, |path| path.waypoints.clone()),
                        traversals: path.map_or_else(Vec::new, |path| path.traversals.clone()),
                        active_jump: path
                            .and_then(|path| path.jump.as_ref().map(|jump| (jump.start, jump.end))),
                    });
                }
            }
        }
        snapshot
            .agents
            .sort_by_key(|agent| (agent.entity, agent.node));
        snapshot
    }

    /// Загрузка .genav в мир: декод сетки + запоминание rel-пути для
    /// записи в .ges. Битый файл — ошибка наружу, старый навмеш
    /// сохраняется (как у кривых).
    pub fn load_navmesh(&mut self, rel: &str) -> Result<(), String> {
        let resolved = crate::gltf::resolve_asset_path(rel);
        let text = std::fs::read_to_string(&resolved).map_err(|e| format!("{rel}: {e}"))?;
        let asset =
            crate::nav::NavMeshAsset::from_genav_str(&text).map_err(|e| format!("{rel}: {e}"))?;
        let data = crate::nav::NavMeshData::from_asset(&asset)?;
        self.navmesh = Some(std::sync::Arc::new(data));
        self.navmesh_rel = Some(super::graph_rel_key(rel));
        self.touch();
        Ok(())
    }

    /// Назначить готовую сетку (запекание в окне «Навмеш») + rel-путь.
    pub fn set_navmesh(&mut self, data: crate::nav::NavMeshData, rel: String) {
        self.navmesh = Some(std::sync::Arc::new(data));
        self.navmesh_rel = Some(rel);
        self.touch();
    }

    /// Путь по навмешу сцены: None — навмеша нет, точки вне сетки или
    /// острова не связаны. Точки прилипают к ближайшим проходимым
    /// ячейкам (nav/path.rs).
    pub fn nav_find_path(&self, from: Vec3, to: Vec3) -> Option<Vec<Vec3>> {
        crate::nav::find_path(self.navmesh.as_ref()?, from, to)
    }

    /// Частичный путь: `(точки, complete)`; недостижимая цель — ломаная до
    /// ближайшей достижимой точки острова старта (`nav/path.rs`).
    pub fn nav_find_path_partial(&self, from: Vec3, to: Vec3) -> Option<(Vec<Vec3>, bool)> {
        crate::nav::find_path_partial(self.navmesh.as_ref()?, from, to)
    }

    /// Треугольники для запекания: статические не-сенсорные тела и отдельные
    /// `_walk`-источники. Обычная статика использует грубейший LOD, явный
    /// walk-меш — исходную геометрию LOD0, чтобы не терять точность.
    /// Пустой — источников нет (окно покажет ошибку запекания).
    pub fn collect_static_triangles(&self) -> Vec<[Vec3; 3]> {
        let mut out = Vec::new();
        for o in &self.instances {
            let static_body = o.physics.is_some_and(|params| {
                params.kind == graphon_physics::BodyKind::Static && !params.sensor
            });
            if !o.enabled || (!o.nav_source && !static_body) {
                continue;
            }
            let asset = self.meshes.try_asset(o.instance.mesh);
            let Some(asset) = asset else {
                continue;
            };
            let cpu = if o.nav_source {
                &asset.cpu
            } else {
                asset.lods.last().map(|l| &l.cpu).unwrap_or(&asset.cpu)
            };
            let m = o.instance.transform;
            for tri in cpu.indices.chunks_exact(3) {
                let v = |i: u32| {
                    let p = cpu.vertices[i as usize];
                    m.transform_point3(Vec3::new(p[0], p[1], p[2]))
                };
                out.push([v(tri[0]), v(tri[1]), v(tri[2])]);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::behavior_graph::{
        bg_registry, BehaviorGraph, BgNode, BgRuntime, ChaseState, MoveToPathState, MoveToRetry,
        NavJumpState,
    };

    #[test]
    fn walk_source_feeds_navmesh_but_not_render_gi_or_physics() {
        let mut scene = crate::scene::SceneData::demo();
        scene.objects.truncate(1);
        let object = &mut scene.objects[0];
        object.mesh = "cube".into();
        object.nav_source = true;
        object.physics = Some(crate::scene::GesPhysics::default());
        object.ragdoll = false;
        object.grass = None;
        object.scatter = None;
        object.behavior_graph.clear();
        object.canvas = None;

        let mut world = World::from_scene(&scene);
        assert!(world.instances[0].nav_source);
        assert!(
            !world.collect_static_triangles().is_empty(),
            "walk-нода со Static не дублирует источник"
        );
        let base = world
            .meshes
            .asset(world.instances[0].instance.mesh)
            .cpu
            .clone();
        let expected = base.indices.len() / 3;
        let coarse = graphon_render::mesh::CpuMesh {
            indices: base.indices[..3].to_vec(),
            ..base.clone()
        };
        let lod_mesh = Arc::make_mut(&mut world.meshes).push_full(
            "walk_lods".into(),
            graphon_render::mesh::LoadedMesh {
                cpu: base,
                skin: None,
                morphs: None,
                bvh: None,
                surfaces: Vec::new(),
                lods: vec![graphon_render::mesh::MeshLod {
                    name: "walk_LOD1".into(),
                    cpu: coarse,
                    surfaces: Vec::new(),
                }],
                cols: Vec::new(),
            },
        );
        world.instances[0].instance.mesh = lod_mesh;
        assert_eq!(
            world.collect_static_triangles().len(),
            expected,
            "явный walk-меш использует LOD0, а не последний LOD"
        );
        let snapshot = world.extract(1.0, 60.0, 0.1, 100.0);
        assert!(snapshot.instances.is_empty(), "walk-нода не рендерится");
        assert!(
            world.collect_render_triangles().0.is_empty(),
            "walk-нода не участвует в GI"
        );
        assert!(
            world
                .pick_surface_ex(Vec3::new(0.0, 10.0, 0.0), Vec3::NEG_Y)
                .is_none(),
            "скрытая walk-нода не перехватывает выделение и кисти"
        );
        world.start_play();
        assert_eq!(world.physics_body_count(), 0, "walk-нода без физики");
        world.stop_play();
    }

    #[test]
    fn ai_debug_snapshot_reads_paths_chase_and_queue() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let entity = world.instances[0].id;
        let target_entity = world.instances[1].id;
        let target = world
            .world_transform_of(target_entity)
            .unwrap()
            .w_axis
            .truncate();
        let graph = BehaviorGraph {
            nodes: vec![BgNode {
                id: 1,
                pos: [0.0, 0.0],
                kind: "on-start".into(),
                params: Default::default(),
            }],
            ..BehaviorGraph::new("AI debug")
        };
        let plan = Arc::new(graph.compile(&bg_registry()).unwrap());
        let mut rt = BgRuntime::from_graph(&graph);
        let traversal = graphon_behavior::BgOffMeshTraversal {
            waypoint: 0,
            start: Vec3::ZERO,
            end: Vec3::new(2.0, 1.0, 0.0),
            cost: 2.0,
        };
        let mut move_to = MoveToPathState::with_traversals(
            Vec3::new(4.0, 0.0, 0.0),
            vec![
                Vec3::ZERO,
                Vec3::new(2.0, 1.0, 0.0),
                Vec3::new(4.0, 0.0, 0.0),
            ],
            false,
            vec![traversal],
        );
        move_to.idx = 1;
        move_to.stuck = 1.25;
        move_to.tries = 2;
        move_to.needs_replan = true;
        move_to.jump = Some(NavJumpState::new(traversal, 3.0));
        rt.local.insert(10, Box::new(move_to));

        let mut chase = ChaseState {
            target: target_entity,
            // План устарел: снимок обязан показать текущую позу target_entity.
            path: Some(MoveToPathState::new(
                target - Vec3::X,
                vec![Vec3::ZERO, target - Vec3::X],
                true,
            )),
            moving: false,
            blocked: true,
            stuck: 0.75,
            replans: 3,
            nav_fails: 4,
            ..Default::default()
        };
        chase.path.as_mut().unwrap().idx = 1;
        rt.local.insert(20, Box::new(chase));
        rt.local.insert(
            30,
            Box::new(MoveToRetry {
                target: Vec3::NEG_X,
                retry_at: 2.0,
            }),
        );
        world.play_time_s = 0.5;
        world.play_bg.push_back(crate::world::PlayBg {
            component_id: 0,
            entity,
            graph_uid: 0,
            plan,
            rt,
            tick_accum: 0.0,
            pending_events: Vec::new(),
            skipped_frame: false,
        });
        world.nav_queue.push_back((entity, 10, 0));
        world.nav_ready.insert(
            (entity, 20, 0),
            crate::world::NavReady {
                to: target,
                path: None,
                expires_at: 30.0,
                woke: false,
            },
        );
        world.nav_paths_processed = 3;
        world.nav_path_budget = 4;

        let snapshot = world.ai_debug_snapshot();
        assert_eq!((snapshot.queued, snapshot.ready), (1, 1));
        assert_eq!((snapshot.processed, snapshot.budget), (3, 4));
        assert_eq!(snapshot.agents.len(), 3);
        assert_eq!(snapshot.agents[0].node, 10);
        assert_eq!(snapshot.agents[1].node, 20);
        assert_eq!(snapshot.agents[2].node, 30);

        let path = &snapshot.agents[0];
        assert_eq!(path.entity, entity);
        assert_eq!(path.current_waypoint, 1);
        assert!(!path.complete && path.blocked);
        assert_eq!(path.stuck_s, 1.25);
        assert_eq!((path.retries, path.nav_fails), (2, 0));
        assert_eq!(path.traversals, vec![traversal]);
        assert_eq!(path.active_jump, Some((traversal.start, traversal.end)));

        let chase = &snapshot.agents[1];
        assert_eq!(chase.target_entity, Some(target_entity));
        assert_eq!(chase.target, Some(target));
        assert!(chase.complete && chase.blocked);
        assert_eq!(chase.stuck_s, 0.75);
        assert_eq!((chase.retries, chase.nav_fails), (3, 4));

        let retry = &snapshot.agents[2];
        assert_eq!(retry.target, Some(Vec3::NEG_X));
        assert!(retry.blocked && !retry.moving);
        assert_eq!(retry.retry_in_s, Some(1.5));
        assert!(retry.waypoints.is_empty());
    }

    #[test]
    fn ai_debug_snapshot_keeps_direct_chase_target() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let entity = world.instances[0].id;
        let target_entity = world.instances[1].id;
        let graph = BehaviorGraph::new("Direct chase");
        let plan = Arc::new(graph.compile(&bg_registry()).unwrap());
        let mut rt = BgRuntime::from_graph(&graph);
        rt.local.insert(
            7,
            Box::new(ChaseState {
                target: target_entity,
                moving: true,
                ..Default::default()
            }),
        );
        world.play_bg.push_back(crate::world::PlayBg {
            component_id: 0,
            entity,
            graph_uid: 0,
            plan,
            rt,
            tick_accum: 0.0,
            pending_events: Vec::new(),
            skipped_frame: false,
        });

        let snapshot = world.ai_debug_snapshot();
        assert_eq!(snapshot.agents.len(), 1);
        let agent = &snapshot.agents[0];
        assert!(agent.waypoints.is_empty());
        assert!(agent.moving && agent.complete);
        assert_eq!(agent.target_entity, Some(target_entity));
        assert_eq!(
            agent.target,
            Some(
                world
                    .world_transform_of(target_entity)
                    .unwrap()
                    .w_axis
                    .truncate()
            )
        );
    }
}
