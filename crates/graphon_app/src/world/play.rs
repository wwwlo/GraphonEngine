//! Игровой режим (этап 21): start/stop_play, тик update, физика,
//! поведения, события, фоновая сцена, снимки snapshot/restore, аудио-кадр.
//!
//! (этап R4: механический вынос из world.rs без изменения логики)

use super::*;
use graphon_behavior::registry::BgWorldFields;
use graphon_runtime_config::Key as RuntimeKey;

/// Куда пишется поза камеры-сущности из скрипта (35b): активная камера
/// Play живёт в play_cam (её пишет и fly-полёт, и camera-look-at) —
/// самооперации активной едут туда; прочие камеры мутируются как ноды.
enum BgCamPose<'a> {
    Active(&'a mut PlayCamera),
    Node(usize),
}

/// Метаданные сущности для планировщика графов (один проход по пулам за
/// кадр вместо линейного поиска по instances/lights/groups/cameras для
/// каждого графа). Это снимок начала прохода: `SetEnabled` другой сущности
/// из графа применится к её тику со следующего прохода.

/// Owned local-only behavior job. Никаких ссылок на World: это жёсткий
/// контракт worker-пути, проверяемый access metadata плана.
pub(super) struct BgLocalJob {
    entry: PlayBg,
    entity: u64,
    dt: f32,
    play_time: f32,
    input: Arc<crate::input::InputState>,
    events: Arc<[crate::behavior_graph::BgEvent]>,
    trace: bool,
    needs_snapshot: bool,
    commands: Vec<crate::behavior_graph::BgCommand>,
}

#[derive(Default)]
pub(super) struct BgLocalBatch {
    jobs: Vec<BgLocalJob>,
    read_fields: BgWorldFields,
    write_fields: BgWorldFields,
}

impl BgLocalBatch {
    fn push(&mut self, job: BgLocalJob) {
        let access = job.entry.plan.access;
        self.read_fields = self.read_fields.union(access.reads());
        self.write_fields = self.write_fields.union(access.writes());
        self.jobs.push(job);
    }
}

pub(super) struct BgLocalJobResult {
    entry: PlayBg,
    violation: Option<&'static str>,
    commands: Vec<crate::behavior_graph::BgCommand>,
    panicked: bool,
}

impl BgLocalJob {
    fn run(
        self,
        snapshot: Option<std::sync::Arc<crate::behavior_graph::BgWorldSnapshot>>,
    ) -> BgLocalJobResult {
        let BgLocalJob {
            mut entry,
            entity,
            dt,
            play_time,
            input,
            events,
            trace,
            needs_snapshot: _,
            commands: command_storage,
        } = self;
        let plan = std::sync::Arc::clone(&entry.plan);
        let frame = crate::behavior_graph::BgFrame {
            dt,
            play_time,
            root_plan_uid: plan.plan_uid,
            input: input.as_ref(),
            events: events.as_ref(),
            trace,
            // Breakpoints всегда оставляют граф на serial path.
            debug: None,
        };
        let (panicked, violation, commands) = if let Some(snapshot) = snapshot {
            let mut host =
                crate::behavior_graph::BgSnapshotHost::with_commands(snapshot, command_storage);
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::behavior_graph::tick(&mut host, entity, &plan, &mut entry.rt, &frame);
            }))
            .is_err();
            let violation = host.violation();
            let commands = host.into_commands();
            (panicked, violation, commands)
        } else {
            let mut host =
                crate::behavior_graph::BgLocalHost::with_commands(entity, command_storage);
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::behavior_graph::tick(&mut host, entity, &plan, &mut entry.rt, &frame);
            }))
            .is_err();
            let violation = host.violation();
            let commands = host.into_commands();
            (panicked, violation, commands)
        };
        BgLocalJobResult {
            entry,
            violation,
            commands,
            panicked,
        }
    }
}

pub(super) struct BgEntityMeta {
    is_camera: bool,
    is_light: bool,
    is_group: bool,
    /// Для instances — их флаг enabled; у прочих типов всегда true.
    enabled: bool,
    pos: Vec3,
}

impl World {
    /// Real Jolt collider snapshots from the active Play runtime. Each record
    /// contains two fixed-step poses; the deformable GPU consumer performs
    /// quaternion slerp/translation interpolation per solver substep.
    pub fn play_deformable_colliders(&self) -> &[graphon_physics::DeformableColliderProxy] {
        &self.play_deformable_colliders
    }

