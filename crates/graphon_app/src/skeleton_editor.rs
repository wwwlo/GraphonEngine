//! Skeleton authoring for the Animation panel. Keeps the pose draft separate
//! from the immutable mesh bind skeleton and writes edits as ordinary
//! undoable clip keys. IK/angle limits are live per-instance runtime state.

use crate::editor::EditorSession;
use crate::world::World;
use glam::{EulerRot, Quat, Vec3};
use graphon_render::anim::{ChannelTarget, ChannelValues, Clip, LocalTransform};
use graphon_render::mesh::MeshId;
use graphon_render::pose_mod::{
    AuthoredIkChain, FootPlacementChain, JointAngleLimit, MultiChainIk,
};

/// Complete per-actor rig state for one atomic undo/redo step.
#[derive(Clone, Debug)]
pub struct RigSnapshot {
    pub skeleton_lod: graphon_render::anim::SkeletonLod,
    pub limits: Vec<JointAngleLimit>,
    pub ik: Vec<AuthoredIkChain>,
    pub multi_ik: Vec<MultiChainIk>,
    pub feet: Vec<FootPlacementChain>,
}

impl RigSnapshot {
    pub fn from_world(world: &World, entity_id: u64) -> Option<Self> {
        let index = world.instances.iter().position(|o| o.id == entity_id)?;
        let controller = &world
            .animators
            .iter()
            .find(|a| a.instance == index)?
            .controller;
        Some(Self {
            skeleton_lod: controller.skeleton_lod().clone(),
            limits: controller.rig_limits.clone(),
            ik: controller.rig_ik.clone(),
            multi_ik: controller.rig_multi_ik.clone(),
            feet: controller.foot_placement.clone(),
        })
    }

    pub fn restore(&self, world: &mut World, entity_id: u64) -> Result<(), String> {
        let index = world
            .instances
            .iter()
            .position(|o| o.id == entity_id)
            .ok_or("сущность ограничений не найдена")?;
        let controller = &mut world
            .animators
            .iter_mut()
            .find(|a| a.instance == index)
            .ok_or("аниматор ограничений не найден")?
            .controller;
        controller.set_skeleton_lod(self.skeleton_lod.clone());
        controller.rig_limits = self.limits.clone();
        controller.rig_ik = self.ik.clone();
        controller.rig_multi_ik = self.multi_ik.clone();
        controller.foot_placement = self.feet.clone();
        controller.foot_targets = vec![None; controller.foot_placement.len()];
        world.touch();
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct PoseDraft {
    pub entity_id: u64,
    pub clip: usize,
    pub joint: usize,
    pub time: f32,
    pub local: LocalTransform,
}

#[derive(Clone, Debug)]
pub struct MorphDraft {
    pub entity_id: u64,
    pub clip: usize,
    pub time: f32,
    pub weights: Vec<f32>,
    /// Pre-edit mesh weights, restored when switching objects or clips.
    pub original_weights: Vec<f32>,
}

/// Clearing a non-destructive edit draft must restore both the animated
/// skeleton's controller and the actor's morph weights.
pub fn clear_previews(world: &mut World, session: &mut EditorSession) {
    let mut changed = false;
    if let Some(draft) = session.anim_editor.morph_draft.take() {
        if let Some(actor) = world
            .instances
            .iter_mut()
            .find(|actor| actor.id == draft.entity_id)
        {
            if actor.instance.morph_weights != draft.original_weights {
                actor.instance.morph_weights = draft.original_weights;
                changed = true;
            }
        }
    }
    session.anim_editor.pose_draft = None;
    session.anim_editor.curve_drag_active = false;
    session.anim_editor.curve_drag_range = None;
    for animator in &mut world.animators {
        if animator.controller.pose_preview.take().is_some() {
            changed = true;
        }
    }
    if changed {
        world.touch();
    }
}

fn clip_edit(session: &mut EditorSession, world: &World, mesh: MeshId, clip: usize, before: Clip) {
    if let Some(after) = world
        .meshes
        .skin_of(mesh)
        .and_then(|s| s.clips.get(clip))
        .cloned()
    {
        let gesture = session.anim_editor.fresh_gesture();
        session.push_anim_clip(mesh, clip, gesture, before, after);
    }
}

fn save_pose(
    session: &mut EditorSession,
    world: &mut World,
    obj: usize,
    mesh: MeshId,
    clip: usize,
    joint: usize,
    time: f32,
    local: LocalTransform,
) {
    let before = world
        .meshes
        .skin_of(mesh)
        .and_then(|s| s.clips.get(clip))
        .cloned();
    let Some(before) = before else { return };
    match world.key_joint_transform(obj, clip, joint, time, local) {
        Ok(()) => {
            clip_edit(session, world, mesh, clip, before);
            session.add_toast(crate::toast::Kind::Success, "Ключ позы записан");
        }
        Err(e) => session.add_toast(crate::toast::Kind::Error, format!("Поза: {e}")),
    }
}

fn vec3_editor(ui: &mut egui::Ui, value: &mut Vec3, speed: f64, prefix: &str) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(prefix);
        for (i, label) in ["X", "Y", "Z"].iter().enumerate() {
            changed |= ui
                .add(
                    egui::DragValue::new(&mut value[i])
                        .speed(speed)
                        .prefix(format!("{label} ")),
                )
                .changed();
        }
    });
    changed
}

