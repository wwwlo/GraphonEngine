//! Анимация: env-клипы, сэмплер Animator, play/stop, скин-инстансы.
//!
//! (этап R4: механический вынос из world.rs без изменения логики)

use super::*;

/// Эффективный скелет аниматора: привязанный .gskel/.gesk при совпадении
/// раскладки, иначе скелон скина. Единственный рантайм-гард подмены —
/// ловит подмену меша после назначения и пропавший кэш, не дав палитре
/// уйти по чужим индексам. Все потребители позы (extract, ragdoll, тик
/// NLA) берут скелет только через неё.
pub(crate) fn pick_skeleton<'a>(
    ov: Option<&'a graphon_render::anim::Skeleton>,
    skin: &'a graphon_render::anim::Skeleton,
) -> &'a graphon_render::anim::Skeleton {
    match ov {
        Some(s) if same_layout(s, skin) => s,
        _ => skin,
    }
}

pub(crate) fn pick_shared_skeleton<'a>(
    override_skeleton: Option<&'a std::sync::Arc<graphon_render::anim::Skeleton>>,
    skin: &'a std::sync::Arc<graphon_render::anim::Skeleton>,
) -> &'a std::sync::Arc<graphon_render::anim::Skeleton> {
    override_skeleton
        .filter(|s| same_layout(s, skin))
        .unwrap_or(skin)
}

/// Раскладки совпадают: число костей, имена и родители. `rest_local`/
/// `inverse_binds` отличаться могут — это легальная подмена (исправленный
/// бинд). Чужая топология — ретаргет, тут не поддерживается.
pub(crate) fn same_layout(
    a: &graphon_render::anim::Skeleton,
    b: &graphon_render::anim::Skeleton,
) -> bool {
    a.num_joints() == b.num_joints() && a.names == b.names && a.parents == b.parents
}