    /// Bridge the live Play Jolt state into the render-side GPU deformable
    /// instance before advancing its GPU fixed clock. The GPU hook performs
    /// the *per-substep* interpolation, so this does not change rigid physics.
    pub fn supply_play_deformable_collisions(
        &self,
        gpu: &mut graphon_deform::GpuPrimitiveCollisions,
    ) -> Result<(), &'static str> {
        if !self.playing {
            return gpu.set_play_colliders(&[]);
        }
        gpu.set_play_colliders(&self.play_deformable_colliders)
    }

    /// Шаг симуляции: орбита камеры, орбита тёплого света, аниматоры,
    /// поведения, физика. Прыгун демо-сцены — не здесь: его траекторию
    /// исполняет behaviors/hopper.geb (OnUpdate → Позиция ← / Поворот).
    /// На паузе время и анимации заморожены — кадр рендерится как есть;
    /// исключение — step_frames: столько кадров подряд update проходит
    /// (с фиксированным dt из app.rs) — пошаговое исполнение отладчика.
    pub fn update(&mut self, dt: f32) {
        if self.paused && self.step_frames == 0 {
            if self.playing {
                // Пауза — новый render-кадр при неизменной fixed-паре:
                // prev_model становится текущим, velocity/TAA замирает без скачка.
                self.play_render_serial = self.play_render_serial.wrapping_add(1);
                // Frame-объекты без интерполяции тоже должны замереть для TAA.
                for o in &mut self.instances {
                    o.instance.prev_transform = o.instance.transform;
                }
            }
            return;
        }
        if self.paused {
            self.step_frames -= 1;
        }
        if self.playing {
            self.play_render_serial = self.play_render_serial.wrapping_add(1);
        }
        self.time_s += dt;
        // UI-анимации (Этап 4.3): часы — как у аниматоров мира (пауза
        // замораживает). Играют и в редакторе — активных нет, пока их не
        // запустит граф (Play) или будущий превью-тик дизайнера.
        {
            let mut ui = self.ui.borrow_mut();
            if let Some(rt) = ui.as_mut() {
                rt.tick_anims(dt);
                rt.advance_time(dt); // блинк каретки TextInput
            }
        }
        // Скелетные аниматоры (этап 13d): время клипов и фейдов. borrow:
        // animators и meshes — разные поля. События слоёв (31b) — в шину
        // кадра, в журнал панели и в шину скриптов (OnAnimEvent, 31c);
        // тики поведений ниже по кадру их видят.
        // Sync-группы (51f): часы мира идут до тиков аниматоров — члены
        // (клипы/спейсы группы) читают фазу этого кадра.
        self.sync_groups_tick(dt);
        // Разовые предупреждения о рассинхроне раскладки привязанных
        // скелетов: assign_skeleton проверяет при назначении, но меш инстанса
        // могут подменить после — тогда pick_skeleton молча фолбэкается.
        for a in &self.animators {
            let Some(uid) = a.skeleton_asset else {
                continue;
            };
            let Some(bound) = self.skeleton_assets.get(&uid) else {
                continue;
            };
            let Some(skin) = self.meshes.skin_of(a.mesh) else {
                continue;
            };
            if !super::anim::same_layout(bound, &skin.skeleton)
                && self.skeleton_warned.get(&a.instance) != Some(&uid)
            {
                log::warn!(
                    "скелет «{}» у «{}»: раскладка не совпадает со скелоном \
                     скина «{}» — регдолл/NLA на скелоне скина (ретаргет — \
                     отдельная задача)",
                    self.skeleton_paths
                        .get(&uid)
                        .map(String::as_str)
                        .unwrap_or("?"),
                    self.instances
                        .get(a.instance)
                        .map(|o| o.name.as_str())
                        .unwrap_or("?"),
                    skin.skeleton.name,
                );
                self.skeleton_warned.insert(a.instance, uid);
            }
        }
        let play_event_base = self.play_events.len();
        let mut frame_anim_events: Vec<AnimEventFired> = Vec::new();
        // Кривые параметров (51g): шина кадра для боевого слоя (треки
        // значений играющих клипов — вес хитбокса удара и т.п.).
        let mut frame_anim_curves: Vec<AnimCurveFired> = Vec::new();
        // Авто-переходы машины (Этап B): «запись доиграла» — (инстанс,
        // запись, клип, next). Детект в цикле (свежие времена контроллера),
        // применение после — play_machine_anim берёт &mut self.
        let mut machine_pending: Vec<super::MachineEnded> = Vec::new();
        for animator in &mut self.animators {
            if !self
                .instances
                .get(animator.instance)
                .is_some_and(|o| o.enabled)
            {
                continue;
            }
            // Скраб превью секвенции (Э11): затронутые аниматоры не тикают —
            // позу задаёт seek панели, а не время/шины. Play их будит.
            if !self.playing
                && self.seq_scrub_active
                && self.seq_scrub_instances.contains(&animator.instance)
            {
                continue;
            }
            // Цели поз-модификаторов (32a): мир → пространство скелета,
            // цели-сущности — по позиции на этот кадр.
            if !animator.controller.modifiers.is_empty() {
                let inv = self.instances[animator.instance]
                    .instance
                    .transform
                    .inverse();
                let own = animator.instance;
                animator.controller.resolve_targets(
                    &inv,
                    |id| {
                        self.instances
                            .iter()
                            .find(|o| o.id == id)
                            .map(|o| o.instance.transform.w_axis.truncate())
                    },
                    |p| floor_below_except(&self.instances, &self.meshes, own, p),
                );
            }
            if let Some(skin) = self.meshes.skin_of(animator.mesh) {
                // Эффективный скелет оценки (привязанный .gskel/.gesk при
                // совпадении раскладки — иначе скелон скина): гейт скоростей
                // и пины обязаны биндиться к тем же костям, что поза в extract.
                let skel = super::anim::pick_skeleton(
                    animator
                        .skeleton_asset
                        .and_then(|u| self.skeleton_assets.get(&u))
                        .map(|s| &**s),
                    &skin.skeleton,
                );
                // Авто-параметр speed (32d): планарная скорость сущности по
                // факту прошлого кадра (transform − prev_transform), м/с.
                let speed = if dt > 0.0 {
                    let inst = &self.instances[animator.instance];
                    let d = inst.instance.transform.w_axis.truncate()
                        - inst.instance.prev_transform.w_axis.truncate();
                    (d.x * d.x + d.z * d.z).sqrt() / dt
                } else {
                    0.0
                };
                animator.controller.auto_speed = speed;
                // Машина (.geam), Этап F4: параметры машины драйвят оси
                // активных спейсов-записей слоя (по имени оси) — ДО тика:
                // solve() возьмёт свежие anim_params. Чужие спейсы слоя
                // не трогаем. Свободная функция с раздобленными полями.
                super::machine_sync_space_params(&self.machines, &self.meshes, animator);
                animator
                    .controller
                    .update(&skin.clips, &skin.blend_spaces, dt, &self.sync_groups);
                // NLA-плейбек (.genla): фазовые часы композиции; длина —
                // length_frames/fps ассета, по краю — луп (как у клипов).
                if let Some(pb) = &mut animator.nla {
                    if pb.playing {
                        pb.time += dt * pb.speed;
                        let len = self
                            .nla_assets
                            .get(&pb.asset)
                            .map(|a| a.length_frames as f32 / a.fps.max(1) as f32)
                            .unwrap_or(0.0);
                        if len > 0.0 && pb.time >= len {
                            pb.time %= len;
                        }
                    }
                    // Фейд рантайм-целей ИК (цель «скрипт»): активные
                    // разгоняются к 1.0, снятые дотикают до 0.0 и удаляются.
                    // Удалённая нода-цель снимает оверрайд (отвод вместо
                    // молчаливого пропуска).
                    if !pb.ik_overrides.is_empty() {
                        for o in pb.ik_overrides.values_mut() {
                            if o.active {
                                if let graphon_render::nla::NlaIkTarget::Entity { node, .. } =
                                    &o.target
                                {
                                    if !self.instances.iter().any(|w| &w.name == node) {
                                        o.active = false;
                                    }
                                }
                            }
                            let want = if o.active { 1.0 } else { 0.0 };
                            let speed = if o.active {
                                graphon_render::nla::IK_TARGET_FADE_IN
                            } else {
                                graphon_render::nla::IK_TARGET_FADE_OUT
                            };
                            o.weight = if want > o.weight {
                                (o.weight + speed * dt).min(want)
                            } else {
                                (o.weight - speed * dt).max(want)
                            };
                        }
                        pb.ik_overrides.retain(|_, o| o.active || o.weight > 0.0);
                    }
                    // Скорости костей для скоростного гейта шума: дельта
                    // позы контроллера (до NLA) к прошлому кадру. Пины
                    // FeetLock-стрипов: захват на входе в окно. Поза
                    // контроллера считается один раз, если нужен хоть
                    // один из двух.
                    let (needs_speeds, needs_pins) =
                        self.nla_assets.get(&pb.asset).map_or((false, false), |a| {
                            (
                                a.lanes.iter().any(|l| {
                                    l.strips.iter().any(|s| {
                                        s.kind == graphon_render::nla::NlaKind::Noise
                                            && s.noise.speed_ref > 0.0
                                    })
                                }),
                                a.lanes.iter().any(|l| {
                                    l.strips.iter().any(|s| {
                                        s.kind == graphon_render::nla::NlaKind::Ik
                                            && matches!(
                                                s.target,
                                                graphon_render::nla::NlaIkTarget::Pin { .. }
                                            )
                                    })
                                }),
                            )
                        });
                    if needs_speeds || needs_pins {
                        let pose =
                            animator
                                .controller
                                .local_pose(&skin.clips, &skin.blend_spaces, skel);
                        if needs_speeds && dt > 0.0 {
                            if let Some(prev) = &pb.prev_pose {
                                pb.bone_speeds.clear();
                                if let Some(asset) = self.nla_assets.get(&pb.asset) {
                                    for lane in &asset.lanes {
                                        let Some(j) = skel.joint_index_of(&lane.bone) else {
                                            continue;
                                        };
                                        let (Some(a), Some(b)) = (prev.get(j), pose.get(j)) else {
                                            continue;
                                        };
                                        let v = (b.t - a.t).length() / dt;
                                        pb.bone_speeds.insert(lane.bone.clone(), v);
                                    }
                                }
                            }
                            pb.prev_pose = Some(pose.clone());
                        }
                        if needs_pins {
                            if let Some(asset) = self.nla_assets.get(&pb.asset) {
                                capture_nla_pins(
                                    &self.instances,
                                    &self.meshes,
                                    animator.instance,
                                    skel,
                                    pb,
                                    asset,
                                    &pose,
                                );
                            }
                        }
                    }
                }
                // Морф-веса (51d): слитый по слоям кадр аниматора → инстанс
                // (свод — как в evaluate(): Overwrite — lerp к слою,
                // Additive — прибавка, кламп [0..1]); меш без морфов даёт
                // пустой список (снимок рисуется обычным draw).
                let morph_count = self
                    .meshes
                    .try_asset(animator.mesh)
                    .and_then(|a| a.morphs.as_ref())
                    .map(|m| m.deltas.len())
                    .unwrap_or(0);
                let mut merged: Vec<f32> = Vec::new();
                for layer in animator.controller.layers() {
                    if morph_count == 0 {
                        break;
                    }
                    if layer.weight <= 1e-4 {
                        continue;
                    }
                    let lm = layer
                        .controller
                        .morph_weights_frame(&skin.clips, &skin.blend_spaces);
                    if lm.is_empty() {
                        continue;
                    }
                    if merged.len() < lm.len() {
                        merged.resize(lm.len(), 0.0);
                    }
                    let w = layer.weight;
                    for (o, x) in merged.iter_mut().zip(&lm) {
                        match layer.mode {
                            LayerMode::Overwrite => {
                                *o += (x - *o) * w;
                            }
                            LayerMode::Additive => {
                                *o += x * w;
                            }
                        }
                    }
                }
                for x in merged.iter_mut() {
                    *x = x.clamp(0.0, 1.0);
                }
                self.instances[animator.instance].instance.morph_weights =
                    if morph_count > 0 { merged } else { Vec::new() };
                // Root motion (32c/33c): дельта корня клипа × yaw сущности →
                // трансформ. Поворот применяем до транляции (сменяемое
                // решение): зашитая траектория «повернул и пошёл» — дельта
                // едет по новому yaw. Только Play (редактор аниматоры не
                // тикает — сущность не уезжает из-под гизмо). Масштаб
                // сохраняется, velocity честный через prev_transform
                // (как bg_translate). Этап D: флаг root_motion записи
                // машины глушит применение (источник корня мапится в запись
                // по имени клипа/спейса базового слоя; чужой контент —
                // как раньше).
                if self.playing
                    && (animator.controller.root_delta != Vec3::ZERO
                        || animator.controller.root_yaw_delta.abs() > 1e-6)
                {
                    let suppressed = animator
                        .controller
                        .root_motion_source_name(&skin.clips, &skin.blend_spaces)
                        .map(|src| {
                            let name = match &src {
                                graphon_render::anim::RootMotionSource::Clip(n)
                                | graphon_render::anim::RootMotionSource::Space(n) => n,
                            };
                            super::machine_root_motion_suppressed(
                                &self.machines,
                                &self.meshes,
                                animator,
                                name,
                            )
                        })
                        .unwrap_or(false);
                    let root_scale = self
                        .ragdolls
                        .get(&animator.instance)
                        .map(crate::world::ragdoll::root_motion_scale)
                        .unwrap_or(1.0);
                    if !suppressed && root_scale > 1e-4 {
                        let o = &mut self.instances[animator.instance];
                        let (s, r, t) = o.instance.transform.to_scale_rotation_translation();
                        let yaw = r.to_euler(glam::EulerRot::YXZ).0;
                        let dyaw = animator.controller.root_yaw_delta * root_scale;
                        let r_new = glam::Quat::from_rotation_y(dyaw) * r;
                        let delta = glam::Quat::from_rotation_y(yaw + dyaw)
                            * (animator.controller.root_delta * root_scale);
                        let m = glam::Mat4::from_scale_rotation_translation(s, r_new, t + delta);
                        o.instance.prev_transform = o.instance.transform;
                        o.local = m;
                        o.instance.transform = m;
                    }
                }
                // Машина (.geam), Этап B: «запись доиграла» — событие в шину
                // кадра + заявка на авто-переход по полю next (применение
                // после цикла). Свободная функция с раздобленными полями:
                // здесь `&self` целиком занят `&mut self.animators`.
                for ended in super::machine_ended_clips(&self.machines, &self.meshes, animator) {
                    if let Some(entity) = self.instances.get(ended.instance).map(|o| o.id) {
                        self.play_events.push(GameEvent::MachineFinished {
                            entity,
                            entry: ended.entry.clone(),
                        });
                    }
                    machine_pending.push(ended);
                }
                // Машина (.geam), Этап E: маркеры записей — пересечение
                // времени границей кадра (у лупа — каждый круг). Книжка
                // seen живёт в playback; свободная функция с раздобленными
                // полями — как у machine_ended_clips.
                for (inst, entry_name, marker_name) in
                    super::machine_marker_hits(&self.machines, &self.meshes, animator)
                {
                    if let Some(entity) = self.instances.get(inst).map(|o| o.id) {
                        self.play_events.push(GameEvent::MachineMarker {
                            entity,
                            entry: entry_name,
                            marker: marker_name,
                        });
                    }
                }
                if let Some(entity) = self
                    .instances
                    .get(animator.instance)
                    .filter(|o| o.enabled && o.footsteps.is_some() && o.component_kind_enabled(&crate::scene::ComponentKind::FootstepEmitter))
                    .map(|o| o.id)
                {
                    super::footsteps::collect_footstep_animation(
                        &self.machines,
                        &self.meshes,
                        animator,
                        &self.sync_groups,
                        entity,
                        dt,
                        &mut self.footsteps,
                    );
                }
                // Кривые параметров (51g) — шина кадра независимо от
                // событий кадра (кривая есть каждый кадр жизни клипа).
                frame_anim_curves.extend(animator.controller.take_curves());
                let events = animator.controller.take_events();
                if events.is_empty() {
                    continue;
                }
                let entity = self.instances.get(animator.instance).map(|o| o.id);
                for fired in events {
                    if let Some(entity) = entity {
                        self.play_events.push(GameEvent::Anim {
                            entity,
                            layer: fired.layer as u32,
                            clip: fired.clip as u32,
                        });
                        // Именованный маркер обычного клипа (без машины).
                        // Общий fixed-мост ниже передаёт событие обоим расписаниям.
                        if !fired.event.name.is_empty() {
                            self.play_events.push(GameEvent::Custom {
                                name: format!("anim-marker:{}", fired.event.name),
                                sender: entity,
                                target: 0,
                                f32: fired.clip as f32,
                                flag: false,
                                vec3: self.instances[animator.instance]
                                    .instance
                                    .transform
                                    .w_axis
                                    .truncate()
                                    .to_array(),
                                entity,
                            });
                        }
                        // Этап E: клип — источник записи машины — тот же
                        // факт дублируется с именем записи (фильтр ноды
                        // «Машина: событие клипа» по именам, а не индексу
                        // клипа; клипы внутри спейсов не маршрутизируются).
                        if let Some(entry) = super::machine_event_record(
                            &self.machines,
                            &self.meshes,
                            animator,
                            &fired,
                        ) {
                            self.play_events.push(GameEvent::MachineAnimEvent {
                                entity,
                                entry,
                                event: fired.event.name.clone(),
                            });
                        }
                    }
                    frame_anim_events.push(fired);
                }
            }
        }
        if self.play_bg.iter().any(|p| {
            matches!(
                p.plan.schedule,
                crate::behavior_graph::BgSchedule::Fixed
                    | crate::behavior_graph::BgSchedule::FixedPre
            )
        }) {
            let fixed = self.play_events[play_event_base..]
                .iter()
                .map(bg_event_of)
                .collect::<Vec<_>>();
            self.play_fixed_events.extend(fixed);
        }
        self.anim_events = frame_anim_events;
        self.anim_curves = frame_anim_curves;
        // Этап D: условные переходы графа состояний — до авто-next Этапа B:
        // условие есть явный приоритет; аниматор, перешедший по условию,
        // авто-переход в этом кадре пропускает.
        let mut condition_moved: Vec<usize> = Vec::new();
        for request in super::machine_transition_requests(
            &self.machines,
            &self.meshes,
            &mut self.animators,
            &self.instances,
            dt,
            &self.sync_groups,
        ) {
            if let Some(entity) = self.instances.get(request.instance).map(|o| o.id) {
                self.play_machine_node(
                    entity,
                    request.path.get(1..).unwrap_or(&[]),
                    &request.to,
                    Some(request.transition),
                );
                condition_moved.push(request.instance);
            }
        }
        // Этап B: авто-переходы машины — отметка «конец обработан» в книжке
        // playback + вход в запись next (вход по её fade_in, выход текущей
        // по её fade_out — семантика play_machine_anim).
        for ended in machine_pending {
            if condition_moved.contains(&ended.instance) {
                continue;
            }
            self.machine_apply_auto_next(&ended);
        }
        for ev in &self.anim_events {
            self.anim_event_log.push_front((self.time_s, ev.clone()));
        }
        self.anim_event_log.truncate(32);
        // Частицы (этап 17): матрицы эмиттеров (attach-хозяин × локальный
        // offset), базис камеры кадра — и шаг симуляции в кадр снапшота.
        // Флаг выключает и симуляцию, и рендер (кадр пуст).
        if self.particles_enabled {
            let matrices = self.particle_matrices();
            let view = self.view_basis();
            self.particle_sim.update_into(
                &self.particles,
                &matrices,
                view,
                &self.textures,
                &self.textures_data,
                &self.curves,
                dt,
                &mut self.particle_frame,
            );
        } else {
            self.particle_frame.records.clear();
            self.particle_frame.draws.clear();
        }
        // Визуальные скрипты Play (этап 23b): события кадра → exec-проход.
        if self.playing {
            self.alife_frame(dt);
        }
        self.tick_time_of_day(dt);
        if self.playing || self.weather_preview {
            self.weather_runtime.advance(dt);
        }
        self.play_bg_before_physics(dt);
        // Ragdoll: снимок аним-поз костей кадра для переноса импульса при
        // будущей активации (скорость кости = (now − prev)/dt; снимок
        // ПОСЛЕ play_bg_tick — активация в кадре N+1 увидит позу кадра N
        // и не нулевой dt; ПЕРЕД play_physics_step, пока позы не смешаны).
        if !self.ragdolls.is_empty() {
            let poses: Vec<(usize, Vec<Mat4>)> = self
                .ragdolls
                .keys()
                .filter_map(|idx| self.anim_bone_worlds(*idx).map(|w| (*idx, w)))
                .collect();
            for (idx, worlds) in poses {
                if let Some(rd) = self.ragdolls.get_mut(&idx) {
                    rd.prev_bone_worlds = Some((worlds, self.time_s));
                }
            }
        }
        // Физика Play (этап 22): фиксированный шаг 1/60 аккумулятором,
        // результат — обратно в трансформы корневых объектов (prev = старый
        // кадр, velocity/TAA честные).
        self.play_physics_step(dt);
        // Ground checks use the latest physics body positions, not the
        // previous frame's collision snapshot.
        self.update_foot_placements(dt);
        // Camera LateUpdate читает те же render-позы целей, которые уйдут
        // в extract: follow не отстаёт от интерполированного персонажа.
        self.play_camera_render_models = self.play_render_models();
        self.play_camera_bg_tick_and_finish(dt);
        self.play_camera_render_models.clear();
        // Секвенция (`.geseq`): после физики и камерных скриптов, до
        // финального recompute — позы/камеры/свойства перекрывают графы.
        self.sequence_update(dt);

        // Композиция иерархии: прикрепленные к прыгуну объекты едут с ним
        // каждый кадр (prev детей честно считается от prev родителя).
        self.recompute_hierarchy();
        self.update_deformable_animation(dt);
        self.process_footsteps();

        // FX (этап 46): истёкшие трейсеры/вспышки — вон (после тика
        // скриптов: нода Weapon спавнит трейсер своим временем).
        if self.playing && !self.play_fx.is_empty() {
            let t = self.play_time_s;
            let expired: Vec<u64> = self
                .play_fx
                .iter()
                .filter(|(_, dead)| *dead <= t)
                .map(|(id, _)| *id)
                .collect();
            self.play_fx.retain(|(_, dead)| *dead > t);
            for id in expired {
                self.remove_gameplay_object(id);
            }
        }
        // Write-through позы Play в активную камеру-сущность (35b, как в
        // Unity/Unigine: поведение двигает ноду камеры — она видна в
        // аутлайнере/иконках во время Play). Stop откатит снимком: cameras
        // в WorldSnapshot.
        if self.playing {
            self.sync_play_camera_to_node();
        }
    }

    /// Шаг физической симуляции Play (этап 22): аккумулятор фиксированного
    /// шага (1/60, не больше 4 шагов за кадр — спираль смерти мимо), затем
    /// синк трансформов тел в объекты. Пауза мира замораживает и физику.
    pub(crate) fn play_physics_step(&mut self, dt: f32) {
        if self.play_physics.is_none() {
            return;
        }
        const FIXED: f32 = PLAY_FIXED_DT;
        self.physics_accum = (self.physics_accum + dt).min(FIXED * 4.0);
        let has_fixed = self.play_bg.iter().any(|p| {
            matches!(
                p.plan.schedule,
                crate::behavior_graph::BgSchedule::Fixed
                    | crate::behavior_graph::BgSchedule::FixedPre
            )
        });
        let mut fixed_collisions = Vec::new();
        while self.physics_accum >= FIXED {
            if has_fixed {
                // Один id→local по инстансам за fixed-проход вместо
                // entity_local_parent_of (поиск по id) на каждый fixed-граф.
                // Записи по одной на граф, дубликаты допустимы — как раньше.
                self.index_fixed_objects();
                let mut previous = std::mem::take(&mut self.play_fixed_previous);
                previous.extend(
                    self.play_bg
                        .iter()
                        .filter(|p| {
                            matches!(
                                p.plan.schedule,
                                crate::behavior_graph::BgSchedule::Fixed
                                    | crate::behavior_graph::BgSchedule::FixedPre
                            )
                        })
                        .filter_map(|p| {
                            self.fixed_object_index(p.entity)
                                .map(|index| self.instances[index].local)
                                // Не-инстанс сущность (свет/камера/пустышка) — редкий путь.
                                .or_else(|| self.entity_local_parent_of(p.entity).map(|(l, _)| l))
                                .map(|local| (p.entity, local))
                        }),
                );
                self.play_fixed_previous = previous;
            }
            // Один latched ввод и одна шина событий для обеих фаз.
            // PrePhysics кладёт силы до solver, PostPhysics видит шаг после него.
            let mut fixed_events = std::mem::take(&mut self.play_fixed_events);
            let fixed_time = self.play_time_s - (self.physics_accum - FIXED);
            let pre = self.play_fixed_bg_tick(
                crate::behavior_graph::BgSchedule::FixedPre,
                FIXED,
                fixed_time,
                &mut fixed_events,
            );
            if self.paused {
                self.play_fixed_events.extend(fixed_events);
                break;
            }
            // Drive bones without physics authority from the latest
            // animator pose BEFORE the fixed solver. Dynamic bones keep
            // their physical state and remain constrained to moving parents.
            if !self.ragdolls.is_empty() {
                let animated: Vec<(usize, Vec<Mat4>)> = self
                    .ragdolls
                    .keys()
                    .copied()
                    .filter_map(|idx| self.anim_bone_worlds(idx).map(|p| (idx, p)))
                    .collect();
                if let Some(phys) = self.play_physics.as_mut() {
                    for (idx, worlds) in animated {
                        if let Some(rd) = self.ragdolls.get(&idx) {
                            crate::world::ragdoll::follow_animation(rd, &worlds, phys);
                        }
                    }
                }
            }
            self.step_vehicle_winch(FIXED);
            if let Some(phys) = self.play_physics.as_mut() {
                phys.step(FIXED);
                phys.write_deformable_colliders(&mut self.play_deformable_colliders);
                let events = phys.take_collision_events();
                for event in &events {
                    if event.kind == graphon_physics::ContactEventKind::Started {
                        self.emit_contact_surface_sound(event);
                        self.vehicle_resource_impact(event.a, event.impulse, event.point);
                        self.vehicle_resource_impact(event.b, event.impulse, event.point);
                    }
                }
                fixed_collisions.extend(events);
            }
            self.physics_accum -= FIXED;
            let post = self.play_fixed_bg_tick(
                crate::behavior_graph::BgSchedule::Fixed,
                FIXED,
                fixed_time,
                &mut fixed_events,
            );
            if pre || post {
                self.play_fixed_input_state.end_frame();
            }
            if self.paused {
                break;
            }
        }
        let Some(phys) = self.play_physics.as_mut() else {
            return;
        };
        // Синхронизируем только Dynamic: поза Static у ядра неизменна,
        // Kinematic — собственность скриптов (move_character — запросный
        // контроллер), синк возвращал бы их на стартовую позу (игрок
        // замирал на спавне).
        // Ragdoll (В2-15): активные куклы пишут костные позы из тел —
        // дальше extract подменяет ими анимационную позу в палитре.
        if !self.ragdolls.is_empty() {
            let rags: Vec<usize> = self.ragdolls.keys().copied().collect();
            for idx in rags {
                let node_world = self
                    .instances
                    .get(idx)
                    .map(|o| o.instance.transform)
                    .unwrap_or(glam::Mat4::IDENTITY);
                let rd = self.ragdolls.get_mut(&idx).expect("ключ из ключей");
                if rd.active {
                    rd.blend =
                        (rd.blend + dt / crate::world::ragdoll::BLEND_IN_SEC).clamp(0.0, 1.0);
                    crate::world::ragdoll::sync_from_physics(rd, phys, node_world);
                    self.ragdoll_poses.insert(idx, rd.pose.clone());
                } else if rd.recovering {
                    // Hold the last physical pose and fade it out.
                    if crate::world::ragdoll::advance_recovery(rd, dt) {
                        self.ragdoll_poses.remove(&idx);
                    }
                }
            }
        }
        let ids = phys.simulated_body_ids();
        // Свежие мировые позы тел (52c): поза тела ядра мировая; поза родителя-
        // тела нужна детям до мутабельного заёма instances.
        let poses: std::collections::HashMap<u64, Mat4> = ids
            .iter()
            .filter_map(|&id| phys.body_transform(id).map(|m| (id, m)))
            .collect();
        // Последнее использование phys: дальше синк в объекты (методы self),
        // NLL отпускает заём play_physics сам.
        fixed_collisions.extend(phys.take_collision_events());
        for ev in fixed_collisions {
            match ev.kind {
                graphon_physics::ContactEventKind::Started => {
                    self.queue_play_event(GameEvent::CollisionStart {
                        a: ev.a,
                        b: ev.b,
                        impulse: ev.impulse,
                    });
                }
                graphon_physics::ContactEventKind::Stopped => {
                    self.queue_play_event(GameEvent::CollisionStop { a: ev.a, b: ev.b });
                }
            }
        }
        for id in ids {
            let Some(&m) = poses.get(&id) else { continue };
            let Some(index) = self.vehicle_object_index(id) else {
                continue;
            };
            let parent = self.instances[index].parent;
            let parent_world = parent.map(|p| self.world_after(p, &poses));
            {
                let o = &mut self.instances[index];
                o.instance.prev_transform = o.instance.transform;
                match parent_world {
                    // Корень: local = мировая. Ребёнок: local = мир_родителя⁻¹
                    // × мировая (recompute_hierarchy идёт сразу после и
                    // докомпонирует instance.transform).
                    None => o.local = m,
                    Some(wp) => o.local = wp.inverse() * m,
                }
                o.instance.transform = m;
            }
        }
        // Начатые столкновения — выше, до синка: шину геймплея (этап 23)
        // скрипты читают на СЛЕДУЮЩЕМ тике (шкип идёт до физики).
    }

    /// Ground-aware feet: raycast the physics world first, then fall back
    /// to the static mesh BVH where no collider exists. Targets are stored
    /// in skeleton coordinates and smoothed across variable frame time;
    /// neither animation clips nor rest skeletons are mutated.
    pub(crate) fn update_foot_placements(&mut self, dt: f32) {
        if !self.playing {
            return;
        }
        let instances = &self.instances;
        let meshes = &self.meshes;
        let ragdolls = &self.ragdolls;
        let bound_skeletons = &self.skeleton_assets;
        let physics = &mut self.play_physics;
        for animator in &mut self.animators {
            let idx = animator.instance;
            let Some(actor) = instances.get(idx) else {
                continue;
            };
            let Some(skin) = meshes.skin_of(animator.mesh) else {
                continue;
            };
            if !actor.enabled || animator.controller.foot_placement.is_empty() {
                continue;
            }
            let skel = super::anim::pick_skeleton(
                animator
                    .skeleton_asset
                    .and_then(|id| bound_skeletons.get(&id))
                    .map(|s| &**s),
                &skin.skeleton,
            );
            let pose = animator
                .controller
                .local_pose(&skin.clips, &skin.blend_spaces, skel);
            let models = skel.model_pose(&pose);
            let world = actor.instance.transform;
            let inv = world.inverse();
            let mask = 0xFFFF;
            let feet = &animator.controller.foot_placement;
            let previous = &animator.controller.foot_targets;
            let mut next = Vec::with_capacity(feet.len());
            for (fi, foot) in feet.iter().enumerate() {
                let old = previous.get(fi).copied().flatten();
                let modeled = models.get(foot.joints[2] as usize);
                let simulated = ragdolls.get(&idx).is_some_and(|rd| {
                    rd.active
                        && rd
                            .weights
                            .get(foot.joints[2] as usize)
                            .copied()
                            .unwrap_or(0.0)
                            > 0.5
                });
                let fresh = if foot.enabled && !simulated {
                    modeled.and_then(|m| {
                        let head = world.transform_point3(m.w_axis.truncate());
                        let rise = foot.max_step.max(0.05);
                        let origin = head + Vec3::Y * rise;
                        let maximum = rise * 2.0;
                        let physics_hit = physics.as_mut().and_then(|phys| {
                            let mut ray_start = origin;
                            let mut remaining = maximum;
                            // One excluded entity id is not enough for
                            // skeletons with many ragdoll rigid bodies.
                            // Advance past their shapes and keep searching
                            // the same ray for the actual walkable surface.
                            for _ in 0..8 {
                                if remaining <= 1e-3 {
                                    break;
                                }
                                let Some((hit_id, toi, normal)) = phys.cast_ray_masked_ex(
                                    ray_start,
                                    Vec3::NEG_Y,
                                    remaining,
                                    mask,
                                    Some(actor.id),
                                ) else {
                                    break;
                                };
                                if !toi.is_finite() || toi < 0.0 {
                                    break;
                                }
                                if hit_id & 0xFFFF_0000_0000_0000 == 0x5247_0000_0000_0000 {
                                    let advance = (toi + 0.015).min(remaining);
                                    ray_start -= Vec3::Y * advance;
                                    remaining -= advance;
                                    continue;
                                }
                                if normal.is_finite() {
                                    return Some((ray_start.y - toi, normal.normalize_or_zero()));
                                }
                                break;
                            }
                            None
                        });
                        let (ground_y, normal) = physics_hit.or_else(|| {
                            foot_surface_below_except(instances, meshes, idx, origin)
                        })?;
                        let slope = foot.slope_limit_deg.clamp(0.0, 89.0);
                        if normal.y < slope.to_radians().cos()
                            || (ground_y - head.y).abs() > rise + 1e-3
                        {
                            return None;
                        }
                        let point_world = Vec3::new(head.x, ground_y + foot.offset, head.z);
                        Some(graphon_render::pose_mod::FootPlacementTarget {
                            point: inv.transform_point3(point_world),
                            normal: inv.transform_vector3(normal).normalize_or_zero(),
                            weight: 1.0,
                        })
                    })
                } else {
                    None
                };
                let rate = 1.0 - (-foot.smoothing.max(0.1) * dt.max(0.0)).exp();
                let value = match (old, fresh) {
                    (Some(mut before), Some(current)) => {
                        before.point = before.point.lerp(current.point, rate);
                        before.normal =
                            before.normal.lerp(current.normal, rate).normalize_or_zero();
                        before.weight = (before.weight + rate).min(1.0);
                        Some(before)
                    }
                    (None, Some(mut current)) => {
                        current.weight = rate;
                        Some(current)
                    }
                    (Some(mut before), None) => {
                        before.weight = (before.weight - rate).max(0.0);
                        (before.weight > 0.01).then_some(before)
                    }
                    (None, None) => None,
                };
                next.push(value);
            }
            animator.controller.foot_targets = next;
        }
    }

    /// Активация/деактивация ragdoll-куклы (В2-15) по id ноды. Активация:
    /// pose-match (тела костей из бинда в текущую позу аниматора) → тела
    /// в dynamic — кукла дальше ведётся физикой, анимация молчит.
    /// Деактивация: тела обратно в kinematic + запись поз выносится —
    /// позы костей снова берутся из аниматора. Возвращает число тел
    /// (0 — нет физики/нет куклы с таким id).
    pub fn set_ragdoll_active(&mut self, node_id: u64, active: bool) -> usize {
        // Pose-match готовим ДО мутабельных заёмов: anim_bone_worlds читает
        // instances/animators/nla_assets (иммутабельный заём всего self).
        // Аниматора нет (нет клипов у скина) — кукла остаётся в бинде,
        // blended-переход отыграет как раньше.
        let match_worlds: Vec<(usize, Vec<Mat4>)> = if self.play_physics.is_some() {
            self.ragdolls
                .iter()
                .filter(|(_, rd)| rd.node_id() == node_id)
                .filter_map(|(idx, _)| self.anim_bone_worlds(*idx).map(|w| (*idx, w)))
                .collect()
        } else {
            Vec::new()
        };
        let Some(phys) = self.play_physics.as_mut() else {
            return 0;
        };
        let now = self.time_s;
        let mut n = 0;
        let mut aligned_nodes = Vec::new();
        for (idx, rd) in self.ragdolls.iter_mut() {
            if rd.node_id() == node_id {
                if active {
                    if rd.active {
                        continue;
                    }
                    if let Some((_, worlds)) = match_worlds.iter().find(|(i, _)| i == idx) {
                        crate::world::ragdoll::match_pose(rd, worlds, phys);
                    }
                    n = crate::world::ragdoll::activate(rd, phys);
                    // Перенос импульса: тела получают скорости костей
                    // анимации (бег/прыжок не обнуляется в момент смерти).
                    if let Some((_, worlds)) = match_worlds.iter().find(|(i, _)| i == idx) {
                        crate::world::ragdoll::transfer_impulse(rd, worlds, now, phys);
                    }
                } else if rd.active {
                    // Put the animation root where the fallen character
                    // currently is, before transitioning to get-up. Moving
                    // the owning transform without recomputing local physics
                    // bones would introduce a one-frame skinning jump.
                    let root_alignment = if rd.blend * rd.weights.first().copied().unwrap_or(0.0)
                        > 0.5
                    {
                        let physics_root = crate::world::ragdoll::simulated_root_position(rd, phys);
                        let animated = match_worlds.iter().find(|(i, _)| i == idx);
                        physics_root.and_then(|(root, physical)| {
                            let before = animated?.1.get(root)?.w_axis.truncate();
                            let delta = physical - before;
                            (delta.is_finite() && delta.length_squared() < 10000.0).then_some(delta)
                        })
                    } else {
                        None
                    };
                    n = crate::world::ragdoll::deactivate(rd, phys);
                    if let Some(delta) = root_alignment {
                        let node_world = self
                            .instances
                            .get(*idx)
                            .map(|o| o.instance.transform)
                            .unwrap_or(Mat4::IDENTITY);
                        let aligned = Mat4::from_translation(delta) * node_world;
                        crate::world::ragdoll::sync_from_physics(rd, phys, aligned);
                        aligned_nodes.push((*idx, aligned));
                    }
                    if rd.recovering {
                        self.ragdoll_poses.insert(*idx, rd.pose.clone());
                    } else {
                        self.ragdoll_poses.remove(idx);
                    }
                }
            }
        }
        // Apply root translations after the physics/ragdoll borrows end.
        // Child objects must keep their parent-relative transform.
        for (idx, aligned) in aligned_nodes {
            let parent_transform = self
                .instances
                .get(idx)
                .and_then(|o| o.parent)
                .and_then(|id| self.instances.iter().find(|other| other.id == id))
                .map(|other| other.instance.transform);
            if let Some(object) = self.instances.get_mut(idx) {
                object.local = parent_transform.map_or(aligned, |p| p.inverse() * aligned);
                object.instance.transform = aligned;
                object.instance.prev_transform = aligned;
            }
        }
        n
    }

    /// Recover from physical simulation into an explicit get-up animation
    /// clip. The ragdoll-to-animation pose transition runs in parallel to
    /// the clip crossfade; clients may omit this and call
    /// set_ragdoll_active(node_id, false) to resume current locomotion.
    pub fn recover_ragdoll_with_clip(
        &mut self,
        node_id: u64,
        getup_clip: &str,
    ) -> Result<usize, String> {
        let idx = self
            .ragdolls
            .iter()
            .find(|(_, rd)| rd.node_id() == node_id)
            .map(|(i, _)| *i)
            .ok_or("у объекта нет Ragdoll")?;
        let animator = self
            .animators
            .iter()
            .find(|a| a.instance == idx)
            .ok_or("аниматор не найден")?;
        let skin = self
            .meshes
            .skin_of(animator.mesh)
            .ok_or("нет скелетного меша")?;
        let clip = skin
            .clips
            .iter()
            .position(|c| c.name == getup_clip)
            .ok_or_else(|| format!("клип восстановления «{getup_clip}» не найден"))?;
        let count = self.set_ragdoll_active(node_id, false);
        if count == 0 {
            return Err("нет активной физической куклы".into());
        }
        if let Some(animator) = self.animators.iter_mut().find(|a| a.instance == idx) {
            animator.controller.play_on(0, clip, 0.15);
        }
        Ok(count)
    }

    /// Enable partial physical animation for a named joint. Set weight
    /// between 0 and 1; zero returns the joint to animation while other
    /// ragdoll bodies continue simulating. Calls during Play only.
    pub fn set_ragdoll_bone_weight(&mut self, node_id: u64, bone: &str, weight: f32) -> bool {
        if !self.playing || !weight.is_finite() {
            return false;
        }
        let Some((&idx, rd)) = self.ragdolls.iter().find(|(_, rd)| rd.node_id() == node_id) else {
            return false;
        };
        let Some(joint) = rd.names.iter().position(|name| name == bone) else {
            return false;
        };
        let animated = self.anim_bone_worlds(idx);
        let Some(phys) = self.play_physics.as_mut() else {
            return false;
        };
        let Some(rd) = self.ragdolls.get_mut(&idx) else {
            return false;
        };
        let updated =
            crate::world::ragdoll::set_joint_weight(rd, phys, joint, weight, animated.as_deref());
        if updated {
            if rd.recovering {
                self.ragdoll_poses.insert(idx, rd.pose.clone());
            }
        }
        updated
    }

    /// Query the current per-joint physics influence for editor sliders
    /// and gameplay scripts. None means no ragdoll or unknown bone.
    pub fn ragdoll_bone_weight(&self, node_id: u64, bone: &str) -> Option<f32> {
        let rd = self.ragdolls.values().find(|rd| rd.node_id() == node_id)?;
        let joint = rd.names.iter().position(|name| name == bone)?;
        rd.weights.get(joint).copied()
    }

    /// Set all joints of a hierarchical subtree to the same physics weight.
    /// Useful for ragdoll upper-body hits while legs remain animated.
    pub fn set_ragdoll_subtree_weight(
        &mut self,
        node_id: u64,
        root_bone: &str,
        weight: f32,
    ) -> usize {
        let Some(rd) = self.ragdolls.values().find(|rd| rd.node_id() == node_id) else {
            return 0;
        };
        let Some(root) = rd.names.iter().position(|n| n == root_bone) else {
            return 0;
        };
        let mut joints = Vec::new();
        for joint in 0..rd.parents.len() {
            let mut cursor = joint as i32;
            while cursor >= 0 {
                if cursor as usize == root {
                    joints.push(rd.names[joint].clone());
                    break;
                }
                cursor = rd.parents[cursor as usize];
            }
        }
        joints
            .into_iter()
            .filter(|name| self.set_ragdoll_bone_weight(node_id, name, weight))
            .count()
    }

    /// Мировые позы костей инстанса из аниматора (pose-match ragdoll при
    /// активации): та же оценка, что в extract перед сборкой палитры
    /// (контроллер слоёв + NLA-композиция), без рендер-части.
    pub(crate) fn anim_bone_worlds(&self, idx: usize) -> Option<Vec<Mat4>> {
        self.deformable_bone_worlds(idx, false)
    }

    // Ragdoll pose matching intentionally uses animation-only; deformables
    // need the final visual pose after NLA and physical pose blending.
    fn deformable_bone_worlds(&self, idx: usize, final_pose: bool) -> Option<Vec<Mat4>> {
        let o = self.instances.get(idx)?;
        let skin = self.meshes.skin_of(o.instance.mesh)?;
        let Some(a) = self.animators.iter().find(|a| a.instance == idx) else {
            return final_pose.then(|| {
                skin.skeleton
                    .model_pose(&skin.skeleton.rest_local)
                    .iter()
                    .map(|m| o.instance.transform * m)
                    .collect()
            });
        };
        // Тот же эффективный скелет, что в extract (поза для pose-match
        // обязана совпадать с рендер-позой побайтово).
        let skel = crate::world::anim::pick_skeleton(
            a.skeleton_asset
                .and_then(|u| self.skeleton_assets.get(&u))
                .map(|s| &**s),
            &skin.skeleton,
        );
        let mut merged = a
            .controller
            .local_pose(&skin.clips, &skin.blend_spaces, skel);
        if let Some(pb) = &a.nla {
            if let Some(asset) = self.nla_assets.get(&pb.asset) {
                // Тот же резолвер ИК-целей, что в extract (поза костей
                // для pose-match должна совпадать с рендер-позой).
                let ik_resolver = |strip: &str, t: &graphon_render::nla::NlaIkTarget| {
                    crate::world::nla::resolve_nla_ik_target(self, idx, t, strip, &pb.pins)
                };
                let ctx = graphon_render::nla::NlaEvalContext {
                    skeleton: skel,
                    clips: &skin.clips,
                    bone_speeds: Some(&pb.bone_speeds),
                    ik_target: Some(&ik_resolver),
                    ik_overrides: Some(&pb.ik_overrides),
                };
                let frame = pb.time * asset.fps as f32;
                graphon_render::nla::apply_to_pose(asset, &mut merged, frame, &ctx);
            }
        }
        if final_pose {
            if let (Some(rp), Some(rd)) = (self.ragdoll_poses.get(&idx), self.ragdolls.get(&idx)) {
                let weights = if rd.recovering {
                    &rd.recovery_weights
                } else {
                    &rd.weights
                };
                crate::world::ragdoll::blend_pose_weighted(&mut merged, rp, rd.blend, weights);
            }
        }
        Some(
            skel.model_pose(&merged)
                .iter()
                .map(|m| o.instance.transform * m)
                .collect(),
        )
    }

    pub(crate) fn requires_deformable_pose(&self, entity: u64) -> bool {
        self.deformable_play.as_ref().is_some_and(|state| {
            state.entities.values().any(|active| {
                active
                    .components
                    .animation
                    .as_ref()
                    .is_some_and(|binding| binding.target_entity == entity)
            })
        })
    }

    pub(crate) fn reset_deformable_animation(&mut self, entity: u64) {
        let Some(state) = self.deformable_play.as_ref() else {
            return;
        };
        // A teleport of any parent also moves its attachments. Traverse the
        // actual scene hierarchy with cycle protection rather than index IDs.
        let affected = |mut id: u64| {
            let mut visited = std::collections::BTreeSet::new();
            while visited.insert(id) {
                if id == entity {
                    return true;
                }
                let Some(parent) = self.parent_of_id(id) else {
                    break;
                };
                id = parent;
            }
            false
        };
        let ids: Vec<u64> = state
            .entities
            .iter()
            .filter_map(|(&id, active)| {
                (affected(id)
                    || active
                        .components
                        .animation
                        .as_ref()
                        .is_some_and(|b| affected(b.target_entity))
                    || active
                        .components
                        .attachments
                        .iter()
                        .any(|a| affected(a.target_entity)))
                .then_some(id)
            })
            .collect();
        let state = self.deformable_play.as_mut().expect("live Play state");
        for id in ids {
            let epoch = state.animation_epochs.entry(id).or_default();
            *epoch = epoch.wrapping_add(1);
        }
    }

    pub(crate) fn reset_deformable_animator(&mut self, instance: usize) {
        if let Some(id) = self.instances.get(instance).map(|o| o.id) {
            self.reset_deformable_animation(id);
        }
    }

    /// Collect final world-space targets once after hierarchy, animation and
    /// ragdoll updates. Stable entity IDs and bone names survive index changes.
    fn update_deformable_animation(&mut self, dt: f32) {
        use graphon_deform::animation::{AnimationFrame, AnimationSample};
        let Some(state) = self.deformable_play.as_ref() else {
            return;
        };
        let mut poses = std::collections::BTreeMap::new();
        for active in state.entities.values() {
            let Some(binding) = &active.components.animation else {
                continue;
            };
            if poses.contains_key(&binding.target_entity) {
                continue;
            }
            let pose = self
                .instances
                .iter()
                .position(|o| o.id == binding.target_entity)
                .and_then(|i| {
                    let skin = self.meshes.skin_of(self.instances[i].instance.mesh)?;
                    let worlds = self.deformable_bone_worlds(i, true)?;
                    if worlds.len() != skin.skeleton.names.len() {
                        return None;
                    }
                    let mut bones = std::collections::BTreeMap::new();
                    for (name, world) in skin.skeleton.names.iter().zip(worlds) {
                        if bones.insert(name.clone(), world).is_some() {
                            return None;
                        }
                    }
                    Some(bones)
                });
            poses.insert(binding.target_entity, pose);
        }
        let transforms: std::collections::BTreeMap<_, _> = self
            .instances
            .iter()
            .map(|o| (o.id, o.instance.transform))
            .chain(self.groups.iter().map(|g| (g.id, g.transform)))
            .collect();
        let state = self.deformable_play.as_mut().expect("live Play state");
        for (&id, active) in &state.entities {
            let Some(asset) = &active.asset else {
                continue;
            };
            if active.components.animation.is_none() && active.components.attachments.is_empty() {
                continue;
            }
            if !transforms.contains_key(&id) {
                state.animation_frames.remove(&id);
                continue;
            }
            let sample = (|| -> Result<AnimationSample, String> {
                let vertices = asset.mesh().rest_positions.len();
                let mut sample = if let Some(binding) = &active.components.animation {
                    binding.sample(
                        poses
                            .get(&binding.target_entity)
                            .and_then(Option::as_ref)
                            .ok_or("animated target missing or skeleton ambiguous")?,
                        vertices,
                    )?
                } else {
                    AnimationSample::empty(vertices)
                };
                for a in &active.components.attachments {
                    let transform = transforms
                        .get(&a.target_entity)
                        .ok_or("attachment target missing")?;
                    sample.set_soft_attachment(
                        a.vertex,
                        transform.transform_point3(Vec3::from_array(a.local_offset)),
                        a.stiffness,
                    )?;
                }
                Ok(sample)
            })();
            match sample {
                Ok(sample) => {
                    let epoch = *state.animation_epochs.entry(id).or_default();
                    let frame =
                        AnimationFrame::next(state.animation_frames.get(&id), sample, dt, epoch);
                    state.animation_frames.insert(id, frame);
                    state.animation_errors.remove(&id);
                }
                Err(error) => {
                    if state.animation_errors.get(&id) != Some(&error) {
                        log::warn!("deformable animation {id}: {error}");
                    }
                    state.animation_errors.insert(id, error);
                    if state.animation_frames.remove(&id).is_some() {
                        let epoch = state.animation_epochs.entry(id).or_default();
                        *epoch = epoch.wrapping_add(1);
                    }
                }
            }
        }
    }

    /// Мир сущности ПОСЛЕ шага физики (52c): симулируемое тело — свежая
    /// поза из poses; остальное — компоновка local по цепочке родителей
    /// (статическая прослойка между двумя телами тоже едет). Глубина > 32
    /// (цикл в родителях) — идентичность, не виснем.
    fn world_after(&self, id: u64, poses: &std::collections::HashMap<u64, Mat4>) -> Mat4 {
        self.world_after_depth(id, poses, 0)
    }

    fn world_after_depth(
        &self,
        id: u64,
        poses: &std::collections::HashMap<u64, Mat4>,
        depth: usize,
    ) -> Mat4 {
        if depth > 32 {
            return Mat4::IDENTITY;
        }
        if let Some(&m) = poses.get(&id) {
            return m;
        }
        if let Some(o) = self.instances.iter().find(|o| o.id == id) {
            return match o.parent {
                None => o.local,
                Some(p) => self.world_after_depth(p, poses, depth + 1) * o.local,
            };
        }
        if let Some(g) = self.groups.iter().find(|g| g.id == id) {
            return match g.parent {
                None => g.local,
                Some(p) => self.world_after_depth(p, poses, depth + 1) * g.local,
            };
        }
        Mat4::IDENTITY
    }

    /// События геймплея кадра (этап 23) и очистка шины.
    pub fn drain_game_events(&mut self) -> Vec<GameEvent> {
        std::mem::take(&mut self.play_events)
    }

    /// Опубликовать пользовательское событие графов (связь .geb) из кода:
    /// те же «провода», что у ноды «Отправить событие» — ловит «При событии»
    /// (target 0 — broadcast всем). Живёт шину кадра: до тика кадра, а при
    /// отправке из тика — до конца тика (накопление play_bg_tick).
    /// Событие попадает в покадровую и fixed-очереди один раз. Каждый
    /// потребитель дренирует свою копию независимо.
    pub(crate) fn queue_play_event(&mut self, event: GameEvent) {
        crate::component_cpu::add(crate::component_cpu::Count::Events, 1);
        if let GameEvent::Custom {
            name,
            sender,
            target,
            ..
        } = &event
        {
            log::trace!(target: "gameplay", "{:.3} #{sender} -> #{target} {name}", self.play_time_s);
        }
        self.queue_fixed_bg_event(bg_event_of(&event));
        self.play_events.push(event);
    }

    fn queue_fixed_bg_event(&mut self, event: crate::behavior_graph::BgEvent) {
        if self.play_bg.iter().any(|p| {
            matches!(
                p.plan.schedule,
                crate::behavior_graph::BgSchedule::Fixed
                    | crate::behavior_graph::BgSchedule::FixedPre
            )
        }) {
            self.play_fixed_events.push(event);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn post_event(
        &mut self,
        name: &str,
        target: u64,
        f32: f32,
        flag: bool,
        vec3: [f32; 3],
        entity: u64,
    ) {
        self.queue_play_event(GameEvent::Custom {
            name: name.to_string(),
            sender: 0,
            target,
            f32,
            flag,
            vec3,
            entity,
        });
    }

    /// Спавн простого объекта из геймплея (API поведений, этап 23):
    /// процедурный меш + трансформ (+ физическое тело в Play).
    /// Вне undo (игровая логика) — снимок Play откатит. Возвращает id.
    pub fn spawn_gameplay_object(
        &mut self,
        name: &str,
        mesh: &str,
        transform: Mat4,
        physics: Option<graphon_physics::BodyParams>,
    ) -> u64 {
        let id = new_scene_id();
        let obj = WorldObject {
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            grass: None,
            scatter: None,
            id,
            name: name.to_string(),
            parent: None,
            ragdoll: false,
            tags: Vec::new(),
            layer: 0,
            local: transform,
            physics,
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: Vec::new(),
            enabled: true,
            instance: MeshInstance {
                lod_override: None,
                sg_params: BTreeMap::new(),
                material_params: BTreeMap::new(),
                material_asset: 0,
                mesh: crate::scene::resolve_mesh(&self.meshes, mesh),
                transform,
                prev_transform: transform,
                material: graphon_render::snapshot::MaterialSnapshot::default(),
                transparent: false,
                cast_shadows: true,
                surface_mats: std::collections::BTreeMap::new(),
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
                reflection_probes: Default::default(),
                reflection_probe_anchor: 0,
            },

            canvas: None,
        };
        if let (Some(phys), Some(params)) = (self.play_physics.as_mut(), obj.physics) {
            phys.add_body(id, &params, transform);
        }
        self.instances.push(obj);
        self.note_instance_inserted(self.instances.len() - 1);
        self.materialize_surface_materials();
        self.recompute_hierarchy();
        self.touch();
        if let Err(e) = self.alife_register_spawn(&[id], transform.w_axis.truncate()) {
            log::warn!("{e}");
            self.remove_gameplay_object(id);
            return 0;
        }
        id
    }

    /// Спавн точечного света из геймплея (нода SpawnLight): корень
    /// иерархии, без прожектора и теней (атлас точечных — под авторские).
    /// Вне undo (игровая логика) — снимок Play откатит. Возвращает id.
    pub fn spawn_gameplay_light(
        &mut self,
        pos: Vec3,
        color: Vec3,
        intensity: f32,
        radius: f32,
    ) -> u64 {
        let id = new_scene_id();
        let local = Mat4::from_translation(pos);
        self.lights.push(crate::world::PointLight {
            id,
            name: format!("Свет (скрипт) {}", id % 1000),
            color,
            intensity: intensity.max(0.0),
            radius: radius.max(0.1),
            local,
            transform: local,
            ..Default::default()
        });
        self.recompute_hierarchy();
        self.touch();
        if let Err(e) = self.alife_register_spawn(&[id], pos) {
            log::warn!("{e}");
            self.remove_gameplay_object(id);
            return 0;
        }
        id
    }

    /// Спавн FX-объекта (этап 46): трейсер/вспышка — светящийся меш,
    /// деспавнится сам по истечении lifetime (сек игрового времени).
    /// Вне Play — no-op (FX живут только в игре). Возвращает id или None.
    pub fn spawn_fx_object(
        &mut self,
        name: &str,
        mesh: &str,
        transform: Mat4,
        lifetime: f32,
    ) -> Option<u64> {
        if !self.playing {
            return None;
        }
        let id = self.spawn_gameplay_object(name, mesh, transform, None);
        let obj = self.instances.iter_mut().find(|o| o.id == id)?;
        obj.instance.material.emissive_intensity = 3.0;
        obj.instance.cast_shadows = false;
        self.play_fx
            .push((id, self.play_time_s + lifetime.max(0.0)));
        Some(id)
    }

    /// Позиция тела физики Play (панель/тесты). None — вне Play / нет тела.
    pub fn physics_body_position(&self, id: u64) -> Option<Vec3> {
        self.play_physics.as_ref()?.body_position(id)
    }

    /// Число тел физического мира Play (панель). 0 — вне Play.
    pub fn physics_body_count(&self) -> usize {
        self.play_physics.as_ref().map_or(0, |p| p.len())
    }

    // ─── Боевой слой (этап 45): урон, теги, хитскан ────────────────────────

    /// Чтение f32-переменной графа сущности по имени (боевая система на
    /// переменных): ноды Damage/Heal/GetHealth читают «hp» цели. Нет графа,
    /// переменной или тип не тот — None (сущность вне боевой системы).
    /// shortcut: linear scan play_bg; если сущностей с графами станет
    /// сотни+ — завести HashMap<entity, idx>.
    pub fn bg_var_f32(&self, entity: u64, name: &str) -> Option<f32> {
        let p = self.play_bg.iter().find(|p| p.entity == entity)?;
        let i = crate::behavior_graph::BgRuntime::var_index(&p.plan, name)?;
        match p.rt.vars.get(i) {
            Some(crate::behavior_graph::BgValue::F32(v)) => Some(*v),
            _ => None,
        }
    }

    /// Переменная графа сущности любого типа по имени (клон значения).
    /// shortcut: linear scan play_bg — как у bg_var_f32.
    pub fn bg_var(&self, entity: u64, name: &str) -> Option<crate::behavior_graph::BgValue> {
        let p = self.play_bg.iter().find(|p| p.entity == entity)?;
        let i = crate::behavior_graph::BgRuntime::var_index(&p.plan, name)?;
        p.rt.vars.get(i).cloned()
    }

    /// Запись переменной графа сущности любого типа (тип обязан совпасть
    /// с объявленным — предупреждает случайную смену сорта переменной).
    pub fn bg_set_var(
        &mut self,
        entity: u64,
        name: &str,
        value: crate::behavior_graph::BgValue,
    ) -> bool {
        let Some(p) = self.play_bg.iter_mut().find(|p| p.entity == entity) else {
            return false;
        };
        let Some(i) = crate::behavior_graph::BgRuntime::var_index(&p.plan, name) else {
            return false;
        };
        match p.rt.vars.get_mut(i) {
            Some(slot) if slot.ty() == value.ty() => {
                *slot = value;
                true
            }
            _ => false,
        }
    }

    /// Запись f32-переменной графа сущности по имени. Контракт как у чтения
    /// — false, если графа/переменной/тип не тот.
    pub fn bg_set_var_f32(&mut self, entity: u64, name: &str, value: f32) -> bool {
        let Some(p) = self.play_bg.iter_mut().find(|p| p.entity == entity) else {
            return false;
        };
        let Some(i) = crate::behavior_graph::BgRuntime::var_index(&p.plan, name) else {
            return false;
        };
        match p.rt.vars.get_mut(i) {
            Some(slot @ crate::behavior_graph::BgValue::F32(_)) => {
                *slot = crate::behavior_graph::BgValue::F32(value);
                true
            }
            _ => false,
        }
    }

    /// Стартовые значения переменных заспавненному актёру (нода SpawnObject,
    /// поле params): тот же контракт, что у script_params .ges — неизвестное
    /// имя или чужой тип: warn, переменная остаётся со стартовым значением.
    pub fn bg_set_spawn_params(
        &mut self,
        id: u64,
        params: &std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
    ) {
        let Some(p) = self.play_bg.iter_mut().find(|p| p.entity == id) else {
            log::warn!("spawn params: у {id} нет скрипта — params проигнорированы");
            return;
        };
        for (name, value) in params {
            match crate::behavior_graph::BgRuntime::var_index(&p.plan, name) {
                None => log::warn!("spawn params: переменной «{name}» нет в графе"),
                Some(i) => {
                    if p.rt.vars[i].ty() == value.ty() {
                        p.rt.vars[i] = value.clone();
                    } else {
                        log::warn!("spawn params: «{name}»: тип {:?} не совпал", value.ty());
                    }
                }
            }
        }
    }

    /// Есть ли тег у сущности (любого типа). include_children — матч по
    /// префиксу иерархии («ai.enemy» захватывает «ai.enemy.ranged»).
    pub fn has_tag(&self, id: u64, tag: &str, include_children: bool) -> bool {
        self.tags_of(id).map_or(false, |tags| {
            tags.iter()
                .any(|t| crate::project::tag_matches(tag, t, include_children))
        })
    }

    /// Все сущности с тегом (любого типа), в порядке: объекты → огни →
    /// камеры → пустышки → эмиттеры → частицы → декали → пост-вольюмы.
    /// Прямой скан без кэша — для вызовов из контекстов без &mut
    /// (data-eval нод); горячие пути Play идут через find_by_tag_cached.
    pub fn find_by_tag(&self, tag: &str, include_children: bool) -> Vec<u64> {
        let mut out = Vec::new();
        macro_rules! scan {
            ($($vec:ident),*) => {
                $(for o in &self.$vec {
                    if o
                        .tags
                        .iter()
                        .any(|t| crate::project::tag_matches(tag, t, include_children))
                    {
                        out.push(o.id);
                    }
                })*
            };
        }
        scan!(
            instances,
            lights,
            cameras,
            groups,
            emitters,
            particles,
            decals,
            post_volumes
        );
        out
    }

    /// Кэшированный find_by_tag: результат валиден, пока не сдвинулась
    /// tag_version (бамп на любой правке тегов/деспавне/restore). Chase и
    /// прочие пер-кадровые запросы одного тега не ресанят сцену.
    pub fn find_by_tag_cached(&mut self, tag: &str, include_children: bool) -> Vec<u64> {
        let key = (tag.to_string(), include_children);
        if let Some((v, ids)) = self.tag_cache.get(&key) {
            if *v == self.tag_version {
                return ids.clone();
            }
        }
        let ids = self.find_by_tag(tag, include_children);
        self.tag_cache.insert(key, (self.tag_version, ids.clone()));
        ids
    }

    /// Соседи из пространственной сетки, а не полного сканирования тегов
    /// каждым агентом. Сетка перестраивается лениво один раз на play_time.
    pub fn bg_nearby_entities(
        &mut self,
        pos: glam::Vec3,
        radius: f32,
        tag: &str,
        include_children: bool,
    ) -> Vec<u64> {
        fn cell(p: glam::Vec3) -> (i32, i32, i32) {
            (
                (p.x / 2.0).floor() as i32,
                (p.y / 2.0).floor() as i32,
                (p.z / 2.0).floor() as i32,
            )
        }
        if self.bg_spatial_stamp != self.play_time_s {
            // instance.transform — уже композированный мир (recompute_hierarchy):
            // прямой доступ вместо world_transform_of (поиск по id) на каждый инстанс.
            let entries: Vec<_> = self
                .instances
                .iter()
                .filter(|o| o.enabled)
                .map(|o| {
                    let p = o.instance.transform.w_axis.truncate();
                    (cell(p), o.id, p)
                })
                .collect();
            self.bg_spatial.clear();
            for (key, id, p) in entries {
                self.bg_spatial.entry(key).or_default().push((id, p));
            }
            self.bg_spatial_stamp = self.play_time_s;
        }
        let (cx, cy, cz) = cell(pos);
        let reach = (radius / 2.0).ceil() as i32;
        let r2 = radius * radius;
        let mut out = Vec::new();
        for dz in -reach..=reach {
            for dy in -reach..=reach {
                for dx in -reach..=reach {
                    let Some(candidates) = self.bg_spatial.get(&(cx + dx, cy + dy, cz + dz)) else {
                        continue;
                    };
                    for &(id, p) in candidates {
                        if (p - pos).length_squared() <= r2
                            && self.has_tag(id, tag, include_children)
                        {
                            out.push(id);
                        }
                    }
                }
            }
        }
        out
    }

    /// Дать тег сущности любого типа (нода AddTag). bool — тег реально
    /// добавлен (повторный дать тот же — false). Бампит tag_version.
    pub fn add_tag(&mut self, id: u64, tag: &str) -> bool {
        self.warn_unknown_tag_once(tag);
        let Some(tags) = self.tags_of_mut(id) else {
            return false;
        };
        if tags.iter().any(|t| t == tag) {
            return false;
        }
        tags.push(tag.to_string());
        self.tag_version += 1;
        true
    }

    /// Снять тег с сущности (нода RemoveTag). bool — тег был и снят.
    pub fn remove_tag(&mut self, id: u64, tag: &str) -> bool {
        let Some(tags) = self.tags_of_mut(id) else {
            return false;
        };
        let before = tags.len();
        tags.retain(|t| t != tag);
        if tags.len() == before {
            return false;
        }
        if tag == "vehicle.occupied" {
            self.vehicle_drivetrain_commands.remove(&id);
        }
        self.tag_version += 1;
        true
    }

    /// Warn один раз за сессию: тег не в словаре проекта (закрытый реестр
    /// — AddTag с опечаткой даст пусто).
    fn warn_unknown_tag_once(&mut self, tag: &str) {
        let known = self.project.tags.iter().any(|r| r == tag);
        if !known && self.tag_warned.insert(tag.to_string()) {
            log::warn!("behavior: тег «{tag}» не в словаре проекта — запросы дадут пусто");
        }
    }

    /// Скан нод загруженных .geb: теги вне словаря проекта (и не системные)
    /// — warn один раз за сессию на тег. Закрытый реестр: опечатка в ноде
    /// молча даёт пустой результат, автор должен увидеть причину сразу
    /// при загрузке, а не в отладке Play.
    pub(crate) fn warn_unknown_graph_tags(&mut self) {
        let mut local: std::collections::HashSet<String> = Default::default();
        for g in self.behavior_graphs.values() {
            for node in &g.nodes {
                // Теговые параметры видов: avoid_tag пустой — «выкл», не
                // предупреждаем.
                let keys: &[&str] = match node.kind.as_str() {
                    "has-tag" | "find-by-tag" | "add-tag" | "remove-tag" => &["tag"],
                    "find-target" => &["target_tag"],
                    "chase" => &["target_tag", "avoid_tag"],
                    "move-to" => &["avoid_tag"],
                    _ => &[],
                };
                for key in keys {
                    let t = node.param_str(key);
                    if t.is_empty() {
                        continue;
                    }
                    let include_children = node.param_bool("include_children", false);
                    let known = self
                        .project
                        .tags
                        .iter()
                        .any(|r| crate::project::tag_matches(t, r, include_children));
                    if !known {
                        local.insert(t.to_string());
                    }
                }
            }
        }
        for t in local {
            if self.tag_warned.insert(t.clone()) {
                log::warn!(
                    "behavior: тег «{t}» не в словаре проекта — HasTag/FindByTag/FindTarget/Chase/MoveTo дадут пусто"
                );
            }
        }
    }

    /// Скомпилированный план .geb по uid (ленивый кеш bg_plans): назначение
    /// скриптов и нода «Вызвать граф» делят один Arc — компиляция раз на граф.
    pub(crate) fn bg_plan(
        &mut self,
        uid: u64,
    ) -> Option<std::sync::Arc<crate::behavior_graph::BgPlan>> {
        if let Some(p) = self.bg_plans.get(&uid) {
            return Some(p.clone());
        }
        let g = self.behavior_graphs.get(&uid)?.clone();
        let mut plan = g
            .compile_with(&crate::behavior_graph::bg_registry(), self)
            .map_err(|e| {
                log::warn!("play: скрипт «{}»: {e}", g.name);
            })
            .ok()?;
        // Отладчик, пробуждение по готовым путям и кеши адресуют реальный
        // UID ассета, а не нулевой placeholder компилятора.
        plan.plan_uid = uid;
        let plan = std::sync::Arc::new(plan);
        self.bg_plans.insert(uid, plan.clone());
        Some(plan)
    }

    pub(super) fn start_assigned_graphs(
        &mut self,
        id: u64,
        uids: Vec<u64>,
        params: &BTreeMap<String, crate::behavior_graph::BgValue>,
    ) {
        if self.vehicle_object_index(id).is_some() {
            self.sync_object_components(id);
        } else {
            for uid in uids { self.start_component_graph(id,uid,0,params); }
        }
    }

    /// Назначить .geb заспавненной сущности (этап 47): загрузка + компиляция
    /// + запись в play_bg немедленно — актёр тикается со следующего кадра.
    pub fn attach_behavior(&mut self, id: u64, path: &str) -> Result<(), String> {
        if self.simulation_behavior_assignment_locked(id) {
            return Err("Behavior representation is suspended or transitioning".into());
        }
        let uid = self.load_behavior_graph(path)?;
        self.bg_plan(uid).ok_or_else(|| format!("{path}: граф не компилируется"))?;
        if let Some(idx)=self.vehicle_object_index(id) {
            if !self.instances[idx].behavior_graph.contains(&uid) {
                self.instances[idx].add_component(crate::scene::ComponentKind::BehaviorGraph,
                    Some(uid), &Default::default())?;
            }
            self.sync_object_components(id);
        } else if !self.play_bg.iter().any(|p|p.entity==id && p.graph_uid==uid) {
            if !self.start_component_graph(id,uid,0,&Default::default()) {
                return Err(format!("{path}: граф не компилируется"))
            }
        }
        Ok(())
    }

    /// Есть ли назначенный и скомпилированный скрипт у сущности (тесты).
    pub fn has_behavior(&self, id: u64) -> bool {
        self.play_bg.iter().any(|p| p.entity == id)
    }

    /// Снимок трассировки отладчика по инстансам графа (uid .geb) — оверлей
    /// панели скрипта клонирует его на кадр (viewer не держит &World).
    /// Заполняет также переменные/точки остановки/стек (watch-окно).
    pub fn bg_debug_snapshot(&self, graph_uid: u64) -> crate::behavior_graph::BgDebugSnapshot {
        use crate::behavior_graph::BgInstanceSnapshot;
        let mut snap = crate::behavior_graph::BgDebugSnapshot {
            play_time: self.play_time_s,
            ..Default::default()
        };
        for p in &self.play_bg {
            if p.graph_uid != graph_uid {
                continue;
            }
            let name = self
                .instances
                .iter()
                .find(|o| o.id == p.entity)
                .map(|o| o.name.clone())
                .or_else(|| {
                    self.cameras
                        .iter()
                        .find(|c| c.id == p.entity)
                        .map(|c| c.name.clone())
                })
                .or_else(|| {
                    self.lights
                        .iter()
                        .find(|l| l.id == p.entity)
                        .map(|l| l.name.clone())
                })
                .or_else(|| {
                    self.groups
                        .iter()
                        .find(|g| g.id == p.entity)
                        .map(|g| g.name.clone())
                })
                .unwrap_or_else(|| format!("#{}", p.entity));
            // Переменные инстанса: имена из графа (объявленные + неявные
            // слоты сигнатуры, тот же порядок, что у BgRuntime::from_graph).
            let vars: Vec<(String, crate::behavior_graph::BgValue)> = p
                .plan
                .graph
                .combined_var_names()
                .iter()
                .cloned()
                .zip(p.rt.vars.iter().cloned())
                .collect();
            let bps = if graph_uid != 0 {
                self.behavior_debug.breakpoints_of(graph_uid)
            } else {
                Vec::new()
            };
            // Стек вызовов: если этот инстанс остановлен — корень + кадры
            // из сохранённого продолжения (CallSub — подграф RunGraph).
            let stack = if p.rt.suspend.is_some() {
                let rel = self
                    .behavior_graph_paths
                    .get(&graph_uid)
                    .cloned()
                    .unwrap_or_default();
                let mut stack = vec![crate::behavior_graph::BgStackFrame {
                    rel: rel.clone(),
                    name: p.plan.graph.name.clone(),
                    entity: p.entity,
                    node: p.rt.suspend.as_ref().map(|s| s.resume.node()).unwrap_or(0),
                }];
                if let Some(crate::behavior_graph::BgResume::CallSub {
                    path, name, node, ..
                }) = p.rt.suspend.as_ref().map(|s| s.resume.clone())
                {
                    stack.push(crate::behavior_graph::BgStackFrame {
                        rel: path,
                        name,
                        entity: p.entity,
                        node,
                    });
                }
                stack
            } else {
                Vec::new()
            };
            snap.instances.push(BgInstanceSnapshot {
                entity: p.entity,
                name,
                tick: p.rt.trace.tick,
                perf: p.rt.perf,
                fired: p.rt.trace.fired.clone(),
                pin_values: p.rt.trace.pin_values.clone(),
                events: p.rt.trace.events.iter().copied().collect(),
                vars,
                breakpoints: bps,
                stack,
            });
        }
        snap
    }

    /// Построить закладку остановки: сработавшая точка → снимок переменных
    /// + стек. Вызывается из play_bg_tick при обнаружении rt.suspend.
    fn build_halt(&mut self, entry: &crate::world::PlayBg, entity: u64) {
        let Some(susp) = entry.rt.suspend.clone() else {
            return;
        };
        let uid = entry.plan.plan_uid;
        let rel = self
            .behavior_graph_paths
            .get(&uid)
            .cloned()
            .unwrap_or_default();
        let bp = match &susp.resume {
            crate::behavior_graph::BgResume::WalkFrom { from_node, .. }
            | crate::behavior_graph::BgResume::Delay(from_node) => self
                .behavior_debug
                .breakpoints_of(uid)
                .into_iter()
                .find(|b| b.node == *from_node)
                .unwrap_or(crate::behavior_graph::BgBreakpoint {
                    node: *from_node,
                    var: String::new(),
                    value: crate::behavior_graph::BgValue::F32(0.0),
                }),
            crate::behavior_graph::BgResume::CallSub { node, .. } => self
                .behavior_debug
                .breakpoints_of(uid)
                .into_iter()
                .find(|b| b.node == *node)
                .unwrap_or(crate::behavior_graph::BgBreakpoint {
                    node: *node,
                    var: String::new(),
                    value: crate::behavior_graph::BgValue::F32(0.0),
                }),
        };
        let vars: Vec<(String, crate::behavior_graph::BgValue)> = entry
            .plan
            .graph
            .combined_var_names()
            .iter()
            .cloned()
            .zip(entry.rt.vars.iter().cloned())
            .collect();
        let mut stack = vec![crate::behavior_graph::BgStackFrame {
            rel: rel.clone(),
            name: entry.plan.graph.name.clone(),
            entity,
            node: bp.node,
        }];
        if let crate::behavior_graph::BgResume::CallSub {
            path, name, node, ..
        } = &susp.resume
        {
            stack.push(crate::behavior_graph::BgStackFrame {
                rel: path.clone(),
                name: name.clone(),
                entity,
                node: *node,
            });
        }
        self.behavior_debug.set_halt(
            (uid != 0).then_some(uid),
            rel,
            entry.plan.graph.name.clone(),
            bp,
            vars,
            stack,
        );
    }

    /// Тип физического тела сущности (тесты/диагностика). None — тела нет.
    pub fn body_kind(&self, id: u64) -> Option<graphon_physics::BodyKind> {
        self.play_physics.as_ref()?.body_kind_of(id)
    }

    /// Капсула ли коллайдер сущности (тесты). false — тела нет.
    pub fn collider_is_capsule(&self, id: u64) -> bool {
        self.play_physics
            .as_ref()
            .map_or(false, |p| p.collider_is_capsule(id))
    }

    /// Декаль попадания (этап 48): тёмный кружок в точке хита, ось Y
    /// базиса — по нормали. Оживают только последние 64 — декали не
    /// должны копиться бесконечно (снимок Play откатит и их).
    pub fn spawn_hit_decal(&mut self, point: Vec3, normal: Vec3) {
        // Кап пула игровых декалей = капу рендера (50a): storage-буфер
        // снимает смысл малого лимита, снимок Play всё равно откатит.
        const MAX_DECALS: usize = graphon_render::snapshot::MAX_DECALS;
        let snapshot =
            crate::world::stain_on_surface(point, normal, 0.12, Vec3::splat(0.05), 0.85, 0.9);
        let model = snapshot.model;
        let id = crate::scene::new_scene_id();
        self.decals.push(DecalNode {
            tags: Vec::new(),
            id,
            parent: None,
            local: model,
            snapshot,
            material: None,
        });
        while self.decals.len() > MAX_DECALS {
            self.decals.remove(0);
        }
        self.touch();
    }

    /// Хитскан (этап 45): луч по телам физического мира Play — стены,
    /// мишени, враги. Возвращает (сущность, дистанция, нормаль). Из
    /// скриптов зовётся нодой `Raycast`; игрок-капсула телом не является —
    /// в него рейкаст не попадает (враги бьют по дистанции).
    pub fn cast_ray(&mut self, origin: Vec3, dir: Vec3, max_toi: f32) -> Option<(u64, f32, Vec3)> {
        self.play_physics.as_mut()?.cast_ray(origin, dir, max_toi)
    }

    /// Хитскан с учётом слоёв (ПР3): маска луча — строка матрицы слоя
    /// стрелка (сущность shooter), его тело исключается (луч из своей
    /// капсулы не попадает в себя). Нет тела мира Play — как обычный луч.
    pub fn cast_ray_layered(
        &mut self,
        origin: Vec3,
        dir: Vec3,
        max_toi: f32,
        shooter: u64,
    ) -> Option<(u64, f32, Vec3)> {
        let layer = self
            .instances
            .iter()
            .find(|o| o.id == shooter)
            .map(|o| o.layer)
            .unwrap_or(0);
        let mask = self.project.layer_bitmask(layer);
        self.play_physics
            .as_mut()?
            .cast_ray_masked_ex(origin, dir, max_toi, mask, Some(shooter))
    }

    // ─── Play mode (этап 21c/d): камера-сущность, ввод, снимок мира ──────

    pub(super) fn active_scene_path(&self) -> &str {
        self.play_scene_path.as_deref().unwrap_or(&self.scene_path)
    }

    /// Вход в Play: сцена тикает как игра, рендер — из активной камеры.
    /// Поза Play: из активной камеры-сущности, без неё — из текущей позы
    /// редактора (Play можно жать сразу, не спавня камеру). Снимок мира
    /// для отката берёт редактор ([`World::snapshot`]) ДО вызова.
    pub fn start_play(&mut self) {
        self.start_play_with_simulation(true);
    }

    pub(super) fn start_play_with_simulation(&mut self, initialize_simulation: bool) {
        if self.playing {
            return;
        }
        self.audio_source_transport.clear();
        self.playing = true;
        self.weather_runtime = self.weather.runtime();
        self.weather_preview = false;
        self.time_state = self.time_of_day.clock.initial_state();
        self.time_overrides = Default::default();
        self.initialize_mechanism_states();
        self.deformable_load_error = None;
        // Ignore components whose nodes were deleted in Edit and may still
        // live in the undo history. They cannot create hidden physics bodies.
        let live_deformable_ids: std::collections::BTreeSet<u64> = self
            .instances
            .iter()
            .map(|v| v.id)
            .chain(self.groups.iter().map(|v| v.id))
            .chain(self.cameras.iter().map(|v| v.id))
            .chain(self.lights.iter().map(|v| v.id))
            .chain(self.decals.iter().map(|v| v.id))
            .chain(self.emitters.iter().map(|v| v.id))
            .chain(self.particles.iter().map(|v| v.id))
            .chain(self.post_volumes.iter().map(|v| v.id))
            .chain(self.fog_volume_nodes.iter().map(|v| v.id))
            .chain(self.reflection_probe_nodes.iter().map(|v| v.id))
            .collect();
        let authored_deformables: std::collections::BTreeMap<_, _> = self
            .deformable_scene
            .iter()
            .filter(|(id, _)| live_deformable_ids.contains(id))
            .map(|(&id, components)| (id, components.clone()))
            .collect();
        let deformable_transforms: std::collections::BTreeMap<_, _> = self
            .instances
            .iter()
            .map(|o| (o.id, o.instance.transform))
            .chain(self.groups.iter().map(|g| (g.id, g.transform)))
            .collect();
        self.deformable_play =
            match crate::deformable_assets::DeformablePlayState::instantiate_with_transforms(
                &authored_deformables,
                &self.assets,
                &deformable_transforms,
            ) {
                Ok(state) => Some(state),
                Err(error) => {
                    log::error!("deformable Play initialization: {error}");
                    self.deformable_load_error = Some(error);
                    None
                }
            };
        // Each deforming entity requires a distinct raster MeshId, but
        // static topology/index data remain interned by the Global Mesh
        // Atlas. Fork only when a scene object actually has a GPU deformable
        // authoring component. Source geometry remains unchanged.
        self.play_deformable_mesh_aliases.clear();
        self.play_deformable_original_meshes = None;
        let fork_plan: Vec<_> = self
            .instances
            .iter()
            .filter(|o| {
                self.deformable_scene
                    .get(&o.id)
                    .is_some_and(|component| component.has_simulator())
            })
            .map(|o| (o.id, o.instance.mesh))
            .collect();
        if !fork_plan.is_empty() {
            self.play_deformable_original_meshes = Some(Arc::clone(&self.meshes));
        }
        for (entity, source_mesh) in fork_plan {
            match Arc::make_mut(&mut self.meshes).fork_for_deformation(source_mesh, entity) {
                Ok(forked_mesh) => {
                    if let Some(object) = self.instances.iter_mut().find(|o| o.id == entity) {
                        object.instance.mesh = forked_mesh;
                        self.play_deformable_mesh_aliases
                            .insert(entity, source_mesh);
                    }
                }
                Err(error) => {
                    log::warn!("deformable object {entity}: mesh isolation failed: {error}");
                }
            }
        }
        self.vehicle_telemetry.clear();
        self.vehicle_resources.clear();
        self.vehicle_drivetrain_commands.clear();
        self.vehicle_advanced = Default::default();
        // Preview time and events belong to the editor snapshot restored by Stop.
        self.sync_groups = Default::default();
        self.anim_events.clear();
        self.anim_curves.clear();
        for animator in &mut self.animators {
            animator.controller.restart_playback();
            if let Some(nla) = &mut animator.nla {
                nla.time = 0.;
                nla.prev_pose = None;
                nla.bone_speeds.clear();
                nla.pins.clear();
            }
            let mut playback = animator.machine.as_mut();
            while let Some(machine) = playback {
                machine.auto_fired.clear();
                machine.exit_seen.clear();
                machine.marker_seen.clear();
                playback = machine.child.as_deref_mut();
            }
        }
        self.reset_play_controls();
        self.rebuild_component_ranges();
        self.interaction_focus = None;
        self.inspect_session = None;
        // Ручной взгляд — новая сессия: скриптовые камеры снова ведут.
        self.play_cam_manual = false;
        self.play_fx.clear();
        // Физический мир (этап 22): тела у всех объектов с payload `physics:`
        // — 52c разрешил и дочерним (поза тела мировая, синк обратно
        // переводит её в local через мир родителя).
        // Реплей (В2-12): обёртка с записью оп-лога ввода — на стопе дамп
        // в artifacts/replay/last.grpl (проигрывание: examples/replay.rs).
        let mut phys = graphon_physics::ReplayWorld::new(self.physics_gravity);
        // Многопоточность ядра (этап 3): конфигурация исполнения — один раз
        // на мир Play, в оп-лог реплея не пишется (поток не меняет результат
        // бит-в-бит). GRAPHON_PHYS_THREADS: нет/0/1 — serial (без MT workers),
        // N — клампится в 2..4.
        phys.set_threads(physics_threads_from_env());
        // Слои коллизий (ПР3): матрица проекта — строки в битмаски ядра;
        // касты и контакты Play её уважают.
        phys.set_layer_masks(self.project.layer_bitmasks());
        let mut bodies = 0usize;
        for o in &self.instances {
            if Self::add_play_object_body(&self.meshes, &mut phys, o, Some(&self.project)) {
                bodies += 1;
            }
        }
        // Ragdoll (В2-15): скин-ноды с флагом ragdoll — кинематик-куклы в
        // бинд-позе скелета (активируются set_ragdoll_active: тела →
        // dynamic, костные позы пишутся из тел каждый кадр). Вне `if
        // bodies > 0`: куклы независимы от тел сущностей (сцена может
        // содержать только куклу).
        self.ragdolls.clear();
        self.ragdoll_poses.clear();
        let ragdoll_plan: Vec<(usize, u64, glam::Mat4, _)> = self
            .instances
            .iter()
            .enumerate()
            .filter(|(_, o)| o.ragdoll && o.enabled)
            .map(|(i, o)| (i, o.id, o.instance.transform, o.instance.mesh))
            .collect();
        for (idx, node_id, node_world, mesh) in ragdoll_plan {
            let Some(skin) = self.meshes.skin_of(mesh) else {
                log::warn!("ragdoll: «{node_id}» — у меша нет скина, кукла не построена");
                continue;
            };
            // Кукла строится по эффективному скелету — тому же, что оценку
            // позы в extract (бленд регдолла в позу — по индексам костей).
            let skel = crate::world::anim::pick_skeleton(
                self.animators
                    .iter()
                    .find(|a| a.instance == idx)
                    .and_then(|a| a.skeleton_asset)
                    .and_then(|u| self.skeleton_assets.get(&u))
                    .map(|s| &**s),
                &skin.skeleton,
            );
            let rd = crate::world::ragdoll::build(node_id, node_world, skel, &mut phys);
            log::info!(
                "play: ragdoll — {} тел из {} костей скелета «{}»",
                rd.num_bodies(),
                skel.num_joints(),
                skel.name
            );
            self.ragdolls.insert(idx, rd);
        }
        if bodies > 0 {
            // Джойнты (52d): обе стороны — тела в мире; связка с отсутствующей
            // стороной (удалённая нода) пропускается с warn.
            for j in &self.physics_joints {
                if !phys.add_joint(j.a, j.b, j.kind, j.anchor_a, j.anchor_b) {
                    log::warn!(
                        "физика: джойнт {}—{} пропущен — нет тела у одной из сторон",
                        j.a,
                        j.b
                    );
                }
            }
        }
        log::info!(
            "play: физика — {bodies} тел, {joints} джойнтов, гравитация {gravity:?}",
            joints = phys.joint_count(),
            gravity = self.physics_gravity
        );
        // Мир ставится ВСЕГДА (В2-15): сцена из одних ragdoll-кукол без
        // тел сущностей (bodies == 0) тоже должна жить в Play.
        phys.write_deformable_colliders(&mut self.play_deformable_colliders);
        self.play_physics = Some(phys);
        self.physics_accum = 0.0;
        self.play_fixed_input_state.release_all();
        self.play_fixed_events.clear();
        self.play_frame_event_base = 0;
        self.bg_grounded.clear();
        self.bg_ground_entity.clear();
        self.footsteps.clear();
        self.bg_air_carrier_velocity.clear();
        // Визуальные скрипты (этап 23b): компиляция назначенных .geb.
        self.play_bg.clear();
        self.play_time_s = 0.0;
        // Отряды: групповой blackboard и заявки слотов — сессия Play.
        self.bg_group_vars.clear();
        self.bg_slots.clear();
        self.nav_requests.clear();
        self.nav_queue.clear();
        self.nav_ready.clear();
        // Фоновый A* из другой Play-сессии не должен попасть в текущий мир.
        for key in self.nav_inflight.values() {
            self.nav_executor.cancel(key);
        }
        self.nav_inflight.clear();
        self.nav_epoch = self.nav_epoch.wrapping_add(1).max(1);
        let _ = self.nav_executor.drain_ready();
        self.nav_paths_processed = 0;
        self.bg_spatial.clear();
        self.bg_spatial_stamp = f32::NEG_INFINITY;
        // Build once at Play entry. Do not reconcile N owners against an already
        // populated scheduler (quadratic), and never scan schemas in frame ticks.
        self.start_object_component_graphs();
        // Скрипты камер (35b): у камер нет enabled — назначенный .geb живёт
        // всегда; поза активной камеры пишется обратно в ноду (write-through).
        let cam_assigned: Vec<(
            u64,
            bool,
            Vec<u64>,
            std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
        )> = self
            .cameras
            .iter()
            .map(|c| {
                (
                    c.id,
                    true,
                    c.behavior_graph.clone(),
                    c.script_params.clone(),
                )
            })
            .collect();
        // Скрипты огней и пустышек (анимация света): enabled нет — живут
        // всегда, как у камер.
        let light_assigned: Vec<(
            u64,
            bool,
            Vec<u64>,
            std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
        )> = self
            .lights
            .iter()
            .map(|l| {
                (
                    l.id,
                    true,
                    l.behavior_graph.clone(),
                    l.script_params.clone(),
                )
            })
            .collect();
        let group_assigned: Vec<(
            u64,
            bool,
            Vec<u64>,
            std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
        )> = self
            .groups
            .iter()
            .map(|g| {
                (
                    g.id,
                    true,
                    g.behavior_graph.clone(),
                    g.script_params.clone(),
                )
            })
            .collect();
        for (id, enabled, uids, params) in cam_assigned
            .into_iter()
            .chain(light_assigned)
            .chain(group_assigned)
        {
            // Disabled-графы компилируются, но планировщик не тикает их
            // до включения (OnStart сработает при первом доступном тике).
            let _ = enabled;
            self.start_assigned_graphs(id, uids, &params);
        }
        if !self.play_bg.is_empty() {
            log::info!(
                "play: визуальных скриптов у {} сущностей",
                self.play_bg.len()
            );
        }
        self.play_cam = match self.play_source_camera() {
            Some(c) => {
                // Взгляд камеры — вдоль −Z (look_at-конвенция trs());
                // decompose отдаёт yaw/pitch/крен относительно этого взгляда.
                let (pos, yaw, pitch, roll) = camera_pose_decompose(c.transform);
                PlayCamera {
                    pos,
                    yaw,
                    pitch,
                    roll,
                }
            }
            None => {
                let eye = self.camera_position();
                let dir = if self.free_cam {
                    camera_dir(self.free_cam_yaw, self.free_cam_pitch)
                } else {
                    (self.camera_target - eye).normalize_or_zero()
                };
                PlayCamera {
                    pos: eye,
                    yaw: dir.z.atan2(dir.x),
                    pitch: dir.y.clamp(-1.0, 1.0).asin(),
                    roll: 0.0,
                }
            }
        };
        self.play_camera_render_models.clear();
        self.play_camera_bg_events.clear();
        self.play_camera_skip_events = 0;
        self.play_vehicle_wheel_visuals.clear();
        self.play_fixed_previous = self
            .play_bg
            .iter()
            .filter(|p| {
                matches!(
                    p.plan.schedule,
                    crate::behavior_graph::BgSchedule::Fixed
                        | crate::behavior_graph::BgSchedule::FixedPre
                )
            })
            .filter_map(|p| {
                self.instances
                    .iter()
                    .find(|o| o.id == p.entity)
                    .map(|o| (o.id, o.local))
            })
            .collect();
        self.play_render_serial = 0;
        *self.play_render_cache.get_mut() = PlayRenderCache::default();
        // Секвенция сцены: плеер на t=0 + кадр/кат/события t=0. После
        // инициализации play_cam — трек активной камеры перекрывает её.
        self.start_sequence_play();
        self.update_deformable_animation(0.0);
        if initialize_simulation {
            self.start_simulation();
        }
        self.bind_time_of_day_source();
        log::info!(
            "play: камера в {:?}, yaw {:.2}, pitch {:.2}{}",
            [
                self.play_cam.pos.x,
                self.play_cam.pos.y,
                self.play_cam.pos.z
            ],
            self.play_cam.yaw,
            self.play_cam.pitch,
            match self.play_source_camera() {
                Some(c) => format!(" (сущность «{}»)", c.name),
                None => " (поза редактора)".to_string(),
            }
        );
    }

    /// Выход из Play: мир восстановит редактор из снимка ([`World::restore`]).
    pub fn stop_play(&mut self) {
        self.graph_cursor_capture = None;
        self.cursor_capture_request = None;
        if !self.playing {
            return;
        }
        self.simulation_session = None;
        self.play_scene_path = None;
        self.alife_region_ui.clear();
        self.audio_source_transport.clear();
        self.playing = false;
        self.component_inputs.clear();
        self.component_property_writes.clear();
        self.weather_runtime = self.weather.runtime();
        self.weather_preview = false;
        self.reset_time_of_day_preview();
        self.time_overrides = Default::default();
        self.deformable_play = None;
        self.deformable_load_error = None;
        for object in &mut self.instances {
            if let Some(original) = self.play_deformable_mesh_aliases.get(&object.id) {
                object.instance.mesh = *original;
            }
        }
        self.play_deformable_mesh_aliases.clear();
        if let Some(originals) = self.play_deformable_original_meshes.take() {
            self.meshes = originals;
        }
        // Реплей (В2-12): дамп оп-лога ввода физики сессии — отладка
        // «почему тело улетело у пользователя»: файл проигрывается
        // раннером graphon_physics (examples/replay.rs) бит-в-бит.
        if let Some(phys) = self.play_physics.as_ref() {
            let path = std::path::Path::new("artifacts/replay/last.grpl");
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            match phys.write_to(path) {
                Ok(()) => log::info!(
                    "play: реплей записана — {} опов ({})",
                    phys.ops().len(),
                    path.display()
                ),
                Err(e) => log::warn!("play: реплей не записана ({path:?}): {e}"),
            }
        }
        // Физический мир и поведения снесены: восстановление трансформов
        // делает World::restore из снимка редактора.
        self.play_physics = None;
        self.play_deformable_colliders.clear();
        self.reset_inspection_without_events();
        self.reset_play_controls();
        self.interaction_focus = None;
        self.physics_accum = 0.0;
        self.stop_sequence_play();
        self.play_render_serial = 0;
        *self.play_render_cache.get_mut() = PlayRenderCache::default();
        self.play_camera_render_models.clear();
        self.play_camera_bg_events.clear();
        self.play_camera_skip_events = 0;
        self.play_fixed_previous.clear();
        self.play_vehicle_wheel_visuals.clear();
        self.ragdolls.clear();
        self.ragdoll_poses.clear();
        self.play_bg.clear();
        self.play_events.clear();
        self.play_fixed_events.clear();
        self.play_frame_event_base = 0;
        self.behavior_debug_draw.clear();
        self.vehicle_telemetry.clear();
        self.vehicle_resources.clear();
        self.vehicle_drivetrain_commands.clear();
        self.vehicle_advanced = Default::default();
        self.play_fixed_input_state.release_all();
        self.bg_grounded.clear();
        self.bg_ground_entity.clear();
        self.footsteps.clear();
        self.bg_air_carrier_velocity.clear();
        // Отряды: групповой blackboard и заявки слотов — сессия Play.
        self.bg_group_vars.clear();
        self.bg_slots.clear();
        self.nav_requests.clear();
        self.nav_queue.clear();
        self.nav_ready.clear();
        // Фоновый A* из другой Play-сессии не должен попасть в текущий мир.
        for key in self.nav_inflight.values() {
            self.nav_executor.cancel(key);
        }
        self.nav_inflight.clear();
        self.nav_epoch = self.nav_epoch.wrapping_add(1).max(1);
        let _ = self.nav_executor.drain_ready();
        self.nav_paths_processed = 0;
        self.bg_spatial.clear();
        self.bg_spatial_stamp = f32::NEG_INFINITY;
        // Очередь удаления и FX — рантайм Play.
        self.play_remove.clear();
        self.play_fx.clear();
        // Звук поведений (37b): лупы гасятся исчезновением из кадра,
        // несыгранные one-shot более не актуальны.
        self.bg_sounds.clear();
        self.play_sound_requests.clear();
        self.pad_rumble_requests.clear();
        // Фейд смены сцены (11-20): недошедший до свопа — гасим (квад
        // снимет rebuild_ui ниже; поле чистим здесь).
        self.scene_fade = None;
        // Игровой UI (Этап 4): рантайм пересобирается из ui_src — мутации
        // нод ui-set-* за сессию Play сброшены, документы дизайнера из
        // ui_src не тронуты (правки «Интерфейса» переживают стоп, как и
        // положено).
        self.rebuild_ui();
        log::info!("play: стоп (восстановление из снимка — редактор)");
    }

    /// Один fixed-проход behavior-графов. Transient-ввод очищается только
    /// после фактического исполнения fixed-графа, а не в конце render frame.
    fn play_fixed_bg_tick(
        &mut self,
        schedule: crate::behavior_graph::BgSchedule,
        dt: f32,
        play_time: f32,
        bg_events: &mut Vec<crate::behavior_graph::BgEvent>,
    ) -> bool {
        if !self.playing {
            return false;
        }
        let input = self.play_fixed_input_state.clone();
        let mut events = Vec::new();
        self.behavior_fixed_active = true;
        let matched = self.play_bg_run_schedule(
            schedule,
            None,
            dt,
            play_time,
            &input,
            &mut events,
            bg_events,
        );
        self.behavior_fixed_active = false;
        matched
    }

    #[allow(dead_code)]
    fn apply_behavior_commands(
        &mut self,
        commands: impl IntoIterator<Item = crate::behavior_graph::BgCommand>,
    ) {
        use crate::behavior_graph::{BgCommand, BgHost};
        for command in commands {
            match command {
                BgCommand::PostEvent(event) => BgHost::post_event(self, event),
                BgCommand::Translate { id, delta } => BgHost::translate(self, id, delta),
                BgCommand::RotateDeg { id, delta_deg } => BgHost::rotate_deg(self, id, delta_deg),
                BgCommand::SetEnabled { id, on } => BgHost::set_enabled(self, id, on),
                BgCommand::SetPosition { id, pos } => BgHost::set_position(self, id, pos),
                BgCommand::CameraLookAt { eye, at } => BgHost::camera_look_at(self, eye, at),
                BgCommand::SetCameraFov { id, fov } => {
                    let _ = BgHost::set_camera_fov(self, id, fov);
                }
                BgCommand::SetEntityVar { id, name, value } => {
                    let _ = BgHost::set_entity_var(self, id, &name, value);
                }
                BgCommand::SetGroupVar { tag, key, value } => {
                    let _ = BgHost::set_group_var(self, &tag, &key, value);
                }
                BgCommand::AddTag { id, tag } => BgHost::add_tag(self, id, &tag),
                BgCommand::RemoveTag { id, tag } => BgHost::remove_tag(self, id, &tag),
                BgCommand::DestroyEntity { id } => BgHost::destroy_entity(self, id),
                BgCommand::PlayAnim {
                    id,
                    clip,
                    layer,
                    fade,
                } => {
                    BgHost::play_anim(self, id, &clip, layer, fade);
                }
                BgCommand::StopAnim { id, clip, fade } => {
                    BgHost::stop_anim(self, id, &clip, fade);
                }
                BgCommand::PlayMachineAnim { id, entry } => {
                    BgHost::play_machine_anim(self, id, &entry);
                }
                BgCommand::StopMachineAnim { id, entry } => {
                    BgHost::stop_machine_anim(self, id, &entry);
                }
                BgCommand::SetMachineFade { scale } => {
                    BgHost::set_machine_fade(self, scale);
                }
                BgCommand::SetMachineParamF32 { id, name, value } => {
                    BgHost::set_machine_param_f32(self, id, &name, value);
                }
                BgCommand::SetMachineParamBool { id, name, value } => {
                    BgHost::set_machine_param_bool(self, id, &name, value);
                }
                BgCommand::StopNla { id } => {
                    BgHost::stop_nla(self, id);
                }
                BgCommand::PlaySection {
                    id,
                    section,
                    layer,
                    fade,
                } => {
                    BgHost::play_section(self, id, section, layer, fade);
                }
                BgCommand::JumpSection { id, section, layer } => {
                    BgHost::jump_section(self, id, section, layer);
                }
                BgCommand::PlayBlendSpace {
                    id,
                    space,
                    layer,
                    fade,
                } => {
                    BgHost::play_blend_space(self, id, space, layer, fade);
                }
                BgCommand::StopBlendSpace { id, space, fade } => {
                    BgHost::stop_blend_space(self, id, space, fade);
                }
                BgCommand::SetAnimParam { id, axis, value } => {
                    BgHost::set_anim_param(self, id, axis, value);
                }
                BgCommand::SetLayerWeight { id, layer, weight } => {
                    BgHost::set_layer_weight(self, id, layer, weight);
                }
                BgCommand::SetRootMotion { id, on } => {
                    BgHost::set_root_motion(self, id, on);
                }
                BgCommand::SetAimTarget { id, target } => {
                    BgHost::set_aim_target(self, id, target);
                }
                BgCommand::SetLookTarget { id, target } => {
                    BgHost::set_look_target(self, id, target);
                }
                BgCommand::SetIkTarget { id, target } => {
                    BgHost::set_ik_target(self, id, target);
                }
                BgCommand::SetNlaIkTarget { id, strip, target } => {
                    BgHost::set_nla_ik_target(self, id, &strip, target);
                }
            }
        }
    }

    fn behavior_world_snapshot(
        &self,
        fields: BgWorldFields,
        mut shared: Arc<crate::behavior_graph::BgWorldSnapshot>,
    ) -> Arc<crate::behavior_graph::BgWorldSnapshot> {
        // With the batch joined, the Arc is unique and no data/control-block
        // allocation is needed in the steady state.
        let snapshot = Arc::make_mut(&mut shared);
        snapshot.active_camera = self.play_source_camera_id().unwrap_or(0);
        snapshot.camera_yaw = self.play_cam.yaw;
        snapshot.gravity_y = self.physics_gravity.y;
        snapshot.camera_ray = Some((
            self.play_cam.pos,
            camera_dir(self.play_cam.yaw, self.play_cam.pitch),
        ));

        let entity_fields = BgWorldFields::POSITION
            .union(BgWorldFields::TRANSFORM)
            .union(BgWorldFields::PARENT)
            .union(BgWorldFields::TAGS);
        if fields.intersects(entity_fields) {
            // Order is stable in the common case; rebuild and prune only when
            // membership/order actually changes (spawn/despawn/reorder).
            let ids = || {
                self.instances
                    .iter()
                    .map(|e| e.id)
                    .chain(self.lights.iter().map(|e| e.id))
                    .chain(self.cameras.iter().map(|e| e.id))
                    .chain(self.groups.iter().map(|e| e.id))
                    .chain(self.emitters.iter().map(|e| e.id))
                    .chain(self.particles.iter().map(|e| e.id))
                    .chain(self.decals.iter().map(|e| e.id))
                    .chain(self.post_volumes.iter().map(|e| e.id))
            };
            if !ids().eq(snapshot.entity_order.iter().copied()) {
                snapshot.entity_order.clear();
                snapshot.entity_order.extend(ids());
                let present: std::collections::HashSet<_> =
                    snapshot.entity_order.iter().copied().collect();
                snapshot.positions.retain(|id, _| present.contains(id));
                snapshot.transforms.retain(|id, _| present.contains(id));
                snapshot.parents.retain(|id, _| present.contains(id));
                snapshot.tags.retain(|id, _| present.contains(id));
            }
            for &id in &snapshot.entity_order {
                if fields.intersects(BgWorldFields::POSITION) {
                    if let Some(position) = self.bg_self_pos(id) {
                        if snapshot.positions.get(&id).copied() != Some(position) {
                            snapshot.positions.insert(id, position);
                        }
                    } else {
                        snapshot.positions.remove(&id);
                    }
                }
                if fields.intersects(BgWorldFields::TRANSFORM) {
                    if let Some(transform) = self.world_transform_of(id) {
                        if snapshot.transforms.get(&id).copied() != Some(transform) {
                            snapshot.transforms.insert(id, transform);
                        }
                    } else {
                        snapshot.transforms.remove(&id);
                    }
                }
                if fields.intersects(BgWorldFields::PARENT) {
                    if let Some(parent) = self.parent_of_id(id) {
                        if snapshot.parents.get(&id).copied() != Some(parent) {
                            snapshot.parents.insert(id, parent);
                        }
                    } else {
                        snapshot.parents.remove(&id);
                    }
                }
                if fields.intersects(BgWorldFields::TAGS) {
                    if let Some(tags) = self.tags_of(id) {
                        let cached = snapshot.tags.entry(id).or_default();
                        if cached.as_slice() != tags {
                            cached.clear();
                            cached.extend(tags.iter().cloned());
                        }
                    } else {
                        snapshot.tags.remove(&id);
                    }
                }
            }
        } else {
            snapshot.entity_order.clear();
        }
        if !fields.intersects(BgWorldFields::POSITION) {
            snapshot.positions.clear();
        }
        if !fields.intersects(BgWorldFields::TRANSFORM) {
            snapshot.transforms.clear();
        }
        if !fields.intersects(BgWorldFields::PARENT) {
            snapshot.parents.clear();
        }
        if !fields.intersects(BgWorldFields::TAGS) {
            snapshot.tags.clear();
        }
        if fields.intersects(BgWorldFields::FOV) {
            snapshot
                .camera_fov
                .retain(|id, _| self.cameras.iter().any(|c| c.id == *id));
            snapshot
                .camera_fov
                .extend(self.cameras.iter().map(|c| (c.id, c.fov)));
        } else {
            snapshot.camera_fov.clear();
        }
        // These maps are not populated by the current world-read contract.
        snapshot.entity_vars.clear();
        snapshot.group_vars.clear();
        snapshot.machine_params.clear();
        shared
    }

    fn play_bg_flush_local_batch(&mut self, batch: &mut BgLocalBatch) {
        if batch.jobs.is_empty() {
            return;
        }
        let wall_started = std::time::Instant::now();
        let count = batch.jobs.len();
        // Runtime CPU history is more representative than graph size alone.
        // Unknown graphs are sampled on the inline path before going parallel.
        // Avoid queue wakeups for batches whose predicted work is < 120 us.
        let estimated_ns: u64 = batch
            .jobs
            .iter()
            .map(|job| {
                let perf = job.entry.rt.perf;
                if perf.ticks == 0 {
                    25_000
                } else {
                    perf.total_cpu_ns / perf.ticks
                }
            })
            .fold(0u64, u64::saturating_add);
        let force_workers = self.behavior_force_parallel;
        let parallel = self.behavior_multithreading
            && self.behavior_executor.worker_count() > 1
            && (force_workers || (count > 1 && estimated_ns >= 120_000));
        let shared_snapshot = if batch.read_fields.is_empty() {
            None
        } else {
            let storage = self
                .behavior_snapshot_cache
                .take()
                .unwrap_or_else(|| Arc::new(Default::default()));
            Some(self.behavior_world_snapshot(batch.read_fields, storage))
        };
        batch.read_fields = BgWorldFields::NONE;
        batch.write_fields = BgWorldFields::NONE;

        let mut results = std::mem::take(&mut self.behavior_results_cache);
        results.clear();
        if parallel {
            let snapshot_for_jobs = shared_snapshot.clone();
            self.behavior_executor.run_jobs_into_mode(
                &mut batch.jobs,
                move |job: BgLocalJob| {
                    let snapshot = job.needs_snapshot.then(|| {
                        Arc::clone(
                            snapshot_for_jobs
                                .as_ref()
                                .expect("snapshot создан для read-only batch"),
                        )
                    });
                    job.run(snapshot)
                },
                &mut results,
                force_workers,
            );
            self.behavior_parallel_batches = self.behavior_parallel_batches.saturating_add(1);
            self.behavior_parallel_jobs = self.behavior_parallel_jobs.saturating_add(count);
        } else {
            for job in batch.jobs.drain(..) {
                let snapshot = job.needs_snapshot.then(|| {
                    Arc::clone(
                        shared_snapshot
                            .as_ref()
                            .expect("snapshot создан для read-only batch"),
                    )
                });
                results.push(
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.run(snapshot)))
                        .map_err(|_| crate::background::BatchError::Panic),
                );
            }
            self.behavior_serial_jobs = self.behavior_serial_jobs.saturating_add(count);
        }
        for result in results.drain(..) {
            match result {
                Ok(mut done) => {
                    if done.panicked {
                        log::error!(
                            "behavior worker: panic в LOCAL-плане entity={} plan={}",
                            done.entry.entity,
                            done.entry.plan.plan_uid
                        );
                    }
                    if let Some(op) = done.violation {
                        log::error!(
                            "behavior worker: access contract violated: entity={} plan={} op={op}",
                            done.entry.entity,
                            done.entry.plan.plan_uid
                        );
                        self.behavior_multithreading = false;
                    }
                    if !done.commands.is_empty() {
                        if done.panicked || done.violation.is_some() {
                            self.behavior_multithreading = false;
                        } else if done.entry.plan.worker_deferred_write() {
                            // Each command vector is private to its graph; drain
                            // and replay in stable submission order after join.
                            self.apply_behavior_commands(done.commands.drain(..));
                        } else {
                            log::error!(
                                "behavior worker: non-write plan emitted {} deferred commands; MT disabled",
                                done.commands.len()
                            );
                            self.behavior_multithreading = false;
                        }
                    }
                    done.commands.clear();
                    self.behavior_command_pool.push(done.commands);
                    if done.panicked {
                        self.behavior_multithreading = false;
                    }
                    self.play_bg.push_back(done.entry);
                }
                Err(err) => {
                    log::error!("behavior worker batch failed: {err:?}");
                    self.behavior_multithreading = false;
                }
            }
        }
        self.behavior_results_cache = results;
        // No worker holds the Arc after run_jobs_into returns. Keep the same
        // allocation for the next snapshot; Arc::make_mut will copy only if
        // an unexpected external owner is still alive.
        if let Some(snapshot) = shared_snapshot {
            self.behavior_snapshot_cache = Some(snapshot);
        }
        let elapsed_ms = wall_started.elapsed().as_secs_f32() * 1000.0;
        if parallel {
            self.behavior_parallel_wall_ms += elapsed_ms;
        } else {
            self.behavior_serial_wall_ms += elapsed_ms;
        }
    }

    fn behavior_slot_meta(
        &self,
        slot: EntitySlot,
        owner: u64,
        active_camera: Option<u64>,
    ) -> Option<BgEntityMeta> {
        let (id, enabled, pos) = match slot {
            EntitySlot::Object(i) => {
                let o = self.instances.get(i)?;
                (o.id, o.enabled, o.instance.transform.w_axis.truncate())
            }
            EntitySlot::Group(i) => {
                let o = self.groups.get(i)?;
                (o.id, true, o.transform.w_axis.truncate())
            }
            EntitySlot::Light(i) => {
                let o = self.lights.get(i)?;
                (o.id, true, o.transform.w_axis.truncate())
            }
            EntitySlot::Camera(i) => {
                let o = self.cameras.get(i)?;
                (
                    o.id,
                    true,
                    if Some(o.id) == active_camera {
                        self.play_cam.pos
                    } else {
                        o.transform.w_axis.truncate()
                    },
                )
            }
            _ => return None,
        };
        (id == owner).then_some(BgEntityMeta {
            is_camera: matches!(slot, EntitySlot::Camera(_)),
            is_group: matches!(slot, EntitySlot::Group(_)),
            is_light: matches!(slot, EntitySlot::Light(_)),
            enabled,
            pos,
        })
    }
    /// Snapshot positions/enabled values at pass start, as before, but only
    /// for owners with runnable graphs. Stored slots are hints checked by ID.
    fn collect_behavior_owner_meta(
        &mut self,
        schedule: crate::behavior_graph::BgSchedule,
        active_camera: Option<u64>,
        meta: &mut std::collections::HashMap<u64, BgEntityMeta>,
    ) -> usize {
        meta.clear();
        // Keep resident hints bounded even with repeated spawn/despawn.
        if self.behavior_owner_slots.len() > self.play_bg.len().saturating_mul(2) + 32 {
            let live: std::collections::HashSet<_> =
                self.play_bg.iter().map(|p| p.entity).collect();
            self.behavior_owner_slots.retain(|id, _| live.contains(id));
        }
        let mut missing = std::collections::HashSet::new();
        for p in &self.play_bg {
            let owner = p.entity;
            if p.plan.schedule != schedule || meta.contains_key(&owner) {
                continue;
            }
            if let Some(value) = self
                .behavior_owner_slots
                .get(&owner)
                .and_then(|&slot| self.behavior_slot_meta(slot, owner, active_camera))
            {
                meta.insert(owner, value);
                continue;
            }
            if let Some(idx) = self.fixed_object_index(owner) {
                let slot = EntitySlot::Object(idx);
                if let Some(value) = self.behavior_slot_meta(slot, owner, active_camera) {
                    self.behavior_owner_slots.insert(owner, slot);
                    meta.insert(owner, value);
                    continue;
                }
            }
            missing.insert(owner);
        }
        if missing.is_empty() {
            return 0;
        }
        // One recovery scan for all unknown/displaced owners; never O(world × owners).
        let all = self
            .instances
            .iter()
            .enumerate()
            .map(|(i, o)| (o.id, EntitySlot::Object(i)))
            .chain(
                self.lights
                    .iter()
                    .enumerate()
                    .map(|(i, o)| (o.id, EntitySlot::Light(i))),
            )
            .chain(
                self.groups
                    .iter()
                    .enumerate()
                    .map(|(i, o)| (o.id, EntitySlot::Group(i))),
            )
            .chain(
                self.cameras
                    .iter()
                    .enumerate()
                    .map(|(i, o)| (o.id, EntitySlot::Camera(i))),
            );
        #[cfg(test)]
        let mut cold_visits = 0;
        #[cfg(not(test))]
        let cold_visits = 0;
        for (id, slot) in all {
            #[cfg(test)]
            {
                cold_visits += 1;
            }
            if missing.remove(&id) {
                let value = self
                    .behavior_slot_meta(slot, id, active_camera)
                    .expect("slot from the same world");
                self.behavior_owner_slots.insert(id, slot);
                meta.insert(id, value);
                if missing.is_empty() {
                    break;
                }
            }
        }
        for id in missing {
            self.behavior_owner_slots.remove(&id);
        }
        cold_visits
    }

    /// Общий проход графов одного расписания. Сущности и порядок исполнения
    /// совпадают со старым покадровым путём; меняются только dt/ввод/шина.
    fn play_bg_run_schedule(
        &mut self,
        schedule: crate::behavior_graph::BgSchedule,
        camera_filter: Option<bool>,
        dt: f32,
        play_time: f32,
        input: &crate::input::InputState,
        events: &mut Vec<GameEvent>,
        bg_events: &mut Vec<crate::behavior_graph::BgEvent>,
    ) -> bool {
        // An external gameplay-property edit must be visible to the very next event.
        self.flush_component_property_writes();
        // Нет графов этого расписания — не строим карты сущностей зря
        // (fixed-проход вызывается каждый физический подшаг).
        if !self.play_bg.iter().any(|p| p.plan.schedule == schedule) {
            return false;
        }
        let _behavior_scope = crate::component_cpu::scope(crate::component_cpu::Section::Behavior);
        let has_calendar_event = bg_events.iter().any(|e| {
            matches!(
                e.name.as_str(),
                graphon_behavior::time_nodes::SUNRISE
                    | graphon_behavior::time_nodes::SUNSET
                    | graphon_behavior::time_nodes::SEASON_CHANGED
            )
        });
        let camera_pos = self.view_basis().eye;
        // Один проход по пулам за кадр: тип/включённость/поза каждой
        // сущности — без линейного поиска по каждому тику графа.
        let active_camera = if self.playing {
            self.play_source_camera_id()
        } else {
            None
        };
        let mut meta=std::mem::take(&mut self.behavior_meta_cache);
        self.collect_behavior_owner_meta(schedule,active_camera,&mut meta);
        let input_epoch = self.player_control_epoch;
        let mut blocked_input = input.clone();
        blocked_input.release_all();
        let count = self.play_bg.len();
        let mut matched = false;
        let mut local_batch = std::mem::take(&mut self.behavior_batch_cache);
        let mut shared_input = None;
        let mut shared_blocked_input = None;
        let mut shared_events: Option<Arc<[crate::behavior_graph::BgEvent]>> = None;
        for _ in 0..count {
            let mut entry = self.play_bg.pop_front().expect("count зафиксирован");
            let entity = entry.entity;
            let ent = meta.get(&entity);
            let is_camera = ent.is_some_and(|m| m.is_camera);
            if entry.plan.schedule != schedule
                || camera_filter.is_some_and(|wanted| is_camera != wanted)
            {
                self.play_bg_flush_local_batch(&mut local_batch);
                self.play_bg.push_back(entry);
                continue;
            }
            // Сущность-скрипт — объект, камера (35b), огонь или пустышка
            // (анимация света).
            let is_light = ent.is_some_and(|m| m.is_light);
            let is_group = ent.is_some_and(|m| m.is_group);
            if ent.is_none() {
                // Сущность уничтожена чужим скриптом — хвост не нужен.
                self.play_bg_flush_local_batch(&mut local_batch);
                continue;
            }
            if !is_camera && !is_light && !is_group && !ent.is_some_and(|m| m.enabled) {
                self.play_bg_flush_local_batch(&mut local_batch);
                self.play_bg.push_back(entry);
                continue;
            }
            // A portable action graph has exactly one execution owner.
            // A retained physical representation must not tick its stale
            // runtime while cognition owns the logical graph.
            if self.alife_portable_graph_suspended(
                entity,
                entry.graph_uid,
                &entry.plan.graph,
                &entry.rt,
            ) {
                entry.tick_accum = 0.0;
                entry.pending_events.clear();
                entry.skipped_frame = false;
                self.play_bg_flush_local_batch(&mut local_batch);
                self.play_bg.push_back(entry);
                continue;
            }
            matched = true;
            // AI-LOD: Frame-граф тикается с ручным и дистанционным
            // интервалом; пропущенные кадры копят dt и события шины.
            // Render-модель (интерполяция камер) — точнее пула.
            let camera_distance = match self.play_camera_render_models.get(&entity) {
                Some(m) => (m.w_axis.truncate() - camera_pos).length(),
                None => ent.map(|m| (m.pos - camera_pos).length()).unwrap_or(0.0),
            };
            let tick_interval = if entry.rt.is_resumable() {
                0.0 // admitted by the shared simulation-clock rule above
            } else if schedule == crate::behavior_graph::BgSchedule::Frame {
                entry
                    .plan
                    .tick_interval_at(camera_distance)
                    .max(self.alife_behavior_interval(entity))
            } else {
                0.0
            };
            let mut tick_dt = dt;
            if tick_interval > 0.0 {
                entry.tick_accum += dt;
                // Путь мог быть посчитан после прошлого тика. Даём графу
                // забрать его сразу: иначе у движущейся цели следующий LOD-тик
                // отбросит ответ как устаревший и запрос будет гоняться вечно.
                // Будим ровно один раз: иначе непотреблённый (осиротевший)
                // ответ форсировал бы покадровый тик весь TTL.
                let mut path_ready = false;
                for ((requester, graph, _), ready) in self.nav_ready.iter_mut() {
                    if *requester == entity && *graph == entry.plan.plan_uid && !ready.woke {
                        ready.woke = true;
                        path_ready = true;
                    }
                }
                // Frame event activations carry one payload per node. A calendar
                // listener must consume its crossing before the next one arrives.
                let calendar_due = has_calendar_event
                    && entry.plan.graph.nodes.iter().any(|n| {
                        matches!(
                            n.kind.as_str(),
                            "on-sunrise" | "on-sunset" | "on-season-changed" | "on-event"
                        )
                    });
                if entry.tick_accum + 1e-6 < tick_interval
                    && !calendar_due
                    && !path_ready
                    && !entry.rt.async_ready(play_time)
                    && !entry.rt.has_continuation()
                {
                    // Шину кадра отдадим в конце прохода: события более
                    // поздних графов тоже должны попасть в очередь.
                    entry.skipped_frame = true;
                    self.play_bg_flush_local_batch(&mut local_batch);
                    self.play_bg.push_back(entry);
                    continue;
                }
                tick_dt = entry.tick_accum;
                entry.tick_accum = 0.0;
            } else {
                // Интервал сняли/расписание fixed — накопление не нужно.
                entry.tick_accum = 0.0;
            }
            // События пропущенных кадров + текущая шина: отдаются разом.
            // Дефолтный путь (pending пуст) не клонирует шину.
            let owned_events = if entry.pending_events.is_empty() {
                None
            } else {
                let mut merged = std::mem::take(&mut entry.pending_events);
                merged.extend(bg_events.iter().cloned());
                Some(merged)
            };
            let tick_events: &[crate::behavior_graph::BgEvent] =
                owned_events.as_deref().unwrap_or(bg_events.as_slice());
            // Точки остановки графа по uid плана; watch-окно читает живой
            // runtime отдельно и не клонируется в тик.
            let dbg_state = &self.behavior_debug;
            let uid = entry.plan.plan_uid;
            let debug = if uid != 0 && dbg_state.has_breakpoints(uid) {
                Some(crate::behavior_graph::BgDebugger {
                    breakpoints: dbg_state.breakpoints_of(uid),
                })
            } else {
                None
            };
            // Даже если предыдущий граф выключил/включил управление в этом
            // проходе, не выдаём следующему графу уже погашенные грани.
            let input_allowed = self.player_control_enabled
                && input_epoch == self.player_control_epoch
                && (!is_camera || (self.camera_control_enabled && !self.sequence_owns_camera()));
            let worker_eligible = self.behavior_multithreading
                && self.behavior_executor.worker_count() > 1
                && (entry.plan.worker_read_only() || entry.plan.worker_deferred_write())
                && debug.is_none()
                && entry.rt.suspend.is_none();
            if worker_eligible {
                let needs_snapshot = entry.plan.access.reads_world;
                // RAW: preceding overlapping writes must be visible.
                // WAR uses the pre-batch snapshot; WAW uses ordered replay.
                if entry
                    .plan
                    .access
                    .reads()
                    .intersects(local_batch.write_fields)
                {
                    self.play_bg_flush_local_batch(&mut local_batch);
                }
                let job_input = if input_allowed {
                    Arc::clone(shared_input.get_or_insert_with(|| Arc::new(input.clone())))
                } else {
                    Arc::clone(
                        shared_blocked_input.get_or_insert_with(|| Arc::new(blocked_input.clone())),
                    )
                };
                let job_events = if let Some(merged) = owned_events {
                    Arc::from(merged)
                } else {
                    if shared_events
                        .as_ref()
                        .map_or(true, |v| v.len() != bg_events.len())
                    {
                        shared_events = Some(Arc::from(bg_events.as_slice()));
                    }
                    Arc::clone(shared_events.as_ref().expect("shared event bus"))
                };
                local_batch.push(BgLocalJob {
                    entry,
                    entity,
                    dt: tick_dt,
                    play_time,
                    input: job_input,
                    events: job_events,
                    trace: self.bg_trace,
                    needs_snapshot,
                    commands: self.behavior_command_pool.pop().unwrap_or_default(),
                });
                continue;
            }

            // Любой serial/barrier граф обязан видеть завершившиеся LOCAL
            // графы в исходном порядке очереди. LOCAL не меняет World/events,
            // но flush также сохраняет стабильный порядок PlayBg.
            self.play_bg_flush_local_batch(&mut local_batch);
            self.behavior_serial_jobs = self.behavior_serial_jobs.saturating_add(1);
            let frame = crate::behavior_graph::BgFrame {
                dt: tick_dt,
                play_time,
                root_plan_uid: uid,
                input: if input_allowed { input } else { &blocked_input },
                events: tick_events,
                trace: self.bg_trace,
                debug: debug.as_ref(),
            };
            let serial_started = std::time::Instant::now();
            crate::behavior_graph::tick(self, entity, &entry.plan, &mut entry.rt, &frame);
            self.behavior_serial_wall_ms += serial_started.elapsed().as_secs_f32() * 1000.0;
            // Точка остановки сработала: ядро сохранило продолжение — мир
            // ставит паузу и строит закладку (снимок переменных + стек).
            if entry.rt.suspend.is_some() {
                self.paused = true;
                self.build_halt(&entry, entity);
            }
            match schedule {
                crate::behavior_graph::BgSchedule::Frame => {
                    // Свежие события видят следующие frame-сущности; копия
                    // уже лежит в fixed-очереди благодаря queue_play_event.
                    if !self.play_events.is_empty() {
                        let fresh = std::mem::take(&mut self.play_events);
                        bg_events.extend(fresh.iter().map(bg_event_of));
                        events.extend(fresh);
                    }
                }
                crate::behavior_graph::BgSchedule::Fixed
                | crate::behavior_graph::BgSchedule::FixedPre => {
                    // fixed-шина дренируется здесь; play_events намеренно
                    // остаются до следующего frame-тика.
                    if !self.play_fixed_events.is_empty() {
                        let fresh = std::mem::take(&mut self.play_fixed_events);
                        bg_events.extend(fresh);
                    }
                }
            }
            // Уничтожение отложено до дренажа play_remove, поэтому снимок
            // meta (сделанный на старте прохода) отвечает на вопрос живости
            // без повторного скана пулов на каждый граф.
            if meta.contains_key(&entity) {
                self.play_bg.push_back(entry);
            }
        }
        self.play_bg_flush_local_batch(&mut local_batch);
        self.behavior_batch_cache = local_batch;
        self.behavior_meta_cache = meta;
        self.flush_component_property_writes();
        // Пропустившие кадр графы получают всю шину прохода, включая
        // события, опубликованные графами ПОЗЖЕ их слота.
        for entry in &mut self.play_bg {
            if entry.skipped_frame {
                entry.pending_events.extend(bg_events.iter().cloned());
                entry.skipped_frame = false;
            }
        }
        matched
    }

    /// Тик визуальных скриптов Play (этап 23b): активации событий кадра,
    /// созревшие Delay, exec-проход. Шина коллизий живёт кадр: после тика
    /// чистится — скрипты её единственный потребитель (авторские поведения
    /// Health пассивны, edit-дренажа нет).
    pub(crate) fn play_bg_tick(&mut self, dt: f32) {
        self.play_bg_before_physics(dt);
        self.play_camera_render_models = self.play_render_models();
        self.play_camera_bg_tick_and_finish(dt);
        self.play_camera_render_models.clear();
    }

    pub fn behavior_worker_count(&self) -> usize {
        self.behavior_executor.worker_count()
    }

    /// Менять число persistent workers безопасно только вне Play: тогда
    /// нет активной batch-группы и Drop старого executor не задерживает кадр.
    pub fn set_behavior_worker_threads(&mut self, requested: usize) -> bool {
        if self.playing {
            return false;
        }
        let requested = if requested == 0 {
            0
        } else {
            requested.clamp(1, 32)
        };
        let actual = if requested == 0 {
            crate::background::default_behavior_worker_count()
        } else {
            requested
        };
        if self.behavior_worker_threads == requested
            && self.behavior_executor.worker_count() == actual
        {
            return true;
        }
        self.behavior_executor = crate::background::BatchExecutor::new(actual);
        self.behavior_worker_threads = requested;
        true
    }

    fn drain_nav_completions(&mut self) {
        // Применение готовых owned-результатов всегда выполняет поток-владелец
        // World. Старое поколение Play не имеет права менять новую сессию.
        for completion in self.nav_executor.drain_ready() {
            let current = completion.is_current();
            let generation = completion.key.generation;
            let completion_key = completion.key.clone();
            let request_key = self
                .nav_inflight
                .iter()
                .find_map(|(key, task)| (*task == completion_key).then_some(*key));
            if let Some(key) = request_key {
                self.nav_inflight.remove(&key);
            }
            match completion.downcast::<crate::world::NavTaskResult>() {
                Ok(done)
                    if current
                        && generation == self.nav_epoch
                        && request_key == Some(done.key)
                        && self.simulation_local_navigation_enabled(done.key.0) =>
                {
                    self.nav_ready.insert(
                        done.key,
                        crate::world::NavReady {
                            to: done.to,
                            path: done.path,
                            expires_at: self.play_time_s + crate::world::NAV_READY_TTL,
                            woke: false,
                        },
                    );
                }
                Ok(_) => {}
                Err(crate::background::TaskError::Cancelled) => {}
                Err(crate::background::TaskError::Panic) => {
                    log::error!("behavior-nav: worker panic");
                }
            }
        }
    }

    /// Отправить ограниченное число A* запросов persistent worker pool и
    /// забрать готовые owned-результаты. Ни NavMesh, ни scratch не блокируют
    /// main thread; применение результата остаётся строго на владельце World.
    fn process_nav_requests(&mut self) {
        self.nav_paths_processed = 0;
        self.nav_ready
            .retain(|_, ready| ready.expires_at >= self.play_time_s);
        self.drain_nav_completions();

        if !self.behavior_async_navigation {
            let mut processed = 0usize;
            while processed < self.nav_path_budget {
                let Some(key) = self.nav_queue.pop_front() else {
                    break;
                };
                let Some(request) = self.nav_requests.remove(&key) else {
                    continue;
                };
                // Если запрос уже был отправлен до переключения режима,
                // его async-ответ будет принят drain_nav_completions.
                if self.nav_inflight.contains_key(&key) {
                    continue;
                }
                let path = self.alife_nav_for(key.0).and_then(|nav| {
                    let mut scratch = crate::nav::NavPathScratch::default();
                    crate::nav::find_path_partial_detailed(
                        &nav,
                        request.from,
                        request.to,
                        &mut scratch,
                    )
                });
                self.nav_ready.insert(
                    key,
                    crate::world::NavReady {
                        to: request.to,
                        path,
                        expires_at: self.play_time_s + crate::world::NAV_READY_TTL,
                        woke: false,
                    },
                );
                processed += 1;
                self.nav_paths_processed += 1;
            }
            return;
        }

        let mut submitted = 0usize;
        while submitted < self.nav_path_budget {
            let Some(key) = self.nav_queue.pop_front() else {
                break;
            };
            let Some(request) = self.nav_requests.remove(&key) else {
                continue;
            };
            if self.nav_inflight.contains_key(&key) {
                continue;
            }
            let Some(nav) = self.alife_nav_for(key.0) else {
                self.nav_ready.insert(
                    key,
                    crate::world::NavReady {
                        to: request.to,
                        path: None,
                        expires_at: self.play_time_s + crate::world::NAV_READY_TTL,
                        woke: false,
                    },
                );
                continue;
            };
            let task_key = crate::background::TaskKey::new(
                "behavior-nav",
                format!("{}:{}:{}", key.0, key.1, key.2),
                self.nav_epoch,
            );
            let owned_task_key = task_key.clone();
            let submit = self
                .nav_executor
                .try_submit(task_key.clone(), move |cancel| {
                    if cancel.is_cancelled() {
                        return crate::world::NavTaskResult {
                            key,
                            to: request.to,
                            path: None,
                        };
                    }
                    let mut scratch = crate::nav::NavPathScratch::default();
                    let path = crate::nav::find_path_partial_detailed(
                        &nav,
                        request.from,
                        request.to,
                        &mut scratch,
                    );
                    crate::world::NavTaskResult {
                        key,
                        to: request.to,
                        path,
                    }
                });
            match submit {
                Ok(_) => {
                    self.nav_inflight.insert(key, owned_task_key);
                    self.nav_paths_processed += 1;
                    submitted += 1;
                }
                Err(crate::background::SubmitError::AlreadyPending(_)) => {
                    // Защитный путь: executor уже знает тот же ключ.
                    self.nav_inflight.insert(key, owned_task_key);
                }
                Err(crate::background::SubmitError::QueueFull) => {
                    // Сохраняем FIFO и попробуем в следующем кадре.
                    self.nav_requests.insert(key, request);
                    self.nav_queue.push_front(key);
                    break;
                }
                Err(crate::background::SubmitError::Shutdown) => {
                    log::error!("behavior-nav: executor shutdown");
                    self.nav_ready.insert(
                        key,
                        crate::world::NavReady {
                            to: request.to,
                            path: None,
                            expires_at: self.play_time_s + crate::world::NAV_READY_TTL,
                            woke: false,
                        },
                    );
                }
            }
        }

        // Fast-path: очень короткий A* может завершиться уже во время dispatch.
        // Drain неблокирующий; если worker ещё занят, ответ придёт на следующем
        // кадре без ожидания main thread.
        self.drain_nav_completions();
    }

    fn play_bg_before_physics(&mut self, dt: f32) {
        if !self.playing {
            return;
        }
        self.behavior_parallel_jobs = 0;
        self.behavior_parallel_batches = 0;
        self.behavior_serial_jobs = 0;
        self.behavior_parallel_wall_ms = 0.0;
        self.behavior_serial_wall_ms = 0.0;
        // Без physics fixed-шагов не будет. Не копим события Fixed-графов
        // бесконечно: следующий реальный fixed-тик получит свежую шину.
        if self.play_physics.is_none() {
            self.play_fixed_events.clear();
        }
        if let Some(executor) = &self.behavior_async_executor {
            let _ = executor.drain_ready();
        }
        self.process_nav_requests();
        // Expire before advancing play time so duration=0 means "draw for
        // this frame" rather than disappearing before the viewport paints it.
        self.behavior_debug_draw
            .retain(|primitive| primitive.expires_at >= self.play_time_s);
        self.play_time_s += dt;
        // Фейд смены сцены (11-20): тикаем ДО графов — на чёрной точке
        // Out ставим scene_load_request, тот же тик его дренирует (своп
        // под полным чёрным), фаза In проявляет уже новую сцену. Мир
        // между запросом и свопом живёт как обычно (как в SoC).
        if let Some(f) = self.scene_fade.as_mut() {
            f.t += dt;
            match f.phase {
                crate::world::SceneFadePhase::Out if f.t >= f.out_dur => {
                    self.scene_load_request = Some(f.rel.clone());
                    f.phase = crate::world::SceneFadePhase::In;
                    f.t = 0.0;
                }
                crate::world::SceneFadePhase::In if f.t >= f.in_dur => {
                    self.scene_fade = None;
                }
                _ => {}
            }
        }
        // Взаимодействие определяется один раз до Frame/Fixed-графов.
        self.update_interaction();
        // Шина кадра: каждая мировая публикация также копируется в
        // fixed-очередь через queue_play_event.
        let mut events: Vec<GameEvent> = std::mem::take(&mut self.play_events);
        let mut bg_events: Vec<crate::behavior_graph::BgEvent> =
            events.iter().map(bg_event_of).collect();
        // Игровой UI (Этап 1, docs/ui.md): события кадра (клики/hover) — в
        // ту же шину .geb; ловятся нодой «При событии» по EV_UI_*.
        // Этап 3: путь с префиксом `#<id>/` — событие канваса сущности:
        // target — сущность-носитель (на ней «При событии» его ловит,
        // чужие графы с target-фильтром отсекают), путь в data — без
        // префикса (паритет глобального UI).
        {
            let ui_events: Vec<graphon_ui::UiEvent> = self
                .ui
                .borrow_mut()
                .as_mut()
                .map(|rt| rt.take_events())
                .unwrap_or_default();
            for ev in ui_events {
                if self.handle_vehicle_hud_event(&ev) {
                    continue;
                }
                // Commit widget input before Behavior runs this frame. Input and
                // FocusLost are binding-only signals; legacy EV_UI_* stay stable.
                self.apply_ui_binding_event(&ev);
                let name = match ev.kind {
                    graphon_ui::UiEventKind::Input | graphon_ui::UiEventKind::FocusLost => continue,
                    graphon_ui::UiEventKind::Click => graphon_behavior::EV_UI_CLICK,
                    graphon_ui::UiEventKind::Hover => graphon_behavior::EV_UI_HOVER,
                    // Событие оси анимации (Этап 4.6): path — имя события.
                    graphon_ui::UiEventKind::AnimEvent => graphon_behavior::EV_UI_ANIM_EVENT,
                    // CheckBox/Slider (волна 4.12): значение в data.value.
                    graphon_ui::UiEventKind::Change => graphon_behavior::EV_UI_CHANGE,
                };
                // «#<id>/путь» — канвас сущности. Прочие '#'-имена
                // (UI-фрагменты 11-20: раскрытый слот «#slot/внутренность»)
                // — глобальный UI сцены, путь в data — целиком, иначе
                // слотный префикс потерялся бы и событие слилось бы с
                // одноимённым plain-элементом.
                let (target, path) = ui_event_target(&ev.path);
                let mut data = std::collections::BTreeMap::new();
                if target != 0 && ev.kind == graphon_ui::UiEventKind::Click {
                    if let Some(fields) = self
                        .instances
                        .iter()
                        .find(|o| o.id == target)
                        .and_then(|o| o.active_gameplay("UiElements"))
                    {
                        for (alias, value) in fields {
                            if matches!(value, crate::scene::GameplayValue::String(name) if name == &path)
                            {
                                data.insert(
                                    format!("ui_alias:{alias}"),
                                    crate::behavior_graph::BgValue::Bool(true),
                                );
                            }
                        }
                    }
                }
                data.insert(
                    "path".to_string(),
                    crate::behavior_graph::BgValue::Str(path),
                );
                // Stable collection item identity survives Insert, Remove and Move.
                // Keep it a string: f32 event numbers cannot represent every u64 key.
                if let Some(context) = self
                    .ui
                    .borrow()
                    .as_ref()
                    .and_then(|runtime| runtime.item_context_for_event(&ev))
                {
                    data.insert(
                        "item_key".to_string(),
                        crate::behavior_graph::BgValue::Str(context.item_key.0.to_string()),
                    );
                    data.insert(
                        "item_collection".to_string(),
                        crate::behavior_graph::BgValue::Str(context.collection),
                    );
                }
                if let Some(v) = ev.value {
                    data.insert("value".to_string(), crate::behavior_graph::BgValue::Str(v));
                }
                // Dropdown: индекс выбранного пункта (меню LOAD — обратный
                // маппинг в «Перечислить сейвы» → «Загрузить игру»).
                if let Some(i) = ev.index {
                    data.insert(
                        "index".to_string(),
                        crate::behavior_graph::BgValue::F32(i as f32),
                    );
                }
                let event = crate::behavior_graph::BgEvent {
                    name: name.to_string(),
                    sender: 0,
                    target,
                    data,
                };
                bg_events.push(event.clone());
                self.queue_fixed_bg_event(event);
            }
        }
        let input = self.play_input_state.clone();
        self.play_bg_run_schedule(
            crate::behavior_graph::BgSchedule::Frame,
            Some(false),
            dt,
            self.play_time_s,
            &input,
            &mut events,
            &mut bg_events,
        );
        let camera_skip = self.play_camera_skip_events.min(bg_events.len());
        self.play_camera_bg_events = bg_events[camera_skip..].to_vec();
        self.play_camera_skip_events = 0;
        self.play_events = events;
        self.play_frame_event_base = self.play_events.len();
    }

    fn play_camera_bg_tick_and_finish(&mut self, dt: f32) {
        if !self.playing {
            return;
        }
        let next_frame_events = self
            .play_events
            .split_off(self.play_frame_event_base.min(self.play_events.len()));
        let mut events: Vec<GameEvent> = std::mem::take(&mut self.play_events);
        let mut bg_events: Vec<crate::behavior_graph::BgEvent> =
            std::mem::take(&mut self.play_camera_bg_events);
        bg_events.extend(next_frame_events.iter().map(bg_event_of));
        let input = self.play_input_state.clone();
        self.play_bg_run_schedule(
            crate::behavior_graph::BgSchedule::Frame,
            Some(true),
            dt,
            self.play_time_s,
            &input,
            &mut events,
            &mut bg_events,
        );
        self.play_events = events;
        // Удаление по Destroy (боевой слой на графах) ПОСЛЕ тиков: OnDeath и
        // хвосты веток целей уже отработали; жив ли сам тикавший — проверка
        // выше.
        for id in std::mem::take(&mut self.play_remove) {
            self.remove_gameplay_object(id);
        }
        // Data-binding (Этап 4.2): переменные графов → свойства канвасов —
        // после всех тиков, читаем записанное ими.
        self.alife_after_gameplay();
        self.sync_ui_bindings();
        // Fixed/physics события после Frame-фазы живут до следующего кадра;
        // события самой camera-фазы по-прежнему остаются однокадровыми.
        self.play_events = next_frame_events;
        self.play_camera_skip_events = self.play_events.len();
        self.play_frame_event_base = 0;
        // Сейвы (Э2): запросы «Сохранить/Загрузить игру» дренируются после
        // тика — запись файла и замена мира посреди исполнения графов
        // недопустимы; «Загрузить» применяется последним (перезаписывает
        // результаты тика загруженным состоянием).
        let save_slots = std::mem::take(&mut self.save_requests);
        let load_slot = std::mem::take(&mut self.load_request);
        for slot in save_slots {
            let path = crate::world::save_data::save_slot_path(&slot);
            match self.save_to_file(&path, &slot) {
                Ok(()) => log::info!("сейв «{slot}» записан — {}", path.display()),
                Err(e) => log::warn!("сейв «{slot}»: {e}"),
            }
        }
        if let Some(slot) = load_slot {
            let path = crate::world::save_data::save_slot_path(&slot);
            match SaveFile::load(&path) {
                Ok(save) => {
                    if let Err(e) = self.apply_save(&save) {
                        log::warn!("загрузка сейва «{slot}»: {e}");
                    }
                }
                Err(e) => log::warn!("загрузка сейва «{slot}»: {e}"),
            }
        }
        // Сцены (Б6): «Загрузить сцену» — последней (перезаписывает всё
        // вышесказанное новой сценой; apply_save уже отработал на старой).
        if let Some(rel) = std::mem::take(&mut self.scene_load_request) {
            self.load_play_scene(&rel);
        }
        // Фейд (11-20): альфа чёрного квада в UI-рантайм. После свопа
        // рантайм пересобран (rebuild_ui в load_play_scene) — set_fade
        // применится уже к новому.
        let fade_a = self.scene_fade.as_ref().map(|f| f.alpha()).unwrap_or(0.0);
        if fade_a > 0.0 {
            // Сцена без UI: синтетический пустой рантайм только под квад
            // фейда. Инвариант: rebuild_ui пустой мега-док ВСЕГДА гасит в
            // None — пустой doc бывает только у нашего синтетического.
            if self.ui.borrow().is_none() {
                *self.ui.borrow_mut() = Some(graphon_ui::UiRuntime::new(
                    graphon_ui::UiDocument {
                        version: 1,
                        params: Vec::new(),
                        elements: Vec::new(),
                        animations: Vec::new(),
                    },
                    graphon_ui::CosmicFonts::new(),
                ));
            }
            if let Some(rt) = self.ui.borrow_mut().as_mut() {
                rt.set_fade([0.0, 0.0, 0.0, fade_a]);
            }
        } else if self.scene_fade.is_none() {
            // Финал фейда: квад погашен — синтетический рантайм убрать
            // (иначе пустой UI повиснет над сценой без интерфейса).
            let synthetic = self
                .ui
                .borrow()
                .as_ref()
                .is_some_and(|rt| rt.doc().elements.is_empty());
            if synthetic {
                *self.ui.borrow_mut() = None;
            } else if let Some(rt) = self.ui.borrow_mut().as_mut() {
                rt.set_fade([0.0; 4]);
            }
        }
    }

    // ─── API скриптов (этап 23b): мутации из behavior_graph::tick ──────────

    fn bg_camera_pose(&mut self, id: u64) -> Option<BgCamPose<'_>> {
        if !self.cameras.iter().any(|c| c.id == id) {
            return None;
        }
        if self.playing && self.play_source_camera_id() == Some(id) {
            return Some(BgCamPose::Active(&mut self.play_cam));
        }
        let idx = self.cameras.iter().position(|c| c.id == id)?;
        Some(BgCamPose::Node(idx))
    }

    /// Позиция сущности (SpawnObject/SpawnLight без входа позиции, GetPosition).
    pub(crate) fn bg_self_pos(&self, id: u64) -> Option<Vec3> {
        if let Some(model) = self.play_camera_render_models.get(&id) {
            return Some(model.w_axis.truncate());
        }
        if let Some(o) = self.instances.iter().find(|o| o.id == id) {
            return Some(o.instance.transform.w_axis.truncate());
        }
        // Камера-сущность (35b): активная в Play — живая поза play_cam.
        if self.playing && self.play_source_camera_id() == Some(id) {
            return Some(self.play_cam.pos);
        }
        if let Some(c) = self.cameras.iter().find(|c| c.id == id) {
            return Some(c.transform.w_axis.truncate());
        }
        // Огонь/пустышка (анимация света): композит иерархии.
        self.lights
            .iter()
            .find(|l| l.id == id)
            .map(|l| l.transform.w_axis.truncate())
            .or_else(|| {
                self.groups
                    .iter()
                    .find(|g| g.id == id)
                    .map(|g| g.transform.w_axis.truncate())
            })
    }

    /// Мир-поза пустышки/огня для bg_* (без камер и объектов): local через
    /// инверс мира родителя, transform — тот же мир (пустышки докомпонует
    /// recompute_hierarchy, но script-ветке нужна поза в этом же кадре).
    /// false — id не пустышка и не огонь.
    pub(crate) fn bg_set_node_pose(&mut self, id: u64, pos: Vec3, rot: Vec3, scale: Vec3) -> bool {
        let parent = if let Some(g) = self.groups.iter().find(|g| g.id == id) {
            g.parent
        } else if let Some(l) = self.lights.iter().find(|l| l.id == id) {
            l.parent
        } else {
            return false;
        };
        let world_m = trs(pos, rot, scale);
        let local = match parent.and_then(|p| self.world_transform_of(p)) {
            Some(pw) => pw.inverse() * world_m,
            None => world_m,
        };
        if let Some(g) = self.groups.iter_mut().find(|g| g.id == id) {
            g.prev_transform = g.transform;
            g.local = local;
            g.transform = world_m;
            self.refresh_camera_render_models();
            return true;
        }
        if let Some(l) = self.lights.iter_mut().find(|l| l.id == id) {
            l.local = local;
            l.transform = world_m;
            self.refresh_camera_render_models();
            return true;
        }
        false
    }

    /// Сдвиг сущности в мире (delta к позиции; поворот и масштаб ноды
    /// сохраняются). Камеры (35b): активная
    /// — в play_cam, прочие — мировая поза ноды (local через инверс
    /// родителя; recompute_hierarchy в конце кадра докомпонирует).
    pub(crate) fn bg_translate(&mut self, id: u64, delta: Vec3) {
        match self.bg_camera_pose(id) {
            Some(BgCamPose::Active(p)) => {
                p.pos += delta;
                return;
            }
            Some(BgCamPose::Node(idx)) => {
                let c = &self.cameras[idx];
                let pos = c.transform.w_axis.truncate();
                let rot = decompose_trs_of(&c.transform);
                let world_m = trs(pos + delta, rot, Vec3::ONE);
                let (parent, cam_id) = match self.cameras.get(idx) {
                    Some(c) => (c.parent, c.id),
                    None => (None, 0),
                };
                let local = match self.entity_parent_world_of(parent, cam_id) {
                    Some(pw) => pw.inverse() * world_m,
                    None => world_m,
                };
                let c = &mut self.cameras[idx];
                c.local = local;
                c.transform = world_m;
                self.refresh_camera_render_models();
                return;
            }
            None => {}
        }
        let Some(o) = self.instances.iter_mut().find(|o| o.id == id) else {
            // Пустышка/огонь: тот же сдвиг через мир-позу ноды.
            if let Some((pos, rot, scale)) = self
                .groups
                .iter()
                .find(|g| g.id == id)
                .map(|g| crate::scene::decompose_trs(g.transform))
                .or_else(|| {
                    self.lights
                        .iter()
                        .find(|l| l.id == id)
                        .map(|l| crate::scene::decompose_trs(l.transform))
                })
            {
                self.bg_set_node_pose(id, pos + delta, rot, scale);
            }
            return;
        };
        // Масштаб ноды сохраняется: скриптовый сдвиг не должен схлопывать
        // визуальный размер (trs-пересборка от полного decompose).
        let (pos, rot, scale) = crate::scene::decompose_trs(o.instance.transform);
        let m = trs(pos + delta, rot, scale);
        o.instance.prev_transform = o.instance.transform;
        o.local = m;
        o.instance.transform = m;
        self.sync_kinematic_collider(id);
    }

    /// Коллайдер kinematic-тела следует за скриптовой позой: тело ядра
    /// двигается через set_next_kinematic на следующем step. Без синка
    /// визуальная нода уезжает, а невидимый коллайдер остаётся на спавне
    /// (платформа-маятник, вертушка).
    fn refresh_camera_render_models(&mut self) {
        if !self.play_camera_render_models.is_empty() {
            self.play_camera_render_models = self.play_render_models();
        }
    }

    pub(crate) fn sync_kinematic_collider(&mut self, id: u64) {
        if let Some(o) = self.instances.iter().find(|o| o.id == id) {
            let m = o.instance.transform;
            if let Some(phys) = self.play_physics.as_mut() {
                phys.set_kinematic_pose(id, m);
            }
        }
        self.refresh_camera_render_models();
    }

    /// Поворот сущности (дельта Эйлера YXZ, ГРАДУСЫ/с × dt — единицы
    /// шаблона rotate.geb). Камера (35b): только нода — yaw/pitch активной
    /// камеры живут в play_cam (camera-look-at), эйлеров дельта к ней не
    /// применяется.
    pub(crate) fn bg_rotate(&mut self, id: u64, degrees: Vec3) {
        match self.bg_camera_pose(id) {
            Some(BgCamPose::Active(_)) => return,
            Some(BgCamPose::Node(idx)) => {
                let c = &self.cameras[idx];
                let pos = c.transform.w_axis.truncate();
                let mut rot = decompose_trs_of(&c.transform);
                rot += vec3(
                    degrees.x.to_radians(),
                    degrees.y.to_radians(),
                    degrees.z.to_radians(),
                );
                let world_m = trs(pos, rot, Vec3::ONE);
                let (parent, cam_id) = match self.cameras.get(idx) {
                    Some(c) => (c.parent, c.id),
                    None => (None, 0),
                };
                let local = match self.entity_parent_world_of(parent, cam_id) {
                    Some(pw) => pw.inverse() * world_m,
                    None => world_m,
                };
                let c = &mut self.cameras[idx];
                c.local = local;
                c.transform = world_m;
                self.refresh_camera_render_models();
                return;
            }
            None => {}
        }
        let Some(o) = self.instances.iter_mut().find(|o| o.id == id) else {
            // Пустышка/огонь: поворот через мир-позу ноды.
            if let Some((pos, mut rot, scale)) = self
                .groups
                .iter()
                .find(|g| g.id == id)
                .map(|g| crate::scene::decompose_trs(g.transform))
                .or_else(|| {
                    self.lights
                        .iter()
                        .find(|l| l.id == id)
                        .map(|l| crate::scene::decompose_trs(l.transform))
                })
            {
                rot += vec3(
                    degrees.x.to_radians(),
                    degrees.y.to_radians(),
                    degrees.z.to_radians(),
                );
                self.bg_set_node_pose(id, pos, rot, scale);
            }
            return;
        };
        let (pos, mut rot, scale) = crate::scene::decompose_trs(o.instance.transform);
        rot += vec3(
            degrees.x.to_radians(),
            degrees.y.to_radians(),
            degrees.z.to_radians(),
        );
        let m = trs(pos, rot, scale);
        o.instance.prev_transform = o.instance.transform;
        o.local = m;
        o.instance.transform = m;
        self.sync_kinematic_collider(id);
    }

    /// Единый путь регистрации тела: старт Play, спавн и enable.
    /// Build a ragdoll for a newly streamed or spawned skinned instance.
    pub(super) fn build_play_ragdoll(&mut self, index: usize) -> bool {
        let Some(object) = self.instances.get(index) else {
            return false;
        };
        if !object.ragdoll || !object.enabled {
            return true;
        }
        if self.ragdolls.contains_key(&index) {
            return true;
        }
        let Some(skin) = self.meshes.skin_of(object.instance.mesh) else {
            return false;
        };
        let skel = crate::world::anim::pick_skeleton(
            self.animators
                .iter()
                .find(|a| a.instance == index)
                .and_then(|a| a.skeleton_asset)
                .and_then(|u| self.skeleton_assets.get(&u))
                .map(|s| &**s),
            &skin.skeleton,
        );
        let Some(physics) = self.play_physics.as_mut() else {
            return false;
        };
        let rd = crate::world::ragdoll::build(object.id, object.instance.transform, skel, physics);
        self.ragdolls.insert(index, rd);
        true
    }

    pub(super) fn add_play_object_body(
        meshes: &MeshLibrary,
        phys: &mut graphon_physics::ReplayWorld,
        o: &WorldObject,
        project: Option<&crate::project::ProjectSettings>,
    ) -> bool {
        if o.nav_source {
            return false;
        }
        let Some(mut params) = o.physics else {
            return false;
        };
        // Physics materials on the solver are per body, not per render triangle.
        if let Some(project) = project.filter(|_| o.component_kind_enabled(&crate::scene::ComponentKind::SurfaceBinding)) {
            let binding = if !o.sound_surfaces.default.is_empty() {
                &o.sound_surfaces.default
            } else { &project.default_surface };
            if let Some(surface) = project.resolved_surface_physics(binding) {
                params.friction = surface.friction.or(params.friction);
                params.restitution = surface.restitution.or(params.restitution);
            }
        }
        params.collision_layer = o.layer;
        // Скрытый объект (этап 24c) — вне симуляции, как и без коллайдера.
        if !o.enabled {
            return false;
        }
        if params.collider == graphon_physics::ColliderKind::Mesh {
            let asset = meshes.asset(o.instance.mesh);
            // Коллизии из source (П3): у ассета есть запечённые формы —
            // compound из них, визуальная геометрия не участвует.
            if !asset.cols.is_empty() {
                let shapes: Vec<graphon_physics::BakedShape> = asset
                    .cols
                    .iter()
                    .map(|c| match c {
                        graphon_render::gem::CollisionShape::Box { center, half } => {
                            graphon_physics::BakedShape::Box {
                                center: *center,
                                half: *half,
                            }
                        }
                        graphon_render::gem::CollisionShape::Sphere { center, radius } => {
                            graphon_physics::BakedShape::Sphere {
                                center: *center,
                                radius: *radius,
                            }
                        }
                        graphon_render::gem::CollisionShape::Hull(points) => {
                            graphon_physics::BakedShape::Hull(points.clone())
                        }
                    })
                    .collect();
                phys.add_body_shapes(o.id, &params, o.instance.transform, &shapes);
            } else {
                // Сетка (48): CPU-геометрия нативного меша, масштаб запекает
                // add_body_mesh; вид тела — авторский (52a), статика
                // предпочтительна. П3: у многоуровневого меша коллайдер
                // строится из ГРУБЕЙШЕГО уровня — для статики точность
                // LOD-геометрии избыточна.
                let cpu = asset.lods.last().map(|l| &l.cpu).unwrap_or(&asset.cpu);
                let verts: Vec<[f32; 3]> =
                    cpu.vertices.iter().map(|v| [v[0], v[1], v[2]]).collect();
                let indices: Vec<[u32; 3]> = cpu
                    .indices
                    .chunks_exact(3)
                    .map(|c| [c[0], c[1], c[2]])
                    .collect();
                if verts.is_empty() || indices.is_empty() {
                    log::warn!("физика: «{}» — меш без геометрии, пропущен", o.name);
                    return false;
                }
                phys.add_body_mesh(o.id, &params, o.instance.transform, &verts, &indices);
            }
        } else if params.collider == graphon_physics::ColliderKind::Hull {
            // Выпуклая оболочка: вершины грубейшего LOD как облако точек
            // (масштаб запекает add_body_hull).
            let asset = meshes.asset(o.instance.mesh);
            let cpu = asset.lods.last().map(|l| &l.cpu).unwrap_or(&asset.cpu);
            let verts: Vec<[f32; 3]> = cpu.vertices.iter().map(|v| [v[0], v[1], v[2]]).collect();
            if verts.is_empty() {
                log::warn!("физика: «{}» — меш без вершин, hull пропущен", o.name);
                return false;
            }
            phys.add_body_hull(o.id, &params, o.instance.transform, &verts);
        } else {
            phys.add_body(o.id, &params, o.instance.transform);
        }
        phys.body_kind(o.id).is_some()
    }

    /// Включить/выключить объект вместе с его физическим телом.
    pub(crate) fn bg_set_enabled(&mut self, id: u64, enabled: bool) {
        let Some(o) = self.instances.iter_mut().find(|o| o.id == id) else {
            return;
        };
        if o.enabled == enabled {
            return;
        }
        o.enabled = enabled;
        if let Some(phys) = self.play_physics.as_mut() {
            if enabled {
                Self::add_play_object_body(&self.meshes, phys, o, Some(&self.project));
            } else {
                phys.remove_body(id);
            }
        }
        if !enabled {
            self.bg_grounded.remove(&id);
            self.bg_ground_entity.remove(&id);
            self.bg_air_carrier_velocity.remove(&id);
            self.footsteps.reset_entity(id);
        }
    }

    /// Мгновенный перенос меш-ноды в мировую точку. Сохраняет линейную
    /// часть матрицы (включая масштаб), не интерполирует путь телепорта.
    /// Целевая точка авторская: поиска свободного объёма нет.
    pub fn teleport_entity(&mut self, id: u64, pos: Vec3, clear_velocity: bool) -> bool {
        if !self.playing || !pos.is_finite() {
            return false;
        }
        let Some(index) = self.instances.iter().position(|o| o.id == id) else {
            return false;
        };
        if self
            .ragdolls
            .get(&index)
            .is_some_and(|ragdoll| ragdoll.active)
        {
            return false;
        }
        let object = &self.instances[index];
        let mut world = object.instance.transform;
        world.w_axis = pos.extend(1.0);
        let local = match self.entity_parent_world_of(object.parent, id) {
            Some(parent) => parent.inverse() * world,
            None => world,
        };
        if !local.is_finite() {
            return false;
        }
        if let Some(physics) = self.play_physics.as_mut() {
            if physics.body_kind(id).is_some() {
                if !physics.teleport_body(id, world) {
                    return false;
                }
                if clear_velocity {
                    physics.set_body_velocities(id, Vec3::ZERO, Vec3::ZERO);
                }
            }
        }
        let object = &mut self.instances[index];
        object.local = local;
        object.instance.transform = world;
        object.instance.prev_transform = world;
        self.play_fixed_previous.insert(id, local);
        self.bg_grounded.remove(&id);
        self.bg_ground_entity.remove(&id);
        self.bg_air_carrier_velocity.remove(&id);
        self.footsteps.reset_entity(id);
        self.recompute_hierarchy();
        self.reset_deformable_animation(id);
        self.update_deformable_animation(0.0);
        // Камера-ребёнок следует за новой мировой позой сразу.
        if let Some(camera) = self.play_source_camera_id() {
            let mut current = self.parent_of_id(camera);
            let mut visited = std::collections::BTreeSet::new();
            while let Some(parent) = current {
                if !visited.insert(parent) {
                    break;
                }
                if parent == id {
                    self.play_cam.pos = self
                        .cameras
                        .iter()
                        .find(|c| c.id == camera)
                        .map_or(self.play_cam.pos, |c| c.transform.w_axis.truncate());
                    break;
                }
                current = self.parent_of_id(parent);
            }
        }
        *self.play_render_cache.get_mut() = PlayRenderCache::default();
        self.refresh_camera_render_models();
        true
    }

    /// Translate a closed assembly without recreating bodies or joints.
    /// All physics poses are preflighted; world transforms publish only after
    /// the complete physics operation succeeds. No fixed step runs in between.
    pub(super) fn alife_translate_assembly(
        &mut self,
        ids: &std::collections::BTreeSet<u64>,
        delta: Vec3,
    ) -> Result<(), String> {
        self.alife_transform_assembly(ids, Mat4::from_translation(delta), glam::Quat::IDENTITY)
    }

    pub(super) fn alife_transform_assembly(
        &mut self,
        ids: &std::collections::BTreeSet<u64>,
        motion: Mat4,
        rotation: glam::Quat,
    ) -> Result<(), String> {
        if !self.playing
            || !motion.is_finite()
            || !rotation.is_finite()
            || (rotation.length_squared() - 1.).abs() > 1e-4
            || ids.is_empty()
        {
            return Err("invalid assembly transform".into());
        }
        let mut roots = Vec::new();
        for id in ids {
            let (local, parent) = self
                .entity_local_parent_of(*id)
                .ok_or("missing assembly node")?;
            if parent.is_some_and(|p| !ids.contains(&p)) {
                return Err("assembly has an external parent".into());
            }
            if parent.is_none() {
                let next = motion * local;
                if !next.is_finite() {
                    return Err("invalid translated local transform".into());
                }
                if !self.instances.iter().any(|o| o.id == *id)
                    && !self.groups.iter().any(|o| o.id == *id)
                {
                    return Err("assembly root must be an object or group".into());
                }
                roots.push((*id, next));
            }
        }
        let phys = self
            .play_physics
            .as_mut()
            .ok_or("physics world is missing")?;
        let mut poses = Vec::new();
        for id in ids {
            if let Some(old) = phys.body_transform(*id) {
                let next = motion * old;
                if !next.is_finite() {
                    return Err("invalid translated body pose".into());
                }
                let (lin, ang) = phys.body_velocities(*id).ok_or("missing body velocities")?;
                poses.push((*id, old, next, lin, ang));
            }
        }
        let mut applied = 0;
        let mut success = true;
        for (id, _, next, lin, ang) in &poses {
            if !phys.teleport_body(*id, *next) {
                success = false;
                break;
            }
            applied += 1;
            // Keep the relative motion of the assembly and all joint anchors.
            if !phys.set_body_velocities(*id, rotation * *lin, rotation * *ang) {
                success = false;
                break;
            }
        }
        if !success || applied != poses.len() {
            for (id, old, _, lin, ang) in &poses[..applied] {
                phys.teleport_body(*id, *old);
                phys.set_body_velocities(*id, *lin, *ang);
            }
            return Err("assembly physics teleport failed".into());
        }
        for (id, local) in roots {
            if let Some(o) = self.instances.iter_mut().find(|o| o.id == id) {
                o.local = local;
            } else if let Some(g) = self.groups.iter_mut().find(|g| g.id == id) {
                g.local = local;
            }
        }
        self.recompute_hierarchy();
        for o in &mut self.instances {
            if ids.contains(&o.id) {
                o.instance.prev_transform = o.instance.transform;
                self.play_fixed_previous.insert(o.id, o.local);
                self.bg_grounded.remove(&o.id);
                self.bg_ground_entity.remove(&o.id);
                self.bg_air_carrier_velocity.remove(&o.id);
                self.footsteps.reset_entity(o.id);
            }
        }
        // Contacts against the old region must not carry the assembly back.
        self.bg_ground_entity
            .retain(|_, ground| !ids.contains(ground));
        if self
            .play_source_camera_id()
            .is_some_and(|id| ids.contains(&id))
        {
            self.play_cam.pos = motion.transform_point3(self.play_cam.pos);
            let f = rotation * super::camera::camera_dir(self.play_cam.yaw, self.play_cam.pitch);
            self.play_cam.yaw = f.z.atan2(f.x);
            self.play_cam.pitch = f.y.clamp(-1., 1.).asin();
        }
        *self.play_render_cache.get_mut() = PlayRenderCache::default();
        self.refresh_camera_render_models();
        Ok(())
    }

    /// Телепорт сущности в точку (SetPosition; поворот и масштаб ноды
    /// сохраняются).
    /// Камеры (35b): активная — в play_cam, прочие — мировая поза ноды.
    pub(crate) fn bg_set_position(&mut self, id: u64, pos: Vec3) {
        match self.bg_camera_pose(id) {
            Some(BgCamPose::Active(p)) => {
                p.pos = pos;
                return;
            }
            Some(BgCamPose::Node(idx)) => {
                let rot = decompose_trs_of(&self.cameras[idx].transform);
                let world_m = trs(pos, rot, Vec3::ONE);
                let (parent, cam_id) = match self.cameras.get(idx) {
                    Some(c) => (c.parent, c.id),
                    None => (None, 0),
                };
                let local = match self.entity_parent_world_of(parent, cam_id) {
                    Some(pw) => pw.inverse() * world_m,
                    None => world_m,
                };
                let c = &mut self.cameras[idx];
                c.local = local;
                c.transform = world_m;
                self.refresh_camera_render_models();
                return;
            }
            None => {}
        }
        let Some(o) = self.instances.iter_mut().find(|o| o.id == id) else {
            // Пустышка/огонь: телепорт через мир-позу ноды (поворот/масштаб
            // сохраняются).
            if let Some((_, rot, scale)) = self
                .groups
                .iter()
                .find(|g| g.id == id)
                .map(|g| crate::scene::decompose_trs(g.transform))
                .or_else(|| {
                    self.lights
                        .iter()
                        .find(|l| l.id == id)
                        .map(|l| crate::scene::decompose_trs(l.transform))
                })
            {
                self.bg_set_node_pose(id, pos, rot, scale);
            }
            return;
        };
        // Телепорт меняет только позицию; масштаб ноды сохраняется.
        let (_, rot, scale) = crate::scene::decompose_trs(o.instance.transform);
        let m = trs(pos, rot, scale);
        o.instance.prev_transform = o.instance.transform;
        o.local = m;
        o.instance.transform = m;
        self.bg_grounded.remove(&id);
        self.bg_ground_entity.remove(&id);
        self.footsteps.reset_entity(id);
        self.sync_kinematic_collider(id);
    }

    /// Поза игровой камеры «смотреть из точки на цель» (CameraLookAt; та же
    /// математика, что у FollowCamera). Пишет play_cam немедленно — тик
    /// скриптов идёт после fly-обновления камеры и до extract.
    /// В ручном взгляде (play_cam_manual) скрипт даёт ТОЧКУ ВРАЩЕНИЯ
    /// (target — игрок) и радиус (|eye − target|): камера встаёт на сферу
    /// орбиты по пользовательским yaw/pitch и смотрит на цель — мышь
    /// вращает её вокруг игрока, а не на месте.
    pub(crate) fn bg_camera_look_at(&mut self, eye: Vec3, target: Vec3) {
        if self.play_cam_manual {
            let dist = (eye - target).length();
            let dir = camera_dir(self.play_cam.yaw, self.play_cam.pitch);
            self.play_cam.pos = target - dir * dist;
            return;
        }
        let dir = (target - eye).normalize_or_zero();
        self.play_cam = PlayCamera {
            pos: eye,
            yaw: dir.z.atan2(dir.x),
            pitch: dir.y.clamp(-1.0, 1.0).asin(),
            roll: 0.0,
        };
    }

    /// Сдвиг «персонажа» физикой (MoveCharacter, 34c): капсула в позе
    /// сущности скользит по геометрии; дельта применяется на месте,
    /// возвращает grounded (None — нет физики или сущности). Собственное
    /// kinematic-тело сущности исключается из запроса (иначе первый шаг
    /// блокируется своим коллайдером) и следует за сущностью
    /// (set_next_kinematic — коллайдер не остаётся на спавне). Сущность
    /// доворачивается лицом к горизонтальному направлению движения. Стоя на
    /// kinematic-носителе (платформа), персонаж переносится его приростом.
    pub(crate) fn bg_move_character(
        &mut self,
        id: u64,
        desired: Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
    ) -> Option<bool> {
        self.bg_move_character_ex(
            id,
            desired,
            radius,
            half_height,
            dt,
            &graphon_physics::CharacterSettings::default(),
        )
        .map(|m| m.grounded)
    }

    /// Расширенный ход капсулы: настройки и полный результат не теряются
    /// на границе physics → app.
    pub(crate) fn bg_move_character_ex(
        &mut self,
        id: u64,
        desired: Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
        settings: &graphon_physics::CharacterSettings,
    ) -> Option<graphon_physics::CharacterMove> {
        self.bg_move_character_push_ex(id, desired, radius, half_height, dt, settings, 0.0)
    }

    /// Extended capsule motion with optional impulses against dynamic bodies.
    /// push_force = 0 preserves collision-only movement for existing callers.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn bg_move_character_push_ex(
        &mut self,
        id: u64,
        desired: Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
        settings: &graphon_physics::CharacterSettings,
        push_force: f32,
    ) -> Option<graphon_physics::CharacterMove> {
        let pos = self.bg_self_pos(id)?;
        let was_grounded = self.bg_grounded.get(&id).copied().unwrap_or(false);
        let feet = Vec3::new(pos.x, pos.y - half_height - radius + 0.1, pos.z);
        // Перенос входит в тот же capsule move, поэтому носитель не может
        // протолкнуть персонажа сквозь стену после collision resolve.
        let carrier = if was_grounded {
            self.play_physics
                .as_mut()
                .and_then(|p| p.ground_motion_at(id, feet, pos))
        } else {
            None
        };
        let mut total_desired = desired;
        let mut carrier_delta = Vec3::ZERO;
        if let Some((carry, _linear_delta)) = carrier {
            total_desired += carry;
            carrier_delta = carry;
            if dt > 1e-6 {
                // Наследуем скорость ТОЧКИ ОПОРЫ: у вращающейся платформы
                // центр может стоять, а персонаж вне центра — двигаться.
                let current = carry / dt;
                // OnKey может задать jump после основного OnFixedUpdate.
                // На первом восходящем тике нулевая дельта уже остановившейся
                // платформы не должна стирать скорость последнего takeoff.
                if desired.y <= 0.0 || current.length_squared() > 1e-10 {
                    self.bg_air_carrier_velocity.insert(id, current);
                }
            }
        } else if !was_grounded {
            // После схода/прыжка сохраняем последнюю скорость носителя до
            // посадки. На земле этот путь выключен — двойного carry нет.
            let inherited = self
                .bg_air_carrier_velocity
                .get(&id)
                .copied()
                .unwrap_or(Vec3::ZERO)
                * dt;
            carrier_delta = inherited;
            total_desired += inherited;
        }
        let movement = {
            let phys = self.play_physics.as_mut()?;
            if push_force.is_finite() && push_force > 0.0 {
                phys.move_character_push_ex(
                    id,
                    pos,
                    total_desired,
                    radius,
                    half_height,
                    dt,
                    settings,
                    push_force,
                )
                .0
            } else {
                phys.move_character_ex(id, pos, total_desired, radius, half_height, dt, settings)
            }
        };
        let ground_entity = self
            .play_physics
            .as_ref()
            .and_then(|phys| phys.character_ground_entity(&movement));
        if let Some(ground) = ground_entity {
            self.bg_ground_entity.insert(id, ground);
        } else {
            self.bg_ground_entity.remove(&id);
        }
        if movement.grounded && carrier.is_none() {
            self.bg_air_carrier_velocity.remove(&id);
        }
        self.bg_translate(id, movement.delta);
        // Поворот в сторону движения (third-person): ГОРИЗОНТАЛЬНОЕ ЖЕЛАЕМОЕ
        // направление (desired, до коллизий — слайд о стену и депенетрация
        // не крутят стоящего персонажа) задаёт целевой yaw. Фронт меша —
        // локальная −Z (конвенция look_at, как у камер): rot.y =
        // atan2(−dx, −dz). Доворот плавный по короткой дуге.
        let flat = Vec3::new(desired.x, 0.0, desired.z);
        if flat.length() > 1e-4 {
            let target_yaw = (-flat.x).atan2(-flat.z);
            if let Some(o) = self.instances.iter_mut().find(|o| o.id == id) {
                let (pos, mut rot, scale) = crate::scene::decompose_trs(o.instance.transform);
                // Короткая дуга: нормализация разницы в −π..π.
                let mut diff = (target_yaw - rot.y) % std::f32::consts::TAU;
                if diff > std::f32::consts::PI {
                    diff -= std::f32::consts::TAU;
                }
                if diff < -std::f32::consts::PI {
                    diff += std::f32::consts::TAU;
                }
                rot.y += diff * (1.0 - (-12.0 * dt).exp());
                let m = trs(pos, rot, scale);
                // bg_translate уже сохранил предыдущую fixed-позу; не затираем
                // её здесь новой позицией — иначе velocity и интерполяция нулевые.
                o.local = m;
                o.instance.transform = m;
            }
        }
        self.sync_kinematic_collider(id);
        self.footstep_movement(id, &movement, dt, carrier_delta);
        Some(movement)
    }

    /// Чистая проверка возможности выпрямить капсулу.
    pub(crate) fn bg_character_can_stand(
        &self,
        id: u64,
        radius: f32,
        current_half_height: f32,
        standing_half_height: f32,
    ) -> Option<bool> {
        let pos = self.bg_self_pos(id)?;
        Some(self.play_physics.as_ref()?.can_stand_character(
            id,
            pos,
            radius,
            current_half_height,
            standing_half_height,
        ))
    }

    // ─── API анимации из скриптов (этап 31c): клип — индекс в списке
    // окна «Анимация», слой — 0 (база)..3; без аниматора — no-op ────

    /// Играть клип на слое аниматора сущности.
    /// One-shot звук в точке сущности (37b): запрос уходит в очередь
    /// мира, main дренит её в AudioSystem::play_oneshot после update.
    /// bus — шина микшера (пусто — напрямую в мастер).
    pub(crate) fn bg_play_sound(
        &mut self,
        id: u64,
        buffer: &str,
        bus: &str,
        gain: f32,
        pitch: f32,
        trim: (f32, f32),
    ) {
        let normalized = if self.alife_gameplay_active() {
            self.ensure_audio_buffer(buffer);
            super::load::normalize_audio_buffer_key(buffer)
        } else {
            None
        };
        let buffer = normalized.as_deref().unwrap_or(buffer);
        let pos = self.bg_self_pos(id).unwrap_or(Vec3::ZERO);
        self.play_sound_requests.push(PlaySoundRequest {
            buffer: buffer.to_string(),
            bus: bus.to_string(),
            pos,
            gain: gain.max(0.0),
            pitch: pitch.max(0.01),
            trim,
            options: graphon_audio::OneShotOptions::default(),
        });
    }

    /// Луп-звук сущности (37b): upsert по ключу (сущность, нода).
    /// Повторный exec обновляет громкость/питч; смена буфера пересоздаёт
    /// запись — sync_emitters погасит старый источник и создаст новый.
    /// bus — шина микшера (пусто — напрямую в мастер).
    pub(crate) fn bg_play_sound_loop(
        &mut self,
        id: u64,
        key: &str,
        buffer: &str,
        bus: &str,
        gain: f32,
        pitch: f32,
        trim: (f32, f32),
    ) {
        let normalized = if self.alife_gameplay_active() {
            self.ensure_audio_buffer(buffer);
            super::load::normalize_audio_buffer_key(buffer)
        } else {
            None
        };
        let buffer = normalized.as_deref().unwrap_or(buffer);
        if let Some(s) = self.bg_sounds.iter_mut().find(|s| s.name == key) {
            if s.buffer != buffer {
                s.buffer = buffer.to_string();
            }
            s.bus = bus.to_string();
            s.gain = gain.max(0.0);
            s.pitch = pitch.max(0.01);
            s.trim = trim;
            return;
        }
        self.bg_sounds.push(BgSound {
            name: key.to_string(),
            buffer: buffer.to_string(),
            bus: bus.to_string(),
            owner: id,
            gain: gain.max(0.0),
            pitch: pitch.max(0.01),
            trim,
        });
    }

    /// Погасить все луп-звуки сущности (37b) — StopSound своей ноды/графа.
    pub(crate) fn bg_stop_sound_loops(&mut self, id: u64) {
        self.bg_sounds.retain(|s| s.owner != id);
    }

    /// Громкость всех луп-звуков сущности (37b) — SetVolume.
    pub(crate) fn bg_set_sound_volume(&mut self, id: u64, gain: f32) {
        for s in self.bg_sounds.iter_mut().filter(|s| s.owner == id) {
            s.gain = gain.max(0.0);
        }
    }

    pub(crate) fn bg_play_anim(&mut self, id: u64, clip: usize, layer: usize, fade: f32) {
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        a.controller.play_on(layer, clip, fade);
    }

    /// Погасить клип аниматора сущности (во всех слоях).
    pub(crate) fn bg_stop_anim(&mut self, id: u64, clip: usize, fade: f32) {
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        a.controller.stop_clip_everywhere(clip, fade);
    }

    /// Играть клип по строке (51b): строка = имя или тег клипа скин-ассета;
    /// число как строка — старый индексный путь (графы 30c). Не найдено —
    /// warn, no-op. Нет аниматора/скина — no-op.
    pub(crate) fn bg_play_anim_str(&mut self, id: u64, clip: &str, layer: usize, fade: f32) {
        let Some(idx) = self.anim_clip_resolved(id, clip) else {
            return;
        };
        self.bg_play_anim(id, idx, layer, fade);
    }

    /// Погасить клип по строке (51b), как `bg_play_anim_str`.
    pub(crate) fn bg_stop_anim_str(&mut self, id: u64, clip: &str, fade: f32) {
        let Some(idx) = self.anim_clip_resolved(id, clip) else {
            return;
        };
        self.bg_stop_anim(id, idx, fade);
    }

    /// Резолв строки «имя|тег|старый индекс» в индекс клипа меша сущности.
    /// None — инстанс/скин нет, строка пустая или совпадений нет (warn).
    pub(crate) fn anim_clip_resolved(&self, id: u64, clip: &str) -> Option<usize> {
        let obj_idx = self.instances.iter().position(|o| o.id == id)?;
        let mesh = self.instances[obj_idx].instance.mesh;
        let skin = self.meshes.skin_of(mesh)?;
        let what = clip.trim();
        let found = skin_clip_resolved(skin, what);
        if found.is_none() && !what.is_empty() {
            log::warn!("behavior: клип по имени/тегу «{what}» не найден");
        }
        found
    }

    /// Играет секцию монтажа на слое аниматора сущности (51a): реестр
    /// секций — скин-ассет меша.
    pub(crate) fn bg_play_section(&mut self, id: u64, section: usize, layer: usize, fade: f32) {
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let sections: Option<Vec<_>> = self
            .instances
            .get(idx)
            .and_then(|o| self.meshes.skin_of(o.instance.mesh))
            .map(|s| s.sections.clone());
        let Some(sections) = sections else { return };
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        a.controller
            .play_section_on(layer, &sections, section, fade);
    }

    /// Жёсткий прыжок в секцию монтажа аниматора сущности (51a).
    pub(crate) fn bg_jump_section(&mut self, id: u64, section: usize, layer: usize) {
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let sections: Option<Vec<_>> = self
            .instances
            .get(idx)
            .and_then(|o| self.meshes.skin_of(o.instance.mesh))
            .map(|s| s.sections.clone());
        let Some(sections) = sections else { return };
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        a.controller.jump_section_on(layer, &sections, section);
    }

    /// Вес слоя аниматора сущности.
    pub(crate) fn bg_set_anim_layer_weight(&mut self, id: u64, layer: usize, weight: f32) {
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        a.controller.set_layer_weight(layer, weight);
    }

    /// Цель-сущность для aim-модификаторов аниматора сущности (32a):
    /// аниматор поворачивает цепочку за позицией цели. None — сброс.
    pub(crate) fn bg_set_aim_target_entity(&mut self, id: u64, at: Option<u64>) {
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        for m in &mut a.controller.modifiers {
            if matches!(m, graphon_render::pose_mod::PoseModifier::Aim(_)) {
                m.set_target_entity(at);
            }
        }
    }

    /// Цель-сущность для look-модификаторов аниматора сущности (32a).
    pub(crate) fn bg_set_look_target_entity(&mut self, id: u64, at: Option<u64>) {
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        for m in &mut a.controller.modifiers {
            if matches!(m, graphon_render::pose_mod::PoseModifier::Look(_)) {
                m.set_target_entity(at);
            }
        }
    }

    /// Цель конкретной two-bone цепочки, идентифицируемой конечной
    /// костью. Не перенаправляет остальные руки/ноги того же актёра.
    pub(crate) fn set_actor_ik_goal(&mut self, actor: u64, tip: &str, target: Option<u64>) -> bool {
        if tip.is_empty() || target.is_some_and(|id| self.world_transform_of(id).is_none()) {
            return false;
        }
        let Some(index) = self.instances.iter().position(|o| o.id == actor) else {
            return false;
        };
        let Some(animator) = self.animators.iter_mut().find(|a| a.instance == index) else {
            return false;
        };
        let Some(skin) = self.meshes.skin_of(animator.mesh) else {
            return false;
        };
        let Some(bone) = skin.skeleton.names.iter().position(|name| name == tip) else {
            return false;
        };
        let mut matched = false;
        for modifier in &mut animator.controller.modifiers {
            if let graphon_render::pose_mod::PoseModifier::TwoBoneIk(ik) = modifier {
                if ik.chain.last().is_some_and(|&index| index as usize == bone) {
                    ik.target_entity = target;
                    ik.target_world = None;
                    matched = true;
                }
            }
        }
        matched
    }

    /// Цель-сущность для two-bone IK аниматора сущности (32b).
    pub(crate) fn bg_set_ik_target_entity(&mut self, id: u64, at: Option<u64>) {
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        for m in &mut a.controller.modifiers {
            if matches!(m, graphon_render::pose_mod::PoseModifier::TwoBoneIk(_)) {
                m.set_target_entity(at);
            }
        }
    }

    /// Рантайм-цель ИК-стрипа NLA (этап 53): оверрайд в `NlaPlayback`
    /// для стрипа с целью «скрипт» (`NlaIkTarget::Runtime`); имя стрипа —
    /// из тела ноды. Сущность хранится по имени ноды — позиция резолвится
    /// каждый кадр в extract. Some — записать/переадресовать (повторная
    /// запись во время отвода возобновляет цель с текущего веса);
    /// None — начать отвод: запись остаётся, вес дотикает до нуля в
    /// update и запись удаляется (плавный отвод вместо обреза).
    pub(crate) fn bg_set_nla_ik_target(&mut self, id: u64, strip: &str, at: Option<u64>) {
        let strip = strip.trim();
        if strip.is_empty() {
            return;
        }
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        let Some(pb) = a.nla.as_mut() else {
            return;
        };
        match at {
            Some(target_id) => {
                let Some(goal) = self.instances.iter().find(|o| o.id == target_id) else {
                    log::warn!("NLA ИК «{strip}»: сущность {target_id} не найдена");
                    return;
                };
                let target = graphon_render::nla::NlaIkTarget::Entity {
                    node: goal.name.clone(),
                    offset: [0.0; 3],
                };
                match pb.ik_overrides.get_mut(strip) {
                    // Повторный захват во время отвода — с текущего веса.
                    Some(o) => {
                        o.target = target;
                        o.active = true;
                    }
                    None => {
                        pb.ik_overrides.insert(
                            strip.to_string(),
                            graphon_render::nla::NlaIkOverride::new(target),
                        );
                    }
                }
            }
            None => {
                if let Some(o) = pb.ik_overrides.get_mut(strip) {
                    o.active = false;
                }
            }
        }
    }

    /// Root motion сущности (32c): двигает ли анимация сущность.
    pub(crate) fn bg_set_root_motion(&mut self, id: u64, on: bool) {
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        a.controller.root_motion = on;
    }

    /// Играет бленд-спейс на слое аниматора сущности (32d).
    pub(crate) fn bg_play_blend_space(&mut self, id: u64, space: usize, layer: usize, fade: f32) {
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        a.controller.play_space(layer, space, fade);
    }

    /// Гасит бленд-спейс аниматора сущности (во всех слоях).
    pub(crate) fn bg_stop_blend_space(&mut self, id: u64, space: usize, fade: f32) {
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        a.controller.stop_space_everywhere(space, fade);
    }

    /// Параметр бленд-спейсов сущности в единицах осей (32d).
    pub(crate) fn bg_set_anim_param(&mut self, id: u64, axis: usize, value: f32) {
        let Some(at) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == at) else {
            return;
        };
        a.controller.set_anim_param(axis, value);
    }

    /// Забыть сущность в рантайме отрядов: групповые Entity-переменные и
    /// заявки слотов (как цель, так и агент) на неё больше не живые.
    pub(super) fn bg_forget_entity(&mut self, id: u64) {
        self.bg_group_vars
            .retain(|_, v| !matches!(v, crate::behavior_graph::BgValue::Entity(e) if *e == id));
        self.bg_slots.remove(&id);
        self.nav_requests
            .retain(|(requester, _, _), _| *requester != id);
        self.nav_ready
            .retain(|(requester, _, _), _| *requester != id);
        self.nav_queue.retain(|(requester, _, _)| *requester != id);
        let executor = &self.nav_executor;
        self.nav_inflight.retain(|(requester, _, _), key| {
            if *requester == id {
                executor.cancel(key);
                false
            } else {
                true
            }
        });
        self.bg_spatial_stamp = f32::NEG_INFINITY;
        for claims in self.bg_slots.values_mut() {
            claims.retain(|c| c.claimant != id);
        }
    }

    /// Удаление объекта из геймплея (этап 23b, симметрично
    /// [`World::spawn_gameplay_object`]): вне undo — снимок Play откатит.
    /// Дети (объекты и пустышки) переезжают в корень, тело физики сносится.
    pub fn remove_gameplay_object(&mut self, id: u64) -> bool {
        let previous = self
            .simulation_object_for_node(id)
            .and_then(|_| self.world_transform_of(id));
        let removed = self.remove_gameplay_object_inner(id);
        // Отряды: ссылку забываем только когда сущности больше нет
        // (удалена или не существовала). Живой неподдерживаемый пул
        // (камера/эмиттер/декаль) остаётся целью — inner вернул false.
        if removed || !self.entity_exists(id) {
            self.bg_forget_entity(id);
            self.alife_on_destroy(id, previous);
            self.vehicle_telemetry.remove(&id);
            self.vehicle_resources.remove(&id);
            self.vehicle_drivetrain_commands.remove(&id);
        }
        removed
    }

    fn remove_gameplay_object_inner(&mut self, id: u64) -> bool {
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            // Огонь/пустышка (Destroy из скрипта): удаляются так же; дети
            // пустышки — в корни, листья (камеры/свет/звук) — detach.
            if let Some(li) = self.lights.iter().position(|l| l.id == id) {
                self.lights.remove(li);
                self.detach_children_of(id);
                self.recompute_hierarchy();
                self.touch();
                return true;
            }
            if let Some(gi) = self.groups.iter().position(|g| g.id == id) {
                self.groups.remove(gi);
                for c in &mut self.instances {
                    if c.parent == Some(id) {
                        c.parent = None;
                    }
                }
                for g in &mut self.groups {
                    if g.parent == Some(id) {
                        g.parent = None;
                    }
                }
                self.detach_children_of(id);
                self.recompute_hierarchy();
                self.touch();
                return true;
            }
            return false;
        };
        self.instances.remove(idx);
        self.bg_grounded.remove(&id);
        self.bg_ground_entity.remove(&id);
        self.footsteps.reset_entity(id);
        self.bg_air_carrier_velocity.remove(&id);
        // Аниматоры индексные: без компенсации слоты едут на чужие
        // сущности/за границу списка (паника в update следующего кадра).
        self.note_instance_removed(idx, id);
        for c in &mut self.instances {
            if c.parent == Some(id) {
                c.parent = None;
            }
        }
        for g in &mut self.groups {
            if g.parent == Some(id) {
                g.parent = None;
            }
        }
        // Дети-листья (35a камеры, 39 свет/звук/частицы/декали): хозяин
        // удалён — в корни, мировая запекается.
        self.detach_children_of(id);
        if let Some(phys) = self.play_physics.as_mut() {
            phys.remove_body(id);
        }
        self.recompute_hierarchy();
        // Теговый слой: инстанс удалён — кэш find_by_tag протух.
        self.tag_version += 1;
        self.touch();
        true
    }

    /// Загрузка .geb по пути ассета (этап 23b): uid из .meta — стабильный.
    /// Повторный вызов перечитывает (правки из панели).
    pub fn load_behavior_graph(&mut self, path: &str) -> Result<u64, String> {
        let (uid, graph) = crate::behavior_graph::load_asset(path)?;
        self.install_component_graph_asset(uid,graph,path)?;
        Ok(uid)
    }

    /// Обновить скрипт в мире из текста (undo/redo панели, этап 23b).
    pub fn store_behavior_graph(&mut self, path: &str, text: &str) -> Result<u64, String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::BehaviorGraph)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let graph =
            crate::behavior_graph::load_geb_str(text).map_err(|e| format!("{path}: {e}"))?;
        self.install_component_graph_asset(uid,graph,path)?;
        self.touch();
        Ok(uid)
    }

    /// uid загруженного скрипта по rel-пути ассета (браузер/панель).
    pub fn behavior_uid_of(&self, rel: &str) -> Option<u64> {
        let key = graph_rel_key(rel);
        self.behavior_graph_paths
            .iter()
            .find(|(_, p)| **p == key)
            .map(|(uid, _)| *uid)
    }

    /// Сброс сессионных блокировок: start/stop Play и смена сцены.
    fn reset_play_controls(&mut self) {
        self.player_control_enabled = true;
        self.camera_control_enabled = true;
        self.player_control_epoch = 0;
        self.play_input_state.release_all();
        self.play_fixed_input_state.release_all();
    }

    /// Графы продолжат получать события и dt, но без действий/осей ввода.
    pub fn set_play_player_control(&mut self, enabled: bool) -> bool {
        if !self.playing {
            return false;
        }
        if self.player_control_enabled == enabled {
            return true;
        }
        self.player_control_enabled = enabled;
        if !enabled {
            self.player_control_epoch = self.player_control_epoch.wrapping_add(1);
            self.play_input_state.release_all();
            self.play_fixed_input_state.release_all();
            self.play_cam_manual = false;
        }
        true
    }

    /// Ручной взгляд/полёт и ввод camera-графов. Скриптовое движение
    /// камер и Timeline не блокируются.
    pub fn set_play_camera_control(&mut self, enabled: bool) -> bool {
        if !self.playing {
            return false;
        }
        self.camera_control_enabled = enabled;
        if !enabled {
            self.play_cam_manual = false;
        }
        true
    }

    /// Шаг Play: поведение активной камеры из [`InputState`] (этап 21d —
    /// первая «летающая» камера). Взгляд едет только от накопленных дельт
    /// мыши (их копит main.rs при захвате курсора), оси — от клавиш.
    /// С 35b поза в конце кадра уезжает в активную камеру-сущность
    /// ([`World::sync_play_camera_to_node`]): Stop откатит мир снимком.
    pub fn play_update(&mut self, input: &crate::input::InputState, dt: f32) {
        if !self.playing {
            return;
        }
        if self.inspect_session.is_some() {
            // Inspect consumes only its configured actions; gameplay graphs
            // never receive stale movement/fire edges during an inspection.
            self.play_input_state = input.clone();
            self.play_input_state.release_all();
            self.play_fixed_input_state.release_all();
            self.update_inspection(input, dt);
            return;
        }
        if self.update_vehicle_advanced(input) {
            self.play_input_state.release_all();
            self.play_fixed_input_state.release_all();
            return;
        }
        // Снимок ввода кадра — поведениями (FpsController и пр.).
        self.play_input_state = input.clone();
        if !self.player_control_enabled {
            self.play_input_state.release_all();
            self.play_fixed_input_state.release_all();
            return;
        }
        self.play_fixed_input_state.latch_fixed_frame(input);
        if !self.camera_control_enabled || self.sequence_owns_camera() {
            return;
        }
        let (speed_base, sens) = match self.play_source_camera() {
            Some(c) => (c.speed, c.sensitivity * 0.001),
            None => (CAMERA_SPEED, Self::PLAY_CAM_SENS),
        };
        let speed = if input.action("sprint") {
            speed_base * 2.0
        } else {
            speed_base
        };
        let (dx, dy) = input.look;
        // Первая дельта мыши — ручной взгляд: скриптовые CameraLookAt с
        // этого кадра ведут только позицию (см. play_cam_manual).
        if dx != 0.0 || dy != 0.0 {
            self.play_cam_manual = true;
        }
        self.play_cam.yaw += (dx as f32) * sens;
        // Экранный Y растёт вниз — тангаж вверх от тяги мыши вниз.
        self.play_cam.pitch = (self.play_cam.pitch - (dy as f32) * sens)
            .clamp(-89.0f32.to_radians(), 89.0f32.to_radians());
        let f = camera_dir(self.play_cam.yaw, self.play_cam.pitch);
        let right = vec3(-f.z, 0.0, f.x);
        let move_dir = f * input.move_forward + right * input.move_strafe + Vec3::Y * input.move_up;
        if move_dir.length_squared() > 1e-8 {
            self.play_cam.pos += move_dir.normalize() * speed * dt;
        }
    }

    /// Чувствительность Play-камеры без сущности (rad/px) — как у
    /// редакторской свободной камеры.
    const PLAY_CAM_SENS: f32 = 0.0022;

    /// Доля междутика для render-интерполяции. Gameplay продолжает читать
    /// актуальные fixed-состояния; сглаживаются только позы кадра.
    pub(crate) fn play_render_alpha(&self) -> f32 {
        if !self.playing || self.play_physics.is_none() {
            1.0
        } else {
            (self.physics_accum / PLAY_FIXED_DT).clamp(0.0, 1.0)
        }
    }

    /// Поза play_cam → активная камера-сущность (35b, write-through):
    /// мировой базис из yaw/pitch/roll (camera_basis_roll — согласован с
    /// camera_pose_decompose start_play), local — через инверс родителя.
    /// Дети у камеры невозможны (лист иерархии) — recompute не нужен.
    pub(crate) fn sync_play_camera_to_node(&mut self) {
        // Inspection is a temporary view. Do not write its orbit pose into
        // the authored camera entity (and therefore into .ges/.gesave).
        if self.inspect_session.is_some() {
            return;
        }
        let Some(src_id) = self.play_source_camera_id() else {
            return;
        };
        let Some(idx) = self.cameras.iter().position(|c| c.id == src_id) else {
            return;
        };
        let world_m = camera_basis_roll(
            self.play_cam.pos,
            self.play_cam.yaw,
            self.play_cam.pitch,
            self.play_cam.roll,
        );
        let (parent, cam_id) = match self.cameras.get(idx) {
            Some(c) => (c.parent, c.id),
            None => (None, 0),
        };
        let local = match self.entity_parent_world_of(parent, cam_id) {
            Some(pw) => pw.inverse() * world_m,
            None => world_m,
        };
        let c = &mut self.cameras[idx];
        c.local = local;
        c.transform = world_m;
    }

    /// Полный снимок мутируемого контента мира (On Play): правки Play —
    /// трансформы, симуляции, время — откатываются [`World::restore`] на
    /// Stop. Библиотеки ассетов и режимы рендера не входят: Play их не
    /// трогает; scene_version не входит — restore делает touch().
    pub fn snapshot(&self) -> WorldSnapshot {
        WorldSnapshot {
            prefab_instances: self.prefab_instances.clone(),
            unresolved_prefabs: self.unresolved_prefabs.clone(),
            prefab_links: self.prefab_links.clone(),
            deformable_scene: self.deformable_scene.clone(),
            instances: self.instances.clone(),
            scene_scatter: self.scene_scatter.clone(),
            lights: self.lights.clone(),
            groups: self.groups.clone(),
            cameras: self.cameras.clone(),
            emitters: self.emitters.clone(),
            particles: self.particles.clone(),
            decals: self.decals.clone(),
            planar_material_bindings: self.planar_material_bindings.clone(),
            inactive_planar_bindings: self.inactive_planar_bindings.clone(),
            post_volumes: self.post_volumes.clone(),
            animators: self.animators.clone(),
            sync_groups: self.sync_groups.clone(),
            fog_volume_nodes: self.fog_volume_nodes.clone(),
            reflection_probe_nodes: self.reflection_probe_nodes.clone(),
            weather: self.weather,
            weather_runtime: self.weather_runtime,
            weather_preview: self.weather_preview,
            time_of_day: self.time_of_day.clone(),
            time_state: self.time_state.clone(),
            sun: self.sun,
            sky_mode: self.sky_mode(),
            atmosphere: self.atmosphere,
            ambient_sky: self.ambient_sky,
            ambient_ground: self.ambient_ground,
            exposure: self.exposure,
            post: self.post,
            scene_lut: self.scene_lut.clone(),
            scene_dirt: self.scene_dirt.clone(),
            cloud_thickness: self.cloud_thickness.clone(),
            authored_global_fog: self.fog_authored.global_enabled,
            fog_enabled: self.fog_enabled,
            local_fog_enabled: self.local_fog_enabled,
            fog: self.fog.clone(),
            time_s: self.time_s,
            ui_doc: self.ui_doc.clone(),
            ui_lang: self.ui_lang.clone(),
            ui_theme_override: self.ui_theme_override.clone(),
            ui_src: self.ui_src.clone(),
            sequence: self.sequence_authoring_state(),
        }
    }

    /// Восстановление мира из снимка (On Stop). Симуляция частиц —
    /// с нуля: пулы — runtime-состояние, авторские ноды вернул снимок.
    pub fn restore(&mut self, s: WorldSnapshot) {
        self.prefab_instances = s.prefab_instances;
        self.unresolved_prefabs = s.unresolved_prefabs;
        self.prefab_links = s.prefab_links;
        self.prefab_reload.invalidate_index();
        self.deformable_scene = s.deformable_scene;
        self.deformable_play = None;
        self.deformable_load_error = None;
        self.instances = s.instances;
        self.scene_scatter = s.scene_scatter;
        // Теги могли измениться за сессию Play — кэш запросов протух.
        self.tag_version += 1;
        self.lights = s.lights;
        self.groups = s.groups;
        self.cameras = s.cameras;
        self.emitters = s.emitters;
        self.particles = s.particles;
        self.decals = s.decals;
        self.planar_material_bindings = s.planar_material_bindings;
        self.inactive_planar_bindings = s.inactive_planar_bindings;
        self.post_volumes = s.post_volumes;
        self.animators = s.animators;
        self.sync_groups = s.sync_groups;
        self.anim_events.clear();
        self.anim_curves.clear();
        self.fog_volume_nodes = s.fog_volume_nodes;
        self.reflection_probe_nodes = s.reflection_probe_nodes;
        // Свет/окружение/пост/туман секвенция пишет как свойства кадра —
        // снимок возвращает авторские значения (возврат exposure/post и пр.).
        self.time_of_day = s.time_of_day;
        self.weather = s.weather;
        self.weather_runtime = s.weather_runtime;
        self.weather_preview = s.weather_preview;
        self.time_state = s.time_state;
        self.time_state.invalidate_history();
        self.time_overrides = Default::default();
        self.sun = s.sun;
        self.cloud_thickness = s.cloud_thickness;
        self.atmosphere = s.atmosphere;
        if let Err(e) = self.set_sky_mode(s.sky_mode) {
            log::warn!("Restore sky: {e}");
        }
        self.ambient_sky = s.ambient_sky;
        self.ambient_ground = s.ambient_ground;
        self.exposure = s.exposure;
        self.post = s.post;
        self.scene_lut = s.scene_lut;
        self.reload_cloud_thickness_in(std::path::Path::new(crate::asset_ids::ASSETS_ROOT));
        self.scene_dirt = s.scene_dirt;
        self.reload_scene_dirt_in(std::path::Path::new(crate::asset_ids::ASSETS_ROOT));
        self.reload_scene_lut();
        self.sync_local_post_inputs();
        self.refresh_camera_post_assets();
        self.fog_authored.global_enabled = s.authored_global_fog;
        self.fog_enabled = s.fog_enabled;
        self.local_fog_enabled = s.local_fog_enabled;
        self.fog = s.fog;
        self.time_s = s.time_s;
        // UI-состояние возвращается вместе с контентом: подмены в Play
        // («Играть из стартовой», «Загрузить сцену») меняли ui_doc/ui_src
        // вместе с миром. Рантайм пересобирается из вернувшихся ui_src —
        // та же семантика, что у stop_play для обычного Play.
        self.ui_doc = s.ui_doc;
        self.ui_lang = s.ui_lang;
        self.ui_theme_override = s.ui_theme_override;
        self.ui_src = s.ui_src;
        // Секвенция — из редакторской сцены: подмена мира в Play не должна
        // оставлять чужие refs/тейки/слои после Stop.
        self.restore_sequence_authoring(s.sequence);
        self.rebuild_ui();
        self.particle_sim = crate::particles::ParticleSimulator::default();
        self.particle_frame = Default::default();
        self.recompute_hierarchy();
        self.touch();
    }
}

