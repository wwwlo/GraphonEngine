//! Renderer: подготовка кадра — CSM, запись frame-uniforms, аплоад ассетов (этап R6: механический вынос из stage.rs без изменения логики).
use super::*;
use graphon_runtime_config::Key as RuntimeKey;

/// A previous pose is meaningful only in the same skeleton, mesh generation and
/// joint-addressing layout. The descriptor is retained alongside the compact matrices.
pub(crate) struct PreviousSkinBlock {
    mesh: crate::mesh::MeshId,
    generation: u64,
    scene_serial: u64,
    skeleton_override: Option<std::sync::Arc<crate::anim::Skeleton>>,
    header_slots: usize,
    pub(super) block: Vec<Mat4>,
}

pub(super) fn resolve_previous_skin_palette(
    snapshot: &RenderSnapshot,
    history_valid: bool,
    previous: &mut std::collections::HashMap<u64, PreviousSkinBlock>,
) -> Vec<Mat4> {
    use crate::anim::{skin_physical_base, SkinPaletteView};
    use std::collections::hash_map::Entry;
    use std::sync::Arc;
    if snapshot.skin_palette.is_empty() {
        previous.clear();
        return Vec::new();
    }

    // Unknown, newly visible and layout-changing actors get zero *deformation*
    // motion. Camera and object motion are still generated normally.
    let mut resolved = snapshot.skin_palette.clone();
    let mut seen = std::collections::HashSet::with_capacity(previous.len());
    for inst in snapshot.instances.iter() {
        let Some(mesh) = snapshot.meshes.try_asset(inst.mesh) else {
            continue;
        };
        let Some(skin) = &mesh.skin else { continue };
        let Some(view) = SkinPaletteView::new(
            &snapshot.skin_palette,
            inst.skin_base,
            skin.skeleton.num_joints(),
        ) else {
            continue;
        };
        // SURF sections share the same actor and palette, even after draw reordering.
        if !seen.insert(inst.object_id) {
            continue;
        }
        let source = snapshot.skin_skeleton_overrides.get(&inst.object_id);
        let current = view.block();
        let header = view.metadata();
        let base = skin_physical_base(inst.skin_base);
        match previous.entry(inst.object_id) {
            Entry::Occupied(mut entry) => {
                let old = entry.get_mut();
                let same_source = match (old.skeleton_override.as_ref(), source) {
                    (None, None) => true,
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    _ => false,
                };
                if history_valid
                    && !snapshot.reset_history
                    && same_source
                    && old.mesh == inst.mesh
                    && old.generation == mesh.generation
                    && old.scene_serial == snapshot.scene_serial
                    && old.header_slots == header.len()
                    && old.block.len() == current.len()
                    && old.block[..header.len()] == *header
                {
                    // Previous pose goes at THIS frame's physical address. Never
                    // reuse old base after actor removal/reordering or LOD changes.
                    resolved[base + header.len()..base + current.len()]
                        .copy_from_slice(&old.block[header.len()..]);
                }
                old.mesh = inst.mesh;
                old.generation = mesh.generation;
                old.scene_serial = snapshot.scene_serial;
                if !same_source {
                    old.skeleton_override = source.cloned();
                }
                old.header_slots = header.len();
                old.block.clear();
                old.block.extend_from_slice(current);
            }
            Entry::Vacant(entry) => {
                entry.insert(PreviousSkinBlock {
                    mesh: inst.mesh,
                    generation: mesh.generation,
                    scene_serial: snapshot.scene_serial,
                    skeleton_override: source.cloned(),
                    header_slots: header.len(),
                    block: current.to_vec(),
                });
            }
        }
    }
    previous.retain(|id, _| seen.contains(id));
    resolved
}

/// Offset projected NDC coordinates without assuming perspective or orthographic
/// projection. In column-major matrices each clip-space x/y row must receive
/// the corresponding multiple of the clip-space w row.
fn projection_with_ndc_jitter(proj: Mat4, jx: f32, jy: f32) -> Mat4 {
    let mut cols = proj.to_cols_array();
    for col in cols.chunks_exact_mut(4) {
        col[0] += jx * col[3];
        col[1] += jy * col[3];
    }
    Mat4::from_cols_array(&cols)
}

impl Renderer {
    /// Submit only the physical pose blocks. A possible current-only morph tail
    /// starts immediately after their metadata and matrices.
    pub(super) fn upload_skin_palettes(
        &mut self,
        device: &Device,
        uploads: &mut FrameUploads,
        snapshot: &RenderSnapshot,
        morph_data: &[f32],
    ) {
        let pose_slots = snapshot.skin_palette.len() as u64;
        let has_payload = pose_slots != 0 || !morph_data.is_empty();
        let previous_slots = pose_slots.max(has_payload as u64);
        let current_slots = previous_slots + (morph_data.len() as u64).div_ceil(16);
        let fits =
            self.resources
                .ensure_skin_upload_capacity(device, current_slots, previous_slots);
        let prep = &mut self.last_prep_breakdown;
        prep.skin_palette_budget_fallback = !fits;
        prep.skin_palette_current_bytes = if fits { pose_slots * 64 } else { 0 };
        prep.skin_palette_previous_bytes = prep.skin_palette_current_bytes;
        prep.skin_morph_upload_bytes = if fits { morph_data.len() as u64 * 4 } else { 0 };
        prep.skin_palette_upload_bytes = 0;
        if !fits {
            self.prev_skin_blocks.clear();
            self.prev_morph_weights.clear();
            let identity = Mat4::IDENTITY.to_cols_array();
            uploads.write_buffer(&self.resources.skin_palette_buffer, 0, f32_bytes(&identity));
            uploads.write_buffer(
                &self.resources.prev_skin_palette_buffer,
                0,
                f32_bytes(&identity),
            );
            prep.skin_palette_upload_bytes = 128;
        } else if has_payload {
            let previous = resolve_previous_skin_palette(
                snapshot,
                self.prev_view_proj.is_some(),
                &mut self.prev_skin_blocks,
            );
            let mut flat =
                Vec::with_capacity(snapshot.skin_palette.len().max(1) * 16 + morph_data.len());
            let mut prev_flat = Vec::with_capacity(previous.len() * 16);
            for m in &snapshot.skin_palette {
                flat.extend_from_slice(&m.to_cols_array());
            }
            for m in &previous {
                prev_flat.extend_from_slice(&m.to_cols_array());
            }
            if flat.is_empty() {
                flat.extend_from_slice(&Mat4::IDENTITY.to_cols_array());
            }
            if prev_flat.is_empty() {
                prev_flat.extend_from_slice(&Mat4::IDENTITY.to_cols_array());
            }
            flat.extend_from_slice(morph_data);
            // Includes both bound poses, compact descriptors and any identity
            // placeholder for morph-only draws. Morph sidecar bytes are separate.
            prep.skin_palette_upload_bytes =
                (flat.len() + prev_flat.len()) as u64 * 4 - prep.skin_morph_upload_bytes;
            uploads.write_buffer(&self.resources.skin_palette_buffer, 0, f32_bytes(&flat));
            uploads.write_buffer(
                &self.resources.prev_skin_palette_buffer,
                0,
                f32_bytes(&prev_flat),
            );
        } else {
            self.prev_skin_blocks.clear();
        }
        prep.skin_palette_reserved_bytes = self.resources.skin_palette_buffer.size()
            + self.resources.prev_skin_palette_buffer.size();
    }

    /// Каскады CSM кадра: при активном солнце — fit_cascades; диагностика
    /// (level ≥ 3.5) подменяет матрицы камерой, изолируя теневой пасс от
    /// CSM-математики.
    pub(crate) fn compute_csm(snapshot: &RenderSnapshot) -> Vec<crate::csm::Cascade> {
        let cam = &snapshot.camera;
        if let Some(sun) = snapshot.direct_sun() {
            let sun_dir = sun.dir_to_light;
            // Настройки теней узла «Мир»: границы каскадов — ручные сплиты,
            // АБСОЛЮТНЫЕ метры (не масштабируются ни max_distance сцены,
            // ни far камеры; последний каскад = min(max_distance, far));
            // near_pad — отступ ближней плоскости к солнцу, ручка вместо
            // радиуса крупнейшего кастера.
            let sh = snapshot.shadows.validated();
            let far_shadow = cam.far.min(sh.max_distance.max(cam.near + 1.0));
            let splits = sh.split_distances_for(far_shadow);
            let mut cascades = fit_cascades(cam, sun_dir, &splits, sh.near_pad, sh.tile_size());
            // Диагностика (level ≥ 3.5): каскад 0 = матрица камеры (изоляция бага
            // теневого пасса от CSM-математики).
            if snapshot.shadow_debug && snapshot.shadow_debug_level >= 3.5 {
                for cascade in cascades.iter_mut() {
                    cascade.view_proj = cam.view_proj;
                    cascade.split_far = cam.far;
                    cascade.radius = SHADOW_DEBUG_CASCADE_RADIUS;
                }
            }
            cascades
        } else {
            Vec::new()
        }
    }

