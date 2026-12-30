//! Геттеры ресурсов кадра (этап R2: механический вынос из resources.rs без изменения логики).
use super::*;

/// Material texture allocation estimates, including all mip levels.
/// RGBA categories are subsets of the reserved arrays, not extra allocations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaterialTextureMemory {
    pub native_reserved_bytes: u64,
    pub graph_assembly_bytes: u64,
    pub rgba_reserved_bytes: u64,
    /// RGBA layers with no physical pool allocation, including built-ins.
    pub fallback_only_bytes: u64,
    /// RGBA layers whose logical ID also has a physical pool allocation.
    pub compatibility_duplicate_bytes: u64,
    pub native_resident_texture_count: usize,
    pub fallback_resident_texture_count: usize,
    pub native_pool_count: usize,
    pub unresident_pool_candidate_count: usize,
    pub evicted_pool_count_total: u64,
    pub promoted_pool_count_total: u64,
    pub unused_native_pool_capacity_bytes: u64,
    /// Allocated native pools that are absent from all descriptor slots.
    /// Must be zero after the residency transaction settles.
    pub unaddressable_native_pool_bytes: u64,
}

impl MaterialTextureMemory {
    pub fn total_reserved_bytes(&self) -> u64 {
        self.native_reserved_bytes + self.rgba_reserved_bytes + self.graph_assembly_bytes
    }

    pub fn unused_rgba_bytes(&self) -> u64 {
        self.rgba_reserved_bytes - self.fallback_only_bytes - self.compatibility_duplicate_bytes
    }
}

fn rgba_layer_bytes() -> u64 {
    (0..crate::textures::TEXTURE_MIP_LEVELS)
        .map(|mip| {
            let side = u64::from((crate::textures::TEXTURE_SIZE >> mip).max(1));
            side * side * 4
        })
        .sum()
}

impl FrameResources {
    /// Stable logical material ID -> native physical pool/layer association.
    /// No Shader Graph bindings are changed by merely querying residency.
    pub fn native_texture_location(
        &self,
        role: TextureRole,
        logical_id: u32,
    ) -> Option<PhysicalTextureLocation> {
        self.physical_texture_pools.location(role, logical_id)
    }

    /// The GPU-visible descriptor record for a stable logical texture ID.
    pub fn gpu_texture_descriptor(
        &self,
        role: TextureRole,
        logical_id: u32,
    ) -> Option<GpuTextureDescriptor> {
        self.gpu_texture_descriptors.descriptor(role, logical_id)
    }

    /// Reject handles captured before a hot reload or logical slot reuse.
    pub fn checked_texture_descriptor(
        &self,
        role: TextureRole,
        id: u32,
        generation: u64,
    ) -> Option<GpuTextureDescriptor> {
        let desc = self.gpu_texture_descriptor(role, id)?;
        if desc.mips == 0 {
            return None;
        }
        if let Some((mode, id2)) = desc.grass_binding() {
            let (expected, Some((logical, generation2))) =
                self.physical_texture_pools.grass_pair(role, id as usize)?
            else {
                return None;
            };
            if expected != mode
                || logical != id2
                || self.physical_texture_pools.resident_generation(role, id2) != Some(generation2)
            {
                return None;
            }
        }
        let current = if desc.slot_plus_one == 0 {
            let (owner, current) = self
                .gpu_texture_descriptors
                .indexed_pool(role)
                .owner(desc.layer)?;
            if owner != id as usize {
                return None;
            }
            current
        } else {
            self.physical_texture_pools.resident_generation(role, id)?
        };
        (generation != 0 && generation == current).then_some(desc)
    }

    /// Optional native bindless descriptor BGL, for compatible adapters.
    pub fn gpu_texture_descriptor_layout(&self) -> Option<&BindGroupLayout> {
        self.gpu_texture_descriptors.layout()
    }

    /// Optional bindless group. Other adapters use fixed physical slots.
    pub fn gpu_texture_descriptor_group(&self) -> Option<&BindGroup> {
        self.gpu_texture_descriptors.bind_group()
    }

    pub fn gpu_texture_descriptor_native_enabled(&self) -> bool {
        self.gpu_texture_descriptors.native_enabled()
    }

    /// Access a native pool's complete 2D-array view for descriptor binding.
    pub fn native_texture_pool_view(&self, pool_id: u32) -> Option<&TextureView> {
        self.physical_texture_pools.view(pool_id)
    }

    /// Actual allocated capacity, not merely the sum of uploaded payloads.
    /// Includes all mip levels and unused array layers reserved by pools.
    pub fn native_texture_pool_reserved_bytes(&self) -> u64 {
        self.physical_texture_pools.reserved_bytes()
    }

    /// Bytes reserved by indexed physical pools, including unused
    /// capacity. This is a deterministic GPU allocation estimate, not a
    /// hardware driver memory-usage query.
    pub fn indexed_pool_reserved_bytes(&self) -> u64 {
        rgba_layer_bytes()
            * u64::from(
                self.gpu_texture_descriptors
                    .indexed_pool(TextureRole::Color)
                    .capacity()
                    + self
                        .gpu_texture_descriptors
                        .indexed_pool(TextureRole::Data)
                        .capacity(),
            )
    }