// ─── Тесты: физика дочерних объектов (52c) ─────────────────────────────────

#[cfg(test)]
mod physics_children {
    use super::*;
    use std::collections::BTreeMap;

    const FLOOR: u64 = 5200;

    /// Позиция из TRS-матрицы (у glam Mat4 нет поля translation).
    fn pos(m: Mat4) -> Vec3 {
        m.to_scale_rotation_translation().2
    }
    const GROUP: u64 = 5201;
    const CUBE: u64 = 5202;
    const PLAT: u64 = 5203;

    fn body_object(
        id: u64,
        parent: Option<u64>,
        local: Mat4,
        kind: graphon_physics::BodyKind,
    ) -> crate::world::WorldObject {
        crate::world::WorldObject {
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            grass: None,
            scatter: None,
            id,
            name: format!("obj{id}"),
            parent,
            tags: Vec::new(),
            layer: 0,
            local,
            physics: Some(graphon_physics::BodyParams {
                kind,
                ..Default::default()
            }),
            ragdoll: false,
            behavior_graph: Vec::new(),
            script_params: BTreeMap::new(),
            enabled: true,
            instance: MeshInstance {
                lod_override: None,
                sg_params: BTreeMap::new(),
                material_params: BTreeMap::new(),
                material_asset: 0,
                mesh: graphon_render::mesh::MeshId::CUBE,
                transform: local,
                prev_transform: local,
                material: graphon_render::snapshot::MaterialSnapshot::default(),
                transparent: false,
                cast_shadows: true,
                surface_mats: BTreeMap::new(),
                surface_params: BTreeMap::new(),
                morph_weights: Vec::new(),
                reflection_probes: Default::default(),
                reflection_probe_anchor: 0,
            },

            canvas: None,
        }
    }

