//! Event-driven footsteps: animation cues, fixed-step stride, surface resolve
//! и вариативные one-shot звуки. IO и тяжёлые запросы выполняются только по
//! принятому cue, не каждый кадр для каждого персонажа.

use std::collections::HashMap;

use glam::Vec3;
use graphon_render::anim::{ActiveClip, ActiveSpace, SyncGroups};
use graphon_render::mesh::{MeshLibrary, SkinAsset};

use super::machine::machine_leaf;
use super::surface::{SurfaceHit, SurfaceQuery, SurfaceSource};
use super::*;
use crate::anim_machine::MachineMarker;
use crate::project::{SurfaceClip, SurfaceEvent, SurfaceSoundSet};
#[cfg(test)]
use crate::project::SurfaceDefinition;
use crate::scene::{splitmix64, FootstepRig};

const MIN_CUE_INTERVAL: f32 = 0.035;
const SURFACE_SWITCH_MARGIN: f32 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum FootstepMode {
    Walk,
    Run,
    Land,
}

impl FootstepMode {
    fn surface_event(self) -> SurfaceEvent {
        match self { Self::Walk => SurfaceEvent::Walk, Self::Run => SurfaceEvent::Run, Self::Land => SurfaceEvent::Land }
    }

    fn index(self) -> usize {
        match self {
            Self::Walk => 0,
            Self::Run => 1,
            Self::Land => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FootstepSide {
    Left,
    Right,
}

impl FootstepSide {
    fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FootstepCueKind {
    Step,
    Land,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FootstepCue {
    entity: u64,
    side: FootstepSide,
    kind: FootstepCueKind,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FootstepStats {
    pub cues: u32,
    pub targeted_queries: u32,
    pub fallback_queries: u32,
    pub distance_drops: u32,
    pub budget_drops: u32,
    pub played: u32,
    pub active_voices: u32,
}

#[derive(Clone, Debug)]
struct AnimationCursor {
    source: u64,
    last_time: f32,
}

#[derive(Clone, Debug, Default)]
struct ShuffleBag {
    entries: Vec<usize>,
    cursor: usize,
    last_clip: Option<usize>,
}

impl ShuffleBag {
    fn choose(&mut self, clips: &[SurfaceClip], rng: &mut Rng) -> Option<usize> {
        if self.entries.is_empty() {
            self.entries.clear();
            for (index, clip) in clips.iter().enumerate() {
                if !clip.weight.is_finite() || clip.weight <= 0.0 {
                    continue;
                }
                let copies = (clip.weight.round() as usize).clamp(1, 8);
                self.entries.extend(std::iter::repeat_n(index, copies));
            }
            self.cursor = 0;
            // Fisher–Yates на существующем LCG, без новой зависимости.
            for i in (1..self.entries.len()).rev() {
                let j = (rng.unit() * (i + 1) as f32) as usize;
                self.entries.swap(i, j.min(i));
            }
            if self.entries.len() > 1 && self.entries.first().copied() == self.last_clip {
                let last = self.entries.len() - 1;
                let swap = 1 + (rng.unit() * last as f32) as usize;
                self.entries.swap(0, swap.min(last));
            }
        }
        if self.entries.is_empty() {
            return None;
        }
        let entry = self.entries[self.cursor];
        self.cursor += 1;
        if self.cursor >= self.entries.len() {
            self.entries.clear();
            self.cursor = 0;
        }
        self.last_clip = Some(entry);
        Some(entry)
    }
}

struct FootstepState {
    rng: Rng,
    speed: f32,
    grounded: bool,
    air_time: f32,
    run_latched: bool,
    stride: f32,
    next_side: FootstepSide,
    animation_driven: bool,
    cursor: Option<AnimationCursor>,
    last_surface: String,
    last_emit: [f32; 3],
    bags: HashMap<(String, FootstepMode), ShuffleBag>,
}

impl FootstepState {
    fn new(entity: u64) -> Self {
        Self {
            rng: Rng::new(splitmix64(entity ^ 0x464f_4f54_5354_4550)),
            speed: 0.0,
            grounded: false,
            air_time: 0.0,
            run_latched: false,
            stride: 0.0,
            next_side: FootstepSide::Left,
            animation_driven: false,
            cursor: None,
            last_surface: String::new(),
            last_emit: [f32::NEG_INFINITY; 3],
            bags: HashMap::new(),
        }
    }

    fn cue_side(&mut self, marker: Option<FootstepSide>) -> FootstepSide {
        if let Some(side) = marker {
            self.next_side = side.opposite();
            return side;
        }
        let side = self.next_side;
        self.next_side = side.opposite();
        side
    }
}

#[derive(Default)]
pub(crate) struct FootstepRuntime {
    /// Refreshed on catalog edits/load. Legacy projects pay one branch per contact.
    pub(super) has_impact_profiles: bool,
    impact_requests_this_frame: usize,
    states: HashMap<u64, FootstepState>,
    cues: Vec<FootstepCue>,
    pending: Vec<(FootstepCue, f32)>,
    pub stats: FootstepStats,
}

impl FootstepRuntime {
    pub fn clear(&mut self) {
        self.states.clear();
        self.cues.clear();
        self.pending.clear();
        self.stats = FootstepStats::default();
        self.impact_requests_this_frame = 0;
    }

    pub fn reset_entity(&mut self, entity: u64) {
        self.states.remove(&entity);
        self.cues.retain(|cue| cue.entity != entity);
        self.pending.retain(|(cue, _)| cue.entity != entity);
    }

    pub fn reset_sound_bags(&mut self) {
        for state in self.states.values_mut() {
            state.bags.clear();
        }
    }
}

#[derive(Clone, Copy)]
enum CueMarkers<'a> {
    Machine(&'a [MachineMarker]),
    Clip(&'a [graphon_render::anim::AnimEvent]),
}

struct AnimationSample<'a> {
    source: u64,
    time: f32,
    speed: f32,
    looping: bool,
    start: f32,
    end: f32,
    markers: CueMarkers<'a>,
}

fn marker_side(name: &str, custom: &str) -> Option<Option<FootstepSide>> {
    let name = name.trim().to_ascii_lowercase();
    let custom = custom.trim().to_ascii_lowercase();
    let side = match name.as_str() {
        "footstep.l" | "footstep_l" | "step_l" | "step.l" => Some(FootstepSide::Left),
        "footstep.r" | "footstep_r" | "step_r" | "step.r" => Some(FootstepSide::Right),
        "footstep" | "step" => match custom.as_str() {
            "l" | "left" => Some(FootstepSide::Left),
            "r" | "right" => Some(FootstepSide::Right),
            _ => None,
        },
        _ => return None,
    };
    Some(side)
}

fn has_footstep_marker(name: &str) -> bool {
    marker_side(name, "").is_some()
}

fn source_text_hash(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash = splitmix64(hash ^ *byte as u64);
    }
    hash
}

fn clip_footstep_events(clip: &graphon_render::anim::Clip) -> bool {
    clip.events.iter().any(|ev| has_footstep_marker(&ev.name))
}

fn active_window(active: &ActiveClip, clip: &graphon_render::anim::Clip) -> (f32, f32) {
    active.window.unwrap_or((0.0, clip.duration))
}

fn clip_clock(
    active: &ActiveClip,
    clip: &graphon_render::anim::Clip,
    sync_groups: &SyncGroups,
) -> (f32, f32) {
    if let Some(name) = clip.sync_group.as_deref() {
        if let Some(phase) = sync_groups.phase_of(name) {
            return (
                phase * clip.duration,
                sync_groups.rate(name) * clip.duration,
            );
        }
    }
    (active.time, active.speed)
}

/// Доминирующий источник шагов. Маркеры direct entry главнее клип-событий;
/// blend-space даёт только доминирующий sample, поэтому crossfade не дублируется.
fn animation_sample<'a>(
    machines: &'a HashMap<u64, crate::anim_machine::MachineAsset>,
    meshes: &'a MeshLibrary,
    animator: &'a Animator,
    sync_groups: &SyncGroups,
) -> Option<AnimationSample<'a>> {
    let skin = meshes.skin_of(animator.mesh)?;
    if let Some(root) = &animator.machine {
        let pb = machine_leaf(root);
        let asset = machines.get(&pb.asset)?;
        let current = pb.current.as_deref()?;
        let entry = asset.entry(current)?;
        if let Some(root_asset) = machines.get(&root.asset) {
            if let Some(super::AnimSource::Clip(clip_index)) =
                skin_source_resolved(skin, &entry.clip)
            {
                if entry.markers.iter().any(|m| has_footstep_marker(&m.name)) {
                    let layer = animator
                        .controller
                        .layers()
                        .get(root_asset.layer as usize)?;
                    let active = layer
                        .controller
                        .active_clips()
                        .iter()
                        .filter(|a| a.clip == clip_index)
                        .max_by(|a, b| a.weight.total_cmp(&b.weight))?;
                    let clip = skin.clips.get(clip_index)?;
                    let (start, end) = active_window(active, clip);
                    let (time, speed) = clip_clock(active, clip, sync_groups);
                    return Some(AnimationSample {
                        source: splitmix64(
                            root.asset
                                ^ pb.asset
                                ^ source_text_hash(current)
                                ^ splitmix64(clip_index as u64),
                        ),
                        time,
                        speed,
                        looping: active.looping,
                        start,
                        end,
                        markers: CueMarkers::Machine(&entry.markers),
                    });
                }
            }
        }
    }

    let mut best: Option<(f32, AnimationSample)> = None;
    for layer in animator.controller.layers() {
        for active in layer.controller.active_clips() {
            let Some(clip) = skin.clips.get(active.clip) else {
                continue;
            };
            if !clip_footstep_events(clip) {
                continue;
            }
            let (start, end) = active_window(active, clip);
            let (time, speed) = clip_clock(active, clip, sync_groups);
            let sample = AnimationSample {
                source: splitmix64(active.clip as u64 ^ 0x434c_4950),
                time,
                speed,
                looping: active.looping,
                start,
                end,
                markers: CueMarkers::Clip(&clip.events),
            };
            let weight = layer.weight * active.weight;
            if best.as_ref().is_none_or(|(w, _)| weight > *w) {
                best = Some((weight, sample));
            }
        }
        for space in layer.controller.active_spaces() {
            let Some((sample_index, active_clip)) = dominant_space_clip(space, skin) else {
                continue;
            };
            let Some(clip) = skin.clips.get(active_clip) else {
                continue;
            };
            if !clip_footstep_events(clip) {
                continue;
            }
            let Some(space_asset) = skin.blend_spaces.get(space.space) else {
                continue;
            };
            let space_duration = space_asset.duration(&skin.clips);
            if space_duration <= 1e-5 {
                continue;
            }
            let (time, speed) = if let Some(name) = space_asset.sync_group.as_deref() {
                if let Some(phase) = sync_groups.phase_of(name) {
                    (
                        phase * clip.duration,
                        sync_groups.rate(name) * clip.duration,
                    )
                } else {
                    (
                        space.phase * clip.duration,
                        space.speed * clip.duration / space_duration,
                    )
                }
            } else {
                (
                    space.phase * clip.duration,
                    space.speed * clip.duration / space_duration,
                )
            };
            let sample = AnimationSample {
                source: splitmix64(active_clip as u64 ^ 0x434c_4950),
                time,
                speed,
                looping: space.looping,
                start: 0.0,
                end: clip.duration,
                markers: CueMarkers::Clip(&clip.events),
            };
            let weight = layer.weight * space.weight * space.sample_weights[sample_index];
            if best.as_ref().is_none_or(|(w, _)| weight > *w) {
                best = Some((weight, sample));
            }
        }
    }
    best.map(|(_, sample)| sample)
}

fn dominant_space_clip(space: &ActiveSpace, skin: &SkinAsset) -> Option<(usize, usize)> {
    let mut best = None;
    for (index, weight) in space.sample_weights.iter().copied().enumerate() {
        if weight > 0.5 && best.is_none_or(|(_, current)| weight > current) {
            best = Some((index, weight));
        }
    }
    let (index, _) = best?;
    let clip = skin.blend_spaces.get(space.space)?.samples.get(index)?.clip;
    Some((index, clip))
}

/// Вызывается из существующего прохода аниматоров. Состояние фазы обновляется
/// даже для неслышимых персонажей — при приближении не будет burst.
pub(crate) fn collect_footstep_animation(
    machines: &HashMap<u64, crate::anim_machine::MachineAsset>,
    meshes: &MeshLibrary,
    animator: &Animator,
    sync_groups: &SyncGroups,
    entity: u64,
    dt: f32,
    runtime: &mut FootstepRuntime,
) {
    let Some(sample) = animation_sample(machines, meshes, animator, sync_groups) else {
        if let Some(state) = runtime.states.get_mut(&entity) {
            state.animation_driven = false;
            state.cursor = None;
        }
        return;
    };
    let state = runtime
        .states
        .entry(entity)
        .or_insert_with(|| FootstepState::new(entity));
    state.animation_driven = true;
    emit_animation_crossings(state, entity, &sample, dt, &mut runtime.cues);
}

fn emit_animation_crossings(
    state: &mut FootstepState,
    entity: u64,
    sample: &AnimationSample,
    dt: f32,
    out: &mut Vec<FootstepCue>,
) {
    let duration = sample.end - sample.start;
    if duration <= 1e-5 || dt <= 0.0 || sample.speed < 0.0 {
        state.cursor = Some(AnimationCursor {
            source: sample.source,
            last_time: sample.time,
        });
        return;
    }
    let Some(cursor) = &state.cursor else {
        state.cursor = Some(AnimationCursor {
            source: sample.source,
            last_time: sample.time,
        });
        return;
    };
    if cursor.source != sample.source {
        state.cursor = Some(AnimationCursor {
            source: sample.source,
            last_time: sample.time,
        });
        return;
    }
    let previous = cursor.last_time;
    let advance = sample.speed * dt;
    let expected = previous + advance;
    let tolerance = (duration * 1e-3).max(1e-4);
    let cycles = if sample.looping {
        let raw = (expected - sample.time) / duration;
        let rounded = raw.round();
        if rounded < 0.0 || (raw - rounded).abs() > 0.02 {
            state.cursor = Some(AnimationCursor {
                source: sample.source,
                last_time: sample.time,
            });
            return;
        }
        rounded as u32
    } else {
        let ended = (sample.time - sample.end).abs() <= tolerance && expected >= sample.time;
        if (expected - sample.time).abs() > tolerance && !ended {
            state.cursor = Some(AnimationCursor {
                source: sample.source,
                last_time: sample.time,
            });
            return;
        }
        0
    };
    let effective_new = if sample.looping {
        expected
    } else {
        expected.min(sample.end)
    };

    for_each_marker(sample.markers, |name, custom, at| {
        if at < sample.start || at > sample.end {
            return;
        }
        let mut fire = |name: &str, custom: &str| {
            let side = state.cue_side(marker_side(name, custom).flatten());
            out.push(FootstepCue {
                entity,
                side,
                kind: FootstepCueKind::Step,
            });
        };
        if sample.looping {
            for cycle in 0..=cycles {
                let absolute = cycle as f32 * duration + at;
                if absolute > previous && absolute <= effective_new {
                    fire(name, custom);
                }
            }
        } else if at > previous && at <= effective_new {
            fire(name, custom);
        }
    });
    state.cursor = Some(AnimationCursor {
        source: sample.source,
        last_time: sample.time,
    });
}

fn for_each_marker(mut markers: CueMarkers, mut f: impl FnMut(&str, &str, f32)) {
    match &mut markers {
        CueMarkers::Machine(items) => {
            for marker in items.iter().filter(|m| has_footstep_marker(&m.name)) {
                f(&marker.name, "", marker.at);
            }
        }
        CueMarkers::Clip(items) => {
            for event in items.iter().filter(|e| has_footstep_marker(&e.name)) {
                f(&event.name, &event.custom, event.t);
            }
        }
    }
}

impl World {
    /// One actual Started contact -> at most one sound. Prefer the static
    /// surface, then stable ID order. Stopped/zero impulses never make sound.
    pub(super) fn emit_contact_surface_sound(&mut self, event: &graphon_physics::CollisionEvent) -> bool {
        if !self.footsteps.has_impact_profiles || event.kind != graphon_physics::ContactEventKind::Started
            || !event.impulse.is_finite() || event.impulse <= 0.0 || !event.point.is_finite() { return false; }
        let budget = self.project.footsteps.max_new_voices_per_frame;
        if budget != 0 && self.footsteps.impact_requests_this_frame >= budget { return false; }
        let (fov, near, far) = self.view_params();
        let (listener, _, _) = self.camera(1.0, fov, near, far);
        let max_distance = self.project.footsteps.max_query_distance;
        if max_distance > 0. && event.point.distance_squared(listener) > max_distance*max_distance { return false; }
        let mut ids = [event.a, event.b];
        ids.sort_by_key(|&id| {
            let is_static = self.play_physics.as_ref().and_then(|p| p.body_kind(id)) == Some(graphon_physics::BodyKind::Static);
            (!is_static, id)
        });
        for id in ids {
            let binding = self.surface_fallback(id);
            let Some(set) = self.project.resolved_surface_sound(&binding, SurfaceEvent::Impact) else { continue; };
            if set.clips.is_empty() || (set.max_distance > 0.0 && event.point.distance_squared(listener) > set.max_distance*set.max_distance) { continue; }
            let mut rng = Rng::new(splitmix64(event.a.min(event.b)) ^ splitmix64(event.a.max(event.b)) ^ u64::from(self.play_time_s.to_bits()));
            // Weighted reservoir: no allocation or persistent per-collision state.
            let mut total = 0.0f64;
            let mut selected = None;
            for clip in &set.clips {
                if clip.weight.is_finite() && clip.weight > 0.0 {
                    total += f64::from(clip.weight);
                    if selected.is_none() || f64::from(rng.unit()) * total < f64::from(clip.weight) { selected = Some(clip); }
                }
            }
            if let Some(request) = selected.and_then(|clip| surface_sound_request(&self.assets, set, clip, event.point, &mut rng, self.project.footsteps.max_voices)) {
                self.play_sound_requests.push(request);
                self.footsteps.impact_requests_this_frame += 1;
                return true;
            }
        }
        false
    }

    /// Фиксирует фактическую скорость и создаёт land/stride cues на fixed-step.
    pub(crate) fn footstep_movement(
        &mut self,
        entity: u64,
        movement: &graphon_physics::CharacterMove,
        dt: f32,
        carrier_delta: Vec3,
    ) {
        let Some(rig) = self
            .instances
            .iter()
            .find(|o| o.id == entity)
            .filter(|o| o.enabled && o.component_kind_enabled(&crate::scene::ComponentKind::FootstepEmitter))
            .and_then(|o| o.footsteps.clone())
        else {
            self.footsteps.states.remove(&entity);
            return;
        };
        let was_grounded = self
            .footsteps
            .states
            .get(&entity)
            .map(|s| s.grounded)
            .unwrap_or(false);
        let state = self
            .footsteps
            .states
            .entry(entity)
            .or_insert_with(|| FootstepState::new(entity));
        let relative = movement.delta - carrier_delta;
        let horizontal = Vec3::new(relative.x, 0.0, relative.z);
        state.speed = if dt > 1e-6 {
            horizontal.length() / dt
        } else {
            0.0
        };
        state.grounded = movement.grounded;
        if movement.grounded {
            let air_time = state.air_time;
            state.air_time = 0.0;
            if !was_grounded && air_time >= rig.min_land_air_time {
                self.footsteps.cues.push(FootstepCue {
                    entity,
                    side: state.next_side,
                    kind: FootstepCueKind::Land,
                });
            }
        } else {
            state.air_time += dt;
            state.stride = 0.0;
        }
        if !state.animation_driven {
            if state.grounded && state.speed >= rig.min_step_speed {
                state.stride += horizontal.length();
                let stride = rig.stride_length.max(0.05);
                let mut emitted = 0;
                while state.stride >= stride && emitted < 4 {
                    state.stride -= stride;
                    let side = state.cue_side(None);
                    self.footsteps.cues.push(FootstepCue {
                        entity,
                        side,
                        kind: FootstepCueKind::Step,
                    });
                    emitted += 1;
                }
            } else {
                state.stride = 0.0;
            }
        } else {
            state.stride = 0.0;
        }
    }

    /// Обработка после physics + recompute_hierarchy: кости и опора уже свежие.
    pub(crate) fn process_footsteps(&mut self) {
        self.footsteps.stats = FootstepStats::default();
        let impact_count = std::mem::take(&mut self.footsteps.impact_requests_this_frame);
        if !self.playing {
            self.footsteps.cues.clear();
            return;
        }
        let cues = std::mem::take(&mut self.footsteps.cues);
        if cues.is_empty() {
            return;
        }
        self.footsteps.stats.cues = cues.len() as u32;
        let (fov, near, far) = self.view_params();
        let (listener, _, _) = self.camera(1.0, fov, near, far);
        let max_distance = self.project.footsteps.max_query_distance.max(0.0);
        let mut pending = std::mem::take(&mut self.footsteps.pending);
        pending.clear();
        for cue in cues {
            let dist2 = self
                .bg_self_pos(cue.entity)
                .map(|p| p.distance_squared(listener))
                .unwrap_or(f32::INFINITY);
            if max_distance > 0.0 && dist2 > max_distance * max_distance {
                self.footsteps.stats.distance_drops += 1;
                continue;
            }
            pending.push((cue, dist2));
        }
        pending.sort_by(|(_, a), (_, b)| a.total_cmp(b));
        let budget = self.project.footsteps.max_new_voices_per_frame;
        let mut attempted = impact_count;
        for (cue, _) in pending.iter().copied() {
            if budget != 0 && attempted >= budget {
                self.footsteps.stats.budget_drops += 1;
                continue;
            }
            attempted += 1;
            self.process_footstep(cue, listener);
        }
        self.footsteps.pending = pending;
    }

    fn process_footstep(&mut self, cue: FootstepCue, listener: Vec3) -> bool {
        if !self.visible_in_editor(cue.entity) {
            return false;
        }
        let Some(rig) = self
            .instances
            .iter()
            .find(|o| o.id == cue.entity)
            .filter(|o| o.enabled && o.component_kind_enabled(&crate::scene::ComponentKind::FootstepEmitter))
            .and_then(|o| o.footsteps.clone())
        else {
            return false;
        };
        let Some(state) = self.footsteps.states.get_mut(&cue.entity) else {
            return false;
        };
        if !state.grounded {
            return false;
        }
        let mode = match cue.kind {
            FootstepCueKind::Land => FootstepMode::Land,
            FootstepCueKind::Step => {
                if state.run_latched {
                    state.run_latched = state.speed > rig.walk_max_speed;
                } else {
                    state.run_latched = state.speed >= rig.run_min_speed;
                }
                if state.run_latched {
                    FootstepMode::Run
                } else {
                    FootstepMode::Walk
                }
            }
        };
        if mode != FootstepMode::Land && state.speed < rig.min_step_speed {
            return false;
        }
        if self.play_time_s - state.last_emit[mode.index()] < MIN_CUE_INTERVAL {
            return false;
        }
        let foot = self.footstep_world_position(cue.entity, cue.side, &rig);
        let query = SurfaceQuery {
            lift: 0.1,
            max_dist: 1.0,
            ..Default::default()
        };
        let ground = self.bg_ground_entity.get(&cue.entity).copied();
        let hit = {
            let _span = crate::component_cpu::scope(crate::component_cpu::Section::Footstep);
            crate::component_cpu::add(crate::component_cpu::Count::Queries, 1);
            if let Some(ground) = ground {
            self.footsteps.stats.targeted_queries += 1;
            self.surface_hit_under(ground, foot, query)
        } else {
            self.footsteps.stats.fallback_queries += 1;
            self.surface_hit_ray(cue.entity, foot + query.up * query.lift, -query.up, query)
            }
        };
        let (surface, point) = match hit {
            Some(hit) => {
                let surface = self.surface_with_hysteresis(cue.entity, &hit);
                (surface, hit.point)
            }
            None => {
                let surface = ground
                    .map(|entity| self.surface_fallback(entity))
                    .unwrap_or_else(|| self.project.default_surface.clone());
                (surface, foot)
            }
        };
        if surface.is_empty() {
            return false;
        }
        self.emit_surface_sound(cue.entity, mode, &surface, point, listener)
    }

    fn surface_with_hysteresis(&mut self, entity: u64, hit: &SurfaceHit) -> String {
        let state = self
            .footsteps
            .states
            .entry(entity)
            .or_insert_with(|| FootstepState::new(entity));
        let mut surface = hit.surface.clone();
        if hit.source == SurfaceSource::VertexPaint && !state.last_surface.is_empty() {
            if let Some((channel, _)) = self
                .project
                .vertex_surfaces
                .iter()
                .enumerate()
                .find(|(_, name)| **name == state.last_surface)
            {
                let mut dominant = 0;
                for i in 1..4 {
                    if hit.weights[i] > hit.weights[dominant] {
                        dominant = i;
                    }
                }
                if self.project.vertex_surfaces[dominant] != state.last_surface
                    && hit.weights[dominant] <= hit.weights[channel] + SURFACE_SWITCH_MARGIN
                {
                    surface = state.last_surface.clone();
                }
            }
        }
        state.last_surface = surface.clone();
        surface
    }

    fn footstep_world_position(&self, entity: u64, side: FootstepSide, rig: &FootstepRig) -> Vec3 {
        let fallback = self.bg_self_pos(entity).unwrap_or(Vec3::ZERO);
        let Some(EntitySlot::Object(index)) = self.slot_of(EntityId::Object(entity)) else {
            return fallback;
        };
        let Some(obj) = self.instances.get(index) else {
            return fallback;
        };
        let bone = match side {
            FootstepSide::Left => &rig.left_bone,
            FootstepSide::Right => &rig.right_bone,
        };
        if bone.is_empty() {
            return fallback;
        }
        let Some(skin) = self.meshes.skin_of(obj.instance.mesh) else {
            return fallback;
        };
        let Some(animator) = self.animators.iter().find(|a| a.instance == index) else {
            return fallback;
        };
        let skeleton = crate::world::anim::pick_skeleton(
            animator
                .skeleton_asset
                .and_then(|uid| self.skeleton_assets.get(&uid))
                .map(|s| &**s),
            &skin.skeleton,
        );
        let Some(joint) = skeleton.joint_index_of(bone) else {
            return fallback;
        };
        let Some(worlds) = self.anim_bone_worlds(index) else {
            return fallback;
        };
        worlds
            .get(joint)
            .map(|m| m.w_axis.truncate())
            .unwrap_or(fallback)
    }

    fn emit_surface_sound(
        &mut self,
        entity: u64,
        mode: FootstepMode,
        surface: &str,
        point: Vec3,
        listener: Vec3,
    ) -> bool {
        let Some((sound_surface, set)) = self.project.playback_surface_sound(surface, mode.surface_event()) else {
            crate::component_cpu::add(crate::component_cpu::Count::Missing, 1);
            return false;
        };
        if set.clips.is_empty()
            || (set.max_distance > 0.0 && point.distance(listener) > set.max_distance)
        {
            self.footsteps.stats.distance_drops += 1;
            return false;
        }
        let state = self
            .footsteps
            .states
            .entry(entity)
            .or_insert_with(|| FootstepState::new(entity));
        let FootstepState { bags, rng, .. } = state;
        let bag_key = (sound_surface.to_string(), mode);
        let bag = bags.entry(bag_key.clone()).or_default();
        let Some(clip_index) = bag.choose(&set.clips, rng) else {
            return false;
        };
        if clip_index >= set.clips.len() {
            bags.remove(&bag_key);
            return false;
        }
        let Some(request) = surface_sound_request(&self.assets, set, &set.clips[clip_index], point, rng, self.project.footsteps.max_voices) else {
            crate::component_cpu::add(crate::component_cpu::Count::Missing, 1);
            return false;
        };
        self.play_sound_requests.push(request);
        state.last_emit[mode.index()] = self.play_time_s;
        self.footsteps.stats.played += 1;
        true
    }
}

fn surface_sound_request(assets: &AssetRegistry, set: &SurfaceSoundSet, clip: &SurfaceClip, point: Vec3, rng: &mut Rng, max_voices: usize) -> Option<PlaySoundRequest> {
        let buffer = surface_buffer_key(assets, &clip.source)?;
        let gain =
            (set.gain * clip.gain * (1.0 + (rng.unit() * 2.0 - 1.0) * set.gain_variation)).max(0.0);
        let pitch =
            (set.pitch * clip.pitch * (1.0 + (rng.unit() * 2.0 - 1.0) * set.pitch_variation))
                .max(0.01);
        Some(PlaySoundRequest {
            buffer,
            bus: set.bus.clone(),
            pos: point,
            gain,
            pitch,
            trim: (clip.trim_start, clip.trim_end),
            options: graphon_audio::OneShotOptions {
                group: graphon_audio::OneShotGroup::Footstep,
                max_in_group: max_voices,
                reference_distance: Some(set.reference_distance),
                max_distance: Some(set.max_distance),
                audibility: 0.0,
            },
        })
}

fn surface_buffer_key(assets: &AssetRegistry, reference: &GesRef) -> Option<String> {
    if reference.path.starts_with("procedural:") {
        return Some(reference.path.clone());
    }
    let path = (reference.uid != 0)
        .then(|| assets.path_of(reference.uid))
        .flatten()
        .unwrap_or(&reference.path);
    if path.is_empty() {
        return None;
    }
    let path = path.strip_prefix("assets/").unwrap_or(path);
    Some(format!("assets/{path}"))
}

#[cfg(test)]
mod surface_profile_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn clip_event(name: &str, at: f32) -> graphon_render::anim::AnimEvent {
        graphon_render::anim::AnimEvent {
            name: name.into(),
            t: at,
            t_end: at,
            custom: String::new(),
        }
    }

    fn sample<'a>(
        time: f32,
        speed: f32,
        events: &'a [graphon_render::anim::AnimEvent],
    ) -> AnimationSample<'a> {
        AnimationSample {
            source: 7,
            time,
            speed,
            looping: true,
            start: 0.0,
            end: 0.5,
            markers: CueMarkers::Clip(events),
        }
    }

