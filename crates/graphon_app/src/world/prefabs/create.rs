//! Explicit non-destructive hierarchy export. Original entity identities (including
//! inbound scene references) are never rewritten as a side effect of asset creation.
use super::*;
use crate::{
    asset_ids,
    scene::{GesDocument, GesKind, GesNode, GesTransform},
};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    path::Path,
};

fn transform_matrix(t: GesTransform) -> Mat4 {
    trs(
        t.pos.into(),
        vec3(t.rot_x, t.rot_y, t.rot_z),
        t.scale.into(),
    )
}

fn exact_transform(matrix: Mat4, id: u64) -> Result<GesTransform, String> {
    if !matrix.is_finite() || matrix.determinant().abs() < 1e-12 {
        return Err(format!(
            "Невырожденная трансформация необходима у ноды {id}"
        ));
    }
    let (p, r, s) = crate::scene::decompose_trs(matrix);
    let t = GesTransform {
        pos: p.to_array(),
        rot_x: r.x,
        rot_y: r.y,
        rot_z: r.z,
        scale: s.to_array(),
    };
    let a = matrix.to_cols_array();
    let b = transform_matrix(t).to_cols_array();
    if a.iter()
        .zip(b)
        .any(|(x, y)| (x - y).abs() > 0.0001 * x.abs().max(1.0))
    {
        return Err(format!(
            "Трансформация ноды {id} содержит сдвиг осей (shear), не представимый в .gesp"
        ));
    }
    Ok(t)
}

fn valid_name(name: &str) -> bool {
    crate::content_browser::valid_entry_name(name) && !name.trim().is_empty() && name.trim() == name
}

fn write_exclusive(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if let Err(e) = f.write_all(bytes).and_then(|_| f.sync_all()) {
        drop(f);
        let _ = fs::remove_file(path);
        return Err(format!("{}: {e}", path.display()));
    }
    Ok(())
}

impl World {
    /// Write under the project root without following redirections. Claim the meta
    /// first, so a watcher cannot invent a different UID between source and meta.
    fn publish_new_prefab(&mut self, root: &Path, rel: &str, bytes: &[u8]) -> Result<(), String> {
        let disk = asset_ids::checked_index_path(root, rel).ok_or("Недопустимый путь к префабу")?;
        let dir = disk.parent().ok_or("Недопустимый путь")?;
        let root_abs = root.canonicalize().map_err(|e| e.to_string())?;
        let mut current = root.to_path_buf();
        for part in dir
            .strip_prefix(root)
            .map_err(|e| e.to_string())?
            .components()
        {
            let std::path::Component::Normal(p) = part else {
                return Err("Недопустимый каталог".into());
            };
            current.push(p);
            if !current.exists() {
                fs::create_dir(&current).map_err(|e| e.to_string())?;
            }
            let md = fs::symlink_metadata(&current).map_err(|e| e.to_string())?;
            if !md.is_dir()
                || asset_ids::is_redirected(&md)
                || !current
                    .canonicalize()
                    .map_err(|e| e.to_string())?
                    .starts_with(&root_abs)
            {
                return Err("Каталог префаба вне проекта или перенаправлен".into());
            }
        }
        let meta = asset_ids::meta_path_of(&disk);
        if fs::symlink_metadata(&disk).is_ok()
            || fs::symlink_metadata(&meta).is_ok()
            || self.assets.uid_of(rel).is_some()
        {
            return Err(format!(
                "«{rel}» или его .meta уже существует. Выберите другое имя."
            ));
        }
        let uid = loop {
            let id = asset_ids::new_uid();
            if id != 0 && self.assets.path_of(id).is_none() {
                break id;
            }
        };
        let meta_bytes = format!("uid: {uid}\nkind: Prefab\n");
        crate::content_browser::publish_file_bundle(&disk, |staged| {
            write_exclusive(&asset_ids::meta_path_of(staged), meta_bytes.as_bytes())?;
            write_exclusive(staged, bytes)?;
            if fs::read(staged).ok().as_deref() != Some(bytes)
                || !asset_ids::read_meta(staged)
                    .is_some_and(|m| m.uid == uid && m.kind == Some(asset_ids::MetaKind::Prefab))
            {
                return Err(format!(
                    "«{rel}»: контрольное чтение .gesp/.meta не совпало"
                ));
            }
            Ok(())
        })?;
        self.assets.upsert_record(root, rel, uid);
        let _ = self.refresh_asset_record_in(root, rel);
        if self.assets.uid_of(rel) != Some(uid) {
            return Err(format!(
                "«{rel}» записан, но реестр не подтвердил UID {uid}"
            ));
        }
        Ok(())
    }

