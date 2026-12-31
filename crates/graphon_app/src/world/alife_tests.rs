use super::*;

#[test]
fn play_scene_switch_and_save_restore_use_destination_uid() {
    let mut world = World::from_scene(&crate::scene::SceneData::demo());
    world.scene_path = "assets/scenes/source.ges".into();
    world.assets.insert_test(101, "scenes/source.ges");
    let file = std::env::temp_dir().join(format!("simulation_target_{}.ges", std::process::id()));
    let path = file.to_str().unwrap().replace('\\', "/");
    world.assets.insert_test(102, &path);
    crate::scene::SceneData::empty()
        .save_ges(&path, None)
        .unwrap();
    let primary_uid = |world: &World| {
        let session = world.simulation_session.as_ref().unwrap();
        session
            .living
            .system
            .residency
            .scene(session.primary)
            .unwrap()
            .get()
    };
    world.start_play();
    assert_eq!(primary_uid(&world), 101);
    world.load_play_scene(&path);
    std::fs::remove_file(file).unwrap();
    assert_eq!(primary_uid(&world), 102);
    let save = world.capture_save("destination").unwrap();
    assert_eq!(save.scene, path);
    world.stop_play();
    assert_eq!(world.active_scene_path(), "assets/scenes/source.ges");
    world.start_play();
    world.apply_save(&save).unwrap();
    assert_eq!(primary_uid(&world), 102);
    assert_eq!(world.scene_path, "assets/scenes/source.ges");
}

#[test]
fn scene_only_play_has_navigation_and_restores_queued_rendering_without_gameplay() {
    let mut world = World::from_scene(&crate::scene::SceneData::demo());
    world.project.alife = SimulationConfig::default();
    world.alife_authoring = None;
    world.start_play();
    assert!(!world.alife_gameplay_active());
    assert!(!world
        .simulation_session
        .as_ref()
        .unwrap()
        .living
        .runtime()
        .registry()
        .has_npc_domain());
    let initial = world.simulation_representation_epoch().unwrap();
    let plain = world.capture_save("ordinary scene").unwrap();
    assert!(plain.runtime.alife.is_none());
    world.apply_save(&plain).unwrap();
    assert_ne!(Some(initial), world.simulation_representation_epoch());
    let node = world
        .instances
        .iter()
        .find(|o| rendering_lod::rendering_node(&world, o.id).is_ok())
        .unwrap()
        .id;
    let id = world
        .simulation_register_entity(
            node,
            SimulationEntityKind::Interactive,
            SimulationProfile::default(),
        )
        .unwrap();
    world.simulation_request_rendering(id, false, 1).unwrap();
    let yaml = world
        .capture_save("scene rendering")
        .unwrap()
        .to_yaml()
        .unwrap();
    let save = crate::world::save_data::SaveFile::from_yaml(&yaml).unwrap();
    world.apply_save(&save).unwrap();
    assert_eq!(world.simulation_object_for_node(node), Some(id));
    assert!(world.simulation_rendering_pending(id));
    world.update(0.1);
    assert!(world.simulation_rendering_suspended(id));
    let session = world.simulation_session.as_ref().unwrap();
    assert!(session
        .living
        .system
        .navigation
        .region(session.primary)
        .is_some());
    assert_eq!(
        session.living.system.residency.owner(node),
        Some(session.primary)
    );
    assert!(!session.living.runtime().registry().has_npc_domain());
    assert!(session.living.cognition.initialized().is_none());
    assert!(session.living.strategic.initialized().is_none());
    assert!(session.living.quests.initialized().is_none());
    world.stop_play();
    assert!(world.simulation_session.is_none());
}

#[test]
fn prefab_missing_template_rejects_streaming_before_publishing_or_evicting() {
    let path = std::env::temp_dir().join(format!(
        "graphon-missing-region-{}.gesp", crate::scene::new_scene_id()
    ));
    let mut scene = crate::scene::SceneData::empty();
    scene.instances.push(crate::scene::SceneInstance {
        id: 7001,
        name: "Missing".into(),
        transform: Default::default(),
        source: crate::scene::GesRef { uid: 0, path: path.to_str().unwrap().into() },
        patches: vec![],
    });
    let empty = World::from_scene(&crate::scene::SceneData::empty());
    let stage = ReadyRegion::prepare(&empty, PreparedRegion { scene: scene.clone(), nav: None });
    assert!(matches!(stage, Err(ResidencyError::Backend)));
    assert!(empty.authored_prefab_ids().next().is_none());

    let mut world = World::from_scene(&scene);
    let primary = RegionId::new(1).unwrap();
    let runtime = SimulationRuntime::new(world.project.alife, NpcDomain::default());
    let mut session = SimulationSession::new(LivingWorld::new(runtime), primary);
    session.stream_primary = true;
    session.living.system.residency.register(primary, AssetUid::new(1).unwrap()).unwrap();
    session.mark_loaded(primary, vec![], None).unwrap();
    assert!(session.unload(&mut world, primary).unwrap_err().contains("Missing"));
    assert!(session.living.system.residency.loaded(primary));
    assert!(!session.dormant.contains_key(&primary));
    assert_eq!(crate::scene::SceneData::from_world(&world).instances, scene.instances);
}

