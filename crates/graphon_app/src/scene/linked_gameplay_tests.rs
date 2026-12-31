use super::*;
use std::fs;

struct Fixture {
    root: PathBuf,
}
impl Fixture {
    const GRAPH:&'static str="version: 2\nname: Lever\nvars: [{name: speed, value: 2.5}, {name: private, value: true}]\ncomponent_fields: {speed: {label: Speed, min: 0.0, max: 10.0, formerly: [velocity, old_speed]}}\n";
    const DESC: &'static str = "name: Lever\nbehavior: {uid: 47, path: behaviors/lever.geb}\n";
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "graphon-linked-schema-{}-{}",
            std::process::id(),
            crate::asset_ids::new_uid()
        ));
        fs::create_dir_all(root.join("gameplay_components")).unwrap();
        fs::create_dir_all(root.join("behaviors")).unwrap();
        let f = Self { root };
        f.write("gameplay_components/Lever.gcs", Self::DESC);
        f.write(
            "gameplay_components/Lever.gcs.meta",
            "uid: 71\nkind: GameplaySchema\n",
        );
        f.write("behaviors/lever.geb", Self::GRAPH);
        f.write("behaviors/lever.geb.meta", "uid: 47\nkind: BehaviorGraph\n");
        f
    }
    fn write(&self, path: &str, s: &str) {
        fs::write(self.root.join(path), s).unwrap();
    }
    fn load(&self) -> GameplaySchemaRegistry {
        GameplaySchemaRegistry::load_dir(&self.root.join("gameplay_components")).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn linked_schema_projects_exported_fields_and_serializes_only_the_link() {
    let f = Fixture::new();
    let registry = f.load();
    assert_eq!(registry.schema_ref("Lever").unwrap().uid, 71);
    assert_eq!(registry.instantiate("Lever"), Some(GameplayFields::new()));
    let defaults = registry
        .resolved_fields("Lever", &GameplayFields::new())
        .unwrap();
    assert_eq!(
        defaults,
        GameplayFields::from([("speed".into(), GameplayValue::Float(2.5))])
    );
    let schema = &registry.schemas["Lever"];
    let field = &schema.properties["speed"];
    assert_eq!(
        (field.label.as_str(), field.min, field.max),
        ("Speed", Some(0.0), Some(10.0))
    );
    let text = schema.to_gcs_string().unwrap();
    assert!(text.contains("behavior:") && !text.contains("properties:") && !text.contains("speed"));
    assert_eq!(
        fs::read_to_string(f.root.join("gameplay_components/Lever.gcs")).unwrap(),
        Fixture::DESC
    );
    assert_eq!(registry.bound_graph("Lever").unwrap().vars.len(), 2);
}

#[test]
fn uid_rename_rebuilds_exports_and_preserves_overrides_and_unknown_data() {
    let f = Fixture::new();
    let old = f.load();
    let rel = "behaviors/moved.geb";
    fs::rename(f.root.join("behaviors/lever.geb"), f.root.join(rel)).unwrap();
    fs::rename(
        f.root.join("behaviors/lever.geb.meta"),
        f.root.join(format!("{rel}.meta")),
    )
    .unwrap();
    f.write(
        rel,
        &Fixture::GRAPH
            .replace("speed", "rate")
            .replace("velocity, old_rate", "speed, old_speed"),
    );
    f.write("behaviors/lever.geb", "invalid .geb with recycled path");
    f.write("behaviors/lever.geb.meta", "uid: 12\nkind: BehaviorGraph\n");
    let new = f.load();
    assert_eq!(new.bound_behavior("Lever").unwrap().path, rel);
    let mut raw = GameplayFields::from([
        ("future".into(), GameplayValue::Int(17)),
        ("speed".into(), GameplayValue::Float(4.0)),
    ]);
    assert_eq!(
        new.runtime_fields("Lever", &raw).unwrap(),
        BTreeMap::from([("rate".into(), BgValue::F32(4.0))])
    );
    assert_eq!(
        old.runtime_fields("Lever", &raw).unwrap()["speed"],
        BgValue::F32(4.0)
    );
    assert_eq!(raw["future"], GameplayValue::Int(17));
    raw.insert("old_speed".into(), GameplayValue::Float(3.0));
    assert!(
        new.runtime_fields("Lever", &raw).is_err(),
        "ambiguous historical fields"
    );
    raw.insert("rate".into(), GameplayValue::Float(6.0));
    assert_eq!(
        new.runtime_fields("Lever", &raw).unwrap()["rate"],
        BgValue::F32(6.0)
    );
    raw.insert("rate".into(), GameplayValue::Float(12.0));
    assert!(new.runtime_fields("Lever", &raw).is_err());
    raw.insert("rate".into(), GameplayValue::Bool(true));
    assert!(new.runtime_fields("Lever", &raw).is_err());
}

#[test]
fn unknown_duplicate_malformed_or_wrong_kind_graph_never_runs() {
    let f = Fixture::new();
    let fail = || {
        let r = f.load();
        assert!(r.is_linked("Lever"));
        assert!(r.diagnostic("Lever").is_some());
        assert!(r.bound_behavior("Lever").is_none());
        assert!(r.instantiate("Lever").is_none());
    };
    f.write("behaviors/lever.geb.meta", "uid: 41\nkind: BehaviorGraph\n");
    fail();
    fs::remove_file(f.root.join("behaviors/lever.geb.meta")).unwrap();
    fail();
    f.write("behaviors/lever.geb.meta", "uid: 47\nkind: Texture\n");
    fail();
    f.write("behaviors/lever.geb.meta", "uid: 47\nkind: BehaviorGraph\n");
    f.write("behaviors/lever.geb", "version: 1\n");
    fail();
    f.write("behaviors/lever.geb", Fixture::GRAPH);
    f.write("behaviors/copy.geb", Fixture::GRAPH);
    f.write("behaviors/copy.geb.meta", "uid: 47\nkind: BehaviorGraph\n");
    fail();
    fs::remove_file(f.root.join("behaviors/copy.geb")).unwrap();
    f.write(
        "gameplay_components/Lever.gcs",
        &format!(
            "{}properties: {{extra: {{default: {{kind: bool, data: true}}}}}}",
            Fixture::DESC
        ),
    );
    fail();
    f.write(
        "gameplay_components/Lever.gcs",
        &Fixture::DESC.replace("behaviors/lever.geb", "../outside.geb"),
    );
    fail();
    f.write(
        "gameplay_components/Lever.gcs",
        &Fixture::DESC.replace("47", "0"),
    );
    fail();
}

#[test]
fn old_lock_fixture_remains_data_only_and_round_trips() {
    let f = Fixture::new();
    let yaml = include_str!("../../../../assets/gameplay_components/Lock.gcs");
    f.write("gameplay_components/Lock.gcs", yaml);
    let r = f.load();
    let schema = &r.schemas["Lock"];
    assert!(!r.is_linked("Lock"));
    assert_eq!(r.diagnostic("Lock"), None);
    assert!(r.bound_graph("Lock").is_none());
    assert_eq!(r.instantiate("Lock").unwrap(), schema.defaults());
    assert_eq!(
        r.instantiate("Lock").unwrap()["locked"],
        GameplayValue::Bool(true)
    );
    assert_eq!(
        schema,
        &serde_yaml_ng::from_str::<GameplaySchema>(&schema.to_gcs_string().unwrap()).unwrap()
    );
    assert_eq!(
        fs::read_to_string(f.root.join("gameplay_components/Lock.gcs")).unwrap(),
        yaml
    );
}

#[test]
fn only_packaged_uid_map_may_supply_a_missing_sidecar() {
    let f = Fixture::new();
    let dir = f.root.join("gameplay_components");
    let stale = AssetRegistry::scan_read_only(&f.root);
    fs::remove_file(f.root.join("behaviors/lever.geb.meta")).unwrap();
    assert!(GameplaySchemaRegistry::load_dir_with_assets(&dir, &stale)
        .unwrap()
        .bound_graph("Lever")
        .is_none());
    let map = AssetRegistry::from_uids("entries: [{rel: behaviors/lever.geb, uid: 47}]").unwrap();
    assert!(GameplaySchemaRegistry::load_dir_with_assets(&dir, &map)
        .unwrap()
        .bound_graph("Lever")
        .is_some());
    f.write("behaviors/lever.geb.meta", "invalid: [");
    assert!(GameplaySchemaRegistry::load_dir_with_assets(&dir, &map)
        .unwrap()
        .bound_graph("Lever")
        .is_none());
}

#[test]
fn recycled_schema_uid_cannot_share_a_profile_between_types() {
    let f = Fixture::new();
    f.write(
        "gameplay_components/Other.gcs",
        &Fixture::DESC.replace("name: Lever", "name: Other"),
    );
    f.write(
        "gameplay_components/Other.gcs.meta",
        "uid: 71\nkind: GameplaySchema\n",
    );
    let r = f.load();
    for name in ["Lever", "Other"] {
        assert!(r.schema_ref(name).is_none());
        assert!(r.diagnostic(name).is_some());
        assert!(r.bound_graph(name).is_none());
        assert!(r.instantiate(name).is_none());
    }
}

#[test]
fn malformed_descriptor_is_quarantined_without_disabling_other_components() {
    let f = Fixture::new();
    f.write(
        "gameplay_components/Broken.gcs",
        "name: Broken\nbehavior: {uid: not-a-number, path: same.geb}\n",
    );
    f.write("gameplay_components/Invalid.gcs", "not even: [yaml\n");
    let r = f.load();
    for key in ["Broken", "Invalid"] {
        assert!(r.diagnostic(key).is_some());
        assert!(r.instantiate(key).is_none());
        assert!(r.bound_graph(key).is_none());
    }
    assert!(r.bound_graph("Lever").is_some());
}

#[test]
fn linked_schema_requires_verified_schema_identity_but_legacy_remains_data_only() {
    let f = Fixture::new();
    let dir = f.root.join("gameplay_components");
    f.write(
        "gameplay_components/Legacy.gcs",
        "name: Legacy\nproperties: {old: {default: {kind: bool, data: true}}}\n",
    );
    let check = || {
        let registry = f.load();
        assert!(registry.is_linked("Lever"));
        assert!(registry.bound_behavior("Lever").is_none());
        assert!(registry.bound_graph("Lever").is_none());
        assert!(registry.schema_ref("Lever").is_none());
        assert!(registry.diagnostic("Lever").is_some());
        assert_eq!(
            registry.instantiate("Legacy").unwrap()["old"],
            GameplayValue::Bool(true)
        );
    };
    fs::remove_file(dir.join("Lever.gcs.meta")).unwrap();
    check();
    let map = AssetRegistry::from_uids("entries: [{rel: gameplay_components/Lever.gcs, uid: 71}]")
        .unwrap();
    assert!(GameplaySchemaRegistry::load_dir_with_assets(&dir, &map)
        .unwrap()
        .bound_graph("Lever")
        .is_some());
    f.write(
        "gameplay_components/Lever.gcs.meta",
        "uid: 71\nkind: BehaviorGraph\n",
    );
    check();
    assert!(GameplaySchemaRegistry::load_dir_with_assets(&dir, &map)
        .unwrap()
        .bound_graph("Lever")
        .is_none());
    f.write("gameplay_components/Lever.gcs.meta", "uid: 71\n");
    check();
    f.write(
        "gameplay_components/Lever.gcs.meta",
        "uid: 0\nkind: GameplaySchema\n",
    );
    check();
}

#[test]
fn corrupt_schema_with_duplicate_uid_cannot_authorize_the_other_schema() {
    let f = Fixture::new();
    f.write("gameplay_components/Broken.gcs", "invalid: [yaml\n");
    f.write(
        "gameplay_components/Broken.gcs.meta",
        "uid: 71\nkind: GameplaySchema\n",
    );
    let r = f.load();
    assert!(r.bound_graph("Lever").is_none());
    assert!(r.schema_ref("Lever").is_none());
    assert!(r.diagnostic("Lever").is_some());
}
