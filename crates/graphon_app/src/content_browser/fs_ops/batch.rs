//! Transactional asset-browser filesystem batches. The selected roots,
//! source→destination manifest and UID remap are resolved before publishing
//! any copy or moving any source. Folder trees preserve auxiliary files;
//! runtime cache payloads are intentionally excluded from copies.
use super::*;
use crate::asset_ids::{self, AssetRegistry, MetaKind};
use serde_yaml_ng::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Debug)]
struct RootEntry {
    old: String,
    new: String,
    folder: bool,
}

#[derive(Clone, Debug)]
struct Member {
    old: String,
    new: String,
    group: usize,
    kind: Option<MetaKind>,
    old_uid: Option<u64>,
    new_uid: Option<u64>,
}

#[derive(Default)]
struct Plan {
    roots: Vec<RootEntry>,
    members: Vec<Member>,
    dirs: Vec<(usize, String)>,
    skipped: usize,
}

fn path_key(rel: &str) -> String {
    if cfg!(windows) {
        rel.to_lowercase()
    } else {
        rel.to_string()
    }
}

fn inside(path: &str, parent: &str) -> bool {
    let path = path_key(path);
    let parent = path_key(parent);
    path == parent
        || path
            .strip_prefix(&parent)
            .is_some_and(|tail| tail.starts_with('/'))
}

fn join_rel(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

fn metadata_if_exists(path: &Path) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if is_redirected(&meta) => Err(format!(
            "Переадресованный путь запрещён: {}",
            path.display()
        )),
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Check auxiliary paths (including hidden .runtimes) without allowing
/// redirect traversal. Top-level source/destination rels use checked_rel.
fn secure_internal(root: &Path, path: &Path) -> Result<(), String> {
    let rel = path
        .strip_prefix(root)
        .map_err(|_| format!("Путь вне assets: {}", path.display()))?;
    let mut current = root.to_path_buf();
    for component in rel.components() {
        let std::path::Component::Normal(name) = component else {
            return Err(format!("Недопустимый путь: {}", path.display()));
        };
        current.push(name);
        metadata_if_exists(&current)?;
    }
    Ok(())
}

fn source_member(root: &Path, old: String, new: String, group: usize) -> Result<Member, String> {
    if old.to_ascii_lowercase().ends_with(".gei") && !crate::scene::gei::valid_instance_path(&new) {
        return Err(format!(
            "Ревизии .gei принадлежат сцене: {new} вне assets/instance/<сцена>"
        ));
    }
    let source = root.join(&old);
    let kind = asset_ids::meta_kind_of(last_seg(&old));
    if matches!(kind, Some(MetaKind::GameplaySchema | MetaKind::GameplayProfile))
        && (asset_ids::meta_kind_of(last_seg(&new)) != kind
            || !new.split('/').next().is_some_and(|p| p.eq_ignore_ascii_case("gameplay_components"))) {
        return Err(format!("{new}: типы и профили компонентов должны оставаться в gameplay_components с исходным расширением"));
    }
    let meta = asset_ids::meta_path_of(&source);
    let old_uid = if kind.is_some() {
        if metadata_if_exists(&meta)?.is_some() {
            Some(
                asset_ids::read_meta(&source)
                    .ok_or_else(|| format!("{old}: повреждённая .meta"))?
                    .uid,
            )
        } else {
            None
        }
    } else {
        None
    };
    Ok(Member {
        old,
        new,
        group,
        kind,
        old_uid,
        new_uid: old_uid,
    })
}

fn collect_folder(
    root: &Path,
    plan: &mut Plan,
    group: usize,
    old: &str,
    new: &str,
    copy: bool,
) -> Result<(), String> {
    plan.dirs.push((group, new.to_string()));
    let mut entries: Vec<_> = fs::read_dir(root.join(old))
        .map_err(|e| format!("{old}: {e}"))?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| format!("{old}: имя не UTF-8"))?;
        let source = join_rel(old, &name);
        let target = join_rel(new, &name);
        if name.eq_ignore_ascii_case(asset_ids::RUNTIMES_DIR) {
            continue;
        }
        let meta =
            metadata_if_exists(&entry.path())?.ok_or_else(|| format!("{source}: файл исчез"))?;
        if meta.is_dir() {
            collect_folder(root, plan, group, &source, &target, copy)?;
        } else if meta.is_file() {
            // Metadata is attached to the asset; never duplicate its UID.
            if name.to_ascii_lowercase().ends_with(".meta") {
                let base = &name[..name.len() - 5];
                if copy
                    && (asset_ids::meta_kind_of(base).is_none()
                        || !root.join(old).join(base).is_file())
                {
                    return Err(format!("{source}: неизвестная или осиротевшая .meta"));
                }
                continue;
            }
            plan.members
                .push(source_member(root, source, target, group)?);
        } else {
            return Err(format!("{source}: неподдерживаемый тип файла"));
        }
    }
    Ok(())
}

fn candidate_paths(path: &Path, folder: bool) -> Vec<PathBuf> {
    let mut out = vec![path.to_path_buf()];
    if !folder {
        out.push(asset_ids::meta_path_of(path));
        out.push(graphon_render::paint::paint_sidecar_path(path));
        if is_mesh_source(path) {
            out.extend(stem_sidecar_paths(path));
        }
    }
    out
}