/// A single parent -> child -> child chain. Read the hierarchy rather than
/// letting a UI index accidentally retarget an unrelated joint.
fn chain_for_tip(parents: &[i32], tip: usize) -> Option<[u16; 3]> {
    let mid = *parents.get(tip)?;
    if mid < 0 {
        return None;
    }
    let root = *parents.get(mid as usize)?;
    if root < 0 {
        return None;
    }
    if tip > u16::MAX as usize {
        return None;
    }
    Some([root as u16, mid as u16, tip as u16])
}

fn pose_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    mesh: MeshId,
    clip: usize,
    joint: usize,
    time: f32,
    entity_id: u64,
    skeleton: &graphon_render::anim::Skeleton,
    source: &Clip,
) {
    let reset = session.anim_editor.pose_draft.as_ref().is_none_or(|d| {
        d.entity_id != entity_id
            || d.clip != clip
            || d.joint != joint
            || (d.time - time).abs() > 0.0001
    });
    if reset {
        let mut pose = skeleton.rest_local.clone();
        source.sample(time, &mut pose);
        session.anim_editor.pose_draft = Some(PoseDraft {
            entity_id,
            clip,
            joint,
            time,
            local: pose[joint],
        });
    }
    let mut write = None;
    if let Some(draft) = session.anim_editor.pose_draft.as_mut() {
        ui.label("Локальная поза кости (не изменяет bind pose)");
        vec3_editor(ui, &mut draft.local.t, 0.01, "Позиция");
        let (rx, ry, rz) = draft.local.r.to_euler(EulerRot::XYZ);
        let mut angles = Vec3::new(rx.to_degrees(), ry.to_degrees(), rz.to_degrees());
        if vec3_editor(ui, &mut angles, 0.5, "Поворот, °") {
            draft.local.r = Quat::from_euler(
                EulerRot::XYZ,
                angles.x.to_radians(),
                angles.y.to_radians(),
                angles.z.to_radians(),
            );
        }
        vec3_editor(ui, &mut draft.local.s, 0.01, "Масштаб");
        ui.horizontal(|ui| {
            if ui.button("Записать TRS-ключ").clicked() {
                write = Some(draft.local);
            }
            if ui.button("Сбросить позу").clicked() {
                draft.local = skeleton.rest_local[joint];
            }
        });
    }
    // Preview goes through LayeredAnimator::local_pose, so the skinned mesh
    // and skeleton overlay show the same constrained/IK-resolved result.
    if !world.playing {
        let next = session
            .anim_editor
            .pose_draft
            .as_ref()
            .map(|draft| (joint as u16, draft.local));
        if let Some(animator) = world.animators.iter_mut().find(|a| a.instance == obj) {
            if animator.controller.pose_preview != next {
                animator.controller.pose_preview = next;
                world.touch();
            }
        }
    }
    if let Some(local) = write {
        save_pose(session, world, obj, mesh, clip, joint, time, local);
        if let Some(animator) = world.animators.iter_mut().find(|a| a.instance == obj) {
            animator.controller.pose_preview = None;
        }
        session.anim_editor.pose_draft = None;
    }
}

/// Recompute the hierarchy masks only after a rig edit or mesh reload.
#[derive(Default)]
pub(crate) struct LodSummary {
    skeleton: std::sync::Weak<graphon_render::anim::Skeleton>,
    rules: graphon_render::anim::SkeletonLod,
    counts: [usize; 2],
}

impl LodSummary {
    fn counts(
        &mut self,
        skeleton: &std::sync::Arc<graphon_render::anim::Skeleton>,
        rules: &graphon_render::anim::SkeletonLod,
    ) -> [usize; 2] {
        use graphon_render::anim::AnimationLod;
        if self.skeleton.as_ptr() != std::sync::Arc::as_ptr(skeleton) || &self.rules != rules {
            self.skeleton = std::sync::Arc::downgrade(skeleton);
            self.rules.clone_from(rules);
            self.counts = [AnimationLod::Half, AnimationLod::Quarter].map(|lod| {
                skeleton
                    .collapsed_joints(rules, lod)
                    .into_iter()
                    .filter(|cut| !cut)
                    .count()
            });
        }
        self.counts
    }
}

fn skeleton_lod_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    joint: usize,
    skeleton: &std::sync::Arc<graphon_render::anim::Skeleton>,
) {
    use graphon_render::anim::BranchLod;
    let Some(animator) = world.animators.iter().find(|a| a.instance == obj) else {
        return;
    };
    let rules = animator.controller.skeleton_lod();
    let name = &skeleton.names[joint];
    let current = rules.get(name).copied();
    let mut selected = current;
    ui.horizontal_wrapped(|ui| {
        ui.label("LOD скелета").on_hover_text(
            "В Play выбранная кость и все её потомки следуют за родителем с указанного уровня.",
        );
        if skeleton.parents[joint] < 0 {
            ui.small("Корень всегда активен");
            return;
        }
        ui.selectable_value(&mut selected, None, "Без правила");
        ui.selectable_value(&mut selected, Some(BranchLod::Lod1), "С LOD1");
        ui.selectable_value(&mut selected, Some(BranchLod::Lod2), "С LOD2");
    });
    if let Some(reason) = world.animation_lod_blocker(animator) {
        ui.small(reason);
    } else {
        let (near, mid) = World::animation_lod_distances();
        let [half, quarter] = session.anim_editor.lod_summary.counts(skeleton, rules);
        ui.small(format!(
            "Активные кости в Play · LOD0 {} · LOD1 {half} от {near} м · LOD2 {quarter} от {mid} м",
            skeleton.num_joints(),
        ))
        .on_hover_text("Дистанции от камеры действуют, если уровень анимации не задан симуляцией.");
        let mut ancestor = skeleton.parents[joint];
        while let Some(&parent) = skeleton.parents.get(ancestor as usize) {
            let bone = &skeleton.names[ancestor as usize];
            if parent >= 0 && rules.contains_key(bone) {
                ui.add(
                    egui::Label::new(format!("Также действует правило предка «{bone}»")).truncate(),
                )
                .on_hover_text(bone);
                break;
            }
            if parent >= ancestor {
                break;
            }
            ancestor = parent;
        }
    }
    if selected == current {
        return;
    }
    let id = world.instances[obj].id;
    let Some(before) = RigSnapshot::from_world(world, id) else {
        return;
    };
    let mut updated = rules.clone();
    if let Some(level) = selected {
        updated.insert(name.clone(), level);
    } else {
        updated.remove(name);
    }
    if let Some(animator) = world.animators.iter_mut().find(|a| a.instance == obj) {
        animator.controller.set_skeleton_lod(updated);
        world.touch();
    }
    if let Some(after) = RigSnapshot::from_world(world, id) {
        let gesture = session.anim_editor.fresh_gesture();
        session.push_anim_rig(id, gesture, before, after);
    }
}

