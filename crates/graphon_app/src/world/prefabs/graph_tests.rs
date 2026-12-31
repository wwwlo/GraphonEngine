use super::graph::*;
use crate::{asset_ids::AssetRegistry, scene::*};
use std::path::PathBuf;
struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "graphon-prefab-dag-{}-{}",
            std::process::id(),
            new_scene_id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn put(&self, path: &str, bytes: impl AsRef<[u8]>) {
        std::fs::write(self.0.join(path), bytes).unwrap()
    }
    fn resolve(&self, path: &str) -> Result<ResolvedPrefab, String> {
        resolve_at(&AssetRegistry::empty(), &self.0, &r(path))
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn r(p: &str) -> GesRef {
    GesRef {
        uid: 0,
        path: p.into(),
    }
}
fn group(id: u64) -> GesNode {
    GesNode::bare(id, "group", GesKind::Group, Default::default())
}
fn inst(id: u64, path: &str) -> GesNode {
    let mut n = group(id);
    n.kind = GesKind::Instance;
    n.instance = Some(GesInstance {
        source: r(path),
        patches: vec![],
    });
    n
}
fn wire(nodes: Vec<GesNode>) -> Vec<u8> {
    let mut doc = SceneData::empty().to_ges(None);
    doc.nodes = nodes;
    serde_yaml_ng::to_string(&doc).unwrap().into_bytes()
}
fn name(id: u64, s: &str) -> GesPatch {
    GesPatch::Set {
        node: id,
        prop: "name".into(),
        value: s.into(),
    }
}
#[test]
fn variant_nested_namespaces_survive_reordering_and_reload() {
    let root = Root::new();
    root.put("leaf.gesp", wire(vec![group(8), group(9)]));
    root.put(
        "variant.gesp",
        variant_bytes(&r("leaf.gesp"), &[name(8, "custom")]).unwrap(),
    );
    root.put(
        "house.gesp",
        wire(vec![inst(22, "variant.gesp"), inst(33, "variant.gesp")]),
    );
    for rev in 0..2 {
        let res = root.resolve("house.gesp").unwrap();
        assert_eq!(res.dependencies.len(), 3);
        assert_eq!(res.template.groups.len(), 6);
        for holder in [22, 33] {
            let child = res
                .template
                .groups
                .iter()
                .find(|g| g.id == derived_id(holder, 8))
                .unwrap();
            assert_eq!(child.parent, Some(holder));
            assert_eq!(child.name, "custom");
        }
        if rev == 0 {
            root.put("leaf.gesp", wire(vec![group(9), group(8)]));
        }
    }
    let index = crate::refs_index::RefsIndex::build(&root.0);
    assert!(index
        .uses_of("variant.gesp")
        .contains(&"leaf.gesp".to_owned()));
}
#[test]
fn mixed_cycles_missing_dependencies_id_collisions_and_invalid_variants_fail_closed() {
    let root = Root::new();
    root.put("house.gesp", wire(vec![inst(2, "variant.gesp")]));
    root.put(
        "variant.gesp",
        variant_bytes(&r("house.gesp"), &[]).unwrap(),
    );
    assert!(root.resolve("house.gesp").is_err());
    root.put(
        "variant.gesp",
        variant_bytes(&r("missing.gesp"), &[]).unwrap(),
    );
    assert!(root.resolve("house.gesp").is_err());
    root.put("variant.gesp", wire(vec![group(8)]));
    root.put(
        "house.gesp",
        wire(vec![inst(2, "variant.gesp"), group(derived_id(2, 8))]),
    );
    assert!(root.resolve("house.gesp").is_err());
    root.put(
        "house.gesp",
        variant_bytes(&r("variant.gesp"), &[name(999, "stale")]).unwrap(),
    );
    assert!(root.resolve("house.gesp").is_err());
    assert!(root.resolve("../outside.gesp").is_err());
}
#[test]
fn editing_variant_preserves_base_unmodeled_overlay_fields_and_authored_structure() {
    let root = Root::new();
    let leaf = wire(vec![group(8)]);
    root.put("leaf.gesp", &leaf);
    let mut orig: serde_yaml_ng::Value =
        serde_yaml_ng::from_slice(&variant_bytes(&r("leaf.gesp"), &[]).unwrap()).unwrap();
    orig["prefab_variant"]["future"] = "retain".into();
    let raw = serde_yaml_ng::to_string(&orig).unwrap();
    let changed = write_variant_property(raw.as_bytes(), &name(8, "modified"))
        .unwrap()
        .unwrap();
    root.put("variant.gesp", &changed);
    assert_eq!(
        root.resolve("variant.gesp").unwrap().template.groups[0].name,
        "modified"
    );
    assert_eq!(std::fs::read(root.0.join("leaf.gesp")).unwrap(), leaf);
    let saved: serde_yaml_ng::Value = serde_yaml_ng::from_slice(&changed).unwrap();
    assert_eq!(
        saved["prefab_variant"]["future"],
        orig["prefab_variant"]["future"]
    );
    assert!(is_composite(&changed).unwrap());
    assert!(!is_composite(&leaf).unwrap());
}
#[test]
fn raw_nested_parent_and_child_grandchild_keep_their_authored_links() {
    let root = Root::new();
    root.put("leaf.gesp", wire(vec![group(8)]));
    let mut parent = group(100);
    parent.children.push(inst(22, "leaf.gesp"));
    root.put("house.gesp", wire(vec![parent]));
    let resolved = root.resolve("house.gesp").unwrap();
    let find = |id| {
        resolved
            .template
            .groups
            .iter()
            .find(|g| g.id == id)
            .unwrap()
            .parent
    };
    assert_eq!(find(22), Some(100));
    assert_eq!(find(derived_id(22, 8)), Some(22));
    let mut invalid = inst(22, "leaf.gesp");
    invalid.children.push(group(500));
    root.put("house.gesp", wire(vec![invalid]));
    assert!(root.resolve("house.gesp").is_err());
}
#[test]
fn invalid_properties_do_not_get_silently_removed_and_equal_values_succeed() {
    let root = Root::new();
    root.put("leaf.gesp", wire(vec![group(8)]));
    for (prop, value) in [
        ("stale.key", serde_yaml_ng::Value::from("new")),
        ("transform.pos", false.into()),
    ] {
        let patch = GesPatch::Set {
            node: 8,
            prop: prop.into(),
            value,
        };
        let raw = variant_bytes(&r("leaf.gesp"), &[patch]).unwrap();
        root.put("variant.gesp", &raw);
        assert!(root.resolve("variant.gesp").err().unwrap().contains(prop));
        assert_eq!(std::fs::read(root.0.join("variant.gesp")).unwrap(), raw);
    }
    root.put(
        "variant.gesp",
        variant_bytes(&r("leaf.gesp"), &[name(8, "group")]).unwrap(),
    );
    assert_eq!(
        root.resolve("variant.gesp").unwrap().template.groups[0].name,
        "group"
    );
}
#[test]
fn uid_wins_over_stale_path_conflict_fails_and_upsert_retains_extensions() {
    let root = Root::new();
    root.put("current.gesp", wire(vec![group(8)]));
    let mut reg = AssetRegistry::empty();
    reg.upsert_record(&root.0, "current.gesp", 1001);
    let renamed = GesRef {
        uid: 1001,
        path: "outdated.gesp".into(),
    };
    assert!(resolve_at(&reg, &root.0, &renamed).is_ok());
    let conflict = GesRef {
        uid: 2001,
        path: "current.gesp".into(),
    };
    assert!(resolve_at(&reg, &root.0, &conflict).is_err());
    let raw = variant_bytes(&renamed, &[name(8, "v1")]).unwrap();
    let mut data: serde_yaml_ng::Value = serde_yaml_ng::from_slice(&raw).unwrap();
    data["prefab_variant"]["patches"][0]["future_field"] = 42.into();
    let raw = serde_yaml_ng::to_string(&data).unwrap();
    let next = write_variant_property(raw.as_bytes(), &name(8, "v2"))
        .unwrap()
        .unwrap();
    let next: serde_yaml_ng::Value = serde_yaml_ng::from_slice(&next).unwrap();
    let patches = next["prefab_variant"]["patches"].as_sequence().unwrap();
    assert_eq!(patches.len(), 1);
    assert_eq!(patches[0]["future_field"].as_i64(), Some(42));
    assert_eq!(patches[0]["value"].as_str(), Some("v2"));
}

#[test]
fn variant_inherits_packed_unless_explicitly_disabled() {
    let root = Root::new();
    let mut base: serde_yaml_ng::Value = serde_yaml_ng::from_slice(&wire(vec![group(8)])).unwrap();
    base["scene"]["prefab_packed"] = true.into();
    root.put("base.gesp", serde_yaml_ng::to_string(&base).unwrap());
    let bytes = variant_bytes(&r("base.gesp"), &[]).unwrap();
    root.put("v.gesp", &bytes);
    assert!(root.resolve("v.gesp").unwrap().template.prefab_packed);
    let mut overlay: serde_yaml_ng::Value = serde_yaml_ng::from_slice(&bytes).unwrap();
    overlay["scene"]["prefab_packed"] = false.into();
    root.put("v.gesp", serde_yaml_ng::to_string(&overlay).unwrap());
    assert!(!root.resolve("v.gesp").unwrap().template.prefab_packed);
}
