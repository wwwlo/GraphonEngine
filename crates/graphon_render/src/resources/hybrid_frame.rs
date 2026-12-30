//! Selection and lifetime of the main camera's GPU per-pixel transparency state.
use super::hybrid_kbuffer::{HybridDraw, HybridKBuffer, IdWidth, DEFAULT_BUDGET, K, MAX_K};
use super::{FrameResources, GraphDraw};
use crate::snapshot::TransparencyMode;
use std::collections::BTreeMap;
use wgpu::*;

type AllocationKey = ((u32, u32), usize, u64, IdWidth);
/// Authored priority/object/mesh/section; the generated draw supplies its baked LOD.
pub(crate) type DrawKey = (i16, u64, u32, u32);
pub(crate) type DrawKeys = BTreeMap<u32, DrawKey>;

// A moving draw can straddle the 8/16/32-bit cutoffs each frame. Promote
// immediately for correctness; reclaim a wider large allocation only after a
// sustained smaller range. A resize/budget change needs a new buffer anyway.
const WIDTH_RECLAIM_FRAMES: u32 = 120;

#[derive(Default)]
struct IdWidthHysteresis {
    pending: Option<(IdWidth, u32)>,
}
impl IdWidthHysteresis {
    fn choose(&mut self, reusable: Option<IdWidth>, required: IdWidth) -> IdWidth {
        let Some(current) = reusable.filter(|w| w.bits() > required.bits()) else {
            self.pending = None;
            return required;
        };
        let frames = self
            .pending
            .filter(|&(w, _)| w == required)
            .map_or(1, |(_, n)| n + 1);
        if frames >= WIDTH_RECLAIM_FRAMES {
            self.pending = None;
            return required;
        }
        self.pending = Some((required, frames));
        current
    }
}

pub(crate) struct HybridFrame {
    pub buffer: Option<HybridKBuffer>,
    pub draws: Vec<HybridDraw>,
    pub active: bool,
    pub direct_geometry: bool,
    geometry_guard: Option<&'static str>,
    pub visible: bool,
    pub requested: TransparencyMode,
    pub reason: Option<String>,
    capacity_reason: Option<String>,
    budget: u64,
    compact_ids: bool,
    width_hysteresis: IdWidthHysteresis,
    failed: Option<AllocationKey>,
}

impl Default for HybridFrame {
    fn default() -> Self {
        Self {
            buffer: None,
            draws: Vec::new(),
            active: false,
            direct_geometry: false,
            geometry_guard: None,
            visible: false,
            requested: TransparencyMode::Auto,
            reason: None,
            capacity_reason: None,
            budget: DEFAULT_BUDGET,
            compact_ids: true,
            width_hysteresis: IdWidthHysteresis::default(),
            failed: None,
        }
    }
}

impl HybridFrame {
    pub(crate) fn set_compact_ids(&mut self, enabled: bool) {
        if enabled != self.compact_ids {
            self.buffer = None;
            self.failed = None;
            self.active = false;
            self.direct_geometry = false;
            self.compact_ids = enabled;
        }
    }
    pub(crate) fn set_budget(&mut self, bytes: u64) {
        if self.budget != bytes {
            self.buffer = None;
            self.failed = None;
            self.active = false;
            self.direct_geometry = false;
            self.budget = bytes;
        }
    }
    fn skip(&mut self, reason: Option<&str>) {
        self.buffer = None;
        self.draws.clear();
        self.active = false;
        self.direct_geometry = false;
        self.failed = None;
        self.width_hysteresis.pending = None;
        self.reason = reason.map(str::to_owned);
        self.capacity_reason = None;
        self.geometry_guard = None;
    }
}

