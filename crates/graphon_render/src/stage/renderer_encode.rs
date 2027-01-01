//! Renderer: cull-данные графов, энкод стадий, геттеры таргетов (этап R6: механический вынос из stage.rs без изменения логики).
use super::bucket_membership::{self, DrawBucket, EligibilitySchema, MembershipSchema};
use super::*;
use graphon_runtime_config::Key as RuntimeKey;

/// CPU mirror for the dynamic uniform buffer. Only complete pages referenced
/// this frame can change. A page disappearing from the graph table is explicitly
/// restored to zero; untouched, never-used slots match WebGPU's zero initialization.
#[derive(Default)]
pub(super) struct GraphPageMirror {
    words: Vec<f32>,
    touched: Vec<bool>,
    previous_slots: Vec<usize>,
    current_slots: Vec<usize>,
    changed_slots: Vec<usize>,
    must_republish: bool,
}

impl GraphPageMirror {
    fn begin(&mut self, slots: usize, words_per_page: usize) {
        debug_assert!(self.current_slots.is_empty());
        debug_assert!(self.changed_slots.is_empty());
        assert_ne!(words_per_page, 0);
        // Keep a persistent CPU mirror; grow it only when the GPU reservation grows.
        let words = slots * words_per_page;
        if self.words.len() != words {
            assert!(words >= self.words.len());
            self.words.resize(words, 0.0);
            self.touched.resize(slots, false);
        }
        assert_eq!(self.words.len(), words);
        assert_eq!(self.touched.len(), slots);
    }

    fn write(&mut self, slot: usize, values: &[f32]) {
        debug_assert_eq!(self.words.len(), self.touched.len() * values.len());
        if !self.touched[slot] {
            self.touched[slot] = true;
            self.current_slots.push(slot);
        }
        let start = slot * values.len();
        let dst = &mut self.words[start..start + values.len()];
        // The generation words of a texture descriptor can be arbitrary f32
        // payloads. Normal float equality loses NaNs and signed zero.
        if f32_bytes(dst) != f32_bytes(values) {
            dst.copy_from_slice(values);
            self.changed_slots.push(slot);
        }
    }

    pub(super) fn invalidate(&mut self) {
        // Queue writes for an aborted frame may or may not have executed.
        // Republish the entire canonical mirror, including zero slots.
        self.must_republish = true;
    }

    fn finish(&mut self, force_full: bool) -> Vec<std::ops::Range<usize>> {
        let words_per_page = self.words.len() / self.touched.len();
        for &slot in &self.previous_slots {
            if !self.touched[slot] {
                let start = slot * words_per_page;
                let dst = &mut self.words[start..start + words_per_page];
                if dst.iter().any(|v| v.to_bits() != 0) {
                    dst.fill(0.0);
                    self.changed_slots.push(slot);
                }
            }
        }
        for &slot in &self.current_slots {
            self.touched[slot] = false;
        }
        self.previous_slots.clear();
        std::mem::swap(&mut self.previous_slots, &mut self.current_slots);

        let republish = std::mem::take(&mut self.must_republish);
        if force_full || republish {
            self.changed_slots.clear();
            return vec![0..self.words.len()];
        }
        self.changed_slots.sort_unstable();
        self.changed_slots.dedup();
        let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
        // Keep the previous dense-upload policy for heavily modified scenes.
        if self.changed_slots.len() * 2 >= self.touched.len() {
            self.changed_slots.clear();
            return vec![0..self.words.len()];
        }
        for slot in self.changed_slots.drain(..) {
            let start = slot * words_per_page;
            if let Some(last) = ranges.last_mut() {
                if last.end == start {
                    last.end += words_per_page;
                    continue;
                }
            }
            ranges.push(start..start + words_per_page);
        }
        if ranges.len() > 64 {
            vec![0..self.words.len()]
        } else {
            ranges
        }
    }
}

#[cfg(test)]
mod graph_dirty_page_tests {
    use super::GraphPageMirror;

    #[test]
    fn unchanged_pages_with_nan_payloads_are_not_uploaded() {
        let mut mirror = GraphPageMirror::default();
        let page = [f32::from_bits(0x7fc0_0001); 16];
        mirror.begin(16, 16);
        mirror.write(7, &page);
        assert_eq!(mirror.finish(false), [112..128]);
        mirror.begin(16, 16);
        mirror.write(7, &page);
        assert!(mirror.finish(false).is_empty());
    }

    #[test]
    fn changed_pages_are_coalesced_and_zeroed_slots_are_uploaded() {
        let mut mirror = GraphPageMirror::default();
        mirror.begin(16, 16);
        mirror.write(10, &[3.0; 16]);
        mirror.write(1, &[2.0; 16]);
        mirror.write(0, &[1.0; 16]);
        assert_eq!(mirror.finish(false), [0..32, 160..176]);

        mirror.begin(16, 16);
        mirror.write(10, &[3.0; 16]);
        assert_eq!(mirror.finish(false), [0..32]);
        assert_eq!(&mirror.words[..32], &[0.0; 32]);
        mirror.begin(16, 16);
        assert_eq!(mirror.finish(false), [160..176]);
        mirror.begin(16, 16);
        assert!(mirror.finish(false).is_empty());
        mirror.begin(16, 16);
        mirror.write(1, &[2.0; 16]);
        assert_eq!(mirror.finish(false), [16..32]);
    }

    #[test]
    fn bitwise_float_changes_are_detected() {
        let mut mirror = GraphPageMirror::default();
        let mut page = [0.0; 16];
        page[2] = -0.0;
        mirror.begin(16, 16);
        mirror.write(1, &page);
        assert_eq!(mirror.finish(false), [16..32]);
        assert_eq!(mirror.words[18].to_bits(), (-0.0f32).to_bits());
        mirror.begin(16, 16);
        page[2] = f32::from_bits(0x7fc0_0001);
        mirror.write(1, &page);
        page[2] = f32::from_bits(0x7fc0_0002);
        mirror.write(1, &page);
        assert_eq!(mirror.finish(false), [16..32]);
        assert_eq!(mirror.words[18].to_bits(), 0x7fc0_0002);
        mirror.begin(16, 16);
        mirror.write(1, &page);
        assert!(mirror.finish(false).is_empty());
    }

    #[test]
    fn published_ranges_reconstruct_dense_last_writer_wins_reference() {
        const SLOTS: usize = 97;
        const WORDS: usize = 8;
        let mut mirror = GraphPageMirror::default();
        let mut gpu = vec![0.0; SLOTS * WORDS];
        for frame in 0..65 {
            mirror.begin(SLOTS, WORDS);
            let mut reference = vec![0.0; SLOTS * WORDS];
            // Exercise a mix of sparse, highly changed, duplicate, and empty
            // frames. NaN payloads must be preserved through every upload.
            let count = [0, 1, 7, 47, 96][frame % 5];
            for i in 0..count {
                let slot = (frame * 31 + i * 19) % SLOTS;
                let mut values = [frame as f32; WORDS];
                values[2] = f32::from_bits(0x7fc0_0000 + i as u32);
                if i % 3 == 0 {
                    mirror.write(slot, &[0.0; WORDS]);
                }
                mirror.write(slot, &values);
                reference[slot * WORDS..(slot + 1) * WORDS].copy_from_slice(&values);
            }
            if frame % 17 == 0 {
                // Unknown partial submission before a retry.
                gpu.fill(-0.0);
                mirror.invalidate();
            }
            for range in mirror.finish(frame % 11 == 0) {
                gpu[range.clone()].copy_from_slice(&mirror.words[range]);
            }
            assert_eq!(super::f32_bytes(&gpu), super::f32_bytes(&reference));
        }
    }

    #[test]
    fn forced_upload_and_abort_republish_even_when_empty() {
        let mut mirror = GraphPageMirror::default();
        mirror.begin(16, 16);
        assert!(mirror.finish(false).is_empty());
        mirror.begin(16, 16);
        assert_eq!(mirror.finish(true), [0..256]);
        mirror.begin(16, 16);
        mirror.write(15, &[2.0; 16]);
        assert_eq!(mirror.finish(false), [240..256]);
        mirror.invalidate();
        mirror.begin(16, 16);
        assert_eq!(mirror.finish(false), [0..256]);
        assert!(mirror.words.iter().all(|v| v.to_bits() == 0));
        mirror.begin(16, 16);
        assert!(mirror.finish(false).is_empty());
    }
}

type MaterialPassInstance = (usize, u32, u32, u64, u8, u32, f32);

/// Conservative sphere covering all SG instances in a draw group. A graph
/// with unknown vertex displacement must remain visible to every shadow
/// volume; dropping it would cause missing offscreen shadows.
fn shadow_graph_bounds(
    indices: &[u32],
    instances: &[InstanceSnapshot],
    bounds: &[[f32; 4]],
    safe_graphs: &std::collections::HashSet<(u64, u64)>,
) -> Option<(Vec3, f32)> {
    if indices.is_empty() {
        return None;
    }
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    for &index in indices {
        let i = index as usize;
        let instance = instances.get(i)?;
        // Graphs with VertexOutput or raw WGSL cannot be bounded by the
        // base mesh sphere without a proven current-frame displacement bound.
        if instance.material.shader != 0
            && !safe_graphs.contains(&(instance.material.shader, instance.material.sg_statics_key))
        {
            return None;
        }
        let b = bounds.get(i)?;
        let center = Vec3::new(b[0], b[1], b[2]);
        let radius = b[3];
        if !center.is_finite() || !radius.is_finite() || radius < 0.0 {
            return None;
        }
        let r = Vec3::splat(radius);
        lo = lo.min(center - r);
        hi = hi.max(center + r);
    }
    let center = (lo + hi) * 0.5;
    let radius = (hi - lo).length() * 0.5 * 1.001 + 0.001;
    center.is_finite().then_some((center, radius))
}

fn shadow_graph_volume_mask(
    bounds: Option<(Vec3, f32)>,
    frustums: &[crate::passes::cull::Frustum],
) -> u64 {
    let full = (1u64 << frustums.len()) - 1;
    let Some((center, radius)) = bounds else {
        return full; // uncertain geometry must fail open
    };
    frustums
        .iter()
        .enumerate()
        .fold(0u64, |mask, (i, frustum)| {
            mask | (u64::from(frustum.contains_sphere(center, radius)) << i)
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CullSlotGeometry {
    Tessellated,
    Baked(usize),
}

fn cull_slot_geometry(
    slot: usize,
    asset_lods: usize,
    tessellated: bool,
) -> Option<CullSlotGeometry> {
    let draw_lod_count = asset_lods.min(resources::CULL_LOD_MAX as usize);
    if slot >= draw_lod_count {
        None
    } else if tessellated && slot == 0 {
        Some(CullSlotGeometry::Tessellated)
    } else {
        Some(CullSlotGeometry::Baked(
            slot.saturating_sub(usize::from(tessellated)),
        ))
    }
}

fn sort_material_pass_instances<F>(items: &mut [MaterialPassInstance], order_dependent: F)
where
    F: Fn(usize) -> bool,
{
    items.sort_by(|a, b| {
        a.0.cmp(&b.0).then_with(|| {
            if order_dependent(a.0) {
                b.6.partial_cmp(&a.6)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.5.cmp(&b.5))
            } else {
                (a.1, a.2, a.3, a.4, a.5).cmp(&(b.1, b.2, b.3, b.4, b.5))
            }
        })
    });
}

/// Replace variants already have sorted immutable members; keep their GPU
/// source chunk identities. Only blend-ordered variants require a global
/// per-view sort across different materials and geometry.
fn plan_material_geometry(
    buckets: &[DrawBucket],
    order_dependent: impl Fn(usize) -> bool,
    depth: impl Fn(u32) -> f32,
) -> Vec<DrawBucket> {
    let mut variants = std::collections::BTreeMap::<usize, Vec<&DrawBucket>>::new();
    for bucket in buckets {
        variants.entry(bucket.0).or_default().push(bucket);
    }
    let mut result = Vec::with_capacity(buckets.len());
    for (variant, mut buckets) in variants {
        if !order_dependent(variant) {
            buckets.sort_by_key(|bucket| (bucket.1, bucket.2, bucket.3, bucket.4));
            result.extend(buckets.into_iter().map(|bucket| bucket.clone()));
            continue;
        }
        let mut ordered: Vec<MaterialPassInstance> = buckets
            .into_iter()
            .flat_map(|bucket| {
                let measure = &depth;
                bucket.5.iter().copied().map(move |instance| {
                    (
                        bucket.0,
                        bucket.1,
                        bucket.2,
                        bucket.3,
                        bucket.4,
                        instance,
                        measure(instance),
                    )
                })
            })
            .collect();
        sort_material_pass_instances(&mut ordered, |_| true);
        let key = |instance: &MaterialPassInstance| {
            (instance.0, instance.1, instance.2, instance.3, instance.4)
        };
        for run in ordered.chunk_by(|lhs, rhs| key(lhs) == key(rhs)) {
            let (variant, mesh, section, params, lod) = key(&run[0]);
            let ids = std::sync::Arc::new(run.iter().map(|item| item.5).collect());
            result.push((variant, mesh, section, params, lod, ids));
        }
    }
    result
}

/// Срез рендерера для одного диапазона стадий (этап 4). Все поля `Sync`:
/// параллельный энкод делит его между scoped-воркерами. Мутации ресурсов
/// кадра запрещены — пассы копят их в [`RangeSideEffects`].
pub(crate) struct RangeEncoder<'a> {
    stages: &'a [Stage],
    post_plan: &'a crate::post_chain::PostFramePlan,
    resources: &'a FrameResources,
    frame_index: u64,
    shadow_point_faces: usize,
    shadow_cascade_count: usize,
    /// Query-set и атомарный курсор пар кадра (None — тайминги выключены).
    gpu_timer: Option<crate::gpu_timer::GpuTimerFrame<'a>>,
    contact_async: bool,
    dither_async: bool,
    compute_timestamps: bool,
}

#[derive(Default)]
struct RangeTiming {
    create_ms: f32,
    record_ms: f32,
    finish_ms: f32,
}

impl EncodeBreakdown {
    fn record_encoder_range(&mut self, index: usize, timing: RangeTiming) {
        self.encoder_create_ms += timing.create_ms;
        self.stage_loop_ms += timing.record_ms;
        self.encoder_finish_ms += timing.finish_ms;
        self.encoder_finish_max_ms = self.encoder_finish_max_ms.max(timing.finish_ms);
        if let Some(slot) = self.encoder_range_finish_ms.get_mut(index) {
            *slot = timing.finish_ms;
        }
    }
}

impl RangeEncoder<'_> {
    /// Кодирование одного непрерывного диапазона стадий в энкодер.
    ///
    /// `plan.skips` уже содержит CPU-гейты (debug-режимы, GRAPHON_SG_SKIP),
    /// посчитанные один раз в [`EncodePlan`]. Возвращает отчёт диапазона
    /// (стадии индексируются абсолютно — слияние по индексу стадии) и
    /// накопленные сайд-эффекты.
    #[allow(clippy::too_many_arguments)]
    fn encode_stage_range(
        &self,
        plan: &EncodePlan,
        range: std::ops::Range<usize>,
        encoder: &mut CommandEncoder,
        queue: &wgpu::Queue,
        snapshot: &RenderSnapshot,
        target: &TextureView,
        internal_size: (u32, u32),
        render_scale: f32,
        scene_changed: bool,
    ) -> (crate::render_graph::FrameReport, RangeSideEffects) {
        let mut ctx = FrameContext {
            encoder,
            resources: self.resources,
            post_plan: self.post_plan,
            side_effects: RangeSideEffects::default(),
            snapshot,
            queue,
            target,
            target_size: internal_size,
            render_scale,
            frame_index: self.frame_index,
            shadow_point_faces: self.shadow_point_faces,
            shadow_cascade_count: self.shadow_cascade_count,
            scene_changed,
            report: crate::render_graph::FrameReport::new(
                self.frame_index,
                render_scale,
                self.stages.len(),
            ),
            gpu_timer: self.gpu_timer,
        };

        let prepare_dither =
            self.dither_async && self.stages.get(range.end).is_some_and(|s| s.name == "taa");
        let finish_dither =
            self.dither_async && range.start > 0 && self.stages[range.start - 1].name == "taa";
        let last = range.end;
        if finish_dither {
            ctx.report.begin_execution_stage(range.start - 1, self.stages[range.start - 1].name, snapshot.capture_frame_execution);
            let started = Instant::now();
            let resources = ctx.resources;
            let output = resources.taa_out_view((ctx.frame_index % 2) as u32);
            resources
                .rt
                .dither_camera
                .as_ref()
                .expect("native dither camera")
                .finish_native(&mut ctx, output);
            crate::passes::taa::copy_history(&mut ctx);
            ctx.report
                .end_stage(started.elapsed().as_secs_f32() * 1000.0);
        }
        for slot in range {
            let stage_idx = self.post_plan.slots.stage(slot);
            let stage = &self.stages[stage_idx];
            ctx.report.begin_execution_stage(stage_idx, stage.name, snapshot.capture_frame_execution);
            if slot == 0 && self.resources.oit_hdr_mips.repair {
                // Both previous mip-zero bases survive until this point.
                // Repair before *any* new-frame writer or GlassDepth reader.
                let scene = (!ctx.resources.scene_color_mip_groups().is_empty())
                    .then(|| ctx.gpu_stamp("previous scene color mips"))
                    .flatten();
                let gi = (!ctx.resources.gi_applied_mip_groups().is_empty())
                    .then(|| ctx.gpu_stamp("previous gi applied mips"))
                    .flatten();
                crate::passes::forward::build_hdr_mips(ctx.encoder, ctx.resources, [scene, gi]);
            }
            if let Some(reason) = plan.skips.get(stage_idx).copied().flatten() {
                ctx.report.note_skip(reason);
                continue;
            }
            let started = Instant::now();
            if self.contact_async && stage.name == "shadow_taa" {
                crate::passes::shadow_taa::run_csm(&mut ctx);
            } else {
                if self.contact_async && stage.name == "deferred_light" {
                    // Join on the shared per-ray visibility before filtering.
                    // Keep CSM and other independent mid passes off this CB.
                    crate::resources::ContactShadows::resolve_after_async(
                        &mut ctx,
                        self.resources.contact_shadows.vgsf_async_ready(),
                    );
                    crate::resources::ContactShadows::combine(&mut ctx);
                }
                (stage.run)(&mut ctx);
                if self.contact_async && stage.name == "depth_pyramid" {
                    crate::resources::ContactShadows::trace_screen(&mut ctx);
                }
            }
            let stage_ms = started.elapsed().as_secs_f32() * 1000.0;
            ctx.report.end_stage(stage_ms);
            if self.frame_index < LOG_FIRST_FRAMES {
                log::info!(
                    "frame {}: stage {} — {:.3} ms",
                    self.frame_index,
                    stage.name,
                    stage_ms
                );
            }
        }

        if prepare_dither {
            ctx.report.begin_execution_stage(last, self.stages[last].name, snapshot.capture_frame_execution);
            let started = Instant::now();
            crate::passes::post::run_before_taa(&mut ctx);
            self.resources
                .rt
                .dither_camera
                .as_ref()
                .expect("native dither camera")
                .prepare_native(&mut ctx);
            ctx.report
                .end_stage(started.elapsed().as_secs_f32() * 1000.0);
        }

        // Отчёт и сайд-эффекты — владельцу диапазона: отчёты сливаются по
        // индексу стадии, эффекты применяются после join в каноническом
        // порядке диапазонов.
        let report = std::mem::take(&mut ctx.report);
        let side_effects = std::mem::take(&mut ctx.side_effects);
        (report, side_effects)
    }

    /// Один диапазон стадий → готовый [`CommandBuffer`], отчёт и эффекты.
    /// Без хвоста GPU-таймера: resolve читает финальный курсор пар, поэтому
    /// кодируется в последнем буфере кадра (последовательный путь) либо
    /// отдельным tail-буфером (параллельный).
    #[allow(clippy::too_many_arguments)]
    fn encode_range_into_buffer(
        &self,
        plan: &EncodePlan,
        range: std::ops::Range<usize>,
        device: &Device,
        queue: &wgpu::Queue,
        snapshot: &RenderSnapshot,
        target: &TextureView,
        internal_size: (u32, u32),
        render_scale: f32,
        scene_changed: bool,
        label: &str,
    ) -> (EncodedRange, RangeTiming) {
        let start = Instant::now();
        let mut encoder =
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) });
        let create_ms = start.elapsed().as_secs_f32() * 1000.0;
        let start = Instant::now();
        let (report, effects) = self.encode_stage_range(
            plan,
            range,
            &mut encoder,
            queue,
            snapshot,
            target,
            internal_size,
            render_scale,
            scene_changed,
        );
        let record_ms = start.elapsed().as_secs_f32() * 1000.0;
        let start = Instant::now();
        let cb = encoder.finish();
        (
            EncodedRange::Graphics(cb, report, effects),
            RangeTiming {
                create_ms,
                record_ms,
                finish_ms: start.elapsed().as_secs_f32() * 1000.0,
            },
        )
    }

    /// Native async compute: один compute-сегмент (`ssao`) кодируется в
    /// `ComputeCommandEncoder`. Пасс тот же, что в sync-пути
    /// ([`crate::passes::sg_compute::run`]), поэтому GTAO/фиксированный стек SG
    /// не дублируются. Query-set graphics-очереди сюда не ставится (v1):
    /// GPU-мс доступны на поддерживаемой физической compute-очереди;
    /// на остальных устройствах остаются CPU-замеры стадий.
    #[allow(clippy::too_many_arguments)]
    fn encode_compute_range(
        &self,
        plan: &EncodePlan,
        range: std::ops::Range<usize>,
        compute: &wgpu::ComputeQueue,
        queue: &wgpu::Queue,
        snapshot: &RenderSnapshot,
        target: &TextureView,
        internal_size: (u32, u32),
        render_scale: f32,
        scene_changed: bool,
        label: &str,
    ) -> (EncodedRange, RangeTiming) {
        let start = Instant::now();
        let mut encoder =
            compute.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) });
        let create_ms = start.elapsed().as_secs_f32() * 1000.0;
        let start = Instant::now();
        // Тот же RESOURCE-layout, что выставлен в конце D0: read-read с D1
        // безопасен только при совпадающих состояниях.
        if !self.dither_async {
            stabilize_shared_read_layouts(&mut encoder, &self.resources.rt);
        }
        let mut ctx = FrameContext::<wgpu::ComputeCommandEncoder> {
            encoder: &mut encoder,
            resources: self.resources,
            post_plan: self.post_plan,
            side_effects: RangeSideEffects::default(),
            snapshot,
            queue,
            target,
            target_size: internal_size,
            render_scale,
            frame_index: self.frame_index,
            shadow_point_faces: self.shadow_point_faces,
            shadow_cascade_count: self.shadow_cascade_count,
            scene_changed,
            report: crate::render_graph::FrameReport::new(
                self.frame_index,
                render_scale,
                self.stages.len(),
            ),
            // Disjoint query slots, resolved on D2 after the GPU semaphore join.
            gpu_timer: if self.compute_timestamps {
                self.gpu_timer
            } else {
                None
            },
        };
        for slot in range {
            let stage_idx = self.post_plan.slots.stage(slot);
            let stage = &self.stages[stage_idx];
            ctx.report.begin_execution_stage(stage_idx, stage.name, snapshot.capture_frame_execution);
            if self.dither_async {
                debug_assert_eq!(stage.name, "taa");
                let started = Instant::now();
                self.resources
                    .rt
                    .dither_camera
                    .as_ref()
                    .expect("native dither camera")
                    .run_native(&mut ctx);
                ctx.report
                    .end_stage(started.elapsed().as_secs_f32() * 1000.0);
                continue;
            }
            let skip = plan.skips.get(stage_idx).copied().flatten();
            if let Some(reason) = skip {
                if !self.contact_async {
                    ctx.report.note_skip(reason);
                    continue;
                }
            }
            debug_assert_eq!(
                stage.name, "ssao",
                "compute-сегмент канона — только ssao, иначе нужен отдельный путь"
            );
            let started = Instant::now();
            if skip.is_none() {
                crate::passes::sg_compute::run(&mut ctx);
            }
            if self.contact_async {
                crate::resources::ContactShadows::trace_rt(&mut ctx);
                if self.resources.contact_shadows.vgsf_async_ready() {
                    crate::resources::ContactShadows::filter_async(&mut ctx);
                }
                log::trace!("contact RT recorded on native compute queue");
            }
            let stage_ms = started.elapsed().as_secs_f32() * 1000.0;
            ctx.report.end_stage(stage_ms);
            if self.frame_index < LOG_FIRST_FRAMES {
                log::info!(
                    "frame {}: stage {} (compute queue) — {:.3} ms",
                    self.frame_index,
                    stage.name,
                    stage_ms
                );
            }
        }
        let report = std::mem::take(&mut ctx.report);
        let effects = std::mem::take(&mut ctx.side_effects);
        let record_ms = start.elapsed().as_secs_f32() * 1000.0;
        let start = Instant::now();
        let cb = encoder.finish();
        (
            EncodedRange::Compute(cb, report, effects),
            RangeTiming {
                create_ms,
                record_ms,
                finish_ms: start.elapsed().as_secs_f32() * 1000.0,
            },
        )
    }
}