impl World {
    /// Запечь все клипы одного скин-меша под скелет другого.
    /// Автоподбор поддерживает распространённые humanoid-имена,
    /// а overrides содержит пары (source_bone, target_bone).
    /// Возвращаются индексы добавленных клипов. Исходный ассет не
    /// модифицируется, а ошибки проверяются до записи (atomic batch).
    pub fn retarget_clips_to_instance(
        &mut self,
        source_mesh: MeshId,
        target_instance: usize,
        overrides: &[(String, String)],
    ) -> Result<Vec<usize>, String> {
        let target_mesh = self
            .instances
            .get(target_instance)
            .ok_or("целевой объект не найден")?
            .instance
            .mesh;
        if source_mesh == target_mesh {
            return Err("нужны два разных меша; клипы уже принадлежат этому скелету".into());
        }
        let source_skin = self
            .meshes
            .skin_of(source_mesh)
            .ok_or("у исходного меша нет скелета")?;
        let source_skeleton = source_skin.skeleton.clone();
        let source_clips = source_skin.clips.clone();
        if source_clips.is_empty() {
            return Err("у исходного меша нет клипов".into());
        }
        let target_skin = self
            .meshes
            .skin_of(target_mesh)
            .ok_or("у целевого меша нет скелета")?;
        let target_skeleton = target_skin.skeleton.clone();
        let source_name = self.meshes.name_of(source_mesh).to_owned();
        let map = graphon_render::anim::RetargetMap::with_overrides(
            &source_skeleton,
            &target_skeleton,
            overrides,
        )?;
        let mut existing: std::collections::HashSet<String> = target_skin
            .clips
            .iter()
            .map(|c| c.name.to_lowercase())
            .collect();
        let mut staged = Vec::new();
        for clip in source_clips.iter() {
            let name = format!("{} [RT {}]", clip.name, source_skeleton.name);
            if existing.contains(&name.to_lowercase()) {
                continue;
            }
            let mut out = map
                .retarget_clip(&source_skeleton, &target_skeleton, clip)
                .map_err(|e| format!("{} ({source_name}): {e}", clip.name))?;
            out.name = name;
            existing.insert(out.name.to_lowercase());
            staged.push(out);
        }
        let mut indices = Vec::with_capacity(staged.len());
        let library = std::sync::Arc::make_mut(&mut self.meshes);
        for clip in staged {
            indices.push(
                library
                    .skin_push_clip(target_mesh, clip, Vec::new())
                    .ok_or("потерян скин целевого меша")?,
            );
        }
        self.touch();
        Ok(indices)
    }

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
            // NLA-плейбек детерминированно на той же отметке (фототесты).
            if let Some(pb) = &mut animator.nla {
                pb.time = t;
            }
        }
        let ids: Vec<u64> = self
            .animators
            .iter()
            .filter_map(|a| self.instances.get(a.instance).map(|o| o.id))
            .collect();
        for id in ids {
            self.footsteps.reset_entity(id);
            self.reset_deformable_animation(id);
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
        let mut cycles: std::collections::BTreeMap<&str, f32> = std::collections::BTreeMap::new();
        // skin_of(mesh) — общий неизменяемый набор клипов/спейсов: повторные
        // аниматоры того же MeshId дублируют тот же max, а не добавляют новый.
        let mut scanned_meshes = std::collections::HashSet::new();
        for animator in &self.animators {
            if !self
                .instances
                .get(animator.instance)
                .is_some_and(|o| o.enabled)
                || !scanned_meshes.insert(animator.mesh)
            {
                continue;
            }
            let Some(skin) = self.meshes.skin_of(animator.mesh) else {
                continue;
            };
            for clip in skin.clips.iter() {
                if let Some(g) = &clip.sync_group {
                    let entry = cycles.entry(g.as_str()).or_insert(0.0);
                    *entry = entry.max(clip.duration);
                }
            }
            for space in skin.blend_spaces.iter() {
                if let Some(g) = &space.sync_group {
                    let entry = cycles.entry(g.as_str()).or_insert(0.0);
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
        self.reset_deformable_animator(instance);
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
        if let Some(anim) = self
            .instances
            .get(instance)
            .and_then(|o| self.simulation_frozen_animation_authoring(o.id))
        {
            return Some(anim);
        }
        let animator = self.animators.iter().find(|a| a.instance == instance)?;
        let skin = self.meshes.skin_of(animator.mesh)?;
        let mut layers = Vec::new();
        for layer in animator.controller.layers() {
            let top = layer
                .controller
                .active_clips()
                .iter()
                .filter(|a| !a.fading_out() && skin.clips.get(a.clip).is_some())
                .max_by(|a, b| a.weight.total_cmp(&b.weight));
            // Preserve empty slots between authored layers (including an empty base).
            if top.is_none() && animator.controller.layers().len() == 1 {
                continue;
            }
            layers.push(crate::scene::GesAnimLayer {
                clip: top
                    .map(|a| skin.clips[a.clip].name.clone())
                    .unwrap_or_default(),
                weight: layer.weight,
                additive: layer.mode == LayerMode::Additive,
                inertialize: layer.fade_mode == graphon_render::anim::FadeMode::Inertialize,
                speed: top.map_or(1., |a| a.speed),
                looping: top.is_none_or(|a| a.looping),
                fade: top.map_or(0.5, |a| a.fade_in),
                bone: layer.start_bone.clone(),
            });
        }
        let limits = animator
            .controller
            .rig_limits
            .iter()
            .filter_map(|limit| {
                let bone = skin.skeleton.names.get(limit.joint as usize)?.clone();
                Some(crate::scene::GesBoneLimit {
                    bone,
                    min_deg: limit.min_deg.to_array(),
                    max_deg: limit.max_deg.to_array(),
                    enabled: limit.enabled,
                })
            })
            .collect::<Vec<_>>();
        let ik_chains = animator
            .controller
            .rig_ik
            .iter()
            .filter_map(|ik| {
                let name = |j: u16| skin.skeleton.names.get(j as usize).cloned();
                Some(crate::scene::GesIkChain {
                    root: name(ik.joints[0])?,
                    middle: name(ik.joints[1])?,
                    tip: name(ik.joints[2])?,
                    target: ik.target.to_array(),
                    pole: ik.pole.map(|p| p.to_array()),
                    weight: ik.weight,
                    enabled: ik.enabled,
                })
            })
            .collect::<Vec<_>>();
        let multi_ik = animator
            .controller
            .rig_multi_ik
            .iter()
            .filter_map(|ik| {
                let bones = ik
                    .joints
                    .iter()
                    .map(|j| skin.skeleton.names.get(*j as usize).cloned())
                    .collect::<Option<Vec<_>>>()?;
                Some(crate::scene::GesMultiIk {
                    bones,
                    target: ik.target.to_array(),
                    weight: ik.weight,
                    iterations: ik.iterations,
                    tolerance: ik.tolerance,
                    enabled: ik.enabled,
                })
            })
            .collect::<Vec<_>>();
        let feet = animator
            .controller
            .foot_placement
            .iter()
            .filter_map(|foot| {
                let name = |j| skin.skeleton.names.get(j as usize).cloned();
                Some(crate::scene::GesFootPlacement {
                    bones: [
                        name(foot.joints[0])?,
                        name(foot.joints[1])?,
                        name(foot.joints[2])?,
                    ],
                    offset: foot.offset,
                    max_step: foot.max_step,
                    slope_limit_deg: foot.slope_limit_deg,
                    weight: foot.weight,
                    smoothing: foot.smoothing,
                    align_to_ground: foot.align_to_ground,
                    pelvis_weight: foot.pelvis_weight,
                    enabled: foot.enabled,
                })
            })
            .collect::<Vec<_>>();
        if layers.is_empty()
            && animator.controller.skeleton_lod().is_empty()
            && limits.is_empty()
            && ik_chains.is_empty()
            && multi_ik.is_empty()
            && feet.is_empty()
        {
            None
        } else {
            Some(crate::scene::GesAnim {
                layers,
                skeleton_lod: animator.controller.skeleton_lod().clone(),
                limits,
                ik_chains,
                multi_ik,
                feet,
            })
        }
    }

    /// Стартовые слои из объектов сцены (этап 31c; тело перенесено из
    /// load.rs без изменения логики): перебивают автоплей клипа 0.
    /// Соответствие инстансу — по стабильному ID (инстансы
    /// префабов не участвуют — их контент шаблонный). GRAPHON_ANIM_CLIP /
    /// GRAPHON_ANIM применяются позже в new() и всё ещё сильнее.
    /// Отдельный метод — точка входа стража round-trip UI GesAnim.
    pub fn apply_start_animation_layers(&mut self, scene: &crate::scene::SceneData) {
        for obj in &scene.objects {
            if obj.animation.is_none() {
                continue;
            }
            let Some(idx) = self.instances.iter().position(|o| o.id == obj.id) else {
                continue;
            };
            self.apply_object_start_animation(idx, obj);
        }
    }

    pub(crate) fn apply_object_start_animation(
        &mut self,
        idx: usize,
        obj: &crate::scene::SceneObject,
    ) {
        let Some(anim) = &obj.animation else { return };
        let Some(animator) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        let Some(skin) = self.meshes.skin_of(animator.mesh) else {
            return;
        };
        let skeleton = &skin.skeleton;
        animator
            .controller
            .set_skeleton_lod(anim.skeleton_lod.clone());
        animator.controller.rig_limits = anim
            .limits
            .iter()
            .filter_map(|entry| {
                let joint = skeleton.joint_index_of(&entry.bone)?;
                let min_deg = Vec3::from_array(entry.min_deg);
                let max_deg = Vec3::from_array(entry.max_deg);
                if !min_deg.is_finite() || !max_deg.is_finite() {
                    log::warn!("limit «{}»: неверные углы", entry.bone);
                    return None;
                }
                Some(graphon_render::pose_mod::JointAngleLimit {
                    joint: joint as u16,
                    min_deg,
                    max_deg,
                    enabled: entry.enabled,
                })
            })
            .collect();
        animator.controller.rig_ik = anim
            .ik_chains
            .iter()
            .filter_map(|entry| {
                let a = skeleton.joint_index_of(&entry.root)?;
                let b = skeleton.joint_index_of(&entry.middle)?;
                let c = skeleton.joint_index_of(&entry.tip)?;
                if skeleton.parents[b] != a as i32 || skeleton.parents[c] != b as i32 {
                    log::warn!(
                        "IK «{}» → «{}» → «{}»: цепочка не соседняя",
                        entry.root,
                        entry.middle,
                        entry.tip
                    );
                    return None;
                }
                let target = Vec3::from_array(entry.target);
                let pole = entry.pole.map(Vec3::from_array);
                if !target.is_finite()
                    || pole.is_some_and(|p| !p.is_finite())
                    || !entry.weight.is_finite()
                {
                    return None;
                }
                Some(graphon_render::pose_mod::AuthoredIkChain {
                    joints: [a as u16, b as u16, c as u16],
                    target,
                    pole,
                    weight: entry.weight.clamp(0.0, 1.0),
                    enabled: entry.enabled,
                })
            })
            .collect();
        animator.controller.rig_multi_ik = anim
            .multi_ik
            .iter()
            .filter_map(|entry| {
                let joints = entry
                    .bones
                    .iter()
                    .map(|name| skeleton.joint_index_of(name).map(|j| j as u16))
                    .collect::<Option<Vec<_>>>()?;
                if !graphon_render::pose_mod::valid_ik_chain(skeleton, &joints) {
                    log::warn!("multi IK: разорванная цепочка {:?}", entry.bones);
                    return None;
                }
                if !entry.weight.is_finite()
                    || !entry.tolerance.is_finite()
                    || !Vec3::from_array(entry.target).is_finite()
                {
                    return None;
                }
                Some(graphon_render::pose_mod::MultiChainIk {
                    joints,
                    target: Vec3::from_array(entry.target),
                    weight: entry.weight.clamp(0.0, 1.0),
                    iterations: entry.iterations.clamp(1, 32),
                    tolerance: entry.tolerance.clamp(1e-4, 1.0),
                    enabled: entry.enabled,
                })
            })
            .collect();
        animator.controller.foot_placement = anim
            .feet
            .iter()
            .filter_map(|entry| {
                let names = &entry.bones;
                let ids = [
                    skeleton.joint_index_of(&names[0])?,
                    skeleton.joint_index_of(&names[1])?,
                    skeleton.joint_index_of(&names[2])?,
                ];
                if skeleton.parents[ids[1]] != ids[0] as i32
                    || skeleton.parents[ids[2]] != ids[1] as i32
                    || !entry.offset.is_finite()
                    || !entry.max_step.is_finite()
                    || !entry.slope_limit_deg.is_finite()
                    || !entry.weight.is_finite()
                    || !entry.smoothing.is_finite()
                    || !entry.align_to_ground.is_finite()
                    || !entry.pelvis_weight.is_finite()
                {
                    return None;
                }
                Some(graphon_render::pose_mod::FootPlacementChain {
                    joints: ids.map(|id| id as u16),
                    offset: entry.offset.clamp(-0.2, 0.2),
                    max_step: entry.max_step.clamp(0.05, 2.0),
                    slope_limit_deg: entry.slope_limit_deg.clamp(0.0, 89.0),
                    weight: entry.weight.clamp(0.0, 1.0),
                    smoothing: entry.smoothing.clamp(0.1, 60.0),
                    align_to_ground: entry.align_to_ground.clamp(0.0, 1.0),
                    pelvis_weight: entry.pelvis_weight.clamp(0.0, 1.0),
                    enabled: entry.enabled,
                })
            })
            .collect();
        animator.controller.foot_targets = vec![None; animator.controller.foot_placement.len()];
        // A rig-only animation node must not stop default clip playback.
        if !anim.layers.is_empty() {
            animator.controller.stop_all(0.0);
        }
        for (li, entry) in anim.layers.iter().enumerate() {
            if !animator.controller.ensure_layer(li) {
                log::warn!("анимация «{}»: превышен лимит слоёв", obj.name);
                break;
            }
            let layer = animator.controller.layer_mut(li).unwrap();
            layer.start_bone = entry.bone.clone();
            layer.weight = entry.weight.clamp(0., 1.);
            layer.mode = if entry.additive {
                LayerMode::Additive
            } else {
                LayerMode::Overwrite
            };
            layer.fade_mode = if entry.inertialize {
                graphon_render::anim::FadeMode::Inertialize
            } else {
                graphon_render::anim::FadeMode::Smoothstep
            };
            if entry.clip.is_empty() {
                continue;
            }
            let Some(ci) = skin.clips.iter().position(|c| c.name == entry.clip) else {
                log::warn!("анимация «{}»: клип «{}» не найден", obj.name, entry.clip);
                continue;
            };
            layer.controller.play(ci, entry.fade);
            layer.controller.set_speed(ci, entry.speed);
            layer.controller.set_looping(ci, entry.looping);
        }
    }

    /// Привязка скелета (.gskel/.gesk) к аниматору инстанса: uid из
    /// sidecar .meta (ensure_uid) — стабильный между перезапусками;
    /// файл парсится (битый — ошибка наружу, прежняя привязка не затирается)
    /// и кладётся в `skeleton_assets` — потребители (регдолл/ИК/NLA-оценка
    /// через `pick_skeleton`) читают кэш, а не диск.
    pub fn assign_skeleton(&mut self, instance: usize, rel: &str) -> Result<(), String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let resolved = crate::gltf::resolve_asset_path(rel);
        let uid = ensure_uid(&resolved, MetaKind::Skeleton)
            .ok_or_else(|| format!("{rel}: не удалось записать .meta"))?;
        let bytes = std::fs::read(&resolved).map_err(|e| format!("{rel}: {e}"))?;
        let (skel, _clips) =
            graphon_render::gem::read_skeleton_bytes(&bytes).map_err(|e| format!("{rel}: {e}"))?;
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return Err(format!(
                "скелет «{rel}»: у инстанса {instance} нет аниматора"
            ));
        };
        // Раскладка обязана совпадать со скелоном скина: оценка биндит кости
        // по индексам. Чужая раскладка — ретаргет (отдельная задача) — тут
        // отказ с подсказкой, а не молчаливый фолбэк. Скина нет (не скин-нода)
        // — сравнивать не с чем, привязка беспредметна, но не мешает.
        if let Some(skin) = self.meshes.skin_of(a.mesh) {
            if !same_layout(&skel, &skin.skeleton) {
                return Err(format!(
                    "скелет «{rel}»: раскладка не совпадает со скелоном скина \
                     «{}» ({} костей) — подмена чужого скелета требует ретаргета",
                    skin.skeleton.name,
                    skin.skeleton.num_joints(),
                ));
            }
        }
        a.skeleton_asset = Some(uid);
        self.skeleton_assets.insert(uid, std::sync::Arc::new(skel));
        self.skeleton_paths.insert(uid, graph_rel_key(rel));
        // Привязка изменилась — разрешаем предупреждение о рассинхроне заново.
        self.skeleton_warned.remove(&instance);
        self.reset_deformable_animator(instance);
        self.touch();
        Ok(())
    }

    /// Снять привязку скелета с аниматора инстанса (скелон скина, как раньше).
    pub fn clear_skeleton(&mut self, instance: usize) {
        if let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) {
            a.skeleton_asset = None;
        }
        self.skeleton_warned.remove(&instance);
        self.reset_deformable_animator(instance);
        self.touch();
    }

    /// uid привязанного скелета по rel-пути ассета (пикер в инспекторе).
    pub fn skeleton_uid_of(&self, rel: &str) -> Option<u64> {
        let key = graph_rel_key(rel);
        self.skeleton_paths
            .iter()
            .find(|(_, p)| **p == key)
            .map(|(uid, _)| *uid)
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
            self.reset_deformable_animator(instance);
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

    /// Мутабельный доступ к клипу скин-ассета (редактор анимации, этап 53):
    /// события/кривые/каналы/имя. make_mut библиотеки: рендер-поток держит
    /// свой Arc-снапшот до конца кадра.
    pub fn clip_mut(
        &mut self,
        instance: usize,
        clip: usize,
    ) -> Option<&mut graphon_render::anim::Clip> {
        let o = self.instances.get(instance)?;
        let mesh = o.instance.mesh;
        let library = std::sync::Arc::make_mut(&mut self.meshes);
        let clips = library.skin_clips_mut(mesh)?;
        clips.get_mut(clip)
    }

    /// События клипа скин-ассета: правка in-memory (таймлайн и шина видят
    /// сразу); «💾 sidecar» сохраняет для будущих реимпортов.
    pub fn clip_events_mut(
        &mut self,
        instance: usize,
        clip: usize,
    ) -> Option<&mut Vec<graphon_render::anim::AnimEvent>> {
        self.clip_mut(instance, clip).map(|c| &mut c.events)
    }

    /// Скруббинг таймлайна (этап 53): жёсткий прыжок времени всех активных
    /// клипов/спейсов аниматора инстанса в t с немедленным пересчётом позы
    /// (как `seek_anim`, но для одного инстанса и без шага времени).
    pub fn anim_seek(&mut self, instance: usize, t: f32) {
        let Some(animator) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        let Some(skin) = self.meshes.skin_of(animator.mesh) else {
            return;
        };
        animator.controller.seek(t, &skin.clips, &skin.blend_spaces);
        animator
            .controller
            .update(&skin.clips, &skin.blend_spaces, 0.0, &self.sync_groups);
        if let Some(entity) = self.instances.get(instance).map(|o| o.id) {
            self.footsteps.reset_entity(entity);
            self.reset_deformable_animation(entity);
        }
    }

    /// Добавить клип в скин-ассет меша инстанса (этап 53). Индекс нового
    /// клипа; None — нет инстанса/скина.
    pub fn insert_clip(
        &mut self,
        instance: usize,
        clip: graphon_render::anim::Clip,
        tags: Vec<String>,
    ) -> Option<usize> {
        let o = self.instances.get(instance)?;
        let mesh = o.instance.mesh;
        let library = std::sync::Arc::make_mut(&mut self.meshes);
        library.skin_push_clip(mesh, clip, tags)
    }

    /// Удалить ПОСЛЕДНИЙ клип скин-ассета (этап 53). Удаление из середины
    /// запрещено: сдвинулись бы индексы секций, сэмплов спейсов и играющих
    /// контроллеров. Отказ также при ссылках секции/спейса на клип.
    /// Играющие вхождения гасятся мгновенно.
    pub fn remove_clip(&mut self, instance: usize, clip: usize) -> Result<(), String> {
        let o = self.instances.get(instance).ok_or("нет инстанса")?;
        let mesh = o.instance.mesh;
        let skin = self.meshes.skin_of(mesh).ok_or("у меша нет скина")?;
        if clip + 1 != skin.clips.len() {
            return Err("удалять можно только последний клип набора".into());
        }
        if skin.sections.iter().any(|s| s.clip == clip) {
            return Err("на клип ссылается секция монтажа".into());
        }
        if skin
            .blend_spaces
            .iter()
            .any(|s| s.samples.iter().any(|smp| smp.clip == clip))
        {
            return Err("на клип ссылается бленд-спейс".into());
        }
        if let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) {
            a.controller.stop_clip_everywhere(clip, 0.0);
        }
        let library = std::sync::Arc::make_mut(&mut self.meshes);
        library.skin_pop_clip(mesh).ok_or("у меша нет скина")?;
        Ok(())
    }

    /// Переименовать клип скин-ассета (этап 53). Плейбек по индексу не
    /// ломается; сохранение в .gean пойдёт под новым именем файла.
    pub fn rename_clip(&mut self, instance: usize, clip: usize, name: String) -> bool {
        match self.clip_mut(instance, clip) {
            Some(c) => {
                c.name = name;
                true
            }
            None => false,
        }
    }

    /// Сохранить клип в `<stem>_<имя>.gean` рядом с источником меша (AN2,
    /// этап 53): файл первичнее inline при следующей загрузке. Реимпорт
    /// источника перезапишет файл (правки каналов живут до реимпорта —
    /// семантика AN2; события/кривые дополнительно ездят через sidecar и
    /// переживают реимпорт). Ok — путь записанного. Процедурный меш — ошибка.
    pub fn save_clip_gean(&self, instance: usize, clip: usize) -> Result<String, String> {
        let o = self.instances.get(instance).ok_or("нет инстанса")?;
        let key = self.meshes.name_of(o.instance.mesh);
        let rel = key
            .strip_prefix("file:")
            .and_then(|s| s.split('#').next())
            .ok_or("процедурный меш — .gean некуда писать")?;
        let skin = self
            .meshes
            .skin_of(o.instance.mesh)
            .ok_or("у меша нет скина")?;
        let c = skin.clips.get(clip).ok_or("клип вне диапазона")?;
        let path = std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join(rel);
        let dir = path.parent().ok_or("нет каталога источника")?;
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("нет stem источника")?;
        let mut base = crate::gem_convert::sanitize_file_part(&c.name);
        if base.is_empty() {
            base = "clip".into();
        }
        let file = format!("{stem}_{base}.gean");
        let tags = skin.clip_tags.get(clip).cloned().unwrap_or_default();
        graphon_render::gem::write_anim_clip(
            &dir.join(&file),
            &c.name,
            &skin.skeleton.name,
            skin.skeleton.num_joints() as u32,
            std::slice::from_ref(c),
            &[],
            std::slice::from_ref(&tags),
        )
        .map_err(|e| e.to_string())?;
        Ok(dir.join(file).display().to_string())
    }

    /// Record the edited local pose of one joint as TRS keyframes.
    /// This does not mutate the rest skeleton or another character's pose.
    pub fn key_joint_transform(
        &mut self,
        instance: usize,
        clip: usize,
        joint: usize,
        time: f32,
        value: graphon_render::anim::LocalTransform,
    ) -> Result<(), String> {
        use graphon_render::anim::ChannelTarget;
        if !time.is_finite()
            || time < 0.0
            || time > 300.0
            || !value.t.is_finite()
            || !value.r.is_finite()
            || !value.s.is_finite()
            || value.r.length_squared() <= 1e-10
        {
            return Err("некорректная поза или время".into());
        }
        let mesh = self
            .instances
            .get(instance)
            .ok_or("объект не найден")?
            .instance
            .mesh;
        let joint_count = self
            .meshes
            .skin_of(mesh)
            .ok_or("у объекта нет скина")?
            .skeleton
            .num_joints();
        if joint >= joint_count {
            return Err("индекс кости вне скелета".into());
        }
        let library = std::sync::Arc::make_mut(&mut self.meshes);
        let clips = library.skin_clips_mut(mesh).ok_or("у меша нет клипов")?;
        let c = clips.get_mut(clip).ok_or("клип не найден")?;
        key_channel(
            &mut c.channels,
            joint,
            ChannelTarget::Translation,
            time,
            KeyVal::V3(value.t),
        );
        key_channel(
            &mut c.channels,
            joint,
            ChannelTarget::Rotation,
            time,
            KeyVal::Q(value.r.normalize()),
        );
        key_channel(
            &mut c.channels,
            joint,
            ChannelTarget::Scale,
            time,
            KeyVal::V3(value.s),
        );
        c.duration = c.duration.max(time);
        self.touch();
        Ok(())
    }

    /// Insert or replace the entire mesh morph-weight vector at a time.
    /// All morphs share a single MorphWeights channel (glTF convention).
    pub fn key_morph_weights(
        &mut self,
        instance: usize,
        clip: usize,
        time: f32,
        weights: &[f32],
    ) -> Result<(), String> {
        use graphon_render::anim::{Channel, ChannelTarget, ChannelValues, Interpolation};
        if !time.is_finite() || time < 0.0 || time > 300.0 || weights.iter().any(|w| !w.is_finite())
        {
            return Err("некорректный морф-ключ".into());
        }
        let mesh = self
            .instances
            .get(instance)
            .ok_or("объект не найден")?
            .instance
            .mesh;
        let morph_count = self
            .meshes
            .try_asset(mesh)
            .and_then(|a| a.morphs.as_ref())
            .map(|m| m.names.len())
            .unwrap_or(0);
        if morph_count == 0 {
            return Err("у меша нет морф-таргетов".into());
        }
        let mut weights = weights.to_vec();
        weights.resize(morph_count, 0.0);
        weights.truncate(morph_count);
        for weight in &mut weights {
            *weight = weight.clamp(0.0, 1.0);
        }
        let library = std::sync::Arc::make_mut(&mut self.meshes);
        let clips = library.skin_clips_mut(mesh).ok_or("у меша нет клипов")?;
        let c = clips.get_mut(clip).ok_or("клип не найден")?;
        let ch = if let Some(i) = c
            .channels
            .iter()
            .position(|ch| ch.target == ChannelTarget::MorphWeights)
        {
            &mut c.channels[i]
        } else {
            c.channels.push(Channel {
                joint: 0,
                target: ChannelTarget::MorphWeights,
                interp: Interpolation::Linear,
                times: Vec::new(),
                values: ChannelValues::Weights(Vec::new()),
            });
            c.channels.last_mut().expect("just pushed")
        };
        let idx = match ch.times.binary_search_by(|t| t.total_cmp(&time)) {
            Ok(i) => i,
            Err(i) => i,
        };
        let ChannelValues::Weights(data) = &mut ch.values else {
            return Err("морф-канал повреждён: неверный тип значений".into());
        };
        if data.len() != ch.times.len() {
            return Err("морф-канал повреждён: несовпадающие длины ключей".into());
        }
        if ch.times.get(idx).is_some_and(|t| (*t - time).abs() < 1e-3) {
            data[idx] = weights;
        } else {
            ch.times.insert(idx, time);
            data.insert(idx, weights);
        }
        c.duration = c.duration.max(time);
        self.touch();
        Ok(())
    }

    /// «Ключ в позе» (этап 53): снимок текущей локальной позы аниматора
    /// (`LayeredAnimator::local_pose` — слияние слоёв + поз-модификаторы,
    /// то, что видит сцена) и вставка/замена ключей T/R/S в каналах клипа
    /// в момент t. Ключи заменяются, если попадают в эпсилон 1e-3 с;
    /// недостающие каналы создаются (Linear). Длительность клипа
    /// продлевается под t. Ok — число записанных каналов.
    pub fn key_pose_at(
        &mut self,
        instance: usize,
        clip: usize,
        joints: &[usize],
        t: f32,
    ) -> Result<usize, String> {
        use graphon_render::anim::ChannelTarget;
        let Some(animator) = self.animators.iter().find(|a| a.instance == instance) else {
            return Err("нет аниматора".into());
        };
        let mesh = animator.mesh;
        let Some(skin) = self.meshes.skin_of(mesh) else {
            return Err("у меша нет скина".into());
        };
        let skeleton = skin.skeleton.clone();
        let pose = animator
            .controller
            .local_pose(&skin.clips, &skin.blend_spaces, &skeleton);
        let library = std::sync::Arc::make_mut(&mut self.meshes);
        let clips = library.skin_clips_mut(mesh).ok_or("у меша нет скина")?;
        let c = clips.get_mut(clip).ok_or("клип вне диапазона")?;
        let mut n = 0;
        for &j in joints {
            let Some(lt) = pose.get(j) else { continue };
            key_channel(
                &mut c.channels,
                j,
                ChannelTarget::Translation,
                t,
                KeyVal::V3(lt.t),
            );
            key_channel(
                &mut c.channels,
                j,
                ChannelTarget::Rotation,
                t,
                KeyVal::Q(lt.r),
            );
            key_channel(
                &mut c.channels,
                j,
                ChannelTarget::Scale,
                t,
                KeyVal::V3(lt.s),
            );
            n += 3;
        }
        if t > c.duration {
            c.duration = t;
        }
        Ok(n)
    }

    /// Ключ из сэмпла самого клипа (этап 53): alt+клик в dope-sheet —
    /// значение канала в момент t берётся из позы клипа в этот момент
    /// (клип сэмплится в rest-размер позы). Канал создаётся при отсутствии.
    pub fn key_sampled_at(
        &mut self,
        instance: usize,
        clip: usize,
        joint: usize,
        target: graphon_render::anim::ChannelTarget,
        t: f32,
    ) -> bool {
        use graphon_render::anim::ChannelTarget;
        let Some(o) = self.instances.get(instance) else {
            return false;
        };
        let mesh = o.instance.mesh;
        let Some(skin) = self.meshes.skin_of(mesh) else {
            return false;
        };
        let Some(c) = skin.clips.get(clip) else {
            return false;
        };
        let n = skin.skeleton.num_joints();
        let mut pose = vec![graphon_render::anim::LocalTransform::default(); n.max(1)];
        c.sample(t, &mut pose);
        let Some(lt) = pose.get(joint).copied() else {
            return false;
        };
        let library = std::sync::Arc::make_mut(&mut self.meshes);
        let Some(clips) = library.skin_clips_mut(mesh) else {
            return false;
        };
        let Some(c) = clips.get_mut(clip) else {
            return false;
        };
        match target {
            ChannelTarget::Translation => {
                key_channel(&mut c.channels, joint, target, t, KeyVal::V3(lt.t))
            }
            ChannelTarget::Rotation => {
                key_channel(&mut c.channels, joint, target, t, KeyVal::Q(lt.r))
            }
            ChannelTarget::Scale => {
                key_channel(&mut c.channels, joint, target, t, KeyVal::V3(lt.s))
            }
            ChannelTarget::MorphWeights => return false,
        }
        if t > c.duration {
            c.duration = t;
        }
        true
    }

    /// Локальная поза аниматора инстанса (этап 53): снимок для «ключа в
    /// позе» и отладки. Нет аниматора/скина — None.
    pub fn anim_local_pose(
        &self,
        instance: usize,
    ) -> Option<Vec<graphon_render::anim::LocalTransform>> {
        let animator = self.animators.iter().find(|a| a.instance == instance)?;
        let skin = self.meshes.skin_of(animator.mesh)?;
        Some(
            animator
                .controller
                .local_pose(&skin.clips, &skin.blend_spaces, &skin.skeleton),
        )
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

/// Значение ключа канала (этап 53): трансформ/масштаб или ротация.
enum KeyVal {
    V3(glam::Vec3),
    Q(glam::Quat),
}

/// Вставка/замера времени ключа в плоском отсортированном списке: замена,
/// если существующий ключ в эпсилоне 1e-3 с, иначе вставка с сохранением
/// порядка. Возвращает (индекс, заменён ли существующий).
fn upsert_time(times: &mut Vec<f32>, t: f32) -> (usize, bool) {
    const EPS: f32 = 1e-3;
    let i = times.partition_point(|&x| x < t - EPS);
    if i < times.len() && (times[i] - t).abs() <= EPS {
        (i, true)
    } else {
        times.insert(i, t);
        (i, false)
    }
}

/// «Ключ в позе»: upsert значения в канал (joint, target) клипа; канал
/// создаётся при отсутствии (Linear). Кватернионы выравниваются по знаку
/// предыдущего ключа — иначе сегмент прошёл бы через ноль.
fn key_channel(
    channels: &mut Vec<graphon_render::anim::Channel>,
    joint: usize,
    target: graphon_render::anim::ChannelTarget,
    t: f32,
    value: KeyVal,
) {
    use graphon_render::anim::{Channel, ChannelValues, Interpolation};
    let idx = channels
        .iter()
        .position(|c| c.joint as usize == joint && c.target == target);
    if idx.is_none() {
        channels.push(Channel {
            joint: joint as u16,
            target,
            interp: Interpolation::Linear,
            times: Vec::new(),
            values: match value {
                KeyVal::V3(_) => ChannelValues::Vec3(Vec::new()),
                KeyVal::Q(_) => ChannelValues::Quat(Vec::new()),
            },
        });
    }
    let idx = idx.unwrap_or(channels.len() - 1);
    let ch = &mut channels[idx];
    let (i, replaced) = upsert_time(&mut ch.times, t);
    match (&mut ch.values, value) {
        (ChannelValues::Vec3(v), KeyVal::V3(x)) => {
            if replaced {
                v[i] = x;
            } else {
                v.insert(i, x);
            }
        }
        (ChannelValues::Quat(q), KeyVal::Q(mut x)) => {
            if i > 0 && q[i - 1].dot(x) < 0.0 {
                x = -x;
            }
            if replaced {
                q[i] = x;
            } else {
                q.insert(i, x);
            }
        }
        _ => unreachable!("вариант values создан под вариант value"),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use glam::Mat4;

    /// Мини-Манекин: двухджойнтный скин с клипами-тегами, прицепленный к
    /// первому инстансу демо-сцены. Возвращает (мир, инстанс).
    pub(in crate::world) fn mannequin_world() -> (World, usize) {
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
            nla: None,
            machine: None,
            skeleton_asset: None,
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

    #[test]
    fn play_rewinds_finished_preview_and_freezes_disabled_actor() {
        let (mut world, i) = mannequin_world();
        let c = &mut world.animators[0].controller;
        c.play_on(0, 2, 0.25);
        c.layer_mut(0).unwrap().controller.set_looping(2, false);
        let time = |w: &World| {
            w.animators[0].controller.layers()[0]
                .controller
                .active_clips()[0]
                .time
        };
        world.update(2.0);
        assert_eq!(time(&world), 1.0);
        world.sync_groups.set_phase("preview", 0.75);
        let snapshot = world.snapshot();
        world.start_play();
        assert_eq!(world.sync_groups.phase_of("preview"), None);
        assert_eq!(time(&world), 0.0);
        world.update(0.1);
        assert_eq!(time(&world), 0.1);
        world.instances[i].enabled = false;
        world.update(0.1);
        assert_eq!(time(&world), 0.1);
        assert!(world.extract(1., 50., 0.1, 200.).skin_palette.is_empty());
        world.instances[i].enabled = true;
        world.update(0.1);
        assert_eq!(time(&world), 0.2);
        assert_eq!(world.extract(1., 50., 0.1, 200.).skin_palette.len(), 2);
        world.stop_play();
        world.restore(snapshot);
        assert_eq!(world.sync_groups.phase_of("preview"), Some(0.75));
        assert_eq!(time(&world), 1.);
    }

    #[test]
    fn auto_speed_is_planar_metres_per_second() {
        let (mut world, i) = mannequin_world();
        for fps in [30., 60., 120.] {
            let inst = &mut world.instances[i].instance;
            inst.prev_transform = Mat4::IDENTITY;
            inst.transform = Mat4::from_translation(Vec3::new(0., 1., 3. / fps));
            world.update(1. / fps);
            assert!((world.animators[0].controller.auto_speed - 3.).abs() < 1e-5);
        }
        world.update(0.);
        assert_eq!(world.animators[0].controller.auto_speed, 0.);
    }

    #[test]
    fn start_layers_bind_by_id_and_roundtrip_before_first_tick() {
        let (mut world, i) = mannequin_world();
        let mut scene = SceneData::demo();
        let mut other = world.instances[i].clone();
        other.id = 98231;
        let j = world.instances.len();
        world.instances.push(other);
        let mut second = world.animators[0].clone();
        second.instance = j;
        world.animators.push(second);
        let mut obj = scene.objects[0].clone();
        obj.id = world.instances[i].id;
        obj.animation = Some(serde_yaml_ng::from_str("layers: [{clip: Run}]").unwrap());
        let mut twin = obj.clone();
        twin.id = 98231;
        twin.animation = Some(serde_yaml_ng::from_str(
            "layers: [{clip: Idle, fade: 0.75}, {clip: Прыжок, speed: 1.5, looping: false, bone: кончик, weight: 0.4, additive: true, inertialize: true}]"
        ).unwrap());
        scene.objects = vec![twin, obj];
        world.apply_start_animation_layers(&scene);
        let first = world.animation_snapshot(i).unwrap();
        assert_eq!(first.layers[0].clip, "Run");
        let saved = world.animation_snapshot(j).unwrap();
        assert_eq!(saved.layers.len(), 2);
        assert_eq!(saved.layers[0].fade, 0.75);
        let layer = &world.animators[1].controller.layers()[1];
        assert_eq!(layer.weight, 0.4);
        assert_eq!(layer.mode, LayerMode::Additive);
        assert_eq!(layer.fade_mode, graphon_render::anim::FadeMode::Inertialize);
        let yaml = serde_yaml_ng::to_string(&saved).unwrap();
        let restored: crate::scene::GesAnim = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(Some(restored), scene.objects[0].animation);
        world.update(1.);
        assert_eq!(world.animation_snapshot(j), Some(saved));
    }

    /// Сквозной round-trip стартовых слоёв (UI GesAnim, этап 5): правки
    /// панели (клип+скорость+looping+кость) → animation_snapshot → YAML
    /// сцены → apply_start_animation_layers (тот же метод, что зовёт
    /// load.rs) — слой восстановлен, прежнее содержимое слоя перебито.
    #[test]
    fn start_layers_roundtrip_snapshot_to_apply() {
        // Seam A: плейбек → GesAnim (тот же снапшот, что пишет Ctrl+S).
        let (mut world, instance) = mannequin_world();
        world.animators[0].controller.play_on(0, 2, 0.0); // «Прыжок»
        {
            let layer = world.animators[0].controller.layer_mut(0).unwrap();
            layer.controller.set_speed(2, 1.5);
            layer.controller.set_looping(2, false);
            layer.start_bone = Some("кончик".into());
        }
        let mut ges = world
            .animation_snapshot(instance)
            .expect("слой играет — снапшот есть");
        assert_eq!(ges.layers.len(), 1);
        assert_eq!(ges.layers[0].clip, "Прыжок");
        assert_eq!(ges.layers[0].speed, 1.5);
        assert!(!ges.layers[0].looping);
        assert_eq!(ges.layers[0].bone.as_deref(), Some("кончик"));
        // fade 0.0 (не дефолт 0.5): сразу полный вес после apply + ветка
        // сериализации fade.
        ges.layers[0].fade = 0.0;

        // YAML-шов: не-дефолтные поля пишутся и читаются.
        let yaml = serde_yaml_ng::to_string(&ges).unwrap();
        assert!(yaml.contains("clip: Прыжок"), "имя клипа в YAML: {yaml}");
        let ges: crate::scene::GesAnim = serde_yaml_ng::from_str(&yaml).unwrap();

        // Seam B: GesAnim → плейбек (метод load.rs). Прежнее содержимое
        // слоя (автоплей «Run») перебивается.
        let (mut world2, instance2) = mannequin_world();
        world2.animators[0].controller.play_on(0, 0, 0.0);
        let mut scene = SceneData::demo();
        scene.objects[0].animation = Some(ges);
        world2.apply_start_animation_layers(&scene);
        let a = world2
            .animators
            .iter()
            .find(|a| a.instance == instance2)
            .expect("аниматор инстанса");
        let layer = &a.controller.layers()[0];
        assert_eq!(layer.start_bone.as_deref(), Some("кончик"));
        let act = layer.controller.active_clips();
        assert_eq!(act.len(), 1, "автоплей перебит: {act:?}");
        assert_eq!(act[0].clip, 2, "«Прыжок»");
        assert_eq!(act[0].speed, 1.5);
        assert!(!act[0].looping);
        assert!(act[0].weight > 0.99, "fade 0.0 — полный вес: {act:?}");
    }

    /// Персист привязанного скелета (.gskel): пикер инспектора зовёт
    /// assign_skeleton → author пишет skeleton в объект сцены; снятие
    /// стирает. Файл + .meta убираем за собой.
    #[test]
    fn assigned_skeleton_persists_to_scene() {
        let (mut world, instance) = mannequin_world();
        let dir = std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join("meshes");
        std::fs::create_dir_all(&dir).unwrap();
        let cwd_asset = dir.join("__skel_persist.gskel");
        let skel = graphon_render::anim::Skeleton {
            name: "тест".into(),
            parents: vec![-1, 0],
            // Имена костей — как у скина манекена: assign_skeleton сверяет
            // раскладку со скелоном скина (чужая — отказ, см. тест ниже).
            names: vec!["корень".into(), "кончик".into()],
            rest_local: vec![graphon_render::anim::LocalTransform::default(); 2],
            inverse_binds: vec![Mat4::IDENTITY; 2],
        };
        let bytes = graphon_render::gem::write_skeleton_bytes(&skel, &[]).unwrap();
        std::fs::write(&cwd_asset, bytes).unwrap();
        let rel = "meshes/__skel_persist.gskel";
        let name = world.instances[0].name.clone();

        world
            .assign_skeleton(instance, rel)
            .expect("привязка скелета");
        let scene = SceneData::from_world(&world);
        let obj = scene.objects.iter().find(|o| o.name == name).unwrap();
        assert_eq!(
            obj.skeleton.as_ref().map(|g| g.path.as_str()),
            Some(rel),
            "привязанный .gskel пишется в объект сцены"
        );
        world.clear_skeleton(instance);
        let scene = SceneData::from_world(&world);
        let obj = scene.objects.iter().find(|o| o.name == name).unwrap();
        assert!(
            obj.skeleton.is_none(),
            "снятие стирает поле из объекта сцены"
        );
        let _ = std::fs::remove_file(&cwd_asset);
        let _ = std::fs::remove_file(crate::asset_ids::meta_path_of(&cwd_asset));
    }

    /// Чужая раскладка (.gskel с другими костями) — отказ с подсказкой:
    /// подмена чужого скелета — ретаргет, привязка не встаёт (рантайм-гард
    /// pick_skeleton — вторая линия, на случай подмены меша после назначения).
    #[test]
    fn assign_skeleton_rejects_foreign_layout() {
        let (mut world, instance) = mannequin_world();
        let dir = std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join("meshes");
        std::fs::create_dir_all(&dir).unwrap();
        let cwd_asset = dir.join("__skel_foreign.gskel");
        let skel = graphon_render::anim::Skeleton {
            name: "чужой".into(),
            parents: vec![-1, 0, 1],
            names: vec!["a".into(), "b".into(), "c".into()],
            rest_local: vec![graphon_render::anim::LocalTransform::default(); 3],
            inverse_binds: vec![Mat4::IDENTITY; 3],
        };
        let bytes = graphon_render::gem::write_skeleton_bytes(&skel, &[]).unwrap();
        std::fs::write(&cwd_asset, bytes).unwrap();
        let rel = "meshes/__skel_foreign.gskel";

        let err = world
            .assign_skeleton(instance, rel)
            .expect_err("чужая раскладка — отказ");
        assert!(err.contains("ретаргет"), "подсказка про ретаргет: {err}");
        assert!(
            world.animators[0].skeleton_asset.is_none(),
            "привязка не встала"
        );
        let _ = std::fs::remove_file(&cwd_asset);
        let _ = std::fs::remove_file(crate::asset_ids::meta_path_of(&cwd_asset));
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
            nla: None,
            machine: None,
            skeleton_asset: None,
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

    /// key_pose_at (53): ключи T/R/S встают в момент t, недостающие каналы
    /// создаются, повторный вызов в эпсилоне заменяет ключ, длительность
    /// продлевается под поздний ключ.
    #[test]
    fn key_pose_at_writes_and_replaces_keys() {
        let (mut world, instance) = mannequin_world();
        let mesh = world.instances[0].instance.mesh;
        assert!(world.play_by_tag(instance, "бег", 0.0));
        // t за границей длительности Run (1.0): клип продлевается.
        let n = world.key_pose_at(instance, 0, &[0, 1], 2.5).expect("ключи");
        assert_eq!(n, 6, "2 джойнта × 3 канала");
        let skin = world.meshes.skin_of(mesh).unwrap();
        let clip = &skin.clips[0];
        assert_eq!(clip.duration, 2.5, "длительность продлевается");
        for j in 0..2u16 {
            for target in [
                graphon_render::anim::ChannelTarget::Translation,
                graphon_render::anim::ChannelTarget::Rotation,
                graphon_render::anim::ChannelTarget::Scale,
            ] {
                let ch = clip
                    .channels
                    .iter()
                    .find(|c| c.joint == j && c.target == target)
                    .expect("канал создан");
                assert_eq!(ch.times, vec![2.5]);
            }
        }
        // Поза = rest (каналов у Run нет): значения совпадают с дефолтом.
        let ch = clip
            .channels
            .iter()
            .find(|c| c.joint == 0 && c.target == graphon_render::anim::ChannelTarget::Scale)
            .unwrap();
        match &ch.values {
            graphon_render::anim::ChannelValues::Vec3(v) => assert_eq!(v[0], glam::Vec3::ONE),
            _ => panic!("scale — Vec3"),
        }
        // Повтор в эпсилоне — замена, не второй ключ.
        world.key_pose_at(instance, 0, &[0], 2.5005).unwrap();
        let skin = world.meshes.skin_of(mesh).unwrap();
        let ch = skin.clips[0]
            .channels
            .iter()
            .find(|c| c.joint == 0 && c.target == graphon_render::anim::ChannelTarget::Translation)
            .unwrap();
        assert_eq!(ch.times.len(), 1, "один ключ после замены");
    }

    /// Управление клипами (53): вставка с тегами, переименование, отказ
    /// удалить не-последний клип, удаление последнего снятием тега.
    #[test]
    fn clip_lifecycle_insert_rename_remove() {
        let (mut world, instance) = mannequin_world();
        let mesh = world.instances[0].instance.mesh;
        let mk = |name: &str| graphon_render::anim::Clip {
            name: name.into(),
            duration: 3.0,
            channels: vec![],
            events: vec![],
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
        };
        let idx = world
            .insert_clip(instance, mk("Новый"), vec!["ходьба".into()])
            .expect("вставка");
        assert_eq!(idx, 3);
        assert!(world.rename_clip(instance, idx, "Ходьба".into()));
        let skin = world.meshes.skin_of(mesh).unwrap();
        assert_eq!(skin.clips.len(), 4);
        assert_eq!(skin.clips[3].name, "Ходьба");
        assert_eq!(skin.clip_tags.len(), 4, "теги параллельны клипам");
        assert_eq!(skin.clip_tags[3], vec!["ходьба".to_string()]);
        // Не-последний не удаляется (индексы съедут).
        let err = world.remove_clip(instance, 0).unwrap_err();
        assert!(err.contains("последний"), "{err}");
        world.remove_clip(instance, 3).expect("удаление последнего");
        let skin = world.meshes.skin_of(mesh).unwrap();
        assert_eq!(skin.clips.len(), 3);
        assert_eq!(skin.clip_tags.len(), 3, "тег снят вместе с клипом");
    }

    /// Скруббинг (53): anim_seek жёстко ставит время активного клипа.
    #[test]
    fn anim_seek_sets_active_time() {
        let (mut world, instance) = mannequin_world();
        assert!(world.play_by_tag(instance, "бег", 0.0));
        world.anim_seek(instance, 0.3);
        let top = world
            .anim_layers(instance)
            .unwrap()
            .first()
            .unwrap()
            .controller
            .active_clips()
            .last()
            .unwrap();
        assert!((top.time - 0.3).abs() < 1e-5, "{}", top.time);
    }

    /// Undo клипа (53): apply_command с AnimClip крутит «было → стало».
    #[test]
    fn anim_clip_undo_roundtrip() {
        use crate::editor::undo::{apply_command, Command};
        let (mut world, instance) = mannequin_world();
        let mesh = world.instances[0].instance.mesh;
        let before = world.meshes.skin_of(mesh).unwrap().clips[0].clone();
        let mut after = before.clone();
        after.name = "БегБыстрый".into();
        after.events.push(graphon_render::anim::AnimEvent {
            name: "шаг".into(),
            t: 0.1,
            t_end: 0.1,
            custom: String::new(),
        });
        let cmd = Command::AnimClip {
            mesh,
            clip: 0,
            gesture: 1,
            before: before.clone(),
            after: after.clone(),
        };
        apply_command(&mut world, &cmd, false).expect("redo");
        let got = &world.meshes.skin_of(mesh).unwrap().clips[0];
        assert_eq!(got.name, "БегБыстрый");
        assert_eq!(got.events.len(), 1);
        apply_command(&mut world, &cmd, true).expect("undo");
        let got = &world.meshes.skin_of(mesh).unwrap().clips[0];
        assert_eq!(got.name, before.name);
        assert!(got.events.is_empty());
    }

    /// Сохранение .gean (53): процедурному мешу (не file:) — отказ.
    #[test]
    fn save_clip_gean_rejects_procedural_mesh() {
        let (world, instance) = mannequin_world();
        let err = world.save_clip_gean(instance, 0).unwrap_err();
        assert!(err.contains("процедурный"), "{err}");
    }

    /// Контракт pick_skeleton: при совпадении раскладки (число костей +
    /// имена + родители) побеждает привязанный скелет — различаться могут
    /// rest_local/inverse_binds (исправленный бинд). Чужая раскладка и
    /// отсутствие привязки фолбэкаются на скелон скина.
    #[test]
    fn pick_skeleton_layout_contract() {
        let skin = graphon_render::anim::Skeleton {
            name: "скин".into(),
            parents: vec![-1, 0],
            names: vec!["корень".into(), "кончик".into()],
            rest_local: vec![graphon_render::anim::LocalTransform::default(); 2],
            inverse_binds: vec![Mat4::IDENTITY; 2],
        };
        // Та же раскладка, другой бинд.
        let same = graphon_render::anim::Skeleton {
            name: "оверрайд".into(),
            parents: vec![-1, 0],
            names: vec!["корень".into(), "кончик".into()],
            rest_local: vec![graphon_render::anim::LocalTransform::default(); 2],
            inverse_binds: vec![Mat4::IDENTITY, Mat4::from_translation(glam::Vec3::Y)],
        };
        assert!(
            std::ptr::eq(pick_skeleton(Some(&same), &skin), &same),
            "совпадение раскладки → привязанный скелет"
        );
        // Чужие имена → скин.
        let renamed = graphon_render::anim::Skeleton {
            name: "чужой".into(),
            parents: vec![-1, 0],
            names: vec!["root".into(), "tip".into()],
            rest_local: vec![graphon_render::anim::LocalTransform::default(); 2],
            inverse_binds: vec![Mat4::IDENTITY; 2],
        };
        assert!(
            std::ptr::eq(pick_skeleton(Some(&renamed), &skin), &skin),
            "чужие имена → скелон скина"
        );
        // Другое число костей → скин.
        let three = graphon_render::anim::Skeleton {
            name: "третий".into(),
            parents: vec![-1, 0, 1],
            names: vec!["корень".into(), "кончик".into(), "хвост".into()],
            rest_local: vec![graphon_render::anim::LocalTransform::default(); 3],
            inverse_binds: vec![Mat4::IDENTITY; 3],
        };
        assert!(
            std::ptr::eq(pick_skeleton(Some(&three), &skin), &skin),
            "другое число костей → скелон скина"
        );
        assert!(
            std::ptr::eq(pick_skeleton(None, &skin), &skin),
            "нет привязки → скелон скина"
        );
    }

    #[test]
    fn skeleton_lod_uses_compact_gpu_block() {
        use graphon_render::anim::BranchLod;
        let (mut world, instance) = mannequin_world();
        world.playing = true;
        let tip = world
            .meshes
            .skin_of(world.instances[instance].instance.mesh)
            .unwrap()
            .skeleton
            .names[1]
            .clone();
        world.animators[0]
            .controller
            .set_skeleton_lod([(tip, BranchLod::Lod1)].into());
        let camera = world.camera(1.0, 50.0, 0.1, 500.0).0;
        world.instances[instance].instance.transform =
            Mat4::from_translation(camera + Vec3::X * (World::animation_lod_distances().1 + 10.0));
        let snapshot = world.extract(1.0, 50.0, 0.1, 500.0);
        let object_id = world.instances[instance].id;
        let draw = snapshot
            .instances
            .iter()
            .find(|draw| draw.object_id == object_id)
            .unwrap();
        assert_ne!(
            draw.skin_base & 0x8000_0000,
            0,
            "LOD still addresses a full, expanded palette"
        );
    }

    #[test]
    fn skeleton_lod_raw_shader_material_pass_and_sections_keep_dense_abi() {
        use graphon_render::anim::{BranchLod, SkinPaletteView};
        let (mut world, actor) = mannequin_world();
        let mesh = world.instances[actor].instance.mesh;
        let tip = world.meshes.skin_of(mesh).unwrap().skeleton.names[1].clone();
        world.animators[0]
            .controller
            .set_skeleton_lod([(tip, BranchLod::Lod1)].into());
        world.playing = true;
        let camera = world.camera(1.0, 50.0, 0.1, 500.0).0;
        world.instances[actor].instance.transform =
            Mat4::from_translation(camera + Vec3::X * (World::animation_lod_distances().1 + 10.0));
        let id = world.instances[actor].id;
        let active = |world: &mut World| {
            let frame = world.extract(1.0, 50.0, 0.1, 500.0);
            let d = frame.instances.iter().find(|d| d.object_id == id).unwrap();
            let view = SkinPaletteView::new(&frame.skin_palette, d.skin_base, 2).unwrap();
            assert_eq!(view.matrix(0), view.matrix(1)); // Same nearest-ancestor result, both ABIs.
            view.active_matrices().len()
        };
        let raw = 41923;
        world.shader_codes.insert(
            raw,
            crate::world::ShaderCodeAsset {
                kind: graphon_render::SgKind::MaterialPass,
                source: String::new(),
                identity_hash: 1,
                rel: "qa/raw.wgsl".into(),
            },
        );
        assert_eq!(active(&mut world), 1);
        world.instances[actor].instance.material.shader = raw;
        assert_eq!(active(&mut world), 2);
        world.instances[actor].instance.material.shader = 0;
        let mut mat = crate::graphon_material::GraphonMaterial::default();
        let raw_ref = crate::scene::GesRef {
            uid: raw,
            path: "qa/raw.wgsl".into(),
        };
        mat.shader = Some(raw_ref.clone());
        world.materials.insert(51, mat.clone());
        world.instances[actor].instance.material_asset = 51;
        assert_eq!(active(&mut world), 2);
        mat.shader = None;
        let mut pass = crate::graphon_material::GraphonMaterialPass::new("raw");
        pass.shader = Some(raw_ref);
        mat.passes.push(pass);
        world.materials.insert(51, mat);
        world.instances[actor].instance.material_asset = 0;
        let material = world.instances[actor].instance.material;
        world.instances[actor].instance.surface_mats.insert(
            0,
            crate::world::SurfaceMat {
                material,
                sg_params: Default::default(),
                material_asset: 51,
                material_params: Default::default(),
                transparent: false,
            },
        );
        assert_eq!(active(&mut world), 2);
        world.instances[actor].instance.surface_mats.clear();
        assert_eq!(active(&mut world), 1);
    }

    #[test]
    fn skeleton_lod_scatter_never_uses_another_actors_pose() {
        use graphon_render::anim::{skin_gpu_base, SkinPaletteView, SKIN_UNBOUND};
        let (mut world, actor) = mannequin_world();
        let mesh = world.instances[actor].instance.mesh;
        let id = world.instances[actor].id;
        let host_id = world.instances[1].id;
        let mut ty = crate::world::ScatterType::default();
        ty.variants[0].mesh = mesh;
        let point = crate::scene::GesGrassPoint {
            pos: [0.; 3],
            normal: [0., 1., 0.],
            scale: 1.0,
            variant: 0,
        };
        world.instances[1].scatter = Some(crate::world::ScatterHost {
            types: vec![ty],
            layers: vec![crate::scene::GesScatterLayer {
                type_index: 0,
                points: vec![point; 12],
                procedural_tiles: vec![],
            }],
        });
        let generated_id = crate::scene::derived_id(host_id, (1u64 << 44) ^ 1);
        let frame = world.extract(1.0, 50.0, 0.1, 500.0);
        let actor_draw = frame.instances.iter().find(|d| d.object_id == id).unwrap();
        let prop = frame
            .instances
            .iter()
            .find(|d| d.object_id == generated_id)
            .unwrap();
        assert_eq!(frame.skin_palette.len(), 4); // 2 shared identity slots, 2 animated slots, not 12 copies.
        assert_eq!(actor_draw.skin_base, 2);
        assert_eq!(prop.skin_base, SKIN_UNBOUND);
        assert!(SkinPaletteView::new(&frame.skin_palette, prop.skin_base, 2).is_none());
        assert_eq!(skin_gpu_base(prop.skin_base), 0.);
        assert_eq!(&frame.skin_palette[..2], &[Mat4::IDENTITY; 2]);
    }

    #[test]
    fn skeleton_lod_crowd_keeps_per_actor_palette_order() {
        use graphon_render::anim::{BranchLod, LocalTransform};
        let (mut world, instance) = mannequin_world();
        let key = LocalTransform {
            t: Vec3::Y,
            ..Default::default()
        };
        world.key_joint_transform(instance, 0, 1, 0.0, key).unwrap();
        world.animators[0].controller.play_on(0, 0, 0.0);
        world.playing = true;
        let camera = world.camera(1.0, 50.0, 0.1, 500.0).0;
        let far = World::animation_lod_distances().1 + 10.0;
        world.instances[instance].instance.transform =
            Mat4::from_translation(camera + Vec3::X * far);
        for i in 1..32 {
            let mut actor = world.instances[instance].clone();
            actor.id = crate::scene::new_scene_id();
            let mut animator = world.animators[0].clone();
            animator.instance = world.instances.len();
            if i % 2 == 1 {
                animator
                    .controller
                    .set_skeleton_lod([("кончик".into(), BranchLod::Lod2)].into());
            }
            world.instances.push(actor);
            world.animators.push(animator);
        }
        let frame = world.extract(1.0, 50.0, 0.1, 500.0);
        // Two-joint rig: one metadata slot + one matrix breaks even in bytes.
        assert_eq!(frame.skin_palette.len(), 64);
        for (i, actor) in world.animators.iter().enumerate() {
            let id = world.instances[actor.instance].id;
            let draw = frame
                .instances
                .iter()
                .find(|draw| draw.object_id == id)
                .unwrap();
            let view =
                graphon_render::anim::SkinPaletteView::new(&frame.skin_palette, draw.skin_base, 2)
                    .unwrap();
            assert_eq!(view.matrix(0) == view.matrix(1), i % 2 == 1, "actor {i}");
            assert_eq!(view.active_matrices().len(), if i % 2 == 1 { 1 } else { 2 });
        }
    }

    #[test]
    fn skeleton_lod_scene_play_and_full_pose_fallback() {
        use graphon_render::anim::{BranchLod, LocalTransform};
        let (mut world, instance) = mannequin_world();
        let mut obj = crate::scene::author_object(&world, instance).unwrap();
        let anim: crate::scene::GesAnim =
            serde_yaml_ng::from_str("skeleton_lod: {кончик: Lod2}").unwrap();
        obj.animation = Some(anim.clone());
        world.apply_object_start_animation(instance, &obj);
        assert_eq!(world.animation_snapshot(instance), Some(anim));
        let key = LocalTransform {
            t: Vec3::Y,
            ..Default::default()
        };
        world.key_joint_transform(instance, 0, 1, 0.0, key).unwrap();
        world.animators[0].controller.play_on(0, 0, 0.0);
        let (near, mid) = World::animation_lod_distances();
        let pose = |world: &mut World, distance: f32| {
            let camera = world.camera(1.0, 50.0, 0.1, 500.0).0;
            world.instances[instance].instance.transform =
                Mat4::from_translation(camera + Vec3::X * distance);
            let frame = world.extract(1.0, 50.0, 0.1, 500.0);
            let id = world.instances[instance].id;
            let draw = frame
                .instances
                .iter()
                .find(|draw| draw.object_id == id)
                .unwrap();
            let view =
                graphon_render::anim::SkinPaletteView::new(&frame.skin_palette, draw.skin_base, 2)
                    .unwrap();
            [*view.matrix(0).unwrap(), *view.matrix(1).unwrap()]
        };
        let full = pose(&mut world, mid + 10.0);
        assert_ne!(full[0], full[1]);
        world.playing = true;
        let far = pose(&mut world, mid + 10.0);
        assert_eq!(far.len(), full.len());
        assert_eq!(far[0], far[1]);
        assert_eq!(pose(&mut world, (near + mid) * 0.5), full);
        world.animators[0].controller.pose_preview = Some((1, key));
        assert_eq!(pose(&mut world, mid + 10.0), full);
        world.animators[0].controller.pose_preview = None;
        world.animators[0]
            .controller
            .set_skeleton_lod([("кончик".into(), BranchLod::Lod1)].into());
        assert_eq!(pose(&mut world, (near + mid) * 0.5), far);
        assert_eq!(pose(&mut world, 0.0), full);
    }

    /// Потребитель поля «Скелет»: extract собирает палитру по привязанному
    /// скелету (его inverse_binds), перепривязка того же скелета — нулевой
    /// эффект, чужая раскладка в кэше — молчаливый фолбэк на скелон скина.
    #[test]
    fn skeleton_override_drives_extract_palette() {
        let (mut world, _instance) = mannequin_world();
        let base = world.extract(1.0, 50.0, 0.1, 80.0).skin_palette;

        // Тот же риг, у «кончика» исправленный бинд (inverse_bind со сдвигом).
        let bound = graphon_render::anim::Skeleton {
            name: "мини-фикс".into(),
            parents: vec![-1, 0],
            names: vec!["корень".into(), "кончик".into()],
            rest_local: vec![graphon_render::anim::LocalTransform::default(); 2],
            inverse_binds: vec![Mat4::IDENTITY, Mat4::from_translation(glam::Vec3::Y)],
        };
        world.skeleton_assets.insert(7, std::sync::Arc::new(bound));
        world.animators[0].skeleton_asset = Some(7);
        let driven = world.extract(1.0, 50.0, 0.1, 80.0).skin_palette;
        assert_eq!(
            base.len(),
            driven.len(),
            "та же раскладка — тот же размер палитры"
        );
        assert_ne!(
            base[1].to_cols_array(),
            driven[1].to_cols_array(),
            "палитра «кончика» — по inverse_bind привязанного скелета"
        );

        // Тот же скелет, перепривязанный (те же бинды) — палитра прежняя.
        let same = graphon_render::anim::Skeleton {
            name: "мини".into(),
            parents: vec![-1, 0],
            names: vec!["корень".into(), "кончик".into()],
            rest_local: vec![graphon_render::anim::LocalTransform::default(); 2],
            inverse_binds: vec![Mat4::IDENTITY; 2],
        };
        world.skeleton_assets.insert(9, std::sync::Arc::new(same));
        world.animators[0].skeleton_asset = Some(9);
        let rebound = world.extract(1.0, 50.0, 0.1, 80.0).skin_palette;
        assert_eq!(
            base[1].to_cols_array(),
            rebound[1].to_cols_array(),
            "тот же скелет — нулевой эффект"
        );

        // Чужая раскладка в кэше — фолбэк на скелон скина.
        let alien = graphon_render::anim::Skeleton {
            name: "чужой".into(),
            parents: vec![-1, 0, 1],
            names: vec!["корень".into(), "кончик".into(), "хвост".into()],
            rest_local: vec![graphon_render::anim::LocalTransform::default(); 3],
            inverse_binds: vec![Mat4::IDENTITY; 3],
        };
        world.skeleton_assets.insert(8, std::sync::Arc::new(alien));
        world.animators[0].skeleton_asset = Some(8);
        let fell_back = world.extract(1.0, 50.0, 0.1, 80.0).skin_palette;
        assert_eq!(
            base[1].to_cols_array(),
            fell_back[1].to_cols_array(),
            "чужая раскладка → скелон скина"
        );
    }
    #[test]
    fn retarget_clips_to_instance_updates_target_library_without_touching_source() {
        let (mut world, instance) = mannequin_world();
        let target_mesh = world.instances[instance].instance.mesh;
        let mut source_skin = world.meshes.skin_of(target_mesh).unwrap().clone();
        let source_count = source_skin.clips.len();
        let src_sk = (*source_skin.skeleton).clone();
        source_skin.skeleton = std::sync::Arc::new(graphon_render::anim::Skeleton {
            name: "source-retarget".into(),
            ..src_sk
        });
        let source_mesh = std::sync::Arc::make_mut(&mut world.meshes).push_skinned(
            "source-rig".into(),
            graphon_render::mesh::cube(),
            source_skin,
        );
        let before = world.meshes.skin_of(target_mesh).unwrap().clips.len();
        let indices = world
            .retarget_clips_to_instance(source_mesh, instance, &[])
            .unwrap();
        assert_eq!(indices.len(), source_count);
        assert_eq!(
            world.meshes.skin_of(target_mesh).unwrap().clips.len(),
            before + source_count
        );
        assert_eq!(
            world.meshes.skin_of(source_mesh).unwrap().clips.len(),
            source_count
        );
        assert!(world
            .retarget_clips_to_instance(source_mesh, instance, &[])
            .unwrap()
            .is_empty());
    }

    #[test]
    fn skeleton_author_keys_local_trs_and_rest_relative_limits() {
        let (mut world, instance) = mannequin_world();
        let pose = graphon_render::anim::LocalTransform {
            t: Vec3::new(0.0, 0.6, 0.0),
            r: glam::Quat::from_rotation_z(1.0),
            s: Vec3::ONE,
        };
        world
            .key_joint_transform(instance, 0, 1, 0.5, pose)
            .unwrap();
        let mesh = world.instances[instance].instance.mesh;
        let clip = &world.meshes.skin_of(mesh).unwrap().clips[0];
        let mut sampled = world
            .meshes
            .skin_of(mesh)
            .unwrap()
            .skeleton
            .rest_local
            .clone();
        clip.sample(0.5, &mut sampled);
        assert!(sampled[1].t.abs_diff_eq(pose.t, 1e-5));
        assert!(sampled[1].r.dot(pose.r).abs() > 0.999);
        let mut obj = crate::scene::author_object(&world, instance).unwrap();
        obj.animation = Some(crate::scene::GesAnim {
            skeleton_lod: Default::default(),
            layers: Vec::new(),
            limits: vec![crate::scene::GesBoneLimit {
                bone: "кончик".into(),
                min_deg: [-15.0; 3],
                max_deg: [15.0; 3],
                enabled: true,
            }],
            ik_chains: Vec::new(),
            multi_ik: Vec::new(),
            feet: Vec::new(),
        });
        world.apply_object_start_animation(instance, &obj);
        assert_eq!(world.animators[0].controller.rig_limits.len(), 1);
        assert_eq!(
            world.animation_snapshot(instance).unwrap().limits,
            obj.animation.unwrap().limits
        );
    }

    #[test]
    fn authored_morph_keys_replace_at_same_time() {
        let (mut world, instance) = mannequin_world();
        let skin = world
            .meshes
            .skin_of(world.instances[instance].instance.mesh)
            .unwrap()
            .clone();
        let mesh = std::sync::Arc::make_mut(&mut world.meshes).push_full(
            "morph-test".into(),
            graphon_render::mesh::LoadedMesh {
                cpu: graphon_render::mesh::cube(),
                skin: Some(skin),
                morphs: Some(std::sync::Arc::new(graphon_render::mesh::MorphTargets {
                    names: vec!["smile".into(), "blink".into()],
                    deltas: vec![vec![], vec![]],
                    normal_deltas: vec![vec![], vec![]],
                    tangent_deltas: vec![vec![], vec![]],
                })),
                bvh: None,
                surfaces: Vec::new(),
                lods: Vec::new(),
                cols: Vec::new(),
            },
        );
        world.instances[instance].instance.mesh = mesh;
        world.ensure_animator(instance);
        world
            .key_morph_weights(instance, 0, 0.25, &[0.2, 0.4])
            .unwrap();
        world
            .key_morph_weights(instance, 0, 0.25, &[0.8, 0.6])
            .unwrap();
        let clip = &world.meshes.skin_of(mesh).unwrap().clips[0];
        let channel = clip
            .channels
            .iter()
            .find(|c| c.target == graphon_render::anim::ChannelTarget::MorphWeights)
            .unwrap();
        assert_eq!(channel.times, vec![0.25]);
        let weights = graphon_render::anim::clip_morphs_at(clip, 0.25);
        assert_eq!(weights, vec![0.8, 0.6]);
    }

    #[test]
    fn skeleton_rig_undo_redo_is_keyed_by_entity_identity() {
        let (mut world, instance) = mannequin_world();
        let entity_id = world.instances[instance].id;
        let before = crate::skeleton_editor::RigSnapshot::from_world(&world, entity_id).unwrap();
        world.animators[0]
            .controller
            .rig_limits
            .push(graphon_render::pose_mod::JointAngleLimit {
                joint: 1,
                min_deg: Vec3::splat(-10.0),
                max_deg: Vec3::splat(10.0),
                enabled: true,
            });
        let after = crate::skeleton_editor::RigSnapshot::from_world(&world, entity_id).unwrap();
        let mut session = crate::editor::test_session();
        session.push_anim_rig(entity_id, 1, before, after);
        session.undo(&mut world);
        assert!(world.animators[0].controller.rig_limits.is_empty());
        session.redo(&mut world);
        assert_eq!(world.animators[0].controller.rig_limits.len(), 1);
    }

    #[test]
    fn pose_preview_changes_extracted_local_pose_without_altering_clip() {
        let (mut world, instance) = mannequin_world();
        let initial_count = world
            .meshes
            .skin_of(world.instances[instance].instance.mesh)
            .unwrap()
            .clips[0]
            .channels
            .len();
        world.animators[0].controller.pose_preview = Some((
            1,
            graphon_render::anim::LocalTransform {
                t: Vec3::new(1.0, 0.5, 0.0),
                ..Default::default()
            },
        ));
        let preview = world.anim_local_pose(instance).unwrap();
        assert!(preview[1].t.abs_diff_eq(Vec3::new(1.0, 0.5, 0.0), 1e-5));
        assert_eq!(
            world
                .meshes
                .skin_of(world.instances[instance].instance.mesh)
                .unwrap()
                .clips[0]
                .channels
                .len(),
            initial_count,
            "preview must not create clip keys",
        );
    }
}