fn constraints_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    joint: usize,
) {
    let Some(animator) = world.animators.iter().find(|a| a.instance == obj) else {
        return;
    };
    let existing = animator
        .controller
        .rig_limits
        .iter()
        .find(|l| l.joint as usize == joint)
        .cloned();
    let mut limit = existing.clone().unwrap_or(JointAngleLimit {
        joint: joint as u16,
        min_deg: Vec3::splat(-180.0),
        max_deg: Vec3::splat(180.0),
        enabled: true,
    });
    ui.collapsing("Ограничение углов", |ui| {
        let mut changed = ui.checkbox(&mut limit.enabled, "Включено").changed();
        changed |= vec3_editor(ui, &mut limit.min_deg, 0.5, "Минимум, °");
        changed |= vec3_editor(ui, &mut limit.max_deg, 0.5, "Максимум, °");
        if changed {
            let entity_id = world.instances[obj].id;
            let before = RigSnapshot::from_world(world, entity_id);
            limit.min_deg = limit.min_deg.clamp(Vec3::splat(-180.0), Vec3::splat(180.0));
            limit.max_deg = limit.max_deg.clamp(Vec3::splat(-180.0), Vec3::splat(180.0));
            if let Some(animator) = world.animators.iter_mut().find(|a| a.instance == obj) {
                animator
                    .controller
                    .rig_limits
                    .retain(|l| l.joint as usize != joint);
                animator.controller.rig_limits.push(limit.clone());
                world.touch();
            }
            if let (Some(before), Some(after)) = (before, RigSnapshot::from_world(world, entity_id))
            {
                let gesture = session.anim_editor.gesture_for(0xD00_0000 ^ (joint as u64));
                session.push_anim_rig(entity_id, gesture, before, after);
            }
        }
        if existing.is_some() && ui.button("Удалить ограничение").clicked() {
            let id = world.instances[obj].id;
            let before = RigSnapshot::from_world(world, id);
            if let Some(animator) = world.animators.iter_mut().find(|a| a.instance == obj) {
                animator
                    .controller
                    .rig_limits
                    .retain(|l| l.joint as usize != joint);
                world.touch();
            }
            if let (Some(before), Some(after)) = (before, RigSnapshot::from_world(world, id)) {
                let gesture = session.anim_editor.fresh_gesture();
                session.push_anim_rig(id, gesture, before, after);
            }
        }
    });
}