    /// Записывает все CPU-входы кадра в uniform/storage-буферы (write_buffer
    /// может блокироваться на занятой очереди — поэтому отдельно от стадий).
    /// Возвращает view_proj кадра для книги состояний (prev_*).
    pub(crate) fn prepare_frame_uniforms(
        &mut self,
        device: &Device,
        queue: &Queue,
        uploads: &mut FrameUploads,
        snapshot: &RenderSnapshot,
        post: &crate::snapshot::PostSettingsSnapshot,
        internal_size: (u32, u32),
        target_size: (u32, u32),
        csm: &[crate::csm::Cascade],
        mirror_light: Option<glam::Vec3>,
        photo: bool,
        reset_post_history: bool,
    ) -> Result<Mat4, String> {
        // Preflight the same reservations used by both mesh and instance growth
        // before any oversized GPU buffers or shadow lists can be created.
        let resident_count = crate::procedural_scatter::total_instance_slots(snapshot);
        let count = resident_count as u64;
        if count > self.resources.instance_capacity
            || snapshot.meshes.len() as u64 > self.resources.cull_capacity
        {
            let limits = device.limits();
            let max_objects = limits
                .max_buffer_size
                .min(u64::from(limits.max_storage_buffer_binding_size))
                / resources::INSTANCE_RECORD_SIZE;
            if count > max_objects {
                return Err(format!(
                    "GPU Object arena needs {count} records; device supports {max_objects}"
                ));
            }
            let inst = self
                .resources
                .instance_capacity
                .max(count.next_power_of_two().min(max_objects));
            let mesh = self
                .resources
                .cull_capacity
                .max((snapshot.meshes.len() as u64).next_multiple_of(8));
            let preflight = self
                .resources
                .graph_draw_capacity
                .reserve(0, 0, mesh, inst, &limits)?;
            if self.resources.set_graph_draw_capacity(device, preflight) {
                self.graph_sources = Default::default();
                self.graph_pages = Default::default();
                self.graph_eligibility.invalidate();
            }
        }
        self.last_prep_breakdown = Default::default();
        if self.scatter_gpu.is_none()
            && crate::procedural_scatter::attached_scene(snapshot)
                .is_some_and(|scene| !scene.tiles.is_empty())
        {
            self.scatter_gpu = Some(crate::procedural_scatter::GpuScatter::new(device, queue));
        }
        self.gpu_prep_pairs.clear();
        self.resources.tess_prepared_for_rt = false;
        let num_lights = snapshot.lights.len().min(MAX_POINT_LIGHTS) as u32;
        let aspect = internal_size.0 as f32 / internal_size.1.max(1) as f32;
        let uniforms_start = Instant::now();
        let view_proj = self.write_frame_uniforms(
            device,
            queue,
            uploads,
            snapshot,
            post,
            internal_size,
            target_size,
            aspect,
            num_lights,
            csm,
            mirror_light,
            photo,
            reset_post_history,
        );
        self.last_prep_breakdown.frame_uniforms_ms =
            uniforms_start.elapsed().as_secs_f32() * 1000.0;
        // SMAA 1x: area/search LUT — как blue-noise (ленивая заливка queue;
        // у Texture нет mapped_at_creation). Официальные текстуры SMAA 2.8
        // (shaders/data/*.bin, area 160×560 RG8 — bilinear, search 66×33 R8 —
        // point). Одноразово: LUT не зависят от размера таргетов.
        if self.resources.smaa_area_lut.is_none() {
            const AREA_W: u32 = 160;
            const AREA_H: u32 = 560;
            const SEARCH_W: u32 = 66;
            const SEARCH_H: u32 = 33;
            let area_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("smaa area lut"),
                size: wgpu::Extent3d {
                    width: AREA_W,
                    height: AREA_H,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rg8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                area_tex.as_image_copy(),
                include_bytes!("../../../../shaders/data/smaa_area.bin"),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(AREA_W * 2),
                    rows_per_image: Some(AREA_H),
                },
                wgpu::Extent3d {
                    width: AREA_W,
                    height: AREA_H,
                    depth_or_array_layers: 1,
                },
            );
            let search_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("smaa search lut"),
                size: wgpu::Extent3d {
                    width: SEARCH_W,
                    height: SEARCH_H,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                search_tex.as_image_copy(),
                include_bytes!("../../../../shaders/data/smaa_search.bin"),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(SEARCH_W),
                    rows_per_image: Some(SEARCH_H),
                },
                wgpu::Extent3d {
                    width: SEARCH_W,
                    height: SEARCH_H,
                    depth_or_array_layers: 1,
                },
            );
            let nearest = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("smaa nearest"),
                mag_filter: wgpu::FilterMode::Nearest,
                min_filter: wgpu::FilterMode::Nearest,
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                ..Default::default()
            });
            let area_view = area_tex.create_view(&wgpu::TextureViewDescriptor::default());
            let search_view = search_tex.create_view(&wgpu::TextureViewDescriptor::default());
            self.resources.smaa_weights_group = Some(FrameResources::build_smaa_weights_group(
                device,
                &self.resources.bgl_smaa_weights,
                &self.resources.rt,
                &self.resources.linear_sampler,
                &area_view,
                &search_view,
                &nearest,
            ));
            self.resources.smaa_area_lut = Some((area_tex, area_view));
            self.resources.smaa_search_lut = Some((search_tex, search_view));
            self.resources.smaa_nearest_sampler = Some(nearest);
        }
        // Выбор LOD кадра (49e): один расчёт до записей инстансов и
        // бакетов — оба пути согласованы; гистерезис по стабильным id.
        if self.lod_state.len() > 4 * self.resources.instance_capacity as usize {
            self.lod_state.clear();
        }
        // Тесселяция: план кадра (меш → настройки материала) и параметры
        // cs_tessellate — до выбора LOD и записей инстансов: сферы границ
        // раздуваются на амплитуду смещения, cull-аргументы слота LOD0
        // считают тесселированные буферы. Бинд-группы — после ensure_meshes
        // (GPU-буферы источника), см. ниже.
        self.tess_plan = super::frame_data::build_tess_plan(snapshot);
        // Do not tessellate the final solver topology a second time.
        self.tess_plan
            .retain(|mesh, _| !self.resources.deformable_gpu.is_registered(*mesh));
        self.resources
            .ensure_tess_capacity(device, snapshot.meshes.len() as u64);
        self.resources
            .prune_tess_states(&self.tess_plan.keys().copied().collect());
        {
            // Проксимити стадии 2: max экранный радиус инстансов меша
            // (формула LOD-кластеров). Решение — с гистерезисом, прошлое
            // значение хранит само состояние.
            let tan_half_fov = 1.0 / snapshot.camera.proj.to_cols_array()[5];
            let mut r_screen_max: std::collections::HashMap<crate::mesh::MeshId, f32> =
                std::collections::HashMap::new();
            for inst in &snapshot.instances {
                let Some(entry) = self.tess_plan.get(&inst.mesh) else {
                    continue;
                };
                if entry.settings.stage2.is_none() {
                    continue;
                }
                let asset = snapshot.meshes.asset(inst.mesh);
                let m = &inst.model;
                let scale = m
                    .x_axis
                    .length()
                    .max(m.y_axis.length())
                    .max(m.z_axis.length());
                let radius = (asset.bounds_radius + entry.inflate) * scale * 1.05;
                let center = (*m * Vec3::from(asset.bounds_center).extend(1.0)).truncate();
                let dist = (center - snapshot.camera.position).length();
                let r = radius / (dist * tan_half_fov + 1e-6);
                r_screen_max
                    .entry(inst.mesh)
                    .and_modify(|e| *e = e.max(r))
                    .or_insert(r);
            }
            // Два слота на меш по UNIFORM_SLOT_BYTES (256 Б = 64 f32):
            // стадия 1 на base = id·2·64, стадия 2 — base+64. TessParams
            // занимает первые 48 байт слота (зеркалит TessParams в шейдере).
            let mut params = vec![0f32; (self.resources.tess_params_capacity * 2 * 64) as usize];
            for (id, entry) in &self.tess_plan {
                let asset = snapshot.meshes.asset(*id);
                let tris = (asset.index_count() / 3) as u64;
                self.resources.ensure_tess_state(
                    device,
                    *id,
                    tris,
                    asset.generation,
                    entry.settings,
                );
                // Проксимити-решение и effective-масштаб (читают пассы/encode).
                {
                    let threshold = entry
                        .settings
                        .stage2
                        .map(|s2| s2.screen_threshold)
                        .unwrap_or(f32::INFINITY);
                    let r = r_screen_max.get(id).copied().unwrap_or(0.0);
                    if let Some(st) = self.resources.tess_state_mut(*id) {
                        st.stage2_active = if st.factor2 == 0 {
                            false
                        } else if st.stage2_active {
                            r > threshold / super::frame_data::LOD_HYSTERESIS
                        } else {
                            r > threshold
                        };
                        let eff = st.factor * if st.stage2_active { st.factor2 } else { 1 };
                        st.effective_n2 = (eff as u64) * (eff as u64);
                    }
                }
                let Some(st) = self.resources.tess_state(*id) else {
                    continue;
                };
                let slot = id.0 as usize * 2 * 64;
                params[slot] = st.factor as f32;
                params[slot + 1] = tris as f32;
                params[slot + 2] = entry.texture_height as f32;
                params[slot + 3] = snapshot.time_s;
                params[slot + 4] = entry.settings.height_scale;
                params[slot + 5] = entry.settings.height_bias;
                params[slot + 6] = entry.settings.uv_tiling;
                params[slot + 8] = asset.cpu.vertices.len() as f32;
                params[slot + 9] = asset.index_count() as f32;
                // Слот стадии 2: источник — выход стадии 1 (его счётчики).
                if st.factor2 > 0 {
                    let s2 = entry.settings.stage2.expect("factor2 > 0");
                    let s2slot = slot + 64;
                    params[s2slot] = st.factor2 as f32;
                    params[s2slot + 1] = (st.index_count / 3) as f32;
                    params[s2slot + 2] = entry.texture_height as f32;
                    params[s2slot + 3] = snapshot.time_s;
                    params[s2slot + 4] = s2.height_scale;
                    params[s2slot + 5] = s2.height_bias;
                    params[s2slot + 6] = s2.uv_tiling;
                    params[s2slot + 8] = st.vert_count as f32;
                    params[s2slot + 9] = st.index_count as f32;
                }
            }
            uploads.write_buffer(&self.resources.tess_params_buffer, 0, f32_bytes(&params));
        }
        self.frame_lods = select_frame_lods(snapshot, &mut self.lod_state);
        let scene_prepare_start = Instant::now();
        self.upload_scene_assets(
            device,
            queue,
            uploads,
            snapshot,
            aspect,
            view_proj,
            internal_size.1,
            resident_count,
        );
        self.prepare_transport_links(uploads, snapshot, internal_size);
        let scene_prepare_ms = scene_prepare_start.elapsed().as_secs_f32() * 1000.0;
        self.last_prep_breakdown.scene_dynamic_ms =
            (scene_prepare_ms - self.last_prep_breakdown.scene_assets_ms).max(0.0);
        let cull_data_start = Instant::now();
        self.write_cull_and_graph_data(device, queue, uploads, snapshot, csm)?;
        // Mesh and Object capacities (and the sided-routing budget) may have
        // changed this frame. Upload the mini-CSM lists only after that state
        // is final, so encoding and upload resolve identical span offsets.
        self.upload_planar_shadow_lists(uploads, snapshot);
        self.last_prep_breakdown.cull_data_ms = cull_data_start.elapsed().as_secs_f32() * 1000.0;

        // Декали: один storage-буфер на весь массив (60 слов = 240 Б
        // на запись; зеркалит struct Decal в shaders/decal.wgsl). Слои/флаги
        // — u32, пишутся битовым представлением в f32-слот (байты те же).
        if !snapshot.decals.is_empty() {
            let tiles =
                crate::passes::decals::bin_decals(&snapshot.decals, view_proj, internal_size);
            let record_words =
                crate::snapshot::MAX_DECALS * (resources::DECAL_RECORD_SIZE as usize / 4);
            let graphs = crate::passes::decals::frame_graphs(snapshot);
            let variants = crate::passes::decals::frame_variants(&graphs);
            let page_words = crate::shader_graph::SG_PARAMS_PAGE_FLOATS;
            let pages_end = record_words + crate::snapshot::MAX_DECALS * page_words;
            let mut data = Vec::with_capacity(pages_end + tiles.len());
            for decal in snapshot.decals.iter().take(crate::snapshot::MAX_DECALS) {
                data.extend_from_slice(&decal.model.to_cols_array());
                data.extend_from_slice(&decal.inv_model.to_cols_array());
                data.extend_from_slice(&[decal.color.x, decal.color.y, decal.color.z, decal.alpha]);
                let (graph_id, page_id) =
                    crate::passes::decals::graph_indices(decal, &graphs, &variants);
                data.extend_from_slice(&[
                    decal.roughness,
                    decal.metal,
                    graph_id as f32,
                    page_id as f32,
                ]);
                data.push(f32::from_bits(decal.albedo_layer));
                data.push(f32::from_bits(decal.normal_layer));
                data.push(f32::from_bits(decal.mr_layer));
                data.push(f32::from_bits(decal.blend));
                let prev = crate::passes::decals::previous_decal_model(
                    decal,
                    &self.prev_decal_models,
                    self.prev_view_proj.is_some(),
                );
                data.extend_from_slice(&prev.to_cols_array());
            }
            // Fixed record array followed by the runtime array of tile bitmasks.
            data.resize(record_words, 0.0);
            for graph in graphs {
                data.extend_from_slice(&graph.params_page);
            }
            data.resize(pages_end, 0.0);
            data.extend(tiles.into_iter().map(f32::from_bits));
            uploads.write_buffer(
                self.resources.decal_storage(),
                0,
                frame_uniform_as_bytes(&data),
            );
        }

        for cascade in 0..csm.len() {
            if let Some(c) = csm.get(cascade) {
                uploads.write_buffer(
                    self.resources.shadow_vp(cascade).1,
                    0,
                    frame_uniform_as_bytes(&c.view_proj.to_cols_array()),
                );
            }
        }

        Ok(view_proj)
    }

    /// Publish this frame's link validity after current scene assets and RT geometry are prepared.
    fn prepare_transport_links(
        &mut self,
        uploads: &mut FrameUploads,
        snapshot: &RenderSnapshot,
        internal_size: (u32, u32),
    ) {
        let cam = &snapshot.camera;
        self.profiler_transport_prior = false;
        let raw_bytes = crate::resources::pt_accum_size(internal_size);
        if self.resources.pt_sample.size() > raw_bytes {
            // Ordered upload before this frame's trace. No mapped history or GPU fence.
            let key = super::scene_keys::transport_scene_key(snapshot)
                ^ self.resources.material_data_tex_version.rotate_left(17);
            // The currently PREPARED acceleration structure, including changes to
            // BLAS/TLAS, tessellation/LOD and material bindings. Never hash instances
            // or retain/clobber their immutable extraction storage for this cache.
            let arena = self.gi_proxy_cache.key;
            let fwd = (-cam.inv_view.z_axis.truncate()).normalize_or_zero();
            let cut = self
                .prev_camera_pos
                .is_none_or(|p| p.distance(cam.position) > 5.0);
            let adaptive = self.resources.transport_publisher.is_none();
            let previously_active = self.transport_prev.is_some();
            let eligible = (!adaptive
                || (snapshot.pt_temporal_enabled && snapshot.pt_accum_enabled))
                && !snapshot.shadows.dithering.strict_camera()
                && arena.is_some()
                && self.tess_plan.is_empty()
                && !self.ray_scene.has_displacement()
                && !self.resources.deformable_gpu.is_active()
                && snapshot.skin_palette.is_empty()
                && snapshot.surface_graphs.is_empty()
                && snapshot.sky_source.graph().is_none()
                && snapshot.debug_view != crate::debug_view::DebugView::PathTrace
                && (snapshot.indirect_enabled
                    || snapshot.debug_view == crate::debug_view::DebugView::Indirect);
            if let Some(publisher) = &self.resources.transport_publisher {
                publisher.set_enabled(eligible);
            }
            let have_prior = eligible
                && !cut
                && !snapshot.reset_history
                && self.prev_view_proj.is_some()
                && self.transport_prev.as_ref().is_some_and(|prev| {
                    prev.lighting == key
                        && prev.frame.checked_add(1) == Some(self.frame_index)
                        && Some(prev.geometry) == arena
                        && prev.forward.dot(fwd) >= 0.5
                });
            self.profiler_transport_prior = have_prior;
            self.transport_prev = arena.filter(|_| eligible).map(|geometry| {
                crate::resources::transport_links::History {
                    lighting: key,
                    geometry,
                    frame: self.frame_index,
                    forward: fwd,
                }
            });
            // Exact small integers in float storage; wrapping never aliases a skipped frame
            // because CPU independently checks the untruncated consecutive frame number.
            let stamp = (self.frame_index & 0x0f_ffff) as f32;
            let diag = self
                .resources
                .pt_sample
                .usage()
                .contains(wgpu::BufferUsages::COPY_SRC);
            uploads.write_buffer(
                &self.resources.pt_sample,
                raw_bytes,
                frame_uniform_as_bytes(&[
                    stamp,
                    have_prior as u32 as f32,
                    if adaptive && !eligible && previously_active {
                        -1.0
                    } else {
                        eligible as u32 as f32
                    },
                    diag as u32 as f32,
                ]),
            );
        } else {
            self.transport_prev = None;
        }
    }

    /// Джиттер TAA, frame/lights uniform'ы, параметры пост-стека (Beautify)
    /// и локальные туманные объёмы. Возвращает view_proj кадра.
    fn write_frame_uniforms(
        &mut self,
        device: &Device,
        queue: &Queue,
        uploads: &mut FrameUploads,
        snapshot: &RenderSnapshot,
        post: &crate::snapshot::PostSettingsSnapshot,
        internal_size: (u32, u32),
        target_size: (u32, u32),
        aspect: f32,
        num_lights: u32,
        csm: &[crate::csm::Cascade],
        mirror_light: Option<glam::Vec3>,
        photo: bool,
        reset_post_history: bool,
    ) -> Mat4 {
        let cam = &snapshot.camera;
        // --- Джиттер TAA (Гальтон 2/3, 8 фаз) -----------------------------
        // Только при включённом TAA: без накопления дрожание некому
        // сглаживать — сырой кадр микроплавает по 8-фазному циклу.
        let strict = snapshot.shadows.dithering.strict_camera();
        let (jx, jy) =
            if !strict && snapshot.taa_enabled && self.resources.rt.dither_camera.is_none() {
                let jitter_index = (self.frame_index % TAA_JITTER_PHASES) as u32 + 1;
                (
                    (halton(jitter_index, 2) - 0.5) * 2.0 / internal_size.0.max(1) as f32,
                    (halton(jitter_index, 3) - 0.5) * 2.0 / internal_size.1.max(1) as f32,
                )
            } else {
                (0.0, 0.0)
            };
        // Apply the NDC shift to *every* projection column: clip.xy += jitter * clip.w.
        // For perspective projections clip.w comes from column 2 (p[11]), not
        // column 3 (p[15] = 0). The old code therefore applied no jitter to
        // perspective cameras, leaving hashed foliage noise unfiltered by TAA.
        self.current_jitter_ndc = [jx, jy];
        let proj_jittered = projection_with_ndc_jitter(cam.proj, jx, jy);
        let view_proj = proj_jittered * cam.view;
        let inv_view_proj = view_proj.inverse();

        let prev_view_proj = self.prev_view_proj.unwrap_or(view_proj);
        // Первый кадр / выключенный TAA — alpha=1 (прозрачная история);
        // иначе — вес истории из снапшота (ползунок редактора).
        let taa_alpha = if !strict
            && !reset_post_history
            && snapshot.taa_enabled
            && self.prev_view_proj.is_some()
        {
            snapshot.taa_history_alpha
        } else {
            1.0
        };

        // Path tracer: reset накопления при движении камеры и при входе в
        // режим (анимация сцены не сбрасывает — сойдшийся кадр показывает
        // «призраки» траекторий, см. комментарий pathtrace.wgsl).
        if snapshot.debug_view == crate::debug_view::DebugView::PathTrace
            && snapshot.pt_accum_enabled
            && snapshot.sky_source.atmosphere().is_some()
        {
            if snapshot.reset_history || self.resources.pt_cloud_time.is_none() {
                self.resources.pt_cloud_time = Some(snapshot.time_s);
            }
        } else {
            self.resources.pt_cloud_time = None;
        }
        let sky_plan = crate::passes::env_spec::SkyPlan::for_frame(
            snapshot,
            &self.resources,
            self.frame_index,
        );
        let sky_key = sky_plan.key;
        let transport_sky =
            if snapshot.celestial.automatic || snapshot.sky_source.atmosphere().is_some() {
                sky_plan.source
            } else {
                sky_key
            };
        let pt_key = pt_scene_key(snapshot, snapshot.pt_temporal_enabled) ^ sky_key;
        let pt_reset = strict || self.pt_prev_key != Some(pt_key);
        self.pt_prev_key = (!strict).then_some(pt_key);

        // A RGB history only exists for temporal SSRTGI; never allocate it for
        // debug counters, strict frame rendering or other GI algorithms.
        let ycocg_active = snapshot.ssrtgi_ycocg_active()
            && !self.resources.rt.rgb_audit
            && self.resources.rt.directional_sh().is_none();
        let new_ycocg_history = ycocg_active && self.resources.rt.ycocg.is_none();
        if new_ycocg_history {
            self.resources.rt.ycocg = Some(crate::resources::ycocg_history::YcocgHistory::new(
                device,
                &self.resources.rt,
                &self.resources.frame_buffer,
            ));
        } else if !ycocg_active {
            self.resources.rt.ycocg = None;
        }
        let rgb_active = snapshot.ssrtgi_rgb_active()
            && !ycocg_active
            && snapshot.gi_accum_enabled
            && !strict
            && !self.resources.rt.rgb_audit;
        let new_rgb_history = rgb_active && self.resources.rt.rgb_motion.is_none();
        if new_rgb_history {
            self.resources.rt.rgb_motion =
                Some(crate::resources::rgb_motion::RgbMotionHistory::new(
                    device,
                    &self.resources.rt,
                    &self.resources.frame_buffer,
                ));
        } else if !rgb_active {
            self.resources.rt.rgb_motion = None;
        }
        let gi_key = gi_scene_key(snapshot) ^ transport_sky;
        let rgb_cut = self
            .resources
            .rt
            .rgb_motion
            .as_mut()
            .is_some_and(|history| {
                let forward = -cam.inv_view.z_axis.truncate().normalize_or_zero();
                let previous_forward = history.previous_forward.replace(forward);
                snapshot.reset_history
                    || self
                        .prev_camera_pos
                        .is_some_and(|p| p.distance(cam.position) > 5.0)
                    || previous_forward.is_none_or(|f| f.dot(forward) < 0.5)
            });
        let ycocg_cut = self.resources.rt.ycocg.as_mut().is_some_and(|history| {
            let forward = -cam.inv_view.z_axis.truncate().normalize_or_zero();
            let previous = history.previous_forward.replace(forward);
            snapshot.reset_history
                || self
                    .prev_camera_pos
                    .is_some_and(|p| p.distance(cam.position) > 5.0)
                || previous.is_none_or(|f| f.dot(forward) < 0.5)
        });
        let gi_reset = strict
            || new_rgb_history
            || rgb_cut
            || new_ycocg_history
            || ycocg_cut
            || self.gi_prev_key != Some(gi_key)
            || self.prev_view_proj.is_none();
        self.gi_prev_key = (!strict).then_some(gi_key);

        if let Some(temporal) = self
            .resources
            .rt
            .directional_sh()
            .and_then(|sh| sh.temporal())
        {
            let key = super::scene_keys::gi_sh_scene_key(snapshot) ^ transport_sky;
            let fwd = (-cam.view.z_axis.truncate()).normalize();
            // Teleports and abrupt cuts should reset even if no explicit cut flag
            // was supplied. Normal orbit/pan motion keeps the SH key unchanged.
            let cut = self
                .prev_camera_pos
                .is_some_and(|p| p.distance(cam.position) > 5.0)
                || self.prev_camera_fwd.is_some_and(|prev| prev.dot(fwd) < 0.5);
            let reset = strict
                || self.gi_sh_prev_key != Some(key)
                || self.prev_view_proj.is_none()
                || snapshot.reset_history
                || cut;
            self.gi_sh_prev_key = (!strict).then_some(key);
            uploads.write_buffer(
                &temporal.params,
                0,
                frame_uniform_as_bytes(&[reset as u32 as f32, 0.0, 0.0, 0.0]),
            );
        } else {
            self.gi_sh_prev_key = None;
        }

        // Темпоральный накопитель SSR (Этап 3 плана «аналог HDRP»):
        // камера в ключ НЕ входит — история репроецируется по velocity/
        // prev_view_proj (как у TAA/тумана); ресет по сцене/режиму/размеру.
        let ssr_acc_key = ssr_acc_scene_key(snapshot, snapshot.ssr_temporal_enabled, internal_size)
            ^ transport_sky;
        let ssr_acc_reset = strict || self.ssr_acc_prev_key != Some(ssr_acc_key);
        self.ssr_acc_prev_key = (!strict).then_some(ssr_acc_key);
        // x = сброс/выключенный SSR; w = однокадровый режим. При temporal
        // история ограничена тремя сэмплами (α=1/N), при выключенном —
        // только текущий 3×3-отфильтрованный кадр без чтения истории.
        let acc_params = [
            (ssr_acc_reset || !snapshot.ssr_enabled) as u32 as f32,
            SSR_ACC_ALPHA,
            SSR_ACC_VEL_K,
            if snapshot.ssr_temporal_enabled && !strict {
                0.0
            } else {
                1.0
            },
        ];
        uploads.write_buffer(
            &self.resources.ssr_acc_params,
            0,
            frame_uniform_as_bytes(&acc_params),
        );

        let fog_frustum = crate::resources::fog_media::FogFrustum::new(
            &snapshot.camera,
            crate::stage::scene_keys::fog_volume_far(snapshot),
            internal_size,
        );
        let (media, fields_changed) = self.resources.fog_fields.prepare(
            device,
            queue,
            snapshot.local_fog_enabled,
            &snapshot.fog_media,
            &fog_frustum,
        );
        self.resources.ensure_fog_textures(
            device,
            queue,
            snapshot.fog_noise.as_ref(),
            fields_changed,
        );
        // Froxel-туман: EMA-история с репроекцией (fog_scatter.wgsl) —
        // камера в ключ НЕ входит (вращение/перемещение репроецируется
        // по prev_view_proj, дискретизацию добирает субвоксельный джиттер).
        let fog_key = fog_scene_key(snapshot, internal_size)
            ^ self
                .resources
                .fog_fields
                .selection_revision
                .wrapping_mul(0x9e3779b97f4a7c15);
        let fog_cut = self
            .prev_camera_pos
            .is_some_and(|p| p.distance(snapshot.camera.position) > 5.0)
            || self.prev_camera_fwd.is_some_and(|f| {
                f.dot((-snapshot.camera.view.z_axis.truncate()).normalize()) < 0.5
            });
        // Reverse playback/seek moves the world-space noise backwards. The
        // exposure time step is positive-clamped and cannot represent that jump.
        let fog_time_reversed = snapshot.time_s < self.prev_time_s;
        let fog_alpha = if strict || snapshot.reset_history || fog_cut || fog_time_reversed {
            self.fog_prev_key = None;
            1.0
        } else if self.fog_prev_key == Some(fog_key) {
            snapshot.fog.temporal_alpha.clamp(0.001, 1.0)
        } else {
            self.fog_prev_key = Some(fog_key);
            1.0
        };

        let mut frame_uniform = build_frame_uniform(
            snapshot,
            &csm,
            num_lights,
            aspect,
            &view_proj,
            &inv_view_proj,
            &prev_view_proj,
            taa_alpha,
            internal_size,
            target_size,
            snapshot.cas_enabled && snapshot.debug_view.transparency_producers().is_none(),
            self.prev_csm.is_some(),
            self.frame_index,
            pt_reset,
            snapshot.pt_temporal_enabled && !strict,
            snapshot.pt_denoise_enabled,
            gi_reset,
            snapshot.forward_mask_debug,
            // Ручной sRGB финального блита: нужен, когда свопчейн не-sRGB
            // (10-битный Rgb10a2Unorm).
            !self.resources.target_format.is_srgb(),
            photo,
            None,
        );
        // A debug/partial frame may skip the camera resolve despite the
        // saved strict setting. Keep raster/RT alpha stable in that case.
        let alternate_alpha = self.resources.rt.dither_camera.is_some()
            && snapshot.shadows.dithering.alternates_alpha();
        if !alternate_alpha {
            frame_uniform[(crate::resources::FRAME_BASE_UNIFORM_SIZE / 4) as usize] = 0.0;
        }
        // output.w is set only for the main camera, after successful allocation.
        // Auxiliary probe/mirror uniforms keep the builder's zero default.
        if self
            .resources
            .rt
            .directional_sh()
            .and_then(|sh| sh.apply())
            .is_some()
        {
            frame_uniform[(crate::resources::FRAME_BASE_UNIFORM_SIZE / 4 - 1) as usize] = 1.0;
        }
        if self.frame_index == 0 {
            log::info!(
                "DBG uniform: misc={:?} sun={:?} len={}",
                &frame_uniform[DBG_UNIFORM_RANGE],
                &frame_uniform[DBG_UNIFORM_SUN_RANGE],
                frame_uniform.len()
            );
        }
        // ВРЕМЕННАЯ диагностика: полный дамп кадрового униформа.
        if RuntimeKey::RawDump.enabled() {
            let _ = std::fs::create_dir_all("artifacts");
            let _ = std::fs::write(
                "artifacts/raw_frame.bin",
                frame_uniform_as_bytes(&frame_uniform),
            );
        }
        if let Some(camera) = &self.resources.rt.dither_camera {
            let offset = (crate::resources::FRAME_BASE_UNIFORM_SIZE / 4) as usize;
            frame_uniform[offset + 3] = if camera.history_valid { 3.0 } else { 2.0 };
            let mut guide = frame_uniform.clone();
            for (i, buffer) in camera.guide_uniforms.iter().enumerate() {
                guide[offset + 2] = (i + 1) as f32;
                uploads.write_buffer(buffer, 0, frame_uniform_as_bytes(&guide));
            }
        }
        uploads.write_buffer(
            &self.resources.frame_buffer,
            0,
            frame_uniform_as_bytes(&frame_uniform),
        );
        // Planar reflections (Этап 5): зеркальный кадр для воды/зеркал. Те же
        // солнце/огни/ambient (мир общий), камера отражена о плоскость
        // normal·p = offset (Э3: произвольная ориентация); build_frame_uniform
        // с mirror-параметром гасит post/GI/AO (один отскок); тени — со
        // своего мини-CSM при planar.shadows (Э4, см. ниже). Размер
        // таргета — актуальный из ресурсов (доля внутреннего кадра, Э2):
        // Viewport and inverse resolution use the capture size; projection keeps the camera lens.
        let slots = self.resources.planar_resolved;
        self.resources.frame_planar_shadow_cascades = 0;
        self.resources.planar_slot_shadows.fill(0);
        let mut table = self.resources.planar_updates.published_params();
        self.resources.planar_clear_clusters = false;
        for (slot, plane) in slots.captures.iter().copied().enumerate() {
            let Some(size) = self.resources.planar_frame_sizes[slot] else {
                if self.resources.planar_resident_sizes[slot].is_none() {
                    self.resources.planar_slot_upload[slot] = None;
                }
                continue;
            };
            let Some(plane) = plane else { continue; };
            if slot != 0 && self.resources.planar_slot_upload[slot].is_none() {
                self.resources.planar_slot_upload[slot] = Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("planar capture source (frame, tiles, cascades)"),
                    size: crate::passes::planar::SLOT_UPLOAD_BYTES,
                    usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            // Рендер таргета — oblique near-plane (клип за плоскостью).
            let mcam = super::frame_data::mirror_camera(
                &snapshot.camera,
                plane.normal,
                plane.offset,
                true,
            );
            // Mini-CSM uses the unclipped mirror frustum and is fitted only when consumed.
            let mirror_csm_store;
            let mirror_csm: &[crate::csm::Cascade] = if let Some(light) = mirror_light.filter(|_| plane.shadows) {
                let mcam_csm = super::frame_data::mirror_camera(
                    &snapshot.camera,
                    plane.normal,
                    plane.offset,
                    false,
                );
                let sh = snapshot.shadows.validated();
                let far_shadow = mcam.far.min(sh.max_distance.max(mcam.near + 1.0));
                let splits = sh.split_distances_for(far_shadow);
                let take = splits.len().min(crate::resources::PLANAR_SHADOW_CASCADES);
                mirror_csm_store = crate::csm::fit_cascades(
                    &mcam_csm,
                    light,
                    &splits[..take],
                    sh.near_pad,
                    crate::resources::PLANAR_SHADOW_TILE,
                );
                self.resources.planar_slot_shadows[slot] = mirror_csm_store.len();
                self.resources.frame_planar_shadow_cascades = self.resources.frame_planar_shadow_cascades.max(mirror_csm_store.len());
                &mirror_csm_store
            } else {
                &[]
            };
            // The mirror indexes tiles by mirror fragment coordinates and slices by
            // mirror view-space Z. Main-camera light lists cannot be reused, even
            // if both views keep the same near/far. An empty view only needs
            // one clearing upload when the last light disappears.
            if num_lights > 0 {
                let clusters =
                    super::frame_data::build_light_clusters_for_camera(&mcam, &snapshot.lights);
                uploads.write_buffer(
                    self.resources.planar_slot_upload[slot].as_ref().unwrap_or(&self.resources.planar_cluster_buffer),
                    if slot == 0 { 0 } else { crate::passes::planar::SLOT_CLUSTER_OFFSET },
                    cluster_bytes(&clusters),
                );
            }
            let mut mirror_uniform = super::frame_data::build_frame_uniform(
                snapshot,
                mirror_csm,
                num_lights,
                size.0 as f32 / size.1 as f32,
                &mcam.view_proj,
                &mcam.inv_view_proj,
                &mcam.view_proj,
                1.0,
                size,
                size,
                false,
                false,
                0,
                true,
                false,
                false,
                true,
                false,
                false,
                false,
                Some(&mcam),
            );
            let requested_sky = crate::passes::env_spec::SkyPlan::for_frame(
                snapshot,
                &self.resources,
                self.frame_index,
            );
            let last = self.resources.sky_plan;
            if last.source != requested_sky.source
                || self.resources.env_spec_hash != Some(last.env_key)
            {
                mirror_uniform[(crate::resources::FRAME_IBL_ENABLE_OFFSET / 4) as usize] = 0.0;
            }
            // Only coverage follows the main frame; capture RNG keeps its
            // original fixed seed for the legacy and opt-in modes.
            mirror_uniform[(crate::resources::FRAME_BASE_UNIFORM_SIZE / 4) as usize] =
                (self.frame_index & 1) as f32;
            uploads.write_buffer(
                self.resources.planar_slot_upload[slot].as_ref().unwrap_or(&self.resources.planar_frame_buffer),
                0,
                frame_uniform_as_bytes(&mirror_uniform),
            );
            // PlanarParams: зеркальный VP (нода воды проецирует им) +
            // offset плоскости вдоль её нормали/флаг/обратный размер.
            // 16 + 4 f32; нормаль в шейдер не нужна (проекция VP всё
            // решает) — свободные слоты 20..24.
            let mut params = [0.0f32; 24];
            params[..16].copy_from_slice(&mcam.view_proj.to_cols_array());
            params[16] = plane.offset;
            params[17] = 1.0; // degenerate projections were rejected before capture
            params[18] = 1.0 / size.0 as f32;
            params[19] = 1.0 / size.1 as f32;
            params[20] = f32::from_bits(size.0);
            params[21] = f32::from_bits(size.1);
            params[22] = f32::from_bits(self.resources.planar_target(slot).mips.len() as u32);
            table[slot] = params;
            // Мини-CSM зеркала: vp каскадов + CPU-списки инстансов (все
            // кастеры меша, кап SHADOW_LIST_CAP — как у cs_shadow_cull;
            // свой буфер, куллер зеркальный объём не обрабатывает).
            if !mirror_csm.is_empty() {
                for (i, c) in mirror_csm.iter().enumerate() {
                    uploads.write_buffer(
                        self.resources.planar_slot_upload[slot].as_ref().unwrap_or(&self.resources.planar_shadow_vp_buffer),
                        (if slot == 0 { 0 } else { crate::passes::planar::SLOT_SHADOW_OFFSET }) + i as u64 * crate::resources::UNIFORM_SLOT_BYTES,
                        frame_uniform_as_bytes(&c.view_proj.to_cols_array()),
                    );
                }
            }
        }
        // Preserve the last *rendered* cluster state across disabled/skipped frames.
        // On transition to empty, clear GPU scratch once before its next first draw.
        if self.resources.planar_frame_sizes.iter().any(Option::is_some) {
            self.resources.planar_clear_clusters = self.resources.planar_clusters_had_lights && num_lights == 0;
            self.resources.planar_clusters_had_lights = num_lights > 0;
        }
        self.resources.planar_frame_params = table;
        let material = super::planar_updates::PlanarMaterialUniform::new(table, &slots);
        uploads.write_buffer(&self.resources.planar_params_buffer, 0, bytemuck::bytes_of(&material));
        // Reflection-пробы (Этап 4 плана «аналог HDRP»): rolling-слот
        // кадра (бюджет — одна проба за кадр) и шесть uniform'ов граней
        // (та же сборка, что у зеркала: mirror=Some гасит SSR/GI/туман/
        // тени/AO — куб пробы pre-fog, солнце без теней). Параметры проб
        // пишутся всегда (пустые слоты radius 0) — gi_apply/ssr_fallback
        // читают буфер каждый кадр.
        {
            let probes = &snapshot.reflection_probes;
            // Этап В: запечённые/custom пробы (baked.is_some()) слоем
            // делятся, но rolling-захват пропускают — их кубы залиты из
            // ассета (upload ниже). Слот кадра крутится по realtime-подмножеству.
            let capped = &probes[..probes.len().min(crate::snapshot::MAX_REFLECTION_PROBES)];
            let realtime: Vec<usize> = capped
                .iter()
                .enumerate()
                .filter(|(_, p)| p.baked.is_none())
                .map(|(i, _)| i)
                .collect();
            let active = snapshot.reflection_probes_enabled
                && !realtime.is_empty()
                && snapshot.debug_view.scene_view() == crate::debug_view::DebugView::Final;
            // Заливка запечённых слоёв: один раз на ассет (ключ — Arc
            // данных), смена слота/ассета перезаливает.
            if snapshot.reflection_probes_enabled {
                for (i, p) in capped.iter().enumerate() {
                    let Some(baked) = &p.baked else {
                        self.probe_baked_uploaded[i] = None;
                        continue;
                    };
                    self.realtime_probe_sky[i] = None;
                    let key = std::sync::Arc::as_ptr(baked) as usize;
                    if self.probe_baked_uploaded[i] == Some(key) {
                        continue;
                    }
                    upload_probe_cube(queue, &self.resources.probe_cube_tex, i, baked);
                    self.probe_baked_uploaded[i] = Some(key);
                }
            }
            if active {
                // Форс-слот бейка (этап В) выигрывает у rolling.
                let slot = match &self.probe_bake {
                    // Слот бейка — индекс в списке снапшота (не realtime).
                    Some((forced, _)) => (*forced).min(capped.len() - 1),
                    None => realtime[(self.frame_index as usize) % realtime.len()],
                };
                self.resources.probe_capture_slot = slot as i32;
                let probe = &probes[slot];
                let far = snapshot.camera.far.max(10.0);
                for face in 0..6 {
                    let cam = super::frame_data::probe_face_camera(probe.position, face, far);
                    let mut u = super::frame_data::build_frame_uniform(
                        snapshot,
                        &[],
                        num_lights,
                        1.0,
                        &cam.view_proj,
                        &cam.inv_view_proj,
                        &cam.view_proj,
                        1.0,
                        (
                            crate::resources::PROBE_CUBE_SIZE,
                            crate::resources::PROBE_CUBE_SIZE,
                        ),
                        (
                            crate::resources::PROBE_CUBE_SIZE,
                            crate::resources::PROBE_CUBE_SIZE,
                        ),
                        false,
                        false,
                        0,
                        false,
                        false,
                        false,
                        false,
                        false,
                        false,
                        false,
                        Some(&cam),
                    );
                    u[(crate::resources::FRAME_BASE_UNIFORM_SIZE / 4) as usize] =
                        (self.frame_index & 1) as f32;
                    uploads.write_buffer(
                        &self.resources.probe_frame_buffers[face],
                        0,
                        frame_uniform_as_bytes(&u),
                    );
                }
            } else {
                self.resources.probe_capture_slot = -1;
            }
            // Параметры проб: 7 vec4 на пробу (точка захвата+радиус,
            // кромка+интенсивность+форма+projection, центр бокса,
            // полуразмеры, 3 строки обратного поворота). Слот пуст —
            // radius 0 (у бокса маркер занятости w=1: вес по SDF бокса).
            let mut params = [0.0f32; crate::snapshot::MAX_REFLECTION_PROBES * 28];
            if snapshot.reflection_probes_enabled {
                for (i, p) in probes
                    .iter()
                    .take(crate::snapshot::MAX_REFLECTION_PROBES)
                    .enumerate()
                {
                    // A rolling probe from a previous sky can be arbitrarily
                    // bright. Until refreshed, use the global sky instead.
                    if p.baked.is_none()
                        && self.resources.probe_capture_slot != i as i32
                        && self.realtime_probe_sky[i] != Some(sky_plan.probe_key)
                    {
                        continue;
                    }
                    let b = i * 28;
                    let is_box = p.shape == crate::snapshot::ProbeShape::Box;
                    params[b] = p.position.x;
                    params[b + 1] = p.position.y;
                    params[b + 2] = p.position.z;
                    params[b + 3] = if is_box { 1.0 } else { p.radius.max(0.0) };
                    params[b + 4] = p.blend_distance.max(0.0);
                    params[b + 5] = p.intensity;
                    params[b + 6] = if is_box { 1.0 } else { 0.0 };
                    params[b + 7] = if is_box && p.box_projection { 1.0 } else { 0.0 };
                    // Центр бокса (мир) = точка захвата + поворот·смещение.
                    let center = p.position + p.box_rotation * p.box_offset;
                    params[b + 8] = center.x;
                    params[b + 9] = center.y;
                    params[b + 10] = center.z;
                    params[b + 12] = p.box_half_extents.x;
                    params[b + 13] = p.box_half_extents.y;
                    params[b + 14] = p.box_half_extents.z;
                    // Мир → локаль бокса: обратный поворот (кватернион
                    // нормированный — inverse = сопряжение).
                    let inv = p.box_rotation.normalize().inverse();
                    let m = glam::Mat3::from_quat(inv);
                    for (row_i, row) in [m.x_axis, m.y_axis, m.z_axis].iter().enumerate() {
                        params[b + 16 + row_i * 4] = row.x;
                        params[b + 17 + row_i * 4] = row.y;
                        params[b + 18 + row_i * 4] = row.z;
                    }
                }
            }
            uploads.write_buffer(
                &self.resources.probe_params_buffer,
                0,
                frame_uniform_as_bytes(&params),
            );
        }
        // Blue-noise тайл дизера теней (Э2): создался в new без заливки
        // (там нет queue) — первый prepare генерирует и заливает.
        if !self.resources.blue_noise_uploaded {
            let tile = crate::resources::blue_noise::cached_blue_noise_tile();
            queue.write_texture(
                self.resources.blue_noise_tex.as_image_copy(),
                tile,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(crate::resources::blue_noise::BLUE_NOISE_TILE as u32),
                    rows_per_image: Some(crate::resources::blue_noise::BLUE_NOISE_TILE as u32),
                },
                wgpu::Extent3d {
                    width: crate::resources::blue_noise::BLUE_NOISE_TILE as u32,
                    height: crate::resources::blue_noise::BLUE_NOISE_TILE as u32,
                    depth_or_array_layers: 1,
                },
            );
            self.resources.blue_noise_uploaded = true;
        }
        // GI STBN is separate from complementary alpha dithering.
        // 128 texels * 2 bytes = 256 bytes/row (wgpu copy pitch aligned).
        if !self.resources.gi_stbn_uploaded {
            queue.write_texture(
                self.resources.gi_stbn_tex.as_image_copy(),
                crate::resources::blue_noise::cached_gi_stbn_atlas(),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some((crate::resources::blue_noise::GI_STBN_SIZE * 2) as u32),
                    rows_per_image: Some(crate::resources::blue_noise::GI_STBN_SIZE as u32),
                },
                wgpu::Extent3d {
                    width: crate::resources::blue_noise::GI_STBN_SIZE as u32,
                    height: crate::resources::blue_noise::GI_STBN_SIZE as u32,
                    depth_or_array_layers: crate::resources::blue_noise::GI_STBN_FRAMES as u32,
                },
            );
            self.resources.gi_stbn_uploaded = true;
        }
        // Время для дизера среза альфы fs_shadow/fs_sg_shadow: y — индекс
        // кадра (& 1023, точность f32 в золотой фазе не деградирует), фаза
        // золотого сечения сдвигает blue-noise маску покадрово — теневой
        // TAA усредняет её в полутень.
        uploads.write_buffer(
            &self.resources.shadow_time_buffer,
            0,
            frame_uniform_as_bytes(&[
                snapshot.time_s,
                (self.frame_index % 1024) as f32,
                if !strict
                    && snapshot.shadows.denoiser.enabled
                    && snapshot.shadows.denoiser.temporal
                    && snapshot.shadows.denoiser.max_history == 2
                {
                    1.0
                } else {
                    0.0
                },
                // w: 0 legacy, 1 static blue noise, 2 alternating.
                // Preserve y for independent transmission-shadow sampling.
                if alternate_alpha {
                    2.0
                } else if snapshot.shadows.dithering.complementary_alpha {
                    1.0
                } else {
                    0.0
                },
            ]),
        );

        let mut lights_uniform = vec![0.0f32; MAX_POINT_LIGHTS * LIGHT_UNIFORM_STRIDE_F32];
        // Отбор теневых огней один раз (38d): tile_base = k * 6 граней.
        let shadow_sel = point_shadow_selection(snapshot);
        for (i, light) in snapshot.lights.iter().take(MAX_POINT_LIGHTS).enumerate() {
            let base = i * LIGHT_UNIFORM_STRIDE_F32;
            let shadow_tile = shadow_sel
                .iter()
                .position(|&li| li == i)
                .map_or(0.0, |k| (k * POINT_FACE_FACES + 1) as f32);
            lights_uniform[base..base + 4].copy_from_slice(&[
                light.position.x,
                light.position.y,
                light.position.z,
                light.radius,
            ]);
            lights_uniform[base + 4..base + 8].copy_from_slice(&[
                light.color.x,
                light.color.y,
                light.color.z,
                light.contact[0],
            ]);
            // Прожектор (36b): ось + косинусы конусов. Внутренний конус
            // строго меньше внешнего (клампы) — smoothstep шейдера требует
            // edge0 < edge1; у точечного kind=0 и фактор всегда 1.
            let (dir, kind, cos_outer, cos_inner) = match light.spot {
                Some(s) => {
                    let outer = s.angle_deg.max(1.0).to_radians();
                    let inner = (outer * (1.0 - s.softness.clamp(0.0, 0.95))).max(outer - 1e-3);
                    (s.dir, 1.0f32, outer.cos(), inner.cos())
                }
                None => (Vec3::Y, 0.0f32, 1.0, 1.0),
            };
            lights_uniform[base + 8..base + 12].copy_from_slice(&[dir.x, dir.y, dir.z, kind]);
            // cone.z — база тайлов точечных теней (38d): 1 + tile_base,
            // 0 = огонь без тени (point_shadow_factor читает).
            lights_uniform[base + 12..base + 16].copy_from_slice(&[
                cos_outer,
                cos_inner,
                shadow_tile,
                light.contact[1],
            ]);
        }
        // ВРЕМЕННАЯ диагностика: дамп буфера огней/кластеров.
        if RuntimeKey::RawDump.enabled() {
            let _ = std::fs::create_dir_all("artifacts");
            let _ = std::fs::write(
                "artifacts/raw_lights.bin",
                super::scene_keys::frame_uniform_as_bytes(&lights_uniform),
            );
        }
        uploads.write_buffer(
            &self.resources.lights_buffer,
            0,
            frame_uniform_as_bytes(&lights_uniform),
        );

        // Параметры пост-стека (Beautify-каталог): единый uniform-буфер.
        // dt кадра — скорость адаптации автоэкспозиции (первый кадр: от нуля).
        let dt = (snapshot.time_s - self.prev_time_s).max(1e-3);
        self.prev_time_s = snapshot.time_s;
        let legacy_fog_volume_count = snapshot
            .fog_volumes
            .iter()
            .filter(|v| snapshot.local_fog_enabled && v.shader == 0)
            .take(crate::snapshot::MAX_FOG_VOLUMES)
            .count();
        let optics = snapshot.celestial.gpu_cached(
            snapshot.sky_source.atmosphere(),
            snapshot.camera.position.y,
            snapshot.sun.map_or(1., |l| l.dir_to_light.y),
            &mut self.resources.celestial_extinction,
        );
        if self.resources.last_celestial.as_ref() != Some(&optics) {
            uploads.write_buffer(
                &self.resources.lights_buffer,
                crate::resources::CELESTIAL_OFFSET,
                bytemuck::bytes_of(&optics),
            );
            self.resources.last_celestial = Some(optics);
        }
        let post_params = build_post_params(post, dt, legacy_fog_volume_count);
        uploads.write_buffer(
            &self.resources.post_params_buffer,
            0,
            frame_uniform_as_bytes(&post_params),
        );

        // Локальные туманные объёмы (2 × vec4 на объём).
        let mut volumes_uniform = vec![0.0f32; crate::snapshot::MAX_FOG_VOLUMES * 8];
        for (i, fv) in snapshot
            .fog_volumes
            .iter()
            .filter(|v| snapshot.local_fog_enabled && v.shader == 0)
            .take(crate::snapshot::MAX_FOG_VOLUMES)
            .enumerate()
        {
            let base = i * 8;
            volumes_uniform[base..base + 4].copy_from_slice(&[
                fv.center.x,
                fv.center.y,
                fv.center.z,
                fv.radius,
            ]);
            volumes_uniform[base + 4..base + 8]
                .copy_from_slice(&[fv.tint.x, fv.tint.y, fv.tint.z, fv.density]);
        }
        let media_count = media.len();
        for row in &media {
            volumes_uniform.extend_from_slice(row);
        }
        uploads.write_buffer(
            &self.resources.fog_volumes_buffer,
            0,
            frame_uniform_as_bytes(&volumes_uniform),
        );

        // FogParams (shared WGSL layout): timing/noise, wind/range,
        // global tint / previous near, base height / media count / noise validity /
        // previous far, eight Gaussian layers, sky-composition and dispatch gates.
        let mut fog_params = vec![0.0f32; (crate::resources::FOG_PARAMS_UNIFORM_SIZE / 4) as usize];
        let band_count = if snapshot.fog_enabled {
            snapshot
                .fog
                .bands
                .iter()
                .filter(|b| b.kind == crate::snapshot::FogBandKind::Layer)
                .take(crate::snapshot::MAX_FOG_BANDS)
                .count()
        } else {
            0
        };
        fog_params[0..4].copy_from_slice(&[
            band_count as f32,
            snapshot.fog.noise_strength,
            snapshot.fog.noise_scale,
            fog_alpha,
        ]);
        // Метрика скорости камеры (м/кадр + хорда направления ≈ рад/кадр)
        // для заморозки фазы на статике и reactive TAA тумана. Первый кадр/
        // после сброса — 0. Хорда вместо acos: монотонна, без тригонометрии.
        let cam_fwd = (-snapshot.camera.view.z_axis.truncate()).normalize();
        let cam_speed = match (self.prev_camera_pos, self.prev_camera_fwd) {
            (Some(p), Some(f)) => (snapshot.camera.position - p).length() + (cam_fwd - f).length(),
            _ => 0.0,
        };
        // Дальность тома: froxel-сетка по Z — [near, fog_volume_far]
        // (TLoU2-стиль; плотность срезов не растягивается на игровые
        // дальности камеры).
        let fog_far = crate::stage::scene_keys::fog_volume_far(snapshot);
        fog_params[4..8].copy_from_slice(&[
            snapshot.fog.wind[0],
            snapshot.fog.wind[1],
            fog_far,
            cam_speed,
        ]);
        fog_params[8..12].copy_from_slice(
            &snapshot
                .fog
                .tint
                .max(glam::Vec3::ZERO)
                .extend(self.prev_cam_near.unwrap_or(snapshot.camera.near))
                .to_array(),
        );
        fog_params[12..16].copy_from_slice(&[
            snapshot.fog.base_height,
            media_count as f32,
            snapshot
                .fog
                .noise_mode
                .shader_mode(snapshot.fog_noise.is_some()),
            self.prev_cam_far.unwrap_or(snapshot.camera.far),
        ]);
        for (i, b) in snapshot
            .fog
            .bands
            .iter()
            .filter(|b| b.kind == crate::snapshot::FogBandKind::Layer)
            .take(band_count)
            .enumerate()
        {
            let base = 16 + i * 4;
            fog_params[base..base + 4].copy_from_slice(&[0.0, b.density, b.level, b.softness]);
        }
        // Наложение тумана на env-небо (fog_apply.wgsl): режим 0/1/2 +
        // доля смешивания. На объём/историю не влияет — в fog_scene_key
        // НЕ входит (мгновенный отклик без сброса накопления).
        fog_params[48..52].copy_from_slice(&[
            match snapshot.fog.sky_mode {
                crate::snapshot::FogSkyMode::Off => 0.0,
                crate::snapshot::FogSkyMode::Blend => 1.0,
                crate::snapshot::FogSkyMode::Full => 2.0,
            },
            snapshot.fog.sky_blend.clamp(0.0, 1.0),
            if crate::passes::particles::writes_air_depth(snapshot) {
                1.0
            } else {
                0.0
            },
            if snapshot.fog_enabled || legacy_fog_volume_count > 0 || media_count > 0 {
                1.0
            } else {
                0.0
            },
        ]);
        let previous_eye = self.prev_camera_pos.unwrap_or(snapshot.camera.position);
        fog_params[52..56].copy_from_slice(&[
            crate::snapshot::fog_anisotropy(snapshot.fog.anisotropy),
            previous_eye.x,
            previous_eye.y,
            previous_eye.z,
        ]);
        uploads.write_buffer(
            &self.resources.fog_params_buffer,
            0,
            frame_uniform_as_bytes(&fog_params),
        );

        view_proj
    }

    fn upload_planar_shadow_lists(&self, uploads: &mut FrameUploads, snapshot: &RenderSnapshot) {
        if self.resources.frame_planar_shadow_cascades == 0 {
            return;
        }
        let cap = self.resources.planar_shadow_mesh_capacity as usize;
        let slot = crate::resources::UNIFORM_SLOT_BYTES as usize;
        let stride = crate::resources::PLANAR_SHADOW_LIST_STRIDE as usize;
        let mut sel = vec![0u8; cap * slot];
        let mut lists = vec![0u8; cap * stride];
        let mut args = vec![0u8; cap * 32];
        let members = crate::passes::planar_shadow::members(
            &snapshot.instances,
            &snapshot.surface_graphs,
            cap,
            self.resources.instance_capacity as usize,
            self.resources.frame_disable_sided_pbr,
        );
        for (mesh_id, members) in members {
            let m = mesh_id as usize;
            sel[m * slot..m * slot + 4].copy_from_slice(&mesh_id.to_le_bytes());
            args[m * 32 + 4..m * 32 + 8]
                .copy_from_slice(&(members.indices.len() as u32).to_le_bytes());
            for (offset, index) in members.indices.iter().enumerate() {
                let loff = m * stride + offset * 4;
                lists[loff..loff + 4].copy_from_slice(&index.to_le_bytes());
            }
            let Some(gpu) = self.resources.mesh_opt(crate::mesh::MeshId(mesh_id)) else {
                continue;
            };
            let index_count = self
                .resources
                .deformable_gpu
                .draw_range(crate::mesh::MeshId(mesh_id), None)
                .map_or_else(|| (gpu.index_buffer.size() / 4) as u32, |range| range.1);
            args[m * 32..m * 32 + 4].copy_from_slice(&index_count.to_le_bytes());
        }
        uploads.write_buffer(&self.resources.planar_shadow_sel, 0, &sel);
        uploads.write_buffer(&self.resources.planar_shadow_list, 0, &lists);
        uploads.write_buffer(&self.resources.planar_shadow_args, 0, &args);
    }

    /// Заливка ассетов и динамических данных кадра: GPU-меши и текстуры
    /// (лениво, из библиотеки снапшота), инстансы, палитра скиннинга,
    /// частицы, линии сетки редактора, кластеры света, прокси GI.
    fn upload_scene_assets(
        &mut self,
        device: &Device,
        queue: &Queue,
        uploads: &mut FrameUploads,
        snapshot: &RenderSnapshot,
        _aspect: f32,
        view_proj: Mat4,
        screen_height: u32,
        resident_count: usize,
    ) {
        let foliage_tables = if !RuntimeKey::FoliageGpuStorage.enabled() {
            None
        } else {
            snapshot.foliage.tables(&snapshot.instances)
        };
        self.last_prep_breakdown.foliage =
            self.resources
                .foliage_gpu
                .sync(device, foliage_tables, |buffer, offset, bytes| {
                    uploads.write_buffer(buffer, offset, bytes)
                });
        let was_disabled = self.sided_budget.disabled;
        // A 2049th transparent draw is not a reason to disable one-sided
        // materials. Keep the existing conservative routing fallback only
        // when even an otherwise empty device arena cannot hold the bound.
        let storage_limit = u64::from(device.limits().max_storage_buffer_binding_size)
            .min(device.limits().max_buffer_size)
            .min(u64::from(u32::MAX));
        self.sided_budget.update(
            snapshot,
            (
                (storage_limit
                    / (3 * resources::GRAPH_SLOT_BYTES + 2 * resources::CULL_ARGS_STRIDE * 4))
                    as usize,
                (storage_limit / resources::GRAPH_SLOT_BYTES) as usize,
            ),
        );
        if was_disabled != self.sided_budget.disabled {
            self.cached_instance_fast_safe = false;
            self.shadow_caster_counts = Default::default();
            self.pbr_slot_population = Default::default();
            self.graph_membership = Default::default();
        }
        self.resources.frame_has_sided_pbr =
            self.sided_budget.has_sided && !self.sided_budget.disabled;
        self.resources.frame_disable_sided_pbr = self.sided_budget.disabled;
        self.shadow_caster_counts.disable_sided_pbr = self.sided_budget.disabled;
        self.pbr_slot_population.disable_sided_pbr = self.sided_budget.disabled;
        // Reserve room for every live instance before constructing uploads.
        let instance_count = snapshot.instances.len();
        // CPU extraction and its persistent record mirror cover only authored
        // objects. GPU procedural candidates occupy disjoint Object tail slots.
        if self
            .resources
            .ensure_instance_capacity(device, resident_count as u64)
        {
            // Previous-frame feedback no longer belongs to the new slot pool.
            self.occl_flags_ready = None;
            self.occl_flags_inflight = None;
            self.pyramid_valid = false;
            self.prev_models.clear();
            self.lod_state.clear();
            // Reallocation invalidates the CPU mirror of every GPU slot.
            self.scratch_instance_data.clear();
            self.instance_gpu_dirty.clear();
            // The canonical Object buffer handle changed; the hierarchy
            // bind group must not retain its previous binding.
            self.resources.foliage_gpu.invalidate_gpu_cull_bindings();
        }
        // GPU-буферы мешей: лениво из библиотеки снапшота (этап 7) — новые
        // файловые меши заливаются при первом кадре с ними, дальше кэш.
        // Текстурные слои — так же (этап 7b).
        let mesh_sync_start = Instant::now();
        match self.scene_asset_database.mesh_work(&snapshot.meshes) {
            super::scene_asset_database::MeshAssetWork::Unchanged => {
                self.last_prep_breakdown.scene_asset_cache_hits += 1;
            }
            super::scene_asset_database::MeshAssetWork::Full => {
                self.last_prep_breakdown.scene_asset_cache_misses += 1;
                let (updates, uploaded_bytes) =
                    self.resources.ensure_meshes(device, &snapshot.meshes);
                self.last_prep_breakdown.scene_asset_mesh_updates = updates as u32;
                self.last_prep_breakdown.scene_asset_gpu_upload_bytes = self
                    .last_prep_breakdown
                    .scene_asset_gpu_upload_bytes
                    .saturating_add(uploaded_bytes);
            }
            super::scene_asset_database::MeshAssetWork::Dirty(ids) => {
                self.last_prep_breakdown.scene_asset_cache_misses += 1;
                let (updates, uploaded_bytes) =
                    self.resources
                        .ensure_meshes_subset(device, &snapshot.meshes, &ids);
                self.last_prep_breakdown.scene_asset_mesh_updates = updates as u32;
                self.last_prep_breakdown.scene_asset_gpu_upload_bytes = self
                    .last_prep_breakdown
                    .scene_asset_gpu_upload_bytes
                    .saturating_add(uploaded_bytes);
            }
        }
        self.last_prep_breakdown.scene_asset_mesh_sync_ms =
            mesh_sync_start.elapsed().as_secs_f32() * 1000.0;
        // Stage 22: publish the same final GPU vertex stream before recording
        // any RT transfer/refit or raster draw. Static mesh uploads are ready.
        if self.resources.deformable_gpu.is_active()
            || self.resources.deformable_gpu.has_published()
        {
            let mut deform_encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("GPU deformable stream before raster"),
                });
            let result = self.resources.deformable_gpu.encode(
                device,
                queue,
                &mut deform_encoder,
                snapshot,
                &self.resources.meshes,
                self.prev_view_proj.is_none() || snapshot.reset_history,
                view_proj,
                self.prev_view_proj,
            );
            match result {
                Ok(count) if count > 0 => {
                    queue.submit([deform_encoder.finish()]);
                    if snapshot.capture_frame_execution {
                        self.execution_pre_scene.push("GPU deformable stream before raster");
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    log::error!("deformable GPU render bridge: {error}");
                    self.resources.deformable_gpu.clear();
                }
            }
        }
        let texture_sync_start = Instant::now();
        let texture_work = self
            .scene_asset_database
            .texture_work(&snapshot.textures, &snapshot.textures_data);
        let updates = match texture_work {
            super::scene_asset_database::TextureAssetWork::Unchanged => {
                self.last_prep_breakdown.scene_asset_cache_hits += 1;
                (0, 0, 0, 0)
            }
            super::scene_asset_database::TextureAssetWork::Full => {
                self.last_prep_breakdown.scene_asset_cache_misses += 1;
                self.resources.ensure_textures(
                    device,
                    queue,
                    &snapshot.textures,
                    &snapshot.textures_data,
                )
            }
            super::scene_asset_database::TextureAssetWork::Dirty { color, data } => {
                self.last_prep_breakdown.scene_asset_cache_misses += 1;
                self.resources.upload_texture_layers_subset(
                    device,
                    queue,
                    &snapshot.textures,
                    &snapshot.textures_data,
                    &color,
                    &data,
                )
            }
        };
        self.last_prep_breakdown.scene_asset_texture_updates = (updates.0 + updates.1) as u32;
        self.last_prep_breakdown.scene_asset_gpu_upload_bytes = self
            .last_prep_breakdown
            .scene_asset_gpu_upload_bytes
            .saturating_add(updates.2);
        self.last_prep_breakdown.scene_asset_descriptor_updates = updates.3;
        self.last_prep_breakdown.scene_asset_texture_sync_ms =
            texture_sync_start.elapsed().as_secs_f32() * 1000.0;
        let association_sync_start = Instant::now();
        let association_work = self.scene_asset_database.sync_render_associations(snapshot);
        self.last_prep_breakdown.scene_asset_association_sync_ms =
            association_sync_start.elapsed().as_secs_f32() * 1000.0;
        self.last_prep_breakdown.scene_asset_material_updates = association_work.material_updates;
        self.last_prep_breakdown.scene_asset_shader_updates = association_work.shader_updates;
        self.last_prep_breakdown.scene_asset_pipeline_resolves = association_work.pipeline_resolves;
        self.last_prep_breakdown.scene_asset_records = self.scene_asset_database.record_count();
        self.last_prep_breakdown.scene_asset_dirty_records = self
            .last_prep_breakdown
            .scene_asset_mesh_updates
            .saturating_add(self.last_prep_breakdown.scene_asset_texture_updates)
            .saturating_add(self.last_prep_breakdown.scene_asset_material_updates)
            .saturating_add(self.last_prep_breakdown.scene_asset_shader_updates);
        if association_work.changed {
            self.last_prep_breakdown.scene_asset_cache_misses += 1;
        } else {
            self.last_prep_breakdown.scene_asset_cache_hits += 1;
        }
        self.last_prep_breakdown.scene_assets_ms =
            self.last_prep_breakdown.scene_asset_mesh_sync_ms
                + self.last_prep_breakdown.scene_asset_texture_sync_ms
                + self.last_prep_breakdown.scene_asset_association_sync_ms;
        // Equirect-окружения нод «Окружение (equirect)» (SG26f): слои по ключу.
        self.resources.ensure_sg_envs(queue, &snapshot.sg_envs);
        // Sky-граф: текстура бейка — до ensure_sky_env (группа биндит её view).
        let atmosphere = snapshot.sky_source.atmosphere();
        let bake = snapshot.sky_source.graph().is_some() || atmosphere.is_some();
        let r = &mut self.resources;
        if bake {
            r.ensure_sky_bake(device);
        }
        crate::passes::cloud_thickness::GpuMap::prepare(
            &mut r.cloud_thickness,
            device,
            queue,
            snapshot,
        );
        if let Some(params) = atmosphere {
            let state = r.atmosphere.get_or_insert_with(|| {
                crate::passes::atmosphere::Atmosphere::new(
                    device,
                    r.sky_bake_view.as_ref().unwrap(),
                    &r.fog_apply_pipeline,
                )
            });
            let inputs = params.capture_inputs(snapshot, r.pt_cloud_time);
            state.prepare(
                queue,
                inputs,
                device,
                r.cloud_thickness.as_ref().filter(|_| inputs[5][3] < 2.5),
            );
            let want_clouds = crate::passes::clouds::volumetric_active(snapshot);
            let clouds_ready = if want_clouds {
                let full = r.rt.size;
                let spec = params.clouds.profile.spec();
                let size = (
                    full.0.div_ceil(spec.axis_divisor),
                    full.1.div_ceil(spec.axis_divisor),
                );
                if r.clouds.as_ref().is_none_or(|c| {
                    c.size != size
                        || c.resolve.size != full
                        || c.resolve.depth != r.rt.depth
                        || c.resolve.particles != r.rt.particle_depth_test
                }) {
                    let air = r.atmosphere.as_mut().unwrap();
                    let c = crate::passes::clouds::Clouds::new(
                        device,
                        air,
                        &r.rt.depth,
                        &r.rt.particle_depth_test,
                        size,
                        full,
                    );
                    air.rebind_clouds(
                        device,
                        &r.fog_apply_pipeline,
                        Some((&c.resolve.output, &c.resolve.aux)),
                    );
                    r.clouds = Some(c);
                }
                let c = r.clouds.as_mut().unwrap();
                c.prepare_thickness(device, r.cloud_thickness.as_ref());
                let phase = (c.resolve.phase % 1024) as f32;
                let jitter = if spec.temporal {
                    [
                        (0.5 + phase * 0.7548777).fract(),
                        (0.5 + phase * 0.5698403).fract(),
                    ]
                } else {
                    [0.5; 2]
                };
                let u = crate::passes::clouds::make_trace_uniform(
                    snapshot,
                    full,
                    size,
                    None,
                    jitter,
                    spec.temporal,
                    phase,
                    crate::passes::particles::writes_air_depth(snapshot),
                );
                c.resolve.prepare(queue, snapshot, &u);
                c.prepare(
                    queue,
                    u,
                    params.clouds.seed,
                    inputs,
                    params.clouds.wind_mps,
                    snapshot.scene_serial,
                    crate::passes::cloud_thickness::identity(snapshot),
                );
                true
            } else {
                if r.clouds.take().is_some() {
                    r.atmosphere.as_mut().unwrap().rebind_clouds(
                        device,
                        &r.fog_apply_pipeline,
                        None,
                    );
                }
                false
            };
            r.atmosphere
                .as_mut()
                .unwrap()
                .write_fog_cloud(queue, params, clouds_ready);
        } else {
            r.clouds = None;
            r.atmosphere = None;
        }
        crate::passes::clouds::Shadow::prepare(
            &mut r.cloud_shadow,
            device,
            queue,
            snapshot,
            r.clouds.as_ref(),
            r.cloud_thickness.as_ref(),
            &r.cloud_shadow_view,
            &r.lights_buffer,
        );
        r.ensure_sky_env(device, queue, snapshot.sky_source.hdri(), bake);
        // Индексированные списки: консервативная проекция всей сферы света.
        let clusters = build_light_clusters(snapshot);
        uploads.write_buffer(&self.resources.cluster_buffer, 0, cluster_bytes(&clusters));

        // Сцена для GI-фолбэка: прокси + BVH (фаза 5). Содержимое нужно
        // только активным потребителям; неизменный набор не пересобирается.
        // Tessellation may dispatch in the RT preparation encoder, before
        // the normal raster stage. Mesh and material texture uploads above
        // must be complete before creating its bind groups.
        for &id in self.tess_plan.keys() {
            self.resources.rebuild_tess_group(device, id);
        }
        // Запечённые объёмы световых проб (APV этап 2, мультивольюмы):
        // перезаливка при смене набора Arc'ов (запекание/загрузка сцены
        // ставят новые). SH всех вольюмов конкатенируются в один атлас
        // (буфер растёт через ensure_probe_capacity — пересобирает группы
        // света/gi_trace); meta — uniform-таблица: шапка 4 f32 (x = число
        // записей) + до MAX_PROBE_TABLE_ENTRIES записей по PROBE_META_FLOATS
        // (dims/origin/spacing + sh_offset первой пробы в атласе). Сэмплинг
        // с кроссфейдом — shaders/probes.wgsl.
        let probe_list = &snapshot.probe_volumes[..snapshot
            .probe_volumes
            .len()
            .min(crate::probe::MAX_PROBE_TABLE_ENTRIES)];
        if probe_list.len() < snapshot.probe_volumes.len() {
            log::warn!(
                "APV: {} вольюмов на сцене — в рендер идут первые {}",
                snapshot.probe_volumes.len(),
                probe_list.len()
            );
        }
        let probe_changed = self.prev_probes.len() != probe_list.len()
            || self
                .prev_probes
                .iter()
                .zip(probe_list.iter())
                .any(|(a, b)| !std::sync::Arc::ptr_eq(a, b));
        if probe_changed {
            let total_floats: usize = probe_list.iter().map(|d| d.sh.len()).sum();
            if total_floats > 0 {
                self.resources
                    .ensure_probe_capacity(device, (total_floats * 4) as u64);
                let mut atlas = Vec::with_capacity(total_floats);
                for d in probe_list {
                    atlas.extend_from_slice(&d.sh);
                }
                uploads.write_buffer(&self.resources.probe_sh_buffer, 0, f32_bytes(&atlas));
            }
            let mut meta = vec![
                0.0f32;
                4 + crate::probe::MAX_PROBE_TABLE_ENTRIES
                    * crate::probe::PROBE_META_FLOATS
            ];
            meta[0] = probe_list.len() as f32;
            let mut sh_offset = 0usize;
            for (i, d) in probe_list.iter().enumerate() {
                let base = 4 + i * crate::probe::PROBE_META_FLOATS;
                meta[base] = d.dims[0] as f32;
                meta[base + 1] = d.dims[1] as f32;
                meta[base + 2] = d.dims[2] as f32;
                meta[base + 3] = 1.0;
                meta[base + 4] = d.origin[0];
                meta[base + 5] = d.origin[1];
                meta[base + 6] = d.origin[2];
                meta[base + 8] = d.spacing[0];
                meta[base + 9] = d.spacing[1];
                meta[base + 10] = d.spacing[2];
                meta[base + 12] = sh_offset as f32; // probe index, not float offset
                                                    // Both APV WGSL readers multiply this PROBE index by 27.
                sh_offset += d.sh.len() / crate::probe::SH_FLOATS_PER_PROBE;
            }
            uploads.write_buffer(&self.resources.probe_meta_buffer, 0, f32_bytes(&meta));
            self.prev_probes = probe_list.into_iter().cloned().collect();
        }

        // Инстансы (фаза 5): одна запись на объект в общий storage-буфер.
        // Уровень LOD (49c) уже выбран кадром (select_frame_lods).
        // moved для окклюзионного куллинга: сравнение с трансформом прошлого
        // кадра РЕНДЕРЕРА (трекинг по object_id, как lod_state) — world-side
        // prev_model не используем: он собственность velocity и в части
        // путей спавна мусорный (assets.rs писал Mat4::ZERO). Новый id —
        // moved: консервативно не тестируем свежий объект.
        let instance_start = Instant::now();
        self.instance_database.begin_frame();
        let gpu_culling_available =
            RuntimeKey::FoliageGpuCull.enabled() && self.resources.foliage_gpu.supports_gpu_cull();
        let cluster_camera_cull = RuntimeKey::ScatterCull.enabled()
            && !self.resources.planar_frame_sizes.iter().any(Option::is_some)
            && self.resources.probe_capture_slot < 0
            && !snapshot.occlusion.two_phase
            && (gpu_culling_available || snapshot.camera_visibility.contains(&0));
        let gpu_cluster_cull = cluster_camera_cull && gpu_culling_available;
        let instance_changes = snapshot.foliage.instance_changes(&snapshot.instances);
        self.last_prep_breakdown.instance_total_records = instance_count as u32;
        self.last_prep_breakdown.instance_dirty_records =
            instance_changes.map_or(instance_count, |batch| {
                batch
                    .events
                    .iter()
                    .filter(|event| event.index < instance_count)
                    .count()
            }) as u32;
        // The extracted change journal is authoritative only when every
        // revision was consumed. Structural changes and unknown generations
        // force the old full consistency path; transform-only updates are
        // applied directly to existing Object slots without scanning foliage.
        let stride = crate::resources::INSTANCE_RECORD_SIZE as usize / 4;
        // TAA jitter changes the raster view-projection every frame without
        // changing scene LOD or CPU object bounds. Compare the authoritative
        // *unjittered* camera transform for Object record cache validity;
        // GPU foliage culling still receives the current jittered matrix.
        let instance_camera_view_proj = snapshot.camera.view_proj;
        let structural = crate::snapshot::InstanceChange::CREATED
            | crate::snapshot::InstanceChange::REMOVED
            | crate::snapshot::InstanceChange::MESH
            | crate::snapshot::InstanceChange::MATERIAL;
        let planar_slots = self.resources.planar_resolved;
        let fast_changes = instance_changes.filter(|batch| {
            batch.revision == self.cached_instance_revision.wrapping_add(1)
                && batch.events.iter().all(|event| {
                    event.index < instance_count
                        && event.flags != 0
                        && event.flags & structural == 0
                        && self.last_instance_ids.get(event.index) == Some(&event.object_id)
                })
        });
        let reuse_incremental = fast_changes.is_some()
            && self.cached_planar_routing == planar_slots.routing_key()
            && self.cached_instance_fast_safe
            && self.cached_instance_scene_serial == snapshot.scene_serial
            && self.cached_instance_scene_version == snapshot.scene_version
            && self.cached_instance_lod_enabled == snapshot.lod_enabled
            && self.cached_instance_lod_bias == snapshot.lod_bias
            && self.cached_instance_gpu_cull == gpu_cluster_cull
            && self.cached_instance_gpu_eligibility.len() == instance_count
            && self.instance_database.count() == instance_count
            && self.cached_record_inputs.len() == instance_count
            && self.cached_instance_snapshots.len() == instance_count
            && self.cached_mesh_generations.len() == instance_count
            && self.frame_bounds.len() == instance_count
            && self.scratch_instance_data.len() == instance_count * stride
            // Camera visibility is consumed by the GPU hierarchy when it is active.
            // Its CPU mirror is not an Object-record dependency in that path.
            && (gpu_cluster_cull
                || self.cached_instance_camera_visibility == snapshot.camera_visibility)
            && self
                .cached_instance_meshes
                .ptr_eq(&std::sync::Arc::downgrade(&snapshot.meshes))
            && !snapshot.reset_history
            && !self.resources.deformable_gpu.is_active()
            && RuntimeKey::InstanceDirtyUpload.enabled();
        let raster_morphs = if reuse_incremental {
            crate::raster_morph::RasterMorphFrame {
                data: Vec::new(),
                blocks: Vec::new(),
            }
        } else {
            let max_morph_matrices = (u64::from(device.limits().max_storage_buffer_binding_size)
                .min(device.limits().max_buffer_size)
                / 64)
                & !63;
            crate::raster_morph::prepare(
                snapshot,
                instance_count,
                self.prev_view_proj.is_some(),
                &mut self.prev_morph_weights,
                max_morph_matrices,
            )
        };
        if reuse_incremental {
            // Only changed scene slots and last frame's moved slots need a
            // writer. The other N-1 GPU records, normal matrices and bounds
            // stay resident. The previous-frame moved bit must be cleared on
            // the first stationary frame, even without an extract event.
            let mut dirty_indices = std::mem::take(&mut self.cached_instance_recent_moved);
            dirty_indices.extend(fast_changes.unwrap().events.iter().map(|event| event.index));
            // Camera movement changes visibility, not transforms, material records or
            // world-space bounds. Only CPU-LOD transitions need a new Object slot;
            // all other records stay resident while the GPU reads the new camera.
            if self.cached_instance_view_proj != instance_camera_view_proj {
                dirty_indices.extend(camera_lod_dirty_slots(
                    &self.frame_lods,
                    &self.cached_record_inputs,
                ));
                // The second tessellation stage uses screen-space hysteresis.
                // Its Object flags and conservative inflation can change with
                // the camera even when the underlying mesh is immutable.
                if !self.tess_plan.is_empty() {
                    dirty_indices.extend(
                        snapshot
                            .instances
                            .iter()
                            .take(instance_count)
                            .enumerate()
                            .filter_map(|(index, instance)| {
                                let entry = self.tess_plan.get(&instance.mesh)?;
                                let stage2 = self
                                    .resources
                                    .tess_state(instance.mesh)
                                    .is_some_and(|state| state.stage2_active);
                                let old = &self.cached_record_inputs[index];
                                (old.tess_stage2 != stage2 || old.bounds_inflate != entry.inflate)
                                    .then_some(index)
                            }),
                    );
                }
            }
            dirty_indices.sort_unstable();
            dirty_indices.dedup();
            self.scratch_instance_changed.clear();
            self.scratch_instance_changed.resize(instance_count, false);
            let mut repacked = 0usize;
            for index in dirty_indices.iter().copied() {
                let instance = &snapshot.instances[index];
                let (lod, forced) = self.frame_lods.get(index).copied().unwrap_or((0, false));
                let mut input = self.cached_record_inputs[index];
                input.planar_slot = planar_slots.for_material(instance.material.planar_plane_id);
                input.lod = lod;
                input.forced = forced;
                input.moved = self.prev_models.insert(instance.object_id, instance.model)
                    != Some(instance.model);
                input.bounds_inflate = self
                    .tess_plan
                    .get(&instance.mesh)
                    .map_or(0.0, |entry| entry.inflate);
                input.tess_stage2 = self
                    .resources
                    .tess_state(instance.mesh)
                    .is_some_and(|state| state.stage2_active);
                if input.moved {
                    self.cached_instance_recent_moved.push(index);
                }
                let unchanged = self.cached_instance_snapshots[index] == *instance
                    && self.cached_record_inputs[index] == input
                    && self.cached_mesh_generations[index]
                        == snapshot.meshes.asset(instance.mesh).generation;
                if unchanged {
                    continue;
                }
                let record = &mut self.scratch_instance_data[index * stride..(index + 1) * stride];
                self.frame_bounds[index] = write_instance_record(
                    instance,
                    &snapshot.meshes,
                    input.lod,
                    input.forced,
                    input.moved,
                    input.bounds_inflate,
                    input.tess_stage2,
                    record,
                );
                record[super::frame_data::PLANAR_SLOT_WORD] = input.planar_slot as f32;
                if input.disable_sided_pbr {
                    super::use_legacy_pbr_routing(instance, record);
                }
                if input.camera_rejected {
                    record[3 * 16 + 7 * 4] = -1.0;
                }
                self.cached_instance_snapshots[index].clone_from(instance);
                self.cached_record_inputs[index] = input;
                self.cached_mesh_generations[index] =
                    snapshot.meshes.asset(instance.mesh).generation;
                self.scratch_instance_changed[index] = true;
                repacked += 1;
            }
            // All render passes consume the same canonical Object storage.
            // Reupload a GPU-refit slot if a previous command touched bounds.
            let force_full = self.gpu_cluster_cull_last_frame && !gpu_cluster_cull;
            let ranges = dirty_instance_flag_ranges(
                instance_count,
                &self.scratch_instance_changed,
                &self.instance_gpu_dirty,
                force_full,
            );
            self.instance_gpu_dirty.clear();
            self.instance_gpu_dirty.resize(instance_count, false);
            let mut uploaded = 0u64;
            for range in &ranges {
                let bytes = frame_uniform_as_bytes(
                    &self.scratch_instance_data[range.start * stride..range.end * stride],
                );
                uploads.write_buffer(
                    self.resources.instances_buffer(),
                    range.start as u64 * crate::resources::INSTANCE_RECORD_SIZE,
                    bytes,
                );
                uploaded += bytes.len() as u64;
            }
            self.last_prep_breakdown.instance_dirty_records = dirty_indices.len() as u32;
            self.last_prep_breakdown.instance_repacked_records = repacked as u32;
            self.last_prep_breakdown.instance_cached_records = (instance_count - repacked) as u32;
            self.last_prep_breakdown.instance_upload_ranges = ranges.len() as u32;
            self.last_prep_breakdown.instance_upload_bytes = uploaded;
            // The canonical storage buffer already contains every other
            // immutable 336-byte Object record, without CPU matrix work.
            if gpu_cluster_cull {
                let bytes = self.resources.foliage_gpu.prepare_gpu_cull(
                    device,
                    &self.resources.instances_buffer,
                    view_proj,
                    &self.scratch_instance_data,
                    stride,
                    &self.cached_instance_gpu_eligibility,
                    Some(&dirty_indices),
                    crate::foliage::FoliageDensitySettings::from_env(screen_height),
                    |buffer, offset, data| uploads.write_buffer(buffer, offset, data),
                );
                self.last_prep_breakdown.foliage.uploaded_bytes += bytes;
                self.last_prep_breakdown.foliage.gpu_cull_input_bytes = bytes;
                // Four hierarchy kernels are dispatched whenever the cull
                // binding is valid, including frames with zero input uploads.
                self.last_prep_breakdown.foliage.gpu_cull_dispatches =
                    if self.resources.foliage_gpu.gpu_cull_is_ready() {
                        4
                    } else {
                        0
                    };
                self.last_prep_breakdown.foliage.resident_bytes =
                    self.resources.foliage_gpu.resident_bytes();
            } else {
                self.resources.foliage_gpu.disable_gpu_cull();
            }
            self.gpu_cluster_cull_last_frame = self.resources.foliage_gpu.gpu_cull_is_ready();
            self.cached_instance_revision = fast_changes.unwrap().revision;
            self.cached_instance_view_proj = instance_camera_view_proj;
            self.last_prep_breakdown.instance_resident_bytes =
                self.resources.instance_capacity * crate::resources::INSTANCE_RECORD_SIZE;
            self.last_prep_breakdown.instance_gpu_memory_bytes =
                self.last_prep_breakdown.instance_resident_bytes;
            self.last_prep_breakdown.instance_pack_ms =
                instance_start.elapsed().as_secs_f32() * 1000.0;
            self.last_prep_breakdown.instance_records_ms =
                self.last_prep_breakdown.instance_pack_ms;
            self.last_prep_breakdown.instance_cpu_update_ms =
                self.last_prep_breakdown.instance_pack_ms;
        } else {
            if self.prev_models.len() > 4 * self.resources.instance_capacity as usize {
                self.prev_models.clear();
            }
            // Keep a single authoritative CPU mirror; static records remain in place.
            let mut instance_data = std::mem::take(&mut self.scratch_instance_data);
            let mut record_inputs = std::mem::take(&mut self.scratch_record_inputs);
            record_inputs.clear();
            record_inputs.reserve(instance_count);
            self.last_instance_ids.clear();
            self.last_instance_ids.reserve(instance_count);
            // Only the main camera may use the cached grass/scatter hierarchy.
            // Generated shader graphs are safe only without vertex deformation;
            // other paths retain their existing per-instance culling behaviour.
            let mut gpu_eligibility = Vec::with_capacity(instance_count);
            // Shadow volume hierarchy must be independent of main-camera
            // cluster-cull toggles. Only static, nondeforming objects are safe.
            let mut shadow_static = Vec::with_capacity(instance_count);
            let mut fast_safe = snapshot.skin_palette.is_empty();
            let resolved_assets = self.scene_asset_database.resolved_associations();
            for instance in snapshot.instances.iter().take(instance_count) {
                let moved = self.prev_models.insert(instance.object_id, instance.model)
                    != Some(instance.model);
                self.last_instance_ids.push(instance.object_id);
                let (lod, forced) = self
                    .frame_lods
                    .get(record_inputs.len())
                    .copied()
                    .unwrap_or((0, false));
                let (bounds_inflate, tess_stage2) = match self.tess_plan.get(&instance.mesh) {
                    Some(entry) => (
                        entry.inflate,
                        self.resources
                            .tess_state(instance.mesh)
                            .map(|state| state.stage2_active)
                            .unwrap_or(false),
                    ),
                    None => (0.0, false),
                };
                let (morph_base, morph_inflate) = raster_morphs.blocks[record_inputs.len()];
                let scale = conservative_model_scale(instance.model);
                fast_safe &= snapshot.meshes.skin_of(instance.mesh).is_none()
                    && snapshot.meshes.asset(instance.mesh).morphs.is_none()
                    && !self.resources.deformable_gpu.is_registered(instance.mesh);
                let static_candidate = snapshot.meshes.skin_of(instance.mesh).is_none()
                    && instance.morph_weights.is_empty()
                    && instance.material.tess.is_none()
                    && !self.resources.deformable_gpu.is_registered(instance.mesh)
                    && !resolved_assets
                        .geometry_pass_materials
                        .contains(&instance.material.material_asset)
                    && (instance.material.shader == 0
                        || resolved_assets.static_graphs.contains(&(
                            instance.material.shader,
                            instance.material.sg_statics_key,
                        )));
                gpu_eligibility.push(gpu_cluster_cull && static_candidate);
                shadow_static.push(static_candidate);
                record_inputs.push(InstanceRecordInput {
                    planar_slot: planar_slots.for_material(instance.material.planar_plane_id),
                    lod,
                    forced,
                    moved: moved
                        || morph_base != 0
                        || snapshot.meshes.skin_of(instance.mesh).is_some()
                        || self.resources.deformable_gpu.is_registered(instance.mesh),
                    bounds_inflate: bounds_inflate + morph_inflate * scale,
                    tess_stage2,
                    disable_sided_pbr: self.sided_budget.disabled && instance.uses_sided_pbr(),
                    camera_rejected: !gpu_cluster_cull
                        && cluster_camera_cull
                        && static_candidate
                        && snapshot.camera_visibility.get(record_inputs.len()) == Some(&0),
                });
            }
            self.resources.foliage_gpu.set_shadow_static(&shadow_static);
            let repacked = write_instance_records_incremental(
                &snapshot.instances[..instance_count],
                &snapshot.meshes,
                &record_inputs,
                &shadow_static,
                &self.cached_instance_snapshots,
                &self.cached_record_inputs,
                &self.cached_mesh_generations,
                &mut instance_data,
                &mut self.frame_bounds,
                &mut self.scratch_instance_changed,
            );
            self.last_prep_breakdown.instance_repacked_records = repacked as u32;
            self.last_prep_breakdown.instance_cached_records = (instance_count - repacked) as u32;
            // Keep a separate CPU copy: retaining a strong Arc reference to
            // the extracted snapshot would force full copy-on-write extraction.
            if self.cached_instance_snapshots.len() != instance_count {
                self.cached_instance_snapshots.clear();
                self.cached_instance_snapshots
                    .extend_from_slice(&snapshot.instances[..instance_count]);
            } else {
                for (i, (cached, current)) in self
                    .cached_instance_snapshots
                    .iter_mut()
                    .zip(snapshot.instances.iter().take(instance_count))
                    .enumerate()
                {
                    if self.scratch_instance_changed[i] {
                        cached.clone_from(current);
                    }
                }
            }
            self.cached_record_inputs.clear();
            self.cached_record_inputs.extend_from_slice(&record_inputs);
            self.cached_mesh_generations.clear();
            self.cached_mesh_generations.extend(
                snapshot
                    .instances
                    .iter()
                    .take(instance_count)
                    .map(|instance| snapshot.meshes.asset(instance.mesh).generation),
            );
            let stride = crate::resources::INSTANCE_RECORD_SIZE as usize / 4;
            // Object.bounds follows 3 matrices and 3 vec4 material fields.
            // Keep the CPU and GPU copies identical. A missing pose is fail-open.
            const BOUNDS_OFFSET: usize = 60;
            for (i, instance) in snapshot.instances.iter().take(instance_count).enumerate() {
                // GPU solver positions are authoritative and only GPU resident.
                // Until the GPU reduction for this frame is consumed, bounds from
                // the rest mesh must NEVER be used to reject an object.
                // Infinity explicitly marks an unbounded dynamic instance:
                // CPU/GPU frustum and occlusion tests fail open, including CSM,
                // point shadow and two-phase Hi-Z.
                if self.resources.deformable_gpu.is_registered(instance.mesh) {
                    let bounds = [0.0, 0.0, 0.0, f32::INFINITY];
                    self.frame_bounds[i] = bounds;
                    let at = i * stride + BOUNDS_OFFSET;
                    instance_data[at..at + 4].copy_from_slice(&bounds);
                    // The solver stream is already FINAL as soon as it is
                    // published, even before its raster buffers are allocated.
                    // Suppress skin/morph/tessellation and force LOD0 on the first
                    // Play frame too; otherwise geometry can be transformed twice.
                    // Object.params.y = skin base. For deformables params5.y is
                    // repurposed because tessellation is disabled: low 31 bits =
                    // topology generation, high bit = previous-context reset.
                    // params5.z remains the final local-space marker.
                    let record = &mut instance_data[i * stride..(i + 1) * stride];
                    record[65] = 0.0;
                    let (generation, reset_vertex_history) = self
                        .resources
                        .deformable_gpu
                        .vertex_composition_state(instance.mesh)
                        .unwrap_or((0, true));
                    let composition_word = generation | (u32::from(reset_vertex_history) << 31);
                    record[77] = f32::from_bits(composition_word);
                    record[78] = -2.0;
                    continue;
                }
                let asset = snapshot.meshes.asset(instance.mesh);
                if asset.skin.is_none() {
                    continue;
                }
                let (_, morph_inflate) = raster_morphs.blocks[i];
                let tess_inflate = self
                    .tess_plan
                    .get(&instance.mesh)
                    .map_or(0.0, |entry| entry.inflate);
                let bounds = skinned_world_sphere(
                    asset,
                    instance,
                    &snapshot.skin_palette,
                    morph_inflate,
                    tess_inflate,
                )
                .unwrap_or([0.0, 0.0, 0.0, f32::INFINITY]);
                self.frame_bounds[i] = bounds;
                let at = i * stride + BOUNDS_OFFSET;
                instance_data[at..at + 4].copy_from_slice(&bounds);
            }
            // params6.w packs the 5-bit reflection probe code plus morph palette base.
            for (i, (record, (base, _))) in instance_data
                .chunks_exact_mut(stride)
                .zip(&raster_morphs.blocks)
                .enumerate()
            {
                let code = record[stride - 1].to_bits() & 31;
                let base = if self
                    .resources
                    .deformable_gpu
                    .is_registered(snapshot.instances[i].mesh)
                {
                    0
                } else {
                    *base
                };
                record[stride - 1] = f32::from_bits(code | (base << 5));
            }
            if gpu_cluster_cull {
                let bytes = self.resources.foliage_gpu.prepare_gpu_cull(
                    device,
                    &self.resources.instances_buffer,
                    view_proj,
                    &instance_data,
                    stride,
                    &gpu_eligibility,
                    None,
                    crate::foliage::FoliageDensitySettings::from_env(screen_height),
                    |buffer, offset, data| uploads.write_buffer(buffer, offset, data),
                );
                self.last_prep_breakdown.foliage.uploaded_bytes += bytes;
                self.last_prep_breakdown.foliage.gpu_cull_input_bytes = bytes;
                // Four hierarchy kernels are dispatched whenever the cull
                // binding is valid, including frames with zero input uploads.
                self.last_prep_breakdown.foliage.gpu_cull_dispatches =
                    if self.resources.foliage_gpu.gpu_cull_is_ready() {
                        4
                    } else {
                        0
                    };
                self.last_prep_breakdown.foliage.resident_bytes =
                    self.resources.foliage_gpu.resident_bytes();
            } else {
                self.resources.foliage_gpu.disable_gpu_cull();
            }
            self.last_prep_breakdown.instance_pack_ms =
                instance_start.elapsed().as_secs_f32() * 1000.0;
            self.scratch_record_inputs = record_inputs;
            self.cached_instance_recent_moved = self
                .scratch_record_inputs
                .iter()
                .enumerate()
                .filter_map(|(index, input)| input.moved.then_some(index))
                .collect();
            // GPU cluster pass mutates the canonical params5.x lane. If camera
            // cluster culling is disabled, or unsupported after being active,
            // restore CPU-authoritative records once before other passes consume
            // this pool. Camera movement while GPU culling stays enabled is
            // handled by the compute restore table without a full CPU upload.
            let gpu_now = self.resources.foliage_gpu.gpu_cull_is_ready();
            let restore_gpu_markers = self.gpu_cluster_cull_last_frame && !gpu_now;
            self.gpu_cluster_cull_last_frame = gpu_now; // Pages avoid a queue write per blade while preserving unchanged
                                                        // records in the existing GPU storage across frames. Bitwise equality
                                                        // is required: some floating-point lanes carry packed integer bits.
            let force_full = !RuntimeKey::InstanceDirtyUpload.enabled() || restore_gpu_markers;
            let ranges = dirty_instance_flag_ranges(
                instance_count,
                &self.scratch_instance_changed,
                &self.instance_gpu_dirty,
                force_full,
            );
            self.instance_gpu_dirty.clear();
            self.instance_gpu_dirty.resize(instance_count, false);
            self.last_prep_breakdown.instance_upload_ranges = ranges.len() as u32;
            self.last_prep_breakdown.instance_resident_bytes =
                self.resources.instance_capacity * crate::resources::INSTANCE_RECORD_SIZE;
            self.last_prep_breakdown.instance_upload_bytes = 0;
            for range in ranges {
                let bytes = frame_uniform_as_bytes(
                    &instance_data[range.start * stride..range.end * stride],
                );
                uploads.write_buffer(
                    self.resources.instances_buffer(),
                    range.start as u64 * crate::resources::INSTANCE_RECORD_SIZE,
                    bytes,
                );
                self.last_prep_breakdown.instance_upload_bytes += bytes.len() as u64;
            }
            self.last_prep_breakdown.instance_records_ms =
                instance_start.elapsed().as_secs_f32() * 1000.0;
            self.scratch_instance_data = instance_data;
            self.instance_database
                .reconcile(snapshot.scene_serial, &snapshot.instances[..instance_count]);
            self.cached_instance_fast_safe = fast_safe;
            self.cached_instance_revision = instance_changes.map_or(0, |batch| batch.revision);
            self.cached_planar_routing = planar_slots.routing_key();
            self.cached_instance_scene_serial = snapshot.scene_serial;
            self.cached_instance_scene_version = snapshot.scene_version;
            self.cached_instance_view_proj = instance_camera_view_proj;
            self.cached_instance_lod_enabled = snapshot.lod_enabled;
            self.cached_instance_lod_bias = snapshot.lod_bias;
            self.cached_instance_gpu_cull = gpu_cluster_cull;
            self.cached_instance_gpu_eligibility
                .clone_from(&gpu_eligibility);
            self.cached_instance_camera_visibility
                .clone_from(&snapshot.camera_visibility);
            self.cached_instance_meshes = std::sync::Arc::downgrade(&snapshot.meshes);
            self.last_prep_breakdown.instance_cpu_update_ms =
                self.last_prep_breakdown.instance_pack_ms;
            self.last_prep_breakdown.instance_gpu_memory_bytes =
                self.last_prep_breakdown.instance_resident_bytes;
        }

        // Кастомные параметры (42a/42b) — persistent CPU mirror + dirty ranges.
        // Static frames do not rebuild or upload the built-in vec4 for every instance.
        let custom_start = Instant::now();
        let layout_hash = snapshot.custom_params.layout.layout_hash();
        let surface_stride = snapshot.custom_params.block_bytes_of(true) as usize / 4;
        let material_stride = snapshot.custom_params.block_bytes_of(false) as usize / 4;
        let count_changed = self.cached_custom_sections.len() != instance_count;
        let layout_changed = self.cached_custom_layout_hash != layout_hash;
        let surface_shape_changed =
            self.scratch_surface_params.len() != instance_count * surface_stride;
        let material_shape_changed =
            self.scratch_material_params.len() != instance_count * material_stride;
        let surface_defaults_changed = self.cached_custom_surface_defaults.len()
            != snapshot.custom_params.surface_defaults.len()
            || self
                .cached_custom_surface_defaults
                .iter()
                .zip(&snapshot.custom_params.surface_defaults)
                .any(|(old, current)| *old != current.to_bits());
        let material_defaults_changed = self.cached_custom_material_defaults.len()
            != snapshot.custom_params.material_defaults.len()
            || self
                .cached_custom_material_defaults
                .iter()
                .zip(&snapshot.custom_params.material_defaults)
                .any(|(old, current)| *old != current.to_bits());

        self.scratch_surface_params_changed.clear();
        self.scratch_surface_params_changed
            .resize(instance_count, false);
        self.scratch_material_params_changed.clear();
        self.scratch_material_params_changed
            .resize(instance_count, false);
        let surface_full = layout_changed || count_changed || surface_shape_changed;
        let material_full = layout_changed || count_changed || material_shape_changed;
        if surface_full || surface_defaults_changed {
            self.scratch_surface_params_changed.fill(true);
        } else {
            mark_custom_param_value_changes(
                &self.cached_custom_surface_values,
                &snapshot.custom_params.surface_values,
                snapshot.custom_params.layout.surface.len(),
                instance_count,
                &mut self.scratch_surface_params_changed,
            );
        }
        if material_full || material_defaults_changed {
            self.scratch_material_params_changed.fill(true);
        } else {
            mark_custom_param_value_changes(
                &self.cached_custom_material_values,
                &snapshot.custom_params.material_values,
                snapshot.custom_params.layout.material.len(),
                instance_count,
                &mut self.scratch_material_params_changed,
            );
        }

        if count_changed {
            self.cached_custom_sections.clear();
            self.cached_custom_sections.extend(
                snapshot
                    .instances
                    .iter()
                    .take(instance_count)
                    .map(|instance| instance.section),
            );
        } else {
            for (index, instance) in snapshot.instances.iter().take(instance_count).enumerate() {
                if self.cached_custom_sections[index] != instance.section {
                    self.cached_custom_sections[index] = instance.section;
                    self.scratch_surface_params_changed[index] = true;
                    self.scratch_material_params_changed[index] = true;
                }
            }
        }

        if surface_shape_changed {
            self.scratch_surface_params
                .resize(instance_count * surface_stride, 0);
        }
        if material_shape_changed {
            self.scratch_material_params
                .resize(instance_count * material_stride, 0);
        }
        for (index, changed) in self
            .scratch_surface_params_changed
            .iter()
            .copied()
            .enumerate()
        {
            if changed {
                write_custom_param_block(
                    &snapshot.instances[index],
                    &snapshot.custom_params,
                    index,
                    true,
                    &mut self.scratch_surface_params
                        [index * surface_stride..(index + 1) * surface_stride],
                );
            }
        }
        for (index, changed) in self
            .scratch_material_params_changed
            .iter()
            .copied()
            .enumerate()
        {
            if changed {
                write_custom_param_block(
                    &snapshot.instances[index],
                    &snapshot.custom_params,
                    index,
                    false,
                    &mut self.scratch_material_params
                        [index * material_stride..(index + 1) * material_stride],
                );
            }
        }

        let mut custom_upload_bytes = 0u64;
        let mut custom_upload_ranges = 0u32;
        if self.scratch_surface_params_changed.contains(&true) {
            self.resources.ensure_surface_params_capacity(
                device,
                instance_count as u64,
                snapshot.custom_params.block_bytes_of(true),
            );
            let ranges = dirty_instance_flag_ranges(
                instance_count,
                &self.scratch_surface_params_changed,
                &[],
                false,
            );
            custom_upload_ranges += ranges.len() as u32;
            for range in ranges {
                let words = &self.scratch_surface_params
                    [range.start * surface_stride..range.end * surface_stride];
                let bytes = cluster_bytes(words);
                uploads.write_buffer(
                    &self.resources.sg_surface_params_buffer,
                    range.start as u64 * snapshot.custom_params.block_bytes_of(true),
                    bytes,
                );
                custom_upload_bytes += bytes.len() as u64;
            }
        }
        if self.scratch_material_params_changed.contains(&true) {
            self.resources.ensure_material_params_capacity(
                device,
                instance_count as u64,
                snapshot.custom_params.block_bytes_of(false),
            );
            let ranges = dirty_instance_flag_ranges(
                instance_count,
                &self.scratch_material_params_changed,
                &[],
                false,
            );
            custom_upload_ranges += ranges.len() as u32;
            for range in ranges {
                let words = &self.scratch_material_params
                    [range.start * material_stride..range.end * material_stride];
                let bytes = cluster_bytes(words);
                uploads.write_buffer(
                    &self.resources.sg_material_params_buffer,
                    range.start as u64 * snapshot.custom_params.block_bytes_of(false),
                    bytes,
                );
                custom_upload_bytes += bytes.len() as u64;
            }
        }
        self.last_prep_breakdown.custom_params_dirty_records = self
            .scratch_surface_params_changed
            .iter()
            .zip(&self.scratch_material_params_changed)
            .filter(|(surface, material)| **surface || **material)
            .count() as u32;
        self.last_prep_breakdown.custom_params_upload_ranges = custom_upload_ranges;
        self.last_prep_breakdown.custom_params_upload_bytes = custom_upload_bytes;
        self.last_prep_breakdown.custom_params_ms = custom_start.elapsed().as_secs_f32() * 1000.0;

        self.cached_custom_layout_hash = layout_hash;
        if surface_defaults_changed || layout_changed {
            self.cached_custom_surface_defaults.clear();
            self.cached_custom_surface_defaults.extend(
                snapshot
                    .custom_params
                    .surface_defaults
                    .iter()
                    .map(|value| value.to_bits()),
            );
        }
        if material_defaults_changed || layout_changed {
            self.cached_custom_material_defaults.clear();
            self.cached_custom_material_defaults.extend(
                snapshot
                    .custom_params
                    .material_defaults
                    .iter()
                    .map(|value| value.to_bits()),
            );
        }
        if self.cached_custom_surface_values != snapshot.custom_params.surface_values {
            self.cached_custom_surface_values
                .clone_from(&snapshot.custom_params.surface_values);
        }
        if self.cached_custom_material_values != snapshot.custom_params.material_values {
            self.cached_custom_material_values
                .clone_from(&snapshot.custom_params.material_values);
        }

        self.upload_skin_palettes(device, uploads, snapshot, &raster_morphs.data);

        // Частицы (этап 17): записи кадра + uniforms систем (слой текстуры,
        // глубина fade). Симуляция уже отработала в мире (World::update).
        let particle_records = snapshot.particles.records.len() as u64
            / crate::snapshot::PARTICLE_RECORD_FLOATS as u64;
        if particle_records > 0 {
            self.resources
                .ensure_particle_capacity(device, particle_records);
            uploads.write_buffer(
                self.resources.particle_buffer(),
                0,
                f32_bytes(&snapshot.particles.records),
            );
            let mut params = vec![
                0.0f32;
                crate::snapshot::MAX_PARTICLE_SYSTEMS
                    * crate::snapshot::PARTICLE_SYSTEM_FLOATS
            ];
            for d in snapshot
                .particles
                .draws
                .iter()
                .take(crate::snapshot::MAX_PARTICLE_SYSTEMS)
            {
                let system = d.system as usize;
                if system >= crate::snapshot::MAX_PARTICLE_SYSTEMS {
                    continue;
                }
                let i = system * crate::snapshot::PARTICLE_SYSTEM_FLOATS;
                params[i] = d.texture_layer as f32;
                params[i + 1] = d.soft;
                params[i + 2] = d.mode as u8 as f32;
                params[i + 3] = d.normal_layer as f32;
                params[i + 4] = d.flipbook_tiles[0] as f32;
                params[i + 5] = d.flipbook_tiles[1] as f32;
                params[i + 6] = d.distortion_strength;
                params[i + 7] = d.distortion_layer as f32;
                params[i + 8] = if d.visible { 1.0 } else { 0.0 };
                params[i + 9] = d.normal_strength;
                params[i + 10] = d.flow_strength;
                params[i + 11] = d.flow_layer as f32;
                params[i + 12] = if d.depth_write { 1.0 } else { 0.0 };
                params[i + 13] = if d.cast_shadows { 1.0 } else { 0.0 };
                params[i + 14] = if d.motion_vectors { 1.0 } else { 0.0 };
                params[i + 15] = d.alpha_cutoff;
                params[i + 16] = if d.alpha_hashed { 1.0 } else { 0.0 };
            }
            uploads.write_buffer(
                self.resources.particle_params_buffer(),
                0,
                f32_bytes(&params),
            );
        }

        // Сетка редактора (этап 24a): линии кадра строит CPU, буфер растёт
        // при необходимости. Нет сетки (Play, скрыта) — счётчик в 0, пасс
        // не рисует.
        self.resources.grid_vertex_count = 0;
        if let Some(grid) = snapshot.editor_grid {
            let mut lines = Vec::with_capacity(4096);
            crate::passes::grid::build_lines(&grid, &mut lines);
            self.resources
                .ensure_grid_capacity(device, lines.len() as u64);
            self.resources.grid_vertex_count = (lines.len() / 6) as u32;
            uploads.write_buffer(&self.resources.grid_vertex_buffer, 0, f32_bytes(&lines));
        }

        // Вспышка поверхности (клик в «Поверхностях»): вершины льются один
        // раз на вспышку — тот же Arc даёт тот же адрес; матрица объекта и
        // затухание едут маленьким uniform каждый кадр.
        self.resources.surface_flash_vertex_count = 0;
        if let Some(flash) = snapshot
            .surface_flash
            .as_ref()
            .filter(|f| f.color[3] > 0.0 && f.verts.len() >= 9)
        {
            let addr = std::sync::Arc::as_ptr(&flash.verts) as usize;
            if addr != self.resources.surface_flash_verts_uploaded {
                self.resources
                    .ensure_surface_flash_capacity(device, flash.verts.len() as u64);
                uploads.write_buffer(
                    &self.resources.surface_flash_vertex_buffer,
                    0,
                    f32_bytes(&flash.verts),
                );
                self.resources.surface_flash_verts_uploaded = addr;
            }
            let mut uniform = Vec::with_capacity(20);
            uniform.extend_from_slice(&flash.model.to_cols_array());
            uniform.extend_from_slice(&flash.color);
            uploads.write_buffer(
                &self.resources.surface_flash_uniform_buffer,
                0,
                f32_bytes(&uniform),
            );
            self.resources.surface_flash_vertex_count = (flash.verts.len() / 3) as u32;
        }

        // Two-Phase dynamic bounds reuse the triangle deformation/refit arena
        // even when no ray effect is active. This keeps raster occlusion bounds
        // on the GPU and identical to the supported RT vertex deformation.
        self.ray_scene.configure_deformable_meshes(&self.resources);
        let occlusion_gpu_bounds = crate::raytracing::occlusion_gpu_bounds_needed(snapshot)
            || (self.resources.deformable_gpu.is_active()
                && snapshot.occlusion.two_phase
                && snapshot.occlusion.active(snapshot.instances.len()));
        let ray_consumers = needs_gi_proxies(snapshot);
        let gi_needed = ray_consumers || occlusion_gpu_bounds;
        let old_terrain = self
            .terrain_sdf
            .status
            .ready
            .then_some(self.terrain_sdf.revision);
        let key_start = Instant::now(); // includes the original proxy content hash, as before
        let clipmap_enabled = RuntimeKey::SdfClipmap.enabled();
        let clipmap_source = self.sdf_clipmap.requests_source(device, clipmap_enabled);
        let typed_terrain = ray_consumers && RuntimeKey::TerrainSdf.enabled();
        let ssrtgi_hybrid = super::ssrtgi_hybrid::requested(snapshot);
        let hybrid_terrain = ssrtgi_hybrid || self.hybrid_scene.requires_exact_source();
        let legacy_key = ray_consumers.then(|| gi_proxy_key(snapshot));
        let proxy_key = if self.hybrid_scene.enabled() {
            self.hybrid_scene.proxy_key(snapshot, legacy_key)
        } else {
            legacy_key.unwrap_or(0)
        };
        self.terrain_sdf.request_proxy(typed_terrain);
        let source_key = if typed_terrain || clipmap_source || hybrid_terrain {
            let deformed = self.ray_scene.deformable_meshes();
            let programs = snapshot
                .surface_graphs
                .iter()
                .fold(0u64, |h, g| h.rotate_left(11) ^ g.identity_hash);
            let deform = deformed.iter().fold(0u64, |h, id| {
                h ^ u64::from(id.0).wrapping_mul(0x9E3779B97F4A7C15)
            });
            let geo = self.terrain_sdf.source_key(
                snapshot,
                (ray_consumers || self.hybrid_scene.enabled()).then_some(proxy_key),
            );
            geo ^ programs ^ deform
        } else {
            0
        };
        self.terrain_sdf.update(
            snapshot,
            source_key,
            typed_terrain || clipmap_source || hybrid_terrain,
            self.ray_scene.deformable_meshes(),
        );
        let mut native_update: Option<Option<u32>> = None;
        self.last_prep_breakdown.gi_proxy_needed = gi_needed;
        self.last_prep_breakdown.gi_proxy_count = self.gi_proxy_cache.proxy_count;
        self.last_prep_breakdown.gi_proxy_bytes = self.gi_proxy_cache.byte_len;
        let mut current_frame_proxy_published = false;
        if gi_needed {
            let triangle_requested = snapshot.ray_backend.uses_triangles();
            let bounds_only = occlusion_gpu_bounds && !triangle_requested;
            let triangle_enabled = triangle_requested || occlusion_gpu_bounds;
            self.ray_scene.configure_displacement(
                device,
                snapshot,
                &self.frame_lods,
                &self.scratch_instance_data,
                self.frame_index,
                triangle_enabled,
            );
            self.ray_scene.configure_tessellation(
                &self.resources,
                triangle_enabled && (occlusion_gpu_bounds || RuntimeKey::RtTess.enabled()),
            );
            // Start the actual consumers' terrain specialization alongside the CPU worker.
            // If cold driver compilation outlasts baking, first use joins the same OnceLock.
            if typed_terrain && self.terrain_sdf.status.pending {
                let r = &self.resources;
                let triangles = snapshot.ray_backend.uses_triangles();
                if snapshot.gi_enabled
                    || matches!(
                        snapshot.debug_view,
                        DebugView::Gi | DebugView::GiHits | DebugView::GiScene | DebugView::GiProxy
                    )
                {
                    let p = if r
                        .rt
                        .directional_sh()
                        .is_some_and(|sh| sh.trace_pipeline().is_some())
                    {
                        &r.gi_directional_trace_pipeline
                    } else if snapshot.world_cascade_active() || snapshot.ambient_cube_active() {
                        &r.gi_world_trace_pipeline
                    } else {
                        &r.gi_trace_pipeline
                    };
                    let _ = p.prewarm(needs_gi_triangle_trace(snapshot), true);
                }
                if snapshot.ssr_enabled {
                    let _ = r.ssr_fallback_pipeline.prewarm(triangles, true);
                }
                if snapshot.indirect_enabled
                    || matches!(
                        snapshot.debug_view,
                        DebugView::Indirect | DebugView::PathTrace
                    )
                {
                    let _ = r.pt_trace_pipeline.prewarm(triangles, true);
                }
                if snapshot.ssao.enabled
                    && snapshot.free_compute.is_empty()
                    && snapshot.compute_graphs.is_empty()
                {
                    let _ = r.gtao_main_pipeline.prewarm(needs_rtao(snapshot), true);
                }
            }
            let proxy_key = proxy_key
                ^ if typed_terrain {
                    self.terrain_sdf.revision.rotate_left(31)
                } else {
                    0
                };
            let base_key = if bounds_only {
                self.ray_scene
                    .occlusion_bounds_scene_key(snapshot, proxy_key)
            } else {
                crate::raytracing::scene_key(snapshot, proxy_key, triangle_enabled)
            };
            // Bounds-only BLAS topology is stable between cuts. Keep the
            // arena/cache key stable and stream current-frame vertices through
            // the warm-cache refit path below instead of rebuilding GI every
            // frame. Full ray consumers retain their original per-frame key.
            let key = self.ray_scene.tess_scene_key(
                base_key,
                &self.resources,
                if bounds_only { 0 } else { self.frame_index },
            );
            self.last_prep_breakdown.gi_key_ms = key_start.elapsed().as_secs_f32() * 1000.0;
            // A GPU allocation refusal can change the published representation even
            // when the source key did not change. All GPU cache epochs use the actual one.
            let publication_key = |typed| {
                if typed {
                    key ^ 0xA72D_9D21_C096_1785
                } else {
                    key
                }
            };
            let expected_typed = self.terrain_sdf.typed().is_some();
            let cache_valid = self.gi_proxy_cache.key == Some(publication_key(expected_typed))
                && self.gi_proxy_cache.capacity == self.resources.gi_proxy_capacity
                && (!expected_typed
                    || self
                        .terrain_sdf
                        .current_buffer(&self.resources.gi_proxy_buffer));
            let mut needs_rebuild = !cache_valid;
            while needs_rebuild {
                // One retry on the *same* snapshot with legacy OBBs. Never publish a partial owner.
                let typed = self.terrain_sdf.typed().is_some();
                let build_start = Instant::now();
                // Bounds-only Two-Phase does not need analytical GI proxies.
                // Keep the canonical empty proxy header so triangle arena
                // offsets and all existing shader ABI remain unchanged.
                let mut gi_scene = if ray_consumers {
                    let (arena, bvh, ms) = build_gi_proxy_sections(
                        snapshot,
                        crate::bvh::ProxyBvhOptions::runtime(),
                        self.terrain_sdf.typed(),
                        false,
                    );
                    self.last_prep_breakdown.gi_proxy_bvh_ms = ms;
                    self.last_prep_breakdown.gi_proxy_bvh_nodes = bvh.nodes;
                    self.last_prep_breakdown.gi_proxy_bvh_leaves = bvh.leaves;
                    self.last_prep_breakdown.gi_proxy_bvh_depth = bvh.max_depth;
                    arena
                } else {
                    vec![0.0, 0.0, 0.0, 1.0]
                };
                let limits = device.limits();
                let max_bytes = (limits.max_storage_buffer_binding_size as u64)
                    .min(limits.max_buffer_size)
                    & !4095;
                let field_bytes = self
                    .terrain_sdf
                    .typed()
                    .map_or(0, |p| p.field.words.len() as u64 * 16);
                let proxy_bytes = (gi_scene.len() * 4) as u64 + field_bytes;
                // The old shader material pointer uses f32(+0.5). Its largest exact unit index
                // is below 2^23. Reserve the triangle header + shared-map sentinel as well.
                if typed && (proxy_bytes + 32 > max_bytes || gi_scene[3] >= 8_388_608.0) {
                    self.terrain_sdf
                        .reject_proxy("terrain arena exceeds adapter/address limit".into());
                    continue;
                }
                self.ray_scene.gpu_refit = true;
                self.ray_scene.set_gpu_build(
                    self.ray_scene.has_displacement()
                        || self.resources.deformable_gpu.is_active()
                        || RuntimeKey::GpuBvh.enabled(),
                );
                let triangle_ready = self.ray_scene.prepare(
                    snapshot,
                    triangle_enabled,
                    max_bytes,
                    proxy_bytes,
                    bounds_only,
                );
                if typed && triangle_enabled && !triangle_ready {
                    // Distinguish a real terrain budget regression from an already unavailable
                    // triangle sidecar. Retain the latter's existing canonical disabled header.
                    let legacy = build_gi_scene_with_options(
                        snapshot,
                        crate::bvh::ProxyBvhOptions::runtime(),
                    )
                    .0;
                    if self.ray_scene.prepare(
                        snapshot,
                        true,
                        max_bytes,
                        legacy.len() as u64 * 4,
                        bounds_only,
                    ) {
                        self.terrain_sdf
                            .reject_proxy("preserving native/bounds geometry budget".into());
                        continue;
                    }
                }
                gi_scene.extend(self.ray_scene.header);
                self.last_prep_breakdown.gi_build_ms = build_start.elapsed().as_secs_f32() * 1000.0;
                let prefix_bytes = (gi_scene.len() * 4) as u64 + field_bytes;
                if triangle_requested {
                    native_update = Some(triangle_ready.then_some((prefix_bytes / 16 - 1) as u32));
                }
                let geometry_bytes = if triangle_ready {
                    (self.ray_scene.geometry().len() * 16) as u64
                } else {
                    0
                };
                let tail_bytes = if triangle_ready {
                    (self.ray_scene.tail.len() * 16) as u64
                } else {
                    0
                };
                let binary_end = prefix_bytes + geometry_bytes + tail_bytes;
                let wide_plan = (triangle_ready && !bounds_only)
                    .then(|| {
                        self.ray_scene
                            .wide_plan(max_bytes.saturating_sub(binary_end).saturating_sub(16) / 16)
                    })
                    .flatten();
                let wide_bytes = wide_plan.as_ref().map_or(0, |p| u64::from(p.slots()) * 16);
                self.ray_scene.wide_bytes = wide_bytes;
                self.ray_scene.wide_width = wide_plan.as_ref().map_or(2, |p| p.width());
                let map_offset = binary_end + wide_bytes;
                let mut shared_map =
                    if triangle_ready && crate::raytracing::shared_deformation_enabled() {
                        self.ray_scene.shared_vertex_map(snapshot)
                    } else {
                        vec![[0.0; 4]]
                    };
                if map_offset + shared_map.len() as u64 * 16 > max_bytes {
                    shared_map.clear();
                    if map_offset + 16 <= max_bytes {
                        shared_map.push([0.0; 4]);
                    }
                }
                self.ray_scene.shared_vertex_count =
                    shared_map.first().map_or(0, |h| h[2].to_bits());
                let (gi_bytes, history_plan) = self.ray_scene.plan_shared_history(
                    device,
                    snapshot,
                    &mut shared_map,
                    prefix_bytes - 16,
                    map_offset,
                    max_bytes,
                );
                let proxy_count = (gi_scene[0] + gi_scene[1]) as u32;
                let upload_start = Instant::now();
                if typed {
                    let payload = self
                        .terrain_sdf
                        .prepared
                        .as_ref()
                        .expect("typed terrain")
                        .field
                        .words
                        .as_flattened();
                    let payload_at = (1
                        + gi_scene[0] as usize
                        + 4 * gi_scene[1] as usize
                        + 2 * gi_scene[2] as usize)
                        * 4;
                    let byte_offset = payload_at as u64 * 4;
                    let (before, after) = gi_scene.split_at(payload_at);
                    let write_payload = self
                        .terrain_sdf
                        .needs_payload(&self.resources.gi_proxy_buffer, byte_offset);
                    if let Err(error) = self.resources.upload_terrain_proxy_prefix(
                        device,
                        queue,
                        gi_bytes,
                        [f32_bytes(before), f32_bytes(payload), f32_bytes(after)],
                        write_payload,
                    ) {
                        self.terrain_sdf.reject_proxy(error);
                        self.ray_scene.invalidate_upload();
                        continue;
                    }
                    self.terrain_sdf
                        .published(&self.resources.gi_proxy_buffer, byte_offset);
                } else {
                    self.resources.ensure_gi_proxy_capacity(device, gi_bytes);
                    uploads.write_buffer(&self.resources.gi_proxy_buffer, 0, f32_bytes(&gi_scene));
                }
                if let Some(plan) = &wide_plan {
                    uploads.write_buffer(
                        &self.resources.gi_proxy_buffer,
                        binary_end,
                        f32_bytes(plan.header().as_flattened()),
                    );
                }
                if !shared_map.is_empty() {
                    uploads.write_buffer(
                        &self.resources.gi_proxy_buffer,
                        map_offset,
                        f32_bytes(shared_map.as_flattened()),
                    );
                }
                if triangle_ready {
                    let ranges = self
                        .ray_scene
                        .geometry_upload_ranges(prefix_bytes, self.resources.gi_proxy_capacity);
                    let mut jobs = self
                        .ray_scene
                        .dirty_refit_jobs((prefix_bytes / 16 - 1) as u32, &ranges);
                    let skin =
                        self.ray_scene
                            .skin_jobs(snapshot, (prefix_bytes / 16 - 1) as u32, &ranges);
                    // Full GPU-owned topology remains an explicit opt-in.
                    let full_gpu_build = self.ray_scene.gpu_build;
                    let arena_base = (prefix_bytes / 16 - 1) as u32;
                    let mut build = self
                        .ray_scene
                        .build_jobs(arena_base, &ranges, !full_gpu_build);
                    if full_gpu_build {
                        build.extend(self.ray_scene.tlas_build_job(arena_base));
                    }
                    let displacement = self
                        .ray_scene
                        .displacement_jobs(snapshot, arena_base, &ranges);
                    let tess_transfer = self.ray_scene.tess_transfer_jobs(arena_base);
                    let occlusion_bound_jobs = if occlusion_gpu_bounds {
                        self.ray_scene.occlusion_bounds_jobs(snapshot, arena_base)
                    } else {
                        Vec::new()
                    };
                    mark_gpu_instance_bounds_dirty(
                        &mut self.instance_gpu_dirty,
                        &occlusion_bound_jobs,
                    );
                    for (_, _, refit) in &tess_transfer {
                        if !jobs.contains(refit) {
                            jobs.push(*refit);
                        }
                    }
                    if full_gpu_build {
                        // New or relocated raw allocations have no valid nodes until GPU build.
                        jobs.retain(|job| {
                            !build.iter().any(|b| {
                                b.scene[2] != u32::MAX && b.scene[1] == job[1] && b.force_rebuild
                            })
                        });
                    }
                    let tess_jobs = if !tess_transfer
                        .iter()
                        .any(|(mesh, _, _)| self.resources.tess_state(*mesh).is_some())
                    {
                        Vec::new()
                    } else {
                        self.resources.tess_jobs()
                    };
                    self.resources.tess_prepared_for_rt = !tess_jobs.is_empty();
                    self.last_prep_breakdown.rt_geometry_upload_bytes =
                        ranges.iter().map(|r| r.len() as u64 * 16).sum();
                    self.last_prep_breakdown.rt_refit_jobs = jobs.len() as u32;
                    self.last_prep_breakdown.rt_build_jobs = build.len() as u32;
                    for range in ranges {
                        let offset = prefix_bytes + range.start as u64 * 16;
                        uploads.write_buffer(
                            &self.resources.gi_proxy_buffer,
                            offset,
                            f32_bytes(self.ray_scene.geometry()[range].as_flattened()),
                        );
                    }
                    for range in self.ray_scene.tail_upload_ranges() {
                        if range.is_empty() {
                            continue;
                        }
                        uploads.write_buffer(
                            &self.resources.gi_proxy_buffer,
                            prefix_bytes + geometry_bytes + range.start as u64 * 16,
                            f32_bytes(self.ray_scene.tail[range].as_flattened()),
                        );
                    }
                    if !jobs.is_empty() || !build.is_empty() || !occlusion_bound_jobs.is_empty() {
                        let timer = self
                            .gpu_timer
                            .as_ref()
                            .filter(|_| crate::gpu_timer::gpu_timing_enabled())
                            .map(|timer| timer.frame_view());
                        let ray_scene = &mut self.ray_scene;
                        let keys = &mut self.gpu_prep_pairs;
                        let resources = &self.resources;
                        let arena = &resources.gi_proxy_buffer;
                        uploads.encode_after_upload(device, |encoder| {
                            if !tess_transfer.is_empty() {
                                crate::gpu_timer::measure_prep(
                                    timer,
                                    keys,
                                    encoder,
                                    crate::gpu_timer::RT_DEFORM,
                                    |encoder| {
                                        if !tess_jobs.is_empty() {
                                            crate::passes::tessellate::encode_jobs(
                                                encoder, resources, &tess_jobs, None,
                                            );
                                        }
                                        ray_scene.encode_tess_transfer(
                                            device,
                                            encoder,
                                            resources,
                                            &tess_transfer,
                                        );
                                    },
                                );
                            }
                            ray_scene.encode_gpu_refits(
                                device,
                                encoder,
                                arena,
                                &jobs,
                                &skin,
                                &displacement,
                                resources,
                                snapshot,
                                &build,
                                &occlusion_bound_jobs,
                                timer,
                                keys,
                            )
                        });
                    }
                } else {
                    self.ray_scene.invalidate_upload();
                }
                if let Some(plan) = &wide_plan {
                    let arena = &self.resources.gi_proxy_buffer;
                    uploads.encode_after_upload(device, |encoder| {
                        self.ray_scene.encode_wide(
                            device,
                            encoder,
                            arena,
                            (prefix_bytes / 16 - 1) as u32,
                            plan,
                        );
                    });
                }
                if let Some(history) = history_plan {
                    let arena = &self.resources.gi_proxy_buffer;
                    uploads.encode_after_upload(device, |encoder| history.encode(encoder, arena));
                }
                self.last_prep_breakdown.gi_upload_ms =
                    upload_start.elapsed().as_secs_f32() * 1000.0;
                self.gi_proxy_cache = super::renderer_service::GiProxyCache {
                    key: Some(publication_key(typed)),
                    capacity: self.resources.gi_proxy_capacity,
                    proxy_count,
                    byte_len: gi_bytes,
                };
                self.last_prep_breakdown.gi_proxy_count = proxy_count;
                self.last_prep_breakdown.gi_proxy_bytes = gi_bytes;
                self.last_prep_breakdown.gi_proxy_rebuilt = true;
                needs_rebuild = false;
            }
            current_frame_proxy_published = ray_consumers
                && self.gi_proxy_cache.key
                    == Some(publication_key(self.terrain_sdf.typed().is_some()))
                && self.gi_proxy_cache.capacity == self.resources.gi_proxy_capacity;
            if cache_valid {
                // The bounds-only cache keeps BLAS allocations and topology
                // across frames, not vertex positions. Current cloth/tess
                // output must still be transferred and refitted *before*
                // publishing Object.bounds to both occlusion phases.
                if bounds_only && occlusion_gpu_bounds {
                    if let Some(arena_base) = self.ray_scene.uploaded_arena_base() {
                        let transfers = self.ray_scene.tess_transfer_jobs(arena_base);
                        let bounds = self.ray_scene.occlusion_bounds_jobs(snapshot, arena_base);
                        mark_gpu_instance_bounds_dirty(&mut self.instance_gpu_dirty, &bounds);
                        if !transfers.is_empty() || !bounds.is_empty() {
                            let tess_jobs = if transfers
                                .iter()
                                .any(|(mesh, _, _)| self.resources.tess_state(*mesh).is_some())
                            {
                                self.resources.tess_jobs()
                            } else {
                                Vec::new()
                            };
                            self.resources.tess_prepared_for_rt = !tess_jobs.is_empty();
                            let refits: Vec<[u32; 4]> =
                                transfers.iter().map(|(_, _, refit)| *refit).collect();
                            self.last_prep_breakdown.rt_refit_jobs = refits.len() as u32;
                            let timer = self
                                .gpu_timer
                                .as_ref()
                                .filter(|_| crate::gpu_timer::gpu_timing_enabled())
                                .map(|timer| timer.frame_view());
                            let resources = &self.resources;
                            let arena = &resources.gi_proxy_buffer;
                            let ray_scene = &mut self.ray_scene;
                            let keys = &mut self.gpu_prep_pairs;
                            uploads.encode_after_upload(device, |encoder| {
                                if !transfers.is_empty() {
                                    crate::gpu_timer::measure_prep(
                                        timer,
                                        keys,
                                        encoder,
                                        crate::gpu_timer::RT_DEFORM,
                                        |encoder| {
                                            if !tess_jobs.is_empty() {
                                                crate::passes::tessellate::encode_jobs(
                                                    encoder, resources, &tess_jobs, None,
                                                );
                                            }
                                            ray_scene.encode_tess_transfer(
                                                device, encoder, resources, &transfers,
                                            );
                                        },
                                    );
                                }
                                ray_scene.encode_gpu_refits(
                                    device,
                                    encoder,
                                    arena,
                                    &refits,
                                    &Default::default(),
                                    &[],
                                    resources,
                                    snapshot,
                                    &[],
                                    &bounds,
                                    timer,
                                    keys,
                                );
                            });
                        }
                    }
                } else if occlusion_gpu_bounds {
                    // Full RT consumers use the original keyed cache and only
                    // need their already-current roots republished as bounds.
                    if let Some(arena_base) = self.ray_scene.uploaded_arena_base() {
                        let bounds = self.ray_scene.occlusion_bounds_jobs(snapshot, arena_base);
                        mark_gpu_instance_bounds_dirty(&mut self.instance_gpu_dirty, &bounds);
                        if !bounds.is_empty() {
                            let timer = self
                                .gpu_timer
                                .as_ref()
                                .filter(|_| crate::gpu_timer::gpu_timing_enabled())
                                .map(|timer| timer.frame_view());
                            let resources = &self.resources;
                            let arena = &resources.gi_proxy_buffer;
                            let ray_scene = &mut self.ray_scene;
                            let keys = &mut self.gpu_prep_pairs;
                            uploads.encode_after_upload(device, |encoder| {
                                crate::gpu_timer::measure_prep(
                                    timer,
                                    keys,
                                    encoder,
                                    crate::gpu_timer::RT_DEFORM,
                                    |encoder| {
                                        ray_scene.encode_occlusion_bounds_only(
                                            device,
                                            encoder,
                                            arena,
                                            resources.instances_buffer(),
                                            &bounds,
                                        )
                                    },
                                );
                            });
                        }
                    }
                }
                if let Some((offset, header)) = self.ray_scene.clear_shared_history_header() {
                    uploads.write_buffer(
                        &self.resources.gi_proxy_buffer,
                        offset,
                        f32_bytes(&header),
                    );
                }
            }
            if triangle_enabled {
                self.last_prep_breakdown.ray_scene = self.ray_scene.stats();
            }
        } else if crate::raytracing::shared_deformation_enabled() {
            // Raster passes can still run when no ray consumer is scheduled.
            // Never expose the previous scene's shared vertex map in that case.
            self.gi_proxy_cache.key = None;
            self.ray_scene.shared_vertex_count = 0;
            self.ray_scene.reset_shared_history();
            uploads.write_buffer(&self.resources.gi_proxy_buffer, 0, f32_bytes(&[0.0; 4]));
        }

        let borrowed_hybrid = self.prepare_hybrid_provider(
            device,
            snapshot,
            ssrtgi_hybrid,
            proxy_key,
            current_frame_proxy_published,
            uploads,
        );
        self.sdf_clipmap.update(
            device,
            queue,
            uploads,
            &self.terrain_sdf,
            clipmap_enabled,
            self.hybrid_scene
                .resident_field(self.terrain_sdf.generation())
                .or_else(|| {
                    self.ssrtgi_provider
                        .resident_field(self.terrain_sdf.generation())
                }),
            snapshot.scene_serial,
            snapshot.camera.position.to_array(),
        );
        let new_terrain = self
            .terrain_sdf
            .status
            .ready
            .then_some(self.terrain_sdf.revision);
        self.prepare_ssrtgi_route(device, snapshot, ssrtgi_hybrid, borrowed_hybrid, proxy_key);
        self.prepare_ssrtgi_miss_queue(device, snapshot);
        let using_hybrid = self.resources.ssrtgi_hybrid.ready().is_some();
        if self.ssrtgi_hybrid_state.status.history_reset {
            uploads.write_buffer(
                &self.resources.frame_buffer,
                crate::resources::FRAME_GI_RESET_OFFSET,
                f32_bytes(&[1.0]),
            );
            self.resources.rt.world_cascade.invalidate_scene();
            self.resources.rt.ambient_cube.invalidate_scene();
        }
        // A pending exact source is not proof of free space. Suppress both
        // legacy caches until its matching geometry/irradiance can be bound.
        let cube_sky_key = if snapshot.ambient_cube_active() {
            crate::passes::env_spec::SkyPlan::for_frame(snapshot, &self.resources, self.frame_index)
                .ambient_key(snapshot)
        } else {
            0
        };
        let mut cube_ready = false;
        if ssrtgi_hybrid && snapshot.ambient_cube_active() {
            let r = &mut self.resources;
            let sky_view = r.sky_env_binding().clone();
            if let Some(program) = r.ssrtgi_hybrid.ready().and_then(|ready| ready.ambient) {
                let key = super::scene_keys::ambient_hybrid_transport_key(snapshot, proxy_key)
                    ^ cube_sky_key;
                let before = r.rt.ambient_cube.header[0];
                match r.rt.ambient_cube.prepare_hybrid(
                    device,
                    program,
                    key,
                    snapshot.camera.position.to_array(),
                    snapshot.ssrtgi.sanitized().ambient_cube_near,
                    &r.frame_buffer,
                    &r.lights_buffer,
                    &sky_view,
                    &r.linear_sampler,
                ) {
                    Ok(rebuilt) => {
                        if rebuilt {
                            r.rebuild_rt_groups(device);
                        }
                        let cube = &mut r.rt.ambient_cube;
                        cube.header[3] = r.rt.gi_tex.width() | (r.rt.gi_tex.height() << 16);
                        uploads.write_buffer(&cube.table, 0, cluster_bytes(&cube.header));
                        if before != cube.header[0] {
                            self.ssrtgi_hybrid_state.status.history_reset = true;
                            uploads.write_buffer(
                                &r.frame_buffer,
                                crate::resources::FRAME_GI_RESET_OFFSET,
                                f32_bytes(&[1.]),
                            );
                        }
                        self.ssrtgi_hybrid_state.status.ambient_update_planned =
                            cube.hybrid.planned;
                        cube_ready = true;
                    }
                    Err(reason) => {
                        self.ssrtgi_hybrid_state.status.reason = Some(reason);
                    }
                }
            }
        }
        if self.ssrtgi_hybrid_state.publish_ambient(cube_ready) {
            uploads.write_buffer(
                &self.resources.frame_buffer,
                crate::resources::FRAME_GI_RESET_OFFSET,
                f32_bytes(&[1.]),
            );
        }
        if !cube_ready {
            self.resources.rt.ambient_cube.suspend_hybrid();
        }
        if ssrtgi_hybrid && (snapshot.world_cascade_active() || snapshot.ambient_cube_active()) {
            uploads.write_buffer(
                &self.resources.frame_buffer,
                crate::resources::FRAME_SSRTGI_WORLD_FLAGS_OFFSET,
                f32_bytes(&[if cube_ready { 2.0 } else { 0.0 }]),
            );
            if !cube_ready {
                self.resources.rt.ambient_cube.invalidate_scene();
                self.resources.rt.ambient_cube.header = [0; 4];
            }
        }
        self.resources.terrain_sdf_published = new_terrain.is_some();
        self.resources.rt.ambient_cube.terrain_program = new_terrain.is_some();
        self.resources.rt.world_cascade.terrain_program = new_terrain.is_some();
        if old_terrain != new_terrain {
            // Frame uniforms are already staged: discard legacy/previous-generation transport
            // in the first frame that actually consumes the newly published proxy arena.
            let reset = f32_bytes(&[1.0]);
            if !using_hybrid {
                uploads.write_buffer(
                    &self.resources.frame_buffer,
                    crate::resources::FRAME_GI_RESET_OFFSET,
                    reset,
                );
            }
            uploads.write_buffer(
                &self.resources.frame_buffer,
                crate::resources::FRAME_PT_RESET_OFFSET,
                reset,
            );
            uploads.write_buffer(&self.resources.ssr_acc_params, 0, reset);
        }

        if !ssrtgi_hybrid && snapshot.world_cascade_active() {
            if let Some(key) = self.gi_proxy_cache.key {
                let r = &mut self.resources;
                if r.rt.world_cascade.prepare(
                    device,
                    key,
                    self.frame_index,
                    &r.gi_proxy_buffer,
                    &r.frame_buffer,
                ) {
                    r.rebuild_rt_groups(device);
                }
                uploads.write_buffer(
                    &r.rt.world_cascade.table,
                    0,
                    cluster_bytes(&r.rt.world_cascade.header),
                );
            }
        }
        if !ssrtgi_hybrid && snapshot.ambient_cube_active() {
            // Light transport changes independently of proxy membership (sun, spot, punctual).
            let key = self.gi_proxy_cache.key.map(|geometry| {
                geometry.rotate_left(21)
                    ^ transport_scene_key(snapshot)
                    ^ cube_sky_key
                    ^ u64::from(snapshot.ssrtgi.sanitized().fallback_limit().to_bits())
            });
            let r = &mut self.resources;
            let previous_epoch = r.rt.ambient_cube.header[0];
            let sky_view = r.sky_env_binding().clone();
            if r.rt.ambient_cube.prepare(
                device,
                key,
                self.frame_index,
                snapshot.ssrtgi.sanitized().ambient_cube_near,
                &r.gi_proxy_buffer,
                &r.frame_buffer,
                &r.lights_buffer,
                &sky_view,
                &r.linear_sampler,
            ) {
                r.rebuild_rt_groups(device);
            }
            // The GI lattice follows output size, depth follows internal size.
            // Compact YCoCg intentionally binds a 1x1 legacy history texture.
            r.rt.ambient_cube.header[3] = r.rt.gi_tex.width() | (r.rt.gi_tex.height() << 16);
            uploads.write_buffer(
                &r.rt.ambient_cube.table,
                0,
                cluster_bytes(&r.rt.ambient_cube.header),
            );
            // The final prepared geometry key is known after frame uniforms have
            // been staged. Invalidate RGB/YCoCg temporal history in this frame too,
            // not one frame later and not merely the world-space probe table.
            if r.rt.ambient_cube.header[0] != previous_epoch {
                uploads.write_buffer(
                    &r.frame_buffer,
                    crate::resources::FRAME_GI_RESET_OFFSET,
                    f32_bytes(&[1.0]),
                );
            }
        }
        if let Some(native) = self.resources.native_rt.as_mut() {
            if !native.initialized() || native_update.is_some() {
                let scene = native_update.flatten().map(|base| (&self.ray_scene, base));
                let arena = &self.resources.gi_proxy_buffer;
                uploads.encode_after_upload(device, |encoder| {
                    self.last_prep_breakdown.native_rt =
                        native.update(device, encoder, arena, scene);
                });
            } else {
                self.last_prep_breakdown.native_rt = native.idle_stats();
            }
        }
    }
}