/// Один закодированный диапазон: graphics CB (sync/one-queue путь) или
/// compute CB native async пути. Вариант хранит отчёт/эффекты в общем
/// каноническом порядке диапазонов.
enum EncodedRange {
    Graphics(
        CommandBuffer,
        crate::render_graph::FrameReport,
        RangeSideEffects,
    ),
    Compute(
        wgpu::ComputeCommandBuffer,
        crate::render_graph::FrameReport,
        RangeSideEffects,
    ),
}

impl EncodedRange {
    fn report(&self) -> &crate::render_graph::FrameReport {
        match self {
            EncodedRange::Graphics(_, report, _) | EncodedRange::Compute(_, report, _) => report,
        }
    }

    fn effects(&self) -> &RangeSideEffects {
        match self {
            EncodedRange::Graphics(_, _, effects) | EncodedRange::Compute(_, _, effects) => effects,
        }
    }
}

/// Результат энкода кадра: graphics CB в каноническом порядке и (только native
/// async путь) отдельный compute CB сегмента ssao.
pub(crate) struct EncodedFrame {
    pub graphics: Vec<CommandBuffer>,
    pub compute: Option<wgpu::ComputeCommandBuffer>,
}

/// Ключи пассов кадра по номеру пары: суммы диапазонных отчётов в
/// каноническом порядке. Хранятся вместе с resolve — следующий кадр
/// подберёт мс по логическому пассу.
fn frame_pass_keys(
    encoded: &[EncodedRange],
    ranges: &[std::ops::Range<usize>],
    mut pairs: crate::render_graph::PassPairKeys,
) -> Vec<crate::render_graph::PassKey> {
    for (encoded, range) in encoded.iter().zip(ranges.iter()) {
        debug_assert!(!range.is_empty());
        pairs.extend(encoded.report().pair_keys());
    }
    crate::render_graph::keys_by_pair(pairs)
}

/// Явный стабильный read-only layout общих shared-входов compute-стека.
///
/// Native async compute: C0 и D1 читают depth_merged/gbuffer1/depth_pyramid/
/// depth одновременно после D0. Оба энкодера обязаны перевести их в ОДИН
/// layout (`RESOURCE`), иначе трекер мог бы выбрать GENERAL на одной очереди и
/// SHADER_READ_ONLY на другой — невалидный read-read race. Вызывается в конце
/// D0 (graphics prefix) и в начале C0.
/// One-time graphics clear shared-таргетов native async compute.
///
/// Такие RENDER_ATTACHMENT-таргеты (gbuffer1/depth/depth_merged и storage-AO)
/// при создании имеют clear-mode `RenderPass`: compute-очередь не может их
/// инициализировать. Clear обязан уйти на graphics-очередь ДО энкода compute
/// CB, иначе CB запишет init-action и compute-submit будет отклонён.
pub(crate) fn init_shared_targets(
    device: &Device,
    queue: &Queue,
    rt: Option<&crate::resources::RenderTargets>,
    solar: Option<&TextureView>,
) {
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("graphon async shared init"),
    });
    if let Some(view) = solar {
        let _ = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("initialize cloud solar transmission"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            ..Default::default()
        });
    }
    if let Some(rt) = rt {
        encode_async_target_clears(device, &mut encoder, rt);
    }
    queue.submit([encoder.finish()]);
}

fn encode_async_target_clears(
    device: &Device,
    encoder: &mut wgpu::CommandEncoder,
    rt: &crate::resources::RenderTargets,
) {
    for view in [
        &rt.gbuffer1,
        &rt.velocity,
        &rt.mask,
        &rt.ssao,
        &rt.ao_raw,
        &rt.ao_hist,
        &rt.sg_chain[0],
        &rt.sg_chain[1],
    ] {
        let _ = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("graphon async shared init color"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }
    for view in [&rt.depth, &rt.depth_merged] {
        let _ = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("graphon async shared init depth"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }
    // Пирамида глубины: R32Float storage-таргет с COPY_DST инициализируется
    // через BufferCopy. Без предварительной инициализации compute CB записал
    // бы init-action и при submit занулил бы уже записанную D0-пирамиду либо
    // был бы отклонён. Заливаем все мипы нулями нулевым буфером (wgpu-буферы
    // zero-initialized), один раз на ресайз.
    let mut zero_size = 4u64;
    for level in 0..rt.depth_pyramid_levels {
        let w = (rt.size.0 >> level).max(1) as u64;
        let h = (rt.size.1 >> level).max(1) as u64;
        let row = (w * 4).div_ceil(256) * 256;
        zero_size = zero_size.max(row * h);
    }
    let zero = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("graphon async shared init zero"),
        size: zero_size,
        usage: wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    for level in 0..rt.depth_pyramid_levels {
        let w = (rt.size.0 >> level).max(1);
        let h = (rt.size.1 >> level).max(1);
        let row = (u64::from(w) * 4).div_ceil(256) * 256;
        encoder.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: &zero,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row as u32),
                    rows_per_image: None,
                },
            },
            wgpu::TexelCopyTextureInfo {
                texture: &rt.depth_pyramid_tex,
                mip_level: level,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
    }
}

fn stabilize_shared_read_layouts<E: ComputeEncoder>(
    encoder: &mut E,
    rt: &crate::resources::RenderTargets,
) {
    let textures = [
        &rt.depth_merged_tex,
        &rt.gbuffer1_tex,
        &rt.depth_pyramid_tex,
        &rt.depth_tex,
        &rt.velocity_tex,
        &rt.mask_tex,
    ];
    encoder.transition_resources(
        std::iter::empty::<wgpu::BufferTransition<&wgpu::Buffer>>(),
        textures.into_iter().map(|texture| wgpu::TextureTransition {
            texture,
            selector: None,
            state: wgpu::TextureUses::RESOURCE,
        }),
    );
}

