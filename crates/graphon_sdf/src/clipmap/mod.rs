//! Dense terrain-only GPU SDF clipmap. A renderer must submit encode before sampling. The
//! old exact geometry path remains authoritative for all hits, ambiguity and non-terrain.
mod schedule;
mod source;
mod sparse;
mod sparse_gpu;
pub use schedule::ClipmapFrame;
pub use source::ClipmapSource;
pub use sparse::{SparseStats, SPARSE_FIELD_BYTES};
use wgpu::util::DeviceExt;
const BRICKS: u32 = 16;
const LEVELS: usize = 3;
const SLOTS: usize = 3 * 16 * 16 * 16;
pub const FIELD_BYTES: u64 = 3 * 128 * 128 * 128 * 2;
pub const CLIPMAP_QUERY: &str = include_str!("../../shaders/clipmap_query.wgsl");
pub const CLIPMAP_BUILD: &str = include_str!("../../shaders/clipmap_build.wgsl");
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipmapConfig {
    pub pages_per_frame: u32,
    pub total_budget_bytes: u64,
    pub sparse_bricks: bool,
}
impl Default for ClipmapConfig {
    fn default() -> Self {
        Self {
            pages_per_frame: 8,
            total_budget_bytes: 16 << 20,
            sparse_bricks: false,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClipmapMemory {
    pub fields: u64,
    pub metadata: u64,
    pub staging: u64,
    pub source_index: u64,
    pub total: u64,
    /// Maximum command-ordered upload per outstanding update, additional to the owned resources.
    pub frame_upload_max: u64,
}
impl ClipmapConfig {
    pub fn requirements(
        self,
        limits: &wgpu::Limits,
        index_bytes: u64,
        borrowed_bytes: u64,
    ) -> Result<ClipmapMemory, String> {
        let b = u64::from(self.pages_per_frame);
        if !(1..=64).contains(&b) {
            return Err("SDF clipmap pages_per_frame must be 1..=64".into());
        }
        let mut m = ClipmapMemory {
            fields: if self.sparse_bricks {
                SPARSE_FIELD_BYTES
            } else {
                FIELD_BYTES
            },
            metadata: SLOTS as u64 * if self.sparse_bricks { 24 } else { 20 } + 64 + 16 + 16 * b,
            staging: b * 8 * 8 * 256,
            source_index: index_bytes,
            total: 0,
            frame_upload_max: SLOTS as u64 * 8
                + 64
                + if self.sparse_bricks { 48 * b } else { 16 * b },
        };
        m.total = m.fields + m.metadata + m.staging + m.source_index;
        let largest = (SLOTS as u64 * 16)
            .max(index_bytes)
            .max(borrowed_bytes)
            .max(m.staging);
        if largest > limits.max_buffer_size
            || largest > u64::from(limits.max_storage_buffer_binding_size)
            || limits.max_texture_dimension_3d < 128
            || limits.max_bindings_per_bind_group < 7
            || limits.max_bind_groups < 1
            || limits.max_uniform_buffers_per_shader_stage < 1
            || limits.max_storage_buffers_per_shader_stage < 6
            || limits.max_compute_invocations_per_workgroup < 64
            || limits.max_compute_workgroup_size_x < 64
            || limits.max_compute_workgroup_size_y < 4
            || limits.max_compute_workgroup_size_z < 4
            || limits.max_compute_workgroups_per_dimension < (b as u32 * 2).max(SLOTS as u32 / 64)
            || limits.max_sampled_textures_per_shader_stage < 3
        {
            return Err("unsupported device limits for GPU SDF clipmap".into());
        }
        // Also reserve one full update upload; source storage is externally owned.
        if m.total + m.frame_upload_max > self.total_budget_bytes {
            return Err(format!(
                "SDF clipmap budget: need {} bytes including one update",
                m.total + m.frame_upload_max
            ));
        }
        Ok(m)
    }
}
pub struct ClipmapBindings<'a> {
    /// Expected physical source lifetime; compare against the ordered GPU params before tracing.
    pub source_key: u64,
    pub field_key: [u8; 32],
    pub params: &'a wgpu::Buffer,
    pub tags: &'a wgpu::Buffer,
    pub expected: &'a wgpu::Buffer,
    pub fields: [&'a wgpu::TextureView; 3],
}
pub struct GpuSdfClipmap {
    source: ClipmapSource,
    cfg: ClipmapConfig,
    memory: ClipmapMemory,
    schedule: schedule::Schedule,
    fields: [wgpu::Texture; 3],
    views: [wgpu::TextureView; 3],
    params: wgpu::Buffer,
    tags: wgpu::Buffer,
    expected: wgpu::Buffer,
    jobs: wgpu::Buffer,
    staging: wgpu::Buffer,
    pipe: wgpu::ComputePipeline,
    group: wgpu::BindGroup,
    epoch_pipe: wgpu::ComputePipeline,
    sparse: Option<sparse_gpu::SparseGpu>,
    last_params: Option<[[u32; 4]; 4]>,
}
fn upload(
    device: &wgpu::Device,
    label: &str,
    bytes: &[u8],
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: bytes,
        usage,
    })
}
fn alloc(device: &wgpu::Device, label: &str, size: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
    })
}
fn ordered_copy(
    device: &wgpu::Device,
    e: &mut wgpu::CommandEncoder,
    buf: &wgpu::Buffer,
    offset: u64,
    bytes: &[u8],
) {
    let src = upload(
        device,
        "SDF clipmap ordered update upload",
        bytes,
        wgpu::BufferUsages::COPY_SRC,
    );
    e.copy_buffer_to_buffer(&src, 0, buf, offset, bytes.len() as u64);
}
fn check_source(f: &ClipmapSource, terrain: &wgpu::Buffer, base: u32) -> Result<(), String> {
    let end = u64::from(base) + f.words;
    if end > terrain.size() / 16
        || end > (i32::MAX as u64)
        || !terrain.usage().contains(wgpu::BufferUsages::STORAGE)
    {
        Err("invalid/truncated GPU SDF terrain source arena".into())
    } else {
        Ok(())
    }
}
fn bind(
    device: &wgpu::Device,
    p: &wgpu::ComputePipeline,
    f: &ClipmapSource,
    terrain: &wgpu::Buffer,
    base: u32,
    jobs: &wgpu::Buffer,
    stage: &wgpu::Buffer,
    tags: &wgpu::Buffer,
    expected: &wgpu::Buffer,
) -> wgpu::BindGroup {
    let cells = upload(
        device,
        "SDF clipmap world terrain tile index",
        bytemuck::cast_slice(f.lookup.as_slice()),
        wgpu::BufferUsages::STORAGE,
    );
    let params = upload(
        device,
        "SDF clipmap terrain source constants",
        bytemuck::cast_slice(&[
            f.width.to_bits(),
            f.band.to_bits(),
            f.lookup.len() as u32 - 1,
            base,
        ]),
        wgpu::BufferUsages::UNIFORM,
    );
    let buffers = [terrain, &cells, jobs, stage, tags, expected, &params];
    let entries: Vec<_> = buffers
        .iter()
        .enumerate()
        .map(|(i, b)| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: b.as_entire_binding(),
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("SDF clipmap validated terrain source"),
        layout: &p.get_bind_group_layout(0),
        entries: &entries,
    })
}
impl GpuSdfClipmap {
    pub fn new(
        device: &wgpu::Device,
        cfg: ClipmapConfig,
        source: &ClipmapSource,
        terrain: &wgpu::Buffer,
        base_words: u32,
    ) -> Result<Self, String> {
        check_source(source, terrain, base_words)?;
        let memory = cfg.requirements(
            &device.limits(),
            source.lookup.len() as u64 * 16,
            terrain.size(),
        )?;
        let extent = if cfg.sparse_bricks {
            sparse::ATLAS_EXTENT
        } else {
            [128; 3]
        };
        let fields = std::array::from_fn(|_| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(if cfg.sparse_bricks {
                    "SDF sparse narrow-band brick atlas R16Float"
                } else {
                    "SDF clipmap dense 128^3 R16Float"
                }),
                size: wgpu::Extent3d {
                    width: extent[0],
                    height: extent[1],
                    depth_or_array_layers: extent[2],
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D3,
                format: wgpu::TextureFormat::R16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        });
        let views = std::array::from_fn(|i| fields[i].create_view(&Default::default()));
        use wgpu::BufferUsages as U;
        let schedule = schedule::Schedule::default();
        let tags = alloc(
            device,
            "SDF clipmap resident world brick and generation",
            SLOTS as u64 * 16,
            U::STORAGE | U::COPY_SRC | U::COPY_DST,
        );
        let mut initial_epochs = schedule.epochs.clone();
        if cfg.sparse_bricks {
            initial_epochs.resize(2 * SLOTS, 0);
        }
        let expected = upload(
            device,
            "SDF clipmap required page generations",
            bytemuck::cast_slice(&initial_epochs),
            U::STORAGE | U::COPY_SRC | U::COPY_DST,
        );
        let params = alloc(
            device,
            "SDF clipmap active world windows",
            64,
            U::UNIFORM | U::COPY_DST | U::COPY_SRC,
        );
        let jobs = alloc(
            device,
            "SDF clipmap bounded work list",
            cfg.pages_per_frame as u64 * 16,
            U::STORAGE | U::COPY_DST,
        );
        let staging = alloc(
            device,
            "SDF clipmap bounded packed-R16 transfer",
            memory.staging,
            U::STORAGE | U::COPY_SRC,
        );
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("SDF clipmap terrain voxel generation"),
            source: wgpu::ShaderSource::Wgsl(
                format!("{CLIPMAP_BUILD}\n{}", crate::terrain::TERRAIN_QUERY).into(),
            ),
        });
        let pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("SDF clipmap bounded generation"),
            layout: None,
            module: &shader,
            entry_point: Some("clip_build"),
            compilation_options: Default::default(),
            cache: None,
        });
        let group = bind(
            device, &pipe, source, terrain, base_words, &jobs, &staging, &tags, &expected,
        );
        let epoch_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("SDF clipmap sparse generation invalidation"),
            source: wgpu::ShaderSource::Wgsl(
                r#"
@group(0) @binding(0) var<storage,read> edits:array<vec2u>;
@group(0) @binding(1) var<storage,read_write> epochs:array<u32>;
@compute @workgroup_size(64) fn apply(@builtin(global_invocation_id) id:vec3u){
    if id.x<arrayLength(&edits){let e=edits[id.x];epochs[e.x]=e.y;}
}"#
                .into(),
            ),
        });
        let epoch_pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("SDF clipmap epoch scatter"),
            layout: None,
            module: &epoch_shader,
            entry_point: Some("apply"),
            compilation_options: Default::default(),
            cache: None,
        });
        Ok(Self {
            source: source.clone(),
            cfg,
            memory,
            schedule,
            fields,
            views,
            params,
            tags,
            expected,
            jobs,
            staging,
            pipe,
            group,
            epoch_pipe,
            sparse: cfg
                .sparse_bricks
                .then(|| sparse_gpu::SparseGpu::new(device)),
            last_params: None,
        })
    }
    /// May rebind the same logical source at any physical base without causing a rebuild.
    /// On failure, callers must suspend/remove the cache rather than sample old data.
    pub fn set_source(
        &mut self,
        device: &wgpu::Device,
        source: &ClipmapSource,
        terrain: &wgpu::Buffer,
        base_words: u32,
    ) -> Result<(), String> {
        check_source(source, terrain, base_words)?;
        let memory = self.cfg.requirements(
            &device.limits(),
            source.lookup.len() as u64 * 16,
            terrain.size(),
        )?;
        if self.source.key != source.key {
            let bounds = source.changed_bounds(&self.source);
            self.schedule.invalidate(
                &bounds,
                self.invalidation_band(source.band.max(self.source.band)),
            );
        }
        self.group = bind(
            device,
            &self.pipe,
            source,
            terrain,
            base_words,
            &self.jobs,
            &self.staging,
            &self.tags,
            &self.expected,
        );
        self.source = source.clone();
        self.memory = memory;
        Ok(())
    }
    /// Old and new bounds are both required; for incomplete edits use encode(None) until cook
    /// publication. Call encode_suspended afterwards, never regenerate dirty pages from old input.
    pub fn invalidate_bounds(&mut self, bounds: &[([f32; 3], [f32; 3])]) {
        self.schedule
            .invalidate(bounds, self.invalidation_band(self.source.band));
    }
    fn invalidation_band(&self, band: f32) -> f32 {
        // A sparse page can borrow the empty certificate of its 2x2x2 parent.
        // Include its entire footprint (largest parent = 16 m), including across seams.
        band + if self.cfg.sparse_bricks { 16.0 } else { 0.0 }
    }
    fn source_tag(&self) -> u64 {
        u64::from_le_bytes(self.source.key[..8].try_into().unwrap())
    }
    pub fn bindings(&self) -> ClipmapBindings<'_> {
        ClipmapBindings {
            source_key: self.source_tag(),
            field_key: self.source.key,
            params: &self.params,
            tags: &self.tags,
            expected: &self.expected,
            fields: std::array::from_fn(|i| &self.views[i]),
        }
    }
    pub fn field_textures(&self) -> [&wgpu::Texture; 3] {
        std::array::from_fn(|i| &self.fields[i])
    }
    pub fn memory(&self) -> ClipmapMemory {
        self.memory
    }
    fn active(eye: Option<[f32; 3]>) -> Option<[f32; 3]> {
        eye.filter(|p| schedule::origin(*p, 0).is_some())
    }
    fn query_params(&self, eye: Option<[f32; 3]>) -> [[u32; 4]; 4] {
        let mut words = [[0; 4]; 4];
        if let Some(p) = Self::active(eye) {
            for (l, v) in words.iter_mut().take(3).enumerate() {
                let o = schedule::origin(p, l).unwrap();
                *v = [o.x as u32, o.y as u32, o.z as u32, 0];
            }
            words[0][3] = self.source_tag() as u32;
            words[1][3] = (self.source_tag() >> 32) as u32;
            words[3] = [
                1,
                self.source.band.to_bits(),
                self.source.error.to_bits(),
                u32::from(self.cfg.sparse_bricks),
            ];
        }
        words
    }
    /// Cheap steady-state fast path: no encoder, no GPU command, no CPU page iteration.
    pub fn needs_encode_suspended(&self, eye: [f32; 3]) -> bool {
        self.last_params != Some(self.query_params(Some(eye)))
            || !self.schedule.edits.is_empty()
            || self.schedule.clear_tags
    }
    pub fn needs_encode(&self, eye: Option<[f32; 3]>) -> bool {
        self.last_params != Some(self.query_params(eye))
            || self.schedule.clear_tags
            || !self.schedule.edits.is_empty()
            || Self::active(eye).is_some()
                && (self.schedule.pending() > 0
                    || self.sparse.as_ref().is_some_and(|s| s.can_retry()))
    }
    pub fn encode(
        &mut self,
        device: &wgpu::Device,
        e: &mut wgpu::CommandEncoder,
        eye: Option<[f32; 3]>,
    ) -> ClipmapFrame {
        self.record(device, e, eye, self.cfg.pages_per_frame)
    }
    pub fn encode_suspended(
        &mut self,
        device: &wgpu::Device,
        e: &mut wgpu::CommandEncoder,
        eye: [f32; 3],
    ) -> ClipmapFrame {
        self.record(device, e, Some(eye), 0)
    }
    fn record(
        &mut self,
        device: &wgpu::Device,
        e: &mut wgpu::CommandEncoder,
        eye: Option<[f32; 3]>,
        limit: u32,
    ) -> ClipmapFrame {
        let eye = Self::active(eye);
        let q = self.query_params(eye);
        let exposed = eye.map_or([0; 3], |p| self.schedule.scroll(p));
        if self.last_params != Some(q) {
            ordered_copy(device, e, &self.params, 0, bytemuck::cast_slice(&q));
            self.last_params = Some(q);
        }
        if std::mem::take(&mut self.schedule.clear_tags) {
            e.clear_buffer(&self.tags, 0, None);
        }
        if !self.schedule.edits.is_empty() {
            // Absolute tags alone cannot reject an untouched physical payload on A->B->A
            // after A changed while offscreen. Each entering (or dirty) slot gets a new
            // expected generation, ordered before any rebuild or consumer in this encoder.
            let edits = self.schedule.take_edits();
            if let Some(sparse) = &mut self.sparse {
                for e in &edits {
                    sparse.invalidate(e[0] as usize);
                }
            }
            let b = upload(
                device,
                "SDF clipmap entering/dirty epochs",
                bytemuck::cast_slice(&edits),
                wgpu::BufferUsages::STORAGE,
            );
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("SDF clipmap invalidate slots"),
                layout: &self.epoch_pipe.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: b.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: self.expected.as_entire_binding(),
                    },
                ],
            });
            let mut p = e.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("SDF clipmap invalidate slots"),
                timestamp_writes: None,
            });
            p.set_pipeline(&self.epoch_pipe);
            p.set_bind_group(0, &group, &[]);
            p.dispatch_workgroups((edits.len() as u32).div_ceil(64), 1, 1);
        }
        // Prioritize entering / edited world pages. When those drain, reuse any
        // released atlas bricks for current overflow pages at the same fixed budget.
        if limit > 0 && eye.is_some() && self.schedule.pending() == 0 {
            if let Some(s) = &self.sparse {
                for i in s.retries(limit) {
                    self.schedule.retry(i);
                }
            }
        }
        let (jobs, mut frame) = self
            .schedule
            .plan(exposed, if eye.is_some() { limit } else { 0 });
        if jobs.is_empty() {
            if let Some(s) = &self.sparse {
                frame.sparse = s.stats();
            }
            return frame;
        }
        let (jobs, sparse_origins) = if let Some(s) = &mut self.sparse {
            let (build, origins, stats) = s.publish(
                device,
                e,
                &self.source,
                &jobs,
                &self.schedule.epochs,
                &self.tags,
                &self.expected,
            );
            frame.sparse = stats;
            (build, Some(origins))
        } else {
            (jobs, None)
        };
        if jobs.is_empty() {
            return frame;
        }
        ordered_copy(device, e, &self.jobs, 0, bytemuck::cast_slice(&jobs));
        {
            let mut p = e.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("SDF clipmap generation"),
                timestamp_writes: None,
            });
            p.set_pipeline(&self.pipe);
            p.set_bind_group(0, &self.group, &[]);
            p.dispatch_workgroups(1, 2, jobs.len() as u32 * 2);
        }
        for (i, j) in jobs.into_iter().enumerate() {
            let pos = |n: i32| ((n & 15) * 8) as u32;
            let vox = sparse_origins
                .as_ref()
                .map_or_else(|| [pos(j[0]), pos(j[1]), pos(j[2])], |v| v[i]);
            let dst = wgpu::TexelCopyTextureInfo {
                texture: &self.fields[j[3] as usize],
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: vox[0],
                    y: vox[1],
                    z: vox[2],
                },
                aspect: wgpu::TextureAspect::All,
            };
            e.copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo {
                    buffer: &self.staging,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: i as u64 * 16384,
                        bytes_per_row: Some(256),
                        rows_per_image: Some(8),
                    },
                },
                dst,
                wgpu::Extent3d {
                    width: 8,
                    height: 8,
                    depth_or_array_layers: 8,
                },
            );
        }
        frame
    }
}