    /// Diagnostic scan of the current material allocations after texture sync.
    /// Includes the device layer limit and graph-owned assembly allocations.
    pub fn material_texture_memory(&self) -> MaterialTextureMemory {
        let table = &self.gpu_texture_descriptors;
        let (colors, data) = table.counts();
        let mut fallback = 0u64;
        let mut duplicates = 0u64;
        let mut native_textures = 0usize;
        let mut fallback_textures = 0usize;
        for (role, count, capacity) in [
            (
                TextureRole::Color,
                colors,
                self.gpu_texture_descriptors
                    .indexed_pool(TextureRole::Color)
                    .capacity(),
            ),
            (
                TextureRole::Data,
                data,
                self.gpu_texture_descriptors
                    .indexed_pool(TextureRole::Data)
                    .capacity(),
            ),
        ] {
            for id in 0..count as u32 {
                let Some(desc) = table.descriptor(role, id) else {
                    continue;
                };
                if desc.slot_plus_one != 0 && self.native_texture_location(role, id).is_some() {
                    native_textures += 1;
                }
                if !has_rgba_layer(desc, capacity) {
                    continue;
                }
                fallback_textures += 1;
                if self.native_texture_location(role, id).is_some() {
                    duplicates += 1;
                } else {
                    fallback += 1;
                }
            }
        }
        let bytes = rgba_layer_bytes();
        let (evictions, promotions) = self.physical_texture_pools.lifecycle_totals();
        MaterialTextureMemory {
            native_reserved_bytes: self.native_texture_pool_reserved_bytes(),
            graph_assembly_bytes: self.sg_user_textures.values().map(|entry| entry.3).sum(),
            rgba_reserved_bytes: self.indexed_pool_reserved_bytes(),
            fallback_only_bytes: fallback * bytes,
            compatibility_duplicate_bytes: duplicates * bytes,
            native_resident_texture_count: native_textures,
            fallback_resident_texture_count: fallback_textures,
            native_pool_count: self.physical_texture_pools.pool_count(),
            unresident_pool_candidate_count: self
                .physical_texture_pools
                .unresident_candidate_count(),
            evicted_pool_count_total: evictions,
            promoted_pool_count_total: promotions,
            unused_native_pool_capacity_bytes: self.physical_texture_pools.unused_capacity_bytes(),
            unaddressable_native_pool_bytes: self
                .physical_texture_pools
                .unaddressable_reserved_bytes(|id| table.has_selected_pool(id)),
        }
    }

    /// Includes resident pools outside the fixed sampling slots.
    pub fn compatibility_duplicate_bytes(&self) -> u64 {
        self.material_texture_memory().compatibility_duplicate_bytes
    }

    /// Поколение пересоздания RenderTargets по размеру (resize/scale).
    pub fn rt_size_generation(&self) -> u64 {
        self.rt_size_generation
    }

    /// Поколение пересоздания shared-таргетов (resize или normal-режим).
    pub fn rt_shared_generation(&self) -> u64 {
        self.rt_shared_generation
    }

    pub fn frame_group(&self) -> &BindGroup {
        &self.frame_group
    }

    /// Frame-группа с compute-видимостью (fog scatter, куллинг).
    pub fn frame_group_compute(&self) -> &BindGroup {
        &self.frame_group_compute
    }

    /// Геометрия кадра: storage-инстансы + cull-буфер (фаза 5).
    /// Второй элемент — динамический offset на список видимых этого меша.
    /// Группа одна на все меши (регион выбирает offset).
    /// Группа геометрии + динамический offset списка (меш, уровень) (49d).
    pub fn geometry(&self, mesh_index: usize, lod: usize) -> (&BindGroup, u32) {
        (
            &self.geometry_group,
            self.cull_geometry_offset(mesh_index, lod, CullRegion::Opaque),
        )
    }

    /// SG-вариант geometry-группы (SG8): draw'ы surface-вариантов.
    pub fn geometry_sg(&self) -> &BindGroup {
        &self.geometry_sg_group
    }

    /// Группа 1 теневых SG-пайплайнов (geometry_sg без теневого атласа).
    pub fn shadow_geometry_sg(&self) -> &BindGroup {
        &self.shadow_sg_geom_group
    }

    /// SG-вариант glass-группы (SG8): draw'ы glass-вариантов.
    pub fn glass_sg(&self) -> &BindGroup {
        &self.glass_sg_group
    }

    /// Буфер страниц параметров графов (SG8) — stage заливает каждый кадр.
    pub fn graph_params_buffer(&self) -> &Buffer {
        &self.graph_params_buffer
    }

    /// Группы пост-графов (SG4): 0/1/2 — вход light_buffer/post_a/post_b.

    /// Входная группа пост-пасса: 0 = taa_b (чётный кадр), 1 = taa_a
    /// (нечётный), 2 = post_a, 3 = post_b.
    pub fn post_group(&self, idx: usize) -> &BindGroup {
        &self.post_groups[idx]
    }

    /// Компиляция surface-вариантов (SG2): новые (uid, hash) собираются,
    /// изменившиеся — пересобираются. Ошибка кодогенерации/валидации не
    /// роняет кадр: вариант помечается error, gbuffer-пасс рисует его
    /// инстансы дефолтным пайплайном.
    /// Графы кадра: (uid, статические значения, граф) — SG11b: у одного
    /// uid может быть несколько вариантов (по наборам статов).
    /// `fns` (SG19): тела функций .gsf для эмиссии вызовов.

    /// Вариант по индексу (индексы стабильны в пределах кадра).
    pub(crate) fn surface_variant(&self, idx: usize) -> &SurfaceVariant {
        &self.surface_variants[idx]
    }

    /// Готовый Particle color pipeline; None означает built-in fallback.
    pub(crate) fn particle_variant_pipeline(
        &self,
        uid: u64,
        static_key: u64,
        depth_write: bool,
        motion_vectors: bool,
        alpha_hashed: bool,
    ) -> Option<&RenderPipeline> {
        self.particle_variants
            .iter()
            .find(|v| v.uid == uid && v.static_key == static_key)
            .and_then(|v| {
                if alpha_hashed {
                    return v.hashed_pipeline.as_ref();
                }
                match (depth_write, motion_vectors) {
                    (false, false) => v.pipeline.as_ref(),
                    (true, false) => v.depth_pipeline.as_ref(),
                    (false, true) => v.motion_pipeline.as_ref(),
                    (true, true) => v.depth_motion_pipeline.as_ref(),
                }
            })
    }

    pub(crate) fn particle_variant_distortion_pipeline(
        &self,
        uid: u64,
        static_key: u64,
    ) -> Option<&RenderPipeline> {
        self.particle_variants
            .iter()
            .find(|v| v.uid == uid && v.static_key == static_key)
            .and_then(|v| v.distortion_pipeline.as_ref())
    }

