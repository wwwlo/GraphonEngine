//! GPU multi-volume foliage shadow classification.
//!
//! Region/parent/leaf masks encode conservative Outside/Inside for up to
//! 40 shadow frusta. The standard per-instance shadow culler uses those
//! masks only for statically safe foliage, then performs its existing
//! per-(volume, mesh/section) compaction and indirect draw.

use super::*;
use wgpu::{BufferUsages, ShaderStages};

// Four hierarchy dispatches cost more than the saved per-object shadow tests
// on modest foliage populations. Keep the existing per-object fast path by
// default; large workloads and explicit experiments can enable the hierarchy.
const DEFAULT_MIN_SHADOW_INSTANCES: u32 = 32_768;

// A fused leaf dispatch needs one workgroup per leaf. A device with fewer
// available workgroups always uses the legacy 4-dispatch fallback.
fn shadow_fused_policy(leaves: u32, max_workgroups: u32, mode: Option<&str>) -> bool {
    leaves > 0 && leaves <= max_workgroups && mode != Some("0")
}

fn shadow_hierarchy_policy(instances: u32, mode: Option<&str>, minimum: u32) -> bool {
    match mode {
        Some("0") => false,
        Some("1") => true,
        _ => instances >= minimum,
    }
}

pub(super) fn should_run_shadow_hierarchy(instances: u32) -> bool {
    let mode = std::env::var("GRAPHON_FOLIAGE_SHADOW_CULL").ok();
    let minimum = std::env::var("GRAPHON_FOLIAGE_SHADOW_MIN_INSTANCES")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|&value| value > 0)
        .unwrap_or(DEFAULT_MIN_SHADOW_INSTANCES);
    shadow_hierarchy_policy(instances, mode.as_deref(), minimum)
}

pub(super) struct ShadowCull {
    pipelines: Option<[wgpu::ComputePipeline; 5]>,
    fused: bool,
    layout: Option<wgpu::BindGroupLayout>,
    group: Option<wgpu::BindGroup>,
    main_group: wgpu::BindGroup,
    mask: wgpu::Buffer,
    mask_capacity: u64,
    states: wgpu::Buffer,
    state_capacity: u64,
    safe: wgpu::Buffer,
    safe_capacity: u64,
    uniforms: wgpu::Buffer,
    previous_safe: Vec<u32>,
    enabled: bool,
}

