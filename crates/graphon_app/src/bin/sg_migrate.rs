//! Headless texture-node migration: build a read-only inventory and reviewed plan,
//! then apply that exact plan to an isolated copy or a quiescent asset tree.
//! Never writes .meta, scenes, materials, texture files or editor state.
use graphon_render::shader_graph::{self as sg, SgFnSource, SgKind, SgNodeKind, ShaderGraph};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

type Fallible<T> = Result<T, String>;

#[derive(Clone)]
struct Asset {
    bytes: Vec<u8>,
    meta: Option<Vec<u8>>,
    uid: u64,
    graph: Option<ShaderGraph>,
    parse_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Entry {
    path: String,
    uid: u64,
    before_fnv1a64: String,
    metadata_fnv1a64: Option<String>,
    after_fnv1a64: Option<String>,
    status: String,
    converted: usize,
    added: usize,
    diagnostics: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Manifest {
    version: u32,
    entries: Vec<Entry>,
}

#[derive(Default)]
struct Plan {
    entries: Vec<Entry>,
    after: BTreeMap<String, Vec<u8>>,
}

type Assets = BTreeMap<String, Asset>;

fn hash(bytes: &[u8]) -> String {
    let v = bytes.iter().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    });
    format!("{v:016x}")
}

fn rel_name(path: &Path) -> Fallible<String> {
    if path
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(format!("invalid relative path: {}", path.display()));
    }
    path.to_str()
        .map(|s| s.replace('\\', "/"))
        .ok_or_else(|| format!("non-Unicode path: {}", path.display()))
}

fn asset_path(root: &Path, rel: &str) -> PathBuf {
    root.join(rel)
}

fn sidecar(graph: &Path) -> PathBuf {
    graph.with_file_name(format!(
        "{}.meta",
        graph.file_name().unwrap().to_string_lossy()
    ))
}

fn is_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // A junction is not necessarily reported as a symlink.
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    false
}

fn read_optional(path: &Path) -> Fallible<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if is_reparse(&meta) || !meta.is_file() => {
            Err(format!("unsafe source: {}", path.display()))
        }
        Ok(_) => fs::read(path)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

// Read only graph files and sidecars. Do not follow links/junctions, including
// linked subdirectories. Unexpected files cannot silently enter the write plan.
fn inventory(root: &Path) -> Fallible<Assets> {
    let meta = fs::symlink_metadata(root).map_err(|e| format!("{}: {e}", root.display()))?;
    if is_reparse(&meta) || !meta.is_dir() {
        return Err(format!("unsafe root: {}", root.display()));
    }
    let mut assets = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    let mut uids = BTreeMap::new();
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let path = entry.map_err(|e| e.to_string())?.path();
            let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if is_reparse(&meta) {
                continue;
            }
            if meta.is_dir() {
                if path.file_name().and_then(|n| n.to_str()) != Some(".runtimes") {
                    pending.push(path);
                }
                continue;
            }
            if !matches!(
                path.extension()
                    .and_then(|e| e.to_str())
                    .map(str::to_ascii_lowercase)
                    .as_deref(),
                Some("gsg" | "gsf")
            ) {
                continue;
            }
            if !meta.is_file() {
                return Err(format!("not a regular graph: {}", path.display()));
            }
            let rel = rel_name(path.strip_prefix(root).map_err(|e| e.to_string())?)?;
            let bytes = fs::read(&path).map_err(|e| format!("{rel}: {e}"))?;
            let metadata = read_optional(&sidecar(&path))?;
            let parsed = std::str::from_utf8(&bytes)
                .map_err(|e| e.to_string())
                .and_then(|text| {
                    ShaderGraph::from_gsg_str(text.trim_start_matches('\u{feff}'))
                        .map_err(|e| e.to_string())
                });
            let uid = if let Some(data) = &metadata {
                let v: serde_yaml_ng::Value =
                    serde_yaml_ng::from_slice(data).map_err(|e| format!("{rel}.meta: {e}"))?;
                let uid = v["uid"]
                    .as_u64()
                    .ok_or_else(|| format!("{rel}.meta: missing/malformed UID"))?;
                if uid == 0 {
                    return Err(format!("{rel}.meta: zero UID"));
                }
                if let Some(previous) = uids.insert(uid, rel.clone()) {
                    return Err(format!("duplicate UID {uid}: {previous}, {rel}"));
                }
                uid
            } else {
                0
            };
            let (graph, parse_error) = match parsed {
                Ok(graph) => (Some(graph), None),
                Err(error) => (None, Some(error)),
            };
            assets.insert(
                rel,
                Asset {
                    bytes,
                    meta: metadata,
                    uid,
                    graph,
                    parse_error,
                },
            );
        }
    }
    Ok(assets)
}