    pub(crate) fn particle_variant_merged_depth_pipeline(
        &self,
        uid: u64,
        static_key: u64,
    ) -> Option<&RenderPipeline> {
        self.particle_variants
            .iter()
            .find(|v| v.uid == uid && v.static_key == static_key)
            .and_then(|v| v.merged_depth_pipeline.as_ref())
    }

    /// Теневой пайплайн варианта частиц: CSM (`point = false`) или грань
    /// точечного (`point = true`). None — built-in fallback пасса.
    pub(crate) fn particle_variant_shadow_pipeline(
        &self,
        uid: u64,
        static_key: u64,
        point: bool,
    ) -> Option<&RenderPipeline> {
        self.particle_variants
            .iter()
            .find(|v| v.uid == uid && v.static_key == static_key)
            .and_then(|v| {
                if point {
                    v.point_shadow.as_ref()
                } else {
                    v.shadow.as_ref()
                }
            })
    }

    /// Shadow-alpha данного particle-варианта использует DepthFade.
    /// false также означает отсутствующий/невалидный вариант: такой caster
    /// уходит в built-in shadow и main-camera depth ему не нужен.
    pub(crate) fn particle_shadow_uses_depth_fade(&self, uid: u64, static_key: u64) -> bool {
        self.particle_variants
            .iter()
            .find(|v| v.uid == uid && v.static_key == static_key)
            .is_some_and(|v| v.shadow_uses_depth_fade)
    }

    /// Built-in пайплайн particle caster'ов CSM-теней.
    pub(crate) fn particle_shadow_pipeline(&self) -> &RenderPipeline {
        &self.particle_shadow_pipeline
    }

    /// Built-in пайплайн particle caster'ов граней точечных.
    pub(crate) fn particle_shadow_point_pipeline(&self) -> &RenderPipeline {
        &self.particle_shadow_point_pipeline
    }

    /// Дро-бакеты граф-инстансов текущего кадра (заполняет stage.prepare).
    pub(crate) fn graph_draws(&self) -> &[GraphDraw] {
        &self.graph_draws
    }

    /// Дро-бакеты прозрачных граф-инстансов (стекло, SG3).
    pub(crate) fn forward_graph_draws(&self) -> &[GraphDraw] {
        &self.forward_graph_draws
    }

    pub(crate) fn glass_graph_draws(&self) -> &[GraphDraw] {
        &self.glass_graph_draws
    }

    /// Стекольные бакеты кадра, пересортированные под зеркальную камеру
    /// (Э6 — стекло в отражении; encode, см. sort_transparent_glass).
    pub(crate) fn planar_glass_draws(&self) -> &[GraphDraw] {
        &self.planar_glass_draws
    }

    /// Теневые дро-бакеты SG-инстансов (per-графный срез альфы): теневой
    /// пасс рисует их после indirect-цикла теневыми SG-пайплайнами.
    pub(crate) fn shadow_graph_draws(&self) -> &[GraphDraw] {
        &self.shadow_graph_draws
    }
    /// Skip SG draws whose entire static group sphere is outside this shadow
    /// cascade/point face. Unsafe or deformed groups always fail open.
    pub(crate) fn shadow_graph_visible(&self, draw: usize, volume: usize) -> bool {
        self.shadow_graph_volume_mask
            .get(draw)
            .is_none_or(|&mask| mask & (1u64 << volume) != 0)
    }

    /// Ленивое создание GPU-буферов мешей из библиотеки снапшота: новые

    /// Группа compute-куллинга (чтение инстансов, запись cull-буфера).
    pub fn cull_group(&self) -> &BindGroup {
        &self.cull_group
    }

    /// Tiny-uniform настроек окклюзионного куллинга (пишет stage каждый кадр).
    pub fn occl_params_buffer(&self) -> &Buffer {
        &self.occl_params_buffer
    }

    /// Слово статистики окклюзии ([0] = отсечено инстансов; readback).
    pub fn occl_stats_buffer(&self) -> &Buffer {
        &self.occl_stats_buffer
    }

    /// Флаги видимости по слоту инстанса (0 = видим; readback в extract).
    pub fn occl_flags(&self) -> &Buffer {
        &self.occl_flags
    }

    pub fn instances_buffer(&self) -> &Buffer {
        &self.instances_buffer
    }

    /// Cull-буфер: indirect-аргументы читаются draw_indexed_indirect'ом.
    pub fn cull_buffer(&self) -> &Buffer {
        &self.cull_buffer
    }

    /// Indirect-аргументы меша: смещение в cull-буфере (байты). Регионы —
    /// трети аргументов: opaque (gbuffer), прозрачные (стекло), непрозрачный
    /// forward (forward_lit).
    /// Слово-смещение indirect-аргумента (меш, уровень, регион) (49d).
    pub fn indirect_args_offset(&self, mesh_index: usize, lod: usize, region: CullRegion) -> u64 {
        let base = match region {
            CullRegion::Opaque => CULL_ARGS_BASE,
            CullRegion::Transparent => cull_trans_args_base(self.frame_mesh_count),
            CullRegion::Forward => cull_forward_args_base(self.frame_mesh_count),
        };
        (base + cull_args_slot(mesh_index as u64, lod as u64)) * 4
    }

    /// Список прозрачных (меш, уровень): динамический offset биндинга (байты).
    pub fn trans_geometry_offset(&self, mesh_index: usize, lod: usize) -> u32 {
        self.cull_geometry_offset(mesh_index, lod, CullRegion::Transparent)
    }

    /// Список непрозрачного forward (меш, уровень): динамический offset
    /// биндинга (байты) — pass forward_lit и masked-заливка gbuffer.
    pub fn forward_geometry_offset(&self, mesh_index: usize, lod: usize) -> u32 {
        self.cull_geometry_offset(mesh_index, lod, CullRegion::Forward)
    }