    fn group_node(id: u64, local: Mat4) -> GroupNode {
        GroupNode {
            id,
            local,
            transform: local,
            prev_transform: local,
            ..Default::default()
        }
    }

    /// Инвариант 52c: мировая поза объекта из иерархии (instance.transform,
    /// после recompute) совпадает с мировой позой тела рапира.
    fn assert_body_matches_instance(world: &World, id: u64) {
        let body = world
            .play_physics
            .as_ref()
            .unwrap()
            .body_transform(id)
            .expect("тело есть");
        let o = world.instances.iter().find(|o| o.id == id).unwrap();
        let (bp, ip) = (pos(body), pos(o.instance.transform));
        assert!(
            (bp - ip).length() < 1e-3,
            "тело {id}: физика {bp:?} vs иерархия {ip:?}"
        );
    }

    /// 52c: динамический ребёнок под статичной пустышкой падает на пол;
    /// мировая остаётся в системе пустышки (x смещён на её перенос),
    /// local = мир_родителя⁻¹ × мировая.
    #[test]
    fn dynamic_child_under_group_falls_consistently() {
        let mut world = World::new();
        // Пол: верх на y=0.
        let floor_trs = Mat4::from_translation(Vec3::new(0.0, -0.5, 0.0))
            * Mat4::from_scale(Vec3::new(20.0, 1.0, 20.0));
        world.instances.push(body_object(
            FLOOR,
            None,
            floor_trs,
            graphon_physics::BodyKind::Static,
        ));
        // Пустышка в (1, 0, 0), куб-ребёнок в её локале (0, 3, 0).
        world.groups.push(group_node(
            GROUP,
            Mat4::from_translation(Vec3::new(1.0, 0.0, 0.0)),
        ));
        world.instances.push(body_object(
            CUBE,
            Some(GROUP),
            Mat4::from_translation(Vec3::new(0.0, 3.0, 0.0)),
            graphon_physics::BodyKind::Dynamic,
        ));
        world.recompute_hierarchy();
        world.start_play();

        // Первый кадр: куб ещё в полёте, prev хранит стартовую позу.
        world.update(1.0 / 60.0);
        {
            let o = world.instances.iter().find(|o| o.id == CUBE).unwrap();
            let w = pos(o.instance.transform);
            assert!(w.y < 2.999, "куб падает: {w:?}");
        }
        for _ in 0..90 {
            world.update(1.0 / 60.0);
        }

        let o = world.instances.iter().find(|o| o.id == CUBE).unwrap();
        let w = pos(o.instance.transform);
        assert!((w.y - 0.5).abs() < 0.1, "куб на полу: {w:?}");
        assert!((w.x - 1.0).abs() < 0.05, "мир в системе пустышки: {w:?}");
        let l = pos(o.local);
        assert!(
            (l.x - 0.0).abs() < 0.05 && (l.y - 0.5).abs() < 0.1,
            "local от мира родителя: {l:?}"
        );
        assert_body_matches_instance(&world, CUBE);
    }