impl Renderer {
    /// Cull-буфер кадра: заголовок + indirect-аргументы, шейдер-графы
    /// (варианты SG2, бакеты SG8, страницы параметров) и слоты фильтра
    /// vs_shadow.
    pub(crate) fn write_cull_and_graph_data(
        &mut self,
        device: &Device,
        queue: &Queue,
        uploads: &mut FrameUploads,
        snapshot: &RenderSnapshot,
        csm: &[crate::csm::Cascade],
    ) -> Result<(), String> {
        let trace_cull = RuntimeKey::CullProfileDetail.enabled();
        let mut trace_mark = Instant::now();
        let mut trace_parts: Vec<(&'static str, f32)> = Vec::new();
        // Cull-буфер: заголовок (mesh_count) + indirect-аргументы каждый
        // кадр — indexCount статичен, instanceCount = 0 (обнуление счётчиков
        // компакции; cs_zero упразднён). Раскладка динамическая — при росте
        // библиотеки буфер и его группы пересоздаются (ensure_cull_capacity).
        let mesh_count = snapshot.meshes.len();
        self.resources
            .ensure_cull_capacity(device, mesh_count as u64);
        self.resources.set_frame_mesh_count(mesh_count);
        let gpu_scatter_has_graphs = crate::procedural_scatter::attached_scene(snapshot)
            .is_some_and(|scene| {
                scene
                    .variants
                    .iter()
                    .any(|v| v.indices[2] != 0 || v.indices[3] != 0)
            });
        // GPU-generated Shader Graph indices use tile-level camera visibility.
        // The two-phase CPU SG eligibility table has no per-blade entries;
        // never enable it until the GPU SG eligibility/late-list path exists.
        let two_phase = snapshot.occlusion.two_phase
            && snapshot
                .occlusion
                .active(crate::procedural_scatter::total_instance_slots(snapshot))
            && !gpu_scatter_has_graphs
            && !crate::passes::gbuffer::override_mode(snapshot.debug_view.mode());
        self.resources.frame_two_phase = two_phase;
        let mut args = vec![0u32; cull_header_args_words(mesh_count as u64) as usize];
        args[0] = mesh_count as u32;
        // Слово 1 — живое число инстансов: cs_cull охраняется им, а не
        // arrayLength (буфер всегда на полный пул, хвост — протухшие записи).
        args[1] = crate::procedural_scatter::total_instance_slots(snapshot)
            .min(self.resources.instance_capacity as usize) as u32;
        args[2] = self.resources.instance_capacity as u32;
        // Only reserve capacity for actual membership, independent of visibility.
        // Match Object.params2.z, info.z, params6.x and params4.y in WGSL.
        let slots = mesh_count * resources::CULL_LOD_MAX as usize;
        let mut counts = vec![0u32; slots * 3];
        // GPU LOD does not require a valid depth pyramid or two-phase
        // occlusion for canonical PBR-only scenes. Their visibility is entirely
        // consumed by indirect draws; no CPU Shader Graph/section buckets can
        // disagree with the per-instance LOD selected in cs_cull_early.
        // Mixed SG/MaterialPass scenes retain the existing two-phase path.
        let cpu_instance_slots = snapshot
            .instances
            .len()
            .min(self.resources.instance_capacity as usize);
        self.pbr_slot_population.update(
            &snapshot.instances[..cpu_instance_slots],
            mesh_count,
            snapshot.foliage.instance_changes(&snapshot.instances),
        );
        let canonical_pbr_only = !gpu_scatter_has_graphs
            && snapshot.material_pipelines.is_empty()
            && cpu_instance_slots == snapshot.instances.len()
            && self.pbr_slot_population.is_canonical_pbr_only();
        let gpu_lod = (two_phase || canonical_pbr_only)
            && snapshot.lod_enabled
            && !self.resources.planar_frame_sizes.iter().any(Option::is_some)
            && self.resources.probe_capture_slot < 0;
        if gpu_lod {
            // Capacity planning only: GPU chooses the actual LOD. Reserve
            // this mesh/region membership upper bound for every valid LOD so
            // a hysteresis transition can never overflow its target bucket.
            // Dirty-event maintained upper bounds; the GPU selects the actual
            // visible LOD and writes each indirect instanceCount.
            let mut membership = self.pbr_slot_population.counts().to_vec();
            if let Some(scatter) = crate::procedural_scatter::attached_scene(snapshot) {
                for (mesh, region, count) in scatter
                    .render_memberships()
                    .expect("procedural scatter cull memberships must be valid")
                {
                    assert!(
                        (mesh as usize) < mesh_count,
                        "GPU scatter mesh is not in the mesh library"
                    );
                    membership[region as usize * mesh_count + mesh as usize] = membership
                        [region as usize * mesh_count + mesh as usize]
                        .checked_add(count)
                        .expect("GPU scatter cull membership overflow");
                }
            }
            for region in 0..3 {
                for mesh in 0..mesh_count {
                    let members = membership[region * mesh_count + mesh];
                    let lod_count = snapshot
                        .meshes
                        .asset(MeshId(mesh as u32))
                        .lod_count()
                        .min(resources::CULL_LOD_MAX as usize);
                    for lod in 0..lod_count {
                        counts[region * slots + mesh * resources::CULL_LOD_MAX as usize + lod] =
                            members;
                    }
                }
            }
        } else {
            for (i, instance) in snapshot
                .instances
                .iter()
                .take(self.resources.instance_capacity as usize)
                .enumerate()
            {
                if instance.material.shader != 0
                    || (!self.sided_budget.disabled && instance.uses_sided_pbr())
                    || instance.sectioned
                    || !instance.material.base_pass
                {
                    continue;
                }
                let mesh = instance.mesh.0 as usize;
                if mesh >= mesh_count {
                    continue;
                }
                let lod = self
                    .frame_lods
                    .get(i)
                    .map_or(0, |&(lod, _)| lod as usize)
                    .min(resources::CULL_LOD_MAX as usize - 1);
                let region = if instance.transparent {
                    1
                } else if instance.material.forward {
                    2
                } else {
                    0
                };
                counts[region * slots + mesh * resources::CULL_LOD_MAX as usize + lod] += 1;
            }
        }
        if !gpu_lod {
            if let Some(scatter) = crate::procedural_scatter::attached_scene(snapshot) {
                for (mesh, region, count) in scatter
                    .render_memberships()
                    .expect("procedural scatter cull memberships must be valid")
                {
                    assert!(
                        (mesh as usize) < mesh_count,
                        "GPU scatter mesh is not in the mesh library"
                    );
                    let slot =
                        region as usize * slots + mesh as usize * resources::CULL_LOD_MAX as usize;
                    counts[slot] = counts[slot]
                        .checked_add(count)
                        .expect("GPU scatter cull capacity overflow");
                }
            }
        }
        let offsets = resources::cull_compact_ranges(
            mesh_count as u64,
            &counts,
            self.resources.instance_capacity,
        );
        for (slot, (&offset, &capacity)) in offsets.iter().zip(&counts).enumerate() {
            let at = CULL_ARGS_BASE as usize + slot * resources::CULL_ARGS_STRIDE as usize;
            args[at + 5] = offset;
            args[at + 6] = capacity;
        }
        self.resources.frame_cull_offsets = offsets;
        self.resources.frame_cull_counts = counts;
        // Слоты (меш, уровень) (49d): indexCount уровня из геометрии;
        // уровни сверх lod_count — 0 (пассы не диспатчат, кулл не пишет).
        // firstIndex пишем вместе с count: слот рисует диапазон своего
        // уровня в объединённом индексном буфере (зеркалит теневые аргументы
        // ниже; без этого слоты LOD>0 рисовали префикс LOD0).
        // Тесселяция: слот 0 меша с состоянием — тесселированные буферы
        // (first 0, count из состояния); слоты 1.. — запечённые уровни 0..,
        // грубейший уровень меша отбрасывается. Прозрачные аргументы
        // (forward) — базовая геометрия: стекло v1 не теселируется.
        let lod_max = resources::CULL_LOD_MAX as usize;
        for m in 0..mesh_count {
            let asset = snapshot.meshes.asset(MeshId(m as u32));
            let tess = self.resources.tess_state(MeshId(m as u32));
            for l in 0..lod_max {
                let slot = resources::cull_args_slot(m as u64, l as u64) as usize;
                let geometry = cull_slot_geometry(l, asset.lod_count(), tess.is_some());
                let (first, count) = match (geometry, tess) {
                    (Some(CullSlotGeometry::Tessellated), Some(st)) => (
                        0u32,
                        (st.tris * 3 * st.effective_n2).min(u32::MAX as u64) as u32,
                    ),
                    (Some(CullSlotGeometry::Baked(level)), _) => {
                        if level == 0 {
                            self.resources
                                .deformable_gpu
                                .draw_range(MeshId(m as u32), None)
                                .unwrap_or_else(|| {
                                    asset.lod_absolute_range(level).unwrap_or((0, 0))
                                })
                        } else {
                            asset.lod_absolute_range(level).unwrap_or((0, 0))
                        }
                    }
                    _ => (0, 0),
                };
                // Три региона аргументов — одна геометрия: opaque (gbuffer),
                // прозрачные (стекло) и непрозрачный forward (forward_lit)
                // рисуют одни и те же слоты; cs_cull компактит инстансы по
                // флагу материала (params6.x) в свой регион.
                args[CULL_ARGS_BASE as usize + slot] = count;
                args[CULL_ARGS_BASE as usize + slot + 2] = first;
                args[cull_trans_args_base(mesh_count as u64) as usize + slot] = count;
                args[cull_trans_args_base(mesh_count as u64) as usize + slot + 2] = first;
                args[cull_forward_args_base(mesh_count as u64) as usize + slot] = count;
                args[cull_forward_args_base(mesh_count as u64) as usize + slot + 2] = first;
            }
        }

        // Окклюзионный куллинг (Hi-Z): настройки узла «Мир» → uniform cs_cull
        // (x = вкл, y = порог кадров, z = глубинный запас, w = mip-сдвиг;
        // зеркалит occl_params в cull.wgsl). Выключается, пока пирамида
        // глубины не валидна (первый кадр / кадр после ресайза): мусор в
        // неинициализированной пирамиде дал бы массовый ложный отсев.
        // Слова статистики обнуляются (шейдер инкрементирует по факту отсева;
        // слова 1–3 — DEBUG-счётчики cull.wgsl). Счётчики гистерезиса
        // НЕ трогаем: персистентны между кадрами, привязка к id объекта —
        // на стороне шейдера.
        let occl = &snapshot.occlusion;
        let fwd = (-snapshot.camera.view.z_axis.truncate()).normalize();
        // Same camera-cut thresholds as directional SH history.
        let camera_cut = self
            .prev_camera_pos
            .is_some_and(|p| p.distance(snapshot.camera.position) > 5.0)
            || self.prev_camera_fwd.is_some_and(|prev| prev.dot(fwd) < 0.5)
            || self.prev_cam_near != Some(snapshot.camera.near)
            || self.prev_cam_far != Some(snapshot.camera.far);
        let occl_on = (!occl.two_phase || two_phase)
            && occl.active(crate::procedural_scatter::total_instance_slots(snapshot))
            && self.pyramid_valid
            && self.prev_view_proj.is_some()
            && !camera_cut;
        let prev_cam = self.prev_camera_pos.unwrap_or(snapshot.camera.position);
        uploads.write_buffer(
            self.resources.occl_params_buffer(),
            0,
            f32_bytes(&[
                if occl_on { 1.0 } else { 0.0 },
                occl.frames.max(1) as f32,
                occl.margin.max(0.0),
                occl.mip_bias,
                prev_cam.x,
                prev_cam.y,
                prev_cam.z,
                occl.max_hiz_cells.clamp(1, 256) as f32,
                if gpu_lod { 1.0 } else { 0.0 },
                snapshot.lod_bias,
                super::frame_data::LOD_HYSTERESIS,
                // First GPU-generated procedural object. Eligibility for
                // CPU objects is uploaded above; generated canonical PBR
                // records derive validity from their GPU Object ABI instead.
                // The storage binding limit keeps this index exactly
                // representable as f32 (well below 2^24 objects).
                snapshot.instances.len() as f32,
            ]),
        );
        uploads.write_buffer(self.resources.occl_stats_buffer(), 0, &[0u8; 24]);

        // Шейдер-графы (SG2): компиляция вариантов + CPU-списки граф-
        // инстансов в хвосте cull-буфера (кулл их пропустил, gbuffer-пасс
        // рисует по слотам с динамическим offset). Прозрачные с графом
        // остаются в glass-списках с дефолтной поверхностью (этап SG3).
        // SG16: записи с code — рукописные .wgsl, варианты по хэшу текста.
        let graph_variants: Vec<&crate::snapshot::SgFrameGraph> = {
            // Уникальность по (uid, стат-хэш): один uid — несколько вариантов.
            let mut seen: std::collections::HashSet<(u64, u64)> = std::collections::HashSet::new();
            let mut out = Vec::new();
            for g in snapshot
                .surface_graphs
                .iter()
                .chain(snapshot.post_graphs.iter())
                .chain(snapshot.sky_source.graph().into_iter())
                .chain(snapshot.compute_graphs.iter())
            {
                let sk = if g.code.is_some() {
                    0
                } else {
                    crate::shader_graph::ShaderGraph::static_hash_of(&g.statics)
                };
                if seen.insert((g.uid, sk)) {
                    out.push(g);
                }
            }
            out
        };
        self.resources.sss_diffusion.prepare(snapshot);
        let mut contact = snapshot
            .shadows
            .contact
            .uniform_words(snapshot.shadows_enabled)
            .to_vec();
        let denoiser = snapshot.shadows.upstream_denoiser();
        let guided = denoiser.enabled && denoiser.contact_shadows;
        contact.extend_from_slice(&[
            denoiser.local_source_radius,
            if guided { 1.0 } else { 0.0 },
            if guided
                && denoiser.adaptive_tiles
                && denoiser.adaptive_rays
                && denoiser.spatial
                && denoiser.atrous_iterations >= 3
            {
                3.0
            } else {
                1.0
            },
            0.0,
        ]);
        if crate::stage::needs_contact_hybrid(snapshot) {
            contact[7] += 64.0; // bit 6: emit eligible screen misses for RT compaction
        }
        uploads.write_buffer(
            self.resources.contact_shadows.params(),
            0,
            f32_bytes(&contact),
        );
        let exclusions = crate::resources::ContactShadows::exclusion_words(snapshot);
        uploads.write_buffer(
            self.resources.contact_shadows.excluded_casters(),
            0,
            cluster_bytes(&exclusions),
        );
        let reset_contact = self.prev_view_proj.is_none() || snapshot.reset_history;
        let filter = self.resources.contact_shadows.prepare_filter(
            snapshot,
            self.frame_index,
            reset_contact,
            &exclusions,
        );
        uploads.write_buffer(
            self.resources.contact_shadows.filter_params(),
            0,
            f32_bytes(&filter),
        );
        if trace_cull {
            trace_parts.push((
                "args_and_frame",
                trace_mark.elapsed().as_secs_f32() * 1000.0,
            ));
            trace_mark = Instant::now();
        }
        self.resources.ensure_surface_variants(
            device,
            &graph_variants,
            &snapshot.fn_graphs,
            &snapshot.custom_params.layout,
        );
        self.resources.ensure_particle_variants(
            device,
            &graph_variants,
            &snapshot.fn_graphs,
            &snapshot.custom_params.layout,
        );
        crate::resources::prepare_volume_runtime(&mut self.resources, device, queue, snapshot);
        self.resources.ensure_decal_graph_pipeline(device, snapshot);
        // Многопроходные материалы: варианты, material-local targets и
        // bind groups чтения. Draw-бакеты собираются ниже вместе с SG.
        let resolved_assets = self.scene_asset_database.resolved_associations();
        self.resources.ensure_material_pass_variants(
            device,
            &snapshot.material_pipelines,
            &snapshot.surface_graphs,
            &snapshot.fn_graphs,
            &snapshot.custom_params.layout,
            resolved_assets.revision,
            snapshot.scene_asset_shader_revision,
        );
        self.resources.ensure_material_targets(
            device,
            &snapshot.material_pipelines,
            self.frame_index,
        );
        // Универсальный пасс (SG21c): свободный граф-замена deferred light.
        // Сначала — заливка пользовательских текстур свободных графов
        // (хвост SG24e): подмена заглушки изображением из библиотек снапшота.
        let mut user_graphs: Vec<&crate::shader_graph::ShaderGraph> = Vec::new();
        if let Some(f) = &snapshot.free_light {
            user_graphs.push(&f.graph);
        }
        user_graphs.extend(snapshot.free_compute.iter().map(|f| &f.graph));
        self.resources.ensure_sg_user_textures(&user_graphs);
        // SG8: третий ключ бакета — значения параметров (params_key):
        // одинаковые значения → один draw с одной uniform-страницей.
        // Секции (41c): секционные инстансы (в т.ч. с дефолтным PBR —
        // вариант-сентинел) попадают в бакеты по (вариант, меш, секция,
        // ключ значений материала); обычные PBR-инстансы рисует cull.
        // Окклюзия (Hi-Z): флаги readback'а — окклюдированные инстансы
        // просто не попадают в бакеты (не рисуются), но в снапшоте
        // остаются — флаги продолжают обновляться, без дребезга.
        let occluded_ids: std::collections::HashSet<u64> = if occl_on
            && !two_phase
            && !self.resources.planar_frame_sizes.iter().any(Option::is_some)
            && self.resources.probe_capture_slot < 0
        {
            snapshot
                .occlusion_flags
                .as_ref()
                .map(|f| {
                    f.ids
                        .iter()
                        .zip(f.flags.iter())
                        .filter(|(_, flag)| **flag == 1)
                        .map(|(id, _)| *id)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            std::collections::HashSet::new()
        };
        self.occl_skipped = 0;
        let material_pass_visibility = &resolved_assets.material_pass_visibility;
        // Camera-only frustum + far-plane cull на тех же bounds, что пишет
        // cs_cull. Тени уже собраны выше и не фильтруются. Planar и capture
        // проб читают эти же бакеты другими камерами — там отсев отключаем.
        let camera_cull = !two_phase
            && RuntimeKey::ScatterCull.enabled()
            && !self.resources.planar_frame_sizes.iter().any(Option::is_some)
            && self.resources.probe_capture_slot < 0;
        let camera_frustum = camera_cull
            .then(|| crate::passes::cull::Frustum::from_view_proj(snapshot.camera.view_proj));
        // Static generated graphs can use the base-mesh sphere. Vertex
        // deformation becomes eligible only when the RT deformation arena
        // produced a current-frame GPU bound for this exact instance. Raw WGSL
        // and independent pass-chain geometry remain conservative fail-open.
        let safe_graphs = &resolved_assets.safe_graphs;
        let (gpu_bounds, gpu_vertex_bounds) = if two_phase {
            (
                self.ray_scene.occlusion_gpu_bounds_mask(snapshot),
                self.ray_scene.occlusion_gpu_vertex_mask(snapshot),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        let mesh_source = std::sync::Arc::downgrade(&snapshot.meshes);
        if !self.graph_eligibility_meshes.ptr_eq(&mesh_source) {
            self.graph_eligibility.invalidate();
            self.graph_eligibility_meshes = mesh_source;
        }
        // CPU-skinned and GPU-deformed bounds may change without a per-object
        // transform event. Keep full current-frame validation there, as well
        // as in tessellation and two-phase GPU dynamic bounds paths.
        let static_eligibility = (!two_phase
            && !self.resources.deformable_gpu.has_published()
            && snapshot.skin_palette.is_empty()
            && self.tess_plan.is_empty())
        .then_some(EligibilitySchema {
            scene: snapshot.scene_serial,
            asset_associations: resolved_assets.revision,
            mesh_sequence: snapshot.meshes.gpu_change_sequence(),
            mesh_count: mesh_count as u64,
            instance_capacity: self.resources.instance_capacity,
        });
        self.last_prep_breakdown.cull_eligibility_checked = self.graph_eligibility.sync(
            static_eligibility,
            snapshot.foliage.instance_changes(&snapshot.instances),
            cpu_instance_slots,
            |i| {
                let inst = &snapshot.instances[i];
                let gpu_bound = gpu_bounds.get(i).copied().unwrap_or(false);
                let cpu_bound = self
                    .frame_bounds
                    .get(i)
                    .is_some_and(|bounds| bounds.iter().all(|v| v.is_finite()) && bounds[3] >= 0.0);
                let base_graph_bound = inst.material.shader == 0
                    || safe_graphs.contains(&(inst.material.shader, inst.material.sg_statics_key))
                    || gpu_vertex_bounds.get(i).copied().unwrap_or(false);
                let (has_geometry_pass, material_pass_safe) = material_pass_visibility
                    .get(&inst.material.material_asset)
                    .copied()
                    .unwrap_or((false, true));
                let base_safe = !inst.material.base_pass || base_graph_bound;
                let drawable_geometry = inst.material.base_pass || has_geometry_pass;
                let safe = (!self.resources.deformable_gpu.is_registered(inst.mesh) || gpu_bound)
                    && (cpu_bound || gpu_bound)
                    && drawable_geometry
                    && base_safe
                    && material_pass_safe;
                u32::from(safe)
            },
        );
        let eligibility = self.graph_eligibility.words();
        if trace_cull {
            trace_parts.push(("shader_setup", trace_mark.elapsed().as_secs_f32() * 1000.0));
            trace_mark = Instant::now();
        }
        let bucket_start = Instant::now();
        let capture_base = (self.resources.planar_frame_sizes.iter().any(Option::is_some)
            && matches!(
                snapshot.debug_view.scene_view(),
                crate::debug_view::DebugView::Final
                    | crate::debug_view::DebugView::PlanarReflection
            ))
            || (snapshot.reflection_probes_enabled
                && snapshot.reflection_probes.iter().any(|p| p.baked.is_none()));
        let membership_work = self.graph_membership.sync(
            MembershipSchema {
                capture_base,
                scene: snapshot.scene_serial,
                associations: resolved_assets.revision,
                shaders: snapshot.scene_asset_shader_revision,
                custom_layout: snapshot.custom_params.layout.layout_hash(),
                surface_slots: self.resources.surface_variants.len(),
            },
            &snapshot.instances[..cpu_instance_slots],
            snapshot.foliage.instance_changes(&snapshot.instances),
            |instance| {
                bucket_membership::classify(
                    capture_base,
                    self.sided_budget.disabled,
                    instance,
                    snapshot,
                    &self.resources,
                    &resolved_assets,
                )
            },
        );
        super::probe_base::prepare(
            &mut self.resources,
            device,
            uploads,
            &self.graph_membership,
            capture_base,
        );
        self.last_prep_breakdown.graph_membership_checked = membership_work.checked;
        self.last_prep_breakdown.graph_membership_changed_groups = membership_work.changed_groups;
        self.last_prep_breakdown.graph_membership_full = membership_work.full;

        // Only legacy camera-dependent consumers have a CPU visibility
        // projection. Do not mix it with the scene's structural membership.
        let mut visibility = Vec::new();
        let mut visibility_checked = 0;
        let mut frustum_culled = 0;
        let mut occlusion_culled = 0;
        let filter = if camera_cull || !occluded_ids.is_empty() {
            visibility.resize(cpu_instance_slots, 2u8);
            Some(|id: u32| {
                let i = id as usize;
                if visibility[i] != 2 {
                    return visibility[i] != 0;
                }
                visibility_checked += 1;
                let inst = &snapshot.instances[i];
                let safe = eligibility.get(i).copied() == Some(1);
                let mut visible = true;
                if camera_cull && safe {
                    let dynamic = self.resources.deformable_gpu.is_registered(inst.mesh)
                        || snapshot.meshes.skin_of(inst.mesh).is_some()
                        || !inst.morph_weights.is_empty();
                    let scatter = snapshot.camera_visibility.get(i).copied();
                    let outside = if inst.material.shader != 0
                        && !dynamic
                        && scatter.is_some_and(|flag| flag != u8::MAX)
                    {
                        scatter == Some(0)
                    } else {
                        self.frame_bounds.get(i).is_some_and(|bounds| {
                            camera_frustum.as_ref().is_some_and(|frustum| {
                                !frustum.contains_sphere(
                                    Vec3::from_array([bounds[0], bounds[1], bounds[2]]),
                                    bounds[3],
                                )
                            })
                        })
                    };
                    if outside {
                        frustum_culled += 1;
                        visible = false;
                    }
                }
                if visible && safe && occluded_ids.contains(&inst.object_id) {
                    let dynamic = self.resources.deformable_gpu.is_registered(inst.mesh)
                        || snapshot.meshes.skin_of(inst.mesh).is_some()
                        || !inst.morph_weights.is_empty();
                    if !dynamic {
                        occlusion_culled += 1;
                        visible = false;
                    }
                }
                visibility[i] = u8::from(visible);
                visible
            })
        } else {
            None
        };
        let bucket_membership::ProjectedBuckets {
            opaque: mut buckets,
            forward: mut fwd_buckets,
            glass: mut glass_buckets,
            shadow: shadow_buckets,
            material: mut mp_buckets,
            fullscreen: mp_fullscreen,
        } = bucket_membership::project(
            &self.graph_membership,
            gpu_lod,
            |mesh| snapshot.meshes.asset(MeshId(mesh)).lod_count() <= 1,
            |id| self.frame_lods.get(id as usize).map_or(0, |&(lod, _)| lod),
            filter,
        );
        self.last_prep_breakdown.graph_cpu_visibility_checked = visibility_checked;
        self.last_prep_breakdown.graph_frustum_culled = frustum_culled;
        self.occl_skipped = occlusion_culled;
        if gpu_lod {
            // CPU only registers the material/section group. Duplicate its
            // source membership for each baked LOD draw slot; the GPU camera
            // compactor selects exactly one slot per visible instance.
            let expand_gpu_lod_buckets = |list: &mut Vec<DrawBucket>| {
                let source = std::mem::take(list);
                for (variant, mesh, section, key, _lod, indices) in source {
                    let lod_count = snapshot
                        .meshes
                        .asset(MeshId(mesh))
                        .lod_count()
                        .min(resources::CULL_LOD_MAX as usize);
                    for lod in 0..lod_count {
                        list.push((variant, mesh, section, key, lod as u8, indices.clone()));
                    }
                }
            };
            expand_gpu_lod_buckets(&mut buckets);
            expand_gpu_lod_buckets(&mut glass_buckets);
            expand_gpu_lod_buckets(&mut fwd_buckets);
            expand_gpu_lod_buckets(&mut mp_buckets);
        }
        if trace_cull {
            trace_parts.push(("graph_buckets", trace_mark.elapsed().as_secs_f32() * 1000.0));
            trace_mark = Instant::now();
        }
        self.last_prep_breakdown.graph_bucket_ms = bucket_start.elapsed().as_secs_f32() * 1000.0;
        // Transparent motion and refraction require an independently ordered
        // draw per instance. Count actual LOD-projected chunks, not buckets.
        let chunk_count =
            |b: &DrawBucket| b.5.len().div_ceil(resources::GRAPH_SLOT_ENTRIES as usize);
        let (tile_camera, tile_shadow) = self.sided_budget.procedural_slots();
        let camera_needed = buckets
            .iter()
            .chain(&fwd_buckets)
            .map(chunk_count)
            .chain(glass_buckets.iter().map(|b| b.5.len()))
            .sum::<usize>()
            + tile_camera;
        let shadow_needed = shadow_buckets.iter().map(chunk_count).sum::<usize>() + tile_shadow;
        let grew =
            self.resources
                .ensure_graph_draw_capacity(device, camera_needed, shadow_needed)?;
        let draw_capacity = self.resources.graph_draw_capacity;
        if grew {
            self.graph_pages = Default::default();
            self.graph_sources = Default::default();
        }
        args[3] = draw_capacity
            .cull_phase_words_base(mesh_count as u64, self.resources.instance_capacity)
            as u32;
        uploads.write_buffer(self.resources.cull_buffer(), 0, cluster_bytes(&args));
        if two_phase {
            let mut late = args[CULL_ARGS_BASE as usize..].to_vec();
            let delta = draw_capacity
                .cull_late_list_base(mesh_count as u64, self.resources.instance_capacity)
                - resources::cull_list_base(mesh_count as u64);
            for record in late.chunks_exact_mut(resources::CULL_ARGS_STRIDE as usize) {
                record[5] += delta as u32;
            }
            uploads.write_buffer(
                self.resources.cull_buffer(),
                draw_capacity
                    .cull_late_args_base(mesh_count as u64, self.resources.instance_capacity)
                    * 4,
                cluster_bytes(&late),
            );
        }
        // Reset counts, including zero-work late dispatch; the GPU fills x.
        let mut phase_header = [
            0u32,
            0,
            0,
            0,
            0,
            1,
            1,
            (self.frame_index as u32).wrapping_add(1),
            u32::from(two_phase),
            draw_capacity.cull_late_args_base(mesh_count as u64, self.resources.instance_capacity)
                as u32,
            draw_capacity.cull_camera_graph_args_base(
                mesh_count as u64,
                false,
                self.resources.instance_capacity,
            ) as u32,
            draw_capacity.cull_camera_graph_args_base(
                mesh_count as u64,
                true,
                self.resources.instance_capacity,
            ) as u32,
            0, // actual camera graph slot count, filled below
            0,
            0,
            0,
        ];
        let eligibility_offset = (draw_capacity
            .cull_phase_words_base(mesh_count as u64, self.resources.instance_capacity)
            + resources::CULL_PHASE_HEADER_WORDS
            + 5 * self.resources.instance_capacity)
            * 4;
        if grew && !eligibility.is_empty() {
            uploads.write_buffer(
                self.resources.cull_buffer(),
                eligibility_offset,
                cluster_bytes(eligibility),
            );
            self.last_prep_breakdown.cull_eligibility_upload_bytes += eligibility.len() as u64 * 4;
        } else {
            for (start, words) in self.graph_eligibility.dirty_regions() {
                uploads.write_buffer(
                    self.resources.cull_buffer(),
                    eligibility_offset + start as u64 * 4,
                    cluster_bytes(words),
                );
                self.last_prep_breakdown.cull_eligibility_upload_bytes += words.len() as u64 * 4;
            }
        }
        // Страницы параметров (SG8): слот k рисует страницу k; страницы
        // пост-цепочки — после слотов. Заполняются из снапшота по (uid, key).
        // Profiling switch: restore unconditional graph uploads to compare
        // driver/synchronization cost against the incremental path.
        let graph_dirty_upload = RuntimeKey::GraphDirtyUpload.enabled();
        let mut pages = std::mem::take(&mut self.graph_pages);
        pages.begin(
            draw_capacity.pages(),
            crate::shader_graph::SG_PARAMS_PAGE_FLOATS,
        );
        let page_of_entry: HashMap<(u64, u64), (&[f32], bool)> = snapshot
            .surface_graphs
            .iter()
            .map(|g| {
                (
                    (g.uid, g.params_key),
                    (&g.params_page[..], g.code.is_none()),
                )
            })
            .collect();
        // Тесс-меши кадра: effective-масштаб диапазонов (квадрат фактора
        // активной стадии — стадии 2, когда проксимити активна; единый
        // источник истины, обновляет prepare). Собран до mutable-бора
        // списков.
        let tess_n2: HashMap<u32, u64> = self
            .resources
            .tess_states
            .iter()
            .map(|(id, st)| (id.0, st.effective_n2))
            .collect();
        let graph_layout = (mesh_count as u64, self.resources.instance_capacity);
        self.graph_sources
            .begin_sized(graph_layout, draw_capacity.source_slots());
        // One 16-byte command per procedural SG draw chunk. A follow-up
        // compute pass fills the camera/shadow graph index lists on the GPU.
        let mut procedural_graph_spans: Vec<crate::procedural_scatter::ScatterGraphSpan> =
            Vec::new();
        self.resources.graph_draws.clear();
        self.resources.glass_graph_draws.clear();
        self.resources.planar_glass_draws.clear();
        for list in &mut self.resources.planar_slot_glass { list.clear(); }
        self.resources.forward_graph_draws.clear();
        self.resources.shadow_graph_draws.clear();
        self.resources.material_pass_draws.clear();
        // Э6 (стекло в зеркале): бакеты пересортированы под зеркальную
        // камеру — тот же список glass-бакетов, ключ — дистанция² первого
        // инстанса чанка от позиции зеркальной камеры (blend в отражении).
        let planar_cams = self.resources.planar_resolved.captures.map(|plane| plane.map(|plane|
            super::frame_data::mirror_camera(&snapshot.camera, plane.normal, plane.offset, true)));
        // Graph/section transparent draws use CPU instance order. Sort each
        // bucket *before* chunking, otherwise a first-element bucket key can
        // misorder unrelated depths and even report the wrong chunk depth.
        // Camera-space z (rather than radial distance) preserves projected
        // back-to-front ordering for off-axis geometry.
        let camera_depth = |index: u32| {
            snapshot
                .instances
                .get(index as usize)
                .map(|instance| {
                    let center = instance.model.w_axis.truncate();
                    let depth = -snapshot.camera.view.transform_point3(center).z;
                    if depth.is_finite() {
                        depth
                    } else {
                        f32::NEG_INFINITY
                    }
                })
                .unwrap_or(f32::NEG_INFINITY)
        };
        for bucket in &mut glass_buckets {
            crate::draw_list::sort_transparent_indices(
                std::sync::Arc::make_mut(&mut bucket.5).as_mut_slice(),
                camera_depth,
            );
        }
        let has_refractive_glass = glass_buckets.iter().any(|(variant, ..)| {
            *variant == resources::DEFAULT_PIPELINE_VARIANT
                || self
                    .resources
                    .surface_variants
                    .get(*variant)
                    .is_none_or(|surface| {
                        surface.error.is_some()
                            || !surface.glass_blended
                            || surface.glass_oit.is_none()
                    })
        });
        // Sorted always wins when explicitly requested. Weighted OIT (including
        // the explicit preference) cannot blend Replace/refraction, so it
        // falls back to global sorting instead of silently dropping glass.
        self.resources.frame_transparency_oit = snapshot
            .transparency_mode
            .uses_weighted_oit(!glass_buckets.is_empty(), !has_refractive_glass);
        // Certify structural buckets, not each transparent draw or instance.
        self.resources.oit_hdr_mips.certified = self.resources.frame_transparency_oit
            && glass_buckets.iter().all(|(variant, ..)| {
                self.resources
                    .surface_variants
                    .get(*variant)
                    .and_then(|v| v.glass_oit.as_ref())
                    .is_some_and(|oit| oit.independent_of_hdr)
            });
        // Glass color may use weighted OIT, but motion uses ordered alpha-over.

        let want_hybrid = snapshot.glass_enabled
            && snapshot.debug_view != crate::DebugView::PathTrace
            && snapshot
                .transparency_mode
                .uses_hybrid(!glass_buckets.is_empty(), has_refractive_glass);
        let mut hybrid_keys = resources::hybrid_frame::DrawKeys::new();
        let mut slot = 0usize;
        // Бакет эмитится ЧАНКАМИ по GRAPH_SLOT_ENTRIES инстансов: слот региона
        // вмещает 256 записей, и прежний .min(256) молча отрезал хвост бакета
        // (поле травы из ~1000 кустов одного меша в одном уровне LOD рисовало
        // только первые 256 — трава «то появлялась то пропадала» при облёте,
        // когда раскладка по уровнях менялась). Чанки того бакета шарят
        // вариант/диапазоны/страницу параметров.
        for (li, (_opaque_flag, (draws, list))) in [true, false, false]
            .into_iter()
            .zip([
                (&mut self.resources.graph_draws, &buckets),
                (&mut self.resources.glass_graph_draws, &glass_buckets),
                (&mut self.resources.forward_graph_draws, &fwd_buckets),
            ])
            .enumerate()
        {
            for (vi, mesh, section, key, lod, indices) in list.iter() {
                // A proof on the structural group is also valid for every
                // projected LOD/visibility chunk. GPU-authored lists and raw
                // shaders without the engine-owned vertex contract fail open.
                let asset = snapshot.meshes.asset(crate::mesh::MeshId(*mesh));
                let base_range = |level: usize| {
                    if level == 0 {
                        let dynamic_section = (*section != resources::WHOLE_MESH_SECTION)
                            .then_some(*section as usize);
                        if let Some(range) = self
                            .resources
                            .deformable_gpu
                            .draw_range(crate::mesh::MeshId(*mesh), dynamic_section)
                        {
                            return range;
                        }
                    }
                    if *section == resources::WHOLE_MESH_SECTION {
                        asset.lod_absolute_range(level)
                    } else {
                        asset.lod_absolute_surface_range(level, *section as usize)
                    }
                    .unwrap_or((0, 0))
                };
                // Прозрачные (forward) v2 рисуют тесселированные буферы —
                // диапазоны тессельные у обоих списков (glass биндит их сам).
                let (first_index, index_count) = match (tess_n2.get(mesh).copied(), *lod) {
                    (Some(n2), 0) => {
                        let (f, c) = if *section == resources::WHOLE_MESH_SECTION {
                            (0u64, asset.lod_index_count(0) as u64)
                        } else {
                            asset
                                .surface_range(*section as usize)
                                .map(|(f, c)| (f as u64, c as u64))
                                .unwrap_or((0, 0))
                        };
                        ((f * n2) as u32, (c * n2) as u32)
                    }
                    (Some(_), l) => base_range((l as usize).saturating_sub(1)),
                    (None, l) => base_range(l as usize),
                };
                // Содержимое страницы: (uid варианта, ключ значений) бакета.
                // Секции с дефолтным PBR (41c) страницу не читают — слот
                // остаётся нулевым, surface_variants по сентинелу не ищем.
                let (page_src, generated_depth) = if resources::stock_pbr_cull(*vi).is_some() {
                    (None, true)
                } else {
                    let uid = self.resources.surface_variants[*vi].uid;
                    page_of_entry
                        .get(&(uid, *key))
                        .map_or((None, false), |&(page, generated)| (Some(page), generated))
                };
                let probe_base = !self.sided_budget.disabled
                    && indices.first().is_some_and(|&index| {
                        let i = &snapshot.instances[index as usize];
                        i.uses_sided_pbr() && !i.sectioned
                    });
                let depth_faded = li != 1
                    && snapshot.has_fade
                    && self.graph_membership.excludes_depth_draw(
                        bucket_membership::BucketKey {
                            purpose: if li == 0 {
                                bucket_membership::BucketPurpose::Opaque
                            } else {
                                bucket_membership::BucketPurpose::Forward
                            },
                            variant: *vi,
                            mesh: *mesh,
                            section: *section,
                            params: *key,
                            probe_base,
                        },
                        generated_depth,
                    );
                // Always isolate transparent instances. Motion accumulation requires
                // deterministic per-instance ordering even in weighted OIT color.
                let chunk_size = if li == 1 {
                    1
                } else {
                    resources::GRAPH_SLOT_ENTRIES as usize
                };
                for (chunk_index, chunk) in indices.chunks(chunk_size).enumerate() {
                    debug_assert!(slot < draw_capacity.camera);
                    self.graph_sources.stage_shared(
                        slot,
                        indices,
                        chunk_index * chunk_size,
                        chunk.len(),
                    );
                    // Transparent chunks have already been sorted by view z;
                    // the first member is their farthest surviving candidate.
                    // Opaque/Forward bucket keys keep their previous meaning.
                    let depth = if li == 1 {
                        chunk.first().map(|&i| camera_depth(i)).unwrap_or(0.0)
                    } else {
                        chunk
                            .first()
                            .and_then(|&i| snapshot.instances.get(i as usize))
                            .map(|inst| {
                                (inst.model.w_axis.truncate() - snapshot.camera.position)
                                    .length_squared()
                            })
                            .unwrap_or(0.0)
                    };
                    let gd = resources::GraphDraw {
                        depth_faded,
                        probe_base,
                        variant: *vi,
                        mesh: *mesh,
                        byte_offset: resources::cull_graph_slot_bytes(
                            mesh_count as u64,
                            slot,
                            self.resources.instance_capacity,
                        ),
                        params_offset: resources::sg_params_page_offset(
                            draw_capacity.camera_page(slot),
                        ),
                        count: chunk.len() as u32,
                        first_index,
                        index_count,
                        lod: *lod,
                        depth,
                        glass_depth: li != 1
                            || snapshot.instances[chunk[0] as usize].material.glass_depth,
                    };
                    draws.push(gd);
                    if li == 1 && want_hybrid {
                        if let Some(inst) = chunk
                            .first()
                            .and_then(|i| snapshot.instances.get(*i as usize))
                        {
                            let priority = self
                                .resources
                                .surface_variants
                                .get(*vi)
                                .map_or(0, |v| v.glass_sort_priority);
                            hybrid_keys.insert(
                                gd.byte_offset,
                                (priority, inst.object_id, *mesh, *section),
                            );
                        }
                    }
                    // Э6: glass-бакеты (li == 1) дублируются в зеркальный
                    // список с ключом от зеркальной камеры.
                    if li == 1 {
                        for (slot, cam) in planar_cams.iter().enumerate() {
                            let Some(cam) = cam else { continue };
                            if self.resources.planar_frame_sizes[slot].is_none() { continue; }
                            // A mirrored camera has a different depth
                            // ordering. Use the farthest member of THIS chunk
                            // for its draw key, not the first member of the
                            // original bucket.
                            let mirror_depth = chunk
                                .iter()
                                .filter_map(|&i| snapshot.instances.get(i as usize))
                                .map(|inst| {
                                    let center = inst.model.w_axis.truncate();
                                    let z = -cam.view.transform_point3(center).z;
                                    if z.is_finite() {
                                        z
                                    } else {
                                        f32::NEG_INFINITY
                                    }
                                })
                                .fold(f32::NEG_INFINITY, f32::max);
                            let list = if slot == 0 { &mut self.resources.planar_glass_draws }
                                else { &mut self.resources.planar_slot_glass[slot] };
                            list.push(resources::GraphDraw {
                                    depth: mirror_depth,
                                    ..gd
                                });
                        }
                    }
                    if let Some(src) = page_src {
                        pages.write(draw_capacity.camera_page(slot), src);
                    }
                    slot += 1;
                }
            }
        }
        // GPU-procedural Shader Graph instances: create only one CPU
        // draw descriptor per spatial tile/256-instance chunk. The actual
        // per-instance transform AND per-draw index list are generated in
        // WGSL, never copied from World as individual InstanceSnapshots.
        if let Some(scatter) = crate::procedural_scatter::attached_scene(snapshot) {
            for tile in &scatter.tiles {
                let scatter_variant = &scatter.variants[tile.slots[2] as usize];
                let shader_uid = u64::from(scatter_variant.indices[2])
                    | (u64::from(scatter_variant.indices[3]) << 32);
                if shader_uid == 0 || tile.slots[1] == 0 {
                    continue;
                }
                let graph = snapshot
                    .surface_graphs
                    .iter()
                    .find(|graph| graph.uid == shader_uid)
                    .unwrap_or_else(|| {
                        panic!(
                            "GPU scatter Shader Graph {} is missing from frame variants",
                            shader_uid
                        )
                    });
                let graph_static_key =
                    crate::shader_graph::ShaderGraph::static_hash_of(&graph.statics);
                let vi = *self
                    .resources
                    .surface_variant_of
                    .get(&(shader_uid, graph_static_key))
                    .unwrap_or_else(|| {
                        panic!(
                            "GPU scatter SG {} static variant {} was not compiled",
                            shader_uid, graph_static_key
                        )
                    });
                let template = &scatter.templates[scatter_variant.indices[0] as usize];
                let mesh = template[64] as u32;
                assert!(
                    (mesh as usize) < mesh_count,
                    "GPU scatter Shader Graph refers to a missing mesh"
                );
                let asset = snapshot.meshes.asset(crate::mesh::MeshId(mesh));
                let min = glam::Vec3::new(
                    tile.origin_extent[0],
                    tile.height_slope[0],
                    tile.origin_extent[1],
                );
                let max = glam::Vec3::new(
                    tile.origin_extent[0] + tile.origin_extent[2],
                    tile.height_slope[1],
                    tile.origin_extent[1] + tile.origin_extent[3],
                );
                let center = (min + max) * 0.5;
                let radius = (max - min).length() * 0.5 + template[63].max(0.0) * tile.scale_yaw[1];
                // For SG vertex deformation (wind, raw WGSL) the authored
                // base-mesh sphere is not conservative. Fail open instead of
                // culling animated grass using its rest-pose bounds.
                let known_bounds = safe_graphs.contains(&(shader_uid, graph_static_key));
                let visible = !camera_cull
                    || !known_bounds
                    || camera_frustum
                        .as_ref()
                        .is_none_or(|frustum| frustum.contains_sphere(center, radius));
                if !visible {
                    continue;
                }
                let distance = (center - snapshot.camera.position).length().max(0.01);
                let screen_radius = radius * snapshot.camera.proj.y_axis.y.abs() / distance;
                let lod = if snapshot.lod_enabled {
                    super::frame_data::select_lod_level(
                        screen_radius,
                        asset.lod_count().min(resources::CULL_LOD_MAX as usize),
                        0.0,
                        0,
                    )
                } else {
                    0
                };
                let (first_index, index_count) = asset.lod_absolute_range(lod).unwrap_or((0, 0));
                if index_count == 0 {
                    panic!("GPU scatter Shader Graph mesh has no LOD indices");
                }
                let page = page_of_entry
                    .get(&(shader_uid, graph.params_key))
                    .map(|&(page, _)| page);
                let mut local = 0u32;
                while local < tile.slots[1] {
                    assert!(
                        slot < draw_capacity.camera,
                        "GPU scatter Shader Graph exhausts camera draw slots"
                    );
                    let count = (tile.slots[1] - local).min(resources::GRAPH_SLOT_ENTRIES as u32);
                    let byte_offset = resources::cull_graph_slot_bytes(
                        mesh_count as u64,
                        slot,
                        self.resources.instance_capacity,
                    );
                    self.graph_sources.mark_gpu(slot);
                    procedural_graph_spans.push(crate::procedural_scatter::ScatterGraphSpan {
                        first_object: snapshot.instances.len() as u32,
                        first_candidate: tile.slots[0] + local,
                        output_word: byte_offset / 4,
                        count,
                    });
                    self.resources.graph_draws.push(resources::GraphDraw {
                        depth_faded: false,
                        probe_base: false,
                        variant: vi,
                        mesh,
                        byte_offset,
                        params_offset: resources::sg_params_page_offset(
                            draw_capacity.camera_page(slot),
                        ),
                        count,
                        first_index,
                        index_count,
                        lod: lod as u8,
                        depth: distance * distance,
                        glass_depth: true,
                    });
                    if let Some(values) = page {
                        pages.write(draw_capacity.camera_page(slot), values);
                    }
                    slot += 1;
                    local += count;
                }
            }
        }
        // The shader guards rounded workgroups using the live slot count.
        // MaterialPass geometry appends more camera slots later; remember the
        // surface prefix and patch the header once those draws are known.
        let surface_camera_slots = slot;
        phase_header[12] = if two_phase {
            surface_camera_slots as u32
        } else {
            0
        };
        uploads.write_buffer(
            self.resources.cull_buffer(),
            draw_capacity
                .cull_phase_words_base(mesh_count as u64, self.resources.instance_capacity)
                * 4,
            cluster_bytes(&phase_header),
        );
        if two_phase && slot != 0 {
            self.draw_cones
                .begin_frame(snapshot.scene_serial, mesh_count);
            let cone_view = super::draw_cones::supports_view(&snapshot.camera);
            for late in [false, true] {
                let mut records = vec![0u32; slot * resources::CULL_ARGS_STRIDE as usize];
                for gd in self
                    .resources
                    .graph_draws
                    .iter()
                    .chain(&self.resources.forward_graph_draws)
                    .chain(&self.resources.glass_graph_draws)
                {
                    let source = u64::from(gd.byte_offset) / 4;
                    let slot = (source
                        - resources::cull_graph_words_base(
                            mesh_count as u64,
                            self.resources.instance_capacity,
                        ))
                        / resources::GRAPH_SLOT_ENTRIES;
                    let at = slot as usize * resources::CULL_ARGS_STRIDE as usize;
                    let dest = draw_capacity.cull_camera_graph_list_base(
                        mesh_count as u64,
                        late,
                        self.resources.instance_capacity,
                    ) + slot * resources::GRAPH_SLOT_ENTRIES;
                    let meta = if !late {
                        super::draw_cones::source_count_lod(source as u32, gd.count, gd.lod)
                    } else if cone_view
                        && gd.pbr_cull() == Some(crate::shader_graph::SgCull::Back)
                        && !gd.pbr_mirrored()
                        && !tess_n2.contains_key(&gd.mesh)
                        && !self.resources.deformable_gpu.is_registered(MeshId(gd.mesh))
                    {
                        let asset = snapshot.meshes.asset(MeshId(gd.mesh));
                        self.draw_cones
                            .get(gd.mesh, asset, gd.lod, gd.first_index, gd.index_count)
                    } else {
                        [0; 2]
                    };
                    records[at..at + 8].copy_from_slice(&[
                        gd.index_count,
                        0,
                        gd.first_index,
                        0,
                        0,
                        meta[0],
                        meta[1],
                        dest as u32,
                    ]);
                }
                uploads.write_buffer(
                    self.resources.cull_buffer(),
                    draw_capacity.cull_camera_graph_args_base(
                        mesh_count as u64,
                        late,
                        self.resources.instance_capacity,
                    ) * 4,
                    cluster_bytes(&records),
                );
            }
        }
        // Glass-depth: стекольные бакеты рисуются back-to-front (корректный
        // бленд наложенных слоёв и LessEqual-победитель на merged-глубине).
        // Непрозрачные/forward списки не сортируем здесь — порядок у них
        // свой (gbuffer opaque front-to-back кулисой, см. draw_list.rs).
        let variants = &self.resources.surface_variants;
        let glass_priority = |variant: usize| {
            variants
                .get(variant)
                .map_or(0, |variant| variant.glass_sort_priority)
        };
        crate::draw_list::sort_transparent_glass(
            &mut self.resources.glass_graph_draws,
            glass_priority,
        );
        crate::draw_list::sort_transparent_glass(
            &mut self.resources.planar_glass_draws,
            glass_priority,
        );
        for list in &mut self.resources.planar_slot_glass {
            crate::draw_list::sort_transparent_glass(list, glass_priority);
        }
        let visible = snapshot.glass_enabled
            && snapshot.debug_view != crate::DebugView::PathTrace
            && !self.resources.glass_graph_draws.is_empty();
        let glass_writes_depth = visible
            && self.resources.glass_graph_draws.iter().any(|draw| {
                self.resources
                    .surface_variants
                    .get(draw.variant)
                    .is_some_and(|v| v.error.is_none() && v.glass_zwrite)
            });
        self.resources
            .rt
            .prepare_glass_forward_depth(device, glass_writes_depth);
        self.resources.prepare_hybrid(
            device,
            queue,
            snapshot.transparency_mode,
            visible,
            want_hybrid && visible,
            &hybrid_keys,
        );
        // Э5 v2: ленивая сборка forward-пайплайнов вариантов — только у
        // вариантов с forward-бакетами этого кадра (compile_surface_variant
        // их не собирает). Строго после построения списков: forward_graph_
        // draws — источник истины «вариант реально рисуется forward»;
        // пассы (gbuffer masked fill, forward_lit) читают variant.forward
        // ниже по prepare.
        if trace_cull {
            trace_parts.push((
                "graph_draw_prep",
                trace_mark.elapsed().as_secs_f32() * 1000.0,
            ));
            trace_mark = Instant::now();
        }
        self.resources.ensure_forward_pipes(
            device,
            &graph_variants,
            &snapshot.fn_graphs,
            &snapshot.custom_params.layout,
        );
        // Planar-зеркальные lit-пайплайны surface-вариантов (доработка
        // отражений, Этап 8): те же источники, что у forward, скан —
        // бакеты зеркала (graph_draws ∪ forward_graph_draws). Внешний гейт
        // enabled: выключенный planar не собирает ни одного пайплайна.
        self.resources.ensure_planar_pipes(
            device,
            &graph_variants,
            &snapshot.fn_graphs,
            &snapshot.custom_params.layout,
            self.resources.planar_frame_sizes.iter().any(Option::is_some) || self.resources.probe_capture_slot >= 0,
        );
        // Теневые SG-бакеты: слоты за граф-регионом (vs_sg_shadow читает их
        // через cull-биндинг), страницы параметров — за compute-стеком.
        // Диапазоны (секция/уровень/тесс) — той же математикой, что у
        // gbuffer-бакетов: теневой дро обязан резать ту же геометрию.
        // Бакеты эмитятся чанками по GRAPH_SLOT_ENTRIES (кап слота — без
        // чанкования хвост бакета молча отрезался, см. граф-регион выше).
        let mut shadow_slot = 0usize;
        for (vi, mesh, section, key, lod, indices) in shadow_buckets.iter() {
            let asset = snapshot.meshes.asset(crate::mesh::MeshId(*mesh));
            let base_range = |level: usize| {
                if level == 0 {
                    let dynamic_section =
                        (*section != resources::WHOLE_MESH_SECTION).then_some(*section as usize);
                    if let Some(range) = self
                        .resources
                        .deformable_gpu
                        .draw_range(crate::mesh::MeshId(*mesh), dynamic_section)
                    {
                        return range;
                    }
                }
                if *section == resources::WHOLE_MESH_SECTION {
                    asset.lod_absolute_range(level)
                } else {
                    asset.lod_absolute_surface_range(level, *section as usize)
                }
                .unwrap_or((0, 0))
            };
            let (first_index, index_count) = match (tess_n2.get(mesh).copied(), *lod) {
                (Some(n2), 0) => {
                    let (f, c) = if *section == resources::WHOLE_MESH_SECTION {
                        (0u64, asset.lod_index_count(0) as u64)
                    } else {
                        asset
                            .surface_range(*section as usize)
                            .map(|(f, c)| (f as u64, c as u64))
                            .unwrap_or((0, 0))
                    };
                    ((f * n2) as u32, (c * n2) as u32)
                }
                (Some(_), l) => base_range((l as usize).saturating_sub(1)),
                (None, l) => base_range(l as usize),
            };
            let page_src: Option<&[f32]> = if resources::stock_pbr_cull(*vi).is_none() {
                let uid = self.resources.surface_variants[*vi].uid;
                page_of_entry.get(&(uid, *key)).map(|&(page, _)| page)
            } else {
                None
            };
            let chunk_size = resources::GRAPH_SLOT_ENTRIES as usize;
            for (chunk_index, chunk) in indices.chunks(chunk_size).enumerate() {
                debug_assert!(shadow_slot < draw_capacity.shadow);
                let region_slot = draw_capacity.camera + shadow_slot;
                self.graph_sources.stage_shared(
                    region_slot,
                    indices,
                    chunk_index * chunk_size,
                    chunk.len(),
                );
                let page = draw_capacity.shadow_page(shadow_slot);
                self.resources
                    .shadow_graph_draws
                    .push(resources::GraphDraw {
                        depth_faded: false,
                        probe_base: false,
                        variant: *vi,
                        mesh: *mesh,
                        byte_offset: draw_capacity.cull_shadow_graph_slot_bytes(
                            mesh_count as u64,
                            shadow_slot,
                            self.resources.instance_capacity,
                        ),
                        params_offset: resources::sg_params_page_offset(page),
                        count: chunk.len() as u32,
                        first_index,
                        index_count,
                        lod: *lod,
                        depth: 0.0,
                        glass_depth: true,
                    });
                if let Some(src) = page_src {
                    pages.write(page, src);
                }
                shadow_slot += 1;
            }
        }
        // Procedural SG shadow casters use their graph's own alpha-cutout
        // and vertex deformation pipeline (same path as authored SG meshes).
        // GPU fills shadow index lists after the host's upload belt writes.
        // Keep conservative per-tile bounds separately: the CPU region does
        // not yet contain GPU-generated Object IDs and must never be treated
        // as a live instance list when calculating per-volume shadow masks.
        let procedural_shadow_start = shadow_slot;
        let mut procedural_shadow_bounds: Vec<Option<(Vec3, f32)>> = Vec::new();
        if let Some(scatter) = crate::procedural_scatter::attached_scene(snapshot) {
            for tile in &scatter.tiles {
                let scatter_variant = &scatter.variants[tile.slots[2] as usize];
                let shader_uid = u64::from(scatter_variant.indices[2])
                    | (u64::from(scatter_variant.indices[3]) << 32);
                if shader_uid == 0 || tile.slots[1] == 0 {
                    continue;
                }
                let template = &scatter.templates[scatter_variant.indices[0] as usize];
                if template[59] <= 0.5 {
                    continue;
                }
                let graph = snapshot
                    .surface_graphs
                    .iter()
                    .find(|graph| graph.uid == shader_uid)
                    .unwrap_or_else(|| {
                        panic!(
                            "GPU scatter shadow Shader Graph {} missing from variants",
                            shader_uid
                        )
                    });
                let static_key = crate::shader_graph::ShaderGraph::static_hash_of(&graph.statics);
                let vi = *self
                    .resources
                    .surface_variant_of
                    .get(&(shader_uid, static_key))
                    .expect("GPU scatter shadow shader variant is not compiled");
                let mesh = template[64] as u32;
                let asset = snapshot.meshes.asset(crate::mesh::MeshId(mesh));
                let (first_index, index_count) = asset.lod_absolute_range(0).unwrap_or((0, 0));
                if index_count == 0 {
                    panic!("GPU scatter Shader Graph shadow mesh has no indices");
                }
                let src = page_of_entry
                    .get(&(shader_uid, graph.params_key))
                    .map(|&(page, _)| page);
                // Match the tile sphere used by camera culling. Unknown graph
                // displacement must remain fail-open for shadow correctness.
                let tile_sphere = if safe_graphs.contains(&(shader_uid, static_key)) {
                    let min = Vec3::new(
                        tile.origin_extent[0],
                        tile.height_slope[0],
                        tile.origin_extent[1],
                    );
                    let max = Vec3::new(
                        tile.origin_extent[0] + tile.origin_extent[2],
                        tile.height_slope[1],
                        tile.origin_extent[1] + tile.origin_extent[3],
                    );
                    let center = (min + max) * 0.5;
                    let radius =
                        (max - min).length() * 0.5 + template[63].max(0.0) * tile.scale_yaw[1];
                    (center.is_finite() && radius.is_finite() && radius >= 0.0)
                        .then_some((center, radius))
                } else {
                    None
                };
                let mut local = 0u32;
                while local < tile.slots[1] {
                    assert!(
                        shadow_slot < draw_capacity.shadow,
                        "GPU procedural Shader Graph shadow slots overflow"
                    );
                    let count = (tile.slots[1] - local).min(resources::GRAPH_SLOT_ENTRIES as u32);
                    let byte_offset = draw_capacity.cull_shadow_graph_slot_bytes(
                        mesh_count as u64,
                        shadow_slot,
                        self.resources.instance_capacity,
                    );
                    self.graph_sources
                        .mark_gpu(draw_capacity.camera + shadow_slot);
                    procedural_graph_spans.push(crate::procedural_scatter::ScatterGraphSpan {
                        first_object: snapshot.instances.len() as u32,
                        first_candidate: tile.slots[0] + local,
                        output_word: byte_offset / 4,
                        count,
                    });
                    let page = draw_capacity.shadow_page(shadow_slot);
                    self.resources
                        .shadow_graph_draws
                        .push(resources::GraphDraw {
                            depth_faded: false,
                            probe_base: false,
                            variant: vi,
                            mesh,
                            byte_offset,
                            params_offset: resources::sg_params_page_offset(page),
                            count,
                            first_index,
                            index_count,
                            lod: 0,
                            depth: 0.0,
                            glass_depth: true,
                        });
                    procedural_shadow_bounds.push(tile_sphere);
                    if let Some(values) = src {
                        pages.write(page, values);
                    }
                    shadow_slot += 1;
                    local += count;
                }
            }
        }
        let material_depth = |index: u32| {
            snapshot
                .instances
                .get(index as usize)
                .map(|instance| {
                    (instance.model.w_axis.truncate() - snapshot.camera.position).length_squared()
                })
                .unwrap_or(0.0)
        };
        let draw_batches = plan_material_geometry(
            &mp_buckets,
            |vi| {
                self.resources
                    .material_pass_variants
                    .get(vi)
                    .is_some_and(|variant| {
                        variant
                            .layout
                            .colors
                            .iter()
                            .any(|color| color.blend != wgpu::BlendState::REPLACE)
                    })
            },
            material_depth,
        );

        let mut mp_slot = 0usize;
        let mut mp_camera_slots = 0usize;
        let mut mp_page_of: HashMap<(usize, u64), usize> = HashMap::new();
        let mut mp_page_next = 0usize;
        'mp: for (vi, mesh, section, key, lod, indices) in draw_batches {
            let asset = snapshot.meshes.asset(crate::mesh::MeshId(mesh));
            let base_range = |level: usize| {
                if level == 0 {
                    let dynamic_section =
                        (section != resources::WHOLE_MESH_SECTION).then_some(section as usize);
                    if let Some(range) = self
                        .resources
                        .deformable_gpu
                        .draw_range(crate::mesh::MeshId(mesh), dynamic_section)
                    {
                        return range;
                    }
                }
                if section == resources::WHOLE_MESH_SECTION {
                    asset.lod_absolute_range(level)
                } else {
                    asset.lod_absolute_surface_range(level, section as usize)
                }
                .unwrap_or((0, 0))
            };
            let (first_index, index_count) = match (tess_n2.get(&mesh).copied(), lod) {
                (Some(n2), 0) => {
                    let (f, c) = if section == resources::WHOLE_MESH_SECTION {
                        (0u64, asset.lod_index_count(0) as u64)
                    } else {
                        asset
                            .surface_range(section as usize)
                            .map(|(f, c)| (f as u64, c as u64))
                            .unwrap_or((0, 0))
                    };
                    ((f * n2) as u32, (c * n2) as u32)
                }
                (Some(_), l) => base_range((l as usize).saturating_sub(1)),
                (None, l) => base_range(l as usize),
            };

            let chunk_size = resources::GRAPH_SLOT_ENTRIES as usize;
            for (chunk_index, chunk) in indices.chunks(chunk_size).enumerate() {
                if mp_slot >= resources::MAX_MATERIAL_PASS_DRAWS {
                    log::warn!(
                        "MaterialPass slots exhausted ({}): draw tail omitted",
                        resources::MAX_MATERIAL_PASS_DRAWS
                    );
                    break 'mp;
                }
                let region_slot = draw_capacity.camera + draw_capacity.shadow + mp_slot;
                self.graph_sources.stage_shared(
                    region_slot,
                    &indices,
                    chunk_index * chunk_size,
                    chunk.len(),
                );
                let page = *mp_page_of.entry((vi, key)).or_insert_with(|| {
                    let p = resources::SG_MATERIAL_PASS_PARAM_BASE + mp_page_next;
                    mp_page_next += 1;
                    p
                });
                let shader = self.resources.material_pass_variants[vi].shader;
                let page_src = page_of_entry.get(&(shader, key)).map(|&(page, _)| page);
                self.resources
                    .material_pass_draws
                    .push(resources::MaterialPassDraw {
                        variant: vi,
                        mesh,
                        byte_offset: draw_capacity.cull_material_pass_slot_bytes(
                            mesh_count as u64,
                            mp_slot,
                            self.resources.instance_capacity,
                        ),
                        params_offset: resources::sg_params_page_offset(page),
                        count: chunk.len() as u32,
                        first_index,
                        index_count,
                        lod,
                        depth: material_depth(chunk[0]),
                        camera_slot: two_phase
                            .then_some((surface_camera_slots + mp_camera_slots) as u32),
                    });
                if two_phase {
                    mp_camera_slots += 1;
                }
                if let Some(src) = page_src {
                    if page < resources::SG_PARAMS_PAGES {
                        pages.write(page, src);
                    }
                }
                mp_slot += 1;
            }
        }

        // Fullscreen MaterialPass: один синтетический slot на pass/material.
        // В slot[0] лежит репрезентативный видимый инстанс, чтобы общий
        // geometry_sg контракт продолжал давать object/material параметры;
        // сам render pass выполнит draw(3) без vertex/index buffers.
        let mut fullscreen_entries: Vec<_> = mp_fullscreen.into_iter().collect();
        fullscreen_entries.sort_by_key(|(vi, _)| {
            let v = &self.resources.material_pass_variants[*vi];
            (v.material_uid, v.order, *vi)
        });
        for (vi, (key, instance, mesh, lod)) in fullscreen_entries {
            if mp_slot >= resources::MAX_MATERIAL_PASS_DRAWS {
                log::warn!(
                    "MaterialPass-слоты исчерпаны ({}): fullscreen-хвост не нарисован",
                    resources::MAX_MATERIAL_PASS_DRAWS
                );
                break;
            }
            let region_slot = draw_capacity.camera + draw_capacity.shadow + mp_slot;
            self.graph_sources.stage(region_slot, &[instance]);

            let page = *mp_page_of.entry((vi, key)).or_insert_with(|| {
                let p = resources::SG_MATERIAL_PASS_PARAM_BASE + mp_page_next;
                mp_page_next += 1;
                p
            });
            let shader = self.resources.material_pass_variants[vi].shader;
            let page_src = page_of_entry.get(&(shader, key)).map(|&(page, _)| page);
            self.resources
                .material_pass_draws
                .push(resources::MaterialPassDraw {
                    variant: vi,
                    mesh,
                    byte_offset: draw_capacity.cull_material_pass_slot_bytes(
                        mesh_count as u64,
                        mp_slot,
                        self.resources.instance_capacity,
                    ),
                    params_offset: resources::sg_params_page_offset(page),
                    count: 1,
                    first_index: 0,
                    index_count: 0,
                    lod,
                    depth: 0.0,
                    camera_slot: None,
                });
            if let Some(src) = page_src {
                if page < resources::SG_PARAMS_PAGES {
                    pages.write(page, src);
                }
            }
            mp_slot += 1;
        }

        // Append geometry MaterialPass records to the same camera compactor.
        // Fullscreen passes have camera_slot=None and intentionally stay
        // independent of object visibility.
        if two_phase && mp_camera_slots != 0 {
            phase_header[12] = (surface_camera_slots + mp_camera_slots) as u32;
            uploads.write_buffer(
                self.resources.cull_buffer(),
                draw_capacity
                    .cull_phase_words_base(mesh_count as u64, self.resources.instance_capacity)
                    * 4,
                cluster_bytes(&phase_header),
            );
            for late in [false, true] {
                let mut records =
                    vec![0u32; mp_camera_slots * resources::CULL_ARGS_STRIDE as usize];
                for gd in self
                    .resources
                    .material_pass_draws
                    .iter()
                    .filter(|draw| draw.camera_slot.is_some())
                {
                    let camera_slot = gd.camera_slot.expect("filtered material pass camera slot");
                    let local = camera_slot as usize - surface_camera_slots;
                    let at = local * resources::CULL_ARGS_STRIDE as usize;
                    let source = u64::from(gd.byte_offset) / 4;
                    let dest = draw_capacity.cull_camera_graph_list_base(
                        mesh_count as u64,
                        late,
                        self.resources.instance_capacity,
                    ) + u64::from(camera_slot) * resources::GRAPH_SLOT_ENTRIES;
                    // MaterialPass can deform the surface; never use a rest-pose cone.
                    let meta = if late {
                        [0; 2]
                    } else {
                        super::draw_cones::source_count_lod(source as u32, gd.count, gd.lod)
                    };
                    records[at..at + 8].copy_from_slice(&[
                        gd.index_count,
                        0,
                        gd.first_index,
                        0,
                        0,
                        meta[0],
                        meta[1],
                        dest as u32,
                    ]);
                }
                uploads.write_buffer(
                    self.resources.cull_buffer(),
                    (draw_capacity.cull_camera_graph_args_base(
                        mesh_count as u64,
                        late,
                        self.resources.instance_capacity,
                    ) + surface_camera_slots as u64 * resources::CULL_ARGS_STRIDE)
                        * 4,
                    cluster_bytes(&records),
                );
            }
        }

        // Reads собираются только после draw-list: так внешний custom target,
        // производитель которого в этом кадре не рисуется/не скомпилировался,
        // не может молча отдать содержимое старого кадра из target-cache.
        self.resources.build_material_pass_groups(device);
        // The free graph must see the current list of valid draws and stored outputs,
        // not an allocation left in the 120-frame material-target cache.
        if snapshot.free_light.is_some() || !snapshot.free_compute.is_empty() {
            let pre = self
                .stages
                .iter()
                .position(|stage| stage.name == "material_passes_pre_light");
            let runs_before = |consumer: &str| {
                pre.zip(self.stages.iter().position(|s| s.name == consumer))
                    .is_some_and(|(writer, reader)| writer < reader)
            };
            let enabled = snapshot.debug_view != crate::debug_view::DebugView::PathTrace
                && !crate::passes::gbuffer::override_mode(snapshot.debug_view.mode())
                && super::encode_plan::stage_skip(
                    snapshot.debug_view,
                    Some(RuntimeKey::SgSkip.text().as_ref()),
                    "material_passes_pre_light",
                )
                .is_none()
                && (snapshot.free_light.is_none() || runs_before("deferred_light"))
                && (snapshot.free_compute.is_empty() || runs_before("ssao"));
            self.resources.publish_material_targets(enabled);
        }
        self.resources.ensure_free_light(
            device,
            queue,
            snapshot.free_light.as_ref(),
            &snapshot.textures,
            &snapshot.textures_data,
        );
        // Свободные compute-графы (SG21d): стек SG15-стиля.
        self.resources.ensure_free_compute(
            device,
            queue,
            &snapshot.free_compute,
            &snapshot.textures,
            &snapshot.textures_data,
        );
        self.last_prep_breakdown.graph_instances = self
            .resources
            .graph_draws
            .iter()
            .chain(self.resources.glass_graph_draws.iter())
            .chain(self.resources.forward_graph_draws.iter())
            .map(|draw| draw.count)
            .sum();
        self.last_prep_breakdown.shadow_graph_instances = self
            .resources
            .shadow_graph_draws
            .iter()
            .map(|draw| draw.count)
            .sum();
        // Particle host: фиксированная страница на систему; bind group
        // получает её dynamic offset во время sorted-run dispatch.
        for d in &snapshot.particles.draws {
            if d.shader == 0 {
                continue;
            }
            let Some(src) = page_of_entry
                .get(&(d.shader, d.sg_params_key))
                .map(|&(page, _)| page)
            else {
                continue;
            };
            let p = resources::SG_PARTICLE_PARAM_BASE + d.system as usize;
            if p < resources::SG_PARAMS_PAGES {
                pages.write(p, src);
            }
        }
        for (i, g) in snapshot
            .post_graphs
            .iter()
            .enumerate()
            .take(resources::SG_POST_PARAM_PAGES)
        {
            let p = resources::MAX_GRAPH_DRAWS + i;
            pages.write(p, &g.params_page);
        }
        // Sky has its own page, after the post and compute regions.
        if let Some(g) = snapshot.sky_source.graph() {
            let p = resources::SG_SKY_PARAM_PAGE;
            pages.write(p, &g.params_page);
        }
        // Стек compute-графов (SG15): страницы сразу за пост-цепочкой.
        for (i, g) in snapshot
            .compute_graphs
            .iter()
            .enumerate()
            .take(resources::MAX_SG_COMPUTE_STACK)
        {
            let p = resources::MAX_GRAPH_DRAWS + resources::SG_POST_PARAM_PAGES + i;
            pages.write(p, &g.params_page);
        }
        for range in pages.finish(!graph_dirty_upload) {
            uploads.write_buffer(
                self.resources.graph_params_buffer(),
                (range.start * std::mem::size_of::<f32>()) as u64,
                f32_bytes(&pages.words[range.clone()]),
            );
            self.last_prep_breakdown.graph_upload_bytes += (range.len() * 4) as u64;
            self.last_prep_breakdown.graph_upload_ranges += 1;
        }
        self.graph_pages = pages;

        let graph_offset = resources::cull_graph_words_base(graph_layout.0, graph_layout.1) * 4;
        if !graph_dirty_upload {
            self.graph_sources.force_full_upload();
        }
        self.last_prep_breakdown.graph_source_compared_words = self.graph_sources.compared_words;
        for (start, words) in self.graph_sources.dirty_regions() {
            uploads.write_buffer(
                self.resources.cull_buffer(),
                graph_offset + start as u64 * 4,
                cluster_bytes(words),
            );
            let bytes = (words.len() * 4) as u64;
            self.last_prep_breakdown.graph_source_upload_bytes += bytes;
            self.last_prep_breakdown.graph_source_upload_ranges += 1;
            self.last_prep_breakdown.graph_upload_bytes += bytes;
            self.last_prep_breakdown.graph_upload_ranges += 1;
        }
        // Слоты фильтра vs_shadow: слот m = mesh m (identity), по 64 слова —
        // пишутся один раз на размер библиотеки.
        if self.shadow_ids_written < mesh_count {
            let mut ids = vec![0u32; mesh_count * 64];
            for (m, slot) in ids.chunks_exact_mut(64).enumerate() {
                slot[0] = m as u32;
            }
            uploads.write_buffer(self.resources.shadow_mesh_ids(), 0, cluster_bytes(&ids));
            self.shadow_ids_written = mesh_count;
        }

        // Отсев кастеров теней (38c): VP объёмов + заголовок + indirect-
        // аргументы shadow_cull-буфера. Списки и instanceCount пишет
        // cs_shadow_cull (обнуление счётчиков — здесь, как у cull-буфера).
        // Объёмы: каскады CSM + грани точечных (38d), слоты подряд 0..N.
        let cascade_count = csm.len().min(resources::MAX_SHADOW_VOLUMES as usize);
        // Отбор огней тот же, что в упаковке юниформа света (чистая функция).
        let shadow_sel = point_shadow_selection(snapshot);
        let face_count = shadow_sel.len() * POINT_FACE_FACES;
        let volumes = (cascade_count + face_count).min(resources::MAX_SHADOW_VOLUMES as usize);
        let mut vps = vec![0.0f32; (resources::MAX_SHADOW_VOLUMES * 16) as usize];
        for (v, c) in csm.iter().take(cascade_count).enumerate() {
            vps[v * 16..v * 16 + 16].copy_from_slice(&c.view_proj.to_cols_array());
        }
        // Матрицы граней и слоты огней — [позиция, 1/радиус]. Оба региона
        // заливаются ПО ОДНОЙ записи на буфер: каждый uploads.write_buffer
        // стоит ~1 мс, 72 записи граней съедали ~90 мс/кадр (6 FPS при
        // ≥6 огнях с cast_shadows).
        // Слот VP — 256 Б (= 64 f32, шаг биндинга под-диапазонов), матрица
        // в начале слота; весь буфер заливается одной записью.
        let mut face_vps = vec![0.0f32; crate::csm::POINT_FACE_TOTAL * 64];
        let sel_slots = mesh_count.max(1);
        let mut face_ids = vec![0u32; face_count * sel_slots * 64];
        for (k, &li) in shadow_sel.iter().enumerate() {
            let light = &snapshot.lights[li];
            let radius = light.radius.max(0.05);
            let words = [
                light.position.x.to_bits(),
                light.position.y.to_bits(),
                light.position.z.to_bits(),
                (1.0 / radius).to_bits(),
            ];
            for f in 0..POINT_FACE_FACES {
                let face = k * POINT_FACE_FACES + f;
                let vp = point_face_vp(light.position, f, radius);
                face_vps[face * 64..face * 64 + 16].copy_from_slice(&vp.to_cols_array());
                let slot = face * sel_slots * 64;
                for cell in face_ids[slot..slot + sel_slots * 64].chunks_exact_mut(64) {
                    cell[..4].copy_from_slice(&words);
                }
                let v = cascade_count + face;
                if v < resources::MAX_SHADOW_VOLUMES as usize {
                    vps[v * 16..v * 16 + 16].copy_from_slice(&vp.to_cols_array());
                }
            }
        }
        // Теневые слоты: по мешу реальные секции (кап 128) + whole-слот;
        // префикс section_base идёт в заголовок буфера, тот же маппинг
        // повторяют cs_shadow_cull и теневые пассы. Буфер растёт по точному
        // итогу: отбрасывать/объединять секции нельзя из-за разных alpha-материалов.
        // Ensure обязан предшествовать uploads: рост пересоздаёт буферы и группы.
        let mesh_slots = (0..mesh_count).map(|m| {
            let asset = snapshot.meshes.asset(MeshId(m as u32));
            resources::shadow_mesh_slots(asset.surface_count())
        });
        let (section_base, total_slots) = resources::shadow_section_bases(mesh_slots);
        // Shadow visibility and all per-volume lists remain GPU-generated.
        // Capacity populations change only when the instance journal reports
        // mesh/material/cast eligibility changes. Camera movement must not
        // trigger a full CPU caster traversal.
        let mut slot_counts = self
            .shadow_caster_counts
            .update(
                &snapshot.instances[..snapshot
                    .instances
                    .len()
                    .min(self.resources.instance_capacity as usize)],
                &section_base,
                snapshot.foliage.instance_changes(&snapshot.instances),
            )
            .to_vec();
        if let Some(scatter) = crate::procedural_scatter::attached_scene(snapshot) {
            for tile in &scatter.tiles {
                let variant = &scatter.variants[tile.slots[2] as usize];
                let template = &scatter.templates[variant.indices[0] as usize];
                if template[59] <= 0.5 {
                    continue;
                }
                let mesh = template[64] as usize;
                assert!(
                    mesh + 1 < section_base.len(),
                    "GPU shadow caster mesh out of range"
                );
                // Procedural tiles use whole-mesh geometry, never CPU mesh
                // section buckets. The final per-mesh slot is the whole mesh.
                let whole_slot = section_base[mesh + 1] as usize - 1;
                slot_counts[whole_slot] = slot_counts[whole_slot]
                    .checked_add(tile.slots[1])
                    .expect("procedural scatter shadow list capacity overflow");
            }
        }
        let (slot_prefix, max_binding_words) = resources::shadow_list_prefix(&slot_counts);
        let volume_list_words = u64::from(*slot_prefix.last().unwrap_or(&0));
        if trace_cull {
            trace_parts.push((
                "forward_shadow_plan",
                trace_mark.elapsed().as_secs_f32() * 1000.0,
            ));
            trace_mark = Instant::now();
        }
        self.resources.ensure_shadow_cull_capacity(
            device,
            mesh_count as u64,
            total_slots as u64,
            volume_list_words,
            max_binding_words,
        );
        let live_draw_pairs = resources::shadow_live_pairs(&section_base, &slot_counts);
        uploads.write_buffer(
            self.resources.point_face_vp_buffer(),
            0,
            f32_bytes(&face_vps),
        );
        // Нет кастующих огней — ids-регион пуст, запись пропускается.
        if !face_ids.is_empty() {
            uploads.write_buffer(self.resources.point_face_ids(), 0, cluster_bytes(&face_ids));
        }
        // Normalize all six planes ONCE on the CPU. The GPU culler now
        // does only six plane-dot tests per instance/volume (no per-object
        // matrix unpack or vector normalization). Reuse the same frustums for
        // conservative SG shadow-batch rejection below.
        let shadow_frustums: Vec<_> = (0..volumes)
            .map(|v| {
                let matrix: &[f32; 16] = vps[v * 16..v * 16 + 16]
                    .try_into()
                    .expect("shadow matrix width");
                crate::passes::cull::Frustum::from_view_proj(Mat4::from_cols_array(matrix))
            })
            .collect();
        let mut plane_data = vec![0.0f32; (resources::SHADOW_CULL_PLANE_BUFFER_SIZE / 4) as usize];
        for (v, frustum) in shadow_frustums.iter().enumerate() {
            for (p, plane) in frustum.planes().iter().enumerate() {
                let at = (v * 6 + p) * 4;
                plane_data[at..at + 4].copy_from_slice(&plane.to_array());
            }
        }
        uploads.write_buffer(
            self.resources.shadow_volume_vps(),
            0,
            f32_bytes(&plane_data),
        );
        // Independent foliage shadow-volume culling. It consumes the same
        // conservative normalized planes as cs_shadow_cull, emits per-Object
        // 40-volume masks on the GPU, then lets the existing indirect
        // compaction skip rejected leaves and fully-inside per-object tests.
        // Changes to the main camera's density/culling never affect shadows.
        let active_instances = snapshot
            .instances
            .len()
            .min(self.resources.instance_capacity as usize);
        let shadow_ready = {
            let resource = &mut self.resources;
            let (gpu, planes, pipeline) = (
                &mut resource.foliage_gpu,
                &resource.shadow_volume_vps,
                &resource.shadow_cull_pipeline,
            );
            gpu.prepare_gpu_shadow(
                device,
                pipeline,
                planes,
                active_instances,
                volumes as u32,
                |buffer, offset, data| uploads.write_buffer(buffer, offset, data),
            )
        };
        if shadow_ready {
            self.last_prep_breakdown.foliage.gpu_cull_dispatches += 4;
            self.last_prep_breakdown.foliage.resident_bytes =
                self.resources.foliage_gpu.resident_bytes();
        }
        // Only active shadow volumes consume indirect slots this frame.
        // The GPU allocation and list-base ABI still reserve MAX_VOLUMES;
        // writing the inactive tail every frame needlessly allocates/zeros
        // and uploads many slots (especially scenes with few point lights).
        // Header volume_count is updated first and guards all GPU reads.
        let mut shadow_args = vec![
            0u32;
            resources::shadow_args_base(mesh_count as u64, total_slots as u64)
                as usize
                + (volumes.max(1) as u64 * total_slots.max(1) as u64 * resources::CULL_ARGS_STRIDE)
                    as usize
        ];
        shadow_args[0] = volumes as u32;
        shadow_args[1] = crate::procedural_scatter::total_instance_slots(snapshot)
            .min(self.resources.instance_capacity as usize) as u32;
        shadow_args[2] = mesh_count as u32;
        shadow_args[3] = total_slots;
        shadow_args[resources::shadow_section_base_word(0) as usize
            ..resources::shadow_section_base_word(mesh_count as u64) as usize + 1]
            .copy_from_slice(&section_base);
        let prefix_start = resources::shadow_slot_prefix_word(mesh_count as u64, 0) as usize;
        shadow_args[prefix_start..prefix_start + slot_prefix.len()].copy_from_slice(&slot_prefix);
        // Уровень дро per (объём, слот): каскад CSM — как у gbuffer (0 =
        // тесселированный слот тесс-меша), грани точечных — 255 = принудительно
        // БАЗОВЫЙ LOD0 (тонкая плотность ×6 граней — вершинный расход v2;
        // читается shadow.rs при выборе буферов).
        let mut slot_lod = vec![255u8; volumes * total_slots.max(1) as usize];
        // Аргументы per (объём, слот): АБСОЛЮТНЫЙ диапазон (секция, уровень)
        // (41c + 49f). Уровень per (объём, меш): каскад CSM — по дальней
        // границе (тени низкочастотны, коарс допустим), грани точечных —
        // LOD0 (объекты у огня близкие). Один диапазон на слот — все
        // инстансы слота рисуются одним уровнем. Секции без диапазона —
        // indexCount 0 (дро no-op); whole-слот — весь уровень меша.
        let tan_half_fov = 1.0 / snapshot.camera.proj.to_cols_array()[5];
        // Six point-light faces are costly for dense grass. Use the existing
        // low-poly blade LOD instead of defaulting every point face to LOD0.
        // Can be set to zero for a before/after benchmark.
        let point_grass_shadow_lod: usize = RuntimeKey::GrassPointShadowLod
            .integer()
            .expect("point grass shadow LOD") as usize;
        // Each point-shadow cubemap face uses the same base mesh ranges and
        // LOD policy. Only GPU visibility differs per face. Build the first
        // face's indirect slot geometry once, then copy its template for the
        // other faces rather than repeating mesh/section/LOD lookups (up to
        // 36 faces). Camera cascades still compute their own per-split LOD.
        let first_point_face = csm.len().min(volumes);
        let shadow_row_words = total_slots as usize * resources::CULL_ARGS_STRIDE as usize;
        for v in 0..volumes {
            if v > first_point_face {
                let from = resources::shadow_args_slot(
                    first_point_face as u64,
                    0,
                    mesh_count as u64,
                    total_slots as u64,
                ) as usize;
                let to =
                    resources::shadow_args_slot(v as u64, 0, mesh_count as u64, total_slots as u64)
                        as usize;
                shadow_args.copy_within(from..from + shadow_row_words, to);
                let lod_from = first_point_face * total_slots as usize;
                slot_lod.copy_within(
                    lod_from..lod_from + total_slots as usize,
                    v * total_slots as usize,
                );
                continue;
            }
            let is_cascade = csm.get(v).is_some();
            let split_far = csm.get(v).map(|c| c.split_far);
            for m in 0..mesh_count {
                let asset = snapshot.meshes.asset(MeshId(m as u32));
                let tess = self.resources.tess_state(MeshId(m as u32));
                let count = asset.lod_count();
                let lod = if !snapshot.lod_enabled || count <= 1 {
                    0
                } else if let Some(far) = split_far {
                    // Оценка экранного радиуса по радиусу сферы ассета
                    // (масштаб инстансов неизвестен на CPU — берём радиус
                    // как есть; коарс тени на дальних каскадах приемлем).
                    let r_screen = asset.bounds_radius / (far * tan_half_fov + 1e-6);
                    select_lod_level(r_screen, count, snapshot.lod_bias, 0)
                } else if m as u32 == MeshId::BLADE.0 {
                    point_grass_shadow_lod.min(count.saturating_sub(1))
                } else {
                    0
                };
                // Каскадный LOD0 тесс-меша использует effective-буферы;
                // остальные каскадные уровни — baked k−1. Point-light
                // faces use base buffers, but grass may use cheap LOD2.
                let range = |surface: Option<usize>| -> (u32, u32) {
                    if lod == 0 {
                        if let Some(range) = self
                            .resources
                            .deformable_gpu
                            .draw_range(MeshId(m as u32), surface)
                        {
                            return range;
                        }
                    }
                    match (tess, is_cascade, lod) {
                        (Some(st), true, 0) => {
                            let n2 = st.effective_n2;
                            let (f, c) = match surface {
                                None => (0u64, asset.lod_index_count(0) as u64),
                                Some(si) => asset
                                    .surface_range(si)
                                    .map(|(f, c)| (f as u64, c as u64))
                                    .unwrap_or((0, 0)),
                            };
                            (
                                (f * n2).min(u32::MAX as u64) as u32,
                                (c * n2).min(u32::MAX as u64) as u32,
                            )
                        }
                        (Some(_), true, l) => match surface {
                            None => asset
                                .lod_absolute_range((l as usize).saturating_sub(1))
                                .unwrap_or((0, 0)),
                            Some(si) => asset
                                .lod_absolute_surface_range((l as usize).saturating_sub(1), si)
                                .unwrap_or((0, 0)),
                        },
                        _ => match surface {
                            None => asset.lod_absolute_range(lod as usize).unwrap_or((0, 0)),
                            Some(si) => asset
                                .lod_absolute_surface_range(lod as usize, si)
                                .unwrap_or((0, 0)),
                        },
                    }
                };
                let slot_lod_value = if is_cascade { lod as u8 } else { 255 };
                let base = section_base[m as usize];
                // Реальные секции меша в слотах base..whole, whole-слот —
                // весь уровень (whole-mesh кастеры и секции сверх капа).
                let real = section_base[m as usize + 1] - base - 1;
                for s in 0..real {
                    let slot = (base + s) as usize;
                    slot_lod[v * total_slots as usize + slot] = slot_lod_value;
                    let args = resources::shadow_args_slot(
                        v as u64,
                        slot as u64,
                        mesh_count as u64,
                        total_slots as u64,
                    ) as usize;
                    let (first, count) = range(Some(s as usize));
                    shadow_args[args] = count;
                    shadow_args[args + 2] = first;
                }
                let whole_slot = (base + real) as usize;
                slot_lod[v * total_slots as usize + whole_slot] = slot_lod_value;
                let whole = resources::shadow_args_slot(
                    v as u64,
                    whole_slot as u64,
                    mesh_count as u64,
                    total_slots as u64,
                ) as usize;
                let (first, count) = range(None);
                shadow_args[whole] = count;
                shadow_args[whole + 2] = first;
            }
        }
        // SG draw chunks are built once and shared by up to 40 shadow
        // volumes. For safe static geometry skip entire draw chunks whose
        // union bounds do not intersect a cascade or point-face frustum.
        // Deforming Shader Graphs are deliberately not culled on CPU.

        self.resources.shadow_graph_volume_mask.clear();
        debug_assert_eq!(
            self.resources.shadow_graph_draws.len() - procedural_shadow_start,
            procedural_shadow_bounds.len(),
        );
        for (draw_index, gd) in self.resources.shadow_graph_draws.iter().enumerate() {
            let sphere = if draw_index >= procedural_shadow_start {
                // Procedural IDs do not exist on CPU; their GPU scatter runs
                // after the upload, so reading region here would both scan
                // hundreds of thousands of invalid entries and produce an
                // incorrect mask from the default zero-filled indices.
                procedural_shadow_bounds[draw_index - procedural_shadow_start]
            } else {
                let ids = self
                    .graph_sources
                    .slot(draw_capacity.camera + draw_index, gd.count as usize);
                shadow_graph_bounds(ids, &snapshot.instances, &self.frame_bounds, &safe_graphs)
            };
            self.resources
                .shadow_graph_volume_mask
                .push(shadow_graph_volume_mask(sphere, &shadow_frustums));
        }

        self.resources.set_shadow_slot_lod(slot_lod);
        uploads.write_buffer(
            self.resources.shadow_cull_buffer(),
            0,
            cluster_bytes(&shadow_args),
        );
        self.resources.set_frame_shadow_slots(
            section_base,
            total_slots as u64,
            slot_prefix,
            live_draw_pairs,
        );
        if !procedural_graph_spans.is_empty() {
            let first_object = snapshot.instances.len() as u32;
            let object_capacity = self.resources.instance_capacity;
            let cull_buffer = self.resources.cull_buffer();
            let generator = self
                .scatter_gpu
                .as_mut()
                .expect("procedural SG generator must be initialized before cull preparation");
            // FrameUploads first writes the CPU cull/header/pipeline slots,
            // then generates only the procedural graph index ranges on GPU.
            uploads.encode_after_upload(device, |encoder| {
                generator
                    .encode_graph_slots(
                        device,
                        queue,
                        encoder,
                        cull_buffer,
                        first_object,
                        object_capacity,
                        &procedural_graph_spans,
                    )
                    .unwrap_or_else(|error| {
                        panic!("GPU procedural Shader Graph draw-list preparation failed: {error}")
                    });
            });
        }
        if trace_cull {
            trace_parts.push((
                "shadow_gpu_setup",
                trace_mark.elapsed().as_secs_f32() * 1000.0,
            ));
            eprintln!(
                "CULL_PARTS {}",
                trace_parts
                    .iter()
                    .map(|(label, ms)| format!("{label}={ms:.3}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
        super::planar_cull::prepare(
            &mut self.resources, device, uploads, snapshot,
            eligibility_offset / 4, cpu_instance_slots, safe_graphs,
        );
        Ok(())
    }

    /// Неизменяемый срез рендерера для кодирования диапазона стадий (этап 4):
    /// всё, что нужно пассам, кроме частей, не являющихся `Sync` (в `GpuTimer`
    /// живёт `mpsc::Receiver`). Диапазоны делят срез по ссылке.
    pub(crate) fn range_encoder<'a>(
        &'a self,
        gpu_active: bool,
        post_plan: &'a crate::post_chain::PostFramePlan,
    ) -> RangeEncoder<'a> {
        RangeEncoder {
            stages: &self.stages,
            post_plan,
            resources: &self.resources,
            frame_index: self.frame_index,
            shadow_point_faces: self.shadow_point_faces,
            shadow_cascade_count: self.shadow_cascade_count,
            contact_async: false,
            dither_async: false,
            compute_timestamps: false,
            gpu_timer: if gpu_active {
                self.gpu_timer.as_ref().map(|t| t.frame_view())
            } else {
                None
            },
        }
    }

    /// Кодирование кадра по плану: N диапазонов стадий, один submit у
    /// вызывающего — буферы в каноническом порядке. Сайд-эффекты диапазонов
    /// применяются здесь в каноническом порядке; отчёты сливаются по
    /// индексу стадии; хвост GPU-таймера (resolve/copy) уходит в последний
    /// буфер кадра (`begin_map` — после submit, у владельца).
    ///
    /// `compute: Some(_)` — native async путь: сегмент [`SegmentKind::Compute`]
    /// (ssao) кодируется в `ComputeCommandEncoder` и возвращается отдельно в
    /// [`EncodedFrame::compute`]; остальные диапазоны — обычные graphics CB.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn encode_frame_ranges(
        &mut self,
        device: &Device,
        queue: &Queue,
        snapshot: &RenderSnapshot,
        target: &TextureView,
        internal_size: (u32, u32),
        render_scale: f32,
        scene_changed: bool,
        reset_post_history: bool,
        plan: &EncodePlan,
        schedule: Option<&FrameSchedule>,
        compute: Option<&wgpu::ComputeQueue>,
    ) -> EncodedFrame {
        let ranges_started = Instant::now();
        let defer_pyramids = self.resources.oit_hdr_mips.enabled
            && self.resources.oit_hdr_mips.certified
            && snapshot.glass_enabled
            && snapshot.debug_view != crate::DebugView::PathTrace
            && snapshot.instances.iter().any(|i| i.transparent)
            // Particle Shader Graph (including CustomExpr) can bind the full
            // scene_color chain, so only builtin particles are certified.
            && (!snapshot.particles_enabled
                || snapshot.particles.draws.iter().all(|draw| draw.shader == 0))
            && crate::passes::forward::hdr_mips::snapshot_survives_frame(
                self.stages
                    .iter()
                    .zip(&plan.skips)
                    .filter(|(_, skip)| skip.is_none())
                    .map(|(stage, _)| stage.name),
            );
        let generation = self.resources.rt_size_generation();
        self.resources
            .oit_hdr_mips
            .begin_frame(generation, defer_pyramids);
        // Число граней считает та же чистая функция, что и CPU-запись кадра;
        // пассы читают его из FrameContext (одинаково во всех диапазонах).
        self.shadow_point_faces = point_shadow_selection(snapshot).len() * POINT_FACE_FACES;
        let timestamp_requested = crate::gpu_timer::gpu_timing_enabled();
        let gpu_active = self
            .gpu_timer
            .as_ref()
            .is_some_and(|timer| timestamp_requested || timer.used_slots() > 0);
        let timestamp_supported = self.gpu_timer.is_some();
        let mut timestamp_status = if !timestamp_supported {
            "unavailable"
        } else if !gpu_active {
            "disabled"
        } else {
            "no_pairs"
        };
        let origin = (self.profiler_stream_id, self.frame_index);
        let prep_pairs = std::mem::take(&mut self.gpu_prep_pairs);
        let last = plan.len().saturating_sub(1);
        // Индекс compute-сегмента в plan.ranges (split-план строится ровно по
        // сегментам расписания). Без compute-очереди/расписания — None.
        let compute_range = match (compute, schedule) {
            (Some(_), Some(schedule)) => schedule
                .segments
                .iter()
                .position(|s| s.kind == SegmentKind::Compute),
            _ => None,
        };

        let dither_async = compute_range.is_some()
            && schedule.is_some_and(|s| {
                s.segments
                    .iter()
                    .any(|segment| segment.label == "compute_dither")
            });
        let contact_async = compute_range.is_some()
            && !dither_async
            && self.resources.contact_shadows.async_ready()
            && RuntimeKey::ContactAsync.enabled()
            && ["depth_pyramid", "shadow_taa", "deferred_light"]
                .into_iter()
                .all(|name| {
                    self.stages
                        .iter()
                        .position(|stage| stage.name == name)
                        .is_some_and(|index| plan.skips[index].is_none())
                });

        let post_plan = crate::post_chain::PostFramePlan::new(
            &self.stages,
            &plan.skips,
            snapshot,
            &self.resources,
            reset_post_history,
        );
        crate::resources::dither_camera::DitherCamera::bind(
            &mut self.resources,
            device,
            self.frame_index,
            !post_plan.before_taa.is_empty(),
        );
        let mut encoded: Vec<EncodedRange> = Vec::with_capacity(plan.len());
        // Таймерный хвост отдельным буфером — только у параллельного энкода:
        // курсор пар финален лишь после join всех диапазонов.
        let mut timer_tail: Option<CommandBuffer> = None;
        self.last_encode_breakdown.range_setup_ms = ranges_started.elapsed().as_secs_f32() * 1000.0;
        self.last_encode_breakdown.encode_ranges = plan.len();
        self.last_encode_breakdown.encode_parallel = plan.parallel;

        if plan.parallel {
            // Native compute-сегмент несовместим с параллельным планом:
            // split-путь всегда sequential (parallel=false).
            debug_assert!(compute_range.is_none());
            let ranges = &plan.ranges;
            let (results, spawn_ms, join_ms) = {
                let renderer = self.range_encoder(gpu_active, &post_plan);
                let view = &renderer;
                std::thread::scope(|scope| {
                    // Первый диапазон кодирует сам рендер-поток — он не простаивает.
                    let start = Instant::now();
                    let mut handles = Vec::with_capacity(ranges.len().saturating_sub(1));
                    for (i, range) in ranges.iter().enumerate().skip(1) {
                        let range = range.clone();
                        handles.push(scope.spawn(move || {
                            let label = format!("graphon frame range {i}");
                            view.encode_range_into_buffer(
                                plan,
                                range,
                                device,
                                queue,
                                snapshot,
                                target,
                                internal_size,
                                render_scale,
                                scene_changed,
                                &label,
                            )
                        }));
                    }
                    let spawn_ms = start.elapsed().as_secs_f32() * 1000.0;
                    let mut out = Vec::with_capacity(ranges.len());
                    if let Some(first) = ranges.first() {
                        out.push(renderer.encode_range_into_buffer(
                            plan,
                            first.clone(),
                            device,
                            queue,
                            snapshot,
                            target,
                            internal_size,
                            render_scale,
                            scene_changed,
                            "graphon frame range 0",
                        ));
                    }
                    // Panic воркера всплывает здесь: частичного submit не будет
                    // (submit делает вызывающий после возврата всех буферов).
                    let start = Instant::now();
                    for handle in handles {
                        out.push(
                            handle
                                .join()
                                .expect("энкод диапазона стадий паникнул — кадр не отправлен"),
                        );
                    }
                    let join_ms = start.elapsed().as_secs_f32() * 1000.0;
                    (out, spawn_ms, join_ms)
                })
            };
            self.last_encode_breakdown.encoder_spawn_ms = spawn_ms;
            self.last_encode_breakdown.encoder_join_ms = join_ms;
            for (i, (range, timing)) in results.into_iter().enumerate() {
                self.last_encode_breakdown.record_encoder_range(i, timing);
                encoded.push(range);
            }
            if let Some(timer) = self.gpu_timer.as_mut().filter(|_| gpu_active) {
                if let Some(status) = timer.skip_uncollectable_frame() {
                    timestamp_status = status;
                } else {
                    let start = Instant::now();
                    let mut encoder =
                        device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("graphon frame timer tail"),
                        });
                    self.last_encode_breakdown.encoder_create_ms +=
                        start.elapsed().as_secs_f32() * 1000.0;
                    let start = Instant::now();
                    let keys = frame_pass_keys(&encoded, &plan.ranges, prep_pairs);
                    timestamp_status = timer.finish_frame_tagged(&mut encoder, keys, Some(origin));
                    self.last_encode_breakdown.timer_finish_ms +=
                        start.elapsed().as_secs_f32() * 1000.0;
                    let start = Instant::now();
                    timer_tail = Some(encoder.finish());
                    let elapsed = start.elapsed().as_secs_f32() * 1000.0;
                    self.last_encode_breakdown.encoder_timer_tail_finish_ms = elapsed;
                    self.last_encode_breakdown.encoder_finish_ms += elapsed;
                }
            }
        } else {
            let mut pair_keys = prep_pairs;
            let split_taa = compute_range.filter(|_| dither_async).map(|i| plan.ranges[i].start);
            let mut taa_occurrences = std::collections::HashMap::new();
            let mut append_keys = |keys: &mut crate::render_graph::PassPairKeys, report: &crate::render_graph::FrameReport| {
                if let Some(stage) = split_taa {
                    keys.extend(report.pair_keys_continuing_stage(stage, &mut taa_occurrences));
                } else {
                    keys.extend(report.pair_keys());
                }
            };
            let join_pair =
                if gpu_active && !dither_async && compute_range.is_some_and(|c| c + 1 < last) {
                    self.gpu_timer.as_ref().and_then(|timer| {
                        let view = timer.frame_view();
                        let pair = crate::gpu_timer::alloc_pair(view.cursor, view.capacity)?;
                        pair_keys.push((
                            pair,
                            crate::render_graph::PassKey {
                                stage: crate::gpu_timer::PREP_STAGE,
                                label: crate::gpu_timer::ASYNC_GRAPHICS_JOIN_GAP.to_owned(),
                                occurrence: 0,
                            },
                        ));
                        Some(pair)
                    })
                } else {
                    None
                };
            for (i, range) in plan.ranges.iter().enumerate() {
                // Native compute-сегмент: отдельный ComputeCommandEncoder.
                if Some(i) == compute_range {
                    let mut renderer = self.range_encoder(gpu_active, &post_plan);
                    renderer.contact_async = contact_async;
                    renderer.dither_async = dither_async;
                    renderer.compute_timestamps =
                        gpu_active && graphon_gfx::native_compute_timestamps(device);
                    let (range, timing) = renderer.encode_compute_range(
                        plan,
                        range.clone(),
                        compute.expect("compute_range без compute queue"),
                        queue,
                        snapshot,
                        target,
                        internal_size,
                        render_scale,
                        scene_changed,
                        &format!("graphon frame compute range {i}"),
                    );
                    if gpu_active {
                        append_keys(&mut pair_keys, range.report());
                    }
                    self.last_encode_breakdown.record_encoder_range(i, timing);
                    encoded.push(range);
                    continue;
                }
                let encoder_create_start = Instant::now();
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some(&format!("graphon frame range {i}")),
                });
                let create_ms = encoder_create_start.elapsed().as_secs_f32() * 1000.0;
                if i == last {
                    if let (Some(pair), Some(timer)) = (join_pair, self.gpu_timer.as_ref()) {
                        crate::gpu_timer::write_join_stamp(
                            timer.frame_view(),
                            &mut encoder,
                            pair,
                            true,
                        );
                    }
                }
                let stage_loop_start = Instant::now();
                let mut renderer = self.range_encoder(gpu_active, &post_plan);
                renderer.contact_async = contact_async;
                renderer.dither_async = dither_async;
                let (report, effects) = renderer.encode_stage_range(
                    plan,
                    range.clone(),
                    &mut encoder,
                    queue,
                    snapshot,
                    target,
                    internal_size,
                    render_scale,
                    scene_changed,
                );
                let record_ms = stage_loop_start.elapsed().as_secs_f32() * 1000.0;
                // D0 (graphics prefix) пишет shared-входы; в конце переводим
                // их в тот же RESOURCE, что выставит C0 — до fan-out.
                if compute_range.is_some() && !dither_async && i == 0 {
                    stabilize_shared_read_layouts(&mut encoder, &self.resources.rt);
                }
                if i + 1 == last {
                    if let (Some(pair), Some(timer)) = (join_pair, self.gpu_timer.as_ref()) {
                        crate::gpu_timer::write_join_stamp(
                            timer.frame_view(),
                            &mut encoder,
                            pair,
                            false,
                        );
                    }
                }
                if gpu_active {
                    append_keys(&mut pair_keys, &report);
                }
                // Хвост таймера — в последнем буфере кадра: последовательный
                // путь гарантирует, что курсор пар уже финален, а ключи всех
                // диапазонов собраны.
                let timer_finish_start = Instant::now();
                if gpu_active && i == last {
                    if let Some(timer) = self.gpu_timer.as_mut() {
                        let keys =
                            crate::render_graph::keys_by_pair(std::mem::take(&mut pair_keys));
                        timestamp_status =
                            timer.finish_frame_tagged(&mut encoder, keys, Some(origin));
                    }
                }
                self.last_encode_breakdown.timer_finish_ms +=
                    timer_finish_start.elapsed().as_secs_f32() * 1000.0;
                let encoder_finish_start = Instant::now();
                let command = encoder.finish();
                let finish_ms = encoder_finish_start.elapsed().as_secs_f32() * 1000.0;
                self.last_encode_breakdown.record_encoder_range(
                    i,
                    RangeTiming {
                        create_ms,
                        record_ms,
                        finish_ms,
                    },
                );
                encoded.push(EncodedRange::Graphics(command, report, effects));
            }
        }

        self.last_encode_breakdown.scene_encoder_count =
            encoded.len() + usize::from(timer_tail.is_some());

        // Канонический порядок: слияние отчётов по индексу стадии и
        // применение накопленных эффектов (tess pending, env_spec_hash,
        // ui_overlay_content) — ровно один раз за кадр.
        let report_merge_start = Instant::now();
        let mut report = crate::render_graph::FrameReport::new(
            self.frame_index,
            render_scale,
            self.stages.len(),
        );
        for (range, encoded) in plan.ranges.iter().zip(encoded.iter()) {
            report.merge_stages(
                encoded.report(),
                range.clone().map(|slot| post_plan.slots.stage(slot)),
            );
        }
        report.post_effect_order = post_plan.order;
        report.profiler_stream_id = self.profiler_stream_id;
        let context = report
            .webray_context
            .get_or_insert(crate::profiler_export::WebRayContext {
                mode: "off",
                path: "off",
                audit: "off",
                ..Default::default()
            });
        let config = &self.resources.webray_profile;
        context.timestamp_requested = timestamp_requested;
        context.timestamp_supported = timestamp_supported;
        context.timestamp_status = timestamp_status;
        context.profile_requested = config.requested;
        context.adaptive_requested = config.adaptive_requested;
        context.reuse_requested = config.reuse_requested;
        context.viewport = [self.resources.rt.full_size.0, self.resources.rt.full_size.1];
        context.trace_size = [internal_size.0, internal_size.1];
        context.temporal_enabled = snapshot.pt_temporal_enabled;
        context.accumulation_enabled = snapshot.pt_accum_enabled;
        context.denoise_enabled = snapshot.pt_denoise_enabled;
        context.native_instances = self
            .native_ray_scene_instances()
            .try_into()
            .unwrap_or(u32::MAX);
        let triangles =
            snapshot.ray_backend.uses_triangles() && self.ray_scene.header[2].to_bits() != 0;
        context.backend = if context.path == "off" {
            "off"
        } else if triangles && context.native_instances != 0 {
            "hardware_triangles"
        } else if triangles {
            "software_triangles"
        } else {
            "proxy_bvh"
        };
        if context.mode == "indirect_gi" {
            let eligible = self
                .transport_prev
                .as_ref()
                .is_some_and(|h| h.frame == self.frame_index);
            context.adaptive_active = config.adaptive_requested && eligible;
            context.reuse_active = self
                .resources
                .transport_publisher
                .as_ref()
                .is_some_and(|p| p.is_enabled());
            context.history_valid = eligible && self.profiler_transport_prior;
            (context.paths_min, context.paths_max) = if context.adaptive_active {
                (1, 7)
            } else {
                (4, 4)
            };
            context.max_closest_per_path = 4;
        } else if context.mode == "camera_pt" {
            context.paths_min = 1;
            context.paths_max = 1;
            context.max_closest_per_path = 5;
        }
        // The late TAA stage spans three physical command buffers. Reassemble
        // its report in execution order; query keys already use its real index.
        if dither_async {
            let stage = plan.ranges[compute_range.expect("late compute segment")].start;
            let mut merged = crate::render_graph::StageReport::default();
            for part in &encoded {
                let source = &part.report().stages[stage];
                merged.ran |= source.ran;
                merged.cpu_ms += source.cpu_ms;
                merged.sub_passes.extend(source.sub_passes.iter().cloned());
                merged
                    .sub_pass_pairs
                    .extend(source.sub_pass_pairs.iter().copied());
            }
            report.stages[stage] = merged;
        }
        // Drain the observations in command-buffer assembly order, not worker
        // completion order or canonical stage-ID order. For native dither
        // the three TAA slices now point into the single merged report above.
        report.execution.scene_serial = snapshot.scene_serial;
        if snapshot.capture_frame_execution {
            let mut split_offsets = if dither_async {
                vec![0; self.stages.len()]
            } else {
                Vec::new()
            };
            report.execution.segments.reserve(encoded.len());
            for (index, part) in encoded.iter_mut().enumerate() {
                use crate::render_graph::ExecutionQueue;
                let (queue, local) = match part {
                    EncodedRange::Graphics(_, local, _) => (ExecutionQueue::Graphics, local),
                    EncodedRange::Compute(_, local, _) => (ExecutionQueue::Compute, local),
                };
                let label = schedule
                    .and_then(|schedule| schedule.segments.get(index))
                    .map_or("graphics", |segment| segment.label);
                let segment = local.take_execution_segment(index, queue, label, &mut split_offsets);
                report.execution.segments.push(segment);
            }
            report.execution.separate_timer_resolve = timer_tail.is_some();
        }
        // Эффекты диапазонов — в каноническом порядке (list concat + последний
        // одиночный писатель), применяются после join всех диапазонов.
        let effects = FrameSideEffects::merge(encoded.iter().map(|e| e.effects()));
        for id in effects.tess_done {
            if let Some(st) = self.resources.tess_state_mut(id) {
                st.pending = false;
            }
        }
        self.resources.brdf_lut_ready |= effects.brdf_lut_ready;
        if let Some(tag) = effects.indirect_frame_sky {
            self.resources.indirect_frame_sky = Some(tag);
        }
        if let Some((slot, sky)) = effects.captured_probe {
            self.realtime_probe_sky[slot] = Some(sky);
        }
        if let Some(hash) = effects.env_spec_hash {
            self.resources.env_spec_hash = Some(hash);
        }
        if let Some(hash) = effects.sky_bake_hash {
            self.resources.sky_bake_hash = Some(hash);
            if let Some(air) = &mut self.resources.atmosphere {
                air.commit();
            }
            if let Some(c) = &mut self.resources.clouds {
                c.commit_panorama();
            }
        }
        if effects.cloud_shadow_ran {
            if let Some(shadow) = &mut self.resources.cloud_shadow {
                shadow.commit();
            }
        }
        if effects.cloud_trace_ran {
            if let Some(c) = &mut self.resources.clouds {
                c.commit_trace();
            }
        }
        if let Some(content) = effects.ui_overlay_content {
            self.resources.ui_overlay_content = content;
        }
        self.last_encode_breakdown.report_merge_ms =
            report_merge_start.elapsed().as_secs_f32() * 1000.0;

        // GPU-тайминги → пассы отчёта. Readback относится к ПРОШЛОМУ кадру, а
        // пары текущего кадра выданы атомарным курсором (порядок мог
        // измениться, гейты — сработать иначе), поэтому сопоставление идёт по
        // логическому пассу (стадия + метка + вхождение), а не по номеру пары.
        // Resolve текущего кадра уже в последнем буфере кадра.
        let (last_pass_ms, last_keys): (&[f32], &[crate::render_graph::PassKey]) = self
            .gpu_timer
            .as_ref()
            .map(|t| (t.last_pass_ms.as_slice(), t.last_pass_keys.as_slice()))
            .unwrap_or((&[], &[]));
        let gpu_assign_start = Instant::now();
        if gpu_active && !last_pass_ms.is_empty() {
            report.assign_gpu_ms_by_key(last_pass_ms, last_keys);
            if compute_range.is_some() && !dither_async {
                report.async_graphics_join_gap_ms = last_keys
                    .iter()
                    .zip(last_pass_ms)
                    .find(|(key, _)| {
                        key.stage == crate::gpu_timer::PREP_STAGE
                            && key.label == crate::gpu_timer::ASYNC_GRAPHICS_JOIN_GAP
                    })
                    .map(|(_, ms)| *ms);
            }
            use crate::gpu_timer::{
                prep_region_ms, RT_BLAS_BUILD, RT_BLAS_REFIT, RT_DEFORM, RT_TLAS_BUILD,
            };
            self.last_prep_breakdown.rt_deform_gpu_ms =
                prep_region_ms(last_pass_ms, last_keys, RT_DEFORM);
            self.last_prep_breakdown.rt_blas_build_gpu_ms =
                prep_region_ms(last_pass_ms, last_keys, RT_BLAS_BUILD);
            self.last_prep_breakdown.rt_blas_refit_gpu_ms =
                prep_region_ms(last_pass_ms, last_keys, RT_BLAS_REFIT);
            self.last_prep_breakdown.rt_tlas_build_gpu_ms =
                prep_region_ms(last_pass_ms, last_keys, RT_TLAS_BUILD);
        }
        self.last_encode_breakdown.gpu_assign_ms =
            gpu_assign_start.elapsed().as_secs_f32() * 1000.0;
        self.pending_report = Some(report);

        let mut graphics: Vec<CommandBuffer> = Vec::with_capacity(encoded.len());
        let mut compute_cb = None;
        for range in encoded {
            match range {
                EncodedRange::Graphics(cb, _, _) => graphics.push(cb),
                EncodedRange::Compute(cb, _, _) => compute_cb = Some(cb),
            }
        }
        if let Some(tail) = timer_tail {
            graphics.push(tail);
        }
        EncodedFrame {
            graphics,
            compute: compute_cb,
        }
    }

    /// Текущий номер кадра (для логов снаружи).
    pub fn frame_index(&self) -> u64 {
        self.frame_index
    }

    /// Теневой атлас (диагностика: дамп содержимого).
    pub fn shadow_atlas(&self) -> &wgpu::Texture {
        self.resources.shadow_atlas_texture()
    }

    /// Главная глубина (диагностика: CPU-реплей SSAO).
    pub fn main_depth(&self) -> &wgpu::Texture {
        &self.resources.rt.depth_tex
    }

    /// GBuffer1 (нормали, диагностика CPU-реплея).
    pub fn main_gbuffer1(&self) -> &wgpu::Texture {
        &self.resources.rt.gbuffer1_tex
    }
}

#[cfg(test)]
mod material_pass_order_tests {
    use super::*;

