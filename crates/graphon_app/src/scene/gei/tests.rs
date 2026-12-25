use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "graphon-gei-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn scene(&self, name: &str) -> PathBuf {
        self.0.join("assets/scenes").join(format!("{name}.ges"))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn point(x: f32, v: u16) -> GesGrassPoint {
    GesGrassPoint {
        pos: [x, -0., -x],
        normal: [0.3, 0.9, -0.1],
        scale: 0.72,
        variant: v,
    }
}
fn source() -> SceneData {
    let mut s = SceneData::empty();
    let mut owner = SceneData::demo().objects.remove(0);
    owner.id = 992;
    owner.parent = None;
    let mut ty=super::super::convert::scene_scatter_host(
  &serde_yaml_ng::from_str::<GesScatterHost>("types:\n- variants:\n  - mesh: {path: 'm/Grass.gem'}\n  - mesh: {path: 'n/Grass.gem'}\n  variant_weights: [0.2, 0.8]\nlayers: [{type_index: 0}]").unwrap(), &AssetRegistry::empty(),&mut vec![]);
    ty.layers[0].points = vec![point(12., 1), point(-9., 0), point(1., 1)];
    ty.layers[0].procedural_tiles.push(Default::default());
    owner.scatter = Some(ty);
    owner.grass = Some(GesGrassField {
        points: vec![point(8.25, 0)],
    });
    s.scatter_fields.push(SceneScatterField {
        owner,
        basis: Mat4::from_translation(Vec3::new(33., 2., -7.)).to_cols_array(),
        seed_id: 77,
    });
    s
}
fn save(s: &SceneData, p: &Path) {
    s.save_ges(p.to_str().unwrap(), None).unwrap();
}
fn load(p: &Path) -> Result<SceneData, String> {
    SceneData::load(p.to_str().unwrap(), &AssetRegistry::empty())
}
fn manifest(p: &Path) -> GesDocument {
    serde_yaml_ng::from_str(&fs::read_to_string(p).unwrap()).unwrap()
}
fn points(s: &SceneData) -> &[GesGrassPoint] {
    &s.scatter_fields[0].owner.scatter.as_ref().unwrap().layers[0].points
}
fn bytes(p: &Path) -> Vec<u8> {
    fs::read(p).unwrap()
}

#[test]
fn first_paint_is_not_a_scene_save_and_round_trip_preserves_order() {
    let t = Temp::new();
    let path = t.scene("Лес");
    let s = source();
    save(&SceneData::empty(), &path);
    let clean = bytes(&path);
    stage_first_paint(
        path.to_str().unwrap(),
        &s.scatter_fields,
        &AssetRegistry::empty(),
    )
    .unwrap();
    let dir = t.0.join("assets/instance/Лес");
    assert!(dir.join("Grass.gei").is_file());
    assert!(dir.join("blade.gei").is_file());
    assert_eq!(clean, bytes(&path));
    assert!(load(&path).unwrap().scatter_fields.is_empty());
    save(&s, &path);
    let doc = manifest(&path);
    assert_eq!(doc.instance_files.len(), 3);
    assert!(!fs::read_to_string(&path).unwrap().contains("points:"));
    let restored = load(&path).unwrap();
    assert_eq!(restored.scatter_fields, s.scatter_fields);
    assert!(points(&restored)
        .iter()
        .all(|p| p.pos[1].to_bits() == (-0f32).to_bits()));
    assert!(
        SceneData::from_ges_str(&fs::read_to_string(&path).unwrap(), &AssetRegistry::empty())
            .is_err()
    );
    let mut occupied = HashSet::from([992]);
    let add = SceneData::load_with_used(
        path.to_str().unwrap(),
        &AssetRegistry::empty(),
        &mut occupied,
    )
    .unwrap();
    assert_ne!(add.scatter_fields[0].owner.id, 992);
    assert_eq!(points(&add), points(&s));
    let (info, refs) =
        index_document(&fs::read_to_string(&path).unwrap(), &AssetRegistry::empty()).unwrap();
    assert_eq!(refs, doc.instance_files);
    assert!(points(&info).is_empty());
    let index = crate::refs_index::RefsIndex::build(&t.0.join("assets"));
    for r in &refs {
        assert!(index
            .users_of(&r.path)
            .contains(&"scenes/Лес.ges".to_owned()));
    }
}

