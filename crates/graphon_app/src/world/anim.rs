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
        let Ok(name) = std::env::var("GRAPHON_ANIM_CLIP") else { return };
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        for animator in &mut self.animators {
            let Some(skin) = self.meshes.skin_of(animator.mesh) else { continue };
            match skin.clips.iter().position(|c| c.name.eq_ignore_ascii_case(name)) {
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
            let Some(skin) = self.meshes.skin_of(animator.mesh) else { continue };
            animator.controller.seek(t, &skin.clips, &skin.blend_spaces);
            animator.controller.update(&skin.clips, &skin.blend_spaces, 0.0);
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
        let animator = self
            .animators
            .iter_mut()
            .find(|a| a.instance == instance)?;
        animator.controller.layer_mut(0).map(|l| &mut l.controller)
    }

    /// Панель: играть клип на базовом слое (прочие активные НА БАЗОВОМ
    /// слое гасятся с тем же фейдом; верхние слои не трогаются).
    pub fn play_clip(&mut self, instance: usize, clip: usize, fade: f32) {
        let Some(animator) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        let Some(base) = animator.controller.layer_mut(0) else { return };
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
            let Some(clip) = skin.clips.get(top.clip) else { continue };
            layers.push(crate::scene::GesAnimLayer {
                clip: clip.name.clone(),
                speed: top.speed,
                looping: top.looping,
                fade: 0.5,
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

    /// Новый слой (вес 1); false — кап [`graphon_render::anim::MAX_ANIM_LAYERS`].
    pub fn add_anim_layer(&mut self, instance: usize, mode: graphon_render::anim::LayerMode) -> bool {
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
        struct Sidecar<'a> {
            clips: std::collections::BTreeMap<&'a str, Vec<SidecarEvent<'a>>>,
        }

        let o = self.instances.get(instance).ok_or("нет инстанса")?;
        let key = self.meshes.name_of(o.instance.mesh);
        let rel = key
            .strip_prefix("file:")
            .and_then(|s| s.split('#').next())
            .ok_or("процедурный меш — sidecar некуда писать")?;
        let skin = self.meshes.skin_of(o.instance.mesh).ok_or("у меша нет скина")?;
        let mut clips = std::collections::BTreeMap::new();
        for clip in skin.clips.iter() {
            if clip.events.is_empty() {
                continue;
            }
            clips.insert(
                clip.name.as_str(),
                clip.events
                    .iter()
                    .map(|e| SidecarEvent { name: &e.name, t: e.t, t_end: e.t_end, custom: &e.custom })
                    .collect::<Vec<_>>(),
            );
        }
        let yaml = serde_yaml_ng::to_string(&Sidecar { clips }).map_err(|e| e.to_string())?;
        let path = std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join(rel);
        let sidecar = path.with_extension("anim.yaml");
        std::fs::write(&sidecar, &yaml)
            .map_err(|e| format!("{}: {e}", sidecar.display()))?;
        Ok(sidecar.display().to_string())
    }
}