    /// CPU membership upper bound, not a visibility readback.
    pub(crate) fn cull_bucket_populated(
        &self,
        mesh: usize,
        lod: usize,
        region: CullRegion,
    ) -> bool {
        let slot =
            (self.indirect_args_offset(mesh, lod, region) / 4 - CULL_ARGS_BASE) / CULL_ARGS_STRIDE;
        self.frame_cull_counts
            .get(slot as usize)
            .copied()
            .unwrap_or(0)
            != 0
    }

    fn cull_geometry_offset(&self, mesh: usize, lod: usize, region: CullRegion) -> u32 {
        let slot =
            (self.indirect_args_offset(mesh, lod, region) / 4 - CULL_ARGS_BASE) / CULL_ARGS_STRIDE;
        self.frame_cull_offsets
            .get(slot as usize)
            .copied()
            .unwrap_or(cull_list_base(self.frame_mesh_count) as u32)
            * 4
    }

    pub(crate) fn late_draw_args(&self, mesh: usize, lod: usize, region: CullRegion) -> u64 {
        (self
            .graph_draw_capacity
            .cull_late_args_base(self.frame_mesh_count, self.instance_capacity)
            - CULL_ARGS_BASE)
            * 4
            + self.indirect_args_offset(mesh, lod, region)
    }

    pub(crate) fn late_geometry_offset(&self, mesh: usize, lod: usize, region: CullRegion) -> u32 {
        self.cull_geometry_offset(mesh, lod, region)
            + ((self
                .graph_draw_capacity
                .cull_late_list_base(self.frame_mesh_count, self.instance_capacity)
                - cull_list_base(self.frame_mesh_count))
                * 4) as u32
    }

    fn camera_graph_slot(&self, byte_offset: u32) -> u64 {
        (u64::from(byte_offset) / 4
            - cull_graph_words_base(self.frame_mesh_count, self.instance_capacity))
            / GRAPH_SLOT_ENTRIES
    }
    pub(crate) fn camera_graph_offset(&self, byte_offset: u32, late: bool) -> u32 {
        if !self.frame_two_phase {
            return byte_offset;
        }
        ((self.graph_draw_capacity.cull_camera_graph_list_base(
            self.frame_mesh_count,
            late,
            self.instance_capacity,
        ) + self.camera_graph_slot(byte_offset) * GRAPH_SLOT_ENTRIES)
            * 4) as u32
    }
    pub(crate) fn camera_graph_indirect_offset(&self, gd: &GraphDraw, late: bool) -> Option<u64> {
        self.frame_two_phase.then(|| {
            (self.graph_draw_capacity.cull_camera_graph_args_base(
                self.frame_mesh_count,
                late,
                self.instance_capacity,
            ) + self.camera_graph_slot(gd.byte_offset) * CULL_ARGS_STRIDE)
                * 4
        })
    }