#[derive(Clone, Default)]
struct GraphSet {
    graph: BTreeMap<String, ShaderGraph>,
    uid: BTreeMap<u64, String>,
}

impl GraphSet {
    fn from_assets(assets: &Assets) -> Self {
        let mut set = Self::default();
        for (path, asset) in assets {
            if let Some(graph) = &asset.graph {
                set.graph.insert(path.clone(), graph.clone());
                if asset.uid != 0 {
                    set.uid.insert(asset.uid, path.clone());
                }
            }
        }
        set
    }

    fn key(&self, uid: u64, path: &str) -> Option<String> {
        if uid != 0 {
            if let Some(p) = self.uid.get(&uid) {
                if self
                    .graph
                    .get(p)
                    .is_some_and(|g| g.kind == SgKind::Function)
                {
                    return Some(p.clone());
                }
            }
        }
        let p = path.replace('\\', "/");
        let p = p.strip_prefix("assets/").unwrap_or(&p);
        self.graph
            .get(p)
            .filter(|g| g.kind == SgKind::Function)
            .map(|_| p.into())
    }

    fn calls(&self, root: &str, target: &str, visited: &mut BTreeSet<String>) -> bool {
        if root == target {
            return true;
        }
        if !visited.insert(root.to_owned()) {
            return false;
        }
        self.graph.get(root).is_some_and(|g| {
            nodes(g).any(|n| {
                if let SgNodeKind::FunctionCall { uid, path, .. } = &n.kind {
                    return self
                        .key(*uid, path)
                        .is_some_and(|callee| self.calls(&callee, target, visited));
                }
                false
            })
        })
    }
}

impl SgFnSource for GraphSet {
    fn resolve_fn(&self, uid: u64, path: &str) -> Option<&ShaderGraph> {
        self.graph.get(&self.key(uid, path)?)
    }
}

fn nodes(graph: &ShaderGraph) -> impl Iterator<Item = &sg::SgNode> {
    graph
        .nodes
        .iter()
        .chain(graph.subgraphs.iter().flat_map(|g| &g.nodes))
}

// Source identity changes only at graph nodes/edges; properties, imports,
// render flags, custom constants, parameters and function ABI stay intact.
fn non_topology(graph: &ShaderGraph) -> Fallible<serde_yaml_ng::Value> {
    let mut data = serde_yaml_ng::to_value(graph).map_err(|e| e.to_string())?;
    if let Some(map) = data.as_mapping_mut() {
        for key in ["nodes", "edges"] {
            map.remove(serde_yaml_ng::Value::String(key.into()));
        }
        if let Some(groups) = map
            .get_mut(serde_yaml_ng::Value::String("subgraphs".into()))
            .and_then(serde_yaml_ng::Value::as_sequence_mut)
        {
            for group in groups {
                if let Some(map) = group.as_mapping_mut() {
                    for key in ["nodes", "edges"] {
                        map.remove(serde_yaml_ng::Value::String(key.into()));
                    }
                }
            }
        }
    }
    Ok(data)
}