fn copy_name(name: &str, folder: bool, ordinal: usize) -> String {
    if ordinal == 0 {
        return name.to_string();
    }
    if folder {
        return format!("{name}_{ordinal}");
    }
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    format!("{stem}_{ordinal}{ext}")
}

fn build_plan(root: &Path, rels: &[String], dest: &str, copy: bool) -> Result<Plan, String> {
    let destination = checked_rel(root, dest, true)?;
    if !destination.is_dir() {
        return Err(format!("{dest}: папки назначения нет"));
    }
    let mut plan = Plan::default();
    let mut selection = Vec::new();
    let mut seen = HashSet::new();
    for rel in rels {
        if rel.is_empty() {
            return Err("Нельзя переносить корень ассетов".into());
        }
        if !seen.insert(path_key(rel)) {
            plan.skipped += 1;
            continue;
        }
        let source = checked_rel(root, rel, false)?;
        let meta = metadata_if_exists(&source)?.ok_or_else(|| format!("{rel}: ассет не найден"))?;
        if !meta.is_file() && !meta.is_dir() {
            return Err(format!("{rel}: неподдерживаемый тип"));
        }
        if meta.is_dir() {
            check_tree_no_links(&source)?;
            if inside(dest, rel) {
                return Err(format!(
                    "{rel}: нельзя переносить или копировать в себя/свою подпапку"
                ));
            }
        }
        selection.push((rel.clone(), meta.is_dir()));
    }
    let before = selection.len();
    let folders: Vec<_> = selection
        .iter()
        .filter(|(_, folder)| *folder)
        .map(|(r, _)| r.clone())
        .collect();
    selection.retain(|(rel, _)| {
        !folders
            .iter()
            .any(|folder| path_key(folder) != path_key(rel) && inside(rel, folder))
    });
    plan.skipped += before - selection.len();
    let mut reserved: HashMap<String, String> = HashMap::new();
    for (old, folder) in selection {
        if !copy && path_key(parent_of(&old)) == path_key(dest) {
            plan.skipped += 1;
            continue;
        }
        let source = root.join(&old);
        let source_stems = stem_sidecar_paths(&source);
        let mut chosen = None;
        for ordinal in 0..if copy { u32::MAX as usize } else { 1 } {
            let name = copy_name(last_seg(&old), folder, ordinal);
            let new = join_rel(dest, &name);
            let target = checked_rel(root, &new, false)?;
            let targets = candidate_paths(&target, folder);
            let stem_targets = stem_sidecar_paths(&target);
            let mut candidates = Vec::new();
            let mut free = true;
            for candidate in targets {
                secure_internal(root, &candidate)?;
                let key = path_key(&root_rel(root, &candidate));
                let shared_source_stem = (!copy && !folder && is_mesh_source(&source))
                    .then(|| stem_targets.iter().position(|p| p == &candidate))
                    .flatten()
                    .map(|i| path_key(&root_rel(root, &source_stems[i])));
                if metadata_if_exists(&candidate)?.is_some()
                    || reserved
                        .get(&key)
                        .is_some_and(|owner| shared_source_stem.as_ref() != Some(owner))
                {
                    free = false;
                    break;
                }
                candidates.push((key, shared_source_stem.unwrap_or_else(|| path_key(&old))));
            }
            if free {
                for (key, owner) in candidates {
                    reserved.insert(key, owner);
                }
                chosen = Some(new);
                break;
            }
        }
        let new =
            chosen.ok_or_else(|| format!("{old}: имя назначения уже существует или занято"))?;
        let group = plan.roots.len();
        plan.roots.push(RootEntry {
            old: old.clone(),
            new: new.clone(),
            folder,
        });
        if folder {
            collect_folder(root, &mut plan, group, &old, &new, copy)?;
        } else {
            plan.members.push(source_member(root, old, new, group)?);
        }
    }
    Ok(plan)
}

/// glTF URI sidecars are relative to the glTF document, not AssetRegistry
/// rels. Preserve them only when their physical destination will still
/// resolve to the intended source/copy. Unknown URI schemes fail closed.
fn relative_uri(parent: &str, uri: &str) -> Result<String, String> {
    if uri.contains(':') || uri.contains('%') || uri.contains('?') || uri.contains('#') {
        return Err(format!("Неподдерживаемый glTF URI: {uri}"));
    }
    let mut segments: Vec<String> = parent
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let normalized = uri.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(format!("Абсолютный glTF URI: {uri}"));
    }
    for segment in normalized.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if segments.pop().is_none() {
                    return Err(format!("glTF URI вне assets: {uri}"));
                }
            }
            part if valid_entry_name(part) => segments.push(part.to_string()),
            _ => return Err(format!("Недопустимый glTF URI: {uri}")),
        }
    }
    Ok(segments.join("/"))
}

