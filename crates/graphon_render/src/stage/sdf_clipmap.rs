//! Independent, opt-in terrain distance cache. No ray consumer reads these fields yet.
//! Only the CPU source cook is shared with the existing typed-terrain proxy path.
use super::{terrain_sdf::TerrainCache, FrameUploads, Renderer};
use graphon_sdf::clipmap::{
    ClipmapBindings, ClipmapConfig, ClipmapFrame, ClipmapSource, GpuSdfClipmap,
};
use std::sync::{mpsc, Arc};
use wgpu::{Buffer, CommandEncoder, Device, QuerySet, Queue, Texture};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SdfClipmapPhase {
    #[default]
    Disabled,
    NoTerrain,
    Preparing,
    Active,
    Unavailable,
}

#[derive(Clone, Debug, Default)]
pub struct SdfClipmapStatus {
    pub phase: SdfClipmapPhase,
    pub source_generation: u64,
    pub frame: ClipmapFrame,
    /// Logical allocation sizes. The borrowed terrain payload is never charged twice.
    pub field_bytes: u64,
    pub metadata_bytes: u64,
    pub staging_bytes: u64,
    pub max_upload_bytes_per_frame: u64,
    pub source_index_bytes: u64,
    pub cache_bytes: u64,
    pub terrain_payload_bytes: u64,
    pub owned_terrain_bytes: u64,
    pub budget_pages: u32,
    pub encoded: bool,
    pub error: Option<String>,
}

impl Renderer {
    pub fn sdf_clipmap_status(&self) -> &SdfClipmapStatus {
        &self.sdf_clipmap.status
    }

    /// Explicit read-only QA interface. No mapping, copy, allocation or synchronization.
    pub fn sdf_clipmap_diagnostics(&self) -> Option<(ClipmapBindings<'_>, [&Texture; 3])> {
        let gpu = self.sdf_clipmap.gpu.as_ref()?;
        Some((gpu.bindings(), gpu.field_textures()))
    }

    /// Bracket the next *actual* update (including texture copies and tag publication).
    /// Caller supplies a valid TIMESTAMP_QUERY set and resolves only frames with encoded=true.
    pub fn timestamp_sdf_clipmap_next_frame(&mut self, set: &QuerySet, first: u32) {
        assert!(
            matches!(set.ty(), wgpu::QueryType::Timestamp)
                && first.checked_add(1).is_some_and(|last| last < set.count())
        );
        self.sdf_clipmap.stamp = Some((set.clone(), first));
    }

    /// Benchmark fixture override, never changed by normal rendering. Set before allocation.
    pub fn set_sdf_clipmap_diagnostic_page_budget(&mut self, pages: u32) {
        assert!((1..=64).contains(&pages) && self.sdf_clipmap.gpu.is_none());
        self.sdf_clipmap.config.pages_per_frame = pages;
    }
}

struct Pending {
    generation: u64,
    rx: mpsc::Receiver<Result<ClipmapSource, String>>,
}

struct Bound {
    generation: u64,
    terrain: Buffer,
    base: u32,
    owned: bool,
}

#[derive(Default)]
pub(super) struct RendererClipmap {
    config: ClipmapConfig,
    capability: Option<Result<(), String>>,
    gpu: Option<GpuSdfClipmap>,
    bound: Option<Bound>,
    index: Option<(u64, ClipmapSource)>,
    worker: Option<Pending>,
    scene: Option<u64>,
    generation: Option<u64>,
    failed_generation: Option<u64>,
    status: SdfClipmapStatus,
    stamp: Option<(QuerySet, u32)>,
}

impl RendererClipmap {
    /// Refuse incapable devices before either the shared terrain cook or a GPU allocation.
    pub fn requests_source(&mut self, device: &Device, enabled: bool) -> bool {
        let sparse = graphon_runtime_config::Key::SdfSparseBricks.enabled();
        if self.config.sparse_bricks != sparse {
            // Expected words and physical texture dimensions are a single lifetime.
            // Dropping the old cache before allocating the other layout keeps CPU and
            // GPU tags coherent; consumers rebind by actual buffer/texture identity.
            self.abort();
            self.config.sparse_bricks = sparse;
            self.failed_generation = None;
            self.capability = None;
        }
        enabled
            && self
                .capability
                .get_or_insert_with(|| self.config.requirements(&device.limits(), 0, 0).map(|_| ()))
                .is_ok()
    }