/// Заливка запечённой кубмапы пробы в слой куб-кэша (этап В плана
/// «отражения объектами сцены»): грани × мипы из плоского буфера
/// (layout — как у тела .gecube: строки RGBA16F дополнены до 256 Б,
/// та же раскладка, что производит readback бейка).
pub(crate) fn upload_probe_cube(
    queue: &wgpu::Queue,
    tex: &wgpu::Texture,
    slot: usize,
    data: &[u8],
) {
    let size = crate::resources::PROBE_CUBE_SIZE;
    let mips = crate::resources::PROBE_CUBE_MIPS;
    let mut offset = 0u64;
    for face in 0..6u32 {
        for m in 0..mips {
            let w = (size >> m).max(1);
            let row = ((w as u64 * 8 + 255) / 256) * 256;
            let bytes = (row * w as u64) as usize;
            if offset as usize + bytes > data.len() {
                log::warn!("probe baked: данных меньше ожидаемого layout — слой {slot} не залит");
                return;
            }
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: m,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: slot as u32 * 6 + face,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &data[offset as usize..offset as usize + bytes],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row as u32),
                    rows_per_image: Some(w),
                },
                wgpu::Extent3d {
                    width: w,
                    height: w,
                    depth_or_array_layers: 1,
                },
            );
            offset += bytes as u64;
        }
    }
}