fn ik_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    mesh: MeshId,
    clip: usize,
    time: f32,
    joint: usize,
    skeleton: &graphon_render::anim::Skeleton,
    source: &Clip,
) {
    ui.collapsing("IK-цепочки · two-bone", |ui| {
        let chain = chain_for_tip(&skeleton.parents, joint);
        let Some(chain) = chain else {
            ui.label("Выберите конечную кость с двумя предками.");
            return;
        };
        let existing = world
            .animators
            .iter()
            .find(|a| a.instance == obj)
            .and_then(|a| a.controller.rig_ik.iter().position(|ik| ik.joints == chain));
        let base = skeleton.model_pose(&skeleton.rest_local);
        let tip_pos = base[joint].w_axis.truncate();
        let mid_pos = base[chain[1] as usize].w_axis.truncate();
        let mut ik = existing
            .and_then(|index| {
                world
                    .animators
                    .iter()
                    .find(|a| a.instance == obj)
                    .and_then(|a| a.controller.rig_ik.get(index).cloned())
            })
            .unwrap_or(AuthoredIkChain {
                joints: chain,
                target: tip_pos,
                pole: Some(mid_pos + Vec3::X * 0.3),
                weight: 1.0,
                enabled: true,
            });
        ui.small(format!(
            "{} → {} → {}",
            skeleton.names[chain[0] as usize],
            skeleton.names[chain[1] as usize],
            skeleton.names[chain[2] as usize]
        ));
        if existing.is_none() {
            if ui.button("Создать IK-цепочку").clicked() {
                let id = world.instances[obj].id;
                let before = RigSnapshot::from_world(world, id);
                if let Some(a) = world.animators.iter_mut().find(|a| a.instance == obj) {
                    a.controller.rig_ik.push(ik);
                    world.touch();
                }
                if let (Some(before), Some(after)) = (before, RigSnapshot::from_world(world, id)) {
                    let gesture = session.anim_editor.fresh_gesture();
                    session.push_anim_rig(id, gesture, before, after);
                }
            }
            return;
        }
        let mut changed = ui.checkbox(&mut ik.enabled, "Включить IK").changed();
        changed |= vec3_editor(ui, &mut ik.target, 0.01, "Цель (локально)");
        let mut pole = ik.pole.unwrap_or(mid_pos + Vec3::X * 0.3);
        changed |= vec3_editor(ui, &mut pole, 0.01, "Полюс");
        ik.pole = Some(pole);
        changed |= ui
            .add(egui::Slider::new(&mut ik.weight, 0.0..=1.0).text("Вес"))
            .changed();
        if changed && ik.target.is_finite() && pole.is_finite() {
            let id = world.instances[obj].id;
            let before = RigSnapshot::from_world(world, id);
            if let Some(a) = world.animators.iter_mut().find(|a| a.instance == obj) {
                if let Some(slot) = a.controller.rig_ik.get_mut(existing.unwrap()) {
                    *slot = ik.clone();
                    world.touch();
                }
            }
            if let (Some(before), Some(after)) = (before, RigSnapshot::from_world(world, id)) {
                let gesture = session.anim_editor.gesture_for(0xD10_0000 ^ (joint as u64));
                session.push_anim_rig(id, gesture, before, after);
            }
        }
        let mut bake = false;
        ui.horizontal(|ui| {
            bake = ui.button("Запечь IK в ключи").clicked();
            if ui.button("Удалить IK").clicked() {
                let id = world.instances[obj].id;
                let before = RigSnapshot::from_world(world, id);
                if let Some(a) = world.animators.iter_mut().find(|a| a.instance == obj) {
                    a.controller.rig_ik.remove(existing.unwrap());
                    world.touch();
                }
                if let (Some(before), Some(after)) = (before, RigSnapshot::from_world(world, id)) {
                    let gesture = session.anim_editor.fresh_gesture();
                    session.push_anim_rig(id, gesture, before, after);
                }
            }
        });
        if bake {
            let before = source.clone();
            let mut pose = skeleton.rest_local.clone();
            source.sample(time, &mut pose);
            graphon_render::pose_mod::apply_authored_ik(
                &mut pose,
                skeleton,
                std::slice::from_ref(&ik),
            );
            let mut success = true;
            for j in ik.joints {
                if let Err(e) =
                    world.key_joint_transform(obj, clip, j as usize, time, pose[j as usize])
                {
                    session.add_toast(crate::toast::Kind::Error, format!("IK bake: {e}"));
                    success = false;
                    break;
                }
            }
            if success {
                clip_edit(session, world, mesh, clip, before);
                session.add_toast(crate::toast::Kind::Success, "IK записан в ключи");
            }
        }
    });
}

/// Atomic editable rig change, with stable-id Undo. Continuous controls
/// share the same gesture, discrete add/remove operations get a fresh one.
fn commit_rig(
    session: &mut EditorSession,
    world: &mut World,
    obj: usize,
    control: u64,
    discrete: bool,
    edit: impl FnOnce(&mut graphon_render::anim::LayeredAnimator),
) {
    let Some(id) = world.instances.get(obj).map(|o| o.id) else {
        return;
    };
    let before = RigSnapshot::from_world(world, id);
    if let Some(animator) = world.animators.iter_mut().find(|a| a.instance == obj) {
        edit(&mut animator.controller);
        world.touch();
    }
    if let (Some(before), Some(after)) = (before, RigSnapshot::from_world(world, id)) {
        let gesture = if discrete {
            session.anim_editor.fresh_gesture()
        } else {
            session.anim_editor.gesture_for(control)
        };
        session.push_anim_rig(id, gesture, before, after);
    }
}

fn multi_chain_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    tip: usize,
    skeleton: &graphon_render::anim::Skeleton,
) {
    ui.collapsing("Multi-chain IK · CCD", |ui| {
        // Ancestors are collected in reverse order, then reversed to
        // preserve topological root -> effector order.
        let mut path = vec![tip as u16];
        let mut current = tip as i32;
        while current >= 0 && path.len() < 64 {
            current = skeleton.parents[current as usize];
            if current >= 0 {
                path.push(current as u16);
            }
        }
        path.reverse();
        if path.len() < 2 {
            ui.label("Требуется минимум две смежные кости.");
            return;
        }
        let length = &mut session.anim_editor.multi_chain_length;
        *length = (*length).clamp(2, path.len());
        ui.add(egui::Slider::new(length, 2..=path.len()).text("Суставов"));
        let selected = path[path.len() - *length..].to_vec();
        let found = world
            .animators
            .iter()
            .find(|a| a.instance == obj)
            .and_then(|a| {
                a.controller
                    .rig_multi_ik
                    .iter()
                    .position(|ik| ik.joints.last() == Some(&(tip as u16)))
            });
        let rest = skeleton.model_pose(&skeleton.rest_local);
        let mut ik = found
            .and_then(|i| {
                world
                    .animators
                    .iter()
                    .find(|a| a.instance == obj)
                    .and_then(|a| a.controller.rig_multi_ik.get(i).cloned())
            })
            .unwrap_or(MultiChainIk {
                joints: selected.clone(),
                target: rest[tip].w_axis.truncate(),
                weight: 1.0,
                iterations: 12,
                tolerance: 0.01,
                enabled: true,
            });
        if found.is_none() {
            if ui.button("Создать CCD-цепочку").clicked() {
                commit_rig(session, world, obj, 0, true, |controller| {
                    controller.rig_multi_ik.push(ik);
                });
            }
            return;
        }
        ui.small(format!(
            "Кости: {}",
            ik.joints
                .iter()
                .filter_map(|j| skeleton.names.get(*j as usize))
                .cloned()
                .collect::<Vec<_>>()
                .join(" → ")
        ));
        let mut changed = ui.checkbox(&mut ik.enabled, "Включено").changed();
        changed |= vec3_editor(ui, &mut ik.target, 0.01, "Цель");
        changed |= ui
            .add(egui::Slider::new(&mut ik.weight, 0.0..=1.0).text("Вес"))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut ik.iterations, 1..=32).text("Итераций"))
            .changed();
        changed |= ui
            .add(
                egui::DragValue::new(&mut ik.tolerance)
                    .range(0.0001..=1.0)
                    .speed(0.001)
                    .prefix("Точность "),
            )
            .changed();
        if changed && ik.target.is_finite() {
            commit_rig(
                session,
                world,
                obj,
                0xD20_0000 ^ tip as u64,
                false,
                |controller| controller.rig_multi_ik[found.unwrap()] = ik.clone(),
            );
        }
        if ui.button("Удалить CCD-цепочку").clicked() {
            commit_rig(session, world, obj, 0, true, |controller| {
                controller.rig_multi_ik.remove(found.unwrap());
            });
        }
    });
}