fn literal_available(root: &Path, path: &str) -> Fallible<()> {
    // These are registered at world creation rather than loaded from disk.
    if path.starts_with("procedural:") {
        return if matches!(path, "procedural:soft") {
            Ok(())
        } else {
            Err(format!("unverified procedural resource {path}"))
        };
    }
    let norm = path.replace('\\', "/");
    let rel = norm.strip_prefix("assets/").unwrap_or(&norm);
    let rel = rel_name(Path::new(rel))?;
    let candidate = asset_path(root, &rel);
    let target = candidate
        .canonicalize()
        .map_err(|_| format!("missing literal texture {path}"))?;
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    if !target.starts_with(&root) || !target.is_file() {
        return Err(format!("literal texture outside asset tree: {path}"));
    }
    // Use the authoritative application decoders, not extension or magic-only
    // guesses. These entry points read source bytes; they do not write cooked
    // assets, .meta, or World/renderer residency. KTX2/DDS/GTEX shape uncertainty
    // is rejected by the migrator before a literal is proposed.
    if target
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ggrass"))
    {
        graphon_app::grass_ga::read(path, &target).map(|_| ())
    } else {
        graphon_app::texture_import::decode_source(&target).map(|_| ())
    }
    .map_err(|error| format!("literal texture {path} could not decode: {error}"))
}

fn preserves_graph(root: &Path, old: &ShaderGraph, next: &ShaderGraph) -> Fallible<()> {
    if non_topology(old)? != non_topology(next)? {
        return Err("migration changed non-topology fields (properties/ABI/render state)".into());
    }
    let old_ids: BTreeSet<_> = nodes(old).map(|n| n.id).collect();
    let new_ids: BTreeSet<_> = nodes(next).map(|n| n.id).collect();
    if old_ids.len() != nodes(old).count() || new_ids.len() != nodes(next).count() {
        return Err("duplicate node identity".into());
    }
    if !old_ids.is_subset(&new_ids) {
        return Err("migration deleted a source node ID".into());
    }
    for node in nodes(old) {
        let saved = nodes(next)
            .find(|candidate| candidate.id == node.id)
            .ok_or_else(|| format!("missing original node {}", node.id))?;
        if saved.pos != node.pos
            || saved.collapsed != node.collapsed
            || saved.preview_hidden != node.preview_hidden
        {
            return Err(format!(
                "editor layout changed for original node {}",
                node.id
            ));
        }
    }
    for n in nodes(next).filter(|n| !old_ids.contains(&n.id)) {
        if let SgNodeKind::TextureAsset2D { path, .. } = &n.kind {
            literal_available(root, path)?;
        }
    }
    Ok(())
}

// Use the same synthetic logical identity for each original/migrated path and
// role. The high generation word is nonzero too, exercising the checked literal
// codegen ABI rather than an unresolved/white authoring stub.
type IdentityMap = BTreeMap<(u8, String), u32>;

fn identities(before: &GraphSet, after: &GraphSet) -> IdentityMap {
    let mut keys = BTreeSet::new();
    for graph in before.graph.values().chain(after.graph.values()) {
        for node in nodes(graph) {
            let path = match &node.kind {
                SgNodeKind::ConstantTexture { path, .. }
                | SgNodeKind::TriplanarTexture { path, .. }
                | SgNodeKind::TextureAsset2D { path, .. }
                | SgNodeKind::TextureArrayAsset { path, .. }
                | SgNodeKind::SampleCubemap { path } => path,
                _ => continue,
            };
            if !path.trim().is_empty() {
                for role in 0..3 {
                    keys.insert((role, path.clone()));
                }
            }
        }
    }
    keys.into_iter()
        .enumerate()
        .map(|(i, key)| (key, i as u32 + 2))
        .collect()
}

fn baked(set: &GraphSet, ids: &IdentityMap) -> GraphSet {
    let mut copy = set.clone();
    let get = |path: &str, role: u8| ids.get(&(role, path.to_owned())).copied();
    for graph in copy.graph.values_mut() {
        sg::bake_textures(graph, &mut |p| get(p, 0), &mut |p| get(p, 1), &mut |p| {
            get(p, 2)
        });
        sg::bake_texture_refs_checked(graph, &mut |path, role, _| {
            let role = if role == sg::SgTextureObj::MaterialData {
                1
            } else {
                0
            };
            let id = get(path, role)?;
            Some((id, Some(0x0001_0000_0000_0000 | u64::from(id))))
        });
    }
    copy
}