#[test]
fn revisions_survive_copy_save_as_failed_save_and_partial_tail() {
    let t = Temp::new();
    let p = t.scene("Grass Scene");
    let q = t.scene("sub/Grass Scene");
    let mut s = source();
    save(&s, &p);
    fs::create_dir_all(q.parent().unwrap()).unwrap();
    fs::copy(&p, &q).unwrap();
    let raw = bytes(&p);
    let old = manifest(&p);
    let base = t.0.join("assets");
    let packs: Vec<_> = old
        .instance_files
        .iter()
        .map(|r| (base.join(&r.path), bytes(&base.join(&r.path))))
        .collect();
    save(&s, &p);
    assert_eq!(bytes(&p), raw);
    for (path, b) in &packs {
        assert_eq!(bytes(path), *b);
    }
    let before = points(&s).to_vec();
    s.scatter_fields[0].owner.scatter.as_mut().unwrap().layers[0]
        .points
        .push(point(44., 1));
    save(&s, &p);
    assert_eq!(points(&load(&q).unwrap()), before);
    assert_eq!(points(&load(&p).unwrap()), points(&s));
    for (path, b) in &packs {
        assert!(bytes(path).starts_with(b));
    }
    let copy = load(&q).unwrap();
    save(&copy, &q);
    let fork = manifest(&q);
    assert!(fork
        .instance_files
        .iter()
        .all(|r| !old.instance_files.iter().any(|o| o.path == r.path)));
    assert_eq!(points(&load(&q).unwrap()), before);
    let now = bytes(&p);
    s.scatter_fields[0].owner.scatter.as_mut().unwrap().layers[0].points[0].scale = f32::NAN;
    assert!(s.save_ges(p.to_str().unwrap(), None).is_err());
    assert_eq!(bytes(&p), now);
    // Unpublished tail, e.g. process exit between writing bytes and publishing YAML.
    use std::io::Write;
    let file = &packs[0].0;
    fs::OpenOptions::new()
        .append(true)
        .open(file)
        .unwrap()
        .write_all(b"partial")
        .unwrap();
    assert_eq!(points(&load(&p).unwrap()).len(), 4);
}

#[test]
fn bad_paths_missing_files_invalid_range_checksum_and_version_fail_closed() {
    let t = Temp::new();
    let p = t.scene("safe");
    save(&source(), &p);
    let orig = manifest(&p);
    let db = t.0.join("assets");
    for path in [
        "../other.gei",
        "instance/../foo.gei",
        "instance/safe/a:stream.gei",
        "instance/safe/CON.gei",
        "instance/x/y/z.gei",
        "C:/temp/file.gei",
    ] {
        let mut doc = orig.clone();
        doc.instance_files[0].path = path.into();
        fs::write(&p, serde_yaml_ng::to_string(&doc).unwrap()).unwrap();
        assert!(load(&p).is_err(), "{path}");
    }
    for field in 0..5 {
        let mut doc = orig.clone();
        let r = &mut doc.instance_files[0];
        match field {
            0 => r.offset = u64::MAX,
            1 => r.count = u32::MAX,
            2 => r.checksum ^= 1,
            3 => r.mesh_key ^= 1,
            _ => r.path = "instance/safe/missing.gei".into(),
        }
        fs::write(&p, serde_yaml_ng::to_string(&doc).unwrap()).unwrap();
        assert!(load(&p).is_err());
    }
    fs::write(&p, serde_yaml_ng::to_string(&orig).unwrap()).unwrap();
    let r = &orig.instance_files[0];
    let file = db.join(&r.path);
    let original = bytes(&file);
    for i in [4usize, (r.offset + 16) as usize] {
        let mut b = original.clone();
        b[i] ^= 31;
        fs::write(&file, b).unwrap();
        assert!(load(&p).is_err());
    }
    fs::write(&file, &original[..original.len() - 1]).unwrap();
    assert!(load(&p).is_err());
}