#[test]
fn world_region_backend_attach_detach_real_entities() {
    let mut world = World::from_scene(&crate::scene::SceneData::demo());
    world.start_play();
    let before = world.instances.len();
    let mut scene = crate::scene::SceneData::demo();
    scene.objects.truncate(1);
    assert!(!scene.objects.is_empty());
    let id = crate::scene::new_scene_id();
    scene.objects[0].id = id;
    scene.objects[0].parent = None;
    scene.objects[0].ragdoll = false;
    scene.objects[0].physics = None;
    scene.groups.clear();
    scene.lights.clear();
    scene.cameras.clear();
    scene.decals.clear();
    scene.audio.clear();
    scene.particles.clear();
    scene.post_volumes.clear();
    scene.instances.clear();
    scene.navmesh_rel = None;
    scene.ui_doc = None;
    scene.fog_volumes.clear();
    scene.reflection_probes.clear();
    scene.probe_volumes.clear();
    scene.physics.joints.clear();
    scene.objects[0].canvas = None;
    let region = RegionId::new(42).unwrap();
    let mut residency = ResidencyRegistry::default();
    residency
        .register(region, AssetUid::new(1).unwrap())
        .unwrap();
    let t = residency.begin(region, ResidencyState::Loading).unwrap();
    let mut backend = WorldRegionBackend {
        world: &mut world,
        nav: None,
    };
    let ready = ReadyRegion::prepare(backend.world, PreparedRegion { scene, nav: None }).unwrap();
    residency.commit_load(t, ready, &mut backend).unwrap();
    assert_eq!(backend.world.instances.len(), before + 1);
    assert_eq!(residency.owner(id), Some(region));
    let u = residency.begin(region, ResidencyState::Unloading).unwrap();
    residency.commit_unload(u, &mut backend).unwrap();
    assert_eq!(backend.world.instances.len(), before);
    assert_eq!(residency.owner(id), None);
    assert!(!backend.world.alife_entity_exists(id));
}

#[test]
fn actual_world_prefab_one_hundred_online_offline_cycles() {
    let mut world = World::from_scene(&crate::scene::SceneData::demo());
    world.start_play();
    let before = world.instances.len();
    let bodies = world.physics_body_count();
    let region = RegionId::new(1).unwrap();
    let uid = AssetUid::new(99).unwrap();
    let mut scene = crate::scene::SceneData::demo();
    scene.objects.truncate(1);
    let object = &mut scene.objects[0];
    object.parent = None;
    object.mesh = "cube".into();
    object.pos = [0.; 3];
    object.scale = [1.; 3];
    object.enabled = true;
    object.ragdoll = false;
    object.nav_source = false;
    object.canvas = None;
    object.behavior_graph.clear();
    object.physics = Some(crate::scene::GesPhysics {
        body: crate::scene::GesBodyKind::Kinematic,
        ..Default::default()
    });
    scene.groups.clear();
    scene.lights.clear();
    scene.cameras.clear();
    scene.decals.clear();
    scene.audio.clear();
    scene.particles.clear();
    scene.post_volumes.clear();
    scene.instances.clear();
    scene.physics.joints.clear();
    scene.fog_volumes.clear();
    scene.reflection_probes.clear();
    scene.probe_volumes.clear();
    scene.ui_doc = None;
    let floor = [
        [
            Vec3::new(100., 0., 100.),
            Vec3::new(100., 0., 120.),
            Vec3::new(120., 0., 120.),
        ],
        [
            Vec3::new(100., 0., 100.),
            Vec3::new(120., 0., 120.),
            Vec3::new(120., 0., 100.),
        ],
    ];
    let nav = Arc::new(crate::nav::bake(&floor, &crate::nav::NavBakeConfig::default()).unwrap());
    let navmeshes = BTreeMap::from([(region, nav)]);
    let mut registry = NpcDomain::default();
    let id = registry.spawn(uid, region, 100.).unwrap();
    registry
        .set_location(id, 0, region, [110., 0., 110.])
        .unwrap();
    registry.set_health(id, 1, 65.).unwrap();
    let mut residency = ResidencyRegistry::default();
    residency.register(region, uid).unwrap();
    let token = residency.begin(region, ResidencyState::Loading).unwrap();
    residency.finish_load(token, &[]).unwrap();
    let presentation = BTreeMap::from([(
        id,
        AgentPresentation {
            root_height: 1.,
            ..Default::default()
        },
    )]);
    let mut animation_cache = BTreeMap::new();
    let mut templates =
        BTreeMap::from([(uid, ("prefabs/alife_fixture.gesp".into(), Arc::new(scene)))]);
    let mut backend = WorldAgentBackend {
        world: &mut world,
        primary: region,
        navmeshes: &navmeshes,
        regions: BTreeMap::new(),
        presentation: &presentation,
        root_agents: BTreeMap::new(),
        animation_cache: &mut animation_cache,
        templates: &mut templates,
        initial: true,
        visibility_distance: LodConfig::default().reduced,
    };
    let mut bridge = OnlineBridge::default();
    let mut roots = BTreeSet::new();
    for _ in 0..100 {
        bridge
            .materialize(&mut registry, &mut residency, &mut backend, id)
            .unwrap();
        let root = bridge.binding(id).unwrap().root;
        assert!(roots.insert(root));
        assert_eq!(backend.world.instances.len(), before + 1);
        assert_eq!(backend.world.physics_body_count(), bodies + 1);
        assert_eq!(bridge.agent_for(root), Some(id));
        bridge
            .dematerialize(&mut registry, &mut residency, &mut backend, id)
            .unwrap();
        assert_eq!(backend.world.instances.len(), before);
        assert_eq!(backend.world.physics_body_count(), bodies);
        assert!(bridge.is_empty());
        assert_eq!(registry.get(id).unwrap().health, 65.);
        assert_eq!(registry.get(id).unwrap().life(), LifeState::Unmaterialized);
    }
}