fn foot_placement_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    tip: usize,
    skeleton: &graphon_render::anim::Skeleton,
) {
    ui.collapsing("Foot Placement", |ui| {
        let Some(chain) = chain_for_tip(&skeleton.parents, tip) else {
            ui.small("Выберите конец ноги с двумя предками.");
            return;
        };
        let found = world
            .animators
            .iter()
            .find(|a| a.instance == obj)
            .and_then(|a| {
                a.controller
                    .foot_placement
                    .iter()
                    .position(|foot| foot.joints == chain)
            });
        let mut foot = found
            .and_then(|i| {
                world
                    .animators
                    .iter()
                    .find(|a| a.instance == obj)
                    .and_then(|a| a.controller.foot_placement.get(i).cloned())
            })
            .unwrap_or(FootPlacementChain {
                joints: chain,
                offset: 0.02,
                max_step: 0.4,
                slope_limit_deg: 50.0,
                weight: 1.0,
                smoothing: 12.0,
                align_to_ground: 0.7,
                pelvis_weight: 0.5,
                enabled: true,
            });
        if found.is_none() {
            if ui.button("Добавить опору стопы").clicked() {
                commit_rig(session, world, obj, 0, true, |controller| {
                    controller.foot_placement.push(foot);
                    controller
                        .foot_targets
                        .resize(controller.foot_placement.len(), None);
                });
            }
            return;
        }
        let mut changed = ui.checkbox(&mut foot.enabled, "Активно").changed();
        changed |= ui
            .add(egui::Slider::new(&mut foot.weight, 0.0..=1.0).text("Вес"))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut foot.max_step, 0.05..=2.0).text("Высота шага, м"))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut foot.offset, -0.2..=0.2).text("Отступ подошвы"))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut foot.slope_limit_deg, 0.0..=89.0).text("Макс. уклон, °"))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut foot.smoothing, 0.1..=40.0).text("Сглаживание"))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut foot.align_to_ground, 0.0..=1.0).text("Выравнивание стопы"))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut foot.pelvis_weight, 0.0..=1.0).text("Коррекция таза"))
            .changed();
        if changed {
            commit_rig(
                session,
                world,
                obj,
                0xD30_0000 ^ tip as u64,
                false,
                |controller| controller.foot_placement[found.unwrap()] = foot.clone(),
            );
        }
        if ui.button("Удалить опору").clicked() {
            commit_rig(session, world, obj, 0, true, |controller| {
                controller.foot_placement.remove(found.unwrap());
                if found.unwrap() < controller.foot_targets.len() {
                    controller.foot_targets.remove(found.unwrap());
                }
            });
        }
        ui.small(
            "Контакт определяется Physics raycast во время Play; при отсутствии коллайдера — BVH.",
        );
    });
}

fn partial_ragdoll_ui(ui: &mut egui::Ui, world: &mut World, obj: usize, bone: &str) {
    if !world.playing {
        return;
    }
    let id = world.instances[obj].id;
    let Some(weight) = world.ragdoll_bone_weight(id, bone) else {
        return;
    };
    ui.collapsing("Ragdoll · физический контроль", |ui| {
        let mut selected = weight;
        if ui
            .add(egui::Slider::new(&mut selected, 0.0..=1.0).text("Вес кости"))
            .changed()
        {
            world.set_ragdoll_bone_weight(id, bone, selected);
        }
        ui.horizontal(|ui| {
            if ui.button("Физика поддерева").clicked() {
                world.set_ragdoll_subtree_weight(id, bone, 1.0);
            }
            if ui.button("Анимация поддерева").clicked() {
                world.set_ragdoll_subtree_weight(id, bone, 0.0);
            }
        });
    });
}