    #[test]
    fn animation_cursor_handles_multi_cycle_and_reseeds_jumps() {
        let events = [
            clip_event("footstep.L", 0.1),
            clip_event("footstep.R", 0.35),
        ];
        let mut state = FootstepState::new(1);
        let mut cues = Vec::new();
        emit_animation_crossings(&mut state, 1, &sample(0.4, 1.0, &events), 0.016, &mut cues);
        assert!(cues.is_empty(), "первый кадр только инициализирует курсор");
        emit_animation_crossings(&mut state, 1, &sample(0.4, 1.0, &events), 1.0, &mut cues);
        assert_eq!(cues.len(), 4, "два полных цикла по два маркера: {cues:?}");
        cues.clear();
        emit_animation_crossings(&mut state, 1, &sample(0.45, 1.0, &events), 0.016, &mut cues);
        assert!(cues.is_empty(), "sync/scrub скачок не проигрывает хвост");
        emit_animation_crossings(&mut state, 1, &sample(0.1, 1.0, &events), 0.15, &mut cues);
        assert_eq!(cues.len(), 1, "после reseed обычный wrap снова работает");
    }

    #[test]
    fn machine_footstep_cues_cross_once_and_seek_does_not_burst() {
        let mut world = super::super::machine::tests::world_with_machine();
        world.playing = true;
        world.instances[0].footsteps = Some(FootstepRig::default());
        world
            .machines
            .get_mut(&4242)
            .unwrap()
            .entries
            .iter_mut()
            .find(|e| e.name == "idle")
            .unwrap()
            .markers
            .push(MachineMarker {
                name: "footstep.L".into(),
                at: 0.5,
            });
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.update(0.0);
        assert_eq!(world.footsteps.stats.cues, 0, "вход только инициализирует");
        world.update(0.25);
        assert_eq!(world.footsteps.stats.cues, 0);
        world.update(0.3);
        assert_eq!(
            world.footsteps.stats.cues, 1,
            "маркер 0.5 пересечён один раз"
        );
        world.update(0.5);
        assert_eq!(world.footsteps.stats.cues, 0, "повторного маркера нет");

        world.anim_seek(0, 0.9);
        world.update(0.2);
        assert_eq!(world.footsteps.stats.cues, 0, "seek не проигрывает хвост");
        world.update(0.4);
        assert_eq!(
            world.footsteps.stats.cues, 1,
            "после seek обычное пересечение работает"
        );
    }

