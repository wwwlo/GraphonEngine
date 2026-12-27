use super::*;
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("graphon-fog-{}", asset_ids::new_uid()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        if self.0.starts_with(std::env::temp_dir()) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}
fn fixture_field(rev: u64) -> FogFieldSnapshot {
    codec::encode(
        1,
        rev,
        [2; 3],
        FogFieldFormat::R8Unorm,
        &[0., 1., 2., 3., 4., 5., 6., 7.],
    )
    .unwrap()
}
#[test]
fn immutable_staging_and_collision_retain_old_file_without_partial_publish() {
    let tmp = Temp::new();
    let root = &tmp.0;
    let mut reg = AssetRegistry::empty();
    let f = Staged::new(root, fixture_field(7))
        .unwrap()
        .publish(root, &mut reg)
        .unwrap();
    let path = root.join(reg.path_of(f.uid).unwrap());
    let before = fs::read(&path).unwrap();
    let mut pending = Staged::new(root, fixture_field(9)).unwrap();
    let abandoned = pending.path.clone();
    pending.rel = reg.path_of(f.uid).unwrap().to_string();
    assert!(pending.publish(root, &mut reg).is_err());
    assert!(!abandoned.exists());
    assert_eq!(fs::read(&path).unwrap(), before);
    let pending = Staged::new(root, fixture_field(11)).unwrap();
    let abandoned = pending.path.clone();
    drop(pending);
    assert!(!abandoned.exists());
    assert_eq!(fs::read(&path).unwrap(), before);
}
#[test]
fn packaged_uid_blob_roundtrip_without_source_or_meta_and_isolated_corruption() {
    use crate::build::{
        collect::{BuildEntry, BuildPlan},
        uids,
    };
    let t = Temp::new();
    let src = t.0.join("source");
    let player = t.0.join("player");
    let runtime = player.join("data/assets");
    let mut reg = AssetRegistry::empty();
    let a = Staged::new(&src, fixture_field(41))
        .unwrap()
        .publish(&src, &mut reg)
        .unwrap();
    let b = Staged::new(&src, fixture_field(51))
        .unwrap()
        .publish(&src, &mut reg)
        .unwrap();
    let mut plan = BuildPlan::default();
    for f in [&a, &b] {
        let rel = reg.path_of(f.uid).unwrap();
        let file = src.join(rel);
        let dst = runtime.join(runtime_rel(f.uid));
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        fs::copy(&file, dst).unwrap();
        plan.entries.push(BuildEntry {
            src: asset_ids::meta_path_of(&file),
            dst: format!("{rel}.meta"),
        });
    }
    assert_eq!(uids::write(&player, &plan).unwrap(), 2);
    let map = fs::read_to_string(player.join("data/uids.map")).unwrap();
    let readonly = AssetRegistry::from_uids(&map).unwrap();
    assert_eq!(
        load_registered(&runtime, &readonly, a.uid, 41, false)
            .unwrap()
            .data,
        a.data
    );
    assert!(!runtime.join(reg.path_of(a.uid).unwrap()).exists());
    assert!(!asset_ids::meta_path_of(&runtime.join(reg.path_of(a.uid).unwrap())).exists());
    fs::write(runtime.join(runtime_rel(a.uid)), b"bad").unwrap();
    assert!(load_registered(&runtime, &readonly, a.uid, 41, false).is_err());
    assert_eq!(
        load_registered(&runtime, &readonly, b.uid, 51, false)
            .unwrap()
            .data,
        b.data
    );
    assert!(load_registered(&runtime, &readonly, b.uid, 52, false).is_err());
    assert!(load_registered(&runtime, &readonly, b.uid + 1, 51, false).is_err());
}

fn job_fixture() -> (World, u64, u64) {
    use crate::{
        scene::{FogBakeRule, FogRuleMode},
        world::FogVolumeNode,
    };
    use glam::{Mat4, Vec3};
    let mut w = World::from_scene(&SceneData::empty());
    let source = w.spawn_gameplay_object("Static box", "cube", Mat4::IDENTITY, None);
    w.tags_of_mut(source).unwrap().push("fog.fixture".into());
    let id = asset_ids::new_uid();
    let mut node = FogVolumeNode::default();
    node.id = id;
    node.name = "Regression fog volume".into();
    node.half_extents = Vec3::splat(2.0);
    node.medium.mode = FogMediumMode::BakedVolume;
    node.medium.bake.resolution = [8; 3];
    node.medium.bake.rules = vec![FogBakeRule {
        tags: vec!["fog.fixture".into()],
        mode: FogRuleMode::AroundSurface,
        distance: 0.5,
        density: 1.,
        ..Default::default()
    }];
    w.fog_volume_nodes.push(node);
    w.recompute_hierarchy();
    w.touch();
    (w, id, source)
}
fn finish_job(
    jobs: &mut FogBakeJobs,
    w: &mut World,
    id: u64,
    session: u64,
) -> Vec<(u64, crate::world::FogVolumeNode)> {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let ops = jobs.poll(w, session);
        if !matches!(jobs.status(w, id), FogBakeStatus::Running { .. }) {
            return ops;
        }
        assert!(std::time::Instant::now() < end, "fog worker timed out");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}