fn free_shader(graph: &ShaderGraph, set: &GraphSet) -> Fallible<String> {
    use graphon_render::shader_graph_universal::{free_source, used_fn_bodies};
    // Standalone exports only the transitive callable bodies, as the World does.
    // Including unrelated material-only functions would fabricate invalid hosts.
    let fns = used_fn_bodies(graph, set);
    free_source(graph, &fns)
}

fn executable_source(source: &str) -> String {
    source
        .lines()
        .flat_map(|line| line.split("//").next().unwrap_or("").split_whitespace())
        .collect()
}

// CPU shader compilation across the engine's graph entry points. Both authored
// graphs and snapshots with matched synthetic logical IDs/generations are
// checked; actual GPU residency remains the separate scene acceptance.
fn validate_root(path: &str, set: &GraphSet) -> Fallible<usize> {
    let g = set
        .graph
        .get(path)
        .ok_or_else(|| format!("missing graph: {path}"))?;
    if g.params.iter().any(|p| p.is_static) {
        // No actual migration candidate in the project has static parameters.
        // Fail closed on new graphs instead of testing only a default permutation.
        return Err("static parameter variants require an explicit acceptance matrix".into());
    }
    let statics = g.resolve_statics(&BTreeMap::new());
    let custom = sg::SgCustomParams::default();
    let mut passes = 0;
    let mut run = |label: &str, source: Result<String, sg::SgError>| -> Fallible<()> {
        let source = source.map_err(|e| format!("{label} codegen: {e:?}"))?;
        sg::validate_wgsl(&source).map_err(|e| format!("{label} WGSL validation: {e}"))?;
        passes += 1;
        Ok(())
    };
    if g.kind == SgKind::Free {
        let src = free_shader(g, set).map_err(|e| format!("Free codegen: {e}"))?;
        sg::validate_wgsl(&src).map_err(|e| format!("Free WGSL validation: {e}"))?;
        return Ok(1);
    }
    if matches!(g.kind, SgKind::MaterialPass | SgKind::Function) {
        return Err(format!(
            "{:?}: no standalone host layout for acceptance",
            g.kind
        ));
    }
    let (base, _) = sg::template_for(g.kind)?;
    run(
        "fragment",
        sg::fragment_source_with(base, g, &statics, set, &custom),
    )?;
    if g.kind == SgKind::Surface {
        run(
            "forward",
            sg::forward_fragment_source_with(g, &statics, set, &custom),
        )?;
        run(
            "shadow/depth",
            sg::shadow_fragment_source(sg::SG_SHADOW_WGSL, g, &statics, set, &custom),
        )?;
        run(
            "forward fill",
            sg::fragment_source_with_group(
                sg::MESH_FORWARD_FILL_WGSL,
                g,
                &statics,
                set,
                &custom,
                2,
            ),
        )?;
        if sg::graph_requires_forward_late_resolve(g, set) {
            run(
                "forward late",
                sg::forward_fragment_late_source_with(g, &statics, set, &custom),
            )?;
        }
    }
    Ok(passes)
}