fn morph_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    mesh: MeshId,
    clip: usize,
    time: f32,
    entity_id: u64,
    source: &Clip,
    names: &[String],
) {
    if names.is_empty() {
        return;
    }
    ui.collapsing("Морф-ключи", |ui| {
        let reset = session.anim_editor.morph_draft.as_ref().is_none_or(|d| {
            d.entity_id != entity_id
                || d.clip != clip
                || (d.time - time).abs() > 0.0001
                || d.weights.len() != names.len()
        });
        if reset {
            if let Some(previous) = session.anim_editor.morph_draft.take() {
                if let Some(actor) = world
                    .instances
                    .iter_mut()
                    .find(|actor| actor.id == previous.entity_id)
                {
                    actor.instance.morph_weights = previous.original_weights;
                }
            }
            let mut weights = graphon_render::anim::clip_morphs_at(source, time);
            weights.resize(names.len(), 0.0);
            weights.truncate(names.len());
            let original_weights = world
                .instances
                .get(obj)
                .map(|actor| actor.instance.morph_weights.clone())
                .unwrap_or_default();
            session.anim_editor.morph_draft = Some(MorphDraft {
                entity_id,
                clip,
                time,
                weights,
                original_weights,
            });
        }
        if let Some(draft) = session.anim_editor.morph_draft.as_mut() {
            let mut changed = false;
            egui::ScrollArea::vertical()
                .id_salt(("morph_edit", obj))
                .max_height(180.0)
                .show(ui, |ui| {
                    for (name, weight) in names.iter().zip(&mut draft.weights) {
                        changed |= ui
                            .add(egui::Slider::new(weight, 0.0..=1.0).text(name))
                            .changed();
                    }
                });
            // A non-destructive viewport preview: clip keys change only
            // when the user explicitly chooses "Record morph key".
            if changed && !world.playing {
                if let Some(actor) = world.instances.get_mut(obj) {
                    actor.instance.morph_weights = draft.weights.clone();
                    world.touch();
                }
            }
        }
        if ui.button("Записать морф-ключ").clicked() {
            if let Some(weights) = session
                .anim_editor
                .morph_draft
                .as_ref()
                .map(|d| d.weights.clone())
            {
                let before = source.clone();
                match world.key_morph_weights(obj, clip, time, &weights) {
                    Ok(()) => {
                        clip_edit(session, world, mesh, clip, before);
                        // Recorded weights now belong to the clip rather
                        // than an uncommitted visual preview.
                        if let Some(draft) = session.anim_editor.morph_draft.as_mut() {
                            draft.original_weights = weights;
                        }
                        session.add_toast(crate::toast::Kind::Success, "Морф-ключ записан");
                    }
                    Err(e) => session.add_toast(crate::toast::Kind::Error, format!("Морф: {e}")),
                }
            }
        }
    });
}

/// Curves of selected local-space TRS channel. The existing dope-sheet
/// edits key times and numeric values; this plot gives a spatial overview
/// of all three components, including quaternion Euler previews.
/// Editing a displayed scalar component preserves the quaternion channel
/// representation. XYZ Euler curves are only a UI parameterization.
fn set_curve_axis_value(
    clip: &mut Clip,
    joint: usize,
    target: ChannelTarget,
    key: usize,
    axis: usize,
    value: f32,
) -> bool {
    if axis >= 3 || !value.is_finite() {
        return false;
    }
    let Some(channel) = clip
        .channels
        .iter_mut()
        .find(|c| c.joint as usize == joint && c.target == target)
    else {
        return false;
    };
    match &mut channel.values {
        ChannelValues::Vec3(values) if target != ChannelTarget::Rotation => {
            let Some(point) = values.get_mut(key) else {
                return false;
            };
            point[axis] = value;
            true
        }
        ChannelValues::Quat(values) if target == ChannelTarget::Rotation => {
            let Some(rotation) = values.get_mut(key) else {
                return false;
            };
            let (x, y, z) = rotation.to_euler(EulerRot::XYZ);
            let mut degrees = Vec3::new(x.to_degrees(), y.to_degrees(), z.to_degrees());
            degrees[axis] = value.clamp(-180.0, 180.0);
            *rotation = Quat::from_euler(
                EulerRot::XYZ,
                degrees.x.to_radians(),
                degrees.y.to_radians(),
                degrees.z.to_radians(),
            );
            true
        }
        _ => false,
    }
}