#[cfg(test)]
mod foliage_jitter_tests {
    use super::*;
    use glam::Vec4;

    fn assert_ndc_shift(proj: Mat4) {
        let position = Vec4::new(0.13, -0.21, -4.0, 1.0);
        let unjittered = proj * position;
        let jitter = (0.0015, -0.0025);
        let shifted = projection_with_ndc_jitter(proj, jitter.0, jitter.1) * position;
        let old_ndc = unjittered.truncate() / unjittered.w;
        let new_ndc = shifted.truncate() / shifted.w;
        assert!((new_ndc.x - old_ndc.x - jitter.0).abs() < 1e-6);
        assert!((new_ndc.y - old_ndc.y - jitter.1).abs() < 1e-6);
        assert!((new_ndc.z - old_ndc.z).abs() < 1e-6);
        assert!((shifted.w - unjittered.w).abs() < 1e-6);
    }

    #[test]
    fn ndc_jitter_moves_perspective_pixels() {
        assert_ndc_shift(Mat4::perspective_rh(1.0, 16.0 / 9.0, 0.1, 200.0));
    }

    #[test]
    fn ndc_jitter_moves_orthographic_pixels() {
        assert_ndc_shift(Mat4::orthographic_rh(-8.0, 8.0, -4.5, 4.5, 0.1, 200.0));
    }