/// Assign non-overlapping primitive ranges independently of camera depth and
/// submission order. Only exactly coplanar samples use this authored/stable tie key.
fn primitive_bases(
    draws: &[GraphDraw],
    keys: &DrawKeys,
) -> Result<(Vec<u32>, IdWidth), &'static str> {
    let mut sorted = Vec::with_capacity(draws.len());
    for (index, d) in draws.iter().enumerate() {
        // primitive_index repeats per instance. Today transparent membership isolates each
        // instance; a new batching path must provide an instance identity or use Sorted.
        if d.count != 1 {
            return Err("transparent instance batch has no unique primitive IDs");
        }
        let key = keys
            .get(&d.byte_offset)
            .ok_or("missing stable transparent object ID")?;
        // GPU LOD culling registers one draw per baked LOD for this same object/section.
        sorted.push(((*key, d.lod), index));
    }
    sorted.sort_unstable_by_key(|&(key, _)| key);
    if sorted.windows(2).any(|p| p[0].0 == p[1].0) {
        return Err("ambiguous duplicate transparent object/mesh/section/LOD identity");
    }
    let mut base = 0u32;
    let mut bases = vec![0; draws.len()];
    for (_, i) in sorted {
        bases[i] = base;
        base = base
            .checked_add(draws[i].index_count.div_ceil(3))
            .ok_or("primitive identity range overflow")?;
    }
    Ok((bases, IdWidth::for_max(base.saturating_sub(1))))
}