    pub(crate) fn create_hierarchy_prefab_in(
        &mut self,
        selected: &[u64],
        name: &str,
        root: &Path,
    ) -> Result<String, String> {
        self.create_hierarchy_prefab_at(selected, name, root, "prefabs")
    }

    /// The folder is relative to assets (empty = root). Do not normalize bad
    /// components away or permit platform-specific prefixes/redirected paths.
    pub(crate) fn create_hierarchy_prefab_at(
        &mut self,
        selected: &[u64],
        name: &str,
        root: &Path,
        folder: &str,
    ) -> Result<String, String> {
        if !folder.is_empty() && !folder.split('/').all(valid_name) {
            return Err("Недопустимый путь к папке префаба".into());
        }
        if self.playing {
            return Err("Создание шаблона недоступно в Play".into());
        }
        if !valid_name(name) {
            return Err("Недопустимое имя префаба".into());
        }
        let doc = self.hierarchy_prefab_document(selected, name)?;
        SceneData::validate_prefab_document_ids(&doc)?;
        let bytes = serde_yaml_ng::to_string(&doc).map_err(|e| e.to_string())?;
        let mut content = SceneData::from_ges_str(&bytes, &self.assets)?;
        content.apply_spawn_patches(&[], &self.assets)?;
        let rel = if folder.is_empty() {
            format!("{name}.gesp")
        } else {
            format!("{folder}/{name}.gesp")
        };
        self.publish_new_prefab(root, &rel, bytes.as_bytes())?;
        Ok(rel)
    }

    fn hierarchy_prefab_document(
        &self,
        selected: &[u64],
        name: &str,
    ) -> Result<GesDocument, String> {
        let mut parents = HashMap::new();
        let mut children: HashMap<u64, Vec<u64>> = HashMap::new();
        let mut unsupported = HashSet::new();
        macro_rules! index {
            ($pool:ident,$ok:expr) => {
                for n in &self.$pool {
                    if n.id == 0 || parents.insert(n.id, n.parent).is_some() {
                        return Err(format!("Некорректный ID {}", n.id));
                    }
                    if let Some(p) = n.parent {
                        children.entry(p).or_default().push(n.id);
                    }
                    if !$ok {
                        unsupported.insert(n.id);
                    }
                }
            };
        }
        index!(instances, true);
        index!(groups, true);
        index!(lights, true);
        index!(decals, true);
        index!(emitters, true);
        index!(particles, true);
        index!(cameras, false);
        index!(post_volumes, false);
        index!(fog_volume_nodes, false);
        index!(reflection_probe_nodes, false);
        if selected.is_empty() || selected.iter().any(|id| !parents.contains_key(id)) {
            return Err("Нет допустимого выделения сцены".into());
        }
        let mut keep = HashSet::new();
        let mut pending = selected.to_vec();
        while let Some(id) = pending.pop() {
            if !keep.insert(id) {
                continue;
            }
            if unsupported.contains(&id) || self.link_of(id).is_some() {
                return Err(format!("Нода {id} не может быть скопирована без потери типа или связи с исходным префабом"));
            }
            if let Some(kids) = children.get(&id) {
                pending.extend(kids);
            }
        }
        // No entity is silently dropped by the serializer or materializer.
        if self
            .physics_joints
            .iter()
            .any(|j| keep.contains(&j.a) || keep.contains(&j.b))
        {
            return Err("Связи физических тел пока не поддерживаются экземплярами префаба".into());
        }
        let mut roots = Vec::new();
        for id in selected {
            if parents[id].is_none_or(|p| !keep.contains(&p)) && !roots.contains(id) {
                roots.push(*id)
            }
        }
        let anchor = *roots.first().ok_or("Цикл иерархии")?;
        let pivot = self
            .world_transform_of(anchor)
            .ok_or("Трансформация корня отсутствует")?
            .w_axis
            .truncate();
        let pivot_inv = Mat4::from_translation(-pivot);
        let mut scene = crate::scene::content_scene(
            name.to_owned(),
            self.instances
                .iter()
                .enumerate()
                .filter(|(_, n)| keep.contains(&n.id))
                .filter_map(|(i, _)| crate::scene::author_object(self, i))
                .collect(),
            self.lights
                .iter()
                .filter(|n| keep.contains(&n.id))
                .map(|l| crate::scene::author_light(self, l))
                .collect(),
            self.decals
                .iter()
                .enumerate()
                .filter(|(_, n)| keep.contains(&n.id))
                .filter_map(|(i, _)| crate::scene::author_decal(self, i))
                .collect(),
            self.emitters
                .iter()
                .filter(|n| keep.contains(&n.id))
                .map(crate::scene::author_emitter)
                .collect(),
            self.particles
                .iter()
                .filter(|n| keep.contains(&n.id))
                .map(crate::scene::author_particles)
                .collect(),
            self.groups
                .iter()
                .enumerate()
                .filter(|(_, n)| keep.contains(&n.id))
                .filter_map(|(i, _)| crate::scene::author_group(self, i))
                .collect(),
            vec![],
        );
        scene.deformables = self
            .deformable_scene
            .iter()
            .filter(|(id, _)| keep.contains(id))
            .map(|(id, v)| (*id, v.clone()))
            .collect();
        scene.child_order = self.child_order.clone();
        let hosts: HashSet<_> = scene
            .objects
            .iter()
            .map(|n| n.id)
            .chain(scene.groups.iter().map(|n| n.id))
            .collect();
        for &id in &keep {
            if parents[&id].is_some_and(|p| keep.contains(&p) && !hosts.contains(&p)) {
                return Err(format!("Неподдерживаемый тип родителя ноды {id}"));
            }
        }
        let mut doc = scene.to_ges(Some(&self.assets));
        let mut top: HashMap<_, _> = std::mem::take(&mut doc.nodes)
            .into_iter()
            .map(|n| (n.id, n))
            .collect();
        let mut ordered = Vec::new();
        for root in roots {
            let mut n = top
                .remove(&root)
                .ok_or("Потерян корень при записи иерархии")?;
            let relative = pivot_inv
                * self
                    .world_transform_of(root)
                    .ok_or("Исходная нода исчезла")?;
            if hosts.contains(&root) {
                n.transform = exact_transform(relative, root)?;
            } else {
                // A light/decal/audio/particle cannot own a prefab transform. Keep its
                // actual payload-local matrix; a group supplies the parent's missing frame.
                let local = self
                    .entity_local_parent_of(root)
                    .ok_or("Локальная матрица отсутствует")?
                    .0;
                let frame = exact_transform(relative * local.inverse(), root)?;
                let mut wrapper = GesNode::bare(new_scene_id(), &n.name, GesKind::Group, frame);
                wrapper.children.push(n);
                n = wrapper;
            }
            ordered.push(n);
        }
        if !top.is_empty() {
            return Err("Потеря родительской связи при записи шаблона".into());
        }
        if ordered.len() == 1 {
            doc.nodes = ordered;
        } else {
            let mut container =
                GesNode::bare(new_scene_id(), name, GesKind::Group, Default::default());
            container.children = ordered;
            doc.nodes = vec![container];
        }
        let mut ids = HashSet::new();
        let mut nodes: Vec<_> = doc.nodes.iter_mut().collect();
        while let Some(n) = nodes.pop() {
            if !ids.insert(n.id) {
                return Err("Повтор ID в иерархии".into());
            };
            n.deformable = crate::scene::deformable_to_ges(
                self.deformable_scene.get(&n.id),
                Some(&self.assets),
            );
            nodes.extend(&mut n.children);
        }
        if !keep.is_subset(&ids) {
            return Err("Сериализация потеряла ноду; файл не записан".into());
        }
        Ok(doc)
    }
}

