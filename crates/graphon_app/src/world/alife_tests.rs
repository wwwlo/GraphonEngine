use super::*;
#[test]
fn world_region_backend_attach_detach_real_entities(){
    let mut world=World::from_scene(&crate::scene::SceneData::demo());
    world.start_play();
    let before=world.instances.len();
    let mut scene=crate::scene::SceneData::demo();
    scene.objects.truncate(1);
    assert!(!scene.objects.is_empty());
    let id=crate::scene::new_scene_id();
    scene.objects[0].id=id;scene.objects[0].parent=None;scene.objects[0].ragdoll=false;
    scene.objects[0].physics=None;
    scene.groups.clear();scene.lights.clear();scene.cameras.clear();scene.decals.clear();scene.audio.clear();scene.particles.clear();scene.post_volumes.clear();scene.instances.clear();
    scene.navmesh_rel=None;scene.ui_doc=None;scene.fog_volumes.clear();scene.reflection_probes.clear();scene.probe_volumes.clear();scene.physics.joints.clear();scene.objects[0].canvas=None;
    let region=RegionId::new(42).unwrap();
    let mut residency=ResidencyRegistry::default();residency.register(region,AssetUid::new(1).unwrap()).unwrap();
    let t=residency.begin(region,ResidencyState::Loading).unwrap();
    let mut backend=WorldRegionBackend{world:&mut world,nav:None};
    let ready=ReadyRegion::prepare(backend.world,PreparedRegion{scene,nav:None}).unwrap();
    residency.commit_load(t,ready,&mut backend).unwrap();
    assert_eq!(backend.world.instances.len(),before+1);
    assert_eq!(residency.owner(id),Some(region));
    let u=residency.begin(region,ResidencyState::Unloading).unwrap();
    residency.commit_unload(u,&mut backend).unwrap();
    assert_eq!(backend.world.instances.len(),before);
    assert_eq!(residency.owner(id),None);
    assert!(!backend.world.alife_entity_exists(id));
}

#[test]
fn actual_world_prefab_one_hundred_online_offline_cycles(){
    let mut world=World::from_scene(&crate::scene::SceneData::demo());
    world.start_play();
    let before=world.instances.len();let bodies=world.physics_body_count();
    let region=RegionId::new(1).unwrap();let uid=AssetUid::new(99).unwrap();
    let mut scene=crate::scene::SceneData::demo();
    scene.objects.truncate(1);
    let object=&mut scene.objects[0];
    object.parent=None;object.mesh="cube".into();object.pos=[0.;3];object.scale=[1.;3];object.enabled=true;object.ragdoll=false;object.nav_source=false;object.canvas=None;object.behavior_graph.clear();
    object.physics=Some(crate::scene::GesPhysics{body:crate::scene::GesBodyKind::Kinematic,..Default::default()});
    scene.groups.clear();scene.lights.clear();scene.cameras.clear();scene.decals.clear();scene.audio.clear();scene.particles.clear();scene.post_volumes.clear();scene.instances.clear();scene.physics.joints.clear();
    scene.fog_volumes.clear();scene.reflection_probes.clear();scene.probe_volumes.clear();scene.ui_doc=None;
    let floor=[[Vec3::new(100.,0.,100.),Vec3::new(100.,0.,120.),Vec3::new(120.,0.,120.)],[Vec3::new(100.,0.,100.),Vec3::new(120.,0.,120.),Vec3::new(120.,0.,100.)]];
    let nav=Arc::new(crate::nav::bake(&floor,&crate::nav::NavBakeConfig::default()).unwrap());
    let navmeshes=BTreeMap::from([(region,nav)]);
    let mut registry=AgentRegistry::default();
    let id=registry.spawn(uid,region,100.).unwrap();
    registry.set_location(id,0,region,[110.,0.,110.]).unwrap();
    registry.set_health(id,1,65.).unwrap();
    let mut residency=ResidencyRegistry::default();residency.register(region,uid).unwrap();
    let token=residency.begin(region,ResidencyState::Loading).unwrap();residency.finish_load(token,&[]).unwrap();
    let presentation=BTreeMap::from([(id,AgentPresentation{root_height:1.,..Default::default()})]);
    let mut animation_cache=BTreeMap::new();
    let mut templates=BTreeMap::from([(uid,("prefabs/alife_fixture.gesp".into(),Arc::new(scene)))]);
    let mut backend=WorldAgentBackend{world:&mut world,primary:region,navmeshes:&navmeshes,regions:BTreeMap::new(),presentation:&presentation,root_agents:BTreeMap::new(),animation_cache:&mut animation_cache,templates:&mut templates,initial:true};
    let mut bridge=OnlineBridge::default();
    let mut roots=BTreeSet::new();
    for _ in 0..100{
        bridge.materialize(&mut registry,&mut residency,&mut backend,id).unwrap();
        let root=bridge.binding(id).unwrap().root;
        assert!(roots.insert(root));
        assert_eq!(backend.world.instances.len(),before+1);
        assert_eq!(backend.world.physics_body_count(),bodies+1);
        assert_eq!(bridge.agent_for(root),Some(id));
        bridge.dematerialize(&mut registry,&mut residency,&mut backend,id).unwrap();
        assert_eq!(backend.world.instances.len(),before);
        assert_eq!(backend.world.physics_body_count(),bodies);
        assert!(bridge.is_empty());
        assert_eq!(registry.get(id).unwrap().health,65.);
        assert_eq!(registry.get(id).unwrap().life,LifeState::Unmaterialized);
    }
}