    #[test]
    fn zero_jitter_preserves_projection() {
        let projection = Mat4::perspective_rh(0.9, 1.6, 0.1, 100.0);
        assert_eq!(projection_with_ndc_jitter(projection, 0.0, 0.0), projection);
    }
}

fn mark_custom_param_value_changes(
    cached: &[u32],
    current: &[u32],
    words_per_param: usize,
    instance_count: usize,
    changed: &mut [bool],
) {
    debug_assert_eq!(changed.len(), instance_count);
    if cached == current {
        return;
    }
    let expected = instance_count.saturating_mul(words_per_param);
    if words_per_param == 0 || cached.len() != expected || current.len() != expected {
        changed.fill(true);
        return;
    }
    for (index, changed_slot) in changed.iter_mut().enumerate() {
        let start = index * words_per_param;
        let end = start + words_per_param;
        if cached[start..end] != current[start..end] {
            *changed_slot = true;
        }
    }
}

/// Dirty ranges are expressed in complete GPU records, not bytes.
/// Limit fragmented uploads: a full write is cheaper than hundreds of
/// individual queue operations on heavily changing scenes.
fn dirty_instance_ranges(
    previous: &[f32],
    current: &[f32],
    stride: usize,
    gpu_dirty: &[bool],
    force_full: bool,
) -> Vec<std::ops::Range<usize>> {
    const PAGE: usize = 64;
    const MAX_RANGES: usize = 128;
    debug_assert!(stride > 0 && current.len().is_multiple_of(stride));
    let count = current.len() / stride;
    if count == 0 {
        return Vec::new();
    }
    if force_full || previous.is_empty() {
        return vec![0..count];
    }
    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    for start in (0..count).step_by(PAGE) {
        let end = (start + PAGE).min(count);
        let words = start * stride..end * stride;
        let dirty = previous.get(words.clone()).is_none_or(|old| {
            frame_uniform_as_bytes(old) != frame_uniform_as_bytes(&current[words])
        }) || gpu_dirty
            .get(start..end.min(gpu_dirty.len()))
            .is_some_and(|page| page.contains(&true));
        if !dirty {
            continue;
        }
        if let Some(last) = ranges.last_mut().filter(|last| last.end == start) {
            last.end = end;
        } else {
            ranges.push(start..end);
            if ranges.len() > MAX_RANGES {
                return vec![0..count];
            }
        }
    }
    ranges
}