#[test]
fn multi_body_portal_translation_keeps_joint_and_velocity() {
    let mut scene = crate::scene::SceneData::demo();
    scene.objects.truncate(1);
    let mut a = scene.objects[0].clone();
    a.id = crate::scene::new_scene_id();
    a.parent = None;
    a.pos = [100., 4., 100.];
    a.mesh = "cube".into();
    a.scale = [1.; 3];
    a.ragdoll = false;
    a.nav_source = false;
    a.enabled = true;
    a.behavior_graph.clear();
    a.canvas = None;
    a.physics = Some(crate::scene::GesPhysics {
        body: crate::scene::GesBodyKind::Dynamic,
        ..Default::default()
    });
    let mut b = a.clone();
    b.id = crate::scene::new_scene_id();
    b.pos[0] += 2.;
    let ids = BTreeSet::from([a.id, b.id]);
    scene.objects = vec![a.clone(), b.clone()];
    scene.physics.joints.clear();
    scene.groups.clear();
    scene.cameras.clear();
    scene.lights.clear();
    scene.decals.clear();
    scene.audio.clear();
    scene.particles.clear();
    scene.post_volumes.clear();
    scene.instances.clear();
    let mut world = World::from_scene(&scene);
    world.start_play();
    let phys = world.play_physics.as_mut().unwrap();
    assert!(phys.add_joint(
        a.id,
        b.id,
        graphon_physics::JointKind::Fixed,
        Vec3::X,
        -Vec3::X
    ));
    assert!(phys.set_body_velocities(a.id, Vec3::X, Vec3::ZERO));
    let before = phys.body_transform(a.id).unwrap();
    let relative = phys.body_transform(b.id).unwrap().w_axis - before.w_axis;
    let joints = phys.joint_count();
    let delta = Vec3::new(0., 0., 100.);
    world.alife_translate_assembly(&ids, delta).unwrap();
    let phys = world.play_physics.as_ref().unwrap();
    assert_eq!(phys.joint_count(), joints);
    assert!(
        (phys.body_transform(a.id).unwrap().w_axis.truncate() - before.w_axis.truncate() - delta)
            .length()
            < 1e-4
    );
    assert!(
        (phys.body_transform(b.id).unwrap().w_axis
            - phys.body_transform(a.id).unwrap().w_axis
            - relative)
            .length()
            < 1e-4
    );
    assert_eq!(phys.body_velocities(a.id).unwrap().0, Vec3::X);
    let pivot = phys.body_transform(a.id).unwrap().w_axis.truncate();
    let q = glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
    let motion = portal_motion(pivot, pivot + Vec3::X * 10., q);
    world.alife_transform_assembly(&ids, motion, q).unwrap();
    let phys = world.play_physics.as_ref().unwrap();
    assert_eq!(phys.joint_count(), joints);
    assert!(
        (phys.body_transform(a.id).unwrap().w_axis.truncate() - pivot - Vec3::X * 10.).length()
            < 1e-4
    );
    assert!(
        (phys.body_transform(b.id).unwrap().w_axis.truncate()
            - phys.body_transform(a.id).unwrap().w_axis.truncate()
            - q * relative.truncate())
        .length()
            < 1e-4
    );
    assert!((phys.body_velocities(a.id).unwrap().0 - q * Vec3::X).length() < 1e-4);
}

