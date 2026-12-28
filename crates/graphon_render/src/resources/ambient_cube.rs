//! Incrementally filled, generation-tagged camera clipmaps of six-face diffuse irradiance.
use super::world_cascade::bind;
use super::{CELESTIAL_BINDING, CELESTIAL_BYTES, CELESTIAL_OFFSET, LIGHTS_UNIFORM_SIZE};
use wgpu::*;

const PROBES: u64 = 3 * 8 * 8 * 8;
const STRIDE: u64 = 160;
const HEADER: u64 = 16;
const GROUPS: u32 = 32;

#[path = "ambient_cube_hybrid.rs"]
pub(crate) mod hybrid;
#[path = "ambient_cube_work.rs"]
mod work;

// Both the legacy and hybrid integrators sample the selected sky on misses.
fn bind_ambient_frame(
    device: &Device,
    pipeline: &ComputePipeline,
    frame: &Buffer,
    lights: &Buffer,
) -> BindGroup {
    let light_range = |binding, offset, size| BindGroupEntry {
        binding,
        resource: BindingResource::Buffer(BufferBinding {
            buffer: lights,
            offset,
            size: BufferSize::new(size),
        }),
    };
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("SSRTGI Ambient Cube frame"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: frame.as_entire_binding(),
            },
            light_range(1, 0, LIGHTS_UNIFORM_SIZE),
            light_range(CELESTIAL_BINDING, CELESTIAL_OFFSET, CELESTIAL_BYTES),
        ],
    })
}

struct Update {
    terrain: bool,
    pipeline: ComputePipeline,
    frame: BindGroup,
    scene: BindGroup,
    proxy: Buffer,
    sky: TextureView,
}
pub(crate) struct AmbientCube {
    pub(crate) terrain_program: bool,
    pub(crate) table: Buffer,
    pub(crate) header: [u32; 4],
    key: Option<u64>,
    generation: u32,
    update: Option<Update>,
    pub(crate) hybrid: hybrid::Hybrid,
}

fn table(device: &Device, count: u64) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some("SSRTGI Ambient Cube probes"),
        size: HEADER + STRIDE * count,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    })
}

fn capable(l: &Limits) -> bool {
    let bytes = HEADER + STRIDE * PROBES;
    u64::from(l.max_storage_buffer_binding_size) >= bytes
        && l.max_buffer_size >= bytes
        && l.max_compute_invocations_per_workgroup >= 64
        && l.max_compute_workgroup_size_x >= 64
        && l.max_compute_workgroup_storage_size >= 2064
        && l.max_compute_workgroups_per_dimension >= GROUPS
}

fn bind_sky_jobs(
    d: &Device,
    p: &ComputePipeline,
    buffers: &[(u32, &Buffer)],
    sky: &TextureView,
    sampler: &Sampler,
) -> BindGroup {
    let mut entries: Vec<_> = buffers
        .iter()
        .map(|(binding, buf)| BindGroupEntry {
            binding: *binding,
            resource: buf.as_entire_binding(),
        })
        .collect();
    entries.extend(super::sky_entries(sky, sampler));
    d.create_bind_group(&BindGroupDescriptor {
        label: Some("Ambient Cube update + selected sky"),
        layout: &p.get_bind_group_layout(1),
        entries: &entries,
    })
}

impl AmbientCube {
    /// Force the next enabled frame to rebuild its legacy visibility epoch.
    pub(crate) fn invalidate_scene(&mut self) {
        self.key = None;
    }

    pub(crate) fn new(device: &Device) -> Self {
        Self {
            terrain_program: false,
            table: table(device, 1),
            header: [0; 4],
            key: None,
            generation: 0,
            update: None,
            hybrid: Default::default(),
        }
    }

    pub(crate) fn ready(&self) -> bool {
        self.header[0] != 0 && (self.update.is_some() || self.hybrid.active)
    }

