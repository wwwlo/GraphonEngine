//! Extract-слой для рендера: кадр-снимок RenderSnapshot, матрицы
//! частиц, статистика систем.
//!
//! (этап R4: механический вынос из world.rs без изменения логики)

use super::*;
use graphon_runtime_config::Key as RuntimeKey;

impl World {
    /// Keep a migrated field at its former position in the GPU object stream.
    /// The seed is an ordering hint only: moving, hiding or deleting the
    /// painting surface never supplies a transform, material or visibility.
    fn scatter_draw_order(&self) -> Vec<(usize, usize)> {
        if self.scene_scatter.is_empty() {
            return Vec::new();
        }
        let end = self.instances.len();
        let mut positions: HashMap<_, _> = self
            .scene_scatter
            .iter()
            .map(|field| (field.seed_id, end))
            .collect();
        for (i, object) in self.instances.iter().enumerate() {
            if let Some(position) = positions.get_mut(&object.id) {
                *position = i + 1;
            }
        }
        let mut fields: Vec<_> = self
            .scene_scatter
            .iter()
            .enumerate()
            .map(|(i, field)| (positions[&field.seed_id], i))
            .collect();
        fields.sort_unstable();
        fields
    }

    /// Merge regular draws and scene-owned scatter without cloning a host or
    /// copying its points. Scene field keys never index the base-mesh arrays.
    pub(super) fn ordered_render_sources<'a>(
        &'a self,
        order: &'a [(usize, usize)],
    ) -> impl Iterator<Item = (usize, &'a WorldObject)> + 'a {
        let mut next_object = 0;
        let mut fields = order.iter().copied().peekable();
        std::iter::from_fn(move || {
            if let Some((_, field)) = fields.next_if(|(at, _)| *at <= next_object) {
                return Some((scatter_field_key(field), &self.scene_scatter[field].owner));
            }
            let object = self.instances.get(next_object)?;
            let index = next_object;
            next_object += 1;
            Some((index, object))
        })
    }

    /// Мировая ТОЧКА партикл-системы (значки редактора, этап 26):
    /// колонка переноса композита (39: полный родитель в transform).
    pub fn particles_world_pos(&self, p: &ParticlesNode) -> Vec3 {
        p.position()
    }

    /// Матрицы эмиттеров частиц кадра: композит ноды целиком (39) —
    /// конус факела едет с переносом И поворотом хозяина.
    pub(crate) fn particle_matrices(&self) -> Vec<Mat4> {
        self.particles.iter().map(|p| p.transform).collect()
    }

    /// Базис камеры кадра (сортировка alpha-систем, растяжка по скорости):
    /// forward из геометрии взгляда (направление живёт в ТРЕТЬЕЙ СТРОКЕ
    /// view-матрицы — читаем из тех же данных, что `camera()`).
    pub(crate) fn view_basis(&self) -> crate::particles::ViewBasis {
        // Play: базис камеры целиком — с креном (billboard-оси кадра
        // совпадают с картинкой); forward тот же, что у camera_dir.
        if self.playing {
            let play_cam = self.play_cam;
            let m = camera_basis_roll(play_cam.pos, play_cam.yaw, play_cam.pitch, play_cam.roll);
            return crate::particles::ViewBasis {
                eye: play_cam.pos,
                forward: camera_dir(play_cam.yaw, play_cam.pitch),
                right: m.x_axis.truncate(),
                up: m.y_axis.truncate(),
            };
        }
        // Источник вида — тот же, что у кадра (35c: просмотр через камеру
        // сцены тоже крутил бы билборды частиц). Поза ноды целиком: оси
        // берутся из её матрицы, поэтому крен секвенции виден и в превью.
        if let Some(vid) = self.view_camera {
            if let Some(c) = self.cameras.iter().find(|c| c.id == vid) {
                let f = -c.transform.z_axis.truncate();
                let forward = if f.length_squared() > 1e-8 {
                    f.normalize()
                } else {
                    Vec3::NEG_Z
                };
                return crate::particles::ViewBasis {
                    eye: c.transform.w_axis.truncate(),
                    forward,
                    right: c.transform.x_axis.truncate().normalize_or_zero(),
                    up: c.transform.y_axis.truncate().normalize_or_zero(),
                };
            }
        }
        let (eye, forward) = self.editor_view_basis();
        let right = forward.cross(Vec3::Y).normalize_or_zero();
        let up = right.cross(forward).normalize_or_zero();
        crate::particles::ViewBasis {
            eye,
            forward,
            right,
            up,
        }
    }

    /// Редакторский базис (орбита или свободная камера) — бывшее тело
    /// view_basis.
    fn editor_view_basis(&self) -> (Vec3, Vec3) {
        if self.free_cam {
            (
                self.free_cam_pos,
                camera_dir(self.free_cam_yaw, self.free_cam_pitch),
            )
        } else {
            let eye = self.camera_position();
            (eye, (self.camera_target - eye).normalize_or_zero())
        }
    }

    /// Кадр частиц последнего шага update() (диагностика/панель: счётчик
    /// живых). extract читает его же поле напрямую.
    /// Последний кадр симуляции частиц (записи f32-блоками по
    /// PARTICLE_RECORD_FLOATS). pub: смоуки читают записи (NaN-гигиена
    /// кривых .gecv на реальной симуляции).
    pub fn particle_frame(&self) -> &crate::particles::ParticleFrame {
        &self.particle_frame
    }

    pub fn particle_stats(&self) -> (usize, u32) {
        let systems = self.particle_frame.draws.len();
        let alive: u32 = self.particle_frame.draws.iter().map(|d| d.count).sum();
        (systems, alive)
    }

    /// Аудио-снимок кадра (этап 11): слушатель из камеры кадра — та же
    /// точка зрения, что у extract (probe/гизмо/звук видят один мир).
    /// Взгляд — третья СТРОКА view-матрицы (колонку читать нельзя — ловушка);
    /// проекция — текущий источник вида (35c: просмотр через камеру сцены
    /// тоже крутит слушателем).
    pub fn audio_frame(&self) -> graphon_audio::AudioFrame {
        let (fov, near, far) = self.view_params();
        let (position, view, _) = self.camera(1.0, fov, near, far);
        let forward = -view.row(2).truncate();
        let mut frame = graphon_audio::AudioFrame {
            listener_pos: position,
            listener_forward: forward,
            listener_up: Vec3::Y,
            // Кламп настроек здесь: аудиосистема диффит «применённые» —
            // стабильность обеспечивают приведённые значения.
            settings: self.audio.clone().clamped(),
            library: Arc::clone(&self.audio_buffers),
            emitters: Vec::with_capacity(self.emitters.len() + self.bg_sounds.len()),
        };
        // Эмиттеры: колонка переноса композита (39: локальный трансформ ×
        // родитель; корень — собственная позиция). Громкость × шина микшера
        // (пустое/неизвестное имя — 1.0, mute — 0).
        frame.emitters.extend(self.emitters.iter()
            .filter(|e| self.audio_source_active(e)
                && self.audio_buffers.id_of(&e.buffer).is_some())
            .map(|e| self.scene_emitter_frame(e)));
        // Лупы поведений (37b): позиция живого хозяина каждый кадр; у
        // умершего хозяина emitter-кадра нет — sync_emitters погасит
        // источник сам. Дефолтные сенды — как EmitterFrame::neutral.
        for s in &self.bg_sounds {
            let Some(pos) = self.bg_self_pos(s.owner) else {
                continue;
            };
            frame.emitters.push(graphon_audio::EmitterFrame {
                name: s.name.clone(),
                spatial: true,
                spatialize_stereo: false,
                paused: false,
                buffer: s.buffer.clone(),
                pos,
                gain: s.gain * self.project.audio.gain_of(&s.bus),
                pitch: s.pitch,
                looping: true,
                reference_distance: 1.0,
                max_distance: 100.0,
                send_reverb: 0.7,
                send_echo: 0.0,
                occlusion: 0.0,
                trim: s.trim,
            });
        }
        self.rain_audio(&mut frame);
        frame
    }

    pub(crate) fn play_render_models(&self) -> HashMap<u64, Mat4> {
        let alpha = self.play_render_alpha();
        let mut resolved = HashMap::new();
        if alpha < 1.0 {
            let mut ids: Vec<u64> = self.instances.iter().map(|o| o.id).collect();
            ids.extend(
                self.play_bg
                    .iter()
                    .filter(|p| {
                        matches!(
                            p.plan.schedule,
                            crate::behavior_graph::BgSchedule::Fixed
                                | crate::behavior_graph::BgSchedule::FixedPre
                        )
                    })
                    .map(|p| p.entity),
            );
            ids.sort_unstable();
            ids.dedup();
            for id in ids {
                self.play_render_model_recursive(id, alpha, 0, &mut resolved);
            }
        }
        resolved
            .into_iter()
            .filter_map(|(id, m)| m.map(|m| (id, m)))
            .collect()
    }

    /// Fixed local + render-родитель вместо декомпозиции мировой матрицы:
    /// так потомки следуют за интерполированным носителем, а shear иерархии
    /// от повёрнутого неоднородного scale не теряется.
    fn play_render_model_recursive(
        &self,
        id: u64,
        alpha: f32,
        depth: usize,
        resolved: &mut HashMap<u64, Option<Mat4>>,
    ) -> Option<Mat4> {
        if let Some(m) = resolved.get(&id) {
            return *m;
        }
        if depth > 32 {
            return None;
        }
        let interpolate = |previous: Mat4, current: Mat4| {
            if alpha <= 0.0 || previous == current {
                return previous;
            }
            let (ps, pr, pp) = previous.to_scale_rotation_translation();
            let (cs, cr, cp) = current.to_scale_rotation_translation();
            Mat4::from_scale_rotation_translation(
                ps.lerp(cs, alpha),
                pr.slerp(cr, alpha),
                pp.lerp(cp, alpha),
            )
        };
        let Some((local, parent)) = self.entity_local_parent_of(id) else {
            return None;
        };
        let fixed = self.play_bg.iter().any(|p| {
            p.entity == id
                && matches!(
                    p.plan.schedule,
                    crate::behavior_graph::BgSchedule::Fixed
                        | crate::behavior_graph::BgSchedule::FixedPre
                )
        });
        let phys = self.play_physics.as_ref();
        let kind = phys.and_then(|p| p.body_kind(id));
        // Dynamic всегда принадлежит solver'у, даже если на нём есть fixed-граф.
        // Kinematic fixed-персонаж — наоборот, виртуальной капсуле/своей local.
        let physics_world = match kind {
            Some(graphon_physics::BodyKind::Dynamic) => true,
            Some(graphon_physics::BodyKind::Kinematic) => !fixed,
            _ => false,
        };
        let direct_world = if physics_world {
            let phys = phys.expect("body_kind прочитан из physics");
            match (phys.body_previous_transform(id), phys.body_transform(id)) {
                (Some(previous), Some(current)) => Some(interpolate(previous, current)),
                _ => None,
            }
        } else {
            None
        };
        let own_local = if direct_world.is_none() {
            self.play_vehicle_wheel_visuals
                .get(&id)
                .filter(|visual| parent == Some(visual.chassis))
                .map(|visual| visual.local(alpha))
                .or_else(|| {
                    fixed.then(|| {
                        interpolate(
                            self.play_fixed_previous.get(&id).copied().unwrap_or(local),
                            local,
                        )
                    })
                })
        } else {
            None
        };
        let parent_render = parent.and_then(|parent| {
            self.play_render_model_recursive(parent, alpha, depth + 1, resolved)
        });
        let result = if let Some(world) = direct_world {
            Some(world)
        } else if let Some(local) = own_local {
            Some(match parent {
                None => local,
                Some(_) => parent_render
                    .or_else(|| self.entity_parent_world_of(parent, id))
                    .map_or(local, |parent| parent * local),
            })
        } else {
            parent_render.map(|parent| parent * local)
        };
        resolved.insert(id, result);
        result
    }

    /// Extract-снапшот: единственное, что уходит в рендер (урок Bevy).
    pub fn extract(&self, aspect_ratio: f32, fov_deg: f32, near: f32, far: f32) -> RenderSnapshot {
        let extract_threads = extract_thread_count();
        let (position, view, proj) = self.camera(aspect_ratio, fov_deg, near, far);

        // Смена источника вида (35c): редакторская ↔ смотреть через камеру ↔
        // Play — история TAA/CSM прошлого ракурса невалидна, рендер начнёт
        // кадр как первый (prev_view_proj/prev_csm = None).
        let rendered_camera = if self.playing {
            self.play_source_camera()
        } else {
            self.view_camera
                .and_then(|id| self.cameras.iter().find(|camera| camera.id == id))
        };
        // A lighting cut must not blend yesterday's TAA/CSM into the new sky.
        // Ordinary ticks keep the same serial. Manual clocks do not affect lighting.
        let lighting = (self.time_of_day.mode != super::time_of_day::TimeMode::Manual)
            .then_some(self.time_state.discontinuity);
        let source = (self.playing, rendered_camera.map(|c| c.id), lighting);
        let editor_cut = !self.playing && rendered_camera.is_none() && self.navigation.cut.replace(false);
        let reset_history = source != self.last_view_source.get() || editor_cut;
        self.last_view_source.set(source);

        // Палитра скиннинга кадра (этап 13d): блок joint-матриц на каждый
        // скин-инстанс, base — в skin_base инстанса. Аниматор отсутствует
        // (GRAPHON_ANIM=0) — бинд-поза из rest-позы скелета.
        let draw_order = self.scatter_draw_order();
        // Painted/GPU-generated props have no per-point animator. Legacy raw
        // skin shaders still require a dense matrix for each possible JOINT.
        // Reserve ONE bind-space identity prefix per frame, never per prop.
        let bind_joints = self
            .ordered_render_sources(&draw_order)
            .filter_map(|(_, o)| o.scatter.as_ref())
            .flat_map(|host| {
                host.layers
                    .iter()
                    .filter(|layer| !layer.points.is_empty() || !layer.procedural_tiles.is_empty())
                    .filter_map(|layer| host.types.get(layer.type_index))
            })
            .flat_map(|ty| &ty.variants)
            .filter_map(|v| self.meshes.skin_of(v.mesh))
            .map(|s| s.skeleton.num_joints())
            .max()
            .unwrap_or(0);
        let mut skin_palette = vec![Mat4::IDENTITY; bind_joints];
        let mut skin_skeleton_overrides = std::collections::HashMap::new();
        let mut skin_bases = vec![0u32; self.instances.len()];
        let mut animator_by_instance = vec![usize::MAX; self.instances.len()];
        for (ai, animator) in self.animators.iter().enumerate() {
            if let Some(slot) = animator_by_instance.get_mut(animator.instance) {
                if *slot == usize::MAX {
                    *slot = ai; // первый аниматор инстанса выигрывает, как у find
                }
            }
        }
        // Parallelize only independent, read-only pose evaluation. NLA, ragdoll,
        // scene queries and skin-palette assembly stay on the main thread.
        // Existing GRAPHON_EXTRACT_THREADS is an opt-in; small crowds stay serial.
        let mut parallel_poses: Vec<Option<graphon_render::anim::VisualPose>> = Vec::new();
        if extract_threads > 1 && self.animators.len() >= 24 {
            let jobs: Vec<_> = self
                .animators
                .iter()
                .enumerate()
                .map(|(ai, a)| {
                    if animator_by_instance.get(a.instance).copied() != Some(ai) {
                        return None;
                    }
                    let object = self.instances.get(a.instance)?;
                    if !object.enabled
                        || object.nav_source
                        || !self.simulation_rendering_enabled(object.id)
                    {
                        return None;
                    }
                    let skin = self.meshes.skin_of(object.instance.mesh)?;
                    let skel = super::anim::pick_shared_skeleton(
                        a.skeleton_asset.and_then(|u| self.skeleton_assets.get(&u)),
                        &skin.skeleton,
                    );
                    let lod = animation_lod_for(self, position, object, a);
                    Some((
                        &a.controller,
                        skin.clips.as_slice(),
                        skin.blend_spaces.as_slice(),
                        skel,
                        lod,
                        object.id,
                    ))
                })
                .collect();
            parallel_poses.resize_with(jobs.len(), || None);
            let workers = extract_threads.min(jobs.len().div_ceil(16));
            let chunk_size = jobs.len().div_ceil(workers);
            std::thread::scope(|scope| {
                for (job_chunk, out_chunk) in jobs
                    .chunks(chunk_size)
                    .zip(parallel_poses.chunks_mut(chunk_size))
                {
                    scope.spawn(move || {
                        for (job, output) in job_chunk.iter().zip(out_chunk.iter_mut()) {
                            if let Some((controller, clips, spaces, skeleton, lod, entity_id)) = job
                            {
                                *output = Some(controller.visual_pose_lod_shared(
                                    clips, spaces, skeleton, *lod, *entity_id,
                                ));
                            }
                        }
                    });
                }
            });
        }
        let mut rest_pose = Vec::new();
        let mut dense_materials = std::collections::HashMap::new();
        for (i, o) in self.instances.iter().enumerate() {
            if !o.enabled || o.nav_source || !self.simulation_rendering_enabled(o.id) {
                continue;
            }
            let Some(skin) = self.meshes.skin_of(o.instance.mesh) else {
                continue;
            };
            skin_bases[i] = skin_palette.len() as u32;
            // A detached animation channel supplies a frozen palette;
            // do not sample a controller or rebuild a rest pose for it.
            if let Some(frozen) = self.simulation_frozen_animation(o.id).filter(|state| {
                state.mesh == self.meshes.name_of(o.instance.mesh)
                    && state.joints == skin.skeleton.names
                    && state.palette.len() == skin.skeleton.num_joints()
            }) {
                skin_palette.extend(frozen.palette.iter().map(Mat4::from_cols_array));
                continue;
            }
            match animator_by_instance[i] {
                ai if ai != usize::MAX => {
                    let a = &self.animators[ai];
                    // Скелет оценки: привязанный .gskel/.gesk при совпадении
                    // раскладки, иначе скелон скина (pick_skeleton). Поза,
                    // NLA-контекст и палитра обязаны жить в одном скелете.
                    let skel = super::anim::pick_shared_skeleton(
                        a.skeleton_asset.and_then(|u| self.skeleton_assets.get(&u)),
                        &skin.skeleton,
                    );
                    // Поза слоёв (как у evaluate, но с остановкой на locals):
                    // NLA-композиция правит кости до сборки палитры.
                    let mut pose = parallel_poses
                        .get_mut(ai)
                        .and_then(Option::take)
                        .unwrap_or_else(|| {
                            a.controller.visual_pose_lod_shared(
                                &skin.clips,
                                &skin.blend_spaces,
                                skel,
                                animation_lod_for(self, position, o, a),
                                o.id,
                            )
                        });
                    if let Some(pb) = &a.nla {
                        if let Some(asset) = self.nla_assets.get(&pb.asset) {
                            // Резолвер рантайм-целей ИК-стрипов (мир/сущность/
                            // пин → пространство скелета этого инстанса).
                            let ik_resolver =
                                |strip: &str, t: &graphon_render::nla::NlaIkTarget| {
                                    crate::world::nla::resolve_nla_ik_target(
                                        self, i, t, strip, &pb.pins,
                                    )
                                };
                            let ctx = graphon_render::nla::NlaEvalContext {
                                skeleton: skel,
                                clips: &skin.clips,
                                bone_speeds: Some(&pb.bone_speeds),
                                ik_target: Some(&ik_resolver),
                                ik_overrides: Some(&pb.ik_overrides),
                            };
                            let frame = pb.time * asset.fps as f32;
                            graphon_render::nla::apply_to_pose(asset, &mut pose.local, frame, &ctx);
                        }
                    }
                    // Ragdoll (В2-15): активная кукла подменяет
                    // анимационную позу костными позами из физики; вес
                    // blend растёт за BLEND_IN_SEC после активации —
                    // позы перетекают, а не переключаются скачком.
                    if let (Some(rp), Some(rd)) =
                        (self.ragdoll_poses.get(&i), self.ragdolls.get(&i))
                    {
                        let weights = if rd.recovering {
                            &rd.recovery_weights
                        } else {
                            &rd.weights
                        };
                        crate::world::ragdoll::blend_pose_weighted(
                            &mut pose.local,
                            rp,
                            rd.blend,
                            weights,
                        );
                    }
                    if !std::sync::Arc::ptr_eq(skel, &skin.skeleton) {
                        skin_skeleton_overrides.insert(o.id, skel.clone());
                    }
                    if pose.has_compact_palette()
                        && self.skin_requires_dense_abi(o, &mut dense_materials)
                    {
                        // Hand-authored vertex programs may still use JOINTS directly.
                        // Preserve the LOD pose, but expand this actor's block for that ABI.
                        pose.append_dense_gpu_skin_matrices(skel, &mut skin_palette);
                    } else {
                        skin_bases[i] = pose.append_gpu_skin_matrices(skel, &mut skin_palette);
                    }
                }
                _ => {
                    rest_pose.clear();
                    rest_pose.extend_from_slice(&skin.skeleton.rest_local);
                    rest_pose.resize(skin.skeleton.num_joints(), Default::default());
                    skin.skeleton
                        .append_dense_skin_block(&rest_pose, &[], &mut skin_palette);
                }
            }
        }

        // Графы кадра (SG2/SG8): уникальные uid — запечённый клон + страница
        // значений параметров и её ключ. Ключ в материал инстанса — он
        // группирует дро-слоты (одинаковые значения → один draw).
        // Кандидаты на варианты кадра: материалы объектов И материалов
        // поверхностей (42c-фикс: секции с SG-материалом оставались без
        // варианта — вариант не собирался, секция исчезала из кадра).
        let mut graph_reqs: Vec<(u64, BTreeMap<String, SgParamValue>)> = Vec::new();
        // Particle-материалы используют тот же резолв .gmat и страницы SG8,
        // но проходят отдельный host-фильтр: Surface/Glass сюда не попадают.
        let particle_materials: Vec<Option<crate::world::ResolvedMaterialAsset>> = self
            .particles
            .iter()
            .map(|p| {
                p.params
                    .material
                    .as_deref()
                    .and_then(|path| self.material_asset_uid_of(path))
                    .and_then(|uid| self.resolve_material_asset(uid))
            })
            .collect();
        for asset in particle_materials.iter().flatten() {
            if self.shader_kind_of(asset.shader) == Some(graphon_render::SgKind::Particle) {
                graph_reqs.push((asset.shader, asset.sg_params.clone()));
            }
        }
        for (_, o) in self.ordered_render_sources(&draw_order).filter(|(_, o)| {
            o.enabled && self.simulation_rendering_enabled(o.id) && self.visible_in_editor(o.id)
        }) {
            // Материал-ассет (43): шейдер/параметры ассета вместо inline,
            // оверрайды объекта поверх; uid — корень цепочки (как у .gsm).
            let object_asset = (o.instance.material_asset != 0)
                .then(|| self.resolve_material_asset(o.instance.material_asset))
                .flatten();
            let (uid, params, transparent) = match &object_asset {
                Some(a) => {
                    let mut overrides = a.sg_params.clone();
                    for (k, v) in &o.instance.sg_params {
                        overrides.insert(k.clone(), v.clone());
                    }
                    (a.shader, overrides, a.transparent)
                }
                None => (
                    o.instance.material.shader,
                    o.instance.sg_params.clone(),
                    o.instance.transparent,
                ),
            };
            if uid != 0
                && self.graph_applies(uid, transparent)
                && object_asset.as_ref().is_none_or(|a| a.base_pass)
            {
                graph_reqs.push((uid, params));
            }
            for sm in o.instance.surface_mats.values() {
                let sm_asset = (sm.material_asset != 0)
                    .then(|| self.resolve_material_asset(sm.material_asset))
                    .flatten();
                let (suid, sparams, stransparent) = match &sm_asset {
                    Some(a) => {
                        let mut overrides = a.sg_params.clone();
                        for (k, v) in &sm.sg_params {
                            overrides.insert(k.clone(), v.clone());
                        }
                        (a.shader, overrides, a.transparent)
                    }
                    None => {
                        let transparent = sm.transparent;
                        (sm.material.shader, sm.sg_params.clone(), transparent)
                    }
                };
                if suid != 0
                    && self.graph_applies(suid, stransparent)
                    && sm_asset.as_ref().is_none_or(|a| a.base_pass)
                {
                    graph_reqs.push((suid, sparams));
                }
            }
            // Хосты расселения (Э7): вариант каждого типа слоя — в кадр
            // (материал-ассет главнее inline; оверрайдов у слоя нет).
            // Материал хоста отдельной записи не даёт: объект выше уже
            // добавил свой uid с теми же параметрами.
            for h in o.scatter.iter() {
                for t in &h.types {
                    for v in &t.variants {
                        let asset = (v.material_asset != 0)
                            .then(|| self.resolve_material_asset(v.material_asset))
                            .flatten();
                        let (suid, sparams, stransparent) = match &asset {
                            Some(a) => (a.shader, a.sg_params.clone(), a.transparent),
                            None => match &v.material {
                                Some(m) => (m.shader, Default::default(), false),
                                None => (0, Default::default(), false),
                            },
                        };
                        if suid != 0
                            && self.graph_applies(suid, stransparent)
                            && asset.as_ref().is_none_or(|a| a.base_pass)
                        {
                            graph_reqs.push((suid, sparams));
                        }
                    }
                }
            }
        }
        let mut surface_entries = self.sg_frame_entries(graph_reqs.into_iter());
        // A shared graph may have many .gdm parameter sets. Keep the baked
        // graph identity and page key on each projector, not just its graph UID.
        let mut decal_keys = HashMap::new();
        let mut decal_requests = HashMap::new();
        for d in self.decals.iter().filter(|d| self.visible_in_editor(d.id)) {
            let material = d.material.as_ref().and_then(|r| {
                let key = super::graphs::graph_rel_key(&crate::scene::asset_key(&self.assets, r));
                self.decal_material_paths
                    .iter()
                    .find(|(_, p)| **p == key)
                    .and_then(|(uid, _)| self.decal_materials.get(uid))
                    .or_else(|| self.decal_materials.get(&r.uid))
            });
            let uid = material.map_or(d.snapshot.shader, |m| {
                m.shader
                    .as_ref()
                    .and_then(|r| {
                        let key = crate::scene::asset_key(&self.assets, r);
                        self.shader_uid_of(&key)
                    })
                    .unwrap_or(0)
            });
            let Some(graph) = self
                .shader_graphs
                .get(&uid)
                .filter(|g| g.kind == graphon_render::SgKind::Decal)
            else {
                continue;
            };
            let overrides = material.map(|m| m.overrides_for(graph)).unwrap_or_default();
            let request = (uid, sg_overrides_hash(&overrides));
            let keys = *decal_requests.entry(request).or_insert_with(|| {
                let mut entries = self.sg_frame_entries(std::iter::once((uid, overrides)));
                let Some(entry) = entries.pop() else {
                    return (0, 0, 0);
                };
                let keys = (entry.uid, entry.identity_hash, entry.params_key);
                surface_entries.push(entry);
                keys
            });
            decal_keys.insert(d.id, keys);
        }
        let volume_entries = self.sg_frame_entries(
            self.fog_volume_nodes
                .iter()
                .filter(|v| {
                    self.local_fog_enabled
                        && v.uses_graph()
                        && v.shader != 0
                        && self.visible_in_editor(v.id)
                        && self
                            .shader_graphs
                            .get(&v.shader)
                            .is_some_and(|g| g.kind == graphon_render::SgKind::Volume)
                })
                .map(|v| (v.shader, BTreeMap::new())),
        );
        let active_volumes = self.active_post_volumes(position);
        let (post, mut local_post) = self.resolve_spatial_post_frame(&active_volumes);
        let mut post_entries = self.post_frame_entries(rendered_camera);
        self.append_volume_post_graphs(&active_volumes, &mut post_entries, &mut local_post);
        let mut sky_source = self.sky_source();
        let mut daylight = self.resolved_daylight();
        let mut fog = self.fog.clone();
        self.weather_extract(&mut sky_source, &mut daylight, &mut fog);
        // Стек compute-графов (SG15): страницы — сразу за пост-цепочкой.
        let compute_entries = self.sg_frame_entries(self.compute_graph_uids.iter().map(|uid| {
            (
                *uid,
                self.compute_sg_params.get(uid).cloned().unwrap_or_default(),
            )
        }));
        // Функции кадра (SG19): тела .gsf — резолвер кодогена вариантов.
        let fn_entries = self.fn_frame_entries();

        // Резолв шейдера снапшота (SG3/SG8/SG11b): класс — по прозрачности
        // снапшота, тёплые ключи страницы/статиков. Один и тот же для
        // объекта и поверхностей (41c).
        let resolve_shader = |owner: u64, material: &mut graphon_render::snapshot::MaterialSnapshot,
                              sg_params: &BTreeMap<String, SgParamValue>,
                              transparent: bool| {
            material.planar_plane_id = self.planar_binding_for(owner, material.material_asset);
            if !material.base_pass {
                // Материал полностью задан pass-list'ом: базовый gbuffer/
                // glass-проход не рисуется (depth/цвет дают проходы).
                material.shader = 0;
                material.sg_params_key = 0;
                material.sg_statics_key = 0;
                return;
            }
            let root_uid = material.shader;
            // Шейдер назначен (uid/сентинел загрузки), но не резолвится —
            // файл потерян или код не собрался: дефолтный PBR с розовым
            // альбедо (потеря видна в кадре), а не тихий PBR с факторами
            // материала.
            if material.shader != 0 && self.shader_kind_of(root_uid).is_none() {
                *material = graphon_render::snapshot::MaterialSnapshot::missing_asset();
                return;
            }
            material.shader = if root_uid != 0 && self.graph_applies(root_uid, transparent) {
                root_uid
            } else {
                0
            };
            if material.shader != 0 {
                let oh = sg_overrides_hash(sg_params);
                if let Some((k, _, sk, _)) =
                    self.sg_param_cache.borrow().get(&(material.shader, oh))
                {
                    material.sg_params_key = *k;
                    material.sg_statics_key = *sk;
                }
            }
        };

        // Снапшоты инстансов (41c): объект с оверрайдами поверхностей даёт
        // снапшот на секцию, каждый со своим материалом (без оверрайда —
        // материал объекта). Тени — per-section: секция кастует свой
        // диапазон (пер-section тени листвы).
        // Видимость (этап 24c): выключенные не попадают в кадр вовсе.
        // Окклюзия (Hi-Z): флаги readback'а едут в снапшот целиком —
        // отсев делает рендер (бакетирование / cs_cull), НЕ extract:
        // инстанс обязан оставаться в снапшоте, иначе флаг его перестаёт
        // обновлять и фильтр дребезжит (объект мигает раз в лаг readback).
        // skin_bases параллелен исходному instances — индекс i честный до
        // фильтра.
        // Активные пробы кадра (этап Г): видимые ноды, по убыванию важности —
        // тот же список, что уйдёт в RenderSnapshot (поле ниже); нужен
        // заранее для резолва якорей Simple-объектов (id ноды → слот).
        let active_probes: Vec<(u64, graphon_render::snapshot::ReflectionProbeSnapshot)> =
            if self.reflection_probes_enabled {
                let mut v: Vec<_> = self
                    .reflection_probe_nodes
                    .iter()
                    .filter(|v| self.visible_in_editor(v.id))
                    .map(|v| {
                        let mut snap = v.snapshot();
                        if v.mode != ProbeMode::Realtime {
                            snap.baked = self.reflection_probe_baked.get(&v.id).cloned();
                        }
                        (v.id, snap)
                    })
                    .collect();
                v.sort_by_key(|(_, p)| std::cmp::Reverse(p.importance));
                v
            } else {
                Vec::new()
            };
        let mut camera_visibility: Vec<u8> = Vec::new();
        let scatter_models = self.parallel_scatter_models(extract_threads);
        let snapshot_start = std::time::Instant::now();
        let mut instance_snaps =
            std::mem::take(&mut self.scatter_model_cache.borrow_mut().snapshots);
        instance_snaps.begin(self.mesh_blend_enabled);
        let scatter_view_proj = proj * view;
        let scatter_camera_culling = RuntimeKey::ScatterCull.enabled();
        let render_models = self.play_render_models();
        let mut render_cache = self.play_render_cache.borrow_mut();
        render_cache.skin_lods.begin_frame(reset_history);
        if render_cache.serial != self.play_render_serial {
            render_cache.previous = std::mem::take(&mut render_cache.current);
            render_cache.serial = self.play_render_serial;
        }
        // Значения кастомных параметров (42c поверхностного набора, 42d
        // материального) по снапшотам: дефолты layout'а + оверрайды
        // (surface_params / значения .gmat + material_params). Упаковка —
        // по типу слова (зеркало шейдера).
        let custom_frame = self.custom_params_frame();
        let mut surface_values: Vec<u32> = Vec::new();
        let mut material_values: Vec<u32> = Vec::new();
        let billboard_up = view.inverse().y_axis.truncate();
        let packed_sections = self.packed_prefab_sections();
        for (i, o) in self.ordered_render_sources(&draw_order).filter(|(_, o)| {
            o.enabled
                && self.simulation_rendering_enabled(o.id)
                && self.visible_in_editor(o.id)
                && !o.nav_source
        }) {
            // Материал-ассет (43): задан — поверхность объекта полностью
            // определяется ассетом (PBR/текстура/шейдер/параметры); оверрайды
            // объекта (SG9/42d) мержатся поверх. Нет — inline-материал.
            let object_asset = (o.instance.material_asset != 0)
                .then(|| self.resolve_material_asset(o.instance.material_asset))
                .flatten();
            let (mut object_material, object_sg, object_mat_params, object_transparent) =
                match &object_asset {
                    Some(a) => {
                        let mut sg = a.sg_params.clone();
                        for (k, v) in &o.instance.sg_params {
                            sg.insert(k.clone(), v.clone());
                        }
                        let mut mp = a.material_params.clone();
                        for (k, v) in &o.instance.material_params {
                            mp.insert(k.clone(), *v);
                        }
                        (a.snapshot(), sg, mp, a.transparent)
                    }
                    // Потерянный ассет (uid ≠ 0, резолва нет): маджента
                    // вместо тихого отката на inline-факторы — потерю видно.
                    None if o.instance.material_asset != 0 => (
                        graphon_render::snapshot::MaterialSnapshot::missing_asset(),
                        Default::default(),
                        Default::default(),
                        o.instance.transparent,
                    ),
                    None => (
                        o.instance.material,
                        o.instance.sg_params.clone(),
                        o.instance.material_params.clone(),
                        o.instance.transparent,
                    ),
                };
            resolve_shader(o.id, &mut object_material, &object_sg, object_transparent);
            // A scene-owned carrier supplies the frozen basis and fallback material,
            // never a base draw (or an index into skin/motion arrays).
            if i < self.instances.len() {
                let surface_count = self.meshes.asset(o.instance.mesh).surface_count();
                // Оверрайды поверхностей главенствуют при любом числе секций —
                // у одно-секционного меша правка «Материала» инспектора
                // материализует оверрайд, и секция обязана его прочитать.
                let sectioned = !o.instance.surface_mats.is_empty();
                // Код reflection-пробы объекта (этап Г): 0 Blend / 1 Off /
                // 2+слот Simple (якорь вне активного списка — Blend).
                let refl_probe = match o.instance.reflection_probes {
                    crate::world::ReflectionProbeUsage::Blend => 0u8,
                    crate::world::ReflectionProbeUsage::Off => 1u8,
                    crate::world::ReflectionProbeUsage::Simple => active_probes
                        .iter()
                        .position(|(id, _)| *id == o.instance.reflection_probe_anchor)
                        .map_or(0u8, |slot| (slot + 2) as u8),
                };
                let render_model = render_models.get(&o.id).copied();
                let model = render_model.unwrap_or(o.instance.transform);
                let prev_model = if render_model.is_some() {
                    render_cache.previous.get(&o.id).copied().unwrap_or(model)
                } else {
                    o.instance.prev_transform
                };
                if render_model.is_some() {
                    render_cache.current.insert(o.id, model);
                }
                let billboard =
                    self.simulation_billboard_snapshot(o, model, position, billboard_up);
                let mut outgoing = None;
                let (mesh, model, prev_model, lod_override, skin_base, morph_weights) =
                    if let Some((mesh, proxy_model, _)) = billboard {
                        // Geometry topology changes at the transition. Do not feed
                        // a source-mesh transform to the quad's velocity path.
                        (mesh, proxy_model, proxy_model, Some(0), 0, &[][..])
                    } else {
                        let pinned = self.simulation_render_quality_override(o);
                        let (mesh, previous) = render_cache.skin_lods.select(
                            &self.meshes,
                            o.id,
                            o.instance.mesh,
                            pinned.or_else(|| (!self.lod_enabled).then_some(0)),
                            self.time_s,
                            |asset| {
                                let center =
                                    model.transform_point3(Vec3::from(asset.bounds_center));
                                let scale = model
                                    .x_axis
                                    .length_squared()
                                    .max(model.y_axis.length_squared())
                                    .max(model.z_axis.length_squared())
                                    .sqrt();
                                let distance = if proj.w_axis.w == 0. {
                                    center.distance(position).max(1e-6)
                                } else {
                                    1. // Orthographic projected size is independent of depth.
                                };
                                asset.bounds_radius
                                    * scale
                                    * proj.y_axis.y.abs()
                                    * 1.05
                                    * self.lod_bias.exp2()
                                    / distance
                            },
                        );
                        outgoing = previous;
                        (
                            mesh,
                            model,
                            prev_model,
                            pinned,
                            skin_bases[i],
                            o.instance.morph_weights.as_slice(),
                        )
                    };
                let mut push = |material,
                                transparent,
                                cast_shadows,
                                section,
                                sectioned,
                                mat_values: &BTreeMap<String, f32>| {
                    let mut emit = |mesh, lod_fade| {
                        instance_snaps.push(InstanceSnapshot {
                            mesh,
                            model,
                            prev_model,
                            material,
                            transparent,
                            cast_shadows,
                            skin_base,
                            section,
                            sectioned,
                            object_id: o.id,
                            lod_override,
                            lod_fade,
                            morph_weights: morph_weights.to_vec(),
                            refl_probe,
                        });
                        camera_visibility.push(u8::MAX);
                        let overrides = o.instance.surface_params.get(&section);
                        for (w, p) in custom_frame.layout.surface.iter().enumerate() {
                            let value = overrides
                                .and_then(|m| m.get(&p.name))
                                .copied()
                                .unwrap_or(custom_frame.surface_defaults[w]);
                            surface_values.push(
                                graphon_render::shader_graph::SgCustomParams::pack_custom_value(
                                    p.kind, value,
                                ),
                            );
                        }
                        for (w, p) in custom_frame.layout.material.iter().enumerate() {
                            let value = mat_values
                                .get(&p.name)
                                .copied()
                                .unwrap_or(custom_frame.material_defaults[w]);
                            material_values.push(
                                graphon_render::shader_graph::SgCustomParams::pack_custom_value(
                                    p.kind, value,
                                ),
                            );
                        }
                    };
                    // Transparent and custom shaders have their own coverage contract.
                    if let Some((previous, coverage)) = outgoing
                        .filter(|_| !transparent && material.shader == 0 && material.base_pass)
                    {
                        emit(mesh, coverage);
                        emit(previous, -coverage);
                    } else {
                        emit(mesh, 0.);
                    }
                };
                if let Some((_, _, proxy_material)) = billboard {
                    // A camera-facing proxy is not a light-facing shadow caster.
                    push(proxy_material, false, false, 0, false, &BTreeMap::new());
                } else if !sectioned {
                    push(
                        object_material,
                        object_transparent,
                        o.instance.cast_shadows,
                        0,
                        false,
                        &object_mat_params,
                    );
                } else {
                    let collapse = packed_sections.contains(&o.id);
                    for si in 0..if collapse { 1 } else { surface_count as u32 } {
                        match o.instance.surface_mats.get(&si) {
                            Some(sm) => {
                                // Материал-ассет поверхности (43): задан — секция
                                // определяется ассетом; оверрайды sm поверх.
                                let sm_asset = (sm.material_asset != 0)
                                    .then(|| self.resolve_material_asset(sm.material_asset))
                                    .flatten();
                                let (mut material, sm_sg, sm_mat_params, transparent) = match &sm_asset
                            {
                                Some(a) => {
                                    let mut sg = a.sg_params.clone();
                                    for (k, v) in &sm.sg_params {
                                        sg.insert(k.clone(), v.clone());
                                    }
                                    let mut mp = a.material_params.clone();
                                    for (k, v) in &sm.material_params {
                                        mp.insert(k.clone(), *v);
                                    }
                                    (a.snapshot(), sg, mp, a.transparent)
                                }
                                // Потерянный ассет: маджента (как у объекта).
                                None if sm.material_asset != 0 => (
                                    graphon_render::snapshot::MaterialSnapshot::missing_asset(),
                                    Default::default(),
                                    Default::default(),
                                    sm.transparent,
                                ),
                                None => (
                                    sm.material,
                                    sm.sg_params.clone(),
                                    sm.material_params.clone(),
                                    sm.transparent,
                                ),
                            };
                                resolve_shader(o.id, &mut material, &sm_sg, transparent);
                                // Все секции кастуют (пер-section тени): каждая
                                // рисует свой диапазон со своими материалами.
                                push(
                                    material,
                                    transparent,
                                    o.instance.cast_shadows,
                                    si,
                                    !collapse,
                                    &sm_mat_params,
                                );
                            }
                            None => {
                                push(
                                    object_material,
                                    object_transparent,
                                    o.instance.cast_shadows,
                                    si,
                                    !collapse,
                                    &object_mat_params,
                                );
                            }
                        }
                    }
                }
            }
            if o.grass.is_none() && o.scatter.is_none() {
                continue;
            }
            let seed_id = self.scatter_seed(i);
            // Расселение травы (Э1): каждая точка поля — инстанс куста
            // (blade) с материалом объекта-поля. Точки в локальном
            // пространстве — мир компонует трансформ объекта (поле ездит
            // вместе с хозяином). Ветер — шейдерный (uv.y), инстанс статичен:
            // prev_model = model. Кастомные параметры — дефолты layout'а
            // (оверрайды поверхностей к кусту не применяются, Э1).
            // object_id — производный от (поле, индекс точки): гистерезис
            // LOD (49c) decorrelated по кустам — большая плантация не
            // переключает уровень всем скопом (Э6).
            if let Some(field) = &o.grass {
                let models = scatter_models.get(&(i, GRASS_MODEL_LAYER));
                let visibility = models
                    .as_ref()
                    .filter(|_| scatter_camera_culling && !RuntimeKey::FoliageGpuCull.enabled())
                    .map(|set| scatter_camera_visibility(set, scatter_view_proj));
                let species = [(
                    graphon_render::mesh::MeshId::BLADE,
                    object_material,
                    object_transparent,
                )];
                let reuse = instance_snaps.reuse_batch(
                    (seed_id, GRASS_MODEL_LAYER),
                    models,
                    &species,
                    o.instance.cast_shadows,
                    field.points.len(),
                );
                for (pi, p) in field.points.iter().enumerate() {
                    if !reuse {
                        let model = models.as_ref().map_or_else(
                            || grass_point_model(o.instance.transform, p, seed_id, pi),
                            |models| models.models[pi],
                        );
                        instance_snaps.push(InstanceSnapshot {
                            mesh: graphon_render::mesh::MeshId::BLADE,
                            model,
                            prev_model: model,
                            material: object_material,
                            transparent: object_transparent,
                            cast_shadows: o.instance.cast_shadows,
                            skin_base: 0,
                            section: 0,
                            sectioned: false,
                            object_id: crate::scene::derived_id(
                                seed_id,
                                models.map_or(pi as u64, |set| set.identity.serials[pi] as u64) + 1,
                            ),
                            lod_override: None,
                            lod_fade: 0.,
                            morph_weights: Vec::new(),
                            refl_probe: 0,
                        });
                    }
                    camera_visibility.push(
                        visibility
                            .as_ref()
                            .map_or(u8::MAX, |visibility| visibility[pi]),
                    );
                    for (w, par) in custom_frame.layout.surface.iter().enumerate() {
                        surface_values.push(
                            graphon_render::shader_graph::SgCustomParams::pack_custom_value(
                                par.kind,
                                custom_frame.surface_defaults[w],
                            ),
                        );
                    }
                    for (w, par) in custom_frame.layout.material.iter().enumerate() {
                        material_values.push(
                            graphon_render::shader_graph::SgCustomParams::pack_custom_value(
                                par.kind,
                                custom_frame.material_defaults[w],
                            ),
                        );
                    }
                }
            }
            // Хост расселения (Э7): точки слоёв — инстансы мешей вариантов
            // типов (мультимеш: точка помнит индекс варианта). Материал
            // варианта: ассет (.gmat) → inline → материал хоста (только
            // встроенная трава; мешный вариант без назначения получает
            // материал источника меша при сборке мира/создании слоя).
            // Снапшоты резолвятся один раз на вариант, инстансы шарят;
            // кастомные параметры — дефолты layout'а (оверрайдов нет, Э7).
            // object_id — производный от (хост, слой, индекс точки): общий
            // id хоста у всех инстансов слоя ломал гистерезис LOD
            // (select_frame_lods ключается по id — поле на разных дистанциях
            // перетирало друг у друга уровень каждый кадр, трава мигала
            // между LOD0/1/2 при движении камеры) и трекинг moved окклюзии
            // (prev_models сравнивал чужие трансформы — все всегда «двигались»).
            if let Some(host) = &o.scatter {
                for (li, layer) in host.layers.iter().enumerate() {
                    let Some(t) = host.types.get(layer.type_index) else {
                        continue;
                    };
                    if t.variants.is_empty() {
                        continue;
                    }
                    // Материал/прозрачность резолвятся один раз на вариант.
                    let variant_assets: Vec<(
                        graphon_render::mesh::MeshId,
                        graphon_render::snapshot::MaterialSnapshot,
                        bool,
                    )> = t
                        .variants
                        .iter()
                        .map(|v| {
                            let asset = (v.material_asset != 0)
                                .then(|| self.resolve_material_asset(v.material_asset))
                                .flatten();
                            let (mut m, transp, sg) = match &asset {
                                Some(a) => (a.snapshot(), a.transparent, a.sg_params.clone()),
                                // Потерянный ассет варианта: маджента.
                                None if v.material_asset != 0 => (
                                    graphon_render::snapshot::MaterialSnapshot::missing_asset(),
                                    false,
                                    Default::default(),
                                ),
                                None => match &v.material {
                                    Some(m) => (m.clone(), false, Default::default()),
                                    None => {
                                        (object_material, object_transparent, object_sg.clone())
                                    }
                                },
                            };
                            resolve_shader(o.id, &mut m, &sg, transp);
                            (v.mesh, m, transp)
                        })
                        .collect();
                    let variant_skin_bases = variant_assets
                        .iter()
                        .map(|(mesh, _, _)| {
                            if self.meshes.skin_of(*mesh).is_some() {
                                graphon_render::anim::SKIN_UNBOUND
                            } else {
                                0
                            }
                        })
                        .collect::<Vec<_>>();
                    let models = scatter_models.get(&(i, li));
                    let visibility = models
                        .as_ref()
                        .filter(|_| scatter_camera_culling && !RuntimeKey::FoliageGpuCull.enabled())
                        .map(|set| scatter_camera_visibility(set, scatter_view_proj));
                    let reuse = instance_snaps.reuse_batch(
                        (seed_id, li),
                        models,
                        &variant_assets,
                        o.instance.cast_shadows,
                        layer.points.len(),
                    );
                    for (pi, p) in layer.points.iter().enumerate() {
                        if !reuse {
                            // Вариант из точки; битый индекс — первый вариант
                            // (легаси-точки с 0 и порча данных не гасят слой).
                            let len = variant_assets.len();
                            let raw = p.variant as usize;
                            let vi = if raw < len { raw } else { 0 };
                            let (mesh, type_material, type_transparent) = &variant_assets[vi];
                            let model = models.as_ref().map_or_else(
                                || scatter_point_model(o.instance.transform, p, t, seed_id, li, pi),
                                |models| models.models[pi],
                            );
                            instance_snaps.push(InstanceSnapshot {
                                mesh: *mesh,
                                model,
                                prev_model: model,
                                material: type_material.clone(),
                                transparent: *type_transparent,
                                cast_shadows: o.instance.cast_shadows,
                                skin_base: variant_skin_bases[vi],
                                section: 0,
                                sectioned: false,
                                // Шаблон ≥ 2⁴⁴ — множества не пересекаются с
                                // кустами Э1 (шаблон = индекс точки).
                                object_id: crate::scene::derived_id(
                                    seed_id,
                                    ((li as u64 + 1) << 44)
                                        ^ (models.map_or(pi as u64, |set| {
                                            set.identity.serials[pi] as u64
                                        }) + 1),
                                ),
                                lod_override: None,
                                lod_fade: 0.,
                                morph_weights: Vec::new(),
                                refl_probe: 0,
                            });
                        }
                        camera_visibility.push(
                            visibility
                                .as_ref()
                                .map_or(u8::MAX, |visibility| visibility[pi]),
                        );
                        for (w, par) in custom_frame.layout.surface.iter().enumerate() {
                            surface_values.push(
                                graphon_render::shader_graph::SgCustomParams::pack_custom_value(
                                    par.kind,
                                    custom_frame.surface_defaults[w],
                                ),
                            );
                        }
                        for (w, par) in custom_frame.layout.material.iter().enumerate() {
                            material_values.push(
                                graphon_render::shader_graph::SgCustomParams::pack_custom_value(
                                    par.kind,
                                    custom_frame.material_defaults[w],
                                ),
                            );
                        }
                    }
                }
            }
        }

        let reflection_planes = self.reflection_plane_snapshots();
        let planar = graphon_render::snapshot::PlanarSnapshot {
                enabled: self.planar_reflections_enabled,
                // Плоскость normal·p = offset: при нормали вверх offset —
                // прежняя высота plane_y (поле мира сохранено, YAML тоже).
                offset: self.planar_plane_y,
                normal: self.planar_plane_normal,
                scale: self.planar_reflection_scale,
                shadows: self.planar_shadows_enabled,
                bounds: None,
            };
        let slots = graphon_render::snapshot::PlanarSlotMap::resolve(planar, &reflection_planes);
        let (instance_snaps, mut snapshot_stats) = instance_snaps.finish();
        let foliage = graphon_render::snapshot::FoliageSnapshot::new(
            &instance_snaps,
            snapshot_stats.tables.clone(),
        )
        .with_instance_changes(
            snapshot_stats.revision,
            std::mem::take(&mut snapshot_stats.instance_changes),
        )
        .with_procedural_scatter(std::sync::Arc::new(
            self.procedural_scatter_snapshot(&draw_order, &slots),
        ));
        {
            let mut cache = self.scatter_model_cache.borrow_mut();
            cache.profile.snapshot_ms = snapshot_start.elapsed().as_secs_f32() * 1000.0;
            cache.profile.snapshot_reused = snapshot_stats.reused;
            cache.profile.snapshot_rebuilt = snapshot_stats.rebuilt;
            cache.profile.snapshot_bytes =
                instance_snaps.capacity() as u64 * std::mem::size_of::<InstanceSnapshot>() as u64;
            cache.snapshots.instances = instance_snaps.clone();
            cache.profile.metadata_bytes = snapshot_stats.tables.cpu_bytes();
            cache.snapshots.tables = snapshot_stats.tables;
            cache.snapshots.previous = snapshot_stats.batches;
            // ScatterSnapshotCache is temporarily taken out of its RefCell
            // during extraction; persist the revision as well as the arrays.
            // Otherwise every frame restarts at revision 1 and the renderer
            // correctly refuses to trust the change journal.
            cache.snapshots.revision = snapshot_stats.revision;
        }
        debug_assert_eq!(camera_visibility.len(), instance_snaps.len());
        // The Forward and Opaque regions contain *base-pass, non-transparent*
        // geometry only. Glass has its own depth/forward stages. Counting glass
        // as Forward or Opaque needlessly starts empty N×LOD indirect passes.
        // Derive all geometry-presence flags together, once per snapshot.
        let mut has_forward = false;
        let mut has_opaque = false;
        let mut has_fade = false;
        for instance in instance_snaps.iter() {
            if !instance.material.base_pass || instance.transparent {
                continue;
            }
            // Both Deferred and Forward opaque mesh-blend receivers require
            // prepass depth and fade_depth_copy; transparent geometry does not.
            // The master switch already zeroes fade_distance before extraction.
            has_fade |= instance.material.fade_distance > 0.0;
            if instance.material.forward {
                has_forward = true;
            } else {
                has_opaque = true;
            }
            if has_forward && has_opaque && has_fade {
                break;
            }
        }
        // GPU-only procedural layers have no per-blade InstanceSnapshots.
        // Their standard mesh/material variants must still enable the same
        // depth, G-Buffer, forward and alpha-depth stages as CPU instances.
        if let Some(scatter) = foliage.procedural_scatter(&instance_snaps) {
            for (_, region, count) in scatter
                .render_memberships()
                .expect("procedural scatter material/membership validation")
            {
                if count > 0 {
                    match region {
                        0 => has_opaque = true,
                        2 => has_forward = true,
                        _ => {}
                    }
                }
            }
            has_fade |= scatter.variants.iter().any(|variant| {
                scatter
                    .templates
                    .get(variant.indices[0] as usize)
                    .is_some_and(|prototype| prototype[82] > 0.0)
            });
        }
        // Многопроходные материалы: pass-графы идут в те же surface_graphs
        // (варианты компилирует отдельный ensure), pass-chain — в снапшот.
        let (material_pipelines, pass_entries) = self.material_pipeline_snapshots(&instance_snaps);
        surface_entries.extend(pass_entries);

        // Legacy froxel и bounded Shader Graph Volume имеют независимый
        // runtime cap. Иначе первые 16 нод сцены могли полностью вытеснить
        // второй путь. SG Volume композитятся premultiplied alpha, поэтому
        // для раздельных/частично перекрывающихся bounds рисуем far -> near.
        let mut fog_volumes: Vec<_> = self
            .fog_volume_nodes
            .iter()
            .filter(|v| self.local_fog_enabled && v.emits_sphere() && self.visible_in_editor(v.id))
            .take(graphon_render::snapshot::MAX_FOG_VOLUMES)
            .map(|v| v.snapshot(&self.textures))
            .collect();
        let mut shader_volumes: Vec<_> = self
            .fog_volume_nodes
            .iter()
            .filter(|v| {
                self.local_fog_enabled
                    && v.uses_graph()
                    && v.shader != 0
                    && self.visible_in_editor(v.id)
            })
            .filter(|v| {
                self.shader_graphs
                    .get(&v.shader)
                    .is_some_and(|g| g.kind == graphon_render::SgKind::Volume)
            })
            .map(|v| {
                let snap = v.snapshot(&self.textures);
                ((snap.center - position).length_squared(), snap)
            })
            .collect();
        shader_volumes.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        fog_volumes.extend(
            shader_volumes
                .into_iter()
                .take(graphon_render::snapshot::MAX_FOG_VOLUMES)
                .map(|(_, v)| v),
        );

        RenderSnapshot {
            time_s: self.time_s,
            reset_history,
            scene_asset_shader_revision: self.sg_graph_revision,
            scene_asset_material_revision: self.material_revision,
            meshes: self.meshes.clone(),
            textures: self.textures.clone(),
            textures_data: self.textures_data.clone(),
            sg_envs: self.sg_envs.borrow().snapshots(),
            camera: CameraSnapshot {
                position,
                view,
                inv_view: view.inverse(),
                proj,
                view_proj: proj * view,
                inv_view_proj: (proj * view).inverse(),
                near,
                far,
            },
            instances: instance_snaps,
            foliage,
            camera_visibility,
            skin_palette,
            skin_skeleton_overrides,
            particles_enabled: self.particles_enabled,
            // Игровой UI (Этап 1, docs/ui.md): испечённый кадр — рантайм
            // под RefCell, extract &self. Пустых документов нет: None —
            // пасс скипает.
            ui: self.ui.borrow_mut().as_mut().map(|rt| rt.bake()),
            // Редакторская видимость: записи скрытых систем отбрасывает
            // vertex shader (симуляция идёт — включение обратно мгновенное).
            particles: {
                let mut frame = self.particle_frame.clone();
                for d in &mut frame.draws {
                    d.visible = self
                        .particles
                        .get(d.system as usize)
                        .is_none_or(|p| self.visible_in_editor(p.id));
                    if let Some(asset) = particle_materials
                        .get(d.system as usize)
                        .and_then(Option::as_ref)
                    {
                        if self.shader_kind_of(asset.shader)
                            == Some(graphon_render::SgKind::Particle)
                        {
                            d.shader = asset.shader;
                            // Пустые слоты .gmat не стирают текстуры ноды;
                            // заданные в ассете — заменяют inline-ссылки.
                            if asset.texture_layer > 0 {
                                d.texture_layer = asset.texture_layer;
                            }
                            if asset.texture_normal_layer > 0 {
                                d.normal_layer = asset.texture_normal_layer;
                            }
                            let oh = sg_overrides_hash(&asset.sg_params);
                            if let Some((k, _, sk, _)) =
                                self.sg_param_cache.borrow().get(&(asset.shader, oh))
                            {
                                d.sg_params_key = *k;
                                d.sg_statics_key = *sk;
                            }
                        }
                    }
                }
                self.rain_particles(&mut frame, position, view);
                frame
            },
            decals: {
                // Кулл + порядок декалей (50d): фрустум по view_proj —
                // плоскости Gribb–Hartmann, те же, что в cs_cull (без
                // нормализации, консервативно); сортировка от дальних к
                // ближним — ближняя декаль смешивается последней на общих
                // пикселях; тайловый пасс сохраняет накопленные каналы.
                let vp = proj * view;
                let cam = position;
                let row = |m: Mat4, i: usize| {
                    glam::vec4(m.x_axis[i], m.y_axis[i], m.z_axis[i], m.w_axis[i])
                };
                let planes = [
                    row(vp, 3) + row(vp, 0),
                    row(vp, 3) - row(vp, 0),
                    row(vp, 3) + row(vp, 1),
                    row(vp, 3) - row(vp, 1),
                    row(vp, 3) + row(vp, 2),
                    row(vp, 3) - row(vp, 2),
                ];
                let mut decals: Vec<graphon_render::snapshot::DecalSnapshot> = self
                    .decals
                    .iter()
                    .filter(|d| self.visible_in_editor(d.id))
                    .filter(|d| {
                        let m = d.snapshot.model;
                        let c = m.w_axis;
                        let r = 0.5
                            * Vec3::new(m.x_axis.length(), m.y_axis.length(), m.z_axis.length())
                                .length();
                        planes.iter().all(|p| p.dot(c) + p.w >= -r)
                    })
                    .map(|d| {
                        let mut snap = d.snapshot.clone();
                        snap.id = d.id;
                        (snap.shader, snap.sg_identity_hash, snap.sg_params_key) =
                            decal_keys.get(&d.id).copied().unwrap_or_default();
                        snap
                    })
                    .collect();
                decals.sort_by(|a, b| {
                    let da = (a.model.w_axis.truncate() - cam).length_squared();
                    let db = (b.model.w_axis.truncate() - cam).length_squared();
                    db.partial_cmp(&da).unwrap_or(std::cmp::Ordering::Equal)
                });
                decals
            },
            sun: Some(daylight.sun),
            celestial: daylight.celestial,
            ambient_sky: daylight.ambient_sky,
            ambient_ground: daylight.ambient_ground,
            lights: self
                .lights
                .iter()
                .filter(|l| self.visible_in_editor(l.id))
                .map(|l| LightSnapshot {
                    id: l.id,
                    position: l.position(),
                    contact: self.shadows.contact.local_light(l.id, l.cast_shadows),
                    // Баланс против солнца 8.0: цвета ×5-8 с радиусами до 8
                    // заливали весь пол цветным светом — тени не читались.
                    // Огни остаются цветными акцентами, не основным светом.
                    // (l.pulse = 1.0 в статике — множитель бит-в-бит равен
                    // прежнему (raw×intensity)×GAIN.)
                    color: (l.color * l.intensity) * (l.pulse * POINT_LIGHT_GAIN),
                    radius: l.radius * POINT_LIGHT_RADIUS_GAIN,
                    // Ось прожектора в мире (39): локальные yaw/pitch
                    // наследуют поворот родителя.
                    spot: l.spot.map(|s| SpotSnapshot {
                        dir: l.transform.transform_vector3(s.dir()).normalize_or_zero(),
                        angle_deg: s.angle_deg,
                        softness: s.softness,
                    }),
                    cast_shadows: l.cast_shadows,
                })
                .collect(),
            debug_view: self.debug_view,
            has_forward,
            has_opaque,
            has_fade,
            forward_mask_debug: self.forward_mask_debug,
            shadow_debug: self.shadow_debug,
            shadow_debug_level: self.shadow_debug_level,
            debug_shadow_range: self.debug_shadow_range,
            normals_mode: self.normals_mode,
            shadows_enabled: self.shadows_enabled,
            lod_enabled: self.lod_enabled,
            lod_bias: self.lod_bias,
            taa_enabled: self.taa_enabled,
            fog_enabled: self.fog_enabled,
            local_fog_enabled: self.local_fog_enabled,
            ssr_enabled: self.ssr_enabled,
            ssr_temporal_enabled: self.ssr_temporal_enabled,
            ssr_roughness_threshold: self.ssr_roughness_threshold,
            ssr_ray_distance: RuntimeKey::SsrRayDistance.number().expect("SSR ray distance"),
            // Ноды иерархии, видимые + по важности (Unity Importance;
            // при переполнении бюджета MAX_REFLECTION_PROBES рендер режет
            // хвост). Список посчитан выше — его же читает резолв якорей.
            reflection_probes: active_probes.iter().map(|(_, snap)| snap.clone()).collect(),
            reflection_probes_enabled: self.reflection_probes_enabled,
            env_spec_enabled: self.env_spec_enabled,
            reflection_planes,
            planar,
            cas_enabled: self.cas_enabled,
            shadow_taa_enabled: self.shadow_taa_enabled,
            shadows: self.shadows.validated(),
            ssao: self.ssao,
            sao: self.sao,
            occlusion: self.occlusion,
            occlusion_flags: self.occlusion_flags.clone(),
            // Webray-непрямое подавляет вклад SSRTGI (frame.post.z = 0),
            // сами стадии gi_trace/gi_apply идут: вторая — ещё и проход
            // сцены в gi_applied, её пропуск ломал туман (тёмный «мрак»).
            // Объём проб идёт через те же стадии, что SSRTGI (gi_trace
            // пишет иррадианс, gi_apply добавляет его к свету) — gi_enabled
            // общий; ветку выбирает флаг probe_gi (frame gi_accum.z).
            gi_enabled: matches!(
                self.gi_mode,
                GiMode::Ssrtgi | GiMode::SsrtgiYcocg | GiMode::DirectionalSh | GiMode::ProbeVolume
            ),
            indirect_enabled: self.gi_mode == GiMode::Webray,
            // Все запечённые кирпичи всех вольюмов (этап 3: базовая сетка +
            // вставки — каждый кирпич запись таблицы; рендер конкатенирует
            // SH в атлас и блендит перекрытия — shaders/probes.wgsl).
            probe_volumes: self
                .probe_volumes
                .iter()
                .flat_map(|v| v.bricks.iter().cloned())
                .collect(),
            probe_gi: self.gi_mode == GiMode::ProbeVolume,
            glass_enabled: self.glass_enabled,
            transparency_mode: self.transparency_mode,
            glass_depth_enabled: self.glass_depth_enabled,
            z_prepass_enabled: self.z_prepass_enabled,
            pt_temporal_enabled: self.pt_temporal_enabled,
            pt_denoise_enabled: self.pt_denoise_enabled,
            pt_accum_enabled: self.pt_accum_enabled,
            gi_accum_enabled: self.gi_accum_enabled,
            ssrtgi_ycocg_enabled: self.gi_mode == GiMode::SsrtgiYcocg,
            directional_gi_enabled: self.gi_mode == GiMode::DirectionalSh,
            directional_gi: self.directional_gi.sanitized(),
            ssrtgi: self.ssrtgi.sanitized(),
            ray_backend: self.ray_backend,
            pt_reset_gi_switch: self.pt_reset_gi_switch,
            pt_reset_lights: self.pt_reset_lights,
            pt_reset_camera: self.pt_reset_camera,
            taa_history_alpha: self.taa_history_alpha,
            render_scale: self.render_scale,
            pt_temporal_max_frames: self.pt_temporal_max_frames,
            pt_outlier_sigmas: self.pt_outlier_sigmas,
            sky_source,
            sky_env_intensity: if self.sky_mode() == super::SkyMode::Atmosphere {
                1.0
            } else {
                self.sky_env_intensity
            },
            // Редактор (этап 3): версия сцены — в ключ сброса PT/GI,
            // выделение подставляет App (живёт в EditorUi). Серийник —
            // в сброс TAA/CSM при замене мира: last_view_source умирает
            // вместе с миром и загрузку сцены не видит.
            scene_version: self.scene_version,
            scene_serial: self.scene_serial,
            capture_frame_execution: false,
            selected: Vec::new(),
            // Сетка редактора (24a) — инжектирует App, extract всегда None.
            editor_grid: None,
            // Вспышка поверхности — тоже инжекция App (живёт в EditorSession).
            surface_flash: None,
            exposure: self.exposure,
            post,
            // Legacy froxel (до 16) + Shader Graph Volume (до 16,
            // far->near). Потребители фильтруют по shader == 0 / != 0.
            fog_volumes,
            fog_media: self
                .fog_volume_nodes
                .iter()
                .filter(|v| self.visible_in_editor(v.id))
                .filter_map(FogVolumeNode::medium_snapshot)
                .collect(),
            fog,
            cloud_thickness_map: self.cloud_thickness_snapshot(),
            fog_noise: self.fog_noise.as_ref().map(|n| {
                graphon_render::snapshot::FogNoiseSnapshot {
                    key: n.key,
                    width: n.width,
                    height: n.height,
                    gray8: n.gray8.clone(),
                }
            }),
            // Шейдер-графы кадра (SG2/SG8): записи со страницами параметров.
            surface_graphs: surface_entries,
            volume_graphs: volume_entries,
            // Пост-цепочка (SG4): страницы тоже запечены — пост-графам
            // текстуры и параметры тоже доступны.
            lut3d_asset: self.scene_lut.table.clone(),
            lens_dirt_mask: self.scene_dirt.mask.clone(),
            post_graphs: post_entries,
            local_post,
            compute_graphs: compute_entries,
            fn_graphs: fn_entries,
            material_pipelines,
            // Универсальный пасс (SG21c): свободный граф-замена deferred
            // light (GRAPHON_SG_PASS=light; позже — сцена).
            free_light: self.free_light.clone(),
            free_compute: self.free_compute.clone(),
            // Кастомные параметры кадра (42a/42b): layout + дефолты обоих
            // наборов — буферы блоков и смещения нод кодогена; 42c —
            // значения поверхностей, 42d — материальных по снапшотам.
            custom_params: graphon_render::snapshot::SgCustomParamsFrame {
                surface_values,
                material_values,
                ..custom_frame
            },
        }
    }

    /// Все большие grass/scatter чанки кадра выполняются в одном scope,
    /// а не порождают потоки заново на каждое поле или слой. Постоянный
    /// кэш хранит модели и пространственные чанки между кадрами.
    pub fn foliage_extract_profile(&self) -> FoliageExtractProfile {
        self.scatter_model_cache.borrow().profile
    }
    fn parallel_scatter_models(
        &self,
        workers: usize,
    ) -> std::collections::HashMap<(usize, usize), Arc<ScatterModelSet>> {
        let cache_start = std::time::Instant::now();
        let mut output = std::collections::HashMap::new();
        let mut pending = Vec::new();
        let mut used = std::collections::HashSet::new();
        let mut cache = self.scatter_model_cache.borrow_mut();
        for (object_index, object) in self.scatter_sources().filter(|(_, object)| {
            object.enabled
                && self.simulation_rendering_enabled(object.id)
                && self.visible_in_editor(object.id)
                && !object.nav_source
        }) {
            if let Some(field) = &object.grass {
                used.insert((object.id, GRASS_MODEL_LAYER));
                let input_key = scatter_input_key(
                    self.scatter_seed(object_index),
                    GRASS_MODEL_LAYER,
                    object.instance.transform,
                    &field.points,
                    None,
                    &self.meshes,
                );
                if let Some(entry) = cache
                    .entries
                    .get(&(object.id, GRASS_MODEL_LAYER))
                    .filter(|entry| entry.input_key == input_key)
                {
                    output.insert((object_index, GRASS_MODEL_LAYER), entry.set.clone());
                } else {
                    pending.push((object_index, GRASS_MODEL_LAYER, input_key));
                }
            }
            if let Some(host) = &object.scatter {
                for (layer_index, layer) in host.layers.iter().enumerate() {
                    let Some(kind) = host.types.get(layer.type_index) else {
                        continue;
                    };
                    if kind.variants.is_empty() {
                        continue;
                    }
                    used.insert((object.id, layer_index));
                    let input_key = scatter_input_key(
                        self.scatter_seed(object_index),
                        layer_index,
                        object.instance.transform,
                        &layer.points,
                        Some(kind),
                        &self.meshes,
                    );
                    if let Some(entry) = cache
                        .entries
                        .get(&(object.id, layer_index))
                        .filter(|entry| entry.input_key == input_key)
                    {
                        output.insert((object_index, layer_index), entry.set.clone());
                    } else {
                        pending.push((object_index, layer_index, input_key));
                    }
                }
            }
        }

        let hierarchy_start = std::time::Instant::now();
        let cache_hits = output.len();
        let cache_misses = pending.len();
        let mut identities = HashMap::new();
        for &(object_index, layer_index, _) in &pending {
            let object = self
                .scatter_carrier(object_index)
                .expect("pending scatter source");
            let points = if layer_index == GRASS_MODEL_LAYER {
                &object.grass.as_ref().expect("pending grass").points
            } else {
                &object
                    .scatter
                    .as_ref()
                    .expect("pending scatter host")
                    .layers[layer_index]
                    .points
            };
            let old = cache
                .entries
                .get(&(object.id, layer_index))
                .map(|entry| &entry.set.identity);
            identities.insert(
                (object_index, layer_index),
                ScatterPointIdentity::build(points, old),
            );
        }
        let mut computed: HashMap<(usize, usize), Vec<Mat4>> = HashMap::new();
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for &(object_index, layer_index, _) in &pending {
                let object = self
                    .scatter_carrier(object_index)
                    .expect("pending scatter source");
                let transform = object.instance.transform;
                let object_id = self.scatter_seed(object_index);
                let identity = &identities[&(object_index, layer_index)];
                let (total, is_grass) = if layer_index == GRASS_MODEL_LAYER {
                    (
                        object.grass.as_ref().map_or(0, |field| field.points.len()),
                        true,
                    )
                } else {
                    let host = object.scatter.as_ref().expect("pending scatter host");
                    (host.layers[layer_index].points.len(), false)
                };
                if workers <= 1 || total < 2048 {
                    continue;
                }
                let chunk = total.div_ceil(workers).max(1);
                for chunk_index in 0..total.div_ceil(chunk) {
                    let start = chunk_index * chunk;
                    let end = (start + chunk).min(total);
                    handles.push(scope.spawn(move || {
                        let mut models = Vec::with_capacity(end - start);
                        if is_grass {
                            let field = &object.grass.as_ref().expect("pending grass").points;
                            for (index, point) in field[start..end].iter().enumerate() {
                                models.push(grass_point_model(
                                    transform,
                                    point,
                                    object_id,
                                    identity.serials[start + index] as usize,
                                ));
                            }
                        } else {
                            let host = object.scatter.as_ref().expect("pending scatter host");
                            let layer = &host.layers[layer_index];
                            let kind = &host.types[layer.type_index];
                            for (index, point) in layer.points[start..end].iter().enumerate() {
                                models.push(scatter_point_model(
                                    transform,
                                    point,
                                    kind,
                                    object_id,
                                    layer_index,
                                    identity.serials[start + index] as usize,
                                ));
                            }
                        }
                        (object_index, layer_index, start, total, models)
                    }));
                }
            }
            for handle in handles {
                let (object_index, layer_index, start, total, models) =
                    handle.join().expect("extract worker");
                let slots = computed
                    .entry((object_index, layer_index))
                    .or_insert_with(|| vec![Mat4::IDENTITY; total]);
                slots[start..start + models.len()].clone_from_slice(&models);
            }
        });

        for (object_index, layer_index, input_key) in pending {
            let object = self
                .scatter_carrier(object_index)
                .expect("pending scatter source");
            let seed_id = self.scatter_seed(object_index);
            let identity = identities
                .remove(&(object_index, layer_index))
                .expect("scatter identity");
            let models = computed
                .remove(&(object_index, layer_index))
                .unwrap_or_else(|| {
                    if layer_index == GRASS_MODEL_LAYER {
                        let field = object.grass.as_ref().expect("pending grass");
                        field
                            .points
                            .iter()
                            .enumerate()
                            .map(|(index, point)| {
                                grass_point_model(
                                    object.instance.transform,
                                    point,
                                    seed_id,
                                    identity.serials[index] as usize,
                                )
                            })
                            .collect()
                    } else {
                        let host = object.scatter.as_ref().expect("pending scatter host");
                        let layer = &host.layers[layer_index];
                        let kind = &host.types[layer.type_index];
                        layer
                            .points
                            .iter()
                            .enumerate()
                            .map(|(index, point)| {
                                scatter_point_model(
                                    object.instance.transform,
                                    point,
                                    kind,
                                    seed_id,
                                    layer_index,
                                    identity.serials[index] as usize,
                                )
                            })
                            .collect()
                    }
                });
            let previous = cache
                .entries
                .get(&(object.id, layer_index))
                .map(|entry| entry.set.as_ref());
            let set = Arc::new(if layer_index == GRASS_MODEL_LAYER {
                let field = object.grass.as_ref().expect("pending grass");
                build_scatter_model_set_with_identity(
                    &field.points,
                    models,
                    &self.meshes,
                    |_| graphon_render::mesh::MeshId::BLADE,
                    previous,
                    identity,
                )
            } else {
                let host = object.scatter.as_ref().expect("pending scatter host");
                let layer = &host.layers[layer_index];
                let kind = &host.types[layer.type_index];
                build_scatter_model_set_with_identity(
                    &layer.points,
                    models,
                    &self.meshes,
                    |point| {
                        let raw = point.variant as usize;
                        let variant = if raw < kind.variants.len() { raw } else { 0 };
                        kind.variants[variant].mesh
                    },
                    previous,
                    identity,
                )
            });
            cache.entries.insert(
                (object.id, layer_index),
                ScatterCacheEntry {
                    input_key,
                    set: set.clone(),
                },
            );
            output.insert((object_index, layer_index), set);
        }
        // Удалённые/скрытые хосты не удерживают модели и bounds до пересоздания World.
        cache.entries.retain(|key, _| used.contains(key));
        let hierarchy_build_ms = if cache_misses > 0 {
            hierarchy_start.elapsed().as_secs_f32() * 1000.0
        } else {
            0.0
        };
        let mut profile = FoliageExtractProfile {
            cache_ms: cache_start.elapsed().as_secs_f32() * 1000.0,
            hierarchy_build_ms,
            cache_hits,
            cache_misses,
            ..Default::default()
        };
        for set in output.values() {
            profile.points += set.models.len();
            profile.leaves += set.chunks.len();
            profile.parents += set.parents.len();
            profile.regions += set.regions.len();
            profile.hierarchy_bytes += set.estimated_bytes();
        }
        cache.profile = profile;
        output
    }
}

