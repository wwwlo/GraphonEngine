//! Анимация: env-клипы, сэмплер Animator, play/stop, скин-инстансы.
//!
//! (этап R4: механический вынос из world.rs без изменения логики)

use super::*;

impl World {
    /// Плейбек-переключатели из env (этап 13d; вызывается только из new()).
    /// GRAPHON_ANIM=0 — весь скин в бинд-позу; GRAPHON_ANIM_CLIP=Имя —
    /// играть названный клип вместо первого (фототесты, A/B).
    pub(crate) fn apply_anim_env(&mut self) {
        if std::env::var("GRAPHON_ANIM").as_deref() == Ok("0") {
            for animator in &mut self.animators {
                animator.controller.stop_all(0.0);
            }
            return;
        }
        let Ok(name) = std::env::var("GRAPHON_ANIM_CLIP") else {
            return;
        };
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        for animator in &mut self.animators {
            let Some(skin) = self.meshes.skin_of(animator.mesh) else {
                continue;
            };
            match skin
                .clips
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(name))
            {
                Some(idx) => {
                    animator.controller.stop_all(0.0);
                    animator.controller.play_on(0, idx, 0.0);
                }
                None => log::warn!("GRAPHON_ANIM_CLIP «{name}»: клип не найден"),
            }
        }
    }

    /// Детерминированная поза для фототестов: время всех активных клипов = t
    /// (луп сам wrap'ит). GRAPHON_ANIM_TIME в screenshot-бине.
    pub fn seek_anim(&mut self, t: f32) {
        for animator in &mut self.animators {
            let Some(skin) = self.meshes.skin_of(animator.mesh) else {
                continue;
            };
            animator.controller.seek(t, &skin.clips, &skin.blend_spaces);
            animator
                .controller
                .update(&skin.clips, &skin.blend_spaces, 0.0, &self.sync_groups);
        }
    }

    /// Sync-группы (51f): шаг фазовых часов мира. Цикл группы — максимум
    /// длительностей её членов (клипы + спейсы) по всем скинам мира:
    /// группа шире одного меша, так что шаг в шаг держится и между
    /// разными объектами. Вызывается из update до тиков аниматоров.
    pub(crate) fn sync_groups_tick(&mut self, dt: f32) {
        if dt <= 0.0 {
            return;
        }
        let mut cycles: std::collections::BTreeMap<String, f32> = std::collections::BTreeMap::new();
        for animator in &self.animators {
            let Some(skin) = self.meshes.skin_of(animator.mesh) else {
                continue;
            };
            for clip in skin.clips.iter() {
                if let Some(g) = &clip.sync_group {
                    let entry = cycles.entry(g.clone()).or_insert(0.0);
                    *entry = entry.max(clip.duration);
                }
            }
            for space in skin.blend_spaces.iter() {
                if let Some(g) = &space.sync_group {
                    let entry = cycles.entry(g.clone()).or_insert(0.0);
                    *entry = entry.max(space.duration(&skin.clips));
                }
            }
        }
        for (g, cycle) in &cycles {
            self.sync_groups.advance(g, dt, *cycle);
        }
    }

    /// Скин-объекты для панели «Анимация»: (индекс инстанса, меш).
    pub fn skinned_instances(&self) -> Vec<(usize, MeshId)> {
        self.instances
            .iter()
            .enumerate()
            .filter(|(_, o)| self.meshes.skin_of(o.instance.mesh).is_some())
            .map(|(i, o)| (i, o.instance.mesh))
            .collect()
    }

    /// Контроллер базового слоя инстанса (панель «Анимация», этап 31a).
    pub fn animator_mut(&mut self, instance: usize) -> Option<&mut AnimationController> {
        let animator = self.animators.iter_mut().find(|a| a.instance == instance)?;
        animator.controller.layer_mut(0).map(|l| &mut l.controller)
    }

    /// Панель: играть клип на базовом слое (прочие активные НА БАЗОВОМ
    /// слое гасятся с тем же фейдом; верхние слои не трогаются).
    pub fn play_clip(&mut self, instance: usize, clip: usize, fade: f32) {
        let Some(animator) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        let Some(base) = animator.controller.layer_mut(0) else {
            return;
        };
        let others: Vec<usize> = base
            .controller
            .active_clips()
            .iter()
            .map(|c| c.clip)
            .filter(|&c| c != clip)
            .collect();
        for from in others {
            base.controller.stop(from, fade);
        }
        base.controller.play(clip, fade);
    }

    /// Панель: погасить клип везде, где он играет.
    pub fn stop_clip(&mut self, instance: usize, clip: usize, fade: f32) {
        if let Some(animator) = self.animators.iter_mut().find(|a| a.instance == instance) {
            animator.controller.stop_clip_everywhere(clip, fade);
        }
    }

    /// Панель: играть секцию монтажа на базовом слое (51a); прочие активные
    /// этого слоя гасятся с тем же фейдом (секция того же клипа — уже
    /// перезапись на месте).
    pub fn play_section(&mut self, instance: usize, section: usize, fade: f32) {
        let sections = self.anim_sections(instance).to_vec();
        if sections.is_empty() {
            return;
        }
        let Some(animator) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        let Some(resolved) = graphon_render::anim::resolve_section_chain(&sections, section) else {
            return;
        };
        let base = animator.controller.layer_mut(0);
        let Some(base) = base else { return };
        let others: Vec<usize> = base
            .controller
            .active_clips()
            .iter()
            .map(|c| c.clip)
            .filter(|&c| c != resolved.clip)
            .collect();
        for from in others {
            base.controller.stop(from, fade);
        }
        base.controller.play_window(resolved, fade);
    }

    /// Панель: жёсткий прыжок в секцию монтажа на базовом слое (51a);
    /// прочие активные этого слоя гасятся мгновенно (прыжок — жёсткая
    /// замена, без кроссфейда).
    pub fn jump_to_section(&mut self, instance: usize, section: usize) {
        let sections = self.anim_sections(instance).to_vec();
        if sections.is_empty() {
            return;
        }
        let Some(resolved) = graphon_render::anim::resolve_section_chain(&sections, section) else {
            return;
        };
        let Some(animator) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        let Some(base) = animator.controller.layer_mut(0) else {
            return;
        };
        let others: Vec<usize> = base
            .controller
            .active_clips()
            .iter()
            .map(|c| c.clip)
            .filter(|&c| c != resolved.clip)
            .collect();
        for from in others {
            base.controller.stop(from, 0.0);
        }
        base.controller.jump_window(resolved);
    }

    /// Цель aim-модификаторам инстанса — точка в координатах мира;
    /// None — плавный отвод. (32a)
    pub fn set_aim_target(&mut self, instance: usize, target: Option<Vec3>) {
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        for m in &mut a.controller.modifiers {
            if matches!(m, graphon_render::pose_mod::PoseModifier::Aim(_)) {
                m.set_target_world(target);
            }
        }
    }

    /// Цель look-модификаторам (голова/шея); None — плавный отвод. (32a)
    pub fn set_look_target(&mut self, instance: usize, target: Option<Vec3>) {
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        for m in &mut a.controller.modifiers {
            if matches!(m, graphon_render::pose_mod::PoseModifier::Look(_)) {
                m.set_target_world(target);
            }
        }
    }

    /// Цель-сущность: аниматор следит за её позицией каждый кадр
    /// (движущиеся цели). None — сброс. (32a)
    pub fn set_aim_target_entity(&mut self, instance: usize, entity: Option<u64>) {
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        for m in &mut a.controller.modifiers {
            if matches!(m, graphon_render::pose_mod::PoseModifier::Aim(_)) {
                m.set_target_entity(entity);
            }
        }
    }

    /// Цель-сущность для look-модификаторов. (32a)
    pub fn set_look_target_entity(&mut self, instance: usize, entity: Option<u64>) {
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        for m in &mut a.controller.modifiers {
            if matches!(m, graphon_render::pose_mod::PoseModifier::Look(_)) {
                m.set_target_entity(entity);
            }
        }
    }

    /// Цель two-bone IK инстанса — точка в координатах мира; None —
    /// плавный отвод. Применяется всем IK-модификаторам. (32b)
    pub fn set_ik_target(&mut self, instance: usize, target: Option<Vec3>) {
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        for m in &mut a.controller.modifiers {
            if matches!(m, graphon_render::pose_mod::PoseModifier::TwoBoneIk(_)) {
                m.set_target_world(target);
            }
        }
    }

    /// Цель-сущность для two-bone IK (движущиеся цели — оружие, поручень).
    /// None — сброс. (32b)
    pub fn set_ik_target_entity(&mut self, instance: usize, entity: Option<u64>) {
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        for m in &mut a.controller.modifiers {
            if matches!(m, graphon_render::pose_mod::PoseModifier::TwoBoneIk(_)) {
                m.set_target_entity(entity);
            }
        }
    }

    /// Root motion инстанса (32c): двигает ли анимация сущность.
    /// Выключено — клипы со флагом играют на месте.
    pub fn set_root_motion(&mut self, instance: usize, on: bool) {
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        a.controller.root_motion = on;
    }

    /// Играет бленд-спейс на слое инстанса (32d).
    pub fn play_blend_space(&mut self, instance: usize, space: usize, layer: usize, fade: f32) {
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        a.controller.play_space(layer, space, fade);
    }

    /// Гасит бленд-спейс инстанса (во всех слоях).
    pub fn stop_blend_space(&mut self, instance: usize, space: usize, fade: f32) {
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        a.controller.stop_space_everywhere(space, fade);
    }

    /// Параметр бленд-спейсов инстанса в единицах осей (32d): ось 0/1.
    /// Ось 0 спейсов с auto_speed перекрывается планарной скоростью.
    pub fn set_anim_param(&mut self, instance: usize, idx: usize, value: f32) {
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        a.controller.set_anim_param(idx, value);
    }

    /// Снимок спейсов инстанса для панели «Анимация» (32d): параметры,
    /// авто-скорость и играющие спейсы (индекс, вес, веса сэмплов) по всем
    /// слоям.
    pub fn spaces_snapshot(
        &self,
        instance: usize,
    ) -> Option<([f32; 2], f32, Vec<(usize, f32, Vec<f32>)>)> {
        let a = self.animators.iter().find(|a| a.instance == instance)?;
        let spaces = a
            .controller
            .layers()
            .iter()
            .flat_map(|l| {
                l.controller
                    .active_spaces()
                    .iter()
                    .map(|s| (s.space, s.weight, s.sample_weights.clone()))
            })
            .collect();
        Some((a.controller.anim_params, a.controller.auto_speed, spaces))
    }

    /// Текущий плейбек как стартовые слои сцены (Ctrl+S, этап 31c): на
    /// каждом слое с играющими клипами — верхний по весу. Нет аниматора
    /// или ничего не играет — None (при загрузке сработает автоплей).
    pub fn animation_snapshot(&self, instance: usize) -> Option<crate::scene::GesAnim> {
        let animator = self.animators.iter().find(|a| a.instance == instance)?;
        let skin = self.meshes.skin_of(animator.mesh)?;
        let mut layers = Vec::new();
        for layer in animator.controller.layers() {
            let Some(top) = layer
                .controller
                .active_clips()
                .iter()
                .filter(|a| a.weight > 1e-4)
                .max_by(|a, b| a.weight.total_cmp(&b.weight))
            else {
                continue;
            };
            let Some(clip) = skin.clips.get(top.clip) else {
                continue;
            };
            layers.push(crate::scene::GesAnimLayer {
                clip: clip.name.clone(),
                speed: top.speed,
                looping: top.looping,
                fade: 0.5,
                bone: layer.start_bone.clone(),
            });
        }
        (!layers.is_empty()).then_some(crate::scene::GesAnim { layers })
    }

    // ── Панель «Анимация» (этап 31d): слои, события ─────────────────────

    /// Слои аниматора инстанса.
    pub fn anim_layers(&self, instance: usize) -> Option<&[graphon_render::anim::AnimLayer]> {
        let a = self.animators.iter().find(|a| a.instance == instance)?;
        Some(a.controller.layers())
    }

    /// Слой аниматора (вес/режим/очередь).
    pub fn anim_layer_mut(
        &mut self,
        instance: usize,
        layer: usize,
    ) -> Option<&mut graphon_render::anim::AnimLayer> {
        let a = self.animators.iter_mut().find(|a| a.instance == instance)?;
        a.controller.layer_mut(layer)
    }

    /// Играть клип на указанном слое.
    pub fn play_clip_on(&mut self, instance: usize, layer: usize, clip: usize, fade: f32) {
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        a.controller.play_on(layer, clip, fade);
    }

    /// Играть клип по имени или тегу (51b, мин-Манекин): резолв в индекс
    /// по скин-ассету меша инстанса, базовый слой. Имя/тег не найдены —
    /// warn и false (скрипты без index-возни).
    pub fn play_by_tag(&mut self, instance: usize, tag: &str, fade: f32) -> bool {
        let name = tag.trim().to_lowercase();
        let Some(animator) = self.animators.iter().find(|a| a.instance == instance) else {
            return false;
        };
        let mesh = animator.mesh;
        let Some(idx) = self.meshes.skin_of(mesh).and_then(|s| {
            s.clip_index_by_tag(&name)
                .or_else(|| s.clip_index_by_name(&name))
        }) else {
            if !name.is_empty() {
                log::warn!("anim: клип по имени/тегу «{tag}» не найден");
            }
            return false;
        };
        self.play_clip_on(instance, 0, idx, fade);
        true
    }

    /// Секции скин-ассета меша инстанса (реестр, 51a).
    pub fn anim_sections(&self, instance: usize) -> &[graphon_render::anim::ClipSection] {
        let Some(a) = self.animators.iter().find(|a| a.instance == instance) else {
            return &[];
        };
        let Some(o) = self.instances.get(a.instance) else {
            return &[];
        };
        self.meshes
            .skin_of(o.instance.mesh)
            .map(|s| s.sections.as_slice())
            .unwrap_or(&[])
    }

    /// Играет секцию монтажа на слое (51a): цепочка резолвится по реестру
    /// скин-ассета меша. Нет секции/скина — no-op.
    pub fn play_section_on(&mut self, instance: usize, layer: usize, section: usize, fade: f32) {
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        let Some(o) = self.instances.get(a.instance) else {
            return;
        };
        let some_sections = self
            .meshes
            .skin_of(o.instance.mesh)
            .map(|s| s.sections.clone());
        if let Some(sections) = some_sections {
            a.controller
                .play_section_on(layer, &sections, section, fade);
        }
    }

    /// Жёсткий прыжок в секцию монтажа на слое (51a, JumpToSection).
    pub fn jump_section(&mut self, instance: usize, layer: usize, section: usize) {
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        let Some(o) = self.instances.get(a.instance) else {
            return;
        };
        let some_sections = self
            .meshes
            .skin_of(o.instance.mesh)
            .map(|s| s.sections.clone());
        if let Some(sections) = some_sections {
            a.controller.jump_section_on(layer, &sections, section);
        }
    }

    /// Новый слой (вес 1); false — кап [`graphon_render::anim::MAX_ANIM_LAYERS`].
    pub fn add_anim_layer(
        &mut self,
        instance: usize,
        mode: graphon_render::anim::LayerMode,
    ) -> bool {
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return false;
        };
        a.controller.add_layer(mode, 1.0).is_some()
    }

    /// Удалить слой (база неудаляема — no-op).
    pub fn remove_anim_layer(&mut self, instance: usize, layer: usize) {
        if let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) {
            a.controller.remove_layer(layer);
        }
    }

    /// События клипа скин-ассета: правка in-memory (таймлайн и шина видят
    /// сразу); «💾 sidecar» сохраняет для будущих реимпортов. make_mut
    /// библиотеки: рендер-поток держит свой Arc-снапшот до конца кадра.
    pub fn clip_events_mut(
        &mut self,
        instance: usize,
        clip: usize,
    ) -> Option<&mut Vec<graphon_render::anim::AnimEvent>> {
        let o = self.instances.get(instance)?;
        let mesh = o.instance.mesh;
        let library = std::sync::Arc::make_mut(&mut self.meshes);
        let clips = library.skin_clips_mut(mesh)?;
        Some(&mut clips.get_mut(clip)?.events)
    }

    /// Выгрузить события всех клипов меша в sidecar `<stem>.anim.yaml`
    /// рядом с источником (только file:-меши). Ok — путь записанного.
    pub fn save_anim_sidecar(&self, instance: usize) -> Result<String, String> {
        use serde::Serialize;

        #[derive(Serialize)]
        struct SidecarEvent<'a> {
            name: &'a str,
            t: f32,
            t_end: f32,
            #[serde(skip_serializing_if = "str::is_empty", default)]
            custom: &'a str,
        }
        #[derive(Serialize)]
        struct SidecarSection<'a> {
            name: &'a str,
            clip: &'a str,
            start: f32,
            end: f32,
            #[serde(skip_serializing_if = "Option::is_none", default)]
            next: Option<&'a str>,
        }
        #[derive(Serialize)]
        struct SidecarCurveKey {
            t: f32,
            v: f32,
        }
        #[derive(Serialize)]
        struct Sidecar<'a> {
            clips: std::collections::BTreeMap<&'a str, Vec<SidecarEvent<'a>>>,
            #[serde(skip_serializing_if = "Vec::is_empty", default)]
            sections: Vec<SidecarSection<'a>>,
            /// Теги по клипам (51b): только клипы с непустым списком.
            #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty", default)]
            tags: std::collections::BTreeMap<&'a str, Vec<String>>,
            /// Sync-группы (51f): только клипы с группой.
            #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty", default)]
            sync_groups: std::collections::BTreeMap<&'a str, String>,
            /// Кривые параметров (51g): только клипы с кривыми — треки
            /// значений (вес хитбокса и т.п.), шина anim_curves.
            #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty", default)]
            curves: std::collections::BTreeMap<
                &'a str,
                std::collections::BTreeMap<String, Vec<SidecarCurveKey>>,
            >,
        }

        let o = self.instances.get(instance).ok_or("нет инстанса")?;
        let key = self.meshes.name_of(o.instance.mesh);
        let rel = key
            .strip_prefix("file:")
            .and_then(|s| s.split('#').next())
            .ok_or("процедурный меш — sidecar некуда писать")?;
        let skin = self
            .meshes
            .skin_of(o.instance.mesh)
            .ok_or("у меша нет скина")?;
        let mut clips = std::collections::BTreeMap::new();
        for clip in skin.clips.iter() {
            if clip.events.is_empty() {
                continue;
            }
            clips.insert(
                clip.name.as_str(),
                clip.events
                    .iter()
                    .map(|e| SidecarEvent {
                        name: &e.name,
                        t: e.t,
                        t_end: e.t_end,
                        custom: &e.custom,
                    })
                    .collect::<Vec<_>>(),
            );
        }
        // Секции (51a): имена клипов и next — по реестру (runtime-индексы
        // обратно различимы только по именам — sidecar портабелен).
        let sections: Vec<SidecarSection<'_>> = skin
            .sections
            .iter()
            .map(|s| SidecarSection {
                name: &s.name,
                clip: skin
                    .clips
                    .get(s.clip)
                    .map(|c| c.name.as_str())
                    .unwrap_or("?"),
                start: s.start,
                end: s.end,
                next: s
                    .next
                    .and_then(|i| skin.sections.get(i))
                    .map(|n| n.name.as_str()),
            })
            .collect();
        let tags: std::collections::BTreeMap<&str, Vec<String>> = skin
            .clip_tags
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.is_empty())
            .filter_map(|(i, t)| skin.clips.get(i).map(|c| (c.name.as_str(), t.clone())))
            .collect();
        // Sync-группы (51f): клип → часы группы, round-trip sidecar.
        let sync_groups: std::collections::BTreeMap<&str, String> = skin
            .clips
            .iter()
            .filter_map(|c| c.sync_group.clone().map(|g| (c.name.as_str(), g)))
            .collect();
        // Кривые параметров (51g): клип → {имя кривой → ключи (t, v)},
        // round-trip sidecar.
        let mut curves: std::collections::BTreeMap<
            &str,
            std::collections::BTreeMap<String, Vec<SidecarCurveKey>>,
        > = std::collections::BTreeMap::new();
        for clip in skin.clips.iter() {
            if clip.curves.is_empty() {
                continue;
            }
            let map: std::collections::BTreeMap<String, Vec<SidecarCurveKey>> = clip
                .curves
                .iter()
                .map(|c| {
                    (
                        c.name.clone(),
                        c.times
                            .iter()
                            .zip(&c.values)
                            .map(|(&t, &v)| SidecarCurveKey { t, v })
                            .collect(),
                    )
                })
                .collect();
            curves.insert(clip.name.as_str(), map);
        }
        let yaml = serde_yaml_ng::to_string(&Sidecar {
            clips,
            sections,
            tags,
            sync_groups,
            curves,
        })
        .map_err(|e| e.to_string())?;
        let path = std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join(rel);
        let sidecar = path.with_extension("anim.yaml");
        std::fs::write(&sidecar, &yaml).map_err(|e| format!("{}: {e}", sidecar.display()))?;
        Ok(sidecar.display().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat4;

    /// Мини-Манекин: двухджойнтный скин с клипами-тегами, прицепленный к
    /// первому инстансу демо-сцены. Возвращает (мир, инстанс).
    fn mannequin_world() -> (World, usize) {
        let mut world = World::from_scene_in(&SceneData::demo(), &AssetRegistry::empty());
        let rest = vec![graphon_render::anim::LocalTransform::default(); 2];
        let mk_clip = |name: &str| graphon_render::anim::Clip {
            name: name.into(),
            duration: 1.0,
            channels: vec![],
            events: vec![],
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
        };
        let skin = graphon_render::mesh::SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
                name: "мини".into(),
                parents: vec![-1, 0],
                names: vec!["корень".into(), "кончик".into()],
                rest_local: rest.clone(),
                inverse_binds: vec![Mat4::IDENTITY; 2],
            }),
            clips: std::sync::Arc::new(vec![mk_clip("Run"), mk_clip("Idle"), mk_clip("Прыжок")]),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: vec![vec!["бег".into()], Vec::new(), vec!["прыжок".into()]],
        };
        let meshes = std::sync::Arc::make_mut(&mut world.meshes);
        let mesh = meshes.push_skinned("мини".into(), graphon_render::mesh::cube(), skin);
        world.instances[0].instance.mesh = mesh;
        world.animators.push(Animator {
            instance: 0,
            mesh,
            controller: graphon_render::anim::LayeredAnimator::new(rest),
        });
        (world, 0)
    }

    /// play_by_tag (51b): тег, имя и регистр резолвятся в один и тот же
    /// клип; играется на базовом слое; неизвестное имя — false.
    #[test]
    fn play_by_tag_resolves_name_and_tag() {
        let (mut world, instance) = mannequin_world();
        assert!(world.play_by_tag(instance, "бег", 0.0), "тег");
        let top = world
            .anim_layer_mut(instance, 0)
            .unwrap()
            .controller
            .active_clips()
            .iter()
            .filter(|a| a.weight > 1e-4)
            .max_by(|a, b| a.weight.total_cmp(&b.weight))
            .map(|a| a.clip)
            .expect("клип играется");
        assert_eq!(top, 0, "«бег» → Run");

        assert!(world.play_by_tag(instance, "RUN", 0.0));
        // Имя чувствительно к регистру так же, как GRAPHON_ANIM_CLIP.
        assert!(world.play_by_tag(instance, "Прыжок", 0.0), "имя");
        assert!(!world.play_by_tag(instance, "нет-такого", 0.0));
    }

    /// Кривая параметра (51g): сэмпл играющего клипа попадает в шину мира
    /// `anim_curves` со значением × вес; кадр перезаписывает шину.
    #[test]
    fn anim_curves_bus_carries_clip_curve() {
        let (mut world, _) = mannequin_world();
        let rest = vec![graphon_render::anim::LocalTransform::default(); 2];
        let mut clip = graphon_render::anim::Clip {
            name: "Run".into(),
            duration: 2.0,
            channels: vec![],
            events: vec![],
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
        };
        clip.curves.push(graphon_render::anim::AnimCurve {
            name: "хитбокс".into(),
            times: vec![0.0, 1.0, 2.0],
            values: vec![0.0, 1.0, 0.0],
        });
        let skin = graphon_render::mesh::SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
                name: "кривая".into(),
                parents: vec![-1, 0],
                names: vec!["корень".into(), "кончик".into()],
                rest_local: rest.clone(),
                inverse_binds: vec![Mat4::IDENTITY; 2],
            }),
            clips: std::sync::Arc::new(vec![clip.clone(), {
                let mut idle = clip;
                idle.name = "Idle".into();
                idle.curves.clear();
                idle
            }]),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: vec![vec!["бег".into()], Vec::new()],
        };
        let meshes = std::sync::Arc::make_mut(&mut world.meshes);
        let mesh = meshes.push_skinned("кривая".into(), graphon_render::mesh::cube(), skin);
        drop(meshes);
        world.instances[0].instance.mesh = mesh;
        // Только мой аниматор: play_by_tag берёт первого аниматора
        // инстанса (машинный клип — Run с кривой).
        world.animators.clear();
        world.animators.push(Animator {
            instance: 0,
            mesh,
            controller: graphon_render::anim::LayeredAnimator::new(rest),
        });
        assert!(world.play_by_tag(0, "бег", 0.0));
        world.update(1.0); // t = 1.0 — пик кривой
        let curves = &world.anim_curves;
        assert_eq!(curves.len(), 1, "один клип с кривой — одна запись");
        assert_eq!(curves[0].layer, 0);
        assert_eq!(curves[0].clip, 0);
        assert_eq!(curves[0].name, "хитбокс");
        assert!((curves[0].value - 1.0).abs() < 1e-5, "{}", curves[0].value);
    }
}