fn forecast(root: &Path, assets: &Assets) -> Plan {
    let baseline = GraphSet::from_assets(assets);
    let mut accepted = baseline.clone();
    let mut plan = Plan::default();
    for (path, asset) in assets {
        let mut entry = Entry {
            path: path.clone(),
            uid: asset.uid,
            before_fnv1a64: hash(&asset.bytes),
            metadata_fnv1a64: asset.meta.as_ref().map(|b| hash(b)),
            after_fnv1a64: None,
            converted: 0,
            added: 0,
            status: "unchanged".into(),
            diagnostics: Vec::new(),
        };
        let candidate = (|| -> Fallible<Option<Vec<u8>>> {
            let old = asset.graph.as_ref().ok_or_else(|| {
                format!(
                    "parse: {}",
                    asset.parse_error.as_deref().unwrap_or("unknown error")
                )
            })?;
            let mut next = old.clone();
            let report = sg::migrate_legacy_textures(&mut next).map_err(|e| format!("{e:?}"))?;
            entry.diagnostics.extend(report.skipped.iter().cloned());
            if !report.changed() {
                return Ok(None);
            }
            entry.converted = report.converted;
            entry.added = report.added;
            if asset.uid == 0 {
                return Err("missing .meta UID; would change a file of unknown identity".into());
            }
            if old.kind == SgKind::Function && assets.values().any(|a| a.graph.is_none()) {
                return Err(
                    "unparseable graph may call this function; no safe complete caller inventory"
                        .into(),
                );
            }
            preserves_graph(root, old, &next)?;
            let yaml = next.to_gsg_string().map_err(|e| e.to_string())?;
            let mut reopened = ShaderGraph::from_gsg_str(&yaml).map_err(|e| e.to_string())?;
            let again = sg::migrate_legacy_textures(&mut reopened).map_err(|e| format!("{e:?}"))?;
            if again.changed() || reopened.to_gsg_string().map_err(|e| e.to_string())? != yaml {
                return Err("migration is not byte-idempotent on reload".into());
            }
            let mut trial = accepted.clone();
            trial.graph.insert(path.clone(), reopened);
            let affected: Vec<_> = baseline
                .graph
                .iter()
                .filter(|(p, g)| {
                    g.kind != SgKind::Function && baseline.calls(p, path, &mut BTreeSet::new())
                })
                .map(|(p, _)| p.clone())
                .collect();
            if affected.is_empty() {
                return Err("no executable graph host for the function".into());
            }
            let ids = identities(&baseline, &trial);
            let before_baked = baked(&baseline, &ids);
            let after_baked = baked(&trial, &ids);
            for caller in affected {
                for (mode, before_set, after_set) in [
                    ("authored", &baseline, &trial),
                    ("snapshot", &before_baked, &after_baked),
                ] {
                    let before = validate_root(&caller, before_set).map_err(|e| {
                        format!("pre-existing baseline {mode} failure in {caller}: {e}")
                    })?;
                    let after = validate_root(&caller, after_set)
                        .map_err(|e| format!("new {mode} compilation failure in {caller}: {e}"))?;
                    if before != after {
                        return Err(format!(
                            "host stage count changed in {caller} ({mode}): {before}->{after}"
                        ));
                    }
                    entry.diagnostics.push(format!(
                        "{caller}: {before} {mode} host stages validated before/after"
                    ));
                    if before_set.graph[&caller].kind == SgKind::Free {
                        let lhs = free_shader(&before_set.graph[&caller], before_set)?;
                        let rhs = free_shader(&after_set.graph[&caller], after_set)?;
                        entry.diagnostics.push(format!(
                            "{caller}: {mode} Free executable WGSL {}",
                            if executable_source(&lhs) == executable_source(&rhs) {
                                "identical (ignoring comments/whitespace)"
                            } else {
                                "differs; GPU output acceptance required"
                            }
                        ));
                    }
                }
            }
            accepted = trial;
            Ok(Some(yaml.into_bytes()))
        })();
        match candidate {
            Ok(Some(bytes)) => {
                entry.after_fnv1a64 = Some(hash(&bytes));
                entry.status = "ready".into();
                plan.after.insert(path.clone(), bytes);
            }
            Ok(None) if !entry.diagnostics.is_empty() => entry.status = "preserved-legacy".into(),
            Ok(None) => {}
            Err(error) => {
                entry.status = "blocked".into();
                entry.diagnostics.push(error);
            }
        }
        plan.entries.push(entry);
    }
    plan
}

fn create_file(path: &Path, bytes: &[u8]) -> Fallible<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn prepare(root: &Path, dir: &Path) -> Fallible<Manifest> {
    let assets = inventory(root)?;
    let plan = forecast(root, &assets);
    // 'prepare' must never touch the asset tree itself, not even a backup within it.
    let parent = dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if parent.starts_with(root.canonicalize().map_err(|e| e.to_string())?) {
        return Err("plan must be outside the asset root".into());
    }
    fs::create_dir(dir)
        .map_err(|e| format!("plan directory must be fresh: {}: {e}", dir.display()))?;
    for (path, asset) in assets {
        let target = dir.join("before").join(&path);
        create_file(&target, &asset.bytes)?;
        if let Some(meta) = asset.meta {
            create_file(&sidecar(&target), &meta)?;
        }
    }
    for (path, bytes) in plan.after {
        create_file(&dir.join("after").join(path), &bytes)?;
    }
    let manifest = Manifest {
        version: 1,
        entries: plan.entries,
    };
    let text = serde_yaml_ng::to_string(&manifest).map_err(|e| e.to_string())?;
    create_file(&dir.join("manifest.yml"), text.as_bytes())?;
    Ok(manifest)
}