    /// 52d: джойнты сцены заводятся в start_play; связка без тела у
    /// стороны пропускается (warn), валидные считаются.
    #[test]
    fn joints_wired_in_start_play() {
        let mut world = World::new();
        let floor_trs = Mat4::from_translation(Vec3::new(0.0, -0.5, 0.0))
            * Mat4::from_scale(Vec3::new(20.0, 1.0, 20.0));
        world.instances.push(body_object(
            FLOOR,
            None,
            floor_trs,
            graphon_physics::BodyKind::Static,
        ));
        world.instances.push(body_object(
            5210,
            None,
            Mat4::from_translation(Vec3::new(3.0, 0.0, 0.0)),
            graphon_physics::BodyKind::Kinematic,
        ));
        world.physics_joints.push(PhysicsJoint {
            a: FLOOR,
            b: 5210,
            kind: graphon_physics::JointKind::Fixed,
            anchor_a: Vec3::new(1.5, 0.0, 0.0),
            anchor_b: Vec3::new(-1.5, 0.0, 0.0),
        });
        world.physics_joints.push(PhysicsJoint {
            a: FLOOR,
            b: 9999,
            kind: graphon_physics::JointKind::Fixed,
            anchor_a: Vec3::ZERO,
            anchor_b: Vec3::ZERO,
        });
        world.recompute_hierarchy();
        world.start_play();
        assert_eq!(
            world.play_physics.as_ref().unwrap().joint_count(),
            1,
            "валидный джойнт заведён, битый — пропущен"
        );
    }