impl FrameResources {
    /// This fast path submits the exact CPU-proven geometry normally used by direct Sorted.
    /// No GPU-compacted lists, speculative deformation/index topology, or unbounded replay.
    /// The shader still rejects the GPU-selected disabled bank/zero draw before touching cull[ii].
    fn direct_geometry_guard(&self, buffer: &HybridKBuffer) -> Option<&'static str> {
        use super::hybrid_draw_policy::{fixed_index_range, within_geometry_budget};
        if self.frame_two_phase {
            return Some("GPU two-phase visibility");
        }
        if buffer.direct_group.is_none() {
            return Some("vertex-gate device limits");
        }
        let mut total = 0u64;
        for d in &self.glass_graph_draws {
            let id = crate::mesh::MeshId(d.mesh);
            let material = if d.pbr_cull().is_some() {
                self.hybrid_default.as_ref()
            } else {
                self.surface_variants
                    .get(d.variant)
                    .and_then(|v| v.hybrid.as_ref())
            };
            let Some(mesh) = self.mesh_opt(id) else {
                return Some("missing static geometry");
            };
            if material.is_none_or(|m| m.direct.is_none()) {
                return Some("material has no optional vertex gate");
            }
            if self.deformable_gpu.mesh(id).is_some()
                || self.tess_state(id).is_some()
                || mesh.skin_buffer.is_some()
            {
                return Some("GPU-driven/deformed mesh");
            }
            if !fixed_index_range(
                d.first_index,
                d.index_count,
                d.count,
                mesh.index_count,
                mesh.index_buffer.size(),
                mesh.bounded_vertex_bytes,
                mesh.vertex_buffer.size(),
            ) {
                return Some("unverified fixed index/vertex fetch bounds");
            }
            total += u64::from(d.index_count);
            if !within_geometry_budget(total, buffer.layers) {
                return Some("bounded vertex work cap");
            }
        }
        None
    }

    pub(crate) fn prepare_hybrid(
        &mut self,
        device: &Device,
        queue: &Queue,
        mode: TransparencyMode,
        visible: bool,
        wanted: bool,
        keys: &DrawKeys,
    ) {
        self.hybrid.requested = mode;
        self.hybrid.visible = visible;
        if !wanted {
            self.hybrid.skip(None);
            self.rt.hybrid_snapshot = None;
            return;
        }
        if self.rt.transparency_color_tex.sample_count() != 1
            || self.rt.scene_color_tex.sample_count() != 1
        {
            self.rt.hybrid_snapshot = None;
            self.hybrid
                .skip(Some("per-sample MSAA refraction storage unavailable"));
            return;
        }
        if !device.features().contains(Features::PRIMITIVE_INDEX) {
            self.rt.hybrid_snapshot = None;
            self.hybrid.skip(Some(
                "primitive IDs or writable fragment storage unavailable",
            ));
            return;
        }
        // Never reinterpret raw WGSL or substitute a different material.
        let supported = self.glass_graph_draws.iter().all(|gd| {
            if gd.pbr_cull().is_some() {
                self.hybrid_default.is_some()
            } else {
                self.surface_variants
                    .get(gd.variant)
                    .is_some_and(|v| v.error.is_none() && v.hybrid.is_some())
            }
        });
        if self
            .glass_graph_draws
            .iter()
            .any(|d| d.lod == 0 && self.tess_state(crate::mesh::MeshId(d.mesh)).is_some())
        {
            self.rt.hybrid_snapshot = None;
            self.hybrid.skip(Some(
                "GPU tessellated primitive range is not bounded by the base draw",
            ));
            return;
        }
        if !supported {
            self.rt.hybrid_snapshot = None;
            self.hybrid
                .skip(Some("material has no compatible capture/replay pipeline"));
            return;
        }
        let (bases, smallest) = match primitive_bases(&self.glass_graph_draws, keys) {
            Ok(bases) => bases,
            Err(why) => {
                self.rt.hybrid_snapshot = None;
                self.hybrid.skip(Some(why));
                return;
            }
        };
        let size = self.rt.size;
        let capacity = bases.len().max(1).next_power_of_two();
        let required = if self.hybrid.compact_ids {
            smallest
        } else {
            IdWidth::Word
        };
        let reusable = self
            .hybrid
            .buffer
            .as_ref()
            .filter(|b| b.size == size && b.draw_capacity >= capacity)
            .map(|b| b.ids);
        let ids = self.hybrid.width_hysteresis.choose(reusable, required);
        let key = (size, capacity, self.hybrid.budget, ids);
        if self.hybrid.failed == Some(key) {
            return;
        }
        if self
            .hybrid
            .buffer
            .as_ref()
            .is_none_or(|b| b.size != size || b.draw_capacity < capacity || b.ids != ids)
        {
            // Release old storage before requesting memory for a different viewport.
            self.hybrid.buffer = None;
            self.hybrid.active = false;
            // No simultaneous K4 + K8 allocation from this attempt: each construction
            // checks byte/binding limits and native allocation scopes before publishing.
            let allocate = |layers| {
                HybridKBuffer::with_ids(device, size, capacity, self.hybrid.budget, layers, ids)
            };
            let chosen = match allocate(MAX_K) {
                Ok(buffer) => {
                    self.hybrid.capacity_reason = None;
                    Ok(buffer)
                }
                Err(upper) => match allocate(K) {
                    Ok(buffer) => {
                        self.hybrid.capacity_reason =
                            Some(format!("K{MAX_K} unavailable: {upper}"));
                        Ok(buffer)
                    }
                    Err(lower) => Err(format!("K{MAX_K}: {upper}; K{K}: {lower}")),
                },
            };
            match chosen {
                Ok(buffer) => self.hybrid.buffer = Some(buffer),
                Err(why) => {
                    self.rt.hybrid_snapshot = None;
                    self.hybrid.skip(Some(&why));
                    self.hybrid.failed = Some(key);
                    return;
                }
            }
        }
        let draws = self
            .glass_graph_draws
            .iter()
            .zip(bases)
            .map(|(d, primitive_base)| HybridDraw {
                primitive_base,
                first_index: d.first_index,
                index_count: d.index_count,
                instance_count: d.count,
                source_args_offset: self.camera_graph_indirect_offset(d, false),
            })
            .collect::<Vec<_>>();
        let buffer = self
            .hybrid
            .buffer
            .as_ref()
            .expect("verified hybrid allocation");
        if let Err(err) = buffer.upload(queue, &draws) {
            self.rt.hybrid_snapshot = None;
            self.hybrid.skip(Some(&err.to_string()));
            self.hybrid.failed = Some(key);
            return;
        }
        let guard = self.direct_geometry_guard(buffer);
        self.hybrid.direct_geometry = guard.is_none();
        self.hybrid.geometry_guard = guard;
        self.hybrid.draws = draws;
        self.hybrid.active = true;
        self.hybrid.failed = None;
        self.hybrid.reason = None;
        if self
            .rt
            .hybrid_snapshot
            .as_ref()
            .is_none_or(|copy| copy.commands != buffer.indirect)
        {
            // Release old command/mip aliases even when the new allocation fails.
            self.rt.hybrid_snapshot = None;
            let internal = device.push_error_scope(ErrorFilter::Internal);
            let oom = device.push_error_scope(ErrorFilter::OutOfMemory);
            let validation = device.push_error_scope(ErrorFilter::Validation);
            let snapshot = SnapshotCopy::new(
                device,
                &self.rt.transparency_color,
                &self.rt.scene_color_mips,
                &self.linear_sampler,
                &buffer.indirect,
            );
            let validation = super::hybrid_kbuffer::error_in(validation);
            let oom = super::hybrid_kbuffer::error_in(oom);
            let internal = super::hybrid_kbuffer::error_in(internal);
            let failure = |result: Result<Option<String>, super::hybrid_kbuffer::HybridError>| {
                result.unwrap_or_else(|e| Some(e.to_string()))
            };
            if let Some(reason) = failure(oom).or(failure(validation)).or(failure(internal)) {
                self.hybrid.skip(Some(&reason));
                self.hybrid.failed = Some(key);
                return;
            }
            self.rt.hybrid_snapshot = Some(snapshot);
        }
    }

    pub(crate) fn hybrid_status(&self, mode: TransparencyMode) -> String {
        let f = &self.hybrid;
        let (actual, bytes, counts) = if f.active {
            let b = f.buffer.as_ref().unwrap();
            let stats = b.last_stats();
            let path = match &stats {
                Some(s) if s.overflow => "Sorted (K overflow)",
                Some(_) => "Hybrid",
                None => "GPU decision pending",
            };
            (
                path,
                b.resident_bytes,
                stats
                    .map(|s| {
                        format!(
                            "sample_frame={} max={} overflow_pixels={}",
                            s.frame, s.max_count, s.overflow_pixels
                        )
                    })
                    .unwrap_or_default(),
            )
        } else {
            (
                if !f.visible {
                    "none"
                } else if self.frame_transparency_oit {
                    "Weighted OIT"
                } else {
                    "Sorted"
                },
                0,
                String::new(),
            )
        };
        let layers = f.buffer.as_ref().map_or(0, |b| b.layers);
        let geometry = if !f.active {
            "none"
        } else if f.direct_geometry {
            "direct_gated"
        } else {
            "indexed_indirect"
        };
        format!(
            "requested={} effective={} K={} allocated_bytes={} id_bits={} rank_geometry={} overflow_geometry={} draws={} indices={} {} {} {}",
            mode.label(),
            actual,
            layers,
            bytes,
            f.buffer.as_ref().map_or(0, |b| b.ids.bits()),
            geometry,
            if f.active {
                "legacy_indexed_indirect"
            } else {
                "none"
            },
            f.draws.len(),
            f.draws
                .iter()
                .map(|d| u64::from(d.index_count))
                .sum::<u64>(),
            f.geometry_guard.unwrap_or(""),
            counts,
            f.reason
                .as_deref()
                .or(f.capacity_reason.as_deref())
                .unwrap_or("")
        )
    }
}