    #[test]
    fn tessellated_cull_slots_match_draw_loop_contract() {
        assert_eq!(
            cull_slot_geometry(0, 1, true),
            Some(CullSlotGeometry::Tessellated)
        );
        assert_eq!(cull_slot_geometry(1, 1, true), None);
        assert_eq!(
            cull_slot_geometry(0, 3, true),
            Some(CullSlotGeometry::Tessellated)
        );
        assert_eq!(
            cull_slot_geometry(1, 3, true),
            Some(CullSlotGeometry::Baked(0))
        );
        assert_eq!(
            cull_slot_geometry(2, 3, true),
            Some(CullSlotGeometry::Baked(1))
        );
        assert_eq!(cull_slot_geometry(3, 3, true), None);
        assert_eq!(
            cull_slot_geometry(2, 3, false),
            Some(CullSlotGeometry::Baked(2))
        );
    }

    #[test]
    fn blended_material_pass_instances_are_global_back_to_front() {
        let mut items: Vec<MaterialPassInstance> = vec![
            (0, 1, 0, 10, 0, 1, 4.0),
            (0, 2, 0, 20, 0, 2, 25.0),
            (0, 1, 0, 10, 0, 3, 9.0),
        ];
        sort_material_pass_instances(&mut items, |vi| vi == 0);
        assert_eq!(items.iter().map(|x| x.5).collect::<Vec<_>>(), vec![2, 3, 1]);
    }

