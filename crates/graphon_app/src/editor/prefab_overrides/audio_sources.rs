//! Audio sources are leaf entities, not duplicate component payloads. A local
//! addition/removal edits only the owning instance's patches and is one undo.
use super::*;
use std::collections::BTreeMap;
use std::sync::Arc;

/// One structural leaf transaction. Never snapshots or reinstalls the list of
/// all prefab instances. Another owner's live reload is outside this command.
#[derive(Clone, Debug)]
pub(crate) struct PrefabAudioChange {
    link: crate::world::PrefabLink,
    emitter: AudioEmitter,
    pool_row: usize,
    member_row: usize,
    adding: bool,
    before: Vec<crate::scene::GesPatch>,
    after: Vec<crate::scene::GesPatch>,
    source: Option<Arc<[u8]>>,
    dependencies: BTreeMap<String, Arc<[u8]>>,
}
impl PrefabAudioChange {
    pub(crate) fn spawned_id(&self) -> Option<u64> {
        self.adding.then_some(self.emitter.id)
    }
    pub(crate) fn apply(&self, world: &mut World, undo: bool) -> Result<(), String> {
        let index = world
            .instance_index(self.link.instance_id)
            .ok_or("Экземпляр префаба исчез")?;
        let p = &world.prefab_instances[index];
        let (expected, patched) = if undo {
            (&self.after, &self.before)
        } else {
            (&self.before, &self.after)
        };
        if p.patches != *expected
            || p.source_bytes != self.source
            || p.source_dependencies != self.dependencies
        {
            return Err(
                "Исходник или правки этого экземпляра изменились; история звука сохранена".into(),
            );
        }
        let sid = self.emitter.id;
        let insert = self.adding != undo;
        if insert {
            if world.entity_exists(sid)
                || world.link_of(sid).is_some()
                || p.entity_ids.contains(&sid)
                || world.instance_index(sid).is_some()
                || world.unresolved_prefab_ids().any(|id| id == sid)
                || world.scene_scatter.iter().any(|f| f.owner.id == sid)
                || self.emitter.parent.is_some_and(|id| {
                    world
                        .link_of(id)
                        .is_none_or(|link| link.instance_id != self.link.instance_id)
                })
            {
                return Err("ID источника занят или изменился его родитель".into());
            }
            world.insert_entity(
                EntitySlot::Emitter(self.pool_row.min(world.emitters.len())),
                EntityValue::Emitter(self.emitter.clone()),
            );
            world.prefab_links.insert(sid, self.link);
            let p = &mut world.prefab_instances[index];
            p.entity_ids
                .insert(self.member_row.min(p.entity_ids.len()), sid);
        } else {
            if world.authored_ref_to_prefab_audio(sid) {
                return Err(
                    "На источник звука ссылаются другие сущности; сначала снимите ссылки".into(),
                );
            }
            let row = world
                .emitters
                .iter()
                .position(|e| e.id == sid)
                .ok_or("Источник звука исчез")?;
            if !p.entity_ids.contains(&sid)
                || world.link_of(sid) != Some(self.link)
                || crate::scene::author_emitter(&world.emitters[row])
                    != crate::scene::author_emitter(&self.emitter)
            {
                return Err("Локальная версия источника звука изменилась".into());
            }
            world.remove_entity(EntitySlot::Emitter(row));
            world.prefab_links.remove(&sid);
            world.prefab_instances[index]
                .entity_ids
                .retain(|id| *id != sid);
        }
        world.prefab_instances[index].patches.clone_from(patched);
        world.recompute_hierarchy();
        world.touch();
        Ok(())
    }
}
impl EditorSession {
    fn editable_prefab_audio_owner(
        &self,
        world: &World,
        id: u64,
    ) -> Result<(usize, crate::world::PrefabLink), String> {
        if world.playing {
            return Err("Структуру префаба нельзя менять в Play".into());
        }
        if self
            .scene_of_entity(id)
            .is_some_and(|owner| owner != self.active_scene)
        {
            return Err("Для правки активируйте сцену, которой принадлежит источник".into());
        }
        let link = world.link_of(id).ok_or("Объект не принадлежит префабу")?;
        Ok((
            world
                .instance_index(link.instance_id)
                .ok_or("Префаб не найден")?,
            link,
        ))
    }