/// A direct triangle whose vertex gate rejects *all* fragments when this GPU bank
/// is inactive. Does not allocate a per-draw indirect validation/staging pass.
pub(crate) struct SnapshotCopy {
    pub copy_pipeline: RenderPipeline,
    pub mip_pipeline: RenderPipeline,
    pub copy_group: BindGroup,
    pub mip_groups: Vec<BindGroup>,
    commands: Buffer,
}
impl SnapshotCopy {
    fn new(
        device: &Device,
        source: &TextureView,
        mip_views: &[TextureView],
        linear: &Sampler,
        commands: &Buffer,
    ) -> Self {
        use super::hybrid_kbuffer::GATE_BYTES;
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("hybrid gated fullscreen"),
            source: ShaderSource::Wgsl(
                include_str!("../../../../shaders/hybrid_snapshot.wgsl").into(),
            ),
        });
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("hybrid fullscreen gate only"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::VERTEX,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(GATE_BYTES),
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("hybrid fullscreen gate"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipe = |entry: &'static str| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: VertexState {
                    module: &module,
                    entry_point: Some("vs_gate"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    targets: &[Some(ColorTargetState {
                        format: crate::passes::gbuffer::light_buffer_format(),
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let group = |v: &TextureView| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("hybrid fullscreen source + GPU gate"),
                layout: &layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(v),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Sampler(linear),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Buffer(BufferBinding {
                            buffer: commands,
                            offset: 0,
                            size: BufferSize::new(GATE_BYTES),
                        }),
                    },
                ],
            })
        };
        Self {
            copy_pipeline: pipe("fs_copy"),
            mip_pipeline: pipe("fs_mip"),
            copy_group: group(source),
            mip_groups: mip_views
                .iter()
                .take(mip_views.len().saturating_sub(1))
                .map(group)
                .collect(),
            commands: commands.clone(),
        }
    }
}