#[test]
fn build_collects_extents_and_browser_protects_or_retargets_references() {
    let t = Temp::new();
    let path = t.scene("inst");
    let root = t.0.join("assets");
    let s = source();
    save(&s, &path);
    let mut project = crate::project::ProjectSettings::default();
    project.scenes = vec![GesRef {
        path: "scenes/inst.ges".into(),
        uid: 0,
    }];
    let doc = manifest(&path);
    let r = &doc.instance_files[0];
    let plan = crate::build::collect::collect(&project, &root).unwrap();
    for f in &doc.instance_files {
        assert!(plan.contains_dst(&f.path), "build skipped {}", f.path);
    }
    let err = crate::content_browser::fs_delete_file(&root, &r.path).unwrap_err();
    assert!(err.contains("scenes/inst.ges"), "{err}");
    assert!(
        crate::content_browser::fs_delete_folder(&root, "instance/inst")
            .unwrap_err()
            .contains("scenes/inst.ges")
    );
    let idx = crate::refs_index::RefsIndex::build(&root);
    let new =
        crate::content_browser::rename_entry_in(&root, &idx, &r.path, "renamed.gei", &[]).unwrap();
    assert!(new.ends_with("/renamed.gei"));
    assert_eq!(points(&load(&path).unwrap()), points(&s));
    let doc = manifest(&path);
    assert!(doc.instance_files.iter().any(|f| f.path == new));
}

#[test]
fn offline_legacy_save_preserves_composed_basis_and_host_material() {
    let t = Temp::new();
    let path = t.scene("legacy");
    let mut old = SceneData::empty();
    let mut node = SceneData::demo().objects.remove(0);
    node.id = 1234;
    node.parent = Some(765);
    node.pos = [3., 7., -4.];
    node.scale = [1.5, -1., 2.];
    node.rot_x = 0.28;
    node.grass = Some(GesGrassField {
        points: vec![point(1.25, 0), point(-6.5, 0)],
    });
    node.material.albedo = [0.35, 0.12, 0.83];
    let mut doc = old.to_ges(None);
    let mut group = GesNode::bare(
        765,
        "parent",
        GesKind::Group,
        GesTransform {
            pos: [-10., 2., 8.],
            rot_x: 0.,
            rot_y: 0.51,
            rot_z: -0.65,
            scale: [2., -3., 0.75],
        },
    );
    group
        .children
        .push(super::super::convert::scatter_owner_node(
            &node,
            None,
            vec![],
            None,
        ));
    doc.nodes = vec![group];
    old = SceneData::from_ges(doc, &AssetRegistry::empty()).unwrap();
    let world = World::from_scene(&old);
    let prev = SceneData::authored_scatter_fields(&world);
    save(&old, &path);
    let new = load(&path).unwrap();
    assert!(new.objects[0].grass.is_none());
    assert_eq!(new.scatter_fields.len(), 1);
    assert_eq!(new.scatter_fields[0].seed_id, 1234);
    assert_eq!(new.scatter_fields[0].basis, prev[0].basis);
    assert_eq!(new.scatter_fields[0].owner.grass, prev[0].owner.grass);
    assert_eq!(
        new.scatter_fields[0].owner.material.albedo,
        old.objects[0].material.albedo
    );
    assert!(manifest(&path).nodes[0].children[0]
        .mesh
        .as_ref()
        .unwrap()
        .grass
        .is_none());
    assert!(!fs::read_to_string(path).unwrap().contains("points:"));
}

#[test]
fn empty_or_unnamed_scene_does_not_create_any_pack() {
    let t = Temp::new();
    let p = t.scene("blank");
    save(&SceneData::empty(), &p);
    stage_first_paint("", &source().scatter_fields, &AssetRegistry::empty()).unwrap();
    assert!(!t.0.join("assets/instance").exists());
    assert!(manifest(&p).instance_files.is_empty());
}