#[test]
fn loot_presentation_is_unique_and_rematerializes_after_destroy() {
    let mut world = World::from_scene(&crate::scene::SceneData::demo());
    world.start_play();
    let region = RegionId::new(1).unwrap();
    let mut registry = NpcDomain::default();
    let id = registry
        .spawn(AssetUid::new(1).unwrap(), region, 100.)
        .unwrap();
    registry
        .set_inventory(
            id,
            0,
            vec![InventoryItem {
                id: ItemInstanceId::new(1).unwrap(),
                asset: AssetUid::new(2).unwrap(),
                quantity: 1,
            }],
        )
        .unwrap();
    registry.kill(id, 1).unwrap();
    let runtime = SimulationRuntime::new(world.project.alife, registry);
    let mut session = SimulationSession::new(LivingWorld::new(runtime), region);
    session
        .living
        .system
        .residency
        .register(region, AssetUid::new(1).unwrap())
        .unwrap();
    session.mark_loaded(region, vec![], None).unwrap();
    session.sync_loot_visuals(&mut world);
    let first = session.loot_visuals[&id].root;
    for _ in 0..10 {
        session.sync_loot_visuals(&mut world);
        assert_eq!(session.loot_visuals[&id].root, first);
    }
    world.remove_gameplay_object(first);
    session.sync_loot_visuals(&mut world);
    let second = session.loot_visuals[&id].root;
    assert_ne!(first, second);
    assert_eq!(
        session
            .living
            .runtime()
            .registry()
            .loot(id)
            .unwrap()
            .items
            .len(),
        1
    );
    assert_eq!(session.living.system.residency.owner(first), None);
    assert_eq!(session.living.system.residency.owner(second), Some(region));
}

#[test]
fn portal_marker_heading_and_motion_preserve_up() {
    let q = glam::Quat::from_rotation_y(1.2);
    let m = Mat4::from_scale_rotation_translation(Vec3::splat(2.), q, Vec3::new(1., 2., 3.));
    assert!((portal_heading(m).unwrap() - 1.2).abs() < 1e-5);
    let p = Vec3::new(2., 3., 4.);
    let dst = Vec3::new(9., 8., 7.);
    let map = portal_motion(p, dst, q);
    assert!((map.transform_point3(p) - dst).length() < 1e-5);
    assert!((map.transform_vector3(Vec3::Y) - Vec3::Y).length() < 1e-5);
}

#[test]
fn unified_sampler_world_collection_keeps_literal_asset_roles_in_nested_graph() {
    use graphon_render::shader_graph::SgNodeKind::{TextureArrayAsset, TextureAsset2D};
    use graphon_render::shader_graph::{SgNode, SgSubgraph, SgTextureObj};
    use graphon_render::textures::TextureAsset;
    let mut world = World::from_scene(&crate::scene::SceneData::empty());
    let region = RegionId::new(1).unwrap();
    let runtime = SimulationRuntime::new(world.project.alife, NpcDomain::default());
    let mut session = SimulationSession::new(LivingWorld::new(runtime), region);
    session.asset_keep = Some(AssetKeep::capture(&world));

    let color_name = "textures/alife_flat";
    let array_name = "textures/alife_stbn";
    let flat = Arc::make_mut(&mut world.textures).push(color_name.into(), &[255; 4], 1, 1);
    let mut scalar =
        graphon_render::scalar_texture::ScalarTexture::from_r16_levels(1, 1, vec![vec![2, 1]])
            .unwrap();
    scalar.array = true;
    let array = Arc::make_mut(&mut world.textures_data)
        .push_asset(TextureAsset::from_scalar(array_name.into(), scalar));
    let unused = "textures/alife_unrelated";
    Arc::make_mut(&mut world.textures_data).push(unused.into(), &[255; 4], 1, 1);
    let mut graph =
        graphon_render::ShaderGraph::from_gsg_str("version: 3\nkind: surface\n").unwrap();
    graph.nodes.push(SgNode::new(
        2,
        [0.; 2],
        TextureAsset2D {
            path: color_name.into(),
            role: SgTextureObj::MaterialColor,
        },
    ));
    graph.subgraphs.push(SgSubgraph {
        id: 8,
        name: "nested".into(),
        nodes: vec![SgNode::new(
            3,
            [0.; 2],
            TextureArrayAsset {
                path: array_name.into(),
                role: SgTextureObj::MaterialData,
            },
        )],
        edges: vec![],
    });
    world.shader_graphs.insert(21, graph);
    session.gc_pending = true;
    session.collect_unused_assets(&mut world);
    assert_eq!(world.textures.id_of(color_name), Some(flat));
    assert_eq!(world.textures_data.id_of(array_name), Some(array));
    assert!(world.textures_data.id_of(unused).is_none());
}