    pub(crate) fn prefab_audio_source_add(
        &mut self,
        world: &mut World,
        owner: u64,
        emitter: &AudioEmitter,
    ) -> Result<u64, String> {
        let (index, link) = self.editable_prefab_audio_owner(world, owner)?;
        let tid = crate::scene::new_scene_id();
        let sid = crate::scene::derived_id(link.instance_id, tid);
        if sid == 0
            || world.entity_exists(sid)
            || world.prefab_instances.iter().any(|i| i.instance_id == sid)
            || world.scene_scatter.iter().any(|f| f.owner.id == sid)
            || world.unresolved_prefab_ids().any(|id| id == sid)
            || self.scene_of_entity(sid).is_some()
        {
            return Err("Конфликт стабильного ID источника звука".into());
        }
        let mut live = emitter.clone();
        live.id = sid;
        live.parent = Some(owner);
        let mut author = crate::scene::author_emitter(&live);
        author.id = tid;
        author.parent = None;
        let mut standalone = crate::scene::content_scene(
            String::new(),
            vec![],
            vec![],
            vec![],
            vec![author],
            vec![],
            vec![],
            vec![],
        )
        .to_ges(Some(&world.assets));
        let child = standalone
            .nodes
            .pop()
            .ok_or("Не удалось записать источник звука")?;
        let dst = &world.prefab_instances[index];
        let mut patches = dst.patches.clone();
        patches.push(crate::scene::GesPatch::Add {
            node: link.template_id,
            child,
        });
        let mut checked = dst.template.clone();
        checked.apply_spawn_patches(&patches, &world.assets)?;
        let cmd = Command::PrefabAudio(Box::new(PrefabAudioChange {
            link: crate::world::PrefabLink {
                instance_id: link.instance_id,
                template_id: tid,
            },
            emitter: live,
            adding: true,
            pool_row: world.emitters.len(),
            member_row: dst.entity_ids.len(),
            before: dst.patches.clone(),
            after: patches,
            source: dst.source_bytes.clone(),
            dependencies: dst.source_dependencies.clone(),
        }));
        apply_command(world, &cmd, false)?;
        self.push(cmd);
        Ok(sid)
    }

    pub(crate) fn prefab_audio_source_remove(
        &mut self,
        world: &mut World,
        id: u64,
    ) -> Result<(), String> {
        let (index, link) = self.editable_prefab_audio_owner(world, id)?;
        let pool_row = world
            .emitters
            .iter()
            .position(|e| e.id == id)
            .ok_or("Источник звука не найден")?;
        let dst = &world.prefab_instances[index];
        let member_row = dst
            .entity_ids
            .iter()
            .position(|sid| *sid == id)
            .ok_or("Источник не принадлежит экземпляру")?;
        let mut patches = dst.patches.clone();
        if dst.root_entity == id {
            return Err("Нельзя удалить корень префаба как компонент".into());
        }
        // A newly added leaf can cancel its own Add; an inherited leaf needs a
        // tombstone, so refresh won't bring it back. Drop now-obsolete field Sets.
        let local_add = dst.patches.iter().any(
            |p| matches!(p,crate::scene::GesPatch::Add{child,..} if child.id==link.template_id),
        );
        patches.retain(|p| {
            !matches!(p,crate::scene::GesPatch::Set{node,..} if *node==link.template_id)
                && !matches!(p,crate::scene::GesPatch::Add{child,..} if child.id==link.template_id)
        });
        if !local_add {
            patches.push(crate::scene::GesPatch::Remove {
                node: link.template_id,
            });
        }
        let mut checked = dst.template.clone();
        checked.apply_spawn_patches(&patches, &world.assets)?;
        let cmd = Command::PrefabAudio(Box::new(PrefabAudioChange {
            link,
            emitter: world.emitters[pool_row].clone(),
            adding: false,
            pool_row,
            member_row,
            before: dst.patches.clone(),
            after: patches,
            source: dst.source_bytes.clone(),
            dependencies: dst.source_dependencies.clone(),
        }));
        apply_command(world, &cmd, false)?;
        self.push(cmd);
        Ok(())
    }
}