    /// 52c: динамический ребёнок на кинематик-платформе-родителе едет с
    /// ней; local и мировая остаются согласованными с телом каждый кадр.
    #[test]
    fn dynamic_child_carried_by_kinematic_parent() {
        let mut world = World::new();
        let floor_trs = Mat4::from_translation(Vec3::new(0.0, -0.5, 0.0))
            * Mat4::from_scale(Vec3::new(40.0, 1.0, 20.0));
        world.instances.push(body_object(
            FLOOR,
            None,
            floor_trs,
            graphon_physics::BodyKind::Static,
        ));
        // Платформа-родитель: бокс 3×1×3, верх на y=1.
        world.instances.push(body_object(
            PLAT,
            None,
            Mat4::from_translation(Vec3::new(0.0, 0.5, 0.0))
                * Mat4::from_scale(Vec3::new(3.0, 1.0, 3.0)),
            graphon_physics::BodyKind::Kinematic,
        ));
        // Куб-ребёнок на платформе (мир (0, 1.5, 0) = local при платформе в 0.5).
        world.instances.push(body_object(
            CUBE,
            Some(PLAT),
            Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0)),
            graphon_physics::BodyKind::Dynamic,
        ));
        world.recompute_hierarchy();
        world.start_play();

        // «Скрипт» платформы: local двигается, поза тела следует (как
        // делают set_kinematic_pose-ноды поверх трансформа ноды).
        let mut x = 0.0f32;
        for _ in 0..90 {
            x += 0.02;
            let plat = world.instances.iter_mut().find(|o| o.id == PLAT).unwrap();
            plat.local = Mat4::from_translation(Vec3::new(x, 0.5, 0.0))
                * Mat4::from_scale(Vec3::new(3.0, 1.0, 3.0));
            let mut phys = world.play_physics.as_mut().unwrap();
            phys.set_kinematic_pose(PLAT, plat.local);
            drop(phys);
            world.update(1.0 / 60.0);
        }

        let o = world.instances.iter().find(|o| o.id == CUBE).unwrap();
        let w = pos(o.instance.transform);
        assert!(w.x > 0.5, "куб утащен платформой-родителем: {w:?}");
        assert!(w.y > 1.0 && w.y < 3.0, "куб на платформе: {w:?}");
        assert_body_matches_instance(&world, CUBE);
        // local = мир_родителя⁻¹ × мировая (со scale родителя в матрице):
        // recomposition parent_world × local обязан дать мировую обратно.
        let plat2 = world.instances.iter().find(|o| o.id == PLAT).unwrap();
        let recomposed = pos(plat2.instance.transform * o.local);
        assert!(
            (recomposed - w).length() < 1e-3,
            "parent × local = мир: {recomposed:?} vs {w:?}"
        );
    }
}