impl World {
    /// A Variant owns only its link and patches; the original hierarchy is not baked.
    pub(crate) fn create_prefab_variant_in(
        &mut self,
        base_rel: &str,
        name: &str,
        root: &Path,
    ) -> Result<String, String> {
        if self.playing || !valid_name(name) {
            return Err("Недопустимое имя варианта или Play активен".into());
        }
        let base = asset_ids::checked_index_path(root, base_rel)
            .ok_or("Недопустимый путь к базовому префабу")?;
        if !base
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("gesp"))
        {
            return Err("Нужен файл .gesp".into());
        }
        asset_ids::checked_index_path(root, &format!("{base_rel}.meta"))
            .ok_or("Недопустимый путь к .meta базового префаба")?;
        let meta = asset_ids::read_meta(&base)
            .filter(|m| m.kind.is_none_or(|k| k == asset_ids::MetaKind::Prefab))
            .ok_or("Нет действительного .meta базового префаба")?;
        if self.assets.uid_of(base_rel) != Some(meta.uid) {
            return Err("UID базового префаба изменился; обновите браузер".into());
        }
        let parent = Path::new(base_rel).parent().unwrap_or(Path::new(""));
        let rel = parent
            .join(format!("{name}.gesp"))
            .to_string_lossy()
            .replace('\\', "/");
        let base_ref = GesRef {
            uid: meta.uid,
            path: base_rel.into(),
        };
        let bytes = crate::world::prefab_graph::variant_bytes(&base_ref, &[])?;
        crate::world::prefab_graph::resolve_revision_at(
            &self.assets,
            root,
            &GesRef {
                uid: 0,
                path: rel.clone(),
            },
            &bytes,
        )?;
        self.publish_new_prefab(root, &rel, &bytes)?;
        Ok(rel)
    }
}