/// XYZ component curves support directly dragging a key vertically; the
/// existing dope-sheet owns key time and interpolation editing.
fn joint_curves_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    mesh: MeshId,
    clip_index: usize,
    joint: usize,
    clip: &Clip,
) {
    ui.collapsing("Кривые кости · X/Y/Z", |ui| {
        let mut target = session.anim_editor.sel_channel
            .filter(|(j, kind)| *j as usize == joint && *kind != ChannelTarget::MorphWeights)
            .map(|(_, kind)| kind).unwrap_or(ChannelTarget::Rotation);
        let mut axis = session.anim_editor.curve_axis.min(2);
        ui.horizontal(|ui| {
            for (name, kind) in [
                ("T", ChannelTarget::Translation),
                ("R", ChannelTarget::Rotation),
                ("S", ChannelTarget::Scale),
            ] {
                if ui.selectable_label(target == kind, name).clicked() {
                    target = kind;
                    session.anim_editor.sel_channel = Some((joint as u16, kind));
                    session.anim_editor.sel_key = None;
                    session.anim_editor.curve_drag_active = false;
                    session.anim_editor.curve_drag_range = None;
                }
            }
            ui.separator();
            for (name, index) in [("X", 0), ("Y", 1), ("Z", 2)] {
                if ui.selectable_label(axis == index, name).clicked() {
                    axis = index;
                    session.anim_editor.curve_axis = axis;
                    session.anim_editor.curve_drag_active = false;
                    session.anim_editor.curve_drag_range = None;
                }
            }
        });
        let Some(channel) = clip.channels.iter()
            .find(|c| c.joint as usize == joint && c.target == target)
        else {
            ui.small("Ключей нет. Запишите позу для создания канала.");
            return;
        };
        let points: Vec<(f32, Vec3)> = match &channel.values {
            ChannelValues::Vec3(values) => channel.times.iter()
                .copied().zip(values.iter().copied()).collect(),
            ChannelValues::Quat(values) => channel.times.iter().copied()
                .zip(values.iter().map(|q| {
                    let (x, y, z) = q.to_euler(EulerRot::XYZ);
                    Vec3::new(x.to_degrees(), y.to_degrees(), z.to_degrees())
                })).collect(),
            ChannelValues::Weights(_) => Vec::new(),
        };
        if points.is_empty() { return; }
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width().max(120.0), 132.0),
            egui::Sense::click_and_drag(),
        );
        let painter = ui.painter_at(rect);
        let min_y = points.iter().flat_map(|(_, value)| [value.x, value.y, value.z])
            .fold(0.0f32, f32::min);
        let max_y = points.iter().flat_map(|(_, value)| [value.x, value.y, value.z])
            .fold(0.0f32, f32::max);
        let padding = (max_y - min_y).abs().max(0.1) * 0.1;
        let (plot_min, plot_span) = session.anim_editor.curve_drag_range
            .unwrap_or((
                min_y - padding,
                (max_y - min_y + padding * 2.0).max(0.2),
            ));
        let duration = clip.duration.max(0.01);
        let x = |time: f32| rect.left() + time / duration * rect.width();
        let y = |value: f32| rect.bottom() - (value - plot_min) / plot_span * rect.height();
        painter.rect_stroke(
            rect, 0.0,
            egui::Stroke::new(1.0, egui::Color32::DARK_GRAY),
            egui::StrokeKind::Inside,
        );
        let colors = [
            egui::Color32::from_rgb(240, 100, 100),
            egui::Color32::from_rgb(100, 220, 100),
            egui::Color32::from_rgb(100, 160, 255),
        ];
        for (index, color) in colors.iter().enumerate() {
            let stroke = egui::Stroke::new(
                if index == axis { 2.3 } else { 1.0 }, *color,
            );
            for pair in points.windows(2) {
                painter.line_segment([
                    egui::pos2(x(pair[0].0), y(pair[0].1[index])),
                    egui::pos2(x(pair[1].0), y(pair[1].1[index])),
                ], stroke);
            }
            for (key, (time, value)) in points.iter().enumerate() {
                let position = egui::pos2(x(*time), y(value[index]));
                painter.circle_filled(
                    position,
                    if index == axis && session.anim_editor.sel_key == Some(key) {
                        4.0
                    } else { 2.4 },
                    *color,
                );
            }
        }
        let nearest = response.interact_pointer_pos().and_then(|cursor| {
            points.iter().enumerate().map(|(index, (time, values))| {
                let position = egui::pos2(x(*time), y(values[axis]));
                (index, position.distance(cursor))
            }).min_by(|a, b| a.1.total_cmp(&b.1))
        });
        if response.clicked() {
            if let Some((key, _)) = nearest {
                session.anim_editor.sel_channel = Some((joint as u16, target));
                session.anim_editor.sel_key = Some(key);
            }
        }
        if response.drag_started() {
            session.anim_editor.curve_drag_active = false;
            session.anim_editor.curve_drag_range = None;
            if let Some((key, distance)) = nearest {
                if distance <= 14.0 {
                    session.anim_editor.sel_channel = Some((joint as u16, target));
                    session.anim_editor.sel_key = Some(key);
                    session.anim_editor.curve_drag_active = true;
                    session.anim_editor.curve_drag_range = Some((plot_min, plot_span));
                    session.anim_editor.fresh_gesture();
                }
            }
        }
        if response.dragged() && session.anim_editor.curve_drag_active {
            if let (Some(key), Some(cursor)) =
                (session.anim_editor.sel_key, response.interact_pointer_pos())
            {
                let value = plot_min
                    + (rect.bottom() - cursor.y) / rect.height() * plot_span;
                if let Some(before) = world.meshes.skin_of(mesh)
                    .and_then(|skin| skin.clips.get(clip_index)).cloned()
                {
                    let changed = world.clip_mut(obj, clip_index)
                        .is_some_and(|clip| {
                            set_curve_axis_value(clip, joint, target, key, axis, value)
                        });
                    if changed {
                        let after = world.meshes.skin_of(mesh)
                            .and_then(|skin| skin.clips.get(clip_index)).cloned();
                        if let Some(after) = after {
                            let control = 0xC70_0000u64
                                ^ ((clip_index as u64) << 28)
                                ^ ((joint as u64) << 8)
                                ^ (axis as u64);
                            let gesture = session.anim_editor.gesture_for(control);
                            session.push_anim_clip(
                                mesh, clip_index, gesture, before, after,
                            );
                            world.touch();
                        }
                    }
                }
            }
        }
        if response.drag_stopped() {
            session.anim_editor.curve_drag_active = false;
            session.anim_editor.curve_drag_range = None;
            session.anim_editor.fresh_gesture();
        }
        ui.small("Выберите ось X/Y/Z и перетащите точку по вертикали. Время и интерполяция — в ключах каналов.");
    });
}