    /// Only expose pages belonging to the full, currently published exact terrain.
    pub fn matching(
        &self,
        generation: u64,
        field_key: Option<[u8; 32]>,
    ) -> Option<ClipmapBindings<'_>> {
        if self.status.phase != SdfClipmapPhase::Active
            || self.status.source_generation != generation
        {
            return None;
        }
        let bindings = self.gpu.as_ref()?.bindings();
        (Some(bindings.field_key) == field_key).then_some(bindings)
    }

    pub fn abort(&mut self) {
        self.gpu = None;
        self.bound = None;
        self.stamp = None;
        self.status = Default::default();
    }

    fn release(&mut self) {
        self.abort();
        self.index = None;
        self.generation = None;
        self.failed_generation = None;
        // An obsolete worker retains only its immutable snapshot until its bounded job
        // exits. Never launch a second job or block the render thread on cancellation.
    }

    fn fail(&mut self, generation: u64, reason: String) {
        log::warn!("SDF Clipmap: disabled for terrain generation {generation}: {reason}");
        self.abort();
        self.index = None;
        self.failed_generation = Some(generation);
        self.status.phase = SdfClipmapPhase::Unavailable;
        self.status.source_generation = generation;
        self.status.budget_pages = self.config.pages_per_frame;
        self.status.error = Some(reason);
    }

    fn poll_index(&mut self, generation: u64) {
        let Some(job) = &self.worker else { return };
        let result = match job.rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("terrain index worker disconnected".into())
            }
            Err(mpsc::TryRecvError::Empty) => return,
        };
        let current = job.generation == generation;
        self.worker = None;
        if current {
            match result {
                Ok(index) => self.index = Some((generation, index)),
                Err(reason) => self.fail(generation, reason),
            }
        }
    }

    fn ensure_index(&mut self, terrain: &TerrainCache) {
        let generation = terrain.generation();
        self.poll_index(generation);
        if self.failed_generation.is_some()
            || self.worker.is_some()
            || self.index.as_ref().is_some_and(|(g, _)| *g == generation)
        {
            return;
        }
        let Some(prepared) = &terrain.prepared else {
            return;
        };
        let field = Arc::clone(&prepared.field);
        let (tx, rx) = mpsc::sync_channel(1);
        match std::thread::Builder::new()
            .name("sdf-clipmap-source".into())
            .spawn(move || {
                let _ = tx.send(ClipmapSource::prepare(&field));
            }) {
            Ok(_) => self.worker = Some(Pending { generation, rx }),
            Err(err) => self.fail(generation, err.to_string()),
        }
    }

    fn bind(
        &mut self,
        device: &Device,
        queue: &Queue,
        terrain: &TerrainCache,
        hybrid_source: Option<(&Buffer, u32)>,
    ) -> Result<(), String> {
        let generation = terrain.generation();
        let Some((epoch, index)) = &self.index else {
            return Ok(());
        };
        let Some(p) = &terrain.prepared else {
            return Ok(());
        };
        if *epoch != generation {
            return Ok(());
        }
        let shared = hybrid_source.or_else(|| terrain.resident_field());
        if self.bound.as_ref().is_some_and(|b| {
            b.generation == generation
                && match shared {
                    Some((other, base)) => !b.owned && b.base == base && &b.terrain == other,
                    None => b.owned,
                }
        }) {
            return Ok(());
        }
        let (terrain_buffer, base, owned) = match shared {
            Some((buffer, base)) => (buffer.clone(), base, false),
            None => (upload_source(device, queue, &p.field)?, 0, true),
        };
        let outcome = checked_gpu(device, || {
            if let Some(gpu) = &mut self.gpu {
                gpu.set_source(device, index, &terrain_buffer, base)
            } else {
                self.gpu = Some(GpuSdfClipmap::new(
                    device,
                    self.config,
                    index,
                    &terrain_buffer,
                    base,
                )?);
                Ok(())
            }
        });
        outcome?;
        let mem = self.gpu.as_ref().expect("initialized").memory();
        self.status.field_bytes = mem.fields;
        self.status.metadata_bytes = mem.metadata;
        self.status.staging_bytes = mem.staging;
        self.status.max_upload_bytes_per_frame = mem.frame_upload_max;
        self.status.source_index_bytes = mem.source_index;
        self.status.cache_bytes = mem.total;
        self.status.terrain_payload_bytes = p.field.bytes() as u64;
        self.status.owned_terrain_bytes = if owned { terrain_buffer.size() } else { 0 };
        self.bound = Some(Bound {
            generation,
            terrain: terrain_buffer,
            base,
            owned,
        });
        Ok(())
    }

    pub fn update(
        &mut self,
        device: &Device,
        queue: &Queue,
        uploads: &mut FrameUploads<'_>,
        terrain: &TerrainCache,
        enabled: bool,
        hybrid_source: Option<(&Buffer, u32)>,
        scene: u64,
        eye: [f32; 3],
    ) {
        let stamp = self.stamp.take(); // a stamp never leaks to the next frame
        self.status.encoded = false;
        if enabled && self.capability.as_ref().is_some_and(Result::is_err) {
            if self.status.phase != SdfClipmapPhase::Unavailable {
                let reason = self
                    .capability
                    .as_ref()
                    .and_then(|r| r.as_ref().err())
                    .cloned()
                    .unwrap();
                self.fail(terrain.generation(), reason);
            }
            return;
        }
        if !enabled || !terrain.has_sources() {
            let phase = if enabled {
                SdfClipmapPhase::NoTerrain
            } else {
                SdfClipmapPhase::Disabled
            };
            if self.status.phase != phase || self.generation.is_some() {
                self.release();
                self.status.phase = phase;
            }
            // Drain abandoned CPU data even if the feature never gets enabled again.
            if let Some(job) = self.worker.as_ref() {
                if !matches!(job.rx.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                    self.worker = None;
                }
            }
            self.scene = Some(scene);
            return;
        }

        let generation = terrain.generation();
        if self.scene != Some(scene) {
            self.release();
            self.scene = Some(scene);
        }
        if self.generation != Some(generation) {
            self.failed_generation = None;
            self.index = None;
            self.status.error = None;
            if let (Some(gpu), Some(bounds)) = (&mut self.gpu, terrain.dirty_bounds()) {
                // In the cooker, a primitive can create or remove an entire 16m source tile
                // intersecting its padded narrow band. Mark both old and new locations,
                // including the whole affected signed column; the core adds interpolation halo.
                let cfg = graphon_sdf::terrain::TerrainConfig::default();
                let w = cfg.voxel_size * cfg.cells as f32;
                let halo = cfg.voxel_size * cfg.band_voxels as f32 + 0.001;
                let affected: Vec<_> = bounds
                    .iter()
                    .map(|&(mut lo, mut hi)| {
                        for a in [0, 2] {
                            lo[a] = ((lo[a] - halo) / w).floor() * w;
                            hi[a] = (((hi[a] + halo) / w).floor() + 1.) * w;
                        }
                        (lo, hi)
                    })
                    .collect();
                gpu.invalidate_bounds(&affected);
            } else if self.gpu.is_some() {
                self.abort(); // an unknown bound or scene replacement invalidates everything
            }
            self.generation = Some(generation);
        }
        self.status.source_generation = generation;
        self.status.budget_pages = self.config.pages_per_frame;
        if self.failed_generation == Some(generation) {
            return;
        }
        if terrain.prepared.is_none() && !terrain.status.pending {
            self.fail(
                generation,
                terrain
                    .status
                    .reason
                    .clone()
                    .unwrap_or_else(|| "terrain source unavailable".into()),
            );
            return;
        }
        self.ensure_index(terrain);
        if self.failed_generation == Some(generation) {
            return;
        }
        if let Err(error) = self.bind(device, queue, terrain, hybrid_source) {
            self.fail(generation, error);
            return;
        }
        let current = self
            .bound
            .as_ref()
            .is_some_and(|b| b.generation == generation);
        self.status.phase = if current {
            SdfClipmapPhase::Active
        } else {
            SdfClipmapPhase::Preparing
        };
        let Some(gpu) = self.gpu.as_mut() else { return };
        let needs_update = if current {
            gpu.needs_encode(Some(eye))
        } else {
            gpu.needs_encode_suspended(eye)
        };
        if !needs_update {
            self.status.frame.built = 0;
            self.status.frame.sparse.voxel_jobs = 0;
            self.status.frame.sparse.skipped_jobs = 0;
            self.status.frame.built_by_level = [0; 3];
            self.status.frame.exposed = [0; 3];
            self.status.frame.invalidated = 0;
            return;
        }
        uploads.encode_after_upload(device, |enc| {
            if let Some((set, i)) = &stamp {
                marker(enc, set, *i, true);
            }
            self.status.frame = if current {
                gpu.encode(device, enc, Some(eye))
            } else {
                gpu.encode_suspended(device, enc, eye)
            };
            if let Some((set, i)) = &stamp {
                marker(enc, set, *i + 1, false);
            }
        });
        self.status.encoded = true;
    }
}

