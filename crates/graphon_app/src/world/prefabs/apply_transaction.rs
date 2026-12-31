//! Atomic publication of one source document and the matching instance revision.
use super::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(crate) struct PrefabApplyTransaction {
    root: PathBuf,
    path: PathBuf,
    before: Box<PrefabInstance>,
    after: Box<PrefabInstance>,
}

fn source_target(world: &World, inst: &PrefabInstance, root: &Path) -> Result<PathBuf, String> {
    let source = if inst.source_uid != 0 {
        world
            .assets
            .path_of(inst.source_uid)
            .unwrap_or(&inst.source_path)
    } else {
        &inst.source_path
    };
    let rel = crate::asset_mounts::normalize_rel(source)
        .filter(|s| {
            Path::new(s)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("gesp"))
        })
        .ok_or("Apply: нужен относительный путь к файлу .gesp внутри assets")?;
    if let Some(active) = crate::asset_mounts::active() {
        if active.is_mod_file(&rel) {
            return Err("Apply: источник переопределён подключённым модом".into());
        }
    }
    let root = root
        .canonicalize()
        .map_err(|e| format!("{}: {e}", root.display()))?;
    let path = root
        .join(rel)
        .canonicalize()
        .map_err(|e| format!("{source}: {e}"))?;
    if !path.starts_with(&root) || !path.is_file() {
        return Err("Apply: источник отсутствует или находится вне assets".into());
    }
    Ok(path)
}


fn update_leaf_dependency(inst:&mut PrefabInstance, registry:&crate::asset_ids::AssetRegistry) {
    if !inst.source_dependencies.is_empty() {
        let path=registry.path_of(inst.source_uid).filter(|_|inst.source_uid!=0).unwrap_or(&inst.source_path);
        if let (Some(key),Some(bytes))=(crate::asset_mounts::normalize_rel(path), inst.source_bytes.clone()) {
            inst.source_dependencies.insert(key,bytes);
        }
    }
}

impl World {
    pub(crate) fn apply_prefab_property(&mut self, i:usize, node:u64, path:&str)->Result<PrefabApplyTransaction,String>{
        let mounts=crate::asset_mounts::active();
        let root=mounts.as_ref().map_or_else(||Path::new(crate::asset_ids::ASSETS_ROOT),|m|m.base());
        self.apply_property_in_root(i,node,path,root)
    }

    pub(crate) fn apply_property_in_root(&mut self, i:usize,node:u64,property_path:&str,root:&Path)->Result<PrefabApplyTransaction,String>{
        if self.playing {return Err("Apply не выполняется во время Play".into())}
        let property=self.prefab_property(i,node,property_path)?;
        let before=&self.prefab_instances[i];
        let root=root.canonicalize().map_err(|e|e.to_string())?;
        let path=source_target(self,before,&root)?;
        let original=before.source_bytes.as_deref().ok_or("Исходная ревизия не загружена")?;
        let source_ref=crate::scene::GesRef{uid:before.source_uid,path:before.source_path.clone()};
        let mut after=before.clone();
        let (bytes,scene)=if let Some(bytes)=crate::world::prefab_graph::write_variant_property(original,&property.selected)? {
            let old=crate::world::prefab_graph::resolve_at(&self.assets,&root,&source_ref)?;
            if old.template!=before.template || (!before.source_dependencies.is_empty() && old.dependencies!=before.source_dependencies) {
                return Err("Основание или зависимость варианта изменились".into())
            }
            let new=crate::world::prefab_graph::resolve_revision_at(&self.assets,&root,&source_ref,&bytes)?;
            if new.template!=property.source {return Err("Патч варианта изменяет другие свойства".into())}
            after.source_dependencies=new.dependencies;
            (bytes,new.template)
        } else {
            if crate::world::prefab_graph::is_composite(original)? {return Err("Вложенный префаб: откройте исходный шаблон или создайте вариант".into())}
            super::apply_document::write_revision(original,&before.template,&property.source,&self.assets)?
        };
        if super::property::value(&scene,node,property_path).as_ref()!=Some(&property.current) {
            return Err("Запись не сохранила типизированное значение свойства".into())
        }
        after.patches=property.remaining;
        after.template=scene;
        after.source_bytes=Some(Arc::from(bytes));
        update_leaf_dependency(&mut after,&self.assets);
        let change=PrefabApplyTransaction {root,path,before:Box::new(before.clone()),after:Box::new(after)};
        change.apply(self,false)?;
        Ok(change)
    }

    pub(crate) fn apply_instance_to_prefab(
        &mut self,
        i: usize,
    ) -> Result<PrefabApplyTransaction, String> {
        let mounts = crate::asset_mounts::active();
        let root = mounts
            .as_ref()
            .map_or_else(|| Path::new(crate::asset_ids::ASSETS_ROOT), |m| m.base());
        self.apply_instance_in_root(i, root)
    }