/// Coalesces changed Object slots without scanning the entire 336-byte CPU
/// mirror on every frame. The writer marks a slot before modifying it;
/// GPU-only bounds modifications are tracked separately.
fn dirty_instance_flag_ranges(
    count: usize,
    changed: &[bool],
    gpu_dirty: &[bool],
    force_full: bool,
) -> Vec<std::ops::Range<usize>> {
    const PAGE: usize = 64;
    const MAX_RANGES: usize = 128;
    if count == 0 {
        return Vec::new();
    }
    if force_full || changed.len() != count {
        return vec![0..count];
    }
    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    for start in (0..count).step_by(PAGE) {
        let end = (start + PAGE).min(count);
        if !changed[start..end].contains(&true)
            && !gpu_dirty
                .get(start..end.min(gpu_dirty.len()))
                .is_some_and(|page| page.contains(&true))
        {
            continue;
        }
        if let Some(last) = ranges.last_mut().filter(|last| last.end == start) {
            last.end = end;
        } else {
            ranges.push(start..end);
            if ranges.len() > MAX_RANGES {
                return vec![0..count];
            }
        }
    }
    ranges
}

/// RT refit jobs encode the destination Object slot in word 2. Refresh those
/// records on the next CPU upload even if their CPU-side bits did not change.
fn mark_gpu_instance_bounds_dirty(dirty: &mut [bool], jobs: &[[u32; 4]]) {
    for job in jobs {
        if let Some(slot) = dirty.get_mut(job[2] as usize) {
            *slot = true;
        }
    }
}