    pub(crate) fn draw_camera_graph<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        gd: &GraphDraw,
        late: bool,
    ) {
        if let Some(at) = self.camera_graph_indirect_offset(gd, late) {
            pass.draw_indexed_indirect(&self.cull_buffer, at);
        } else {
            pass.draw_indexed(
                gd.first_index..gd.first_index + gd.index_count,
                0,
                0..gd.count,
            );
        }
    }

    pub(crate) fn material_pass_camera_offset(&self, draw: &MaterialPassDraw) -> u32 {
        match (self.frame_two_phase, draw.camera_slot) {
            (true, Some(slot)) => {
                ((self.graph_draw_capacity.cull_camera_graph_list_base(
                    self.frame_mesh_count,
                    false,
                    self.instance_capacity,
                ) + u64::from(slot) * GRAPH_SLOT_ENTRIES)
                    * 4) as u32
            }
            _ => draw.byte_offset,
        }
    }

    pub(crate) fn draw_material_pass<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        draw: &MaterialPassDraw,
    ) {
        if self.frame_two_phase {
            if let Some(slot) = draw.camera_slot {
                let at = self.graph_draw_capacity.cull_camera_graph_args_base(
                    self.frame_mesh_count,
                    false,
                    self.instance_capacity,
                ) + u64::from(slot) * CULL_ARGS_STRIDE;
                pass.draw_indexed_indirect(&self.cull_buffer, at * 4);
                return;
            }
        }
        pass.draw_indexed(
            draw.first_index..draw.first_index + draw.index_count,
            0,
            0..draw.count,
        );
    }

    /// Byte offset of GPU-generated late dispatch (x,y,z).
    pub fn late_cull_dispatch_offset(&self) -> u64 {
        (self
            .graph_draw_capacity
            .cull_phase_words_base(self.frame_mesh_count, self.instance_capacity)
            + 4)
            * 4
    }

    /// Группа forward-пасса стекла.
    pub fn glass_group(&self) -> &BindGroup {
        &self.groups.glass
    }

    /// Группа пасса частиц (этап 17).
    pub fn particle_group(&self) -> &BindGroup {
        &self.groups.particles
    }

    /// Группа mesh blend (depth fade): копия prepass-глубины без
    /// fade-инстансов — биндится gbuffer/forward-lit пассами (группа 2/3).
    pub fn fade_group(&self) -> &BindGroup {
        &self.groups.fade
    }

    /// Квад частиц (статичный вершинный буфер).
    pub fn particle_quad(&self) -> &Buffer {
        &self.particle_vertex_buffer
    }

    pub fn particle_params_buffer(&self) -> &Buffer {
        &self.particle_params_buffer
    }

    pub fn particle_buffer(&self) -> &Buffer {
        &self.particle_buffer
    }

    /// Гарантирует вместимость буфера записей частиц (этап 17). Группа
    /// биндит буфер целиком — пересоздаётся вместе с ним.

    /// Группа копии сцены для стекла (fogged → scene_color).
    pub fn scene_color_copy_group(&self) -> &BindGroup {
        &self.groups.scene_color_copy
    }

    /// Группы даунсэмпла мип-цепочек (размытие проб по roughness): [l]
    /// читает уровень l, пишет уровень l+1. Длина = уровней − 1.
    pub fn scene_color_mip_groups(&self) -> &[BindGroup] {
        &self.groups.scene_color_mips
    }
    pub fn gi_applied_mip_groups(&self) -> &[BindGroup] {
        &self.groups.gi_applied_mips
    }

    pub fn shadow_vp(&self, cascade: usize) -> (&BindGroup, &Buffer) {
        (
            &self.shadow_vp_groups[cascade],
            &self.shadow_vp_buffers[cascade],
        )
    }

    /// Группа 0 теневых SG-пайплайнов для объёма (каскад или грань
    /// точечного): вектор каскад-мажорный — 0..SHADOW_CASCADES каскады,
    /// далее грани (индекс грани = SHADOW_CASCADES + face).
    pub fn shadow_sg_vp(&self, volume: usize) -> &BindGroup {
        &self.shadow_sg_vp_groups[volume]
    }

    /// Буфер id мешей для динамического оффсета теневого пасса.
    pub fn shadow_mesh_ids(&self) -> &Buffer {
        &self.shadow_mesh_ids
    }

    /// Shadow_cull-буфер: indirect-аргументы + списки кастеров (38c).
    pub fn shadow_cull_buffer(&self) -> &Buffer {
        &self.shadow_cull_buffer
    }

    /// Группа compute-куллера кастеров.
    pub fn shadow_cull_group(&self) -> &BindGroup {
        &self.shadow_cull_group
    }

    /// Пайплайн compute-куллера кастеров.
    pub fn shadow_cull_pipeline(&self) -> &wgpu::ComputePipeline {
        &self.shadow_cull_pipeline
    }

    /// Uniform VP теневых объёмов (cs_shadow_cull).
    pub fn shadow_volume_vps(&self) -> &Buffer {
        &self.shadow_volume_vps
    }

    /// Байт-смещение indirect-аргумента (объём v, меш m, секция s).
    pub fn shadow_args_offset(&self, volume: usize, slot: usize) -> u64 {
        shadow_args_bytes(
            volume as u64,
            slot as u64,
            self.frame_mesh_count,
            self.frame_shadow_total,
        )
    }

    /// Dynamic storage offset for the densely packed caster list.
    pub fn shadow_list_offset(&self, volume: usize, slot: usize) -> u32 {
        shadow_list_bytes(
            volume as u64,
            slot as u64,
            self.frame_mesh_count,
            self.frame_shadow_total,
            &self.frame_shadow_list_prefix,
        )
    }

    pub fn frame_shadow_slots(&self) -> (&[u32], u64) {
        (&self.frame_shadow_slots, self.frame_shadow_total)
    }

    /// The section and list prefixes are computed exactly once per frame;
    /// all CSM and point-light faces reuse the same draw-pair list.
    pub fn set_frame_shadow_slots(
        &mut self,
        section_base: Vec<u32>,
        total: u64,
        list_prefix: Vec<u32>,
        draw_pairs: Vec<(u32, Vec<u32>)>,
    ) {
        self.frame_shadow_slots = section_base;
        self.frame_shadow_total = total;
        self.frame_shadow_list_prefix = list_prefix;
        self.frame_shadow_draw_pairs = draw_pairs;
    }

    /// Draw-level LOD for each (shadow volume, mesh section) slot.
    pub fn shadow_slot_lod(&self, volume: usize, slot: usize, total_slots: usize) -> u8 {
        self.shadow_slot_lod
            .get(volume * total_slots + slot)
            .copied()
            .unwrap_or(0)
    }

    pub fn set_shadow_slot_lod(&mut self, lod: Vec<u8>) {
        self.shadow_slot_lod = lod;
    }

    /// Only slots containing actual eligible non-SG shadow casters are drawn.
    pub fn shadow_draw_pairs(&self) -> &[(u32, Vec<u32>)] {
        &self.frame_shadow_draw_pairs
    }

    /// Группа грани точечных (38d): VP грани + слот огня + список кастеров.
    pub fn point_face_vp_group(&self, face: usize) -> &BindGroup {
        &self.point_face_vp_groups[face]
    }

    /// Буфер слотов огней граней.
    pub fn point_face_ids(&self) -> &Buffer {
        &self.point_face_ids
    }

    /// Буфер VP всех граней точечных (слоты по UNIFORM_SLOT_BYTES).
    pub fn point_face_vp_buffer(&self) -> &Buffer {
        &self.point_face_vp_buffer
    }

    /// Динамический offset слота (грань, меш) в point_face_ids.
    pub fn point_face_offset(&self, face: usize, mesh_index: usize) -> u32 {
        // Даже сцене без mesh-кастеров нужен один sel-слот на грань:
        // particle-only shadow pass читает позицию/радиус огня напрямую.
        ((face as u64 * self.frame_mesh_count.max(1) + mesh_index as u64) * UNIFORM_SLOT_BYTES)
            as u32
    }

    /// Пайплайны граней точечных (статичный/скин).
    pub fn shadow_point_pipeline(&self) -> &RenderPipeline {
        &self.shadow_point_pipeline
    }

    pub fn shadow_point_skinned_pipeline(&self) -> &RenderPipeline {
        &self.shadow_point_skinned_pipeline
    }

    pub fn decal_group(&self) -> &BindGroup {
        &self.groups.decal
    }

    pub fn decal_storage(&self) -> &Buffer {
        &self.decal_storage
    }

    /// Рассеяние тумана: [out=A/hist=B, out=B/hist=A] по паритету кадра.
    pub fn fog_scatter_group(&self, parity: u32) -> &BindGroup {
        &self.groups.fog_scatter[(parity & 1) as usize]
    }

    /// Интеграция тумана: читает том, записанный scatter'ом этого кадра.
    pub fn fog_apply_group(&self, parity: u32) -> &BindGroup {
        &self.groups.fog_apply[(parity & 1) as usize]
    }

    pub fn ssr_group(&self) -> &BindGroup {
        &self.groups.ssr
    }

    /// Накопитель SSR по паритету кадра: 0 — история A (выход B),
    /// 1 — наоборот (как taa_group).
    pub fn ssr_acc_group(&self, parity: u32) -> &BindGroup {
        if parity.is_multiple_of(2) {
            &self.groups.ssr_acc_a
        } else {
            &self.groups.ssr_acc_b
        }
    }

    /// Выход накопителя по паритету (его же читают gi/композит).
    pub fn ssr_acc_out_view(&self, parity: u32) -> &TextureView {
        if parity.is_multiple_of(2) {
            &self.rt.ssr_hist_b
        } else {
            &self.rt.ssr_hist_a
        }
    }

    /// Выход ДЕЛЬТЫ накопителя по паритету (история следующего кадра;
    /// тот же паритет, что у ssr_acc_out_view).
    pub fn ssr_acc_delta_out_view(&self, parity: u32) -> &TextureView {
        if parity.is_multiple_of(2) {
            &self.rt.ssr_delta_b
        } else {
            &self.rt.ssr_delta_a
        }
    }

    /// GI trace читает выход накопителя этого кадра (паритет кадра).
    pub fn gi_trace_group(&self, parity: u32) -> &BindGroup {
        if parity.is_multiple_of(2) {
            &self.groups.gi_trace_a
        } else {
            &self.groups.gi_trace_b
        }
    }

    /// GI apply — аналогично gi_trace_group.
    pub fn gi_apply_group(&self, parity: u32) -> &BindGroup {
        if parity.is_multiple_of(2) {
            &self.groups.gi_apply_a
        } else {
            &self.groups.gi_apply_b
        }
    }

    /// Поздний custom-indirect проход: группа 3 late-пайплайна (gi +
    /// ssr_delta текущего кадра + depth). Паритет — как у gi_apply_group.
    pub fn sg_screen_indirect_group(&self, parity: u32) -> &BindGroup {
        if let Some(group) = self.rt.directional_screen_group(parity) {
            return group;
        }
        if parity.is_multiple_of(2) {
            &self.groups.sg_screen_indirect_a
        } else {
            &self.groups.sg_screen_indirect_b
        }
    }

    pub fn cas_group(&self) -> &BindGroup {
        &self.groups.cas
    }

    /// DLAA (порт GShade DLAA.fx): edge — src intermediate (→ rt.dlaa),
    /// fuse — src rt.dlaa (→ rt.intermediate).
    pub fn dlaa_edge_group(&self) -> &BindGroup {
        &self.dlaa_edge_group
    }

    pub fn dlaa_fuse_group(&self) -> &BindGroup {
        &self.dlaa_fuse_group
    }

    /// SMAA 1x (порт SMAA.h v2.8): edge — src intermediate (→ smaa_edges),
    /// blend — src intermediate + smaa_weights (→ smaa_output).
    pub fn smaa_edge_group(&self) -> &BindGroup {
        &self.smaa_edge_group
    }

    pub fn smaa_blend_group(&self) -> &BindGroup {
        &self.smaa_blend_group
    }

    /// Группа весов SMAA: None до первой заливки LUT (prepare) — пасс
    /// пропускается со списка note_skip.
    pub fn smaa_weights_group(&self) -> Option<&BindGroup> {
        self.smaa_weights_group.as_ref()
    }

    /// CAS-группа по состоянию SMAA: включён — читает smaa_output, выкл —
    /// intermediate (старое поведение).
    pub fn cas_group_for(&self, smaa_enabled: bool) -> &BindGroup {
        if smaa_enabled {
            &self.groups.cas_smaa
        } else {
            &self.groups.cas
        }
    }

    /// Теневой атлас (диагностика).
    pub fn shadow_atlas_texture(&self) -> &Texture {
        &self.shadow_atlas
    }

    /// Свет-группа по паритету: читает историю теней, записанную в этом кадре.
    pub fn light_group(&self, parity: u32) -> &BindGroup {
        if parity.is_multiple_of(2) {
            &self.groups.light_a
        } else {
            &self.groups.light_b
        }
    }

    /// Свет-группа forward-пасса по паритету (shadow_vis истории кадра).
    pub fn fwd_light_group(&self, parity: u32) -> &BindGroup {
        &self.groups.fwd_fill[(parity % 2) as usize]
    }

    pub(crate) fn fwd_receiver_group(&self, parity: u32, live_sss: bool) -> &BindGroup {
        &self.groups.fwd_receiver[live_sss as usize][(parity % 2) as usize]
    }

    pub(crate) fn fwd_late_receiver_group(&self, parity: u32, live_sss: bool) -> &BindGroup {
        &self.groups.fwd_late_receiver[live_sss as usize][(parity % 2) as usize]
    }

    /// Группа бейка спекулярного IBL (источник неба + мипы кубмапы +
    /// BRDF LUT; пересобирается в ensure_sky_env вместе со sky-группой).
    pub fn env_spec_group(&self) -> &BindGroup {
        &self.env_spec_group
    }

    /// Группа марча теней (атлас + сэмплер).
    pub fn shadow_march_group(&self) -> &BindGroup {
        &self.groups.shadow_march
    }

    /// Группы blur поля видимости: H (vis→tmp) и V (tmp→vis).
    pub fn shadow_blur_h_group(&self) -> &BindGroup {
        &self.groups.shadow_blur_h
    }
    pub fn shadow_blur_v_group(&self) -> &BindGroup {
        &self.groups.shadow_blur_v
    }

    /// Группа SSR-фолбэка (маска, список, сцена, прокси, reflect-storage).
    pub fn ssr_fallback_group(&self) -> &BindGroup {
        &self.groups.ssr_fallback
    }

    /// Группа path tracer'а (accum + HDR-таргет + прокси).
    /// Группа path tracer'а по паритету кадра.
    /// Чётный кадр (0): читает историю A, пишет B (там история прошлого
    /// кадра — ровно один кадр давности). Нечётный (1): наоборот.
    pub fn pt_group(&self, parity: u32) -> &BindGroup {
        if parity.is_multiple_of(2) {
            &self.groups.pt_a
        } else {
            &self.groups.pt_b
        }
    }

    /// Группа итерации денойза à-trous: 0..3 — итерации цепочки, 4 —
    /// identity (денойз выключен: sample→b). parity выбирает, из какого
    /// буфера истории берётся σ (тот же, что читает resolve).
    pub fn pt_filter_group(&self, parity: u32, iter: usize) -> &BindGroup {
        &self.groups.pt_filter[(parity % 2) as usize][iter]
    }

    /// Группа итерации пост-полировки: 0 — pt_display→pol_a, 1 — pol_a→pol_b.
    pub fn pt_post_group(&self, iter: usize) -> &BindGroup {
        &self.groups.pt_post[iter]
    }

    /// Группа аддитивного применения непрямого света (фаза 5e).
    pub fn indirect_apply_group(&self) -> &BindGroup {
        &self.groups.indirect_apply
    }

    pub fn ssr_miss_buffer(&self) -> &Buffer {
        &self.ssr_miss_buffer
    }

    /// Группа теневого TAA по паритету (0: история B → выход A).
    pub fn shadow_taa_group(&self, parity: u32) -> &BindGroup {
        if parity.is_multiple_of(2) {
            &self.groups.shadow_taa_a
        } else {
            &self.groups.shadow_taa_b
        }
    }

    pub fn sky_group(&self) -> &BindGroup {
        &self.groups.sky
    }

    /// Equirect-бейк sky-графа (приёмник пасса бейка).
    pub fn sky_bake_view(&self) -> Option<&TextureView> {
        self.sky_bake_view.as_ref()
    }

    /// GTAO-группы: main и две итерации денойза (raw→hist→ssao).
    pub fn gtao_main_group(&self) -> &BindGroup {
        &self.groups.gtao_main
    }
    pub fn gtao_denoise_a_group(&self) -> &BindGroup {
        &self.groups.gtao_denoise_a
    }
    pub fn gtao_denoise_b_group(&self) -> &BindGroup {
        &self.groups.gtao_denoise_b
    }

    /// SAO-группы (второй AO): расчёт и сепарабельный блюр (a→b→sao).
    pub fn sao_main_group(&self) -> &BindGroup {
        &self.groups.sao_main
    }
    pub fn sao_blur_v_group(&self) -> &BindGroup {
        &self.groups.sao_blur_v
    }
    pub fn sao_blur_h_group(&self) -> &BindGroup {
        &self.groups.sao_blur_h
    }

    /// Группа шага стека compute-графов (SG15): step — индекс в стеке,
    /// is_last — писать в rt.ssao вместо цепочки.
    pub fn sg_compute_group(&self, step: usize, is_last: bool) -> &BindGroup {
        let parity = step % 2;
        let base = if is_last { 2 } else { 0 };
        &self.groups.sg_compute[base + parity]
    }

    /// TAA-группа по паритету кадра: 0 — история A (выход B), 1 — наоборот.
    pub fn taa_group(&self, parity: u32) -> &BindGroup {
        if parity.is_multiple_of(2) {
            &self.groups.taa_a
        } else {
            &self.groups.taa_b
        }
    }

    pub(crate) fn taa_input_group(&self, parity: u32, pre_active: bool) -> &BindGroup {
        if pre_active {
            &self.groups.taa_pre[(parity & 1) as usize]
        } else {
            self.taa_group(parity)
        }
    }

    /// View-выход TAA по паритету (совпадает с тем, что читает композит).
    pub fn taa_out_view(&self, parity: u32) -> &TextureView {
        if parity.is_multiple_of(2) {
            &self.rt.taa_b
        } else {
            &self.rt.taa_a
        }
    }

    /// Auto-exposure input for the selected HDR tap.
    pub fn exposure_group(&self, source: usize) -> &BindGroup {
        &self.groups.exposure[source]
    }

    /// Пирамида глубины (этап 34b): сид-группа и down-группы по уровням.
    pub fn depth_pyramid_seed_group(&self) -> &BindGroup {
        &self.groups.depth_pyramid_seed
    }

    pub fn depth_pyramid_down_groups(&self) -> &[BindGroup] {
        &self.groups.depth_pyramid_down
    }

    /// Число уровней пирамиды глубины (включая сид).
    pub fn depth_pyramid_levels(&self) -> u32 {
        self.rt.depth_pyramid_levels
    }

    /// DoF input: selected HDR color and depth.
    pub fn dof_group(&self, source: usize) -> &BindGroup {
        &self.groups.dof[source]
    }

    /// Source selected by the HDR frame plan.
    pub fn flares_group(&self, source: usize) -> &BindGroup {
        &self.groups.flares[source]
    }

    /// Bloom down: [0..4] select HDR; [4..] read previous pyramid levels.
    pub fn bloom_down_group(&self, idx: usize) -> &BindGroup {
        &self.groups.bloom_down[idx]
    }

    /// Bloom up: (узкий слой, слой своего размера) для up3..up0.
    pub fn bloom_up_group(&self, idx: usize) -> &BindGroup {
        &self.groups.bloom_up[idx]
    }

    pub(crate) fn composite_group(
        &self,
        parity: u32,
        color: crate::post_chain::HdrColor,
    ) -> &BindGroup {
        &self.groups.composite[(parity % 2) as usize][color.composite_slot()]
    }

    pub(crate) fn presentation_groups(&self, bypass_cas: bool) -> (&BindGroup, &BindGroup) {
        if bypass_cas {
            (&self.groups.blit_fallback, &self.groups.easu_fallback)
        } else {
            (self.blit_group(), self.easu_group())
        }
    }

    pub fn blit_group(&self) -> &BindGroup {
        &self.groups.blit
    }

    /// FSR EASU: читает sharpened (фаза 5).
    pub fn easu_group(&self) -> &BindGroup {
        &self.groups.easu
    }

    /// FSR RCAS: читает upscaled (фаза 5).
    pub fn rcas_group(&self) -> &BindGroup {
        &self.groups.rcas
    }
}