    #[test]
    fn blend_space_uses_sample_time_not_space_phase() {
        let mut world = super::super::machine::tests::world_with_machine();
        world.playing = true;
        world.instances[0].footsteps = Some(FootstepRig::default());
        let mesh = world.instances[0].instance.mesh;
        let clips = std::sync::Arc::make_mut(&mut world.meshes)
            .skin_clips_mut(mesh)
            .unwrap();
        clips[0].duration = 0.6;
        clips[0].events.push(clip_event("footstep", 0.3));
        world
            .machines
            .get_mut(&4242)
            .unwrap()
            .entries
            .push(crate::anim_machine::MachineEntry {
                name: "space".into(),
                clip: "loco".into(),
                ..Default::default()
            });
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "space");
        world.update(0.0);
        assert_eq!(world.footsteps.stats.cues, 0);
        world.update(0.3);
        assert_eq!(world.footsteps.stats.cues, 0, "время сэмпла 0.18 < 0.3");
        world.update(0.2);
        assert_eq!(world.footsteps.stats.cues, 1, "время сэмпла 0.3 достигнуто");
    }

    #[test]
    fn stride_and_land_use_shared_cue_queue() {
        let mut world = super::super::surface::tests::world_with_two_surfaces(
            [graphon_render::mesh::VERTEX_COLOR_WHITE; 6],
        );
        world.instances[0].footsteps = Some(FootstepRig::default());
        let mut movement = graphon_physics::CharacterMove {
            delta: Vec3::X,
            grounded: true,
            ground_normal: Vec3::NEG_Y,
            ground_body: None,
            stepped: false,
            hit_ceiling: false,
        };
        world.footstep_movement(77, &movement, 1.0, Vec3::ZERO);
        assert!(world.footsteps.cues.is_empty(), "дистанция меньше stride");
        world.footstep_movement(77, &movement, 1.0, Vec3::ZERO);
        assert_eq!(world.footsteps.cues.len(), 1);
        assert_eq!(world.footsteps.cues[0].kind, FootstepCueKind::Step);
        world.footsteps.cues.clear();

        movement.grounded = false;
        movement.delta = Vec3::ZERO;
        world.footstep_movement(77, &movement, 0.2, Vec3::ZERO);
        movement.grounded = true;
        world.footstep_movement(77, &movement, 1.0 / 60.0, Vec3::ZERO);
        assert_eq!(world.footsteps.cues.len(), 1);
        assert_eq!(world.footsteps.cues[0].kind, FootstepCueKind::Land);
    }

    #[test]
    fn carrier_motion_is_not_stride() {
        let mut world = super::super::surface::tests::world_with_two_surfaces(
            [graphon_render::mesh::VERTEX_COLOR_WHITE; 6],
        );
        world.instances[0].footsteps = Some(FootstepRig::default());
        let movement = graphon_physics::CharacterMove {
            delta: Vec3::X,
            grounded: true,
            ground_normal: Vec3::NEG_Y,
            ground_body: None,
            stepped: false,
            hit_ceiling: false,
        };
        world.footstep_movement(77, &movement, 1.0, Vec3::X);
        assert_eq!(world.footsteps.states[&77].speed, 0.0);
        assert!(world.footsteps.cues.is_empty());
    }

    #[test]
    fn shuffle_bag_avoids_immediate_repeat() {
        let clips = (0..3)
            .map(|i| SurfaceClip {
                source: GesRef {
                    uid: 0,
                    path: format!("sounds/{i}.wav"),
                },
                weight: 1.0,
                gain: 1.0,
                pitch: 1.0,
                trim_start: 0.0,
                trim_end: 0.0,
            })
            .collect::<Vec<_>>();
        let mut bag = ShuffleBag::default();
        let mut rng = Rng::new(9);
        let mut previous = None;
        for _ in 0..30 {
            let next = bag.choose(&clips, &mut rng).unwrap();
            assert_ne!(Some(next), previous, "immediate repeat");
            previous = Some(next);
        }
    }

    #[test]
    fn shuffle_bag_skips_zero_weight() {
        let clips = (0..2)
            .map(|i| SurfaceClip {
                source: GesRef {
                    uid: 0,
                    path: format!("sounds/{i}.wav"),
                },
                weight: if i == 0 { 0.0 } else { 1.0 },
                gain: 1.0,
                pitch: 1.0,
                trim_start: 0.0,
                trim_end: 0.0,
            })
            .collect::<Vec<_>>();
        let mut bag = ShuffleBag::default();
        let mut rng = Rng::new(3);
        for _ in 0..8 {
            assert_eq!(bag.choose(&clips, &mut rng), Some(1));
        }
    }

    #[test]
    fn marker_names_cover_generic_and_sides() {
        assert_eq!(marker_side("footstep", ""), Some(None));
        assert_eq!(
            marker_side("footstep.L", ""),
            Some(Some(FootstepSide::Left))
        );
        assert_eq!(
            marker_side("step", "right"),
            Some(Some(FootstepSide::Right))
        );
        assert_eq!(marker_side("hit", ""), None);
    }

    #[test]
    fn surface_sound_request_uses_clip_bus_trim_and_jitter_free_values() {
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        let clip = SurfaceClip {
            source: GesRef {
                uid: 0,
                path: "procedural:ping".into(),
            },
            weight: 1.0,
            gain: 0.5,
            pitch: 1.2,
            trim_start: 0.01,
            trim_end: 0.08,
        };
        world.project.surfaces.push(SurfaceDefinition {
            name: "test".into(),
            walk: SurfaceSoundSet {
                clips: vec![clip],
                bus: "Steps".into(),
                gain: 0.8,
                ..Default::default()
            },
            ..Default::default()
        });
        world.emit_surface_sound(1, FootstepMode::Walk, "test", Vec3::ZERO, Vec3::ZERO);
        let request = world.play_sound_requests.last().expect("sound request");
        assert_eq!(request.buffer, "procedural:ping");
        assert_eq!(request.bus, "Steps");
        assert_eq!(request.gain, 0.4);
        assert_eq!(request.pitch, 1.2);
        assert_eq!(request.trim, (0.01, 0.08));
    }

    #[test]
    fn footstep_pipeline_switches_submesh_and_vertex_paint() {
        use super::super::surface::tests::world_with_two_surfaces;
        use glam::Mat4;

        fn definition(name: &str, path: &str) -> SurfaceDefinition {
            SurfaceDefinition {
                name: name.into(),
                walk: SurfaceSoundSet {
                    clips: vec![SurfaceClip {
                        source: GesRef {
                            uid: 0,
                            path: path.into(),
                        },
                        weight: 1.0,
                        gain: 1.0,
                        pitch: 1.0,
                        trim_start: 0.0,
                        trim_end: 0.0,
                    }],
                    ..Default::default()
                },
                ..Default::default()
            }
        }
        fn movement() -> graphon_physics::CharacterMove {
            graphon_physics::CharacterMove {
                delta: Vec3::new(0.02, 0.0, 0.0),
                grounded: true,
                ground_normal: Vec3::NEG_Y,
                ground_body: None,
                stepped: false,
                hit_ceiling: false,
            }
        }
        fn cue(world: &mut World, x: f32, expected: &str) {
            world.instances[1].instance.transform = Mat4::from_translation(Vec3::new(x, 0.0, 0.2));
            world.footsteps.cues.push(FootstepCue {
                entity: 99,
                side: FootstepSide::Left,
                kind: FootstepCueKind::Step,
            });
            world.process_footsteps();
            let request = world.play_sound_requests.last().expect("footstep request");
            assert_eq!(request.buffer, expected);
            world.play_sound_requests.clear();
            world.play_time_s += 1.0;
        }

        let colors = [
            [1.0, 0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
        ];
        let mut world = world_with_two_surfaces(colors);
        world.playing = true;
        world.project.surfaces = vec![
            definition("wood", "sounds/wood.wav"),
            definition("metal", "sounds/metal.wav"),
            definition("soil", "sounds/soil.wav"),
            definition("grass", "sounds/grass.wav"),
        ];
        world.instances[0].footsteps = Some(FootstepRig::default());
        world.footstep_movement(77, &movement(), 1.0 / 60.0, Vec3::ZERO);
        world.bg_ground_entity.insert(77, 77);
        {
            let bindings = &mut world.instances[0].sound_surfaces;
            bindings.by_name.insert("left".into(), "wood".into());
            bindings.by_index.insert(1, "metal".into());
        }
        let mut character = world.instances[0].clone();
        character.id = 99;
        world.instances.push(character);
        world.footstep_movement(99, &movement(), 1.0 / 60.0, Vec3::ZERO);
        world.bg_ground_entity.insert(99, 77);
        cue(&mut world, 0.2, "assets/sounds/wood.wav");
        cue(&mut world, 2.2, "assets/sounds/metal.wav");

        world.instances[0].sound_surfaces.by_name.clear();
        world.instances[0].sound_surfaces.by_index.clear();
        world.instances[0].sound_surfaces.vertex_paint = true;
        cue(&mut world, 0.2, "assets/sounds/soil.wav");
        cue(&mut world, 2.2, "assets/sounds/grass.wav");
    }

    #[test]
    fn distant_cue_is_dropped_before_surface_query() {
        let mut world = super::super::surface::tests::world_with_two_surfaces(
            [graphon_render::mesh::VERTEX_COLOR_WHITE; 6],
        );
        world.playing = true;
        world.project.footsteps.max_query_distance = 0.01;
        world.instances[0].footsteps = Some(FootstepRig::default());
        world.instances[0].instance.transform = Mat4::from_translation(Vec3::new(100.0, 0.0, 0.0));
        world.footsteps.cues.push(FootstepCue {
            entity: 77,
            side: FootstepSide::Left,
            kind: FootstepCueKind::Step,
        });
        world.process_footsteps();
        assert_eq!(world.footsteps.stats.distance_drops, 1);
        assert_eq!(world.footsteps.stats.targeted_queries, 0);
        assert_eq!(world.footsteps.stats.fallback_queries, 0);
        assert!(world.play_sound_requests.is_empty());
    }

    #[test]
    #[ignore]
    fn footstep_perf_smoke_128_characters() {
        let mut world = super::super::surface::tests::world_with_two_surfaces(
            [graphon_render::mesh::VERTEX_COLOR_WHITE; 6],
        );
        world.playing = true;
        world.project.footsteps.max_query_distance = 0.0;
        world.project.footsteps.max_new_voices_per_frame = 0;
        world.project.surfaces = vec![SurfaceDefinition {
            name: "default".into(),
            walk: SurfaceSoundSet {
                clips: vec![SurfaceClip {
                    source: GesRef {
                        uid: 0,
                        path: "sounds/step.wav".into(),
                    },
                    weight: 1.0,
                    gain: 1.0,
                    pitch: 1.0,
                    trim_start: 0.0,
                    trim_end: 0.0,
                }],
                ..Default::default()
            },
            ..Default::default()
        }];
        world.instances[0].sound_surfaces.default = "default".into();
        let floor = world.instances[0].clone();
        for i in 0..128u64 {
            let id = 1000 + i;
            let mut character = floor.clone();
            character.id = id;
            character.footsteps = Some(FootstepRig::default());
            character.instance.transform = Mat4::from_translation(Vec3::new(0.2, 0.0, 0.2));
            world.instances.push(character);
            let mut state = FootstepState::new(id);
            state.grounded = true;
            state.speed = 1.0;
            world.footsteps.states.insert(id, state);
            world.bg_ground_entity.insert(id, 77);
        }
        let start = std::time::Instant::now();
        for _ in 0..100 {
            for i in 0..128u64 {
                world.footsteps.cues.push(FootstepCue {
                    entity: 1000 + i,
                    side: if i % 2 == 0 {
                        FootstepSide::Left
                    } else {
                        FootstepSide::Right
                    },
                    kind: FootstepCueKind::Step,
                });
            }
            world.play_time_s += 1.0;
            world.process_footsteps();
            assert_eq!(world.footsteps.stats.targeted_queries, 128);
            assert_eq!(world.footsteps.stats.fallback_queries, 0);
            assert_eq!(world.footsteps.stats.played, 128);
            world.play_sound_requests.clear();
        }
        let elapsed = start.elapsed();
        println!(
            "footstep perf: characters=128 frames=100 targeted=12800 fallback=0 elapsed_ms={:.3}",
            elapsed.as_secs_f64() * 1000.0
        );
    }

    #[test]
    fn surface_audio_loaded_after_project_assignment() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let dir = root.join(format!("assets/.surface_audio_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rel = format!("{}/step.ogg", dir.file_name().unwrap().to_string_lossy());
        let copied = dir.join("step.ogg");
        std::fs::copy(
            root.join("crates/graphon_audio/tests/fixtures/tone.ogg"),
            &copied,
        )
        .unwrap();
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        world.project.surfaces.push(SurfaceDefinition {
            name: "test".into(),
            walk: SurfaceSoundSet {
                clips: vec![SurfaceClip {
                    source: GesRef {
                        uid: 0,
                        path: rel.clone(),
                    },
                    weight: 1.0,
                    gain: 1.0,
                    pitch: 1.0,
                    trim_start: 0.0,
                    trim_end: 0.0,
                }],
                ..Default::default()
            },
            ..Default::default()
        });
        world.reload_surface_audio();
        let key = format!("assets/{rel}");
        assert!(
            world.audio_buffers.id_of(&key).is_some(),
            "project WAV загружен"
        );
        world.replace_with_scene(&crate::scene::SceneData::empty());
        assert!(
            world.audio_buffers.id_of(&key).is_some(),
            "replace_with_scene перезагрузил project WAV"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