fn validate_gltf_dependencies(root: &Path, plan: &Plan) -> Result<(), String> {
    let mapped: HashMap<_, _> = plan
        .members
        .iter()
        .map(|m| (path_key(&m.old), m.new.as_str()))
        .collect();
    for member in &plan.members {
        if !member.old.to_ascii_lowercase().ends_with(".gltf") {
            continue;
        }
        let doc =
            gltf::Gltf::open(root.join(&member.old)).map_err(|e| format!("{}: {e}", member.old))?;
        let mut uris = Vec::new();
        for buffer in doc.buffers() {
            if let gltf::buffer::Source::Uri(uri) = buffer.source() {
                uris.push(uri);
            }
        }
        for image in doc.images() {
            if let gltf::image::Source::Uri { uri, .. } = image.source() {
                uris.push(uri);
            }
        }
        for uri in uris {
            if uri.starts_with("data:") {
                continue;
            }
            let old = relative_uri(parent_of(&member.old), uri)?;
            let new = relative_uri(parent_of(&member.new), uri)?;
            let intended = mapped.get(&path_key(&old)).copied().unwrap_or(&old);
            if !checked_rel(root, &old, false)?.is_file() || path_key(intended) != path_key(&new) {
                return Err(format!(
                    "{}: glTF зависимость {uri} потеряется; выберите папку со всеми файлами",
                    member.old
                ));
            }
        }
    }
    Ok(())
}

fn split_ref(value: &str) -> (String, String, String) {
    let mut prefix = String::new();
    let mut rest = value;
    while let Some(tail) = rest.strip_prefix("file:") {
        prefix.push_str("file:");
        rest = tail;
    }
    if let Some(tail) = rest.strip_prefix("assets/") {
        prefix.push_str("assets/");
        rest = tail;
    }
    let (path, suffix) = rest
        .split_once('#')
        .map_or((rest, String::new()), |(p, s)| (p, format!("#{s}")));
    (prefix, path.replace('\\', "/"), suffix)
}

struct RefMap<'a> {
    plan: &'a Plan,
    by_path: HashMap<String, &'a Member>,
    by_uid: HashMap<u64, &'a Member>,
    registry: &'a AssetRegistry,
    root: &'a Path,
}

impl<'a> RefMap<'a> {
    fn new(root: &'a Path, plan: &'a Plan, registry: &'a AssetRegistry) -> Result<Self, String> {
        let by_path = plan.members.iter().map(|m| (path_key(&m.old), m)).collect();
        let mut by_uid = HashMap::new();
        for member in &plan.members {
            if let Some(uid) = member.old_uid {
                if by_uid.insert(uid, member).is_some()
                    || registry
                        .path_of(uid)
                        .is_some_and(|p| path_key(p) != path_key(&member.old))
                {
                    return Err(format!("{}: дублирующий UID {uid}", member.old));
                }
            }
        }
        Ok(Self {
            plan,
            by_path,
            by_uid,
            registry,
            root,
        })
    }

    fn member(&self, path: &str) -> Option<&'a Member> {
        self.by_path.get(&path_key(path)).copied()
    }

    fn under_group(&self, rel: &str) -> bool {
        self.plan.roots.iter().any(|entry| inside(rel, &entry.old))
    }

    fn mapped_rel(&self, rel: &str) -> String {
        self.member(rel)
            .map(|m| m.new.clone())
            .unwrap_or_else(|| rel.to_string())
    }

    fn rewrite_path(&self, path: &str) -> Result<Option<(String, &'a Member)>, String> {
        let (prefix, rel, suffix) = split_ref(path);
        if let Some(member) = self.member(&rel) {
            return Ok(Some((format!("{prefix}{}{suffix}", member.new), member)));
        }
        if self.under_group(&rel) {
            return Err(format!("Отсутствующая или неподдерживаемая ссылка: {path}"));
        }
        Ok(None)
    }

    fn rewrite_typed_ref(
        &self,
        map: &mut serde_yaml_ng::Mapping,
        recognized: bool,
        handled_external: &mut bool,
    ) -> Result<bool, String> {
        let uid_key = Value::String("uid".into());
        let path_key_value = Value::String("path".into());
        let uid_value = map.get(&uid_key).cloned();
        let uid = uid_value
            .as_ref()
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(0);
        let path = map
            .get(&path_key_value)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let (prefix, bare, suffix) = split_ref(&path);
        let path_member = self.member(&bare);
        let uid_member = self.by_uid.get(&uid).copied();
        let resolved_uid = if uid == 0 {
            None
        } else {
            self.registry.path_of(uid)
        };
        let relevant = path_member.is_some() || uid_member.is_some() || self.under_group(&bare);
        if !relevant {
            return Ok(false);
        }
        if !recognized {
            return Err(format!("Неизвестный тип UID/path ссылки: {uid}, {path}"));
        }
        if let (Some(a), Some(b)) = (uid_member, path_member) {
            if a.old != b.old {
                return Err(format!(
                    "UID и путь указывают на разные ассеты: {uid}, {path}"
                ));
            }
        }
        if let Some(resolved) = resolved_uid {
            if !bare.is_empty()
                && path_key(resolved) != path_key(&bare)
                && checked_rel(self.root, &bare, false)
                    .ok()
                    .is_some_and(|p| p.is_file())
            {
                return Err(format!(
                    "UID и существующий путь конфликтуют: {uid}, {path}"
                ));
            }
            if uid_member.is_none() {
                // A valid external UID must retain its exact authored fallback.
                if path_member.is_some() {
                    return Err(format!(
                        "Внешний UID конфликтует со скопированным путём: {uid}, {path}"
                    ));
                }
                *handled_external = true;
                return Ok(false);
            }
        }
        let member = uid_member
            .or(path_member)
            .ok_or_else(|| format!("Ссылка не разрешается: {uid}, {path}"))?;
        let new_path = format!("{prefix}{}{suffix}", member.new);
        let mut changed = path != new_path;
        map.insert(path_key_value, Value::String(new_path));
        if uid_value.is_some() {
            if let Some(new_uid) = member.new_uid {
                if uid != new_uid {
                    let value = if uid_value.as_ref().and_then(Value::as_str).is_some() {
                        Value::String(new_uid.to_string())
                    } else {
                        serde_yaml_ng::to_value(new_uid).map_err(|e| e.to_string())?
                    };
                    map.insert(uid_key, value);
                    changed = true;
                }
            }
            // A moved source without a UID receives metadata during commit.
            // Its previous unresolved UID can still use the remapped fallback.
        }
        Ok(changed)
    }
}