fn has_rgba_layer(desc: GpuTextureDescriptor, capacity: u32) -> bool {
    desc.slot_plus_one == 0 && desc.layer < capacity
}

#[cfg(test)]
mod memory_tests {
    use super::*;
    use crate::textures::{
        NativeTextureFormat, NativeTextureMip, NativeTexturePayload, TextureLibrary,
    };

    #[test]
    fn rgba_layer_respects_routing_and_capacity() {
        let mut desc = GpuTextureDescriptor {
            layer: 2,
            ..Default::default()
        };
        assert!(has_rgba_layer(desc, 3));
        assert!(!has_rgba_layer(desc, 2));
        desc.slot_plus_one = 1;
        assert!(!has_rgba_layer(desc, 3));
    }

    #[test]
    #[ignore = "requires hardware GPU with BC and fixed native sampling"]
    fn material_memory_pool_overflow_gpu() {
        let adapter = pollster::block_on(wgpu::Instance::default().request_adapter(
            &wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            },
        ))
        .expect("hardware GPU");
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        let limits = graphon_gfx::desktop_limits(&adapter);
        let arrays = wgpu::Features::TEXTURE_BINDING_ARRAY
            | wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING;
        if adapter.features().contains(arrays)
            && limits.max_binding_array_elements_per_shader_stage >= 2
        {
            check_pool_budget(
                &adapter,
                wgpu::Limits {
                    max_sampled_textures_per_shader_stage: 32,
                    ..limits.clone()
                },
            );
        }
        check_pool_budget(
            &adapter,
            wgpu::Limits {
                max_sampled_textures_per_shader_stage: 48,
                ..limits.clone()
            },
        );
        if limits.max_sampled_textures_per_shader_stage > 48 {
            check_pool_budget(&adapter, limits);
        }
    }

    fn check_pool_budget(adapter: &wgpu::Adapter, limits: wgpu::Limits) {
        let limited = limits.max_sampled_textures_per_shader_stage < 48;
        let mut features = wgpu::Features::TEXTURE_COMPRESSION_BC;
        if limited {
            features |= wgpu::Features::TEXTURE_BINDING_ARRAY
                | wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING;
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: features,
            required_limits: limits,
            ..Default::default()
        }))
        .expect("BC device");
        assert_eq!(
            texture_descriptor_table::supports_native_material_sampling(&device),
            !limited
        );
        if limited {
            assert!(texture_descriptor_table::supports_native_descriptors(
                &device
            ));
        }
        let slots = texture_descriptor_table::native_pool_slots(&device) as u32;
        let mut resources = FrameResources::new(
            &device,
            wgpu::TextureFormat::Bgra8UnormSrgb,
            (64, 64),
            (64, 64),
            crate::passes::gbuffer::NormalsMode::default(),
        );
        let mut library = TextureLibrary::with_white_layer();
        let mut ids = Vec::new();
        // Distinct BC1 widths force separate pools. Exercise both roles with
        // identical logical IDs, then shrink back below the slot limit.
        // Exercise the first overflow above the *actual* device budget,
        // including high-tier GPUs where 16 pools fit without fallback.
        let target_pools = slots.saturating_add(1).max(16);
        for i in 1..=target_pools {
            let id = library.push(format!("bc1-{i}"), &[0, 0, 0, 255], 1, 1);
            library
                .set_native_texture(
                    id,
                    Some(NativeTexturePayload {
                        format: NativeTextureFormat::Bc1,
                        srgb: true,
                        mips: vec![NativeTextureMip {
                            width: 4 * i,
                            height: 4,
                            bytes: vec![0; 8 * i as usize],
                        }],
                    }),
                )
                .unwrap();
            ids.push(id);
            if [4, 5, 8, 16, slots, target_pools].contains(&i) {
                resources.ensure_textures(&device, &queue, &library, &library);
                let overflow = i.saturating_sub(slots);
                for role in [TextureRole::Color, TextureRole::Data] {
                    let bound = ids
                        .iter()
                        .filter(|&&id| {
                            resources
                                .gpu_texture_descriptor(role, id)
                                .unwrap()
                                .slot_plus_one
                                != 0
                        })
                        .count();
                    assert_eq!(bound as u32, i.min(slots));
                }
                let memory = resources.material_texture_memory();
                assert_eq!(
                    memory.fallback_only_bytes,
                    u64::from(4 + 2 * overflow) * 1_398_100,
                    "overflow must reside only in fallback, never in both pools"
                );
                assert_eq!(memory.unused_rgba_bytes(), 0);
                let native_pools = i.min(slots);
                assert_eq!(memory.native_pool_count, (2 * native_pools) as usize);
                assert_eq!(
                    memory.native_resident_texture_count,
                    (2 * native_pools) as usize
                );
                assert_eq!(
                    memory.fallback_resident_texture_count,
                    (4 + 2 * overflow) as usize
                );
                assert_eq!(
                    memory.unresident_pool_candidate_count,
                    (2 * overflow) as usize
                );
                assert_eq!(memory.unaddressable_native_pool_bytes, 0);
                assert_eq!(
                    memory.native_reserved_bytes,
                    8 * u64::from(native_pools * (native_pools + 1)),
                    "only selected native pools may retain GPU backing"
                );
                assert_eq!(
                    memory.total_reserved_bytes(),
                    memory.native_reserved_bytes + memory.rgba_reserved_bytes
                );
                eprintln!("budget={slots} pools_per_role={i} {memory:?}");
                assert_eq!(
                    resources.indexed_pool_reserved_bytes(),
                    u64::from(4 + 2 * overflow) * 1_398_100
                );
                assert_eq!(
                    resources.compatibility_duplicate_bytes(),
                    0,
                    "overflow must not retain an unaddressable native allocation"
                );
            }
        }
        for &id in &ids[4..] {
            library.set_native_texture(id, None).unwrap();
            assert!(library.set_native_rgba_enabled(id, false));
        }
        resources.ensure_textures(&device, &queue, &library, &library);
        assert_eq!(
            resources.material_texture_memory().fallback_only_bytes,
            u64::from(4 + 2 * (target_pools - slots.min(4))) * 1_398_100
        );
        assert_eq!(resources.compatibility_duplicate_bytes(), 0);
    }
}