fn verify(root: &Path, dir: &Path) -> Fallible<(Plan, Assets)> {
    if dir
        .canonicalize()
        .map_err(|e| e.to_string())?
        .starts_with(root.canonicalize().map_err(|e| e.to_string())?)
    {
        return Err("plan must be outside the asset root".into());
    }
    let data = fs::read(dir.join("manifest.yml")).map_err(|e| e.to_string())?;
    let expected: Manifest = serde_yaml_ng::from_slice(&data).map_err(|e| e.to_string())?;
    if expected.version != 1 {
        return Err("unsupported manifest version".into());
    }
    let assets = inventory(root)?;
    if expected.entries.len() != assets.len() {
        return Err("source asset inventory changed".into());
    }
    for entry in &expected.entries {
        rel_name(Path::new(&entry.path))?;
        let source = assets
            .get(&entry.path)
            .ok_or_else(|| format!("missing source: {}", entry.path))?;
        let original = dir.join("before").join(&entry.path);
        if read_optional(&original)?.as_deref() != Some(source.bytes.as_slice())
            || read_optional(&sidecar(&original))? != source.meta
        {
            return Err(format!("stale graph or metadata: {}", entry.path));
        }
    }
    let fresh = forecast(root, &assets);
    if fresh.entries != expected.entries {
        return Err("current migration/validation report differs from reviewed plan".into());
    }
    for (path, bytes) in &fresh.after {
        if read_optional(&dir.join("after").join(path))?.as_deref() != Some(bytes.as_slice()) {
            return Err(format!("modified candidate: {path}"));
        }
    }
    Ok((fresh, assets))
}

