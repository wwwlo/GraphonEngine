//! Optional P1 hardware acceptance. Never compiled into the editor; no readback in timing.
use super::read_prefix;
use graphon_app::world::{World, WorldObject};
use graphon_render::Renderer;
use std::{fmt::Write as _, fs, path::Path};
use wgpu::{Device, Queue};

const TERRAIN_SCENE_CUBE: u64 = 13_432_936_357_915_297_205;
const LOCAL_SHIFT: glam::Vec3 = glam::Vec3::new(0.0, 2.0, 0.0);
const ORANGE: glam::Vec3 = glam::Vec3::new(0.91, 0.17, 0.03);

fn flag(name: &str) -> bool {
    std::env::var(name).as_deref() == Ok("1")
}

/// The capture path can deliberately point above the whole scene. This is a true
/// no-receiver GPU workload; the dispatch is checked, not inferred from a dark PNG.
pub(super) fn sky_camera(world: &mut World) {
    if flag("GRAPHON_P1_BENCH_SKY") {
        let p = glam::vec3(42.0, 4096.0, 17.0);
        world.set_free_camera(p, p + glam::vec3(0.0, 1.0, -0.02));
    }
}

struct DynamicObject {
    index: usize,
    original: WorldObject,
}

impl DynamicObject {
    fn new(world: &World) -> Self {
        let index = world
            .instances
            .iter()
            .position(|o| o.id == TERRAIN_SCENE_CUBE)
            .expect("test_terrain saved cube fixture not found");
        Self {
            index,
            original: world.instances[index].clone(),
        }
    }

    /// The public World path emits the same immutable snapshots/change events as editor changes.
    /// No source asset is written. Order and stable ID are restored after the deletion fixture.
    fn apply(&self, world: &mut World, sample: u32) {
        match sample {
            2 => world.set_world_transform(
                self.index,
                glam::Mat4::from_translation(LOCAL_SHIFT) * self.original.instance.transform,
            ),
            5 => world.set_world_transform(self.index, self.original.instance.transform),
            8 => {
                let mesh = &mut world.instances[self.index].instance;
                mesh.material_asset = 0;
                mesh.material.albedo = ORANGE;
                for surface in mesh.surface_mats.values_mut() {
                    surface.material_asset = 0;
                    surface.material.albedo = ORANGE;
                }
            }
            11 => world.instances[self.index] = self.original.clone(),
            14 => {
                assert_eq!(world.instances.remove(self.index).id, TERRAIN_SCENE_CUBE);
            }
            17 => world.instances.insert(self.index, self.original.clone()),
            _ => {}
        }
    }
}

pub(super) struct Capture {
    enabled: bool,
    dynamic: Option<DynamicObject>,
    wait_queue: bool,
    rows: String,
}

impl Capture {
    pub(super) fn new(world: &World) -> Self {
        Self {
            enabled: flag("GRAPHON_P1_BENCH_CAPTURE"),
            dynamic: flag("GRAPHON_P1_BENCH_DYNAMIC").then(|| DynamicObject::new(world)),
            wait_queue: flag("GRAPHON_P1_BENCH_WAIT_QUEUE"),
            rows: String::new(),
        }
    }

    pub(super) fn before(&self, world: &mut World, sample: u32) {
        if let Some(object) = &self.dynamic {
            object.apply(world, sample);
        }
    }

    /// Give asynchronous specialization wall time, never submit extra untimed frames
    /// or let a fallback frame pass as a timed queue draw. Does not run in production.
    pub(super) fn settle(&self, r: &Renderer, last_warm: bool) {
        if self.wait_queue && !r.ssrtgi_miss_queue_status().active {
            let status = r.ssrtgi_miss_queue_status();
            if let Some(reason) = status.reason.as_deref() {
                if reason.contains("validation")
                    || reason.contains("exceeds")
                    || reason.contains("compiler failed")
                {
                    panic!("queue cannot become active: {reason}");
                }
            }
            assert!(
                !last_warm,
                "queue not ready at fixed sample index: {status:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }

    pub(super) fn record(&mut self, r: &Renderer, frame: u32) {
        if self.enabled {
            writeln!(
                self.rows,
                "{frame} geom={:?} queue={:?} clip={:?}",
                r.hybrid_geometry_cache_stats(),
                r.ssrtgi_miss_queue_status(),
                r.sdf_clipmap_status()
            )
            .unwrap();
        }
    }

    pub(super) fn read(&self, d: &Device, q: &Queue, r: &Renderer, out: &Path, frame: u32) {
        if !self.enabled {
            return;
        }
        if let Some((jobs, args)) = r.ssrtgi_miss_queue_debug_buffers() {
            let header = read_prefix(d, q, jobs, 16);
            if flag("GRAPHON_P1_BENCH_QUEUE_IDS") {
                let count = u32::from_le_bytes(header[..4].try_into().unwrap());
                let end = 16 + 4 * u64::from(count);
                assert!(end <= jobs.size(), "GPU count exceeds physical ID buffer");
                let live = read_prefix(d, q, jobs, end);
                fs::write(out.join(format!("{frame:04}-queue-ids.bin")), &live[16..]).unwrap();
            }
            fs::write(out.join(format!("{frame:04}-queue-header.bin")), header).unwrap();
            fs::write(
                out.join(format!("{frame:04}-queue-indirect.bin")),
                read_prefix(d, q, args, 12),
            )
            .unwrap();
        }
        // The entire exact arena, including the static field suffix, is compared over
        // move/undo, recolor/restore and remove/restore. Only explicitly captured frames.
        if self.dynamic.is_some() {
            if let Some((_, arena)) = r.ambient_cube_diagnostic_buffers() {
                fs::write(
                    out.join(format!("{frame:04}-dynamic-arena.bin")),
                    read_prefix(d, q, arena, arena.size()),
                )
                .unwrap();
            }
        }
    }

    pub(super) fn save(self, out: &Path) {
        if self.enabled {
            fs::write(out.join("p1-status.txt"), self.rows).unwrap();
        }
    }
}