/// Резолв строки «имя|тег|старый индекс» в индекс клипа скина (без мира —
/// для валидации окна .geam). Пустая строка — None; числовая строка —
/// legacy-индекс (графы 30c с пиновым клипом); иначе имя/тег lowercase.
pub(crate) fn skin_clip_resolved(
    skin: &graphon_render::mesh::SkinAsset,
    what: &str,
) -> Option<usize> {
    let what = what.trim();
    if what.is_empty() {
        return None;
    }
    if let Ok(n) = what.parse::<usize>() {
        if skin.clips.get(n).is_some() {
            return Some(n);
        }
    }
    let name = what.to_lowercase();
    skin.clip_index_by_name(&name)
        .or_else(|| skin.clip_index_by_tag(&name))
}

/// Анимационный источник записи машины (.geam, Этап D): клип или бленд-
/// спейс скина. Спейс-записи loop-only (решение Этапа D: auto-next по
/// спейсам не делаем).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub(crate) enum AnimSource {
    Clip(usize),
    Space(usize),
}

impl AnimSource {
    pub(crate) fn clip_idx(self) -> Option<usize> {
        match self {
            AnimSource::Clip(i) => Some(i),
            AnimSource::Space(_) => None,
        }
    }
    pub(crate) fn space_idx(self) -> Option<usize> {
        match self {
            AnimSource::Clip(_) => None,
            AnimSource::Space(i) => Some(i),
        }
    }
}