#[test]
fn typed_asset_collection_keeps_referenced_textures_and_retires_unrelated_slots() {
    let mut world = World::from_scene(&crate::scene::SceneData::demo());
    // Isolate typed material dependencies from optional demo raw shaders.
    world.shader_codes.clear();
    world.free_light = None;
    world.free_compute.clear();
    let region = RegionId::new(1).unwrap();
    let runtime = SimulationRuntime::new(world.project.alife, NpcDomain::default());
    let mut session = SimulationSession::new(LivingWorld::new(runtime), region);
    session.asset_keep = Some(AssetKeep::capture(&world));
    let live =
        Arc::make_mut(&mut world.textures).push("textures/alife_live".into(), &[255; 4], 1, 1);
    let unused =
        Arc::make_mut(&mut world.textures).push("textures/alife_unused".into(), &[255; 4], 1, 1);
    world.instances[0].instance.material.texture = live;
    session.gc_pending = true;
    session.collect_unused_assets(&mut world);
    assert_eq!(world.textures.id_of("textures/alife_live"), Some(live));
    assert_eq!(world.textures.id_of("textures/alife_unused"), None);
    assert_eq!(world.textures.len(), unused as usize);
}

#[test]
fn scene_owned_scatter_keeps_fallback_variant_and_noise_textures_live() {
    let mut world = World::from_scene(&crate::scene::SceneData::empty());
    let region = RegionId::new(1).unwrap();
    let runtime = SimulationRuntime::new(world.project.alife, NpcDomain::default());
    let mut session = SimulationSession::new(LivingWorld::new(runtime), region);
    session.asset_keep = Some(AssetKeep::capture(&world));
    let fallback_name = "textures/scene_scatter_fallback";
    let variant_name = "textures/scene_scatter_variant";
    let noise_name = "textures/scene_scatter_noise";
    let fallback = Arc::make_mut(&mut world.textures).push(fallback_name.into(), &[255; 4], 1, 1);
    let variant =
        Arc::make_mut(&mut world.textures_data).push(variant_name.into(), &[255; 4], 1, 1);
    let noise = Arc::make_mut(&mut world.textures).push(noise_name.into(), &[127; 4], 1, 1);
    let unused = "textures/scene_scatter_unused";
    Arc::make_mut(&mut world.textures).push(unused.into(), &[255; 4], 1, 1);
    let key = world.new_scatter_field();
    let owner = world.scatter_carrier_mut(key).unwrap();
    owner.instance.material.texture = fallback;
    let mut ty = default_grass_type();
    let mut mat = graphon_render::snapshot::MaterialSnapshot::default();
    mat.texture_normal = variant;
    ty.variants[0].material = Some(mat);
    ty.noise_texture = Some(noise_name.into());
    owner.scatter = Some(ScatterHost {
        types: vec![ty],
        layers: vec![crate::scene::GesScatterLayer::default()],
    });
    session.gc_pending = true;
    session.collect_unused_assets(&mut world);
    assert_eq!(world.textures.id_of(fallback_name), Some(fallback));
    assert_eq!(world.textures_data.id_of(variant_name), Some(variant));
    assert_eq!(world.textures.id_of(noise_name), Some(noise));
    assert!(world.textures.id_of(unused).is_none());
}