/// Borrow the typed renderer arena when it is already resident. Otherwise allocate one
/// input buffer, only after validation on the worker; never turn a GI trace permutation on.
fn upload_source(
    device: &Device,
    queue: &Queue,
    field: &graphon_sdf::terrain::TerrainField,
) -> Result<Buffer, String> {
    let n = field.bytes() as u64;
    let limits = device.limits();
    if n == 0 || n > u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size) {
        return Err("terrain input exceeds the device storage-buffer limit".into());
    }
    checked_gpu(device, || {
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("SDF Clipmap validated terrain source"),
            size: n,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&buf, 0, super::f32_bytes(field.words.as_flattened()));
        Ok(buf)
    })
}

pub(crate) fn checked_gpu<T>(
    device: &Device,
    create: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let value = create();
    for status in [validation, oom, internal].map(crate::resources::hybrid_kbuffer::error_in) {
        if let Some(message) = status.map_err(|_| "clipmap allocation was not confirmed")? {
            return Err(message);
        }
    }
    value
}

fn marker(enc: &mut CommandEncoder, set: &QuerySet, index: u32, start: bool) {
    // Timestamp-query pass boundaries do not require TIMESTAMP_QUERY_INSIDE_ENCODERS.
    let _pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some("SDF Clipmap QA timestamp"),
        timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
            query_set: set,
            beginning_of_pass_write_index: (!start).then_some(index),
            end_of_pass_write_index: start.then_some(index),
        }),
    });
}