#[cfg(test)]
#[path = "hybrid_snapshot_tests.rs"]
mod snapshot_gate_tests;

#[cfg(test)]
mod primitive_key_tests {
    use super::*;

    fn draw(slot: u32, lod: u8, triangles: u32) -> GraphDraw {
        GraphDraw {
            depth_faded: false,
            probe_base: false,
            variant: 0,
            mesh: 7,
            byte_offset: slot,
            params_offset: 0,
            count: 1,
            first_index: 0,
            index_count: 3 * triangles,
            lod,
            depth: 0.0,
            glass_depth: true,
        }
    }

    fn same_object_and_section(draws: &[GraphDraw]) -> DrawKeys {
        draws
            .iter()
            .map(|d| (d.byte_offset, (0i16, 345u64, d.mesh, 2u32)))
            .collect()
    }

    #[test]
    fn gpu_lod_siblings_have_nonoverlapping_primitive_ranges_in_any_draw_order() {
        // GPU LOD culling registers all slots; only the selected LOD has instances.
        let mut draws = [draw(1024, 1, 2), draw(2048, 2, 1), draw(3072, 0, 3)];
        let keys = same_object_and_section(&draws);
        assert_eq!(primitive_bases(&draws, &keys).unwrap().0, [3, 5, 0]);
        draws.reverse();
        assert_eq!(primitive_bases(&draws, &keys).unwrap().0, [0, 5, 3]);
    }

    #[test]
    fn instanced_transparent_batch_without_stable_per_instance_identity_uses_sorted() {
        let mut d = draw(1024, 0, 1);
        d.count = 2;
        assert!(primitive_bases(&[d], &same_object_and_section(&[d])).is_err());
    }

    #[test]
    fn fluctuating_primitive_range_does_not_churn_large_gpu_storage() {
        let mut policy = IdWidthHysteresis::default();
        for (lo, hi) in [
            (IdWidth::Byte, IdWidth::Half),
            (IdWidth::Half, IdWidth::Word),
        ] {
            assert_eq!(policy.choose(Some(lo), hi), hi, "promote before gather");
            for _ in 0..300 {
                assert_eq!(policy.choose(Some(hi), lo), hi);
                assert_eq!(policy.choose(Some(hi), hi), hi);
            }
            for _ in 1..WIDTH_RECLAIM_FRAMES {
                assert_eq!(policy.choose(Some(hi), lo), hi);
            }
            assert_eq!(
                policy.choose(Some(hi), lo),
                lo,
                "reclaim stable smaller width"
            );
            assert_eq!(
                policy.choose(None, lo),
                lo,
                "new extent/budget uses smallest extent immediately"
            );
        }
    }

    #[test]
    fn primitive_ranges_limit_compact_width_including_inactive_gpu_lods() {
        for (total, width) in [
            (256, IdWidth::Byte),
            (257, IdWidth::Half),
            (65_536, IdWidth::Half),
            (65_537, IdWidth::Word),
        ] {
            let draws = [draw(0, 0, total - 1), draw(1, 1, 1)];
            let (bases, chosen) =
                primitive_bases(&draws, &same_object_and_section(&draws)).unwrap();
            assert_eq!(bases, [0, total - 1]);
            assert_eq!(chosen, width);
        }
    }

    #[test]
    fn genuinely_duplicate_transparent_object_section_and_lod_still_fall_back() {
        let draws = [draw(1024, 1, 2), draw(2048, 1, 2)];
        assert!(primitive_bases(&draws, &same_object_and_section(&draws)).is_err());
    }
}