    #[test]
    fn replace_material_pass_instances_still_batch_by_draw_state() {
        let mut items: Vec<MaterialPassInstance> = vec![
            (0, 2, 0, 20, 0, 2, 25.0),
            (0, 1, 0, 10, 0, 3, 9.0),
            (0, 1, 0, 10, 0, 1, 4.0),
        ];
        sort_material_pass_instances(&mut items, |_| false);
        assert_eq!(items.iter().map(|x| x.5).collect::<Vec<_>>(), vec![1, 3, 2]);
    }
}

#[cfg(test)]
mod shadow_group_tests {
    use super::*;

    #[test]
    fn sg_shadow_groups_skip_only_wholly_off_volume_bounds() {
        let view_near = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y);
        let view_far = Mat4::look_at_rh(
            Vec3::new(100.0, 0.0, 5.0),
            Vec3::new(100.0, 0.0, 0.0),
            Vec3::Y,
        );
        let proj = glam::camera::rh::proj::directx::perspective(60f32.to_radians(), 1.0, 0.1, 50.0);
        let frustums = [
            crate::passes::cull::Frustum::from_view_proj(proj * view_near),
            crate::passes::cull::Frustum::from_view_proj(proj * view_far),
        ];
        assert_eq!(
            shadow_graph_volume_mask(Some((Vec3::ZERO, 0.5)), &frustums),
            0b01,
        );
        assert_eq!(
            shadow_graph_volume_mask(Some((Vec3::new(100.0, 0.0, 0.0), 0.5)), &frustums,),
            0b10,
        );
        assert_eq!(
            shadow_graph_volume_mask(None, &frustums),
            0b11,
            "unknown displaced geometry must remain in all shadow volumes",
        );
        assert_eq!(shadow_graph_volume_mask(Some((Vec3::ZERO, 0.5)), &[]), 0);
    }
}