    /// The zero header safely selects ordinary SSRTGI for unsupported or unprepared scenes.
    pub(crate) fn prepare(
        &mut self,
        device: &Device,
        key: Option<u64>,
        frame: u64,
        near: f32,
        proxy: &Buffer,
        uniform: &Buffer,
        lights: &Buffer,
        sky: &TextureView,
        sampler: &Sampler,
    ) -> bool {
        self.suspend_hybrid();
        if key.is_none() || !capable(&device.limits()) {
            // Inactive caches must not pin the previous full HDRI/graph texture.
            if self.update.as_ref().is_some_and(|u| &u.sky != sky) {
                self.update = None;
            }
            self.header = [0; 4];
            self.key = None;
            return false;
        }
        let changed = self.key != key;
        let alloc = self
            .update
            .as_ref()
            .is_none_or(|u| u.terrain != self.terrain_program)
            || (changed && self.generation == u32::MAX);
        if alloc {
            self.table = table(device, PROBES);
            let shader = super::shader_for_terrain(
                device,
                "SSRTGI Ambient Cube",
                include_str!("../../../../shaders/ambient_cube_update.wgsl"),
                self.terrain_program,
            );
            let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("SSRTGI Ambient Cube update"),
                layout: None,
                module: &shader,
                entry_point: Some("update_ambient_cube"),
                compilation_options: Default::default(),
                cache: None,
            });
            let frame = bind_ambient_frame(device, &pipeline, uniform, lights);
            let scene = bind_sky_jobs(
                device,
                &pipeline,
                &[(9, proxy), (14, &self.table)],
                sky,
                sampler,
            );
            self.update = Some(Update {
                terrain: self.terrain_program,
                pipeline,
                frame,
                scene,
                proxy: proxy.clone(),
                sky: sky.clone(),
            });
        } else if let Some(update) = self
            .update
            .as_mut()
            .filter(|u| &u.proxy != proxy || &u.sky != sky)
        {
            update.scene = bind_sky_jobs(
                device,
                &update.pipeline,
                &[(9, proxy), (14, &self.table)],
                sky,
                sampler,
            );
            update.sky = sky.clone();
            update.proxy = proxy.clone();
        }
        if changed {
            self.generation = self.generation.wrapping_add(1).max(1);
            self.key = key;
        }
        self.header = [
            self.generation,
            (frame % (PROBES / u64::from(GROUPS))) as u32,
            near.to_bits(),
            0,
        ];
        alloc
    }

    pub(crate) fn suspend_hybrid(&mut self) {
        if self.hybrid.active {
            self.hybrid.deactivate();
            self.header = [0; 4];
            self.key = None;
        }
    }

    /// The caller already proved these exact sources match this frame. Retain the table
    /// across exact/cache acceleration changes, never across a change to the transport.
    pub(crate) fn prepare_hybrid(
        &mut self,
        device: &Device,
        program: &hybrid::Program,
        key: u64,
        camera: [f32; 3],
        near: f32,
        uniform: &Buffer,
        lights: &Buffer,
        sky: &TextureView,
        sampler: &Sampler,
    ) -> Result<bool, String> {
        if !capable(&device.limits()) || !camera.iter().all(|v| v.is_finite() && v.abs() < 2.0e9) {
            self.suspend_hybrid();
            return Err("unsupported Ambient Cube limits or camera coordinates".into());
        }
        let reset = self.key != Some(key) || !self.hybrid.active;
        let alloc =
            self.table.size() != HEADER + STRIDE * PROBES || (reset && self.generation == u32::MAX);
        // Publish the replacement only after its complete update bind group exists.
        // On OOM or validation failure the fragment group still references the old table.
        let replacement = if alloc {
            Some(crate::stage::sdf_clipmap::checked_gpu(device, || {
                Ok(table(device, PROBES))
            })?)
        } else {
            None
        };
        let candidate = replacement.as_ref().unwrap_or(&self.table);
        self.hybrid
            .bind(device, program, candidate, uniform, lights, sky, sampler)?;
        if let Some(new_table) = replacement {
            self.table = new_table;
        }
        self.update = None;
        if reset {
            self.key = Some(key);
            self.generation = self.generation.wrapping_add(1).max(1);
        }
        let phase = self.hybrid.plan(camera.map(|v| v.floor() as i32), reset);
        self.header = [self.generation, phase, near.to_bits(), 0];
        Ok(alloc)
    }

    pub(crate) fn update(
        &self,
        encoder: &mut CommandEncoder,
        timestamp_writes: Option<ComputePassTimestampWrites<'_>>,
    ) {
        if let Some(u) = self.update.as_ref().filter(|_| self.ready()) {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("gi ambient cube update"),
                timestamp_writes,
                ..Default::default()
            });
            pass.set_pipeline(&u.pipeline);
            pass.set_bind_group(0, &u.frame, &[]);
            pass.set_bind_group(1, &u.scene, &[]);
            pass.dispatch_workgroups(GROUPS, 1, 1);
        }
    }
}

#[cfg(test)]
#[path = "ambient_cube_gpu.rs"]
mod gpu;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ambient_cube_layout_and_limit_fallback() {
        let source = super::super::resolve_imports(include_str!(
            "../../../../shaders/ambient_cube_update.wgsl"
        ));
        let module = naga::front::wgsl::parse_str(&source).expect("Ambient Cube update");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("valid compute pipeline");
        let probe = module
            .types
            .iter()
            .find(|(_, t)| t.name.as_deref() == Some("AcProbe"))
            .unwrap()
            .1;
        let naga::TypeInner::Struct { span, .. } = probe.inner else {
            panic!("probe ABI");
        };
        assert_eq!(u64::from(span), STRIDE);
        let frame = module
            .types
            .iter()
            .find(|(_, t)| t.name.as_deref() == Some("Frame"))
            .unwrap()
            .1;
        let naga::TypeInner::Struct { members, .. } = &frame.inner else {
            panic!("frame ABI")
        };
        let sky = members
            .iter()
            .find(|m| m.name.as_deref() == Some("sky"))
            .unwrap();
        assert_eq!(
            super::super::FRAME_IBL_ENABLE_OFFSET,
            u64::from(sky.offset) + 12
        );
        let gi = members
            .iter()
            .find(|m| m.name.as_deref() == Some("gi_accum"))
            .unwrap();
        assert_eq!(
            super::super::FRAME_GI_RESET_OFFSET,
            u64::from(gi.offset) + 4
        );
        let filter = members
            .iter()
            .find(|m| m.name.as_deref() == Some("ssrtgi_filter"))
            .unwrap();
        assert_eq!(
            super::super::FRAME_SSRTGI_WORLD_FLAGS_OFFSET,
            u64::from(filter.offset) + 12
        );
        let pt = members
            .iter()
            .find(|m| m.name.as_deref() == Some("shadows"))
            .unwrap();
        assert_eq!(
            super::super::FRAME_PT_RESET_OFFSET,
            u64::from(pt.offset) + 8
        );
        assert!(capable(&Limits::default()));
        assert!(!capable(&Limits {
            max_storage_buffer_binding_size: 65536,
            ..Limits::default()
        }));
        assert!(!capable(&Limits {
            max_compute_invocations_per_workgroup: 32,
            ..Limits::default()
        }));
    }
}