impl ShadowCull {
    fn buffer(
        device: &wgpu::Device,
        label: &'static str,
        size: u64,
        usage: BufferUsages,
    ) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage,
            mapped_at_creation: false,
        })
    }

    fn masks_buffer(device: &wgpu::Device, capacity: u64) -> wgpu::Buffer {
        Self::buffer(
            device,
            "foliage shadow masks by canonical object slot",
            capacity * 16,
            BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
        )
    }

    fn make_main_group(
        device: &wgpu::Device,
        main_pipeline: &wgpu::ComputePipeline,
        mask: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("foliage shadow mask for existing shadow cull"),
            layout: &main_pipeline.get_bind_group_layout(1),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: mask.as_entire_binding(),
            }],
        })
    }

    pub(super) fn new(device: &wgpu::Device, main_pipeline: &wgpu::ComputePipeline) -> Self {
        let mask = Self::masks_buffer(device, 1);
        let main_group = Self::make_main_group(device, main_pipeline, &mask);
        let mut result = Self {
            pipelines: None,
            fused: false,
            layout: None,
            group: None,
            main_group,
            mask,
            mask_capacity: 1,
            states: Self::buffer(
                device,
                "foliage shadow hierarchy states",
                16,
                BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            ),
            state_capacity: 1,
            safe: Self::buffer(
                device,
                "foliage shadow static eligibility",
                4,
                BufferUsages::STORAGE | BufferUsages::COPY_DST,
            ),
            safe_capacity: 1,
            uniforms: Self::buffer(
                device,
                "foliage shadow hierarchy parameters",
                32,
                BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            ),
            previous_safe: Vec::new(),
            enabled: false,
        };
        // A disabled or unsupported GPU path still supplies a zero mask
        // buffer. The regular shadow culler remains unchanged on such GPUs.
        if device.limits().max_storage_buffers_per_shader_stage < 7 {
            return result;
        }
        let storage = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(match binding {
                    0..=2 => size_of::<FoliageCluster>() as u64,
                    3 => size_of::<FoliageInstance>() as u64,
                    4 | 5 => 16,
                    6 => 4,
                    _ => unreachable!(),
                }),
            },
            count: None,
        };
        let mut entries: Vec<_> = (0..7).map(|i| storage(i, i != 4 && i != 5)).collect();
        entries.extend([
            wgpu::BindGroupLayoutEntry {
                binding: 7,
                visibility: ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(240 * 16),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 8,
                visibility: ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(32),
                },
                count: None,
            },
        ]);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("foliage multi-volume shadow hierarchy layout"),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("foliage multi-volume shadow hierarchy pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("foliage multi-volume shadow hierarchy WGSL"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../../shaders/foliage_shadow_cull.wgsl").into(),
            ),
        });
        result.pipelines = Some(
            [
                "shadow_regions",
                "shadow_parents",
                "shadow_leaves",
                "shadow_scatter",
                "shadow_leaves_scatter",
            ]
            .map(|entry| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&pipeline_layout),
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
            }),
        );
        result.layout = Some(layout);
        result
    }

    pub(super) fn disable(&mut self) {
        self.enabled = false;
        self.group = None;
        self.fused = false;
    }

    pub(super) fn main_group(&self) -> &wgpu::BindGroup {
        &self.main_group
    }

    pub(super) fn resident_bytes(&self) -> u64 {
        self.mask_capacity * 16 + self.state_capacity * 16 + self.safe_capacity * 4 + 32
    }

    pub(super) fn prepare(
        &mut self,
        device: &wgpu::Device,
        main_pipeline: &wgpu::ComputePipeline,
        planes: &wgpu::Buffer,
        tables: (
            &ResidentTable,
            &ResidentTable,
            &ResidentTable,
            &ResidentTable,
        ),
        counts: FoliageCounts,
        object_count: usize,
        volumes: u32,
        static_eligibility: &[u32],
        upload: &mut impl FnMut(&wgpu::Buffer, u64, &[u8]),
    ) -> bool {
        self.enabled = false;
        self.group = None;
        self.fused = false;
        if std::env::var("GRAPHON_FOLIAGE_SHADOW_CULL").as_deref() == Ok("0")
            || self.pipelines.is_none()
            || volumes == 0
            || volumes > crate::resources::MAX_SHADOW_VOLUMES as u32
            || counts.instances == 0
            || object_count == 0
            || static_eligibility.len() < object_count
        {
            return false;
        }
        let limits = device.limits();
        let max = u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
        self.fused = shadow_fused_policy(
            counts.leaves,
            limits.max_compute_workgroups_per_dimension,
            std::env::var("GRAPHON_FOLIAGE_SHADOW_FUSED")
                .ok()
                .as_deref(),
        );
        let object_count = object_count as u64;
        let state_rows =
            u64::from(counts.regions) + u64::from(counts.parents) + u64::from(counts.leaves);
        if state_rows * 16 > max
            || object_count * 16 > max
            || object_count * 4 > max
            || [counts.regions, counts.parents, counts.leaves]
                .iter()
                .any(|&count| count.div_ceil(64) > limits.max_compute_workgroups_per_dimension)
        {
            return false;
        }
        if object_count > self.mask_capacity {
            self.mask_capacity = object_count.next_power_of_two().min(max / 16);
            self.mask = Self::masks_buffer(device, self.mask_capacity);
            self.main_group = Self::make_main_group(device, main_pipeline, &self.mask);
        }
        if state_rows > self.state_capacity {
            self.state_capacity = state_rows.next_power_of_two().min(max / 16);
            self.states = Self::buffer(
                device,
                "foliage shadow hierarchy states",
                self.state_capacity * 16,
                BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            );
        }
        if object_count > self.safe_capacity {
            self.safe_capacity = object_count.next_power_of_two().min(max / 4);
            self.safe = Self::buffer(
                device,
                "foliage shadow static eligibility",
                self.safe_capacity * 4,
                BufferUsages::STORAGE | BufferUsages::COPY_DST,
            );
            self.previous_safe.clear();
        }
        for range in dirty_ranges(
            &self.previous_safe,
            &static_eligibility[..object_count as usize],
        ) {
            upload(
                &self.safe,
                range.start as u64 * 4,
                bytes(&static_eligibility[range]),
            );
        }
        self.previous_safe.clear();
        self.previous_safe
            .extend_from_slice(&static_eligibility[..object_count as usize]);
        let words = [
            counts.regions,
            counts.parents,
            counts.leaves,
            counts.instances,
            volumes,
            object_count as u32,
            0,
            0,
        ];
        upload(&self.uniforms, 0, bytes(&words));
        let (regions, parents, leaves, foliage) = tables;
        let inputs = [
            &regions.buffer,
            &parents.buffer,
            &leaves.buffer,
            &foliage.buffer,
            &self.states,
            &self.mask,
            &self.safe,
            planes,
            &self.uniforms,
        ];
        let entries = inputs
            .iter()
            .enumerate()
            .map(|(i, buffer)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: buffer.as_entire_binding(),
            })
            .collect::<Vec<_>>();
        self.group = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("foliage multi-volume shadow hierarchy group"),
            layout: self.layout.as_ref().expect("shadow hierarchy layout"),
            entries: &entries,
        }));
        self.enabled = true;
        true
    }

    pub(super) fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        counts: FoliageCounts,
        object_count: u32,
    ) {
        // This is required even if disabled: a previous frame's shadows
        // may have populated the same resident mask. Zero masks reproduce
        // the original per-object shadow culling without any stale visibility.
        let mask_bytes = (object_count as u64).min(self.mask_capacity) * 16;
        if mask_bytes > 0 {
            encoder.clear_buffer(&self.mask, 0, Some(mask_bytes));
        }
        let Some((group, pipelines)) = self
            .group
            .as_ref()
            .filter(|_| self.enabled)
            .zip(self.pipelines.as_ref())
        else {
            return;
        };
        // Fused: region -> parent -> leaf+scatter. One workgroup handles one
        // complete leaf. On GPU limits or opt-out, retain all four original
        // dispatches, including a separate sequential leaf scatter.
        let dispatches: [(usize, u32); 4] = if self.fused {
            [
                (0, counts.regions.div_ceil(64)),
                (1, counts.parents.div_ceil(64)),
                (4, counts.leaves),
                (0, 0),
            ]
        } else {
            [
                (0, counts.regions.div_ceil(64)),
                (1, counts.parents.div_ceil(64)),
                (2, counts.leaves.div_ceil(64)),
                (3, counts.leaves.div_ceil(64)),
            ]
        };
        for (index, workgroups) in dispatches {
            if workgroups == 0 {
                continue;
            }
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("GPU foliage independent shadow-volume hierarchy"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipelines[index]);
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(workgroups, 1, 1);
        }
    }

    pub(super) fn masks(&self) -> &wgpu::Buffer {
        &self.mask
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::{MapMode, PollType};

    #[test]
    fn shadow_policy_defaults_to_fast_path_until_large_populations() {
        assert!(!shadow_hierarchy_policy(
            11_606,
            None,
            DEFAULT_MIN_SHADOW_INSTANCES
        ));
        assert!(!shadow_hierarchy_policy(
            32_767,
            None,
            DEFAULT_MIN_SHADOW_INSTANCES
        ));
        assert!(shadow_hierarchy_policy(
            32_768,
            None,
            DEFAULT_MIN_SHADOW_INSTANCES
        ));
        assert!(shadow_hierarchy_policy(
            11_606,
            Some("1"),
            DEFAULT_MIN_SHADOW_INSTANCES
        ));
        assert!(!shadow_hierarchy_policy(
            100_000,
            Some("0"),
            DEFAULT_MIN_SHADOW_INSTANCES
        ));
        assert!(shadow_hierarchy_policy(11_606, None, 1));
        assert!(shadow_fused_policy(256, 65_535, None));
        assert!(shadow_fused_policy(65_535, 65_535, Some("1")));
        assert!(!shadow_fused_policy(65_536, 65_535, Some("1")));
        assert!(!shadow_fused_policy(256, 65_535, Some("0")));
        assert!(!shadow_fused_policy(0, 65_535, None));
    }

    struct ThreadWake(std::thread::Thread);
    impl std::task::Wake for ThreadWake {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.unpark();
        }
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        let waker = std::task::Waker::from(Arc::new(ThreadWake(std::thread::current())));
        let mut context = std::task::Context::from_waker(&waker);
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut context) {
                std::task::Poll::Ready(result) => return result,
                std::task::Poll::Pending => std::thread::park(),
            }
        }
    }

    // Tests the real compute dispatches and GPU readback, not a CPU mock.
    // Includes both halves of the 40-volume bitset (volume 32/33), nested
    // inside/outside propagation, intersecting-leaf fallback, unsafe
    // deformation fallback, and disable-after-enable state restoration.
    #[test]
    #[ignore = "requires a physical GPU"]
    fn foliage_shadow_hierarchy_physical_gpu() {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("physical GPU adapter");
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .expect("physical GPU");
        assert!(device.limits().max_storage_buffers_per_shader_stage >= 7);
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        // Only group 1 is needed to build the mask binding against a
        // pipeline-compatible layout. The production shadow shader uses
        // this exact same @group(1) @binding(0) storage declaration.
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("foliage shadow hierarchy test mask consumer"),
            source: wgpu::ShaderSource::Wgsl(
                r#"
@group(0) @binding(0) var<storage, read_write> sink: atomic<u32>;
@group(1) @binding(0) var<storage, read> foliage_shadow_masks: array<vec4u>;
@compute @workgroup_size(1)
fn test_consumer() { atomicStore(&sink, foliage_shadow_masks[0].x); }
"#
                .into(),
            ),
        });
        let main = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("shadow hierarchy test consumer"),
            layout: None,
            module: &module,
            entry_point: Some("test_consumer"),
            compilation_options: Default::default(),
            cache: None,
        });
        let mut gpu = FoliageGpuStorage::new(&device);
        let c = |x: f32, radius: f32, start: u32, owner: u32| FoliageCluster {
            sphere: [x, 0.0, 0.0, radius],
            aabb_min: [x - radius, -radius, -radius, 0.25],
            aabb_max: [x + radius, radius, radius, 0.0],
            cell_page: [start as i32, 0, 0, 0],
            owner_layer: [7, 0, 0, 0],
            children: [start, 1, owner, 0],
        };
        let xs = [0.0, 10.0, 0.0, 0.0];
        // Exercise all 64 scatter lanes and the stride across 256 members,
        // followed by three single-member leaves of different visibility.
        const FANOUT: u32 = 256;
        const OBJECTS: u32 = FANOUT + 3;
        let tables = Arc::new(FoliageTables {
            instances: (0..OBJECTS)
                .map(|i| FoliageInstance {
                    object_slot: i,
                    species: 0,
                    stable_id: [i + 1, 0],
                })
                .collect(),
            species: vec![FoliageSpecies::default()],
            regions: (0..4)
                .map(|i| FoliageRegion(c(xs[i as usize], if i == 3 { 2.5 } else { 0.25 }, i, 0)))
                .collect(),
            parents: (0..4)
                .map(|i| c(xs[i as usize], if i == 3 { 2.5 } else { 0.25 }, i, i))
                .collect(),
            leaves: (0..4)
                .map(|i| {
                    let start = if i == 0 { 0 } else { FANOUT + i - 1 };
                    let mut leaf = c(xs[i as usize], if i == 3 { 2.5 } else { 0.25 }, start, i);
                    leaf.children[1] = if i == 0 { FANOUT } else { 1 };
                    leaf
                })
                .collect(),
        });
        let upload = gpu.sync(&device, Some(&tables), |buffer, at, data| {
            queue.write_buffer(buffer, at, data);
        });
        assert_eq!(upload.counts.instances, OBJECTS);
        let volumes = 40u32;
        // Six normalized Gribb-Hartmann planes, 0/33 centered at x=0,
        // 1/32 centered at x=10. All other volumes use x=0.
        let mut data = vec![0u32; 240 * 4];
        for v in 0..volumes {
            let at_x10 = v == 1 || v == 32;
            let (lo, hi): (f32, f32) = if at_x10 { (8.0, 12.0) } else { (-2.0, 2.0) };
            let six = [
                [1.0, 0.0, 0.0, -lo],
                [-1.0, 0.0, 0.0, hi],
                [0.0, 1.0, 0.0, 2.0],
                [0.0, -1.0, 0.0, 2.0],
                [0.0, 0.0, 1.0, 2.0],
                [0.0, 0.0, -1.0, 2.0],
            ];
            for (p, plane) in six.into_iter().enumerate() {
                let base = (v as usize * 6 + p) * 4;
                data[base..base + 4].copy_from_slice(&plane.map(f32::to_bits));
            }
        }
        let planes = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shadow hierarchy test planes"),
            size: (data.len() * 4) as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&planes, 0, bytes(&data));
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shadow hierarchy physical GPU readback"),
            size: u64::from(OBJECTS) * 16,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut shadow = ShadowCull::new(&device, &main);
        let mut safe = vec![1u32; OBJECTS as usize];
        safe[(FANOUT + 1) as usize] = 0;
        assert!(shadow.prepare(
            &device,
            &main,
            &planes,
            (&gpu.regions, &gpu.parents, &gpu.leaves, &gpu.instances),
            gpu.counts,
            OBJECTS as usize,
            volumes,
            &safe,
            &mut |buffer, at, data| queue.write_buffer(buffer, at, data),
        ));
        let read = |shadow: &ShadowCull| -> Vec<[u32; 4]> {
            let mut encoder = device.create_command_encoder(&Default::default());
            shadow.encode(&mut encoder, gpu.counts, OBJECTS);
            encoder.copy_buffer_to_buffer(shadow.masks(), 0, &staging, 0, u64::from(OBJECTS) * 16);
            queue.submit([encoder.finish()]);
            let slice = staging.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(MapMode::Read, move |r| tx.send(r).unwrap());
            device.poll(PollType::wait_indefinitely()).unwrap();
            rx.recv().unwrap().unwrap();
            let mapped = slice.get_mapped_range().unwrap();
            let result = mapped
                .chunks_exact(16)
                .map(|row| {
                    core::array::from_fn(|i| {
                        u32::from_ne_bytes(row[i * 4..i * 4 + 4].try_into().unwrap())
                    })
                })
                .collect();
            drop(mapped);
            staging.unmap();
            result
        };
        let mask = read(&shadow);
        // Both actual GPU algorithms must produce bit-for-bit equal masks,
        // including high-volume bits and conservative deformation fallback.
        assert!(
            shadow.fused,
            "physical GPU should support four leaf workgroups"
        );
        shadow.fused = false;
        assert_eq!(
            mask,
            read(&shadow),
            "fused / legacy GPU shadow mask mismatch"
        );
        shadow.fused = true;
        // All lanes and the last stride of the 256-member leaf must receive
        // exactly the same inherited mask, including its 40-volume high bits.
        for slot in [1, 63, 64, 127, 128, 191, 192, 255] {
            assert_eq!(mask[slot], mask[0], "parallel fan-out slot {slot}");
        }
        // 0 is inside x=0 but outside x=10 (bit 1 low, bit 0 high).
        assert!(mask[0][0] & (1 << 1) != 0, "{mask:?}");
        assert!(mask[0][2] & 1 != 0, "{mask:?}");
        assert!(mask[0][1] & 1 != 0, "volume 32 low-high split: {mask:?}");
        assert!(mask[0][3] & 2 != 0, "volume 33 high bit: {mask:?}");
        assert!(mask[0][3] & (1 << 7) != 0, "volume 39 high bit: {mask:?}");
        // 1 reverses the classification for both volume ranges.
        assert!(mask[FANOUT as usize][0] & 1 != 0, "{mask:?}");
        assert!(mask[FANOUT as usize][2] & (1 << 1) != 0, "{mask:?}");
        assert!(mask[FANOUT as usize][3] & 1 != 0, "{mask:?}");
        assert!(mask[FANOUT as usize][1] & 2 != 0, "{mask:?}");
        assert!(
            mask[FANOUT as usize][1] & (1 << 7) != 0,
            "volume 39 must reject x=10: {mask:?}"
        );
        assert_eq!(
            mask[(FANOUT + 1) as usize],
            [0; 4],
            "unsafe/deforming foliage must fail open"
        );
        assert_eq!(
            mask[(FANOUT + 2) as usize][0] & 1,
            0,
            "intersecting leaf must use original shadow plane test"
        );
        assert_eq!(
            mask[(FANOUT + 2) as usize][2] & 1,
            0,
            "intersecting leaf cannot bypass original shadow plane test"
        );
        assert_eq!(
            mask[(FANOUT + 2) as usize][0] & 2,
            2,
            "intersecting other volume still rejects whole leaf"
        );
        assert_eq!(
            mask,
            read(&shadow),
            "repeated volumes must be deterministic"
        );

        // Explicit opt-out is identical to no hierarchy: clearing the
        // mask must restore the fallback, including previous-frame bits.
        assert!(!shadow.prepare(
            &device,
            &main,
            &planes,
            (&gpu.regions, &gpu.parents, &gpu.leaves, &gpu.instances),
            gpu.counts,
            OBJECTS as usize,
            0,
            &safe,
            &mut |buffer, at, data| queue.write_buffer(buffer, at, data),
        ));
        assert_eq!(read(&shadow), vec![[0u32; 4]; OBJECTS as usize]);
        assert!(
            block_on(scope.pop()).is_none(),
            "shadow hierarchy GPU validation failed"
        );
    }
}