fn checked_replace(target: &Path, expected: &[u8], replacement: &[u8]) -> Fallible<()> {
    if read_optional(target)?.as_deref() != Some(expected) {
        return Err(format!("source changed during apply: {}", target.display()));
    }
    let staged = target.with_file_name(format!(
        ".{}.sg-migrate-{}.tmp",
        target.file_name().unwrap().to_string_lossy(),
        std::process::id()
    ));
    let mut stage = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&staged)
        .map_err(|e| format!("{}: {e}", staged.display()))?;
    if let Err(e) = stage.write_all(replacement).and_then(|_| stage.sync_all()) {
        drop(stage);
        let _ = fs::remove_file(&staged);
        return Err(format!("stage {}: {e}", staged.display()));
    }
    drop(stage);
    let result = (|| {
        if read_optional(target)?.as_deref() != Some(expected) {
            return Err(format!("source changed during apply: {}", target.display()));
        }
        // std::fs::rename uses atomic same-volume replacement on Windows.
        fs::rename(&staged, target).map_err(|e| format!("replace {}: {e}", target.display()))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result
}

fn transact(
    root: &Path,
    plan: &Plan,
    assets: &Assets,
    mut replace: impl FnMut(&Path, &[u8], &[u8]) -> Fallible<()>,
) -> Fallible<()> {
    let mut applied = Vec::new();
    for (rel, bytes) in &plan.after {
        let target = asset_path(root, rel);
        let source = &assets[rel];
        let result = (|| {
            if read_optional(&sidecar(&target))? != source.meta {
                return Err(format!("metadata changed during apply: {rel}"));
            }
            replace(&target, &source.bytes, bytes)
        })();
        if let Err(cause) = result {
            let mut rollback_errors = Vec::new();
            for path in applied.into_iter().rev() {
                let target = asset_path(root, path);
                if let Err(error) = checked_replace(&target, &plan.after[path], &assets[path].bytes)
                {
                    rollback_errors.push(error);
                }
            }
            return Err(if rollback_errors.is_empty() {
                format!("{cause}; transaction rolled back")
            } else {
                format!("{cause}; rollback incomplete, use before/ backup: {rollback_errors:?}")
            });
        }
        applied.push(rel.as_str());
    }
    Ok(())
}

fn apply(root: &Path, dir: &Path) -> Fallible<usize> {
    let (plan, assets) = verify(root, dir)?;
    transact(root, &plan, &assets, checked_replace)?;
    Ok(plan.after.len())
}

fn run() -> Fallible<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 3 {
        return Err(
            "usage: sg_migrate prepare|verify|apply ASSETS_ROOT FRESH_OR_EXISTING_PLAN_DIR".into(),
        );
    }
    let root = Path::new(&args[1]);
    let dir = Path::new(&args[2]);
    match args[0].to_str() {
        Some("prepare") => {
            let manifest = prepare(root, dir)?;
            for e in &manifest.entries {
                if e.status != "unchanged" {
                    println!(
                        "{}: {} (converted={}, added={})",
                        e.path, e.status, e.converted, e.added
                    );
                    for d in &e.diagnostics {
                        println!("  {d}");
                    }
                }
            }
            println!(
                "{} graphs inventoried, {} ready",
                manifest.entries.len(),
                manifest
                    .entries
                    .iter()
                    .filter(|e| e.status == "ready")
                    .count()
            );
        }
        Some("verify") => {
            let (plan, _) = verify(root, dir)?;
            println!(
                "verified {} unchanged source identities; {} ready candidate files",
                plan.entries.len(),
                plan.after.len()
            );
        }
        Some("apply") => println!(
            "applied {} validated graph files; metadata unchanged",
            apply(root, dir)?
        ),
        _ => return Err("unknown command; use prepare, verify or apply explicitly".into()),
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "graphon-sg-migration-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            fs::create_dir(path.join("assets")).unwrap();
            Self(path)
        }
        fn assets(&self) -> PathBuf {
            self.0.join("assets")
        }
        fn plan(&self) -> PathBuf {
            self.0.join("plan")
        }
        fn graph(&self, path: &str, uid: u64) {
            let target = self.assets().join(path);
            fs::write(&target, LEGACY).unwrap();
            fs::write(
                sidecar(&target),
                format!("uid: {uid}\nkind: ShaderGraph\ncustom: keep-exact\n"),
            )
            .unwrap();
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            // Process-owned fixture in TEMP, never a project path.
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const LEGACY: &str = r#"version: 3
kind: surface
name: migration material
params:
  - {name: Tex, default: {path: textures/foo.png, tiling: [2,3], offset: [0.125,0.25]}}
nodes:
  - {id: 14, kind: param-texture, pos: [0,0], name: Tex, clamp: true, mip: lod, defaults: {lod: "0.5"}}
  - {id: 25, kind: surface-output, pos: [200,0]}
edges:
  - {from_node: 14, from_port: 0, to_node: 25, to_port: 0}
"#;

    #[test]
    fn dry_run_uid_overrides_and_idempotent_apply() {
        let f = Fixture::new();
        f.graph("live.gsg", 7346348346334634);
        let target = f.assets().join("live.gsg");
        let meta = fs::read(sidecar(&target)).unwrap();
        let unaffected=b"shader: {uid: 7346348346334634, path: live.gsg}\nsg_params:\n  Tex: {path: another.png}\n";
        let material = f.assets().join("live.gmat");
        fs::write(&material, unaffected).unwrap();
        let plan = prepare(&f.assets(), &f.plan()).unwrap();
        assert_eq!(plan.entries[0].status, "ready", "{:?}", plan.entries[0]);
        assert_eq!(fs::read(&target).unwrap(), LEGACY.as_bytes());
        assert_eq!(
            fs::read(sidecar(&f.plan().join("before/live.gsg"))).unwrap(),
            meta
        );
        assert_eq!(apply(&f.assets(), &f.plan()).unwrap(), 1);
        assert_eq!(fs::read(sidecar(&target)).unwrap(), meta);
        assert_eq!(fs::read(&material).unwrap(), unaffected);
        let before = ShaderGraph::from_gsg_str(LEGACY).unwrap();
        let after = ShaderGraph::from_gsg_str(&fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(before.params, after.params);
        assert_eq!(
            after.nodes.iter().find(|n| n.id == 14).unwrap().pos,
            [0., 0.]
        );
        assert_eq!(
            forecast(&f.assets(), &inventory(&f.assets()).unwrap())
                .after
                .len(),
            0
        );
    }

    #[test]
    fn stale_source_metadata_and_candidate_fail_closed() {
        let f = Fixture::new();
        f.graph("live.gsg", 123);
        let target = f.assets().join("live.gsg");
        prepare(&f.assets(), &f.plan()).unwrap();
        fs::write(&target, format!("{LEGACY}\n# user edit\n")).unwrap();
        assert!(apply(&f.assets(), &f.plan()).unwrap_err().contains("stale"));
        fs::write(&target, LEGACY).unwrap();
        let meta = fs::read(sidecar(&target)).unwrap();
        fs::write(sidecar(&target), "uid: 345\n").unwrap();
        assert!(apply(&f.assets(), &f.plan()).unwrap_err().contains("stale"));
        fs::write(sidecar(&target), meta).unwrap();
        fs::write(f.plan().join("after/live.gsg"), "tampered").unwrap();
        assert!(apply(&f.assets(), &f.plan())
            .unwrap_err()
            .contains("modified candidate"));
        assert_eq!(fs::read_to_string(&target).unwrap(), LEGACY);
    }

    #[test]
    fn duplicate_uid_rejected_before_backup_and_no_asset_change() {
        let f = Fixture::new();
        f.graph("a.gsg", 42);
        f.graph("b.gsg", 42);
        assert!(prepare(&f.assets(), &f.plan())
            .unwrap_err()
            .contains("duplicate UID"));
        assert!(!f.plan().exists());
        assert_eq!(
            fs::read_to_string(f.assets().join("a.gsg")).unwrap(),
            LEGACY
        );
    }

    #[test]
    fn transaction_rolls_back_first_file_after_injected_second_failure() {
        let f = Fixture::new();
        f.graph("a.gsg", 1);
        f.graph("b.gsg", 2);
        prepare(&f.assets(), &f.plan()).unwrap();
        let (plan, assets) = verify(&f.assets(), &f.plan()).unwrap();
        assert_eq!(plan.after.len(), 2);
        let mut writes = 0;
        let err = transact(&f.assets(), &plan, &assets, |path, old, new| {
            writes += 1;
            if writes == 2 {
                Err("injected replacement failure".into())
            } else {
                checked_replace(path, old, new)
            }
        })
        .unwrap_err();
        assert!(err.contains("rolled back"), "{err}");
        for path in ["a.gsg", "b.gsg"] {
            let p = f.assets().join(path);
            assert_eq!(fs::read(&p).unwrap(), assets[path].bytes);
            assert_eq!(
                fs::read(sidecar(&p)).unwrap(),
                assets[path].meta.clone().unwrap()
            );
        }
    }

    #[test]
    fn corrupt_literal_texture_is_rejected_by_real_reader() {
        let f = Fixture::new();
        let png = f.assets().join("bad.png");
        let grass = f.assets().join("bad.ggrass");
        // Correct-looking magic alone is not decodability.
        fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();
        fs::write(&grass, b"GGRASS01").unwrap();
        assert!(literal_available(&f.assets(), "assets/bad.png").is_err());
        assert!(literal_available(&f.assets(), "assets/bad.ggrass").is_err());
        assert_eq!(fs::read(&grass).unwrap(), b"GGRASS01");
        assert!(!sidecar(&png).exists());
        assert!(!sidecar(&grass).exists());
    }

    #[test]
    fn unknown_new_literal_path_refused_without_writes() {
        let f = Fixture::new();
        assert!(literal_available(&f.assets(), "assets/does_not_exist.png").is_err());
        assert!(literal_available(&f.assets(), "../external.png").is_err());
        assert!(literal_available(&f.assets(), "procedural:made-up").is_err());
    }
}