fn rewrite_yaml(
    value: &mut Value,
    refs: &RefMap<'_>,
    extension: &str,
    field: &str,
    recognized: bool,
    handled_external: &mut bool,
) -> Result<bool, String> {
    let mut changed = false;
    match value {
        Value::String(path) => {
            if matches!(
                field,
                "name" | "label" | "description" | "comment" | "title" | "text"
            ) && !recognized
            {
                return Ok(false);
            }
            if let Some((mapped, member)) = refs.rewrite_path(path)? {
                let ambiguous = matches!(
                    field,
                    "source" | "asset" | "pass" | "parent" | "clip" | "rel" | "normal"
                ) && !path.starts_with("assets/")
                    && !path.starts_with("file:")
                    && !(field == "normal" && extension == "gdm")
                    && !(field == "rel"
                        && matches!(extension, "ges" | "gesp")
                        && (member.old.ends_with(".gepv") || member.old.ends_with(".gecube")));
                if !recognized || ambiguous {
                    return Err(format!("Неоднозначная ссылка {field}: {path}"));
                }
                *path = mapped;
                changed = true;
            }
        }
        Value::Sequence(items) => {
            for item in items {
                changed |=
                    rewrite_yaml(item, refs, extension, field, recognized, handled_external)?;
            }
        }
        Value::Mapping(map) => {
            let uid_key = Value::String("uid".into());
            let path_value = Value::String("path".into());
            let typed = field != "@camera-params"
                && (map.contains_key(&uid_key) || (recognized && map.contains_key(&path_value)));
            if typed {
                if matches!(field, "@camera-graph" | "@scene-optics-asset") {
                    // A missing camera UID must survive the operation. In particular,
                    // a copied walk must not bind it to a new occupant at the stale path.
                    if let Some(uid) = map
                        .get(&uid_key)
                        .and_then(Value::as_u64)
                        .filter(|&uid| uid != 0)
                    {
                        if refs.registry.path_of(uid).is_none() && !refs.by_uid.contains_key(&uid) {
                            *handled_external = true;
                            return Ok(false);
                        }
                    }
                }
                let is_asset_wrapper = recognized || map.contains_key(&path_value);
                changed |= refs.rewrite_typed_ref(map, is_asset_wrapper, handled_external)?;
            }
            let keys_are_assets = matches!(field, "post_params" | "compute_params");
            let entries = std::mem::take(map);
            for (mut key, mut item) in entries {
                let key_name = key.as_str().unwrap_or("").to_string();
                if keys_are_assets {
                    changed |=
                        rewrite_yaml(&mut key, refs, extension, field, true, handled_external)?;
                } else if field != "@camera-params"
                    && key
                        .as_str()
                        .is_some_and(|k| refs.member(&split_ref(k).1).is_some())
                {
                    return Err(format!("Неизвестный ключ ссылки: {key_name}"));
                }
                if !(typed && matches!(key_name.as_str(), "uid" | "path")) {
                    let (child, recognized) = camera_ref_field(extension, field, &key_name);
                    changed |= rewrite_yaml(
                        &mut item,
                        refs,
                        extension,
                        child,
                        recognized,
                        handled_external,
                    )?;
                }
                if map.insert(key, item).is_some() {
                    return Err("Коллизия ключей после переноса".into());
                }
            }
        }
        Value::Tagged(tagged) => {
            changed |= rewrite_yaml(
                &mut tagged.value,
                refs,
                extension,
                field,
                recognized,
                handled_external,
            )?;
        }
        _ => {}
    }
    Ok(changed)
}