const GRASS_MODEL_LAYER: usize = usize::MAX;
type ScatterCell = (i32, i32, i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScatterHierarchyConfig {
    leaf_m: u32,
    parent_cells: i32,
    region_cells: i32,
    leaf_budget: usize,
}

impl ScatterHierarchyConfig {
    fn from_env() -> Self {
        let leaf_m = RuntimeKey::FoliageLeafM
            .integer()
            .expect("foliage leaf size");
        let parent_m = RuntimeKey::FoliageParentM
            .integer()
            .expect("foliage parent size")
            .max(leaf_m);
        let parent_cells = parent_m.div_ceil(leaf_m);
        let effective_parent_m = leaf_m * parent_cells;
        let region_m = RuntimeKey::FoliageRegionM
            .integer()
            .expect("foliage region size")
            .max(effective_parent_m);
        Self {
            leaf_m,
            parent_cells: parent_cells as i32,
            region_cells: region_m.div_ceil(effective_parent_m) as i32,
            leaf_budget: RuntimeKey::FoliageLeafBudget
                .integer()
                .expect("foliage leaf budget") as usize,
        }
    }
}

#[derive(Default)]
pub(crate) struct ScatterModelCache {
    entries: HashMap<(u64, usize), ScatterCacheEntry>,
    snapshots: ScatterSnapshotCache,
    profile: FoliageExtractProfile,
}

/// Per-extract counters for the foliage benchmark, without GPU readback.
#[derive(Clone, Copy, Debug, Default)]
pub struct FoliageExtractProfile {
    pub cache_ms: f32,
    pub hierarchy_build_ms: f32,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub points: usize,
    pub leaves: usize,
    pub parents: usize,
    pub regions: usize,
    pub hierarchy_bytes: u64,
    pub snapshot_ms: f32,
    pub snapshot_reused: usize,
    pub snapshot_rebuilt: usize,
    pub snapshot_bytes: u64,
    pub metadata_bytes: u64,
}

type FoliageSpecies = (
    graphon_render::mesh::MeshId,
    graphon_render::snapshot::MaterialSnapshot,
    bool,
);

struct FoliageBatch {
    start: usize,
    len: usize,
    models: Arc<ScatterModelSet>,
    species: Vec<FoliageSpecies>,
    cast_shadows: bool,
    mesh_blend: bool,
}

#[derive(Default)]
struct ScatterSnapshotCache {
    tables: Arc<graphon_render::foliage::FoliageTables>,
    changed: bool,
    instances: graphon_render::snapshot::InstanceSnapshots,
    previous: HashMap<(u64, usize), FoliageBatch>,
    current: HashMap<(u64, usize), FoliageBatch>,
    cursor: usize,
    reused: usize,
    rebuilt: usize,
    mesh_blend: bool,
    instance_changes: Vec<graphon_render::snapshot::InstanceChange>,
    revision: u64,
}

struct FoliageSnapshotStats {
    tables: Arc<graphon_render::foliage::FoliageTables>,
    reused: usize,
    rebuilt: usize,
    batches: HashMap<(u64, usize), FoliageBatch>,
    instance_changes: Vec<graphon_render::snapshot::InstanceChange>,
    revision: u64,
}

fn instance_snapshot_change(
    previous: Option<&InstanceSnapshot>,
    next: &InstanceSnapshot,
    index: usize,
) -> Option<graphon_render::snapshot::InstanceChange> {
    use graphon_render::snapshot::InstanceChange as Change;
    let flags = match previous {
        None => {
            Change::CREATED | Change::MESH | Change::TRANSFORM | Change::MATERIAL | Change::BOUNDS
        }
        Some(old) if old == next => return None,
        Some(old) => {
            let mut bits = 0;
            if old.object_id != next.object_id {
                bits |= Change::CREATED | Change::REMOVED;
            }
            if old.mesh != next.mesh
                || old.section != next.section
                || old.sectioned != next.sectioned
                || old.lod_override != next.lod_override
            {
                bits |= Change::MESH | Change::BOUNDS;
            }
            if old.model != next.model
                || old.prev_model != next.prev_model
                || old.lod_fade != next.lod_fade
                || old.skin_base != next.skin_base
                || old.morph_weights != next.morph_weights
            {
                bits |= Change::TRANSFORM | Change::BOUNDS;
            }
            if old.material != next.material || old.refl_probe != next.refl_probe {
                bits |= Change::MATERIAL;
            }
            if old.transparent != next.transparent || old.cast_shadows != next.cast_shadows {
                bits |= Change::VISIBILITY;
            }
            // Fail closed on new InstanceSnapshot fields: never hide an edit.
            if bits == 0 {
                bits = Change::BOUNDS;
            }
            bits
        }
    };
    Some(Change {
        index,
        object_id: next.object_id,
        flags,
    })
}

impl ScatterSnapshotCache {
    fn begin(&mut self, mesh_blend: bool) {
        self.revision = self.revision.wrapping_add(1).max(1);
        self.cursor = 0;
        self.changed = false;
        self.reused = 0;
        self.rebuilt = 0;
        self.mesh_blend = mesh_blend;
        self.current.clear();
        self.instance_changes.clear();
        // Full reconstruction is retained as a profiling / regression reference.
        if !RuntimeKey::FoliageSnapshot.enabled() {
            self.previous.clear();
            self.changed = true;
            self.instances = Default::default();
        }
    }

    fn push(&mut self, mut value: InstanceSnapshot) {
        if !self.mesh_blend {
            value.material.fade_distance = 0.0;
        }
        if let Some(change) =
            instance_snapshot_change(self.instances.get(self.cursor), &value, self.cursor)
        {
            self.instance_changes.push(change);
            if self.cursor == self.instances.len() {
                self.instances.push(value);
            } else {
                self.instances[self.cursor] = value;
            }
        }
        self.cursor += 1;
    }

    fn reuse_batch(
        &mut self,
        key: (u64, usize),
        models: Option<&Arc<ScatterModelSet>>,
        species: &[FoliageSpecies],
        cast_shadows: bool,
        count: usize,
    ) -> bool {
        let Some(models) = models else {
            self.changed = true;
            self.rebuilt += count;
            return false;
        };
        if let Some(old) = self.previous.remove(&key) {
            if old.start == self.cursor
                && old.len == count
                && Arc::ptr_eq(&old.models, models)
                && old.species == species
                && old.cast_shadows == cast_shadows
                && old.mesh_blend == self.mesh_blend
                && self.cursor + count <= self.instances.len()
            {
                self.cursor += count;
                self.reused += count;
                self.current.insert(key, old);
                return true;
            }
        }
        self.changed = true;
        self.current.insert(
            key,
            FoliageBatch {
                start: self.cursor,
                len: count,
                models: Arc::clone(models),
                species: species.to_vec(),
                cast_shadows,
                mesh_blend: self.mesh_blend,
            },
        );
        self.rebuilt += count;
        false
    }

    fn finish(
        mut self,
    ) -> (
        graphon_render::snapshot::InstanceSnapshots,
        FoliageSnapshotStats,
    ) {
        if self.changed || !self.previous.is_empty() {
            self.tables = Arc::new(build_foliage_tables(&self.current, &self.instances));
        }
        if self.instances.len() > self.cursor {
            self.instance_changes
                .extend(self.instances.iter().enumerate().skip(self.cursor).map(
                    |(index, instance)| graphon_render::snapshot::InstanceChange {
                        index,
                        object_id: instance.object_id,
                        flags: graphon_render::snapshot::InstanceChange::REMOVED,
                    },
                ));
            self.instances.truncate(self.cursor);
        }
        (
            self.instances,
            FoliageSnapshotStats {
                tables: self.tables,
                reused: self.reused,
                rebuilt: self.rebuilt,
                batches: self.current,
                instance_changes: self.instance_changes,
                revision: self.revision,
            },
        )
    }
}

fn build_foliage_tables(
    batches: &HashMap<(u64, usize), FoliageBatch>,
    instances: &[InstanceSnapshot],
) -> graphon_render::foliage::FoliageTables {
    use graphon_render::foliage::{FoliageCluster, FoliageInstance, FoliageRegion, FoliageTables};
    fn words(v: u64) -> [u32; 2] {
        [v as u32, (v >> 32) as u32]
    }
    fn pair(a: u64, b: u64) -> [u32; 4] {
        let [a0, a1] = words(a);
        let [b0, b1] = words(b);
        [a0, a1, b0, b1]
    }
    fn index(n: usize) -> u32 {
        u32::try_from(n).expect("foliage index exceeds u32")
    }
    fn cluster(
        b: &ScatterBounds,
        cell: ScatterCell,
        page: u32,
        owner: [u32; 4],
        start: usize,
        end: usize,
        instance_radius: f32,
        owner_index: u32,
    ) -> FoliageCluster {
        FoliageCluster {
            sphere: b.center.extend(b.radius).to_array(),
            aabb_min: b.min.extend(instance_radius).to_array(),
            aabb_max: b.max.extend(0.0).to_array(),
            cell_page: [cell.0, cell.1, cell.2, page as i32],
            owner_layer: owner,
            children: [index(start), index(end - start), owner_index, 0],
        }
    }
    let mut sorted: Vec<_> = batches.iter().collect();
    sorted.sort_unstable_by_key(|(key, _)| **key);
    let mut tables = FoliageTables::default();
    tables
        .instances
        .reserve(sorted.iter().map(|(_, b)| b.len).sum());
    for (&(owner, layer), batch) in sorted {
        if batch.len == 0 || batch.species.is_empty() {
            continue;
        }
        let owner = pair(owner, layer as u64);
        let species_base = tables.species.len();
        let variant = |i| {
            let v = batch.models.identity.variant(i);
            if v < batch.species.len() {
                v
            } else {
                0
            }
        };
        let mut representatives = vec![u32::MAX; batch.species.len()];
        for i in 0..batch.len {
            let slot = &mut representatives[variant(i)];
            if *slot == u32::MAX {
                *slot = index(batch.start + i);
            }
        }
        for (&(mesh, ref material, transparent), representative) in
            batch.species.iter().zip(representatives)
        {
            tables
                .species
                .push(graphon_render::foliage::FoliageSpecies {
                    mesh_flags_slot: [
                        mesh.0,
                        u32::from(transparent) | (u32::from(batch.cast_shadows) << 1),
                        representative,
                        0,
                    ],
                    material_shader: pair(material.material_asset, material.shader),
                    params_statics: pair(material.sg_params_key, material.sg_statics_key),
                });
        }
        for region in &batch.models.regions {
            let region_index = index(tables.regions.len());
            let parent_start = tables.parents.len();
            for parent in &region.children {
                let parent_index = index(tables.parents.len());
                let leaf_start = tables.leaves.len();
                for leaf in &parent.children {
                    let instance_start = tables.instances.len();
                    for &serial in &leaf.indices {
                        let i = batch.models.identity.index(serial);
                        let slot = batch.start + i;
                        tables.instances.push(FoliageInstance {
                            object_slot: index(slot),
                            species: index(species_base + variant(i)),
                            stable_id: words(instances[slot].object_id),
                        });
                    }
                    // Mean bound radius approximates the leaf's geometric
                    // screen-space error independently of its spatial extent.
                    // Per-instance projected bounds remain authoritative near
                    // the camera and for unusually large members.
                    let mean_radius = leaf
                        .indices
                        .iter()
                        .map(|&serial| {
                            let radius =
                                batch.models.point_bounds[batch.models.identity.index(serial)][3];
                            if radius.is_finite() && radius > 0.0 {
                                radius
                            } else {
                                0.0
                            }
                        })
                        .sum::<f32>()
                        / leaf.indices.len().max(1) as f32;
                    tables.leaves.push(cluster(
                        &leaf.bounds,
                        leaf.cell,
                        leaf.page,
                        owner,
                        instance_start,
                        tables.instances.len(),
                        mean_radius,
                        parent_index,
                    ));
                }
                tables.parents.push(cluster(
                    &parent.bounds,
                    parent.cell,
                    0,
                    owner,
                    leaf_start,
                    tables.leaves.len(),
                    0.0,
                    region_index,
                ));
            }
            tables.regions.push(FoliageRegion(cluster(
                &region.bounds,
                region.cell,
                0,
                owner,
                parent_start,
                tables.parents.len(),
                0.0,
                0,
            )));
        }
    }
    tables
}

struct ScatterCacheEntry {
    input_key: u64,
    set: Arc<ScatterModelSet>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ScatterBounds {
    min: Vec3,
    max: Vec3,
    center: Vec3,
    radius: f32,
}

impl ScatterBounds {
    fn from_spheres(spheres: impl IntoIterator<Item = (Vec3, f32)>) -> Self {
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for (center, radius) in spheres {
            min = min.min(center - Vec3::splat(radius));
            max = max.max(center + Vec3::splat(radius));
        }
        Self {
            min,
            max,
            center: (min + max) * 0.5,
            radius: (max - min).length() * 0.5 * 1.001 + 0.001,
        }
    }
}

/// Runtime IDs preserve unchanged points across append, erase, reorder and
/// in-place edits. Legacy scenes have no authoring point ID; exact bit keys
/// match surviving points before assigning new serials. Ambiguous replacement
/// of indistinguishable points is resolved in original order.
struct ScatterPointIdentity {
    keys: Vec<[u32; 8]>,
    serials: Vec<u32>,
    // Most layers never erase or reorder: index == serial is a fast path.
    index_by_serial: HashMap<u32, usize>,
    next_serial: u32,
}

impl ScatterPointIdentity {
    fn key(p: &crate::scene::GesGrassPoint) -> [u32; 8] {
        [
            p.pos[0].to_bits(),
            p.pos[1].to_bits(),
            p.pos[2].to_bits(),
            p.normal[0].to_bits(),
            p.normal[1].to_bits(),
            p.normal[2].to_bits(),
            p.scale.to_bits(),
            p.variant as u32,
        ]
    }

    fn build(points: &[crate::scene::GesGrassPoint], previous: Option<&Self>) -> Self {
        use std::collections::VecDeque;
        let keys: Vec<_> = points.iter().map(Self::key).collect();
        let mut next_serial = previous.map_or(0, |old| old.next_serial);
        let mut serials = vec![u32::MAX; keys.len()];
        if let Some(old) = previous {
            let mut used = vec![false; old.keys.len()];
            // Keep identical positions first (also avoids allocating a map
            // for the common pure append / transform / material-change case).
            for i in 0..keys.len().min(old.keys.len()) {
                if keys[i] == old.keys[i] {
                    serials[i] = old.serials[i];
                    used[i] = true;
                }
            }
            let mut unmatched: HashMap<[u32; 8], VecDeque<usize>> = HashMap::new();
            for (i, &key) in old.keys.iter().enumerate() {
                if !used[i] {
                    unmatched.entry(key).or_default().push_back(i);
                }
            }
            for (i, &key) in keys.iter().enumerate() {
                if serials[i] == u32::MAX {
                    if let Some(old_index) = unmatched.get_mut(&key).and_then(VecDeque::pop_front) {
                        serials[i] = old.serials[old_index];
                        used[old_index] = true;
                    }
                }
            }
            // Same-size in-place edits retain the identity at an unmatched
            // slot; insert/erase instead allocate a fresh serial.
            if keys.len() == old.keys.len() {
                for (i, serial) in serials.iter_mut().enumerate() {
                    if *serial == u32::MAX && !used[i] {
                        *serial = old.serials[i];
                        used[i] = true;
                    }
                }
            }
        }
        for serial in &mut serials {
            if *serial == u32::MAX {
                *serial = next_serial;
                next_serial = next_serial
                    .checked_add(1)
                    .expect("foliage serial exhaustion");
            }
        }
        let index_by_serial = serials
            .iter()
            .enumerate()
            .filter(|&(i, serial)| i != *serial as usize)
            .map(|(i, &serial)| (serial, i))
            .collect();
        Self {
            keys,
            serials,
            index_by_serial,
            next_serial,
        }
    }

    fn index(&self, serial: u32) -> usize {
        let i = serial as usize;
        if self.serials.get(i) == Some(&serial) {
            i
        } else {
            self.index_by_serial[&serial]
        }
    }

    fn variant(&self, index: usize) -> usize {
        self.keys[index][7] as usize
    }
}

struct ScatterModelSet {
    config: ScatterHierarchyConfig,
    identity: ScatterPointIdentity,
    models: Vec<Mat4>,
    point_bounds: Vec<[f32; 4]>,
    // IDs are cell coordinates + page, scoped by the owning object/layer.
    chunks: Vec<Arc<ScatterChunk>>,
    parents: Vec<Arc<ScatterParentCluster>>,
    regions: Vec<Arc<ScatterRegion>>,
}

impl ScatterModelSet {
    fn estimated_bytes(&self) -> u64 {
        use std::mem::size_of;
        let mut bytes = self.identity.keys.capacity() * size_of::<[u32; 8]>()
            + self.identity.serials.capacity() * size_of::<u32>()
            + self.identity.index_by_serial.capacity() * size_of::<(u32, usize)>()
            + self.models.capacity() * size_of::<Mat4>()
            + self.point_bounds.capacity() * size_of::<[f32; 4]>()
            + self.chunks.capacity() * size_of::<Arc<ScatterChunk>>()
            + self.parents.capacity() * size_of::<Arc<ScatterParentCluster>>()
            + self.regions.capacity() * size_of::<Arc<ScatterRegion>>();
        for leaf in &self.chunks {
            bytes += size_of::<ScatterChunk>() + leaf.indices.capacity() * size_of::<u32>();
        }
        for parent in &self.parents {
            bytes += size_of::<ScatterParentCluster>()
                + parent.children.capacity() * size_of::<Arc<ScatterChunk>>();
        }
        for region in &self.regions {
            bytes += size_of::<ScatterRegion>()
                + region.children.capacity() * size_of::<Arc<ScatterParentCluster>>();
        }
        bytes as u64
    }
}

struct ScatterChunk {
    cell: ScatterCell,
    page: u32,
    indices: Vec<u32>,
    bounds: ScatterBounds,
}

struct ScatterParentCluster {
    cell: ScatterCell,
    children: Vec<Arc<ScatterChunk>>,
    bounds: ScatterBounds,
}

struct ScatterRegion {
    cell: ScatterCell,
    children: Vec<Arc<ScatterParentCluster>>,
    bounds: ScatterBounds,
}

fn scatter_parent_cell(cell: ScatterCell, divisor: i32) -> ScatterCell {
    (
        cell.0.div_euclid(divisor),
        cell.1.div_euclid(divisor),
        cell.2.div_euclid(divisor),
    )
}

fn same_scatter_children<T>(old: &[Arc<T>], new: &[Arc<T>]) -> bool {
    old.len() == new.len() && old.iter().zip(new).all(|(a, b)| Arc::ptr_eq(a, b))
}

#[derive(Default, Debug)]
struct ScatterCullStats {
    region_tests: usize,
    parent_tests: usize,
    leaf_tests: usize,
    point_tests: usize,
    rejected_parents: usize,
}

fn scatter_key_mix(key: &mut u64, value: u64) {
    *key ^= value;
    *key = key.wrapping_mul(0x0000_0100_0000_01B3);
}

/// Ключ фактических входов моделей и chunk-bounds. Правки без `touch()` и
/// Play-движение хоста инвалидируют кэш так же, как обычная редакторская правка.
fn scatter_input_key(
    object_id: u64,
    layer: usize,
    transform: Mat4,
    points: &[crate::scene::GesGrassPoint],
    kind: Option<&ScatterType>,
    meshes: &MeshLibrary,
) -> u64 {
    let mut key = 0xCBF2_9CE4_8422_2325u64;
    scatter_key_mix(&mut key, object_id);
    scatter_key_mix(&mut key, layer as u64);
    let config = ScatterHierarchyConfig::from_env();
    for value in [
        config.leaf_m as u64,
        config.parent_cells as u64,
        config.region_cells as u64,
        config.leaf_budget as u64,
    ] {
        scatter_key_mix(&mut key, value);
    }
    for value in transform.to_cols_array() {
        scatter_key_mix(&mut key, value.to_bits() as u64);
    }
    if let Some(kind) = kind {
        let settings = [
            kind.scale_min.to_bits(),
            kind.scale_max.to_bits(),
            kind.rot_init[0].to_bits(),
            kind.rot_init[1].to_bits(),
            kind.rot_init[2].to_bits(),
            kind.rot_range[0].to_bits(),
            kind.rot_range[1].to_bits(),
            kind.rot_range[2].to_bits(),
            kind.align_to_normal as u32,
            kind.z_offset_min.to_bits(),
            kind.z_offset_max.to_bits(),
        ];
        for value in settings {
            scatter_key_mix(&mut key, value as u64);
        }
        scatter_key_mix(&mut key, kind.variants.len() as u64);
        for variant in &kind.variants {
            scatter_key_mix(&mut key, variant.mesh.0 as u64);
            scatter_key_mix(&mut key, meshes.asset(variant.mesh).generation);
        }
    } else {
        scatter_key_mix(
            &mut key,
            meshes.asset(graphon_render::mesh::MeshId::BLADE).generation,
        );
    }
    scatter_key_mix(&mut key, points.len() as u64);
    for point in points {
        for value in point
            .pos
            .into_iter()
            .chain(point.normal)
            .chain([point.scale])
        {
            scatter_key_mix(&mut key, value.to_bits() as u64);
        }
        scatter_key_mix(&mut key, point.variant as u64);
    }
    key
}

/// Модели остаются в исходном порядке; чанки хранят индексы, а не переставляют
/// точки. Сфера чанка покрывает world-bounds всех его вариантов меша.
#[cfg(test)]
fn build_scatter_model_set(
    points: &[crate::scene::GesGrassPoint],
    models: Vec<Mat4>,
    meshes: &MeshLibrary,
    mesh_of: impl Fn(&crate::scene::GesGrassPoint) -> graphon_render::mesh::MeshId,
) -> ScatterModelSet {
    build_scatter_model_set_incremental(points, models, meshes, mesh_of, None)
}

#[cfg(test)]
fn build_scatter_model_set_incremental(
    points: &[crate::scene::GesGrassPoint],
    models: Vec<Mat4>,
    meshes: &MeshLibrary,
    mesh_of: impl Fn(&crate::scene::GesGrassPoint) -> graphon_render::mesh::MeshId,
    previous: Option<&ScatterModelSet>,
) -> ScatterModelSet {
    let identity = ScatterPointIdentity::build(points, previous.map(|old| &old.identity));
    build_scatter_model_set_with_identity(points, models, meshes, mesh_of, previous, identity)
}

fn build_scatter_model_set_with_identity(
    points: &[crate::scene::GesGrassPoint],
    models: Vec<Mat4>,
    meshes: &MeshLibrary,
    mesh_of: impl Fn(&crate::scene::GesGrassPoint) -> graphon_render::mesh::MeshId,
    previous: Option<&ScatterModelSet>,
    identity: ScatterPointIdentity,
) -> ScatterModelSet {
    use std::collections::BTreeMap;
    debug_assert_eq!(points.len(), models.len());
    let config = ScatterHierarchyConfig::from_env();
    let previous = previous.filter(|old| old.config == config);
    let old_leaves: HashMap<_, _> = previous
        .into_iter()
        .flat_map(|old| &old.chunks)
        .map(|leaf| ((leaf.cell, leaf.page), leaf))
        .collect();
    let old_parents: HashMap<_, _> = previous
        .into_iter()
        .flat_map(|old| &old.parents)
        .map(|parent| (parent.cell, parent))
        .collect();
    let old_regions: HashMap<_, _> = previous
        .into_iter()
        .flat_map(|old| &old.regions)
        .map(|region| (region.cell, region))
        .collect();
    let mut cells: BTreeMap<ScatterCell, Vec<u32>> = BTreeMap::new();
    let mut point_bounds = Vec::with_capacity(points.len());
    for (index, (point, model)) in points.iter().zip(&models).enumerate() {
        let cell = (Vec3::from_array(point.pos) / config.leaf_m as f32).floor();
        let cell = (cell.x as i32, cell.y as i32, cell.z as i32);
        cells.entry(cell).or_default().push(identity.serials[index]);
        let asset = meshes.asset(mesh_of(point));
        let center = model.transform_point3(Vec3::from(asset.bounds_center));
        let scale = model
            .x_axis
            .length()
            .max(model.y_axis.length())
            .max(model.z_axis.length());
        let radius = asset.bounds_radius * scale * 1.05;
        point_bounds.push([center.x, center.y, center.z, radius]);
    }
    let mut chunks = Vec::new();
    let mut parent_groups: BTreeMap<ScatterCell, Vec<Arc<ScatterChunk>>> = BTreeMap::new();
    let mut previous_page = HashMap::new();
    if let Some(old) = previous {
        for leaf in &old.chunks {
            for &serial in &leaf.indices {
                previous_page.insert(serial, (leaf.cell, leaf.page));
            }
        }
    }
    for (cell, serials) in cells {
        let mut pages: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let mut unassigned = Vec::new();
        for serial in serials {
            if let Some(&(old_cell, page)) = previous_page
                .get(&serial)
                .filter(|(old_cell, _)| *old_cell == cell)
            {
                debug_assert_eq!(old_cell, cell);
                pages.entry(page).or_default().push(serial);
            } else {
                unassigned.push(serial);
            }
        }
        // Fill holes in surviving pages without moving existing members.
        let mut unassigned = unassigned.into_iter();
        for indices in pages.values_mut() {
            indices.extend(unassigned.by_ref().take(config.leaf_budget - indices.len()));
        }
        let mut next_page = pages.last_key_value().map_or(0, |(&page, _)| page + 1);
        loop {
            let indices: Vec<_> = unassigned.by_ref().take(config.leaf_budget).collect();
            if indices.is_empty() {
                break;
            }
            pages.insert(next_page, indices);
            next_page += 1;
        }
        for (page, mut indices) in pages {
            indices.sort_unstable();
            let old = old_leaves.get(&(cell, page)).copied().filter(|leaf| {
                leaf.indices == indices
                    && previous.is_some_and(|old| {
                        indices.iter().all(|&i| {
                            old.point_bounds[old.identity.index(i)]
                                == point_bounds[identity.index(i)]
                        })
                    })
            });
            let leaf = if let Some(old) = old {
                Arc::clone(old)
            } else {
                let bounds = ScatterBounds::from_spheres(indices.iter().map(|&index| {
                    let b = point_bounds[identity.index(index)];
                    (Vec3::new(b[0], b[1], b[2]), b[3])
                }));
                Arc::new(ScatterChunk {
                    cell,
                    page,
                    indices,
                    bounds,
                })
            };
            parent_groups
                .entry(scatter_parent_cell(cell, config.parent_cells))
                .or_default()
                .push(Arc::clone(&leaf));
            chunks.push(leaf);
        }
    }
    let mut parents = Vec::new();
    let mut region_groups: BTreeMap<ScatterCell, Vec<Arc<ScatterParentCluster>>> = BTreeMap::new();
    for (cell, children) in parent_groups {
        let parent = if let Some(old) = old_parents
            .get(&cell)
            .copied()
            .filter(|old| same_scatter_children(&old.children, &children))
        {
            Arc::clone(old)
        } else {
            let bounds = ScatterBounds::from_spheres(
                children.iter().map(|c| (c.bounds.center, c.bounds.radius)),
            );
            Arc::new(ScatterParentCluster {
                cell,
                children,
                bounds,
            })
        };
        region_groups
            .entry(scatter_parent_cell(cell, config.region_cells))
            .or_default()
            .push(Arc::clone(&parent));
        parents.push(parent);
    }
    let mut regions = Vec::new();
    for (cell, children) in region_groups {
        let region = if let Some(old) = old_regions
            .get(&cell)
            .copied()
            .filter(|old| same_scatter_children(&old.children, &children))
        {
            Arc::clone(old)
        } else {
            let bounds = ScatterBounds::from_spheres(
                children.iter().map(|c| (c.bounds.center, c.bounds.radius)),
            );
            Arc::new(ScatterRegion {
                cell,
                children,
                bounds,
            })
        };
        regions.push(region);
    }
    ScatterModelSet {
        config,
        identity,
        models,
        point_bounds,
        chunks,
        parents,
        regions,
    }
}

/// Camera-only culling. Three-level conservative hierarchy avoids testing
/// per-blade bounds for entire rejected or fully accepted spatial groups.
/// All indices stay in their authoring order; shadows/GI/probes still receive
/// every instance regardless of this main-camera visibility mask.
fn scatter_camera_visibility(set: &ScatterModelSet, view_proj: Mat4) -> Vec<u8> {
    // Opt-out for reproducible A/B benchmark against per-point culling.
    // Both paths produce identical masks; no GPU/scene-format change.
    if !RuntimeKey::ScatterCluster.enabled() {
        let frustum = graphon_render::passes::cull::Frustum::from_view_proj(view_proj);
        return set
            .point_bounds
            .iter()
            .map(|bounds| {
                u8::from(
                    frustum.contains_sphere(Vec3::new(bounds[0], bounds[1], bounds[2]), bounds[3]),
                )
            })
            .collect();
    }
    scatter_camera_visibility_with_stats(set, view_proj).0
}

fn scatter_camera_visibility_with_stats(
    set: &ScatterModelSet,
    view_proj: Mat4,
) -> (Vec<u8>, ScatterCullStats) {
    use graphon_render::passes::cull::{Frustum, SphereFrustumClass};

    let mut visibility = vec![1u8; set.models.len()];
    let frustum = Frustum::from_view_proj(view_proj);
    let mut stats = ScatterCullStats::default();
    for region in &set.regions {
        stats.region_tests += 1;
        match frustum.classify_sphere(region.bounds.center, region.bounds.radius) {
            SphereFrustumClass::Inside => continue,
            SphereFrustumClass::Outside => {
                for parent in &region.children {
                    for leaf in &parent.children {
                        for &index in &leaf.indices {
                            visibility[set.identity.index(index)] = 0;
                        }
                    }
                }
                continue;
            }
            SphereFrustumClass::Intersecting => {}
        }
        for parent in &region.children {
            stats.parent_tests += 1;
            match frustum.classify_sphere(parent.bounds.center, parent.bounds.radius) {
                SphereFrustumClass::Outside => {
                    stats.rejected_parents += 1;
                    for leaf in &parent.children {
                        for &index in &leaf.indices {
                            visibility[set.identity.index(index)] = 0;
                        }
                    }
                }
                SphereFrustumClass::Inside => {}
                SphereFrustumClass::Intersecting => {
                    for leaf in &parent.children {
                        stats.leaf_tests += 1;
                        match frustum.classify_sphere(leaf.bounds.center, leaf.bounds.radius) {
                            SphereFrustumClass::Outside => {
                                for &index in &leaf.indices {
                                    visibility[set.identity.index(index)] = 0;
                                }
                            }
                            SphereFrustumClass::Inside => {}
                            SphereFrustumClass::Intersecting => {
                                for &index in &leaf.indices {
                                    let bounds = set.point_bounds[set.identity.index(index)];
                                    if !frustum.contains_sphere(
                                        Vec3::new(bounds[0], bounds[1], bounds[2]),
                                        bounds[3],
                                    ) {
                                        visibility[set.identity.index(index)] = 0;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    (visibility, stats)
}

impl World {
    /// Generated graph vertices use the engine's compact accessor. A raw WGSL
    /// program is a separately authored ABI: do not infer compatibility from
    /// strings or patch project shaders. Cover all draws sharing this actor.
    fn skin_requires_dense_abi(
        &self,
        object: &WorldObject,
        cache: &mut std::collections::HashMap<u64, bool>,
    ) -> bool {
        let mut requires = |material_uid, inline_shader| {
            if material_uid == 0 {
                return self.shader_codes.contains_key(&inline_shader);
            }
            *cache.entry(material_uid).or_insert_with(|| {
                self.materials.get(&material_uid).is_some_and(|mat| {
                    mat.shader
                        .iter()
                        .chain(mat.passes.iter().filter_map(|pass| pass.shader.as_ref()))
                        .any(|r| {
                            self.shader_uid_of_ref(r)
                                .is_some_and(|uid| self.shader_codes.contains_key(&uid))
                        })
                })
            }) || (!self.materials.contains_key(&material_uid)
                && self.shader_codes.contains_key(&inline_shader))
        };
        let i = &object.instance;
        requires(i.material_asset, i.material.shader)
            || i.surface_mats
                .values()
                .any(|m| requires(m.material_asset, m.material.shader))
    }

    pub(crate) fn animation_lod_blocker(&self, animator: &Animator) -> Option<&'static str> {
        let controller = &animator.controller;
        if !animation_lod_config().2 {
            return Some("LOD анимации выключен в настройках");
        }
        if self.ragdolls.contains_key(&animator.instance)
            || self.requires_deformable_pose(self.instances[animator.instance].id)
        {
            return Some("Для физики нужна полная поза");
        }
        // start_play clears Edit drafts. Keep projected LOD counts visible in Edit.
        if animator.nla.is_some() || (self.playing && controller.pose_preview.is_some()) {
            return Some("Для NLA или предпросмотра нужна полная поза");
        }
        if !controller.modifiers.is_empty()
            || !controller.rig_ik.is_empty()
            || !controller.rig_multi_ik.is_empty()
            || !controller.foot_placement.is_empty()
            || !controller.rig_limits.is_empty()
        {
            return Some("Для IK, ограничений или модификаторов нужна полная поза");
        }
        if controller
            .layers()
            .iter()
            .any(|layer| layer.fade_mode == graphon_render::anim::FadeMode::Inertialize)
        {
            return Some("Для инерциализации нужна полная поза");
        }
        None
    }

    pub(crate) fn animation_lod_distances() -> (f32, f32) {
        let (near, mid, _) = animation_lod_config();
        (near, mid)
    }
}

/// Select pose sampling frequency and skeleton detail without changing playback.
/// Authoring, NLA and procedural rig constraints require full-rate poses.
fn animation_lod_for(
    world: &World,
    camera: Vec3,
    object: &WorldObject,
    animator: &Animator,
) -> graphon_render::anim::AnimationLodSelection {
    use graphon_render::anim::AnimationLod;
    if !world.playing || world.animation_lod_blocker(animator).is_some() {
        return AnimationLod::Full.into();
    }
    let (near, mid, _) = animation_lod_config();
    if let Some(lod) =
        world.simulation_channel_for_entity(object.id, graphon_alife::SimulationChannel::Animation)
    {
        return match lod {
            graphon_alife::AiLod::Full => AnimationLod::Full,
            graphon_alife::AiLod::Reduced => AnimationLod::Half,
            graphon_alife::AiLod::Abstract | graphon_alife::AiLod::Strategic => {
                AnimationLod::Quarter
            }
        }
        .into();
    }
    let delta = object.instance.transform.w_axis.truncate() - camera;
    graphon_render::anim::AnimationLodSelection::Distance {
        metres: delta.length(),
        near,
        mid,
    }
}

/// Read once: environment toggles never add per-actor string parsing.
fn animation_lod_config() -> (f32, f32, bool) {
    static CONFIG: std::sync::OnceLock<(f32, f32, bool)> = std::sync::OnceLock::new();
    *CONFIG.get_or_init(|| {
        let near = RuntimeKey::AnimLodNear
            .number()
            .expect("near animation LOD");
        let mid = RuntimeKey::AnimLodMid
            .number()
            .expect("mid animation LOD")
            .max(near);
        let enabled = RuntimeKey::AnimLod.enabled();
        (near, mid, enabled)
    })
}

/// Число scoped workers для чистых чанков extract. По умолчанию прежний
/// последовательный путь; общий бюджет ограничен четырьмя дополнительными
/// потоками, чтобы main/render/background не oversubscribe'или CPU.
fn extract_thread_count() -> usize {
    RuntimeKey::ExtractThreads
        .integer()
        .expect("extract worker count") as usize
}

/// Мировая матрица куста по точке поля (Э1, расселение): трансформ
/// объекта-поля × точка; ориентация — нормаль поверхности к +Y
/// (shortest arc), поворот вокруг нормали и масштаб — детерминированные
/// из хэша (id объекта, индекс точки): одинаковый сид → одинаковый луг.
/// Дегенеративная нормаль (длина² < 1e-8) — +Y (NaN-гигиена: никаких
/// не-единичных кватернионов в матрице).
fn grass_point_model(
    field: Mat4,
    p: &crate::scene::GesGrassPoint,
    object_id: u64,
    index: usize,
) -> Mat4 {
    let h = crate::scene::splitmix64(object_id ^ crate::scene::splitmix64(index as u64));
    let scale = 0.75 + (h & 0xFF) as f32 * (0.5 / 255.0);
    let yaw = ((h >> 8) & 0xFFFF) as f32 * (std::f32::consts::TAU / 65535.0);
    let n = Vec3::from_array(p.normal);
    let n = if n.length_squared() > 1e-8 {
        n.normalize()
    } else {
        Vec3::Y
    };
    // from_rotation_arc сам обходит антиподаль (+Y/−Y — ортонормальный вектор).
    let align = glam::Quat::from_rotation_arc(Vec3::Y, n);
    let spin = glam::Quat::from_axis_angle(n, yaw);
    field
        * Mat4::from_translation(Vec3::from_array(p.pos))
        * Mat4::from_quat(spin * align)
        * Mat4::from_scale(Vec3::splat(scale))
}

/// Мировая матрица инстанса слоя расселения (Э7): нормаль поверхности
/// к +Y (shortest arc) по тогглу align_to_normal типа (порт rotateToNormal);
/// yaw вокруг нормали/вертикали — из rot_range.y по хэшу (дефолт ±180° =
/// прежний полный случайный yaw); начальный поворот rot_init и случайный
/// разброс ±rot_range по всем осям — как у референса:
/// spin × align × Euler(init) × Euler(random).
/// Масштаб — запечённый в точке (кисть: фоллофф × маска × базовый рандом);
/// 0 — легаси-точка: диапазон типа [scale_min, scale_max] по хэшу.
/// Z-offset типа (UE Z Offset) — живьём, не запечён: мировой +Y сдвиг
/// lerp(z_offset_min, z_offset_max, хэш) — правка типа двигает стоящие
/// инстансы. Хост декомпозируется: точка (локальная) масштабируется хостом целиком,
/// а в размер/поворот инстанса идёт только вращение хоста — неравномерный
/// скейл хоста (плоскость [40,1,40]) иначе размазывает инстанс в блин.
fn scatter_point_model(
    field: Mat4,
    p: &crate::scene::GesGrassPoint,
    t: &ScatterType,
    object_id: u64,
    layer: usize,
    index: usize,
) -> Mat4 {
    let h = crate::scene::splitmix64(
        object_id ^ crate::scene::splitmix64(((layer as u64) << 32) ^ (index as u64)),
    );
    let frac = (h & 0xFF) as f32 / 255.0;
    let scale = if p.scale > 0.0 {
        p.scale
    } else {
        t.scale_min + (t.scale_max - t.scale_min) * frac
    };
    let yaw01 = ((h >> 8) & 0xFFFF) as f32 / 65535.0;
    let rx01 = ((h >> 24) & 0xFF) as f32 / 255.0;
    let rz01 = ((h >> 32) & 0xFF) as f32 / 255.0;
    let z01 = ((h >> 40) & 0xFF) as f32 / 255.0;
    let n = Vec3::from_array(p.normal);
    let n = if n.length_squared() > 1e-8 {
        n.normalize()
    } else {
        Vec3::Y
    };
    // from_rotation_arc сам обходит антиподаль (+Y/−Y — ортонормальный вектор).
    let align = if t.align_to_normal {
        glam::Quat::from_rotation_arc(Vec3::Y, n)
    } else {
        glam::Quat::IDENTITY
    };
    // Ось кручения: нормаль поверхности при align, иначе мировой +Y.
    let axis = if t.align_to_normal { n } else { Vec3::Y };
    let d = std::f32::consts::PI / 180.0;
    let spin =
        glam::Quat::from_axis_angle(axis, (-t.rot_range[1] + 2.0 * t.rot_range[1] * yaw01) * d);
    let init = glam::Quat::from_euler(
        glam::EulerRot::XYZ,
        t.rot_init[0] * d,
        t.rot_init[1] * d,
        t.rot_init[2] * d,
    );
    let random = glam::Quat::from_euler(
        glam::EulerRot::XYZ,
        (-t.rot_range[0] + 2.0 * t.rot_range[0] * rx01) * d,
        (-t.rot_range[1] + 2.0 * t.rot_range[1] * yaw01) * d,
        (-t.rot_range[2] + 2.0 * t.rot_range[2] * rz01) * d,
    );
    let (host_pos, host_rot, _host_scale) = field.to_scale_rotation_translation();
    // Z-offset — по миру +Y (как у UE), после трансформа точки хостом.
    let z_off = t.z_offset_min + (t.z_offset_max - t.z_offset_min) * z01;
    let world_p = field.transform_point3(Vec3::from_array(p.pos)) + Vec3::Y * z_off;
    Mat4::from_translation(host_pos)
        * Mat4::from_quat(host_rot)
        * Mat4::from_translation(world_p - host_pos)
        * Mat4::from_quat(spin * align * init * random)
        * Mat4::from_scale(Vec3::splat(scale.max(1e-4)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_only_mesh_blend_requests_depth_copy() {
        let mut scene = crate::scene::SceneData::demo();
        scene.objects.retain(|o| o.name == "Пол");
        scene.instances.clear();
        let material = &mut scene.objects[0].material;
        material.forward = true;
        material.fade_distance = 0.5;
        material.alpha_hashed = true;
        let mut world = World::from_scene(&scene);
        world.mesh_blend_enabled = true;
        let snapshot = world.extract(1.0, 50.0, 0.1, 100.0);
        assert!(snapshot.has_forward && snapshot.has_fade);
        assert!(!snapshot.has_opaque);
        world.mesh_blend_enabled = false;
        assert!(!world.extract(1.0, 50.0, 0.1, 100.0).has_fade);
    }

    #[test]
    fn hidden_particle_system_keeps_records_but_is_not_visible() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.update(1.0 / 60.0);
        let id = world.particles[0].id;
        assert!(!world.particle_frame.records.is_empty());
        world.set_editor_hidden(id, true);
        let snapshot = world.extract(16.0 / 9.0, 50.0, 0.1, 100.0);
        assert!(!snapshot.particles.records.is_empty(), "симуляция идёт");
        assert!(snapshot.particles.draws.iter().any(|d| !d.visible));
        assert!(snapshot
            .particles
            .draws
            .iter()
            .find(|d| d.system == 0)
            .is_some_and(|d| !d.visible));
    }

    #[test]
    fn scene_owned_scatter_preserves_snapshot_and_survives_surface_deletion() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        assert!(world.instances.len() >= 2, "need a draw after the old host");
        let body = &mut world.instances[0];
        let seed_id = body.id;
        body.instance.transform = Mat4::from_scale_rotation_translation(
            Vec3::new(1.7, 0.6, 2.3),
            glam::Quat::from_rotation_x(0.61),
            Vec3::new(6.0, -2.0, 3.0),
        );
        body.instance.cast_shadows = false;
        let points = (0..32)
            .map(|i| crate::scene::GesGrassPoint {
                pos: [i as f32 * 0.2, 0.5, 0.1],
                normal: [0.3, 0.8, 0.15],
                scale: if i % 2 == 0 { 0.0 } else { 1.15 },
                variant: 0,
            })
            .collect();
        body.scatter = Some(ScatterHost {
            types: vec![default_grass_type()],
            layers: vec![crate::scene::GesScatterLayer {
                type_index: 0,
                points,
                procedural_tiles: vec![crate::scene::GesScatterTile {
                    id: 27,
                    candidate_count: 21,
                    ..Default::default()
                }],
            }],
        });
        let mut owner = body.clone();
        let before = world.extract(1.0, 55.0, 0.1, 200.0);
        let point_ids: Vec<_> = (0..32)
            .map(|i| crate::scene::derived_id(seed_id, (1 << 44) ^ (i + 1)))
            .collect();
        let blades = |s: &graphon_render::snapshot::RenderSnapshot| {
            s.instances
                .iter()
                .filter(|x| point_ids.contains(&x.object_id))
                .cloned()
                .collect::<Vec<_>>()
        };
        let expected = blades(&before);
        assert_eq!(expected.len(), 32);
        let old_tiles = before
            .foliage
            .procedural_scatter(&before.instances)
            .unwrap();
        assert_eq!(old_tiles.tiles.len(), 1);
        owner.id = crate::scene::new_scene_id();
        owner.parent = None;
        world.instances[0].scatter = None;
        world
            .scene_scatter
            .push(WorldScatterField { owner, seed_id });
        let migrated = world.extract(1.0, 55.0, 0.1, 200.0);
        assert_eq!(
            &before.instances[..],
            &migrated.instances[..],
            "base draws, order, IDs, transforms, material and shadows"
        );
        let old_foliage = before.foliage.tables(&before.instances).unwrap();
        let new_foliage = migrated.foliage.tables(&migrated.instances).unwrap();
        assert_eq!(old_foliage.instances, new_foliage.instances);
        assert_eq!(old_foliage.species, new_foliage.species);
        assert_eq!(old_foliage.leaves, new_foliage.leaves);
        assert_eq!(old_foliage.parents, new_foliage.parents);
        assert_eq!(old_foliage.regions, new_foliage.regions);
        let new_tiles = migrated
            .foliage
            .procedural_scatter(&migrated.instances)
            .unwrap();
        assert_eq!(old_tiles.tiles, new_tiles.tiles);
        assert_eq!(old_tiles.variants, new_tiles.variants);
        assert_eq!(old_tiles.templates.len(), new_tiles.templates.len());
        for (old, new) in old_tiles.templates.iter().zip(&new_tiles.templates) {
            assert_eq!(
                old.map(f32::to_bits),
                new.map(f32::to_bits),
                "packed GPU template bits"
            );
        }
        world.instances[0].instance.transform = Mat4::from_translation(Vec3::splat(900.0));
        assert_eq!(blades(&world.extract(1.0, 55.0, 0.1, 200.0)), expected);
        world.scene_scatter[0].owner.enabled = false;
        let hidden = world.extract(1.0, 55.0, 0.1, 200.0);
        assert!(blades(&hidden).is_empty());
        assert_eq!(
            hidden
                .foliage
                .procedural_scatter(&hidden.instances)
                .unwrap()
                .candidate_count(),
            0
        );
        world.scene_scatter[0].owner.enabled = true;
        world.instances.remove(0);
        assert_eq!(blades(&world.extract(1.0, 55.0, 0.1, 200.0)), expected);
    }

    #[test]
    fn parallel_scatter_models_match_serial_order_and_values() {
        let mut world = World::new();
        world.instances.push(WorldObject {
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            id: crate::scene::new_scene_id(),
            name: "grass-test".into(),
            parent: None,
            local: Mat4::IDENTITY,
            instance: MeshInstance {
                mesh: graphon_render::mesh::MeshId::CUBE,
                transform: Mat4::IDENTITY,
                prev_transform: Mat4::IDENTITY,
                material: Default::default(),
                transparent: false,
                cast_shadows: true,
                lod_override: None,
                sg_params: Default::default(),
                surface_mats: Default::default(),
                surface_params: Default::default(),
                material_params: Default::default(),
                material_asset: 0,
                morph_weights: Vec::new(),
                reflection_probes: Default::default(),
                reflection_probe_anchor: 0,
            },
            physics: None,
            ragdoll: false,
            behavior_graph: Vec::new(),
            canvas: None,
            script_params: Default::default(),
            enabled: true,
            tags: Vec::new(),
            layer: 0,
            grass: None,
            scatter: None,
        });
        let points: Vec<crate::scene::GesGrassPoint> = (0..4096)
            .map(|index| crate::scene::GesGrassPoint {
                pos: [index as f32 * 0.01, 0.0, index as f32 * 0.02],
                normal: [0.0, 1.0, 0.0],
                scale: 0.0,
                variant: 0,
            })
            .collect();
        let (object_id, transform) = {
            let object = &mut world.instances[0];
            let ids = (object.id, object.instance.transform);
            object.grass = Some(crate::scene::GesGrassField {
                points: points.clone(),
            });
            ids
        };
        let expected: Vec<_> = points
            .iter()
            .enumerate()
            .map(|(index, point)| grass_point_model(transform, point, object_id, index))
            .collect();
        let actual = world
            .parallel_scatter_models(4)
            .remove(&(0, GRASS_MODEL_LAYER))
            .expect("grass models");
        assert_eq!(actual.models, expected);
        let cached = world
            .parallel_scatter_models(4)
            .remove(&(0, GRASS_MODEL_LAYER))
            .expect("cached grass models");
        assert!(
            Arc::ptr_eq(&actual, &cached),
            "неизменный слой переиспользован"
        );

        world.instances[0].grass.as_mut().unwrap().points[0].pos[0] += 1.0;
        let rebuilt = world
            .parallel_scatter_models(4)
            .remove(&(0, GRASS_MODEL_LAYER))
            .expect("rebuilt grass models");
        assert!(
            !Arc::ptr_eq(&actual, &rebuilt),
            "правка точки инвалидирует кэш"
        );
        assert_ne!(rebuilt.models[0], actual.models[0]);

        world.instances[0].instance.transform = Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0));
        let moved = world
            .parallel_scatter_models(4)
            .remove(&(0, GRASS_MODEL_LAYER))
            .expect("moved grass models");
        assert!(
            !Arc::ptr_eq(&rebuilt, &moved),
            "transform хоста инвалидирует кэш"
        );
        assert_ne!(moved.models[1], rebuilt.models[1]);

        world.instances.clear();
        assert!(world.parallel_scatter_models(4).is_empty());
        assert!(
            world.scatter_model_cache.borrow().entries.is_empty(),
            "удалённый хост освобождает cache entry"
        );
    }

    #[test]
    fn hierarchical_grass_culling_matches_direct_thirty_thousand_points() {
        use graphon_render::passes::cull::Frustum;
        let library = MeshLibrary::procedural();
        let points: Vec<_> = (0..30_000)
            .map(|index| crate::scene::GesGrassPoint {
                pos: [
                    (index % 300) as f32 * 0.8 - 120.0,
                    0.0,
                    (index / 300) as f32 * 0.8 - 40.0,
                ],
                normal: [0.0, 1.0, 0.0],
                scale: 1.0,
                variant: 0,
            })
            .collect();
        let host = Mat4::from_scale_rotation_translation(
            Vec3::new(1.2, 1.0, 0.75),
            glam::Quat::from_rotation_y(0.35),
            Vec3::new(4.0, 0.0, 0.0),
        );
        let models = points
            .iter()
            .map(|p| host * Mat4::from_translation(Vec3::from_array(p.pos)))
            .collect();
        let set = build_scatter_model_set(&points, models, &library, |_| {
            graphon_render::mesh::MeshId::BLADE
        });
        assert!(set.parents.len() < set.chunks.len());
        for eye in [Vec3::new(0.0, 12.0, 25.0), Vec3::new(70.0, 8.0, -20.0)] {
            let view = Mat4::look_at_rh(eye, Vec3::new(0.0, 0.0, -15.0), Vec3::Y);
            let proj = glam::camera::rh::proj::directx::perspective(
                70f32.to_radians(),
                16.0 / 9.0,
                0.1,
                120.0,
            );
            let vp = proj * view;
            let (visibility, stats) = scatter_camera_visibility_with_stats(&set, vp);
            let frustum = Frustum::from_view_proj(vp);
            let expected: Vec<u8> = set
                .point_bounds
                .iter()
                .map(|b| u8::from(frustum.contains_sphere(Vec3::new(b[0], b[1], b[2]), b[3])))
                .collect();
            assert_eq!(visibility, expected);
            assert!(stats.point_tests < points.len() / 2, "{stats:?}");
        }
    }

    #[test]
    fn hierarchical_grass_handles_negative_cells_without_reordering() {
        let library = MeshLibrary::procedural();
        let points: Vec<_> = [-16.5, -0.5, 0.5, 16.5]
            .iter()
            .map(|&x| crate::scene::GesGrassPoint {
                pos: [x, 0.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                scale: 1.0,
                variant: 0,
            })
            .collect();
        let models = points
            .iter()
            .map(|p| Mat4::from_translation(Vec3::from_array(p.pos)))
            .collect();
        let set = build_scatter_model_set(&points, models, &library, |_| {
            graphon_render::mesh::MeshId::BLADE
        });
        assert_eq!(set.parents.len(), 4);
        let mut indices: Vec<_> = set
            .chunks
            .iter()
            .flat_map(|chunk| chunk.indices.iter().copied())
            .collect();
        indices.sort_unstable();
        assert_eq!(indices, vec![0, 1, 2, 3]);
    }

    #[test]
    fn foliage_hierarchy_reuses_unchanged_regions_and_caps_dense_leaves() {
        let library = MeshLibrary::procedural();
        let mut points: Vec<_> = (0..600)
            .map(|i| crate::scene::GesGrassPoint {
                pos: [if i < 300 { 0.1 } else { 1024.1 }, 0.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                scale: 1.0,
                variant: 0,
            })
            .collect();
        let models = |points: &[crate::scene::GesGrassPoint]| {
            points
                .iter()
                .map(|p| Mat4::from_translation(Vec3::from_array(p.pos)))
                .collect()
        };
        let mesh = |_: &crate::scene::GesGrassPoint| graphon_render::mesh::MeshId::BLADE;
        let old = build_scatter_model_set(&points, models(&points), &library, mesh);
        assert!(old
            .chunks
            .iter()
            .all(|leaf| leaf.indices.len() <= old.config.leaf_budget));
        assert_eq!(old.regions.len(), 2);
        assert!(old
            .chunks
            .iter()
            .all(|leaf| leaf.bounds.min.cmple(leaf.bounds.max).all()));
        points[0].pos[0] += 0.2;
        let new = build_scatter_model_set_incremental(
            &points,
            models(&points),
            &library,
            mesh,
            Some(&old),
        );
        assert!(!Arc::ptr_eq(&old.regions[0], &new.regions[0]));
        assert!(Arc::ptr_eq(&old.regions[1], &new.regions[1]));
        assert!(Arc::ptr_eq(&old.chunks[1], &new.chunks[1]));
        assert_eq!(
            new.chunks.iter().map(|c| c.indices.len()).sum::<usize>(),
            points.len()
        );
    }

    #[test]
    fn scatter_chunk_visibility_preserves_original_point_indices() {
        let library = MeshLibrary::procedural();
        let points = [
            crate::scene::GesGrassPoint {
                pos: [0.0, 0.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                scale: 1.0,
                variant: 0,
            },
            crate::scene::GesGrassPoint {
                pos: [100.0, 0.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                scale: 1.0,
                variant: 0,
            },
        ];
        let models = points
            .iter()
            .map(|point| Mat4::from_translation(Vec3::from_array(point.pos)))
            .collect();
        let set = build_scatter_model_set(&points, models, &library, |_| {
            graphon_render::mesh::MeshId::CUBE
        });
        assert_eq!(set.chunks.len(), 2, "разнесённые точки — разные чанки");
        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y);
        let proj = glam::camera::rh::proj::directx::perspective(60f32.to_radians(), 1.0, 0.1, 50.0);
        assert_eq!(scatter_camera_visibility(&set, proj * view), [1, 0]);
    }
}

#[cfg(test)]
mod decal_override_tests {
    use super::*;
    use graphon_render::shader_graph::{SgParam, ShaderGraph};

    fn param(name: &str, default: SgParamValue, is_static: bool, exposed: bool) -> SgParam {
        SgParam {
            name: name.into(),
            default,
            is_static,
            exposed,
            options: None,
            range: None,
            desc: None,
            sampler: None,
            count: None,
            array_defaults: Vec::new(),
        }
    }

    #[test]
    fn decal_overrides_extract_independent_material_pages() {
        let mut world = World::new();
        world.set_free_camera(vec3(0.0, 1.0, 0.0), vec3(0.0, 0.0, 10.0));
        let uid = 0xDECA01;
        let mut graph = ShaderGraph::new_decal("overrides");
        graph.params = vec![
            param("strength", SgParamValue::Scalar(0.5), false, true),
            param("enabled", SgParamValue::Bool(false), true, true),
            param("hidden", SgParamValue::Scalar(0.25), false, false),
        ];
        world.shader_graphs.insert(uid, graph);
        world
            .shader_graph_paths
            .insert(uid, "shader_graphs/decal_override_test.gsg".into());
        let snapshot = stain_on_surface(vec3(0.0, 0.03, 5.0), Vec3::Y, 2.0, Vec3::ONE, 0.8, 0.5);
        let original = crate::world::DecalNode {
            tags: Vec::new(),
            id: 0xDECA30,
            parent: None,
            local: snapshot.model,
            snapshot,
            material: None,
        };
        world.decals.clear();
        for (i, strength, enabled) in [(0, 0.2, false), (1, 0.8, false), (2, 0.2, true)] {
            let mid = 0xDECA10 + i;
            let path = format!("materials/decal_override_test_{i}.gdm");
            let mut mat = crate::graphon_material::DecalMaterial::new("test");
            mat.shader = Some(crate::scene::GesRef {
                uid,
                path: "shader_graphs/decal_override_test.gsg".into(),
            });
            mat.sg_params
                .insert("strength".into(), SgParamValue::Scalar(strength));
            mat.sg_params
                .insert("enabled".into(), SgParamValue::Bool(enabled));
            mat.sg_params
                .insert("hidden".into(), SgParamValue::Scalar(1.0));
            mat.sg_params
                .insert("stale".into(), SgParamValue::Scalar(1.0));
            world.decal_materials.insert(mid, mat);
            world.decal_material_paths.insert(mid, path.clone());
            let mut decal = original.clone();
            decal.id += i;
            decal.material = Some(crate::scene::GesRef { uid: mid, path });
            world.decals.push(decal);
        }
        let snapshot = world.extract(16.0 / 9.0, 60.0, 0.1, 1000.0);
        let entries: Vec<_> = snapshot
            .surface_graphs
            .iter()
            .filter(|g| g.uid == uid)
            .collect();
        assert_eq!(entries.len(), 3);
        // A static 'enabled' param has no uniform row. The two dynamic
        // params are 'hidden' at 0 and 'strength' at 4 (vec4 rows).
        // Canonical param names: enabled, hidden, strength.
        let find = |strength: f32, enabled: bool| {
            entries
                .iter()
                .find(|g| {
                    g.params_page[4] == strength
                        && g.statics.get("enabled") == Some(&SgParamValue::Bool(enabled))
                })
                .copied()
                .unwrap()
        };
        let a = find(0.2, false);
        let b = find(0.8, false);
        let c = find(0.2, true);
        assert_eq!(a.params_page[0], 0.25); // hidden override ignored
        assert_eq!(a.identity_hash, b.identity_hash);
        assert_ne!(a.params_key, b.params_key);
        assert_ne!(a.identity_hash, c.identity_hash);
        assert_eq!(a.params_key, c.params_key);
        assert_eq!(snapshot.decals.len(), 3);
        for entry in entries {
            assert!(snapshot.decals.iter().any(|d| d.shader == uid
                && d.sg_identity_hash == entry.identity_hash
                && d.sg_params_key == entry.params_key));
        }
    }
}

/// Serialized scene, runtime snapshot and scene exported from the running world all
/// retain authored sunlight, even for an unavailable explicitly selected sky source.
#[cfg(test)]
#[test]
fn time_of_day_legacy_snapshot() {
    use crate::{asset_ids::AssetRegistry, scene::SceneData, world::World};
    use graphon_render::snapshot::SkySource;

    let assets = AssetRegistry::empty();
    for mode in ["procedural", "atmosphere", "hdri", "graph"] {
        let yaml = format!(
            "scene: {{version: 1, name: Legacy manual light}}\n\
             settings:\n  camera: {{orbit_radius: 9.5, height: 4.4, target: [0, 1, 0]}}\n  \
             sun: {{dir: [0, 3, 4], color: [0.125, 0.5, 0.875], intensity: 3.25, size: 0.03125}}\n  \
             ambient: {{sky: [0, 0, 0], sky_gain: 1, ground: [0, 0, 0], ground_gain: 1}}\n  \
             sky_mode: {mode}\nnodes: []\n"
        );
        let scene = SceneData::from_ges_str(&yaml, &assets).expect("old .ges");
        let before = World::from_scene_in(&scene, &assets);
        let saved = SceneData::from_world(&before).to_ges_string(None).unwrap();
        assert!(
            !saved.contains("time_of_day:"),
            "default clock must be omitted"
        );
        let after =
            World::from_scene_in(&SceneData::from_ges_str(&saved, &assets).unwrap(), &assets);
        for world in [&before, &after] {
            let frame = world.extract(16.0 / 9.0, 50.0, 0.1, 500.0);
            let sun = frame.sun.expect("manual directional light");
            assert!(sun
                .dir_to_light
                .abs_diff_eq(glam::vec3(0.0, 0.6, 0.8), 1e-6));
            assert_eq!(sun.color, glam::vec3(0.125, 0.5, 0.875));
            assert_eq!(sun.intensity, 3.25);
            assert_eq!(sun.sun_size, 0.03125);
            let actual = match frame.sky_source {
                SkySource::Procedural => "procedural",
                SkySource::Atmosphere(_) => "atmosphere",
                SkySource::Hdri(None) => "hdri",
                SkySource::Graph(None) => "graph",
                _ => panic!("a missing selected source must stay missing"),
            };
            assert_eq!(actual, mode);
        }
    }
}

/// A real save-file boundary is intentional: verify the editor's snapshot/restore
/// lifecycle together with the player-facing .gesave path, not just clock arithmetic.
#[cfg(test)]
#[test]
fn time_of_day_play_pause_disk_save_load_stop() {
    use crate::{
        asset_ids::AssetRegistry,
        scene::SceneData,
        world::time_of_day::{
            clock::{CivilDateTime, DAY_US},
            TimeMode,
        },
        world::{SaveFile, World},
    };
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "graphon-time-of-day-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&dir).unwrap();
    let scene_path = dir.join("source.ges");
    let save_path = dir.join("pause.gesave");
    let mut scene = SceneData::empty();
    scene.time_of_day.mode = TimeMode::Astronomy;
    let clock = &mut scene.time_of_day.clock;
    clock.initial_local = CivilDateTime {
        year: 2024,
        month: 2,
        day: 28,
        hour: 12,
        minute: 0,
        second: 0,
    };
    clock.utc_offset_minutes = 330;
    clock.run_on_play = true;
    clock.speed = 86_400.;
    let start = clock.initial_local.to_utc_micros(330).unwrap();
    scene.save_ges(scene_path.to_str().unwrap(), None).unwrap();
    let source = fs::read(&scene_path).unwrap();
    let registry = AssetRegistry::empty();
    let loaded = SceneData::load(scene_path.to_str().unwrap(), &registry).unwrap();
    let mut world = World::from_scene_in(&loaded, &registry);
    let authored = SceneData::from_world(&world).to_ges_string(None).unwrap();
    assert!(world.preview_time_of_day(start - DAY_US));
    let before_play = world.snapshot();
    world.start_play();
    world.update(1.);
    let leap_day = start + DAY_US;
    assert_eq!(world.time_state.utc_micros(), leap_day);
    assert_eq!(CivilDateTime::from_utc_micros(leap_day, 330).day, 29);

    world.paused = true;
    world.update(2.);
    assert_eq!(world.time_state.utc_micros(), leap_day);
    world.paused = false;
    assert!(world.set_time_of_day_paused(true));
    assert!(world.set_time_of_day_speed(0.));
    world
        .save_to_file(&save_path, "Paused at leap day")
        .unwrap();
    assert!(world.seek_time_of_day(start + 5 * DAY_US));
    world
        .apply_save(&SaveFile::load(&save_path).unwrap())
        .unwrap();
    assert_eq!(world.time_state.speed, 0.);
    assert!(world.time_state.paused);
    world.update(2.);
    assert_eq!(world.time_state.utc_micros(), leap_day);
    assert!(world.set_time_of_day_speed(86_400.));
    assert!(world.set_time_of_day_paused(false));
    world.update(0.5);
    assert_eq!(world.time_state.utc_micros(), leap_day + DAY_US / 2);
    world.stop_play();
    world.restore(before_play);
    assert!(!world.playing);
    assert_eq!(world.time_state.utc_micros(), start - DAY_US);
    assert_eq!(
        SceneData::from_world(&world).to_ges_string(None).unwrap(),
        authored
    );
    assert_eq!(fs::read(&scene_path).unwrap(), source);
    fs::remove_file(save_path).unwrap();
    fs::remove_file(scene_path).unwrap();
    fs::remove_dir(dir).unwrap();
}
