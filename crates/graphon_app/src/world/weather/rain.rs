use super::World;
use glam::{Mat4, Vec3};
use graphon_render::snapshot::{
    ParticleDraw, ParticleFrame, ParticleMode, ParticleRecord, PARTICLE_RECORD_FLOATS,
};

// Single upper surface per 0.5 m cell. Footprints are conservative for
// meshes without a triangle BVH. Never hide all outside rain under a roof.
const N: usize = 48;
const SIDE: f32 = 24.;
// Shared between listener and view. Include moving objects even when the
// scene edit counter has not changed during Play.
#[derive(Default)]
pub(in crate::world) struct RoofCache(std::cell::RefCell<Option<(u64, Box<Roof>)>>);
impl RoofCache {
    fn get(&self, world: &World, eye: Vec3) -> std::cell::Ref<'_, Roof> {
        use std::hash::{Hash, Hasher};
        let mut key = std::collections::hash_map::DefaultHasher::new();
        world.scene_version.hash(&mut key);
        (eye * 2.).floor().as_ivec3().to_array().hash(&mut key);
        for object in &world.instances {
            if object.enabled && world.visible_in_editor(object.id) {
                object.instance.mesh.0.hash(&mut key);
                object
                    .instance
                    .transform
                    .to_cols_array()
                    .map(f32::to_bits)
                    .hash(&mut key);
            }
        }
        let id = key.finish();
        if self.0.borrow().as_ref().is_none_or(|(old, _)| *old != id) {
            self.0.replace(Some((id, Box::new(Roof::new(world, eye)))));
        }
        std::cell::Ref::map(self.0.borrow(), |entry| entry.as_ref().unwrap().1.as_ref())
    }
}
struct Roof {
    origin: Vec3,
    heights: [f32; N * N],
}
impl Roof {
    fn new(world: &World, eye: Vec3) -> Self {
        let origin = (eye * 2.).floor() * 0.5 - Vec3::splat(SIDE / 2.);
        let mut map = Self {
            origin,
            heights: [f32::NEG_INFINITY; N * N],
        };
        for o in &world.instances {
            if !o.enabled || !world.visible_in_editor(o.id) {
                continue;
            }
            let Some(mesh) = world.meshes.try_asset(o.instance.mesh) else {
                continue;
            };
            let transform = o.instance.transform;
            let lo = Vec3::from_array(mesh.aabb_min);
            let hi = Vec3::from_array(mesh.aabb_max);
            let center = transform.transform_point3((lo + hi) * 0.5);
            let extent = (hi - lo) * 0.5;
            let half = transform.x_axis.truncate().abs() * extent.x
                + transform.y_axis.truncate().abs() * extent.y
                + transform.z_axis.truncate().abs() * extent.z;
            let min = (center - half - origin) * 2.;
            let max = (center + half - origin) * 2.;
            if max.y <= 0. || max.x < 0. || max.z < 0. || min.x >= N as f32 || min.z >= N as f32 {
                continue;
            }
            let inv = transform.inverse();
            for z in min.z as usize..(max.z.ceil() as usize).min(N) {
                for x in min.x as usize..(max.x.ceil() as usize).min(N) {
                    let mut height = center.y + half.y;
                    let cell = &mut map.heights[z * N + x];
                    if height <= *cell {
                        continue;
                    }
                    if let Some(bvh) = &mesh.bvh {
                        let p = Vec3::new(
                            origin.x + x as f32 * 0.5 + 0.25,
                            height + 0.1,
                            origin.z + z as f32 * 0.5 + 0.25,
                        );
                        let Some(hit) = bvh.raycast(
                            &mesh.cpu,
                            inv.transform_point3(p),
                            inv.transform_vector3(-Vec3::Y),
                        ) else {
                            continue;
                        };
                        height = p.y - hit.t;
                    }
                    *cell = cell.max(height);
                }
            }
        }
        map
    }
    fn covered(&self, p: Vec3) -> bool {
        let cell = (p - self.origin) * 2.;
        let x = cell.x as usize;
        let z = cell.z as usize;
        cell.x >= 0. && cell.z >= 0. && x < N && z < N && p.y <= self.heights[z * N + x]
    }
}
#[cfg(test)]
#[test]
fn weather_roof_tracks_covered_and_open_cells() {
    let mut w = World::from_scene(&crate::scene::SceneData::demo());
    let roof = w
        .instances
        .iter()
        .find(|o| {
            w.meshes
                .try_asset(o.instance.mesh)
                .is_some_and(|m| m.name == "cube")
        })
        .expect("demo cube")
        .clone();
    w.instances = vec![roof];
    w.instances[0].enabled = true;
    w.instances[0].instance.transform =
        Mat4::from_translation(Vec3::Y * 3.) * Mat4::from_scale(Vec3::new(4., 0.4, 4.));
    let eye = Vec3::ZERO;
    {
        let map = w.weather_roof.get(&w, eye);
        assert!(map.covered(eye));
        assert!(!map.covered(Vec3::X * 8.));
        assert!(!map.covered(Vec3::Y * 5.));
    }
    w.instances[0].instance.transform = Mat4::from_translation(Vec3::X * 30.);
    assert!(!w.weather_roof.get(&w, eye).covered(eye));
}
impl World {
    pub(in crate::world) fn rain_audio(&self, frame: &mut graphon_audio::AudioFrame) {
        let amount = self.weather_runtime.sample().rain;
        if amount <= 0. || !(self.playing || self.weather_preview) || self.paused {
            return;
        }
        let pos = frame.listener_pos;
        let under = self.weather_roof.get(self, pos).covered(pos);
        let mut e = graphon_audio::EmitterFrame::neutral(
            "__graphon_weather_rain".into(),
            "procedural:rain".into(),
            pos,
        );
        e.looping = true;
        e.gain = amount * if under { 0.09 } else { 0.38 };
        frame.emitters.push(e);
    }
    pub(in crate::world) fn rain_particles(
        &self,
        frame: &mut ParticleFrame,
        eye: Vec3,
        view: Mat4,
    ) {
        let r = self.weather_runtime;
        let s = r.sample();
        if s.rain <= 0. || !self.particles_enabled {
            return;
        }
        let roof = self.weather_roof.get(self, eye);
        let system = frame.draws.len() as u32;
        let vel = view.transform_vector3(Vec3::new(s.wind[0], -14., s.wind[1]));
        let seconds = (r.ticks % 120) as f32 * 0.1 + r.remainder_us as f32 * 1e-6;
        let offset = Vec3::new(
            r.travel[0].rem_euclid(24.) as f32,
            -14. * seconds,
            r.travel[1].rem_euclid(24.) as f32,
        );
        let mut state = self.weather.seed ^ 0xda3e39cb;
        let mut next = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 8) as f32 / 16777216.
        };
        let mut count = 0;
        for _ in 0..4096 {
            let p = Vec3::new(next(), next(), next()) * SIDE + offset;
            let delta =
                (p - eye + Vec3::splat(12.)).rem_euclid(Vec3::splat(SIDE)) - Vec3::splat(12.);
            let pos = eye + delta;
            let depth = -view.transform_point3(pos).z;
            let dist = delta.length();
            if depth < 0.4 || dist > 12. || roof.covered(pos) {
                continue;
            }
            let alpha = s.rain * 0.34 * (12. - dist).min(1.) * ((depth - 0.8) * 0.45).clamp(0., 1.);
            ParticleRecord {
                pos,
                size: (depth * 0.0014).min(0.007),
                color: [0.64, 0.78, 0.94, alpha],
                rot: 0.,
                stretch: -1.6,
                vel_view: [vel.x, vel.y],
                flipbook_frame: 0.,
                lifetime_t: 0.,
                system,
                prev_pos: pos,
                prev_axis_x: Vec3::ZERO,
                prev_axis_y: Vec3::ZERO,
            }
            .write(&mut frame.records);
            count += 1;
        }
        if count == 0 {
            return;
        }
        frame.draws.push(ParticleDraw {
            system,
            count,
            texture_layer: 0,
            normal_layer: 0,
            flow_layer: 0,
            distortion_layer: 0,
            // This pass blends after volumetric sky composition, before glass.
            mode: ParticleMode::Distortion,
            soft: 0.2,
            flipbook_tiles: [1, 1],
            normal_strength: 0.,
            flow_strength: 0.,
            distortion_strength: 0.,
            depth_write: false,
            cast_shadows: false,
            motion_vectors: false,
            alpha_hashed: false,
            alpha_cutoff: 0.,
            shader: 0,
            sg_params_key: 0,
            sg_statics_key: 0,
            visible: true,
        });
        let depth =
            |a: &[f32; PARTICLE_RECORD_FLOATS]| view.transform_point3(Vec3::from_slice(a)).z;
        frame
            .records
            .as_chunks_mut::<PARTICLE_RECORD_FLOATS>()
            .0
            .sort_by(|a, b| depth(a).total_cmp(&depth(b)));
    }
}