fn reference_plan(
    root: &Path,
    index: &crate::refs_index::RefsIndex,
    refs: &RefMap<'_>,
    copy: bool,
    open_users: &[String],
) -> Result<Vec<RefRewrite>, String> {
    let mut indexed: HashSet<_> = index
        .users_of
        .iter()
        .filter(|(rel, _)| refs.under_group(rel))
        .flat_map(|(_, users)| users.iter().cloned())
        .collect();
    if copy {
        indexed.retain(|rel| refs.member(rel).is_some());
    } else if indexed.contains(crate::refs_index::PROJECT_USER) {
        return Err(
            "На перемещаемые ассеты ссылается project.gproj; сначала измените ссылку проекта"
                .into(),
        );
    }
    // A copied schema must not shadow the original type in the global catalog.
    // Its declared name, not its filename, is the legacy key in scene data.
    let mut cloned_types = HashMap::new();
    if copy {
        for m in refs.plan.members.iter().filter(|m| m.kind == Some(MetaKind::GameplaySchema)) {
            let bytes=fs::read(root.join(&m.old)).map_err(|e|e.to_string())?;
            let s:crate::scene::GameplaySchema=serde_yaml_ng::from_slice(&bytes).map_err(|e|e.to_string())?;
            let new=format!("{}_copy_{:016x}",s.name,m.new_uid.ok_or("Копия .gcs без UID")?);
            if cloned_types.insert(s.name,new).is_some(){return Err("Неоднозначный тип .gcs при копировании".into());}
        }
    }
    let mut result = Vec::new();
    for rel in reference_documents(root)? {
        if copy && refs.member(&rel).is_none() {
            continue;
        }
        let known_user = indexed.remove(&rel);
        let path = checked_rel(root, &rel, false)?;
        let before = fs::read_to_string(&path).map_err(|e| format!("{rel}: {e}"))?;
        let mut yaml: Value = match serde_yaml_ng::from_str(&before) {
            Ok(value) => value,
            Err(e)
                if copy
                    || known_user
                    || refs.plan.roots.iter().any(|r| before.contains(&r.old)) =>
            {
                return Err(format!(
                    "{rel}: не разобрана потенциальная зависимость: {e}"
                ));
            }
            Err(_) => continue,
        };
        let extension = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let mut handled_external = false;
        let mut renamed_type=false;
        if copy && !cloned_types.is_empty() {
            if extension == "gcs" {
                let name=yaml["name"].as_str().ok_or("Схема .gcs без имени")?;
                if let Some(new)=cloned_types.get(name){yaml["name"]=Value::String(new.clone());renamed_type=true;}
            } else if extension == "gcp" && yaml["schema"]["uid"].as_u64().and_then(|u|refs.by_uid.get(&u)).is_some_and(|m|m.kind==Some(MetaKind::GameplaySchema)) {
                let name=yaml["component"].as_str().ok_or("Профиль без типа")?;
                let new=cloned_types.get(name).ok_or("Профиль ссылается на другой тип")?;
                yaml["component"]=Value::String(new.clone());renamed_type=true;
            } else if matches!(extension.as_str(),"ges"|"gesp") && index.uses_of(&rel).iter()
                .filter_map(|dep|refs.member(dep)).any(|m|m.kind==Some(MetaKind::GameplaySchema)) {
                // Refuse to guess how a script, prefab patch or opaque extension
                // addresses an old component name inside a duplicated scene.
                return Err(format!("{rel}: скопируйте тип отдельно и назначьте новый тип экземпляру"));
            }
        }
        let changed = rewrite_yaml(
            &mut yaml,
            refs,
            &extension,
            "",
            false,
            &mut handled_external,
        )
        .map_err(|e| format!("{rel}: {e}"))?;
        if changed || renamed_type {
            if !copy
                && open_users
                    .iter()
                    .any(|p| p == &rel || p.strip_prefix("assets/") == Some(rel.as_str()))
            {
                return Err(format!(
                    "Закройте зависимый открытый документ {rel} перед переносом"
                ));
            }
            let after = serde_yaml_ng::to_string(&yaml).map_err(|e| format!("{rel}: {e}"))?;
            result.push(RefRewrite { rel, before, after });
        } else if known_user && !handled_external && !(matches!(extension.as_str(),"ges"|"gesp") && index.uses_of(&rel).iter()
            .filter(|dep| refs.under_group(dep)).all(|dep|dep.to_ascii_lowercase().ends_with(".gcs"))) {
            // Moving a schema preserves its declared type. No scene rewrite is
            // required for the implicit component-name edge.
            return Err(format!(
                "{rel}: ссылка есть в индексе, но безопасный ретаргет не найден"
            ));
        }
    }
    if !indexed.is_empty() {
        let mut missing: Vec<_> = indexed.into_iter().collect();
        missing.sort();
        return Err(format!(
            "Не удалось проверить зависимости: {}",
            missing.join(", ")
        ));
    }
    Ok(result)
}

pub(super) struct Stage(pub(super) PathBuf);

