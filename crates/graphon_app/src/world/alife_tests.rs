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
    scene.navmesh_rel=None;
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