/// Резолв строки записи машины (Этап D): имя/тег клипа ИЛИ имя бленд-
/// спейса. Совпадение имени клипа и спейса выигрывает клип (прежний
/// приоритет не меняется). Числовая строка — legacy-индекс клипа.
pub(crate) fn skin_source_resolved(
    skin: &graphon_render::mesh::SkinAsset,
    what: &str,
) -> Option<AnimSource> {
    let what = what.trim();
    if what.is_empty() {
        return None;
    }
    if let Ok(n) = what.parse::<usize>() {
        if skin.clips.get(n).is_some() {
            return Some(AnimSource::Clip(n));
        }
    }
    let name = what.to_lowercase();
    if let Some(i) = skin
        .clip_index_by_name(&name)
        .or_else(|| skin.clip_index_by_tag(&name))
    {
        return Some(AnimSource::Clip(i));
    }
    skin.space_index_by_name(&name).map(AnimSource::Space)
}

/// Пол под точкой (32b): CPU-рейкаст вниз по запечённым TriBvh инстансов;
/// выше всех — ближайшая поверхность. Свой меш (`own`) исключён —
/// персонаж сам себе не пол. Свободная функция с полями: замыкания и
/// захват пинов захватывают отдельные поля мира, а не весь `&World`
/// (у update в этот момент `&mut` по аниматорам).
fn floor_below_except(
    instances: &[super::WorldObject],
    meshes: &graphon_render::mesh::MeshLibrary,
    own: usize,
    p: glam::Vec3,
) -> Option<f32> {
    let mut best: Option<f32> = None;
    for (i, o) in instances.iter().enumerate() {
        if i == own {
            continue;
        }
        let Some(asset) = meshes.try_asset(o.instance.mesh) else {
            continue;
        };
        let Some(bvh) = &asset.bvh else { continue };
        let t = &o.instance.transform;
        let inv_i = t.inverse();
        let o_local = inv_i.transform_point3(p);
        let d_local = inv_i.transform_vector3(glam::Vec3::NEG_Y);
        if d_local.length_squared() < 1e-8 {
            continue;
        }
        if let Some(hit) = bvh.raycast(&asset.cpu, o_local, d_local) {
            let y = t.transform_point3(o_local + d_local * hit.t).y;
            if y <= p.y + 1e-3 {
                best = Some(best.map_or(y, |b: f32| b.max(y)));
            }
        }
    }
    best
}

/// Read the triangle normal as well as the ground height from the mesh
/// BVH. A sole-ray fallback without normals would incorrectly treat steep
/// uncollided ramps as flat walkable ground.
fn foot_surface_below_except(
    instances: &[super::WorldObject],
    meshes: &graphon_render::mesh::MeshLibrary,
    own: usize,
    p: Vec3,
) -> Option<(f32, Vec3)> {
    let mut best: Option<(f32, Vec3)> = None;
    for (i, object) in instances.iter().enumerate() {
        if i == own || !object.enabled {
            continue;
        }
        let Some(asset) = meshes.try_asset(object.instance.mesh) else {
            continue;
        };
        let Some(bvh) = &asset.bvh else { continue };
        let transform = object.instance.transform;
        let inv = transform.inverse();
        let origin = inv.transform_point3(p);
        let direction = inv.transform_vector3(Vec3::NEG_Y);
        if direction.length_squared() < 1e-8 {
            continue;
        }
        let Some(hit) = bvh.raycast(&asset.cpu, origin, direction) else {
            continue;
        };
        let y = transform.transform_point3(origin + direction * hit.t).y;
        if y > p.y + 1e-3 || best.is_some_and(|(previous, _)| previous >= y) {
            continue;
        }
        let tri = hit.tri as usize * 3;
        let Some(indices) = asset.cpu.indices.get(tri..tri + 3) else {
            continue;
        };
        let position = |index: u32| -> Option<Vec3> {
            let v = asset.cpu.vertices.get(index as usize)?;
            Some(Vec3::new(v[0], v[1], v[2]))
        };
        let (Some(a), Some(b), Some(c)) = (
            position(indices[0]),
            position(indices[1]),
            position(indices[2]),
        ) else {
            continue;
        };
        let n_local = (b - a).cross(c - a).normalize_or_zero();
        let mut normal = inv
            .transpose()
            .transform_vector3(n_local)
            .normalize_or_zero();
        if normal.y < 0.0 {
            normal = -normal;
        }
        if normal.length_squared() < 0.5 {
            continue;
        }
        best = Some((y, normal));
    }
    best
}

/// Захват/сброс пинов FeetLock-стрипов (этап 53): окно стрипа = фаза
/// опоры. На входе в окно конец цепи (кость дорожки) прижимается к полу
/// (CPU-рейкаст) + `floor_offset`; пока окно активно, цель ИК — та же
/// мировая точка (`NlaPlayback.pins`, на extract переводит
/// `resolve_nla_ik_target`). Выход из окна сбрасывает пин — следующее окно
/// захватит заново. Пин захватывается из позы контроллера (до NLA) —
/// та же аппроксимация, что у FeetLock-модификатора на границе контакта.
fn capture_nla_pins(
    instances: &[super::WorldObject],
    meshes: &graphon_render::mesh::MeshLibrary,
    own: usize,
    skeleton: &graphon_render::anim::Skeleton,
    pb: &mut super::NlaPlayback,
    asset: &graphon_render::nla::NlaAsset,
    pose: &[graphon_render::anim::LocalTransform],
) {
    let Some(o) = instances.get(own) else {
        return;
    };
    let frame = pb.time * asset.fps as f32;
    let world = o.instance.transform;
    let models = skeleton.model_pose(pose);
    for lane in &asset.lanes {
        let Some(end) = skeleton.joint_index_of(&lane.bone) else {
            continue;
        };
        let Some(m) = models.get(end) else {
            continue;
        };
        let foot = world.transform_point3(m.w_axis.truncate());
        for strip in &lane.strips {
            let graphon_render::nla::NlaIkTarget::Pin { floor_offset } = &strip.target else {
                continue;
            };
            if strip.kind != graphon_render::nla::NlaKind::Ik || strip.end <= strip.start {
                continue;
            }
            let in_window = frame >= strip.start as f32 && frame <= strip.end as f32;
            if in_window {
                if !pb.pins.contains_key(&strip.name) {
                    let floor = floor_below_except(instances, meshes, own, foot).unwrap_or(foot.y);
                    pb.pins.insert(
                        strip.name.clone(),
                        glam::Vec3::new(foot.x, floor + floor_offset, foot.z),
                    );
                }
            } else {
                pb.pins.remove(&strip.name);
            }
        }
    }
}

/// Число потоков физического ядра из `GRAPHON_PHYS_THREADS` (этап 3).
/// Нет переменной или пустое/нечисловое значение — 1 (serial). Значения
/// 0/1 — тоже serial (без MT workers). N > 1 клампится в 2..4: больше
/// четырёх островных воркеров на типовых сценах Play прибыли не дают.
fn physics_threads_from_env() -> usize {
    RuntimeKey::PhysicsThreads
        .integer()
        .expect("physics worker count") as usize
}

/// Маршрут UI-события (путь элемента → target сущность + путь в data).
/// «#<id>/путь» с числовым id — канвас сущности (паритет Этапа 3); любое
/// другое '#'-имя (раскрытый слот фрагмента «#slot/внутренность») —
/// глобальный UI: target 0, путь целиком.
fn ui_event_target(path: &str) -> (u64, String) {
    match path.split_once('/') {
        Some((head, rest)) if head.starts_with('#') && head[1..].parse::<u64>().is_ok() => {
            (head[1..].parse::<u64>().unwrap(), rest.to_string())
        }
        _ => (0u64, path.to_string()),
    }
}

// ─── Тесты: маршрут UI-событий ─────────────────────────────────────────────

#[cfg(test)]
mod component_schedule_tests {
    use super::*;
    #[test]
    fn component_behavior_owner_lookup_stays_sparse_and_revalidates_swapped_slot() {
        let mut scene = crate::scene::SceneData::demo();
        let base = scene.objects[0].clone();
        scene.objects = (0..128)
            .map(|i| {
                let mut o = base.clone();
                o.id = i + 10;
                o
            })
            .collect();
        let mut w = World::from_scene(&scene);
        let uid = 94001014;
        w.behavior_graphs.insert(
            uid,
            crate::behavior_graph::BehaviorGraph::new("one active owner"),
        );
        let owner = w.instances[127].id;
        w.instances[127].behavior_graph = vec![uid];
        w.start_play();
        let mut meta = std::collections::HashMap::new();
        w.collect_behavior_owner_meta(crate::behavior_graph::BgSchedule::Frame, None, &mut meta);
        assert_eq!(meta.len(), 1);
        assert_eq!(w.behavior_owner_slots[&owner], EntitySlot::Object(127));
        assert_eq!(
            w.collect_behavior_owner_meta(
                crate::behavior_graph::BgSchedule::Frame,
                None,
                &mut meta
            ),
            0
        );
        w.instances.swap(61, 127);
        w.instances[61].enabled = false;
        w.collect_behavior_owner_meta(crate::behavior_graph::BgSchedule::Frame, None, &mut meta);
        assert_eq!(meta.len(), 1);
        assert!(!meta[&owner].enabled);
        assert_eq!(w.behavior_owner_slots[&owner], EntitySlot::Object(61));
        w.stop_play();
    }
}

#[cfg(test)]
mod ui_event_route_tests {
    use super::ui_event_target;

    /// Канвас сущности: «#<id>/путь» → target = id, путь без префикса.
    #[test]
    fn numeric_hash_prefix_routes_to_entity() {
        assert_eq!(ui_event_target("#12/btn"), (12, "btn".to_string()));
        assert_eq!(
            ui_event_target("#12/#slot/inner"),
            (12, "#slot/inner".to_string()),
            "слоt фрагмента в канвасе: префикс канваса снимается, слотный несётся"
        );
    }

    /// Глобальный UI: plain-путь и слот фрагмента («#slot/…» не числовой)
    /// уходят target 0 с путём целиком — слотный префикс не теряется.
    #[test]
    fn non_numeric_hash_keeps_full_path() {
        assert_eq!(ui_event_target("btn"), (0, "btn".to_string()));
        assert_eq!(
            ui_event_target("#slot/inner"),
            (0, "#slot/inner".to_string())
        );
        assert_eq!(ui_event_target("#slot"), (0, "#slot".to_string()));
    }
}