#[test]
fn dormant_primary_snapshot_does_not_respawn_moved_or_destroyed_entities() {
    let mut scene = crate::scene::SceneData::demo();
    scene.objects.truncate(1);
    scene.groups.clear();
    scene.cameras.clear();
    scene.lights.clear();
    scene.decals.clear();
    scene.audio.clear();
    scene.particles.clear();
    scene.post_volumes.clear();
    scene.instances.clear();
    scene.physics.joints.clear();
    scene.fog_volumes.clear();
    scene.reflection_probes.clear();
    scene.probe_volumes.clear();
    scene.ui_doc = None;
    let mut world = World::from_scene(&scene);
    world.start_play();
    let base = RegionId::new(1).unwrap();
    let next = RegionId::new(2).unwrap();
    let uid = AssetUid::new(1).unwrap();
    let runtime = SimulationRuntime::new(world.project.alife, NpcDomain::default());
    let mut session = SimulationSession::new(LivingWorld::new(runtime), base);
    session.stream_primary = true;
    for r in [base, next] {
        session.living.system.residency.register(r, uid).unwrap();
    }
    let keep = world.instances[0].id;
    let moved = world.spawn_gameplay_object("moved", "cube", Mat4::IDENTITY, None);
    let destroyed = world.spawn_gameplay_object("destroyed", "cube", Mat4::IDENTITY, None);
    session
        .mark_loaded(base, vec![keep, moved, destroyed], None)
        .unwrap();
    session.mark_loaded(next, vec![], None).unwrap();
    session
        .living
        .system
        .residency
        .transfer_entities(base, next, &[moved])
        .unwrap();
    world.remove_gameplay_object(destroyed);
    session.living.system.residency.release_entity(destroyed);
    let snap = session.capture_dormant(&world, base).unwrap();
    assert_eq!(snap.entities, vec![keep]);
    let restored = crate::scene::SceneData::from_ges_str(&snap.ges, &world.assets).unwrap();
    assert_eq!(
        restored.objects.iter().map(|o| o.id).collect::<Vec<_>>(),
        vec![keep]
    );
}

#[test]
fn dormant_runtime_rejects_foreign_entity_state() {
    let mut state = super::super::save_data::RuntimeSave::default();
    state.particles.push(crate::particles::ParticleSystemSave {
        node: 999,
        time: 0.,
        spawn_acc: 0.,
        burst_pending: false,
        rng: 1,
    });
    let yaml = serde_yaml_ng::to_string(&state).unwrap();
    assert!(World::parse_alife_region_runtime(&yaml, &BTreeSet::from([1])).is_err());
    assert!(World::parse_alife_region_runtime(&yaml, &BTreeSet::from([999])).is_ok());
}

#[test]
fn opaque_shader_leases_require_the_original_slot_and_name() {
    let mut world = World::from_scene(&crate::scene::SceneData::demo());
    let slot =
        Arc::make_mut(&mut world.textures).push("textures/opaque_lease".into(), &[255; 4], 1, 1);
    let mut lease = OpaqueShaderLease::default();
    lease.color.insert(slot, "textures/opaque_lease".into());
    assert!(lease.valid_in(&world));
    lease.color.insert(slot, "textures/wrong".into());
    assert!(!lease.valid_in(&world));
}

#[test]
fn actual_dormant_region_one_hundred_round_trips() {
    let mut scene = crate::scene::SceneData::demo();
    scene.objects.truncate(1);
    let obj = &mut scene.objects[0];
    obj.parent = None;
    obj.mesh = "cube".into();
    obj.pos = [100., 5., 100.];
    obj.scale = [1.; 3];
    obj.enabled = true;
    obj.ragdoll = false;
    obj.nav_source = false;
    obj.canvas = None;
    obj.behavior_graph.clear();
    obj.physics = Some(crate::scene::GesPhysics {
        body: crate::scene::GesBodyKind::Dynamic,
        ..Default::default()
    });
    let id = obj.id;
    scene.groups.clear();
    scene.lights.clear();
    scene.cameras.clear();
    scene.decals.clear();
    scene.audio.clear();
    scene.particles.clear();
    scene.post_volumes.clear();
    scene.instances.clear();
    scene.physics.joints.clear();
    scene.fog_volumes.clear();
    scene.reflection_probes.clear();
    scene.probe_volumes.clear();
    scene.ui_doc = None;
    scene.navmesh_rel = None;
    let mut world = World::from_scene(&scene);
    world.start_play();
    let region = RegionId::new(1).unwrap();
    let runtime = SimulationRuntime::new(world.project.alife, NpcDomain::default());
    let mut s = SimulationSession::new(LivingWorld::new(runtime), region);
    s.stream_primary = true;
    s.living
        .system
        .residency
        .register(region, AssetUid::new(1).unwrap())
        .unwrap();
    s.mark_loaded(region, vec![id], None).unwrap();
    let start = world
        .play_physics
        .as_ref()
        .unwrap()
        .body_transform(id)
        .unwrap();
    let velocity = Vec3::new(1., 2., 3.);
    assert!(world
        .play_physics
        .as_mut()
        .unwrap()
        .set_body_velocities(id, velocity, Vec3::Y));
    for _ in 0..100 {
        s.unload(&mut world, region).unwrap();
        assert_eq!(world.instances.len(), 0);
        assert_eq!(world.physics_body_count(), 0);
        let snap = s.dormant.get(&region).unwrap().clone();
        let scene = crate::scene::SceneData::from_ges_str(&snap.ges, &world.assets).unwrap();
        let mut ready = ReadyRegion::prepare(&world, PreparedRegion { scene, nav: None }).unwrap();
        assert_eq!(ready.ids, vec![id]);
        ready.body_states = snap.bodies;
        ready.particle_pools = snap.particle_pools;
        ready.ragdoll_states = snap.ragdoll_states;
        ready.runtime =
            Some(World::parse_alife_region_runtime(&snap.runtime, &BTreeSet::from([id])).unwrap());
        let token = s
            .living
            .system
            .residency
            .begin(region, ResidencyState::Loading)
            .unwrap();
        s.living
            .system
            .residency
            .commit_load(
                token,
                ready,
                &mut WorldRegionBackend {
                    world: &mut world,
                    nav: None,
                },
            )
            .unwrap();
        s.static_entities.insert(region, vec![id]);
        s.dormant.remove(&region);
        assert_eq!(world.instances.len(), 1);
        assert_eq!(world.physics_body_count(), 1);
        assert_eq!(s.living.system.residency.owner(id), Some(region));
        let p = world.play_physics.as_ref().unwrap();
        assert!((p.body_transform(id).unwrap().w_axis - start.w_axis).length() < 1e-4);
        assert_eq!(p.body_velocities(id).unwrap(), (velocity, Vec3::Y));
    }
}