    pub(crate) fn apply_instance_in_root(
        &mut self,
        i: usize,
        root: &Path,
    ) -> Result<PrefabApplyTransaction, String> {
        if self.playing {
            return Err("Apply не выполняется во время Play".into());
        }
        let before = self.prefab_instances.get(i).ok_or("инстанс не найден")?;
        let root = root
            .canonicalize()
            .map_err(|e| format!("{}: {e}", root.display()))?;
        let path = source_target(self, before, &root)?;
        let original = before
            .source_bytes
            .as_ref()
            .ok_or("Apply: исходная ревизия не загружена; переоткройте сцену")?;
        if std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))? != &**original {
            return Err("Apply: шаблон изменён извне; переоткройте сцену перед применением".into());
        }
        if crate::world::prefab_graph::is_composite(original)? {
            return Err("Полный Apply для вложенного префаба или варианта запрещён: выберите отдельное свойство либо измените источник в Prefab Mode".into());
        }
        let frame = self.instance_trs(before.instance_id);
        if !frame.is_finite() || frame.determinant().abs() < 1e-12 || !frame.inverse().is_finite() {
            return Err("Apply: необратимый трансформ экземпляра; проверьте масштаб".into());
        }
        let map = self.prefab_template_ids(before);
        if map.len() != before.entity_ids.len()
            || before.entity_ids.iter().any(|id| !self.entity_exists(*id))
        {
            return Err("Apply: структура экземпляра неполна; оригинал сохранён".into());
        }
        // Old readers deliberately skip unsupported overrides to keep a scene open.
        // Apply is destructive to that override list: require each entry to be consumed.
        let mut effective = before.template.clone();
        for patch in &before.patches {
            let previous = effective.clone();
            effective.apply_spawn_patches(std::slice::from_ref(patch), &self.assets)?;
            if effective == previous {
                let key = match patch {
                    GesPatch::Set { node, prop, .. } => format!("{node}.{prop}"),
                    GesPatch::Add { node, .. } => format!("add:{node}"),
                    GesPatch::Remove { node } => format!("remove:{node}"),
                };
                return Err(format!("Apply: изменение {key} не применилось или повторяет исходное значение. Проверьте патч или выполните Revert; файл сохранён без изменений"));
            }
        }
        let mut after = before.clone();
        after.template = self.instance_content_scene(before);
        // Publishing multiple GEI files is a different transaction; never flatten or drop their data.
        if !after.template.scatter_fields.is_empty() {
            return Err(
                "Apply не поддерживает шаблоны с файлами расселения; оригинал сохранён".into(),
            );
        }
        after.patches.clear();
        let (bytes, scene) = super::apply_document::write_revision(
            original,
            &before.template,
            &after.template,
            &self.assets,
        )?;
        after.template = scene;
        after.source_bytes = Some(Arc::from(bytes));
        update_leaf_dependency(&mut after,&self.assets);
        let change = PrefabApplyTransaction {
            root,
            path,
            before: Box::new(before.clone()),
            after: Box::new(after),
        };
        change.apply(self, false)?;
        Ok(change)
    }
}

impl PrefabApplyTransaction {
    pub(crate) fn apply(&self, world: &mut World, undo: bool) -> Result<(), String> {
        let (expected, target) = if undo {
            (&self.after, &self.before)
        } else {
            (&self.before, &self.after)
        };
        let idx = world
            .instance_index(expected.instance_id)
            .ok_or("инстанс префаба отсутствует")?;
        let current = &world.prefab_instances[idx];
        if current.source_uid != expected.source_uid
            || current.entity_ids != expected.entity_ids
            || current.patches != expected.patches
            || current.source_dependencies != expected.source_dependencies
            || current.source_bytes != expected.source_bytes
            || source_target(world, current, &self.root)? != self.path
        {
            return Err("Apply: экземпляр или источник изменены; операция отменена".into());
        }
        if !expected.source_dependencies.is_empty() {
            let source = crate::scene::GesRef {uid:current.source_uid,path:current.source_path.clone()};
            let resolved=crate::world::prefab_graph::resolve_at(&world.assets,&self.root,&source)?;
            if resolved.dependencies!=expected.source_dependencies {return Err("Зависимости префаба изменились: публикация отменена".into())}
        }
        let expected = expected
            .source_bytes
            .as_deref()
            .ok_or("отсутствует исходная ревизия")?;
        let updated = target
            .source_bytes
            .as_deref()
            .ok_or("отсутствует целевая ревизия")?;
        crate::scene::gei::replace_checked(&self.path, expected, updated)?;
        // Disk is committed; all fallible work precedes the in-memory publication.
        world.prefab_instances[idx] = (**target).clone();
        world.rebuild_prefab_links();
        world.queue_prefab_reload(&target.source_path);
        world.touch();
        Ok(())
    }
}