#[test]
fn actual_editor_bake_cancel_stale_and_scene_switch_preserve_previous() {
    let t = Temp::new();
    let (mut w, id, source) = job_fixture();
    let mut jobs = FogBakeJobs::in_root(&t.0);
    start_job(&mut jobs, &w, id, 1);
    let changed = finish_job(&mut jobs, &mut w, id, 1);
    assert_eq!(changed.len(), 1);
    assert_eq!(jobs.status(&w, id), FogBakeStatus::Ready);
    let first = w.fog_volume_nodes[0].field.clone().unwrap();
    let saved = w.fog_volume_nodes[0].medium.bake.clone();
    start_job(&mut jobs, &w, id, 1);
    jobs.cancel(id);
    jobs.poll(&mut w, 1);
    assert_eq!(w.fog_volume_nodes[0].field.as_ref(), Some(&first));
    start_job(&mut jobs, &w, id, 1);
    w.tags_of_mut(source).unwrap().clear();
    w.touch();
    assert!(finish_job(&mut jobs, &mut w, id, 1).is_empty());
    assert_eq!(w.fog_volume_nodes[0].medium.bake, saved);
    w.tags_of_mut(source).unwrap().push("fog.fixture".into());
    w.touch();
    start_job(&mut jobs, &w, id, 1);
    assert!(jobs.poll(&mut w, 2).is_empty());
    assert_eq!(w.fog_volume_nodes[0].field.as_ref(), Some(&first));
}
#[test]
fn build_collect_enabled_missing_and_stale_fail_with_scene_node_context() {
    let t = Temp::new();
    let root = t.0.join("assets");
    fs::create_dir_all(root.join("scenes")).unwrap();
    let (mut w, id, source) = job_fixture();
    let scene_rel = "scenes/fog.ges";
    let path = root.join(scene_rel);
    let save = |world: &World| {
        fs::write(
            &path,
            SceneData::from_world(world)
                .to_ges_string(Some(&world.assets))
                .unwrap(),
        )
        .unwrap()
    };
    let mut p = crate::project::ProjectSettings::default();
    p.scenes.push(crate::scene::GesRef {
        uid: 0,
        path: scene_rel.into(),
    });
    save(&w);
    let err = crate::build::collect::collect(&p, &root).unwrap_err();
    assert!(
        err.contains(scene_rel) && err.contains("Regression fog volume"),
        "{err}"
    );
    let mut jobs = FogBakeJobs::in_root(&root);
    start_job(&mut jobs, &w, id, 1);
    assert_eq!(finish_job(&mut jobs, &mut w, id, 1).len(), 1);
    save(&w);
    let plan = crate::build::collect::collect(&p, &root).unwrap();
    let uid = w.fog_volume_nodes[0].medium.bake.baked_uid;
    assert!(plan.contains_dst(&runtime_rel(uid)));
    assert!(crate::build::uids::rows(&plan)
        .iter()
        .any(|(rel, uid0)| *uid0 == uid && rel.ends_with(".gefog")));
    w.tags_of_mut(source).unwrap().clear();
    w.touch();
    save(&w);
    let err = crate::build::collect::collect(&p, &root).unwrap_err();
    assert!(
        err.contains(scene_rel) && err.contains("Regression fog volume") && err.contains("stale"),
        "{err}"
    );
    w.local_fog_enabled = false;
    save(&w);
    assert!(crate::build::collect::collect(&p, &root).is_ok());
}

fn start_job(jobs: &mut FogBakeJobs, w: &World, id: u64, session: u64) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match jobs.start(w, id, session) {
            Ok(()) => return,
            Err(e)
                if e.contains("cancellation still finishing")
                    && std::time::Instant::now() < end =>
            {
                std::thread::sleep(std::time::Duration::from_millis(2))
            }
            Err(e) => panic!("{e}"),
        }
    }
}
#[test]
fn gpu_asset_budgets_are_consistent_with_renderer_limits() {
    assert_eq!(
        codec::payload_len([256; 3], FogFieldFormat::R16Float).unwrap(),
        32 << 20
    );
    assert!(codec::payload_len([512; 3], FogFieldFormat::R8Unorm)
        .unwrap_err()
        .contains("GPU field budget"));
    let mut budget = FieldBudget::default();
    for uid in 1..=4 {
        budget.add(uid, 1, 16 << 20).unwrap();
    }
    budget.add(2, 1, 16 << 20).unwrap();
    assert!(budget.add(5, 1, 1).is_err());
    let mut bytes = FieldBudget::default();
    bytes.add(1, 1, 32 << 20).unwrap();
    bytes.add(2, 1, 32 << 20).unwrap();
    assert!(bytes.add(3, 1, 1).is_err());
}