impl Stage {
    pub(super) fn new(root: &Path) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..100 {
            let path = root.join(format!(
                ".graphon-transfer-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
        Err("Не удалось создать временную папку переноса".into())
    }

    fn top(&self, plan: &Plan, group: usize) -> PathBuf {
        self.0
            .join(group.to_string())
            .join(last_seg(&plan.roots[group].new))
    }

    fn target(&self, plan: &Plan, group: usize, rel: &str) -> PathBuf {
        let top = self.top(plan, group);
        let new = &plan.roots[group].new;
        if rel == new {
            top
        } else {
            top.join(
                rel.strip_prefix(new)
                    .and_then(|s| s.strip_prefix('/'))
                    .expect("manifest member"),
            )
        }
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if check_tree_no_links(&self.0).is_ok() {
            if let Err(e) = fs::remove_dir_all(&self.0) {
                log::warn!("Staging cleanup {}: {e}", self.0.display());
            }
        } else {
            log::error!("Staging cleanup refused: {}", self.0.display());
        }
    }
}

fn copy_regular(src: &Path, dst: &Path) -> Result<(), String> {
    let meta = metadata_if_exists(src)?.ok_or_else(|| format!("{}: исчез", src.display()))?;
    if !meta.is_file() || metadata_if_exists(dst)?.is_some() {
        return Err(format!(
            "Копия: неподдерживаемый источник или занятая цель {}",
            dst.display()
        ));
    }
    copy_file_new(src, dst).map_err(|e| format!("{} → {}: {e}", src.display(), dst.display()))
}

fn copy_file_sidecars(src: &Path, dst: &Path) -> Result<(), String> {
    let paint = graphon_render::paint::paint_sidecar_path(src);
    if metadata_if_exists(&paint)?.is_some() {
        copy_regular(&paint, &graphon_render::paint::paint_sidecar_path(dst))?;
    }
    if is_mesh_source(src) {
        for (from, to) in stem_sidecar_paths(src)
            .into_iter()
            .zip(stem_sidecar_paths(dst))
        {
            if metadata_if_exists(&from)?.is_some() {
                copy_regular(&from, &to)?;
            }
        }
    }
    Ok(())
}

fn stage_copy(
    root: &Path,
    plan: &mut Plan,
    stage: &Stage,
    registry: &AssetRegistry,
) -> Result<(), String> {
    for group in 0..plan.roots.len() {
        fs::create_dir(stage.0.join(group.to_string())).map_err(|e| e.to_string())?;
    }
    for (group, rel) in &plan.dirs {
        let path = stage.target(plan, *group, rel);
        fs::create_dir(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let mut used = HashSet::new();
    for i in 0..plan.members.len() {
        let member = &plan.members[i];
        let src = root.join(&member.old);
        let dst = stage.target(plan, member.group, &member.new);
        copy_regular(&src, &dst)?;
        if !plan.roots[member.group].folder {
            copy_file_sidecars(&src, &dst)?;
        }
        if let Some(kind) = member.kind {
            let uid = asset_ids::copy_meta_fresh_uid(&src, &dst)
                .ok_or_else(|| format!("{}: не создан новый UID", member.old))?;
            if uid == 0 || registry.path_of(uid).is_some() || !used.insert(uid) {
                return Err(format!("{}: коллизия нового UID", member.old));
            }
            if kind == MetaKind::Texture
                && !asset_ids::set_tex_settings(&dst, &crate::texture_import::tex_settings_of(&src))
            {
                return Err(format!("{}: не сохранены настройки импорта", member.old));
            }
            if asset_ids::read_meta(&dst).map(|m| m.uid) != Some(uid) {
                return Err(format!("{}: неверный UID на диске", member.old));
            }
            plan.members[i].new_uid = Some(uid);
        }
    }
    Ok(())
}

#[derive(Clone)]
struct Operation {
    from: PathBuf,
    to: PathBuf,
    copy: bool,
}

fn execute_operations(
    root: &Path,
    operations: &[Operation],
    created: &mut Vec<PathBuf>,
    completed: &mut Vec<Operation>,
) -> Result<(), String> {
    for operation in operations {
        secure_internal(root, &operation.from)?;
        secure_internal(root, &operation.to)?;
        if metadata_if_exists(&operation.to)?.is_some() {
            return Err(format!("Цель уже существует: {}", operation.to.display()));
        }
        let parent = operation.to.parent().ok_or("Недопустимая цель")?;
        let mut missing = Vec::new();
        let mut current = parent;
        while metadata_if_exists(current)?.is_none() {
            missing.push(current.to_path_buf());
            current = current.parent().ok_or("Недопустимая папка назначения")?;
        }
        for path in missing.into_iter().rev() {
            fs::create_dir(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            created.push(path);
        }
        if operation.copy {
            copy_regular(&operation.from, &operation.to)?;
        } else {
            rename_no_replace(&operation.from, &operation.to).map_err(|e| {
                format!(
                    "{} → {}: {e}",
                    operation.from.display(),
                    operation.to.display()
                )
            })?;
        }
        completed.push(operation.clone());
    }
    Ok(())
}

fn rollback_operations(completed: &[Operation], created: &[PathBuf]) -> Vec<String> {
    let mut errors = Vec::new();
    for operation in completed.iter().rev() {
        let result = if operation.copy {
            fs::remove_file(&operation.to)
        } else {
            // Never overwrite a file created externally during rollback.
            match fs::symlink_metadata(&operation.from) {
                Ok(_) => Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "Исходный путь занят",
                )),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    rename_no_replace(&operation.to, &operation.from)
                }
                Err(e) => Err(e),
            }
        };
        if let Err(e) = result {
            errors.push(format!("{}: {e}", operation.to.display()));
        }
    }
    for path in created.iter().rev() {
        let _ = fs::remove_dir(path);
    }
    errors
}

fn commit_copy(root: &Path, plan: &Plan, stage: &Stage) -> Result<(), String> {
    let mut operations = Vec::new();
    for (group, entry) in plan.roots.iter().enumerate() {
        let top = stage.top(plan, group);
        let dest = root.join(&entry.new);
        if entry.folder {
            operations.push(Operation {
                from: top,
                to: dest,
                copy: false,
            });
        } else {
            for child in fs::read_dir(top.parent().unwrap()).map_err(|e| e.to_string())? {
                let child = child.map_err(|e| e.to_string())?;
                operations.push(Operation {
                    from: child.path(),
                    to: dest.parent().unwrap().join(child.file_name()),
                    copy: false,
                });
            }
        }
    }
    let mut completed = Vec::new();
    let mut created = Vec::new();
    if let Err(e) = execute_operations(root, &operations, &mut created, &mut completed) {
        let rollback = rollback_operations(&completed, &created);
        return Err(with_rollback(e, &rollback));
    }
    Ok(())
}

fn with_rollback(error: String, rollback: &[String]) -> String {
    if rollback.is_empty() {
        format!("{error}; операция отменена")
    } else {
        format!("{error}; ОШИБКИ ОТКАТА: {}", rollback.join("; "))
    }
}

fn runtime_bundle(
    root: &Path,
    src: &Path,
    dst: &Path,
    uid: u64,
    operations: &mut Vec<Operation>,
) -> Result<(), String> {
    let bucket = format!("{:02x}", (uid >> 56) as u8);
    let from = src
        .parent()
        .unwrap()
        .join(asset_ids::RUNTIMES_DIR)
        .join(&bucket);
    let to = dst
        .parent()
        .unwrap()
        .join(asset_ids::RUNTIMES_DIR)
        .join(&bucket);
    secure_internal(root, &from)?;
    secure_internal(root, &to)?;
    if from == to || metadata_if_exists(&from)?.is_none() {
        return Ok(());
    }
    let prefix = format!("{uid:016x}");
    for entry in fs::read_dir(&from).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            let data = metadata_if_exists(&entry.path())?.ok_or("Runtime исчез")?;
            if !data.is_file() {
                return Err(format!("Некорректный runtime {}", entry.path().display()));
            }
            operations.push(Operation {
                from: entry.path(),
                to: to.join(entry.file_name()),
                copy: false,
            });
        }
    }
    Ok(())
}