#[cfg(test)]
mod foliage_upload_tests {
    use super::*;

    #[test]
    fn in_place_instance_dirty_flags_preserve_page_coalescing_and_gpu_invalidations() {
        let mut changed = vec![false; 256];
        let mut gpu_dirty = vec![false; 256];
        assert!(dirty_instance_flag_ranges(256, &changed, &gpu_dirty, false).is_empty());
        changed[1] = true;
        changed[130] = true;
        assert_eq!(
            dirty_instance_flag_ranges(256, &changed, &gpu_dirty, false),
            vec![0..64, 128..192],
        );
        gpu_dirty[90] = true;
        assert_eq!(
            dirty_instance_flag_ranges(256, &changed, &gpu_dirty, false),
            vec![0..192],
        );
        assert_eq!(
            dirty_instance_flag_ranges(256, &changed, &gpu_dirty, true),
            vec![0..256],
        );
        assert_eq!(
            dirty_instance_flag_ranges(256, &changed[..128], &gpu_dirty, false),
            vec![0..256],
        );
    }

    #[test]
    fn dirty_instance_pages_are_bit_exact_and_reuse_static_storage() {
        let mut old = vec![0.0; 200 * 4];
        old[5] = f32::from_bits(0x7fc0_0001);
        let mut new = old.clone();
        assert_eq!(
            dirty_instance_ranges(&[], &new, 4, &[], false),
            vec![0..200]
        );
        assert!(dirty_instance_ranges(&old, &new, 4, &[], false).is_empty());
        new[5] = f32::from_bits(0x7fc0_0002);
        new[64 * 4] = -0.0;
        assert_eq!(
            dirty_instance_ranges(&old, &new, 4, &[], false),
            vec![0..128]
        );
        assert_eq!(
            dirty_instance_ranges(&old, &new, 4, &[], true),
            vec![0..200]
        );
    }

    #[test]
    fn dirty_instance_pages_reupload_gpu_mutations_and_new_slots() {
        let old = vec![0.0; 128 * 4];
        let new = vec![0.0; 200 * 4];
        let mut dirty = vec![false; 128];
        mark_gpu_instance_bounds_dirty(&mut dirty, &[[0, 0, 5, 0]]);
        assert_eq!(
            dirty_instance_ranges(&old, &new, 4, &dirty, false),
            vec![0..64, 128..200]
        );
        assert!(dirty_instance_ranges(&old, &[], 4, &dirty, false).is_empty());
        assert!(dirty_instance_ranges(&old, &old[..64 * 4], 4, &[], false).is_empty());
    }
}