/// Panel section for joint selection, pose, limits, IK and morph keys.
pub fn panel_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    mesh: MeshId,
    clip_idx: usize,
) {
    let Some(object) = world.instances.get(obj) else {
        return;
    };
    let entity_id = object.id;
    let (skeleton, clip, morph_names) = {
        let Some(skin) = world.meshes.skin_of(mesh) else {
            return;
        };
        let Some(clip) = skin.clips.get(clip_idx) else {
            return;
        };
        let names = world
            .meshes
            .try_asset(mesh)
            .and_then(|a| a.morphs.as_ref())
            .map(|m| m.names.clone())
            .unwrap_or_default();
        (skin.skeleton.clone(), clip.clone(), names)
    };
    if skeleton.num_joints() == 0 {
        return;
    }
    let time = crate::anim_editor::playhead_t(world, session, obj, clip_idx, clip.duration);
    ui.collapsing("Skeleton Editor · кости и поза", |ui| {
        let old = session.anim_editor.selected_bone;
        let mut chosen = old.unwrap_or(0).min(skeleton.num_joints() - 1);
        ui.horizontal(|ui| {
            ui.label("Кость:");
            egui::ComboBox::from_id_salt(("skeleton_bone", entity_id))
                .selected_text(&skeleton.names[chosen])
                .show_ui(ui, |ui| {
                    for (i, name) in skeleton.names.iter().enumerate() {
                        ui.selectable_value(&mut chosen, i, name);
                    }
                });
        });
        if old != Some(chosen) {
            session.anim_editor.selected_bone = Some(chosen);
            session.anim_editor.pose_draft = None;
        }
        let parent = skeleton.parents[chosen];
        if parent >= 0 {
            ui.small(format!("Родитель: {}", skeleton.names[parent as usize]));
        }
        skeleton_lod_ui(ui, world, session, obj, chosen, &skeleton);
        pose_ui(
            ui, world, session, obj, mesh, clip_idx, chosen, time, entity_id, &skeleton, &clip,
        );
        constraints_ui(ui, world, session, obj, chosen);
        ik_ui(
            ui, world, session, obj, mesh, clip_idx, time, chosen, &skeleton, &clip,
        );
        multi_chain_ui(ui, world, session, obj, chosen, &skeleton);
        foot_placement_ui(ui, world, session, obj, chosen, &skeleton);
        partial_ragdoll_ui(ui, world, obj, &skeleton.names[chosen]);
        joint_curves_ui(ui, world, session, obj, mesh, clip_idx, chosen, &clip);
    });
    morph_ui(
        ui,
        world,
        session,
        obj,
        mesh,
        clip_idx,
        time,
        entity_id,
        &clip,
        &morph_names,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chain_for_tip_requires_two_direct_ancestors() {
        assert_eq!(chain_for_tip(&[-1, 0, 1, 2], 2), Some([0, 1, 2]));
        assert_eq!(chain_for_tip(&[-1, 0, 1, 2], 1), None);
        assert_eq!(chain_for_tip(&[-1, 0, 1, 2], 99), None);
    }

    #[test]
    fn curve_graph_edits_xyz_components_and_keeps_quaternions_normalized() {
        use graphon_render::anim::{Channel, Interpolation};
        let mut clip = Clip {
            name: "test".into(),
            duration: 1.0,
            channels: vec![
                Channel {
                    joint: 1,
                    target: ChannelTarget::Translation,
                    interp: Interpolation::Linear,
                    times: vec![0.0, 1.0],
                    values: ChannelValues::Vec3(vec![Vec3::ZERO, Vec3::ONE]),
                },
                Channel {
                    joint: 1,
                    target: ChannelTarget::Rotation,
                    interp: Interpolation::Linear,
                    times: vec![0.0, 1.0],
                    values: ChannelValues::Quat(vec![Quat::IDENTITY, Quat::IDENTITY]),
                },
            ],
            events: vec![],
            root_motion: false,
            sync_group: None,
            curves: vec![],
        };
        assert!(set_curve_axis_value(
            &mut clip,
            1,
            ChannelTarget::Translation,
            1,
            0,
            2.5
        ));
        assert!(set_curve_axis_value(
            &mut clip,
            1,
            ChannelTarget::Rotation,
            1,
            2,
            45.0
        ));
        assert!(!set_curve_axis_value(
            &mut clip,
            1,
            ChannelTarget::Rotation,
            1,
            3,
            10.0
        ));
        let ChannelValues::Vec3(values) = &clip.channels[0].values else {
            panic!("translation")
        };
        assert_eq!(values[1], Vec3::new(2.5, 1.0, 1.0));
        let ChannelValues::Quat(values) = &clip.channels[1].values else {
            panic!("rotation")
        };
        assert!((values[1].length() - 1.0).abs() < 1e-5);
        let (_, _, z) = values[1].to_euler(EulerRot::XYZ);
        assert!((z.to_degrees() - 45.0).abs() < 0.01);
    }

    #[test]
    fn cleared_morph_preview_restores_actor_weights() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let id = world.instances[0].id;
        world.instances[0].instance.morph_weights = vec![0.9];
        let mut session = crate::editor::test_session();
        session.anim_editor.morph_draft = Some(MorphDraft {
            entity_id: id,
            clip: 0,
            time: 0.0,
            weights: vec![0.9],
            original_weights: vec![0.2],
        });
        clear_previews(&mut world, &mut session);
        assert_eq!(world.instances[0].instance.morph_weights, vec![0.2]);
        assert!(session.anim_editor.morph_draft.is_none());
    }
}