fn move_operations(root: &Path, plan: &Plan) -> Result<Vec<Operation>, String> {
    let mut operations = Vec::new();
    let moving: HashSet<_> = plan.members.iter().map(|m| path_key(&m.old)).collect();
    for entry in &plan.roots {
        let src = root.join(&entry.old);
        let dst = root.join(&entry.new);
        operations.push(Operation {
            from: src.clone(),
            to: dst.clone(),
            copy: false,
        });
        if entry.folder {
            continue;
        }
        for (from, to) in [
            (asset_ids::meta_path_of(&src), asset_ids::meta_path_of(&dst)),
            (
                graphon_render::paint::paint_sidecar_path(&src),
                graphon_render::paint::paint_sidecar_path(&dst),
            ),
        ] {
            if let Some(meta) = metadata_if_exists(&from)? {
                if !meta.is_file() {
                    return Err(format!("Некорректный sidecar {}", from.display()));
                }
                operations.push(Operation {
                    from,
                    to,
                    copy: false,
                });
            }
        }
        if is_mesh_source(&src) {
            let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
            let mut shared = false;
            for sibling in fs::read_dir(src.parent().unwrap()).map_err(|e| e.to_string())? {
                let path = sibling.map_err(|e| e.to_string())?.path();
                if path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.eq_ignore_ascii_case(stem))
                    && is_mesh_source(&path)
                    && !moving.contains(&path_key(&root_rel(root, &path)))
                {
                    shared = true;
                }
            }
            for (from, to) in stem_sidecar_paths(&src)
                .into_iter()
                .zip(stem_sidecar_paths(&dst))
            {
                if let Some(meta) = metadata_if_exists(&from)? {
                    if !meta.is_file() {
                        return Err(format!("Некорректный sidecar {}", from.display()));
                    }
                    operations.push(Operation {
                        from,
                        to,
                        copy: shared,
                    });
                }
            }
        }
        if let Some(uid) = plan
            .members
            .iter()
            .find(|m| m.old == entry.old)
            .and_then(|m| m.old_uid)
        {
            runtime_bundle(root, &src, &dst, uid, &mut operations)?;
        }
    }
    let mut seen = HashSet::new();
    operations.retain(|op| seen.insert((op.from.clone(), op.to.clone())));
    let mut destinations = HashSet::new();
    for op in &operations {
        secure_internal(root, &op.from)?;
        secure_internal(root, &op.to)?;
        if metadata_if_exists(&op.to)?.is_some()
            || !destinations.insert(path_key(&root_rel(root, &op.to)))
        {
            return Err(format!("Коллизия цели {}", op.to.display()));
        }
    }
    Ok(operations)
}

fn commit_move(
    root: &Path,
    plan: &Plan,
    rewrites: &[RefRewrite],
    refs: &RefMap<'_>,
) -> Result<(), String> {
    let operations = move_operations(root, plan)?;
    let mut completed = Vec::new();
    let mut created = Vec::new();
    let mut changed_docs: Vec<(PathBuf, &str)> = Vec::new();
    let mut minted = Vec::new();
    let result = (|| {
        execute_operations(root, &operations, &mut created, &mut completed)?;
        for member in &plan.members {
            if let Some(kind) = member.kind {
                if member.old_uid.is_none() {
                    let path = root.join(&member.new);
                    let meta = asset_ids::meta_path_of(&path);
                    install_new_uid(&path, kind)?;
                    minted.push(meta);
                }
            }
        }
        for rewrite in rewrites {
            let path = checked_rel(root, &refs.mapped_rel(&rewrite.rel), false)?;
            if fs::read_to_string(&path).map_err(|e| e.to_string())? != rewrite.before {
                return Err(format!("{}: файл изменился после проверки", rewrite.rel));
            }
            replace_file_atomic(&path, rewrite.after.as_bytes())?;
            changed_docs.push((path, rewrite.before.as_str()));
        }
        Ok(())
    })();
    if let Err(error) = result {
        let mut rollback = Vec::new();
        for (path, before) in changed_docs.into_iter().rev() {
            if let Err(e) = replace_file_atomic(&path, before.as_bytes()) {
                rollback.push(e);
            }
        }
        for meta in minted.into_iter().rev() {
            if meta.exists() {
                if let Err(e) = fs::remove_file(&meta) {
                    rollback.push(e.to_string());
                }
            }
        }
        rollback.extend(rollback_operations(&completed, &created));
        return Err(with_rollback(error, &rollback));
    }
    Ok(())
}