#[test]
fn alife_online_npcs_pass_head_on_and_avoid_stationary_npc() {
    // Real World, baked navigation, kinematic proxy colliders and the same
    // capsule movement path as the demo. No mocked collision or teleport.
    let mut scene = crate::scene::SceneData::demo();
    scene.objects.truncate(1);
    let floor = &mut scene.objects[0];
    floor.parent = None;
    floor.mesh = "cube".into();
    floor.pos = [110., -0.25, 110.];
    floor.scale = [30., 0.5, 20.];
    floor.enabled = true;
    floor.ragdoll = false;
    floor.nav_source = true;
    floor.canvas = None;
    floor.behavior_graph.clear();
    floor.physics = Some(crate::scene::GesPhysics {
        body: crate::scene::GesBodyKind::Static,
        ..Default::default()
    });
    scene.groups.clear();
    scene.lights.clear();
    scene.cameras.clear();
    scene.decals.clear();
    scene.audio.clear();
    scene.particles.clear();
    scene.post_volumes.clear();
    scene.instances.clear();
    scene.physics.joints.clear();
    scene.fog_volumes.clear();
    scene.reflection_probes.clear();
    scene.probe_volumes.clear();
    scene.ui_doc = None;
    let mut template = scene.clone();
    let proxy = &mut template.objects[0];
    proxy.pos = [0.; 3];
    proxy.scale = [0.65, 1.7, 0.65];
    proxy.nav_source = false;
    proxy.physics = Some(crate::scene::GesPhysics {
        body: crate::scene::GesBodyKind::Kinematic,
        ..Default::default()
    });
    let region = RegionId::new(1).unwrap();
    let west = RegionId::new(2).unwrap();
    let east = RegionId::new(3).unwrap();
    let uid = AssetUid::new(99).unwrap();
    let mut world = World::from_scene(&scene);
    world.start_play();
    world.play_cam.pos = Vec3::new(110., 7., 110.);
    let floor_triangles = [
        [
            Vec3::new(95., 0., 100.),
            Vec3::new(95., 0., 120.),
            Vec3::new(125., 0., 120.),
        ],
        [
            Vec3::new(95., 0., 100.),
            Vec3::new(125., 0., 120.),
            Vec3::new(125., 0., 100.),
        ],
    ];
    let nav = Arc::new(
        crate::nav::bake(
            &floor_triangles,
            &crate::nav::NavBakeConfig {
                radius: 0.35,
                height: 1.8,
                ..Default::default()
            },
        )
        .unwrap(),
    );
    for with_stationary in [false, true] {
        let mut registry = NpcDomain::default();
        let a = registry.spawn(uid, region, 100.).unwrap();
        let b = registry.spawn(uid, region, 100.).unwrap();
        registry
            .set_location(a, 0, region, [106., 0., 110.])
            .unwrap();
        registry
            .set_location(b, 0, region, [114., 0., 110.])
            .unwrap();
        let stationary = if with_stationary {
            let c = registry.spawn(uid, region, 100.).unwrap();
            registry
                .set_location(c, 0, region, [110., 0., 110.])
                .unwrap();
            Some(c)
        } else {
            None
        };
        let runtime = SimulationRuntime::new(world.project.alife, registry);
        let mut living = LivingWorld::new(runtime);
        living.system.navigation = NavigationSystem::from_definitions(
            [region, west, east]
                .into_iter()
                .map(|id| RegionDefinition { id, scene: uid })
                .collect(),
            vec![
                Portal {
                    id: PortalId::new(1).unwrap(),
                    from: region,
                    to: west,
                    exit: [98., 0., 110.],
                    entry: [80., 0., 110.],
                    travel_ticks: 10,
                    allowed_classes: 1,
                    danger_cost: 0,
                    open: true,
                },
                Portal {
                    id: PortalId::new(2).unwrap(),
                    from: region,
                    to: east,
                    exit: [122., 0., 110.],
                    entry: [140., 0., 110.],
                    travel_ticks: 10,
                    allowed_classes: 1,
                    danger_cost: 0,
                    open: true,
                },
            ],
        )
        .unwrap();
        let quantum = living.runtime().clock().tick_micros();
        let bake = bake_region_portals(&living.system.navigation, region, &nav, quantum);
        living.system.navigation.set_bake(bake).unwrap();
        for (id, destination) in [(a, east), (b, west)] {
            let position = living.runtime().registry().get(id).unwrap().position;
            let paths = start_paths(&living.system.navigation, region, position, &nav, quantum);
            living
                .set_destination_from_paths_profile(id, destination, 0, 1, 0, 1000, &paths)
                .unwrap();
        }
        let mut session = SimulationSession::new(living, region);
        session
            .living
            .system
            .residency
            .register(region, uid)
            .unwrap();
        session
            .mark_loaded(region, vec![], Some(nav.clone()))
            .unwrap();
        let ids: Vec<_> = std::iter::once(a)
            .chain(std::iter::once(b))
            .chain(stationary)
            .collect();
        for &id in &ids {
            session.presentation.insert(
                id,
                AgentPresentation {
                    root_height: 1.05,
                    ..Default::default()
                },
            );
        }
        session.templates.insert(
            uid,
            (
                "prefabs/alife_avoidance_fixture.gesp".into(),
                Arc::new(template.clone()),
            ),
        );
        let mut backend = WorldAgentBackend {
            world: &mut world,
            primary: region,
            navmeshes: &session.navmeshes,
            regions: BTreeMap::new(),
            presentation: &session.presentation,
            root_agents: BTreeMap::new(),
            animation_cache: &mut session.animation_cache,
            templates: &mut session.templates,
            initial: true,
            visibility_distance: LodConfig::default().reduced,
        };
        let inputs: Vec<_> = ids
            .iter()
            .map(|&agent| LodInput {
                agent,
                distance: 0.,
                resident: true,
                critical: true,
                visible: false,
                audible: false,
                override_lod: None,
            })
            .collect();
        let results = session
            .living
            .apply_lod(LodConfig::default(), &inputs, &mut backend);
        assert_eq!(results.len(), ids.len());
        assert!(results.iter().all(|(_, r)| r.is_ok()), "{results:?}");
        drop(backend);
        let roots: Vec<_> = ids
            .iter()
            .map(|id| session.living.system.bridge.binding(*id).unwrap().root)
            .collect();
        let mut minimum = f32::MAX;
        let mut took_detour = false;
        for _ in 0..180 {
            session.drive_online(&mut world, 0.05);
            let pa = world.bg_self_pos(roots[0]).unwrap();
            let pb = world.bg_self_pos(roots[1]).unwrap();
            minimum = minimum.min(horizontal(pa - pb).length());
            took_detour |= session.online_paths.values().any(|p| p.detour.is_some());
            if pa.x > 116. && pb.x < 104. {
                break;
            }
        }
        let pa = world.bg_self_pos(roots[0]).unwrap();
        let pb = world.bg_self_pos(roots[1]).unwrap();
        println!(
            "head-on stationary={with_stationary}: a={pa:?} b={pb:?} min_separation={minimum:.3}"
        );
        assert!(took_detour, "avoidance never activated");
        assert!(
            pa.x > 116. && pb.x < 104.,
            "NPCs did not pass: a={pa:?}, b={pb:?}"
        );
        assert!(minimum > 0.55, "NPCs overlapped: min={minimum}");
        if with_stationary {
            let p = world.bg_self_pos(roots[2]).unwrap();
            assert!(
                horizontal(p - Vec3::new(110., 0., 110.)).length() < 0.05,
                "stationary NPC was pushed"
            );
        }
        let entities: Vec<_> = ids
            .iter()
            .flat_map(|id| {
                session
                    .living
                    .system
                    .bridge
                    .binding(*id)
                    .unwrap()
                    .entities
                    .clone()
            })
            .collect();
        world.alife_remove_entities(&entities);
    }
}