#[cfg(test)]
mod persistent_material_batch_tests {
    use super::*;

    #[test]
    fn replace_material_batches_borrow_persistent_source_without_sorting_indices() {
        let first = std::sync::Arc::new(vec![2, 4, 6]);
        let second = std::sync::Arc::new(vec![0, 1]);
        let input = vec![
            (3, 5, 0, 1, 0, first.clone()),
            (3, 2, 0, 1, 0, second.clone()),
        ];
        let out =
            plan_material_geometry(&input, |_| false, |_| panic!("Replace does not sort depth"));
        assert_eq!(out.iter().map(|x| x.1).collect::<Vec<_>>(), [2, 5]);
        assert!(std::sync::Arc::ptr_eq(&out[0].5, &second));
        assert!(std::sync::Arc::ptr_eq(&out[1].5, &first));
    }

    #[test]
    fn blended_material_batches_keep_global_back_to_front_runs() {
        let input = vec![
            (3, 1, 0, 1, 0, std::sync::Arc::new(vec![0, 1])),
            (3, 1, 0, 2, 0, std::sync::Arc::new(vec![2])),
        ];
        let out = plan_material_geometry(&input, |_| true, |id| [9.0, 1.0, 5.0][id as usize]);
        assert_eq!(
            out.iter()
                .map(|b| (b.3, b.5.as_slice()))
                .collect::<Vec<_>>(),
            [(1, &[0][..]), (2, &[2][..]), (1, &[1][..])]
        );
    }
}