pub(super) fn transfer(
    root: &Path,
    index: &crate::refs_index::RefsIndex,
    rels: &[String],
    dest: &str,
    copy: bool,
    open_users: &[String],
) -> TransferReport {
    let result: Result<TransferReport, String> = (|| {
        let mut plan = build_plan(root, rels, dest, copy)?;
        if plan.roots.is_empty() {
            return Ok(TransferReport {
                skipped: plan.skipped,
                ..Default::default()
            });
        }
        validate_gltf_dependencies(root, &plan)?;
        let registry = AssetRegistry::scan_read_only(root);
        RefMap::new(root, &plan, &registry)?;
        let mut rewritten = Vec::new();
        if copy {
            let stage = Stage::new(root)?;
            stage_copy(root, &mut plan, &stage, &registry)?;
            let refs = RefMap::new(root, &plan, &registry)?;
            let rewrites = reference_plan(root, index, &refs, true, &[])?;
            for rewrite in rewrites {
                let member = refs
                    .member(&rewrite.rel)
                    .ok_or("Документ вне группы копирования")?;
                let path = stage.target(&plan, member.group, &member.new);
                if fs::read_to_string(&path).map_err(|e| e.to_string())? != rewrite.before {
                    return Err(format!(
                        "{}: исходный документ изменился после staging",
                        rewrite.rel
                    ));
                }
                replace_file_atomic(&path, rewrite.after.as_bytes())?;
                if let Some(kind) = member.kind {
                    let hash = asset_ids::content_hash(&path).ok_or("Не прочитана копия")?;
                    let updated = asset_ids::refresh_meta_hashed(&path, kind, Some(hash))
                        .ok_or("Не обновлена .meta копии")?;
                    if Some(updated.record.uid) != member.new_uid {
                        return Err("UID копии изменился".into());
                    }
                }
            }
            commit_copy(root, &plan, &stage)?;
        } else {
            let refs = RefMap::new(root, &plan, &registry)?;
            let rewrites = reference_plan(root, index, &refs, false, open_users)?;
            commit_move(root, &plan, &rewrites, &refs)?;
            rewritten.extend(rewrites.into_iter().map(|r| refs.mapped_rel(&r.rel)));
        }
        Ok(TransferReport {
            rewritten,
            pairs: plan
                .roots
                .into_iter()
                .map(|entry| (entry.old, entry.new))
                .collect(),
            skipped: plan.skipped,
            ..Default::default()
        })
    })();
    result.unwrap_or_else(|error| TransferReport {
        errors: vec![error],
        ..Default::default()
    })
}

/// F2/explicit name uses the same manifest, reference plan and rollback as
/// a batch move, but never invents a suffix or overwrites a collision.
pub(super) fn rename_one(
    root: &Path,
    index: &crate::refs_index::RefsIndex,
    old: &str,
    name: &str,
    open_users: &[String],
) -> Result<(String, Vec<String>), String> {
    if !valid_entry_name(name) {
        return Err(format!("Недопустимое имя: {name}"));
    }
    let source = checked_rel(root, old, false)?;
    let meta = metadata_if_exists(&source)?.ok_or_else(|| format!("{old}: ассет не найден"))?;
    let folder = meta.is_dir();
    if !folder && !meta.is_file() {
        return Err(format!("{old}: неподдерживаемый тип"));
    }
    if !folder && asset_ids::meta_kind_of(last_seg(old)).is_some() {
        let old_ext = source
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let new_ext = Path::new(name)
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if !old_ext.eq_ignore_ascii_case(new_ext) {
            return Err("F2 не меняет формат ассета; используйте импорт/конверсию".into());
        }
    }
    let new = join_rel(parent_of(old), name);
    if old == new {
        return Ok((new, Vec::new()));
    }
    let target = checked_rel(root, &new, false)?;
    for path in candidate_paths(&target, folder) {
        secure_internal(root, &path)?;
        if metadata_if_exists(&path)?.is_some() {
            return Err(format!("{}: имя уже существует", path.display()));
        }
    }
    let mut plan = Plan::default();
    plan.roots.push(RootEntry {
        old: old.into(),
        new: new.clone(),
        folder,
    });
    if folder {
        check_tree_no_links(&source)?;
        collect_folder(root, &mut plan, 0, old, &new, false)?;
    } else {
        plan.members
            .push(source_member(root, old.into(), new.clone(), 0)?);
    }
    validate_gltf_dependencies(root, &plan)?;
    let registry = AssetRegistry::scan_read_only(root);
    let refs = RefMap::new(root, &plan, &registry)?;
    let rewrites = reference_plan(root, index, &refs, false, open_users)?;
    commit_move(root, &plan, &rewrites, &refs)?;
    let rewritten = rewrites
        .into_iter()
        .map(|r| refs.mapped_rel(&r.rel))
        .collect();
    Ok((new, rewritten))
}
