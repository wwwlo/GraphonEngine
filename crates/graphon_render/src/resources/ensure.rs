//! Рантайм-фаза ensure_*: ёмкости, варианты поверхностей, аплоады текстур/мешей (этап R2: механический вынос из resources.rs без изменения логики).
use super::frame_init::{fullscreen_vertex_state, pipeline_layout, upload_fog_tex};
use super::*;

/// Stable slot generation map. Dirty GPU uploads may arrive out of order;
/// inserting into this Vec would shift all later logical texture IDs.
pub(super) fn record_texture_upload_generation(
    uploaded_generations: &mut Vec<u64>,
    logical_texture_id: usize,
    generation: u64,
) {
    if uploaded_generations.len() <= logical_texture_id {
        uploaded_generations.resize(logical_texture_id + 1, 0);
    }
    uploaded_generations[logical_texture_id] = generation;
}

/// Keep descriptor views stable when small groups of textures are retired.
/// Large reductions still release GPU memory; no per-frame resizing is needed.
pub(super) fn texture_pool_target_capacity(
    current: u32,
    desired: u32,
    max_layers: u32,
) -> Option<u32> {
    if desired > current {
        // Geometric growth avoids rebuilding every eight newly imported textures.
        Some(desired.max(current.saturating_mul(2)).min(max_layers))
    } else if current > crate::textures::INITIAL_TEXTURE_LAYERS as u32
        && desired.saturating_mul(4) <= current
    {
        // Shrink at <25% occupancy, but retain twice the currently used
        // capacity to avoid rebuilds when assets are reimported immediately.
        Some(desired.saturating_mul(2).min(max_layers))
    } else {
        None
    }
}

/// Number of already uploaded array layers that can be copied into a
/// replacement GPU texture. Includes the 0/1 sentinel layers.
pub(super) fn material_texture_migration_layers(
    uploaded: usize,
    old_capacity: u32,
    new_capacity: u32,
) -> u32 {
    uploaded
        .min(old_capacity as usize)
        .min(new_capacity as usize) as u32
}

impl FrameResources {
    /// geometry group — при росте пересоздаётся только она.
    pub fn ensure_skin_capacity(&mut self, device: &Device, matrices: u64) {
        if matrices <= self.skin_palette_capacity {
            return;
        }
        // Округление до 64 матриц — пересоздание не на каждый новый персонаж.
        let capacity = (matrices + 63) & !63;
        log::info!(
            "палитра скиннинга: {} → {} матриц (рост сцены)",
            self.skin_palette_capacity,
            capacity
        );
        self.skin_palette_capacity = capacity;
        self.skin_palette_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("skin palette"),
            size: capacity * 64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.prev_skin_palette_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("previous skin palette"),
            size: capacity * 64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.geometry_group = Self::build_geometry_group(
            device,
            &self.bgl_geometry,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
            &self.prev_skin_palette_buffer,
        );
        self.geometry_sg_group = Self::build_geometry_sg_group(
            device,
            &self.bgl_geometry_sg,
            &self.gi_proxy_buffer,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
            &self.prev_skin_palette_buffer,
            &self.graph_params_buffer,
            &self.shadow_atlas_view,
            &self.linear_sampler,
            &self.sg_surface_params_buffer,
            &self.sg_material_params_buffer,
            &self.sg_env_view,
            &self.planar_params_buffer,
            &self.planar_reflect_view,
            &self.sg_preset_samplers,
            &self.point_shadow_atlas_view,
            &self.probe_meta_buffer,
            &self.probe_sh_buffer,
            &self.probe_cube_view,
            &self.probe_params_buffer,
        );
        // Зеркально-безопасная копия — см. rebuild_geometry_sg_group.
        self.planar_geometry_sg_group = Self::build_geometry_sg_group(
            device,
            &self.bgl_geometry_sg,
            &self.gi_proxy_buffer,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
            &self.prev_skin_palette_buffer,
            &self.graph_params_buffer,
            &self.shadow_atlas_view,
            &self.linear_sampler,
            &self.sg_surface_params_buffer,
            &self.sg_material_params_buffer,
            &self.sg_env_view,
            &self.planar_zero_params_buffer,
            &self.planar_white_view,
            &self.sg_preset_samplers,
            &self.point_shadow_atlas_view,
            &self.probe_meta_buffer,
            &self.probe_sh_buffer,
            &self.probe_cube_view,
            &self.probe_params_buffer,
        );
        self.capture_geometry_sg_group = Self::build_geometry_sg_group(
            device,
            &self.bgl_geometry_sg,
            &self.gi_proxy_buffer,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
            &self.prev_skin_palette_buffer,
            &self.graph_params_buffer,
            &self.shadow_atlas_view,
            &self.linear_sampler,
            &self.sg_surface_params_buffer,
            &self.sg_material_params_buffer,
            &self.sg_env_view,
            &self.planar_zero_params_buffer,
            &self.planar_white_view,
            &self.sg_preset_samplers,
            &self.point_shadow_atlas_view,
            &self.probe_meta_buffer,
            &self.probe_sh_buffer,
            &self.probe_zero_cube_view,
            &self.probe_zero_params_buffer,
        );
    }

    /// Гарантирует вместимость буфера кастомных параметров (42a): рост
    /// сцены ИЛИ смена layout (размер блока) пересоздают буфер и
    /// geometry_sg_group — блоки другого размера в старом буфере
    /// бессмысленны. Содержимое перезаписывается загрузкой кадра.
    pub fn ensure_surface_params_capacity(
        &mut self,
        device: &Device,
        blocks: u64,
        block_bytes: u64,
    ) {
        let grew = Self::realloc_custom_params(
            &mut self.sg_surface_params_buffer,
            &mut self.sg_surface_params_blocks,
            &mut self.sg_surface_params_block_bytes,
            device,
            blocks,
            block_bytes,
        );
        if grew {
            self.rebuild_geometry_sg_group(device);
        }
    }

    /// Материальный набор (42b) — зеркально поверхностному.
    pub fn ensure_material_params_capacity(
        &mut self,
        device: &Device,
        blocks: u64,
        block_bytes: u64,
    ) {
        let grew = Self::realloc_custom_params(
            &mut self.sg_material_params_buffer,
            &mut self.sg_material_params_blocks,
            &mut self.sg_material_params_block_bytes,
            device,
            blocks,
            block_bytes,
        );
        if grew {
            self.rebuild_geometry_sg_group(device);
        }
    }

    /// Пересоздаёт буфер кастомных параметров при нехватке блоков или смене
    /// размера блока; true — буфер новый (группу надо пересобрать).
    pub(crate) fn realloc_custom_params(
        buffer: &mut Buffer,
        blocks: &mut u64,
        block_bytes: &mut u64,
        device: &Device,
        blocks_wanted: u64,
        bytes_wanted: u64,
    ) -> bool {
        let bytes_wanted = bytes_wanted.max(16);
        if blocks_wanted <= *blocks && bytes_wanted == *block_bytes {
            return false;
        }
        // Округление до 256 блоков — пересоздание не на каждый объект/layout.
        let capacity = (blocks_wanted + 255) & !255;
        log::info!(
            "буфер кастомных параметров: {}×{} Б → {}×{} Б",
            blocks,
            block_bytes,
            capacity,
            bytes_wanted
        );
        *blocks = capacity;
        *block_bytes = bytes_wanted;
        *buffer = device.create_buffer(&BufferDescriptor {
            label: Some("sg custom params"),
            size: capacity * bytes_wanted,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        true
    }

    /// geometry_sg_group биндит оба буфера кастомных параметров (b9/b10) —
    /// пересборка при любом их пересоздании. Теневая SG-группа биндит те же
    /// буферы (без атласа) — пересобирается вместе с ней.
    pub(crate) fn rebuild_geometry_sg_group(&mut self, device: &Device) {
        self.geometry_sg_group = Self::build_geometry_sg_group(
            device,
            &self.bgl_geometry_sg,
            &self.gi_proxy_buffer,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
            &self.prev_skin_palette_buffer,
            &self.graph_params_buffer,
            &self.shadow_atlas_view,
            &self.linear_sampler,
            &self.sg_surface_params_buffer,
            &self.sg_material_params_buffer,
            &self.sg_env_view,
            &self.planar_params_buffer,
            &self.planar_reflect_view,
            &self.sg_preset_samplers,
            &self.point_shadow_atlas_view,
            &self.probe_meta_buffer,
            &self.probe_sh_buffer,
            &self.probe_cube_view,
            &self.probe_params_buffer,
        );
        // Зеркально-безопасная копия — в боке с боевой (тот же набор
        // буферов, отличие только в b4/b5: нули + белая 1×1).
        self.planar_geometry_sg_group = Self::build_geometry_sg_group(
            device,
            &self.bgl_geometry_sg,
            &self.gi_proxy_buffer,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
            &self.prev_skin_palette_buffer,
            &self.graph_params_buffer,
            &self.shadow_atlas_view,
            &self.linear_sampler,
            &self.sg_surface_params_buffer,
            &self.sg_material_params_buffer,
            &self.sg_env_view,
            &self.planar_zero_params_buffer,
            &self.planar_white_view,
            &self.sg_preset_samplers,
            &self.point_shadow_atlas_view,
            &self.probe_meta_buffer,
            &self.probe_sh_buffer,
            &self.probe_cube_view,
            &self.probe_params_buffer,
        );
        self.capture_geometry_sg_group = Self::build_geometry_sg_group(
            device,
            &self.bgl_geometry_sg,
            &self.gi_proxy_buffer,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
            &self.prev_skin_palette_buffer,
            &self.graph_params_buffer,
            &self.shadow_atlas_view,
            &self.linear_sampler,
            &self.sg_surface_params_buffer,
            &self.sg_material_params_buffer,
            &self.sg_env_view,
            &self.planar_zero_params_buffer,
            &self.planar_white_view,
            &self.sg_preset_samplers,
            &self.point_shadow_atlas_view,
            &self.probe_meta_buffer,
            &self.probe_sh_buffer,
            &self.probe_zero_cube_view,
            &self.probe_zero_params_buffer,
        );
        self.shadow_sg_geom_group = Self::build_shadow_geometry_sg_group(
            device,
            &self.bgl_shadow_sg_geom,
            &self.gi_proxy_buffer,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
            &self.graph_params_buffer,
            &self.sg_surface_params_buffer,
            &self.sg_material_params_buffer,
            &self.sg_env_view,
            &self.sg_preset_samplers,
        );
    }

    /// Гарантирует вместимость буфера GI-прокси (BVH растёт со сценой).
    pub fn ensure_gi_proxy_capacity(&mut self, device: &Device, size: u64) {
        if size <= self.gi_proxy_capacity {
            return;
        }
        // Округление до 4 КБ — пересоздание не на каждый кадр.
        let capacity = (size + 4095) & !4095;
        log::info!(
            "GI-прокси буфер: {} → {} байт (рост сцены)",
            self.gi_proxy_capacity,
            capacity
        );
        self.gi_proxy_capacity = capacity;
        self.gi_proxy_buffer = graphon_gfx::create_buffer_with_sharing(
            device,
            &BufferDescriptor {
                label: Some("gi proxies"),
                size: capacity,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            },
            graphon_gfx::device_has_async_compute(device),
        );
        self.contact_shadows.rebuild_targets(
            device,
            &self.rt,
            &self.blue_noise_view,
            &self.gi_proxy_buffer,
        );
        // Буфер биндят GI trace, path tracer и SSR fallback. Пересобираем
        // весь RT-набор, иначе SSR продолжает читать старый Buffer.
        self.rebuild_rt_groups(device);
        self.rebuild_geometry_sg_group(device);
        self.glass_sg_group = Self::build_glass_sg_group(
            device,
            &self.bgl_glass_sg,
            &self.gi_proxy_buffer,
            &self.sg_preset_samplers,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.rt,
            &self.linear_sampler,
            &self.graph_params_buffer,
            &self.planar_params_buffer,
            &self.planar_reflect_view,
        );
    }

    /// Гарантирует вместимость SH-буфера запечённых проб (APV этап 1):
    /// пересоздаёт буфер и пересобирает группы, биндящие его целиком
    /// (свет A/B + gi_trace). Содержимое перезаписывается заливкой кадра.
    pub fn ensure_probe_capacity(&mut self, device: &Device, size: u64) {
        if size <= self.probe_sh_capacity {
            return;
        }
        // Округление до 64 КБ — пересоздание не на каждый бейк.
        let capacity = (size + 65535) & !65535;
        log::info!(
            "SH-буфер проб: {} → {} байт (запекание объёма)",
            self.probe_sh_capacity,
            capacity
        );
        self.probe_sh_capacity = capacity;
        self.probe_sh_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("probe sh"),
            size: capacity,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.rt
            .rebind_directional_sh_probes(device, [&self.probe_meta_buffer, &self.probe_sh_buffer]);
        self.groups.gi_trace_a = Self::build_gi_trace_group(
            device,
            &self.bgl_gi_trace,
            &self.rt.ssr_hist_b,
            &self.rt,
            &self.gi_proxy_buffer,
            &self.linear_sampler,
            &self.probe_meta_buffer,
            &self.probe_sh_buffer,
            &self.gi_stbn_view,
        );
        self.groups.gi_trace_b = Self::build_gi_trace_group(
            device,
            &self.bgl_gi_trace,
            &self.rt.ssr_hist_a,
            &self.rt,
            &self.gi_proxy_buffer,
            &self.linear_sampler,
            &self.probe_meta_buffer,
            &self.probe_sh_buffer,
            &self.gi_stbn_view,
        );
        let (light_a, light_b) = Self::build_light_pair(
            device,
            &self.bgl_light,
            &self.rt,
            &self.shadow_atlas_view,
            &self.linear_sampler,
            &self.comparison_sampler,
            &self.point_shadow_atlas_view,
            &self.probe_meta_buffer,
            &self.probe_sh_buffer,
            &self.env_spec_view,
            &self.brdf_lut_view,
        );
        self.groups.light_a = light_a;
        self.groups.light_b = light_b;
        // Planar reflections (Этап 5): зеркальный свет-набор биндит
        // point_atlas (b8) и мини-атлас теней зеркала (b15, Э4) —
        // пересборка вместе со свет-парами.
        self.planar_fwd_group = Self::build_planar_fwd_group(
            device,
            &self.bgl_forward_light,
            &self.linear_sampler,
            &self.comparison_sampler,
            &self.planar_white_view,
            &self.point_shadow_atlas_view,
            &self.planar_shadow_atlas_view,
            &self.probe_meta_buffer,
            &self.probe_sh_buffer,
            &self.env_spec_view,
            &self.brdf_lut_view,
            "planar fwd light group",
        );
        // Световой набор захвата проб — тот же набор с МАИН-атласом солнца.
        self.probe_fwd_group = Self::build_planar_fwd_group(
            device,
            &self.bgl_forward_light,
            &self.linear_sampler,
            &self.comparison_sampler,
            &self.planar_white_view,
            &self.point_shadow_atlas_view,
            &self.shadow_atlas_view,
            &self.probe_meta_buffer,
            &self.probe_sh_buffer,
            &self.env_spec_view,
            &self.brdf_lut_view,
            "probe fwd light group",
        );
        self.rebuild_geometry_sg_group(device);
    }

    /// Гарантирует вместимость cull-буфера и слотов теней (библиотека мешей
    /// растёт со сценой — кап снят). Пересоздаёт cull-буфер вместе с его
    /// группами; содержимое перезаписывается загрузкой текущего кадра.
    /// Тесселяция: растёт слотами параметров вместе с cull-буфером (слот =
    /// MeshId·UNIFORM_SLOT_BYTES). Буфер простой — пересоздание без групп.
    pub fn ensure_tess_capacity(&mut self, device: &Device, mesh_count: u64) {
        if mesh_count <= self.tess_params_capacity {
            return;
        }
        let capacity = (mesh_count + 7) & !7;
        self.tess_params_capacity = capacity;
        self.tess_params_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("tess params"),
            // Два слота на меш: параметры стадий 1 и 2 (offset = id·2·256).
            size: capacity * 2 * UNIFORM_SLOT_BYTES,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Existing bind groups still reference the old uniform buffer.
        for state in self.tess_states.values_mut() {
            state.group = None;
            state.group2 = None;
        }
    }

    /// Состояние тесселяции меша по плану кадра: создаёт буферы результата
    /// (формат [f32;16], usage STORAGE|VERTEX/INDEX) или пересоздаёт при
    /// смене настроек/поколения исходника (фактор определяет размеры).
    pub fn ensure_tess_state(
        &mut self,
        device: &Device,
        id: MeshId,
        tris: u64,
        mesh_generation: u64,
        settings: crate::tess::TessSettings,
    ) -> bool {
        let factor = settings.clamped_factor(tris);
        if factor < 1 {
            return false;
        }
        let need_new = match self.tess_states.get(&id) {
            Some(st) => st.settings != settings || st.mesh_generation != mesh_generation,
            None => true,
        };
        if !need_new {
            return false;
        }
        let vert_count = crate::tess::vertex_count(tris, factor);
        let index_count = crate::tess::index_count(tris, factor);
        if vert_count > crate::tess::MAX_TESS_VERTS {
            log::warn!(
                "тесселяция {}: фактор {} дал бы {} вершин (кап {}), пропуск",
                id.0,
                factor,
                vert_count,
                crate::tess::MAX_TESS_VERTS
            );
            return false;
        }
        // Стадия 2 (цепная): буферы поверх выхода стадии 1, тот же шейдер.
        let factor2 = settings.clamped_factor2(tris, factor);
        let vert2_count = crate::tess::vertex_count_chained(tris, factor, factor2.max(1));
        let index2_count = crate::tess::index_count_chained(tris, factor, factor2.max(1));
        let vertex_buffer = device.create_buffer(&BufferDescriptor {
            label: Some(&format!("tess vb mesh {}", id.0)),
            size: vert_count * 64,
            usage: BufferUsages::STORAGE | BufferUsages::VERTEX,
            mapped_at_creation: false,
        });
        let index_buffer = device.create_buffer(&BufferDescriptor {
            label: Some(&format!("tess ib mesh {}", id.0)),
            size: index_count * 4,
            usage: BufferUsages::STORAGE | BufferUsages::INDEX,
            mapped_at_creation: false,
        });
        let (vertex_buffer2, index_buffer2) = if factor2 > 0 {
            (
                Some(device.create_buffer(&BufferDescriptor {
                    label: Some(&format!("tess vb2 mesh {}", id.0)),
                    size: vert2_count * 64,
                    usage: BufferUsages::STORAGE | BufferUsages::VERTEX,
                    mapped_at_creation: false,
                })),
                Some(device.create_buffer(&BufferDescriptor {
                    label: Some(&format!("tess ib2 mesh {}", id.0)),
                    size: index2_count * 4,
                    usage: BufferUsages::STORAGE | BufferUsages::INDEX,
                    mapped_at_creation: false,
                })),
            )
        } else {
            (None, None)
        };
        self.tess_states.insert(
            id,
            super::frame_types::TessGpuState {
                settings,
                mesh_generation,
                tris,
                factor,
                vert_count,
                index_count,
                vertex_buffer,
                index_buffer,
                factor2,
                vert2_count,
                index2_count,
                vertex_buffer2,
                index_buffer2,
                stage2_active: false,
                effective_n2: (factor as u64) * (factor as u64),
                group2: None,
                group: None,
                group_data_tex_version: u64::MAX,
                pending: true,
            },
        );
        true
    }

    /// Убирает состояния тесселяции мешей, пропавших из плана кадра
    /// (память держим только за живыми мешами).
    pub fn prune_tess_states(&mut self, plan: &std::collections::HashSet<MeshId>) {
        self.tess_states.retain(|id, _| plan.contains(id));
    }

    /// Бинд-группа cs_tessellate меша: собирает при первой необходимости и
    /// пересобирает при смене view data-массива карт или поколения меша
    /// (ensure_meshes пересоздал GPU-буферы — старые ссылки мертвы).
    pub(crate) fn rebuild_tess_group(&mut self, device: &Device, id: MeshId) {
        let data_tex_version = self.material_data_tex_version;
        let mesh_gen = self.mesh_gens.get(&id).copied();
        let needs = match self.tess_states.get(&id) {
            Some(st) => {
                st.group.is_none()
                    || (st.factor2 > 0 && st.group2.is_none())
                    || st.group_data_tex_version != data_tex_version
                    || Some(st.mesh_generation) != mesh_gen
            }
            None => false,
        };
        if !needs {
            return;
        }
        let group = {
            let st = self.tess_states.get(&id).expect("needs — состояние есть");
            let gpu = self.meshes.get(&id).expect("ensure_meshes до групп");
            Self::build_tess_group(
                device,
                &self.bgl_tessellate,
                &gpu.vertex_buffer,
                &gpu.index_buffer,
                &st.vertex_buffer,
                &st.index_buffer,
                &self.material_data_tex_view,
                &self.tess_params_buffer,
            )
        };
        // Группа стадии 2: источник — выход стадии 1, приёмник — свои буферы.
        let group2 = {
            let st = self.tess_states.get(&id).expect("needs — состояние есть");
            if st.factor2 > 0 {
                let (vb2, ib2) = match (&st.vertex_buffer2, &st.index_buffer2) {
                    (Some(v), Some(i)) => (v, i),
                    _ => panic!("factor2 > 0 — буферы стадии 2 есть"),
                };
                Some(Self::build_tess_group(
                    device,
                    &self.bgl_tessellate,
                    &st.vertex_buffer,
                    &st.index_buffer,
                    vb2,
                    ib2,
                    &self.material_data_tex_view,
                    &self.tess_params_buffer,
                ))
            } else {
                None
            }
        };
        let st = self
            .tess_states
            .get_mut(&id)
            .expect("needs — состояние есть");
        st.group = Some(group);
        st.group2 = group2;
        st.group_data_tex_version = data_tex_version;
    }

    /// Тени зеркала (Э4 плана снятия ограничений): sel/list/args под меши
    /// растут с библиотекой — пересоздание буферов и пересборка vp-групп
    /// (биндят sel/list). Зовётся из ensure_cull_capacity той же ёмкостью.
    fn ensure_planar_shadow_capacity(&mut self, device: &Device, capacity: u64) {
        if capacity <= self.planar_shadow_mesh_capacity {
            return;
        }
        log::info!(
            "planar shadow: {} → {} слотов мешей (рост библиотеки)",
            self.planar_shadow_mesh_capacity,
            capacity
        );
        self.planar_shadow_mesh_capacity = capacity;
        self.planar_shadow_sel = device.create_buffer(&BufferDescriptor {
            label: Some("planar shadow sel"),
            size: capacity * UNIFORM_SLOT_BYTES,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.planar_shadow_list = device.create_buffer(&BufferDescriptor {
            label: Some("planar shadow list"),
            size: capacity * PLANAR_SHADOW_LIST_STRIDE,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.planar_shadow_args = device.create_buffer(&BufferDescriptor {
            label: Some("planar shadow args"),
            size: capacity * 32,
            usage: BufferUsages::INDIRECT | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let groups: [BindGroup; PLANAR_SHADOW_CASCADES] = std::array::from_fn(|cascade| {
            Self::build_shadow_vp_group(
                device,
                &self.bgl_shadow_vp,
                &self.planar_shadow_vp_buffer,
                cascade as u64 * UNIFORM_SLOT_BYTES,
                &self.planar_shadow_sel,
                &self.planar_shadow_list,
                &self.material_tex_view,
                &self.material_sampler,
                &self.shadow_time_buffer,
                &self.blue_noise_view,
                SHADOW_LIST_CAP,
                cascade,
                &self.gpu_texture_descriptors,
            )
        });
        self.planar_shadow_vp_groups = groups;
    }

    /// Grow instance-dependent GPU resources geometrically. 16K is only the
    /// initial reservation; the actual ceiling follows the device limits.
    /// All dependent bind groups must be rebuilt after reallocation.
    pub fn ensure_instance_capacity(&mut self, device: &Device, count: u64) -> bool {
        if count <= self.instance_capacity {
            return false;
        }
        let limits = device.limits();
        let max_capacity = (u64::from(limits.max_storage_buffer_binding_size)
            / INSTANCE_RECORD_SIZE)
            .min(limits.max_buffer_size / INSTANCE_RECORD_SIZE)
            .min(u64::from(u32::MAX));
        assert!(
            count <= max_capacity,
            "instance count {count} exceeds GPU storage-buffer capacity {max_capacity}"
        );
        let capacity = count.next_power_of_two().min(max_capacity);
        let cull_bytes = cull_buffer_size(self.cull_capacity, capacity);
        assert!(
            cull_bytes <= limits.max_buffer_size
                && cull_bytes <= u64::from(limits.max_storage_buffer_binding_size)
                && cull_bytes <= u64::from(u32::MAX),
            "GPU cull buffer cannot hold {capacity} instances on this device"
        );
        log::info!(
            "instance pool: {} -> {} records (dynamic GPU allocation)",
            self.instance_capacity,
            capacity
        );
        self.instance_capacity = capacity;
        self.instances_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("instances storage"),
            size: INSTANCE_RECORD_SIZE * capacity,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        self.cull_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("cull buffer"),
            size: cull_bytes,
            usage: BufferUsages::STORAGE
                | BufferUsages::INDIRECT
                | BufferUsages::COPY_DST
                | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        self.occl_counters = device.create_buffer(&BufferDescriptor {
            label: Some("occlusion counters"),
            size: occlusion_history_size(capacity),
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.occl_flags = device.create_buffer(&BufferDescriptor {
            label: Some("occlusion flags"),
            size: capacity * 4,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        self.geometry_group = Self::build_geometry_group(
            device,
            &self.bgl_geometry,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
            &self.prev_skin_palette_buffer,
        );
        self.rebuild_geometry_sg_group(device);
        self.cull_group = Self::build_cull_group(
            device,
            &self.bgl_cull_compute,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.occl_params_buffer,
            &self.rt.occlusion_hiz.view,
            &self.occl_counters,
            &self.occl_stats_buffer,
            &self.occl_flags,
        );
        self.shadow_cull_group = Self::build_shadow_cull_group(
            device,
            &self.bgl_shadow_cull,
            &self.instances_buffer,
            &self.shadow_cull_buffer,
            &self.shadow_volume_vps,
        );
        self.planar_glass_group = Self::build_planar_glass_group(
            device,
            &self.bgl_glass,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.planar_scene_view,
            &self.planar_reflect_depth,
            &self.linear_sampler,
            &self.planar_zero_params_buffer,
            &self.planar_white_view,
        );
        self.rebuild_rt_groups(device);
        self.glass_sg_group = Self::build_glass_sg_group(
            device,
            &self.bgl_glass_sg,
            &self.gi_proxy_buffer,
            &self.sg_preset_samplers,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.rt,
            &self.linear_sampler,
            &self.graph_params_buffer,
            &self.planar_params_buffer,
            &self.planar_reflect_view,
        );
        self.contact_shadows
            .ensure_excluded_capacity(device, capacity);
        true
    }

    pub fn ensure_cull_capacity(&mut self, device: &Device, mesh_count: u64) {
        self.ensure_shadow_cull_capacity(
            device,
            mesh_count,
            self.shadow_cull_slot_capacity,
            self.shadow_cull_list_capacity,
            self.shadow_cull_binding_words,
        );
        self.ensure_tess_capacity(device, mesh_count);
        if mesh_count <= self.cull_capacity {
            return;
        }
        // Округление до 8 слотов — пересоздание не на каждый новый меш.
        let capacity = (mesh_count + 7) & !7;
        log::info!(
            "cull-буфер: {} → {} слотов мешей (рост библиотеки)",
            self.cull_capacity,
            capacity
        );
        self.cull_capacity = capacity;
        self.cull_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("cull buffer"),
            size: cull_buffer_size(capacity, self.instance_capacity),
            usage: BufferUsages::STORAGE
                | BufferUsages::INDIRECT
                | BufferUsages::COPY_DST
                | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        self.geometry_group = Self::build_geometry_group(
            device,
            &self.bgl_geometry,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
            &self.prev_skin_palette_buffer,
        );
        // Обе SG-геометрические группы (gbuffer + теневой вариант без
        // атласа) биндят cull-буфер — пересборка вместе с ростом.
        self.rebuild_geometry_sg_group(device);
        // Тени зеркала (Э4): sel/list/args под меши — та же ёмкость.
        self.ensure_planar_shadow_capacity(device, capacity);
        self.cull_group = Self::build_cull_group(
            device,
            &self.bgl_cull_compute,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.occl_params_buffer,
            &self.rt.occlusion_hiz.view,
            &self.occl_counters,
            &self.occl_stats_buffer,
            &self.occl_flags,
        );
        // Стекло тоже биндит cull-буфер (список прозрачных) — пересборка
        // (включая SG-вариант со страницей параметров, SG8).
        self.groups.glass = Self::build_glass_group(
            device,
            &self.bgl_glass,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.rt,
            &self.linear_sampler,
            &self.planar_params_buffer,
            &self.planar_reflect_view,
        );
        self.glass_sg_group = Self::build_glass_sg_group(
            device,
            &self.bgl_glass_sg,
            &self.gi_proxy_buffer,
            &self.sg_preset_samplers,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.rt,
            &self.linear_sampler,
            &self.graph_params_buffer,
            &self.planar_params_buffer,
            &self.planar_reflect_view,
        );
        self.shadow_mesh_ids =
            uniform_buffer(device, "shadow mesh ids", capacity * UNIFORM_SLOT_BYTES);
        self.shadow_vp_groups = self
            .shadow_vp_buffers
            .iter()
            .enumerate()
            .map(|(i, buffer)| {
                Self::build_shadow_vp_group(
                    device,
                    &self.bgl_shadow_vp,
                    buffer,
                    0,
                    &self.shadow_mesh_ids,
                    &self.shadow_cull_buffer,
                    &self.material_tex_view,
                    &self.material_sampler,
                    &self.shadow_time_buffer,
                    &self.blue_noise_view,
                    self.shadow_cull_binding_words,
                    i,
                    &self.gpu_texture_descriptors,
                )
            })
            .collect();
        self.rebuild_shadow_sg_vp_groups(device);
    }

    /// Пересборка теневых SG-групп 0 (per-графный срез альфы): биндят
    /// shadow_mesh_ids/Point_face_ids/shadow_cull — зовётся из обоих
    /// ensure_*_capacity ниже. Вектор каскад-мажорный, как при создании.
    fn rebuild_shadow_sg_vp_groups(&mut self, device: &Device) {
        let mut groups: Vec<BindGroup> = self
            .shadow_vp_buffers
            .iter()
            .enumerate()
            .map(|(i, buffer)| {
                Self::build_shadow_sg_vp_group(
                    device,
                    &self.bgl_shadow_sg_vp,
                    buffer,
                    0,
                    &self.shadow_mesh_ids,
                    &self.shadow_cull_buffer,
                    &self.material_tex_view,
                    &self.material_sampler,
                    &self.shadow_time_buffer,
                    &self.frame_buffer,
                    &self.lights_buffer,
                    &self.material_data_tex_view,
                    &self.material_sampler_clamp,
                    &self.post_params_buffer,
                    &self.blue_noise_view,
                    i,
                    &self.gpu_texture_descriptors,
                )
            })
            .collect();
        groups.extend((0..POINT_FACE_TOTAL).map(|i| {
            Self::build_shadow_sg_vp_group(
                device,
                &self.bgl_shadow_sg_vp,
                &self.point_face_vp_buffer,
                (i as u64) * UNIFORM_SLOT_BYTES,
                &self.point_face_ids,
                &self.shadow_cull_buffer,
                &self.material_tex_view,
                &self.material_sampler,
                &self.shadow_time_buffer,
                &self.frame_buffer,
                &self.lights_buffer,
                &self.material_data_tex_view,
                &self.material_sampler_clamp,
                &self.post_params_buffer,
                &self.blue_noise_view,
                crate::draw_list::SHADOW_CASCADES as usize + i,
                &self.gpu_texture_descriptors,
            )
        }));
        self.shadow_sg_vp_groups = groups;
    }

    /// Grow the shadow argument/compacted-list arena as the caster population
    /// grows. Per-slot population is bounded by the current frame's eligible
    /// casters, not a hardcoded 128-instance window.
    pub fn ensure_shadow_cull_capacity(
        &mut self,
        device: &Device,
        mesh_count: u64,
        slot_count: u64,
        list_words: u64,
        max_binding_words: u64,
    ) {
        if mesh_count <= self.shadow_cull_capacity
            && slot_count <= self.shadow_cull_slot_capacity
            && list_words <= self.shadow_cull_list_capacity
            && max_binding_words <= self.shadow_cull_binding_words
        {
            return;
        }
        let mesh_capacity = self.shadow_cull_capacity.max((mesh_count + 7) & !7);
        let slot_capacity = self
            .shadow_cull_slot_capacity
            .max((slot_count + 127) & !127);
        let list_capacity = self
            .shadow_cull_list_capacity
            .max(list_words.next_power_of_two());
        let binding_words = self
            .shadow_cull_binding_words
            .max(max_binding_words.next_power_of_two());
        let bytes =
            shadow_cull_buffer_size(mesh_capacity, slot_capacity, list_capacity, binding_words);
        let limits = device.limits();
        assert!(
            bytes <= limits.max_buffer_size
                && bytes <= u64::from(limits.max_storage_buffer_binding_size)
                && bytes <= u64::from(u32::MAX),
            "shadow caster buffer requires {bytes} bytes, beyond GPU storage/dynamic-offset limits"
        );
        assert!(
            binding_words * 4 <= u64::from(limits.max_storage_buffer_binding_size),
            "shadow caster slot binding requires {} bytes, beyond the GPU limit",
            binding_words * 4
        );
        log::info!(
            "shadow caster pool: meshes {} -> {}, slots {} -> {}, list words/volume {} -> {}, binding {} -> {}",
            self.shadow_cull_capacity, mesh_capacity,
            self.shadow_cull_slot_capacity, slot_capacity,
            self.shadow_cull_list_capacity, list_capacity,
            self.shadow_cull_binding_words, binding_words,
        );
        let mesh_grew = mesh_capacity > self.shadow_cull_capacity;
        self.shadow_cull_capacity = mesh_capacity;
        self.shadow_cull_slot_capacity = slot_capacity;
        self.shadow_cull_list_capacity = list_capacity;
        self.shadow_cull_binding_words = binding_words;
        self.shadow_cull_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("shadow cull buffer"),
            size: bytes,
            usage: BufferUsages::STORAGE | BufferUsages::INDIRECT | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.shadow_cull_group = Self::build_shadow_cull_group(
            device,
            &self.bgl_shadow_cull,
            &self.instances_buffer,
            &self.shadow_cull_buffer,
            &self.shadow_volume_vps,
        );
        self.shadow_vp_groups = self
            .shadow_vp_buffers
            .iter()
            .enumerate()
            .map(|(i, buffer)| {
                Self::build_shadow_vp_group(
                    device,
                    &self.bgl_shadow_vp,
                    buffer,
                    0,
                    &self.shadow_mesh_ids,
                    &self.shadow_cull_buffer,
                    &self.material_tex_view,
                    &self.material_sampler,
                    &self.shadow_time_buffer,
                    &self.blue_noise_view,
                    self.shadow_cull_binding_words,
                    i,
                    &self.gpu_texture_descriptors,
                )
            })
            .collect();
        // Mesh IDs are uniform slots, independent of list capacity: only
        // grow this buffer when the mesh library itself grows.
        if mesh_grew {
            self.point_face_ids = uniform_buffer(
                device,
                "point face ids",
                POINT_FACE_TOTAL as u64 * mesh_capacity * UNIFORM_SLOT_BYTES,
            );
        }
        self.point_face_vp_groups = (0..POINT_FACE_TOTAL)
            .map(|i| {
                Self::build_shadow_vp_group(
                    device,
                    &self.bgl_shadow_vp,
                    &self.point_face_vp_buffer,
                    (i as u64) * UNIFORM_SLOT_BYTES,
                    &self.point_face_ids,
                    &self.shadow_cull_buffer,
                    &self.material_tex_view,
                    &self.material_sampler,
                    &self.shadow_time_buffer,
                    &self.blue_noise_view,
                    self.shadow_cull_binding_words,
                    i,
                    &self.gpu_texture_descriptors,
                )
            })
            .collect();
        self.rebuild_shadow_sg_vp_groups(device);
    }

    /// Число мешей текущего кадра — базы раскладки cull-буфера (вызывается
    /// загрузкой сцены до пассов; шейдер берёт то же значение из заголовка).
    pub fn set_frame_mesh_count(&mut self, mesh_count: usize) {
        self.frame_mesh_count = mesh_count as u64;
    }

    /// Rebake UI bind group after render-target resizing.
    pub(crate) fn rebuild_ui_group(&mut self, device: &Device) {
        self.ui_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui group with scene"),
            layout: &self.bgl_ui,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.ui_atlas_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.ui_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&self.rt.sharpened),
                },
            ],
        });
    }

    pub fn ensure_size(&mut self, device: &Device, internal: (u32, u32), full: (u32, u32)) -> bool {
        self.ensure_size_with_gi(device, internal, full, self.rt.gi_divisor)
    }

    pub(crate) fn ensure_size_with_gi(
        &mut self,
        device: &Device,
        internal: (u32, u32),
        full: (u32, u32),
        gi_divisor: u32,
    ) -> bool {
        if self.rt.size != internal || self.rt.full_size != full || self.rt.gi_divisor != gi_divisor
        {
            let had_directional_sh = self.rt.directional_sh().is_some();
            self.rt = RenderTargets::new_with_gi(
                device,
                self.target_format,
                internal,
                full,
                self.normals_mode,
                gi_divisor,
            );
            // Keep the opt-in allocation across resize, but never carry stale SH history.
            if had_directional_sh {
                if let Err(error) = self.rt.ensure_directional_sh(device) {
                    log::warn!("Directional SH resize: {error}");
                }
            }
            self.sss_diffusion.rebuild_targets(device, &self.rt);
            self.contact_shadows.rebuild_targets(
                device,
                &self.rt,
                &self.blue_noise_view,
                &self.gi_proxy_buffer,
            );
            // Поколения: overlay_view может пересоздать таргеты до encode —
            // рендерер обязан увидеть смену и сбросить историю/shared-init.
            self.rt_size_generation = self.rt_size_generation.wrapping_add(1);
            self.rt_shared_generation = self.rt_shared_generation.wrapping_add(1);
            // Свежий ui_overlay пуст — one-shot clear по флагу не нужен.
            self.ui_overlay_content = false;
            self.rebuild_ui_group(device);
            self.rebuild_post_groups(device);
            // Пирамида глубины пересоздана — кулл-группа биндит её вью.
            self.cull_group = Self::build_cull_group(
                device,
                &self.bgl_cull_compute,
                &self.instances_buffer,
                &self.cull_buffer,
                &self.occl_params_buffer,
                &self.rt.occlusion_hiz.view,
                &self.occl_counters,
                &self.occl_stats_buffer,
                &self.occl_flags,
            );
            // Маска выделения переехала с rt — группа сэмплит новый вид.
            self.outline_mask_group = device.create_bind_group(&BindGroupDescriptor {
                label: Some("outline mask"),
                layout: &self.bgl_outline_edge,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.rt.selection_mask),
                }],
            });
            // Froxels — от полного размера (развязаны от render scale,
            // как GI/SAO-таргеты).
            let (va, view_a, vb, view_b, grid) = fog_volume_pair(device, full);
            self.fog_volume_a = va;
            self.fog_volume_view_a = view_a;
            self.fog_volume_b = vb;
            self.fog_volume_view_b = view_b;
            self.fog_grid = grid;
            // Список SSR-промахов: вместимость = пиксели внутреннего кадра
            // (компакция — ≤ 1 записи на пиксель; кап под окно, иначе хвост
            // промахов переполнял список и оставался без BVH-фолбэка).
            // Перед rebuild_rt_groups: группа биндит буфер целиком.
            self.ssr_miss_buffer = device.create_buffer(&BufferDescriptor {
                label: Some("ssr miss list"),
                size: ssr_miss_list_size(internal),
                usage: BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            // Накопители PT следуют размеру внутреннего кадра (сброс при
            // ресайзе допустим: счётчики обнулятся вместе с буферами).
            for (label, slot) in [
                ("pt accumulation a", &mut self.pt_accum_a),
                ("pt accumulation b", &mut self.pt_accum_b),
                ("pt second moment a", &mut self.pt_sq_a),
                ("pt second moment b", &mut self.pt_sq_b),
                ("pt sample", &mut self.pt_sample),
                ("pt filter a", &mut self.pt_filter_a),
                ("pt filter b", &mut self.pt_filter_b),
            ] {
                *slot = device.create_buffer(&BufferDescriptor {
                    label: Some(label),
                    size: pt_accum_size(internal),
                    usage: BufferUsages::STORAGE,
                    mapped_at_creation: false,
                });
            }
            self.rebuild_rt_groups(device);
            true
        } else {
            false
        }
    }

    /// Planar reflections (Э2 плана снятия ограничений): смена размера
    /// таргета зеркала (доля кадра / ресайз) пересоздаёт цвет и глубину
    /// и пересобирает ВСЕ группы, биндящие его вью: обе geometry_sg
    /// (боевую и «зеркально-безопасную»), стекольные пары, rt-группы
    /// (композит, debug-вью 50). Пайплайны не трогаем — размер в них не
    /// зашит. Вызывается из render() рядом с ensure_size.
    pub fn ensure_planar_size(&mut self, device: &Device, size: (u32, u32)) -> bool {
        if self.planar_size == size {
            return false;
        }
        log::info!(
            "planar reflection: {:?} → {:?} (доля кадра/ресайз)",
            self.planar_size,
            size
        );
        // Таргет — мип-цепочка (Э5): базовое вью вся цепочка (сэмплинг с
        // LOD по шероховатости), [0] — single-mip attachment пасса. Формат
        // как у экранных цепочек (общий mip_blit; дефолт Rgba16Float).
        let (planar_reflect_tex, planar_reflect_view, planar_reflect_mips) =
            super::render_targets::rt_texture_mips(
                device,
                "planar reflection",
                gbuffer_spec::light_buffer_format(),
                size,
                TextureUsages::COPY_SRC,
            );
        self.planar_reflect_view = planar_reflect_view;
        self.planar_reflect_tex = planar_reflect_tex;
        self.planar_reflect_mips = planar_reflect_mips;
        // Группы даунсэмпла цепочки — с ней же.
        self.planar_reflect_mip_groups = Self::build_planar_mip_groups(
            device,
            &self.bgl_blit,
            &self.linear_sampler,
            &self.rt.overlay,
            &self.rt.ui_overlay,
            &self.planar_reflect_mips,
        );
        let planar_depth_tex = device.create_texture(&TextureDescriptor {
            label: Some("planar reflection depth"),
            size: Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: gbuffer_spec::DEPTH_FORMAT,
            // TEXTURE_BINDING — пробы стекла в зеркале (Э6).
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        self.planar_reflect_depth = planar_depth_tex.create_view(&TextureViewDescriptor::default());
        // Копия зеркального кадра и стекольные группы (Э6) — с таргетом.
        let planar_scene_tex = device.create_texture(&TextureDescriptor {
            label: Some("planar scene copy"),
            size: Extent3d {
                width: size.0.max(1),
                height: size.1.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: gbuffer_spec::light_buffer_format(),
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        self.planar_scene_view = planar_scene_tex.create_view(&TextureViewDescriptor::default());
        self.planar_scene_tex = planar_scene_tex;
        self.planar_copy_group = Self::build_planar_copy_group(
            device,
            &self.bgl_blit,
            &self.planar_reflect_mips[0],
            &self.linear_sampler,
            &self.rt.overlay,
            &self.rt.ui_overlay,
        );
        self.planar_glass_group = Self::build_planar_glass_group(
            device,
            &self.bgl_glass,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.planar_scene_view,
            &self.planar_reflect_depth,
            &self.linear_sampler,
            &self.planar_zero_params_buffer,
            &self.planar_white_view,
        );
        self.planar_size = size;
        // Группы с биндингом вью таргета (аргументы — как в ensure_cull_capacity).
        self.rebuild_geometry_sg_group(device);
        self.groups.glass = Self::build_glass_group(
            device,
            &self.bgl_glass,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.rt,
            &self.linear_sampler,
            &self.planar_params_buffer,
            &self.planar_reflect_view,
        );
        self.glass_sg_group = Self::build_glass_sg_group(
            device,
            &self.bgl_glass_sg,
            &self.gi_proxy_buffer,
            &self.sg_preset_samplers,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.rt,
            &self.linear_sampler,
            &self.graph_params_buffer,
            &self.planar_params_buffer,
            &self.planar_reflect_view,
        );
        self.rebuild_rt_groups(device);
        true
    }

    /// Пересборка всех rt-групп (вынесено из ensure_size): та же операция
    /// нужна при смене размера теневого атласа (ensure_shadow_atlas).
    fn rebuild_rt_groups(&mut self, device: &Device) {
        self.groups = Self::build_rt_groups(
            device,
            &self.rt,
            &self.graph_params_buffer,
            &self.shadow_atlas_view,
            &self.point_shadow_atlas_view,
            &self.fog_volume_view_a,
            &self.fog_volume_view_b,
            &self.gi_proxy_buffer,
            &self.probe_meta_buffer,
            &self.probe_sh_buffer,
            &self.ssr_miss_buffer,
            &self.pt_accum_a,
            &self.pt_accum_b,
            &self.pt_sq_a,
            &self.pt_sq_b,
            &self.pt_sample,
            &self.pt_filter_a,
            &self.pt_filter_b,
            &self.pt_filter_params,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.particle_buffer,
            &self.particle_params_buffer,
            &self.exposure_buffer,
            &self.fog_volumes_buffer,
            &self.fog_params_buffer,
            &self.decal_storage,
            self.sky_env_binding(),
            &self.env_spec_view,
            &self.brdf_lut_view,
            &self.blue_noise_view,
            &self.gi_stbn_view,
            &self.fog_noise_view,
            &self.fog_heightmap_view,
            &self.planar_reflect_view,
            &self.planar_params_buffer,
            &self.ssr_acc_params,
            &self.probe_cube_view,
            &self.probe_params_buffer,
            RtLayouts {
                light: &self.bgl_light,
                fwd_light: &self.bgl_forward_light,
                sky: &self.bgl_sky,
                composite: &self.bgl_composite,
                blit: &self.bgl_blit,
                gtao_main: &self.bgl_gtao_main,
                gtao_denoise: &self.bgl_gtao_denoise,
                sao: &self.bgl_sao,
                sao_blur: &self.bgl_sao_blur,
                sg_compute: &self.bgl_sg_compute,
                taa: &self.bgl_taa,
                fog_scatter: &self.bgl_fog_scatter,
                fog_apply: &self.bgl_fog_apply,
                ssr: &self.bgl_ssr,
                ssr_acc: &self.bgl_ssr_acc,
                gi_trace: &self.bgl_gi_trace,
                gi_apply: &self.bgl_gi_apply,
                sg_screen_indirect: &self.bgl_sg_screen_indirect,
                cas: &self.bgl_cas,
                easu: &self.bgl_easu,
                rcas: &self.bgl_rcas,
                march: &self.bgl_shadow_march,
                shadow_taa: &self.bgl_shadow_taa,
                shadow_blur: &self.bgl_shadow_blur,
                ssr_fallback: &self.bgl_ssr_fallback,
                pt: &self.bgl_pt,
                pt_filter: &self.bgl_pt_filter,
                pt_post: &self.bgl_pt_post,
                indirect_apply: &self.bgl_indirect_apply,
                glass: &self.bgl_glass,
                particles: &self.bgl_particles,
                fade: &self.bgl_fade,
                bloom: &self.bgl_bloom,
                exposure: &self.bgl_exposure,
                dof: &self.bgl_dof,
                flares: &self.bgl_flares,
                depth_pyramid_seed: &self.bgl_depth_pyramid_seed,
                depth_pyramid_down: &self.bgl_depth_pyramid_down,
                decal: &self.bgl_decal,
            },
            (
                &self.linear_sampler,
                &self.comparison_sampler,
                &self.material_sampler_clamp,
            ),
        );
    }

    /// Смена размера атласа теней солнца (настройка узла «Мир»): пересоздаёт
    /// текстуру/вью и пересобирает все группы, биндящие shadow_atlas_view
    /// (rt-группы: light/march/shadow_taa; geometry_sg — отдельно). Историю
    /// теневого TAA гасит ключ в renderer_service. Возвращает true при
    /// пересоздании.
    pub fn ensure_shadow_atlas(&mut self, device: &Device, atlas_size: u32) -> bool {
        if self.shadow_atlas.width() == atlas_size {
            return false;
        }
        log::info!(
            "теневой атлас: {} → {} px (настройка сцены)",
            self.shadow_atlas.width(),
            atlas_size
        );
        let (tex, view) = rt_texture(
            device,
            "shadow atlas",
            gbuffer_spec::DEPTH_FORMAT,
            (atlas_size, atlas_size),
            TextureUsages::COPY_SRC,
        );
        self.shadow_atlas = tex;
        self.shadow_atlas_view = view;
        self.rebuild_rt_groups(device);
        // geometry_sg_group биндит атлас (b6/b7) — та же пересборка, что при
        // росте буферов кастомных параметров.
        self.rebuild_geometry_sg_group(device);
        true
    }

    /// Смена режима кодирования нормалей GBuffer1 (настройка редактора):
    /// пересоздаёт gbuffer1 (текстура/вью/readback-миниатюра/копия декали),
    /// gbuffer-семейство пайплайнов (gbuffer/fill/debug_override/decal —
    /// таргет-форматы зашиты при создании) и гасит SG-кеши (surface-варианты
    /// соберутся с новыми таргетами лениво). Шейдеры не перекомпилируются —
    /// кодировка выбирается рантайм-ветвлением по frame.normals.x.
    /// Возвращает true при пересоздании.
    pub fn ensure_gbuffer_normals_mode(
        &mut self,
        device: &Device,
        mode: gbuffer_spec::NormalsMode,
    ) -> bool {
        if self.normals_mode == mode {
            return false;
        }
        log::info!(
            "режим нормалей gbuffer: {:?} → {:?} (настройка редактора)",
            self.normals_mode,
            mode
        );
        self.normals_mode = mode;
        // gbuffer1 пересоздан — shared-набор native async compute требует
        // повторной инициализации (и пирамида глубины будет занулена init'ом).
        self.rt_shared_generation = self.rt_shared_generation.wrapping_add(1);
        let formats = gbuffer_spec::gbuffer_formats(mode);
        let internal = self.rt.size;
        // gbuffer1: текстура + вью + readback-миниатюра. Sharing обязан
        // совпасть с RenderTargets::new — иначе async compute-очередь не
        // сможет читать пересозданный таргет.
        let (tex, view) = rt_texture_with_sharing(
            device,
            "gbuffer1",
            formats[1],
            internal,
            TextureUsages::COPY_SRC,
            graphon_gfx::device_has_async_compute(device),
        );
        self.rt.gbuffer1_tex = tex.clone();
        self.rt.gbuffer1 = view;
        self.sss_diffusion.rebuild_targets(device, &self.rt);
        self.contact_shadows.rebuild_targets(
            device,
            &self.rt,
            &self.blue_noise_view,
            &self.gi_proxy_buffer,
        );
        if let Some(e) = self.rt.readback.iter_mut().find(|e| e.0 == "gbuffer1") {
            e.1 = tex;
            e.2 = formats[1];
        }
        // Копия декали (источник copy_texture_to_texture — форматы совпадают).
        let dtex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("decal copy gbuffer1"),
            size: wgpu::Extent3d {
                width: internal.0.max(1),
                height: internal.1.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: formats[1],
            usage: TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let dview = dtex.create_view(&wgpu::TextureViewDescriptor::default());
        self.rt.decal_copies[1] = (dtex, dview);
        // Пайплайны с таргет-форматами gbuffer1 (GeometryPipelines собирает их
        // одним блоком — берём нужные семь, остальное выбрасываем: их таргеты
        // от режима не зависят).
        let layouts = Self::create_layouts(device);
        let shaders = Self::create_shaders(device);
        let geoms = super::frame_init::GeometryPipelines::create(device, &layouts, &shaders, mode);
        self.gbuffer_pipeline = geoms.gbuffer_pipeline;
        self.gbuffer_skinned_pipeline = geoms.gbuffer_skinned_pipeline;
        self.gbuffer_fill_pipeline = geoms.gbuffer_fill_pipeline;
        self.gbuffer_fill_skinned_pipeline = geoms.gbuffer_fill_skinned_pipeline;
        self.debug_override_pipeline = geoms.debug_override_pipeline;
        self.debug_override_skinned_pipeline = geoms.debug_override_skinned_pipeline;
        self.decal_pipeline = geoms.decal_pipeline;
        self.decal_graph_pipeline = None;
        self.decal_graph_key.clear();
        // SG-кеши: варианты (включая forward-пайплайны) пересобираются лениво
        // с новыми таргет-стейтами (gbuffer_target_states(self.normals_mode)).
        self.surface_variants.clear();
        self.surface_variant_of.clear();
        self.particle_variants.clear();
        self.variant_hashes.clear();
        // Группы с rt-видами (light/ssr/taa/… биндят gbuffer1).
        self.rebuild_rt_groups(device);
        self.rebuild_geometry_sg_group(device);
        true
    }

    /// `custom` (42a): layout кастомных параметров — смещения ноды
    /// «Параметры поверхности».
    pub fn ensure_surface_variants(
        &mut self,
        device: &Device,
        frames: &[&SgFrameGraph],
        fns: &[SgFnGraph],
        custom: &crate::shader_graph::SgCustomParams,
    ) {
        let fn_source = FrameFnSource(fns);
        for fg in frames {
            if matches!(
                fg.graph.kind,
                SgKind::Particle | SgKind::MaterialPass | SgKind::Volume | SgKind::Decal
            ) {
                continue;
            }
            // Ключ варианта — (uid, стат-хэш). Рукописный код (SG16): хэш
            // текста файла — правка .wgsl сама перекомпилирует вариант.
            let (static_key, hash) = match &fg.code {
                Some(_) => (0, fg.identity_hash),
                None => {
                    let sk = crate::shader_graph::ShaderGraph::static_hash_of(&fg.statics);
                    // Хэш layout'а кастомных параметров (42a/42b) — в ХЭШ
                    // варианта (смена layout = перекомпиляция), не в ключ
                    // регистрации: инстанс ищет вариант по чистому стат-ключу.
                    (sk, fg.identity_hash ^ custom.layout_hash())
                }
            };
            let cache_key = (fg.uid, static_key);
            if self.variant_hashes.get(&cache_key) == Some(&hash) {
                continue;
            }
            let variant = match &fg.code {
                Some(code) => self.compile_raw_variant(device, fg.uid, fg.graph.kind, code),
                None => self.compile_surface_variant(
                    device,
                    fg.uid,
                    &fg.graph,
                    &fg.statics,
                    &fn_source,
                    custom,
                ),
            };
            match self.surface_variant_of.get(&cache_key).copied() {
                Some(i) => self.surface_variants[i] = variant,
                None => {
                    let index = self.surface_variants.len();
                    self.surface_variants.push(variant);
                    self.surface_variant_of.insert(cache_key, index);
                }
            }
            self.variant_hashes.insert(cache_key, hash);
        }
    }

    /// Particle host использует тот же identity/static-hash кэш, но отдельный
    /// список pipelines: mesh Surface-пайплайны здесь не создаются.
    pub fn ensure_particle_variants(
        &mut self,
        device: &Device,
        frames: &[&SgFrameGraph],
        fns: &[SgFnGraph],
        custom: &crate::shader_graph::SgCustomParams,
    ) {
        let fn_source = FrameFnSource(fns);
        for fg in frames.iter().filter(|g| g.graph.kind == SgKind::Particle) {
            let static_key = crate::shader_graph::ShaderGraph::static_hash_of(&fg.statics);
            let hash = fg.identity_hash ^ custom.layout_hash();
            let cache_key = (fg.uid, static_key);
            if self.variant_hashes.get(&cache_key) == Some(&hash) {
                continue;
            }
            let variant = self.compile_particle_variant(
                device,
                fg.uid,
                &fg.graph,
                &fg.statics,
                &fn_source,
                custom,
            );
            match self
                .particle_variants
                .iter()
                .position(|v| v.uid == fg.uid && v.static_key == static_key)
            {
                Some(i) => self.particle_variants[i] = variant,
                None => self.particle_variants.push(variant),
            }
            self.variant_hashes.insert(cache_key, hash);
        }
    }

    /// Ленивая сборка forward-пайплайнов surface-вариантов (Э5 v2):
    /// compile_surface_variant forward не собирает, здесь — по списку
    /// forward-бакетов кадра: граф без forward-инстансов не платит за
    /// 4 пайплайна на вариант (заметное время загрузки сцены с десятками
    /// SG-графов). Попытка — одна за жизнь варианта (forward_attempted):
    /// битый граф не пересобирается каждый кадр; правка графа пересоздаёт
    /// вариант — сборка повторится. Ошибка сборки — forward остаётся None,
    /// дро падает на дефолтные forward-пайплайны кадра (объект виден).
    /// Вызывать после построения CPU-списков бакетов (forward_graph_draws) —
    /// они источник истины «вариант реально рисуется forward».
    pub fn ensure_forward_pipes(
        &mut self,
        device: &Device,
        frames: &[&crate::snapshot::SgFrameGraph],
        fns: &[crate::snapshot::SgFnGraph],
        custom: &crate::shader_graph::SgCustomParams,
    ) {
        let pending = Self::forward_pending_vis(&self.forward_graph_draws, &self.surface_variants);
        if pending.is_empty() {
            return;
        }
        let fn_source = FrameFnSource(fns);
        // Тот же ключ варианта, что в ensure_surface_variants: raw (SG16) —
        // стат-ключ 0 (forward-пути у raw нет, дальше отсекаются).
        let frame_of: std::collections::HashMap<(u64, u64), &crate::snapshot::SgFrameGraph> =
            frames
                .iter()
                .map(|fg| {
                    let sk = if fg.code.is_some() {
                        0
                    } else {
                        crate::shader_graph::ShaderGraph::static_hash_of(&fg.statics)
                    };
                    ((fg.uid, sk), *fg)
                })
                .collect();
        for vi in pending {
            let (uid, static_key) = {
                let v = &self.surface_variants[vi];
                (v.uid, v.static_key)
            };
            let Some(fg) = frame_of.get(&(uid, static_key)).copied() else {
                continue;
            };
            // Raw-вариант (SG16) forward-пути не имеет — дефолтные пайплайны.
            if fg.code.is_some() {
                continue;
            }
            let label = format!("sg {uid}@{static_key:x}");
            let pipes = if fg.graph.kind == SgKind::Free {
                self.compile_forward_free_sg(device, &fg.graph, &fn_source, &label)
            } else {
                self.compile_forward_sg(
                    device,
                    &fg.graph,
                    &fg.statics,
                    &fn_source,
                    custom,
                    fg.graph.render_state,
                    &label,
                )
            };
            self.surface_variants[vi].forward = pipes;
            self.surface_variants[vi].forward_attempted = true;
        }
    }

    /// Варианты, ожидающие ленивой сборки forward-пайплайнов: встречаются
    /// в forward-бакетах кадра, без ошибки варианта, сборка ещё не
    /// предпринималась. Чистый скан — покрыт юнит-тестом
    /// (`forward_pending_vis_scan` в tests.rs).
    pub(crate) fn forward_pending_vis(
        draws: &[GraphDraw],
        variants: &[SurfaceVariant],
    ) -> Vec<usize> {
        let mut pending: Vec<usize> = Vec::new();
        for gd in draws {
            let vi = gd.variant;
            if vi == DEFAULT_PIPELINE_VARIANT || pending.contains(&vi) {
                continue;
            }
            let Some(v) = variants.get(vi) else {
                continue;
            };
            if v.error.is_none() && !v.forward_attempted {
                pending.push(vi);
            }
        }
        pending
    }

    /// Ленивая сборка planar-зеркальных lit-пайплайнов surface-вариантов
    /// (доработка отражений, Этап 8): копии forward-lit (те же модули
    /// fs_forward), но cull перевернут, таргет — Rgba16Float зеркала 960×540,
    /// глубина с записью (в зеркале нет fill-заливки). Сканирует ОБА списка
    /// бакетов зеркала (graph_draws — SG deferred-секции, раньше
    /// пропускались; forward_graph_draws — непрозрачный forward-путь):
    /// чисто deferred-граф forward-пайплайнов не имел — в зеркале он тоже
    /// рисуется своим fs_forward. Внешний гейт — snapshot.planar.enabled:
    /// выключенный planar не платит ни за что. Попытка — одна за жизнь
    /// варианта (planar_attempted), как у forward.
    pub fn ensure_planar_pipes(
        &mut self,
        device: &Device,
        frames: &[&crate::snapshot::SgFrameGraph],
        fns: &[crate::snapshot::SgFnGraph],
        custom: &crate::shader_graph::SgCustomParams,
        enabled: bool,
    ) {
        if !enabled {
            return;
        }
        let pending = Self::planar_pending_vis(
            &self.graph_draws,
            &self.forward_graph_draws,
            &self.surface_variants,
        );
        if pending.is_empty() {
            return;
        }
        let fn_source = FrameFnSource(fns);
        // Тот же ключ варианта, что в ensure_forward_pipes.
        let frame_of: std::collections::HashMap<(u64, u64), &crate::snapshot::SgFrameGraph> =
            frames
                .iter()
                .map(|fg| {
                    let sk = if fg.code.is_some() {
                        0
                    } else {
                        crate::shader_graph::ShaderGraph::static_hash_of(&fg.statics)
                    };
                    ((fg.uid, sk), *fg)
                })
                .collect();
        for vi in pending {
            let (uid, static_key) = {
                let v = &self.surface_variants[vi];
                (v.uid, v.static_key)
            };
            let Some(fg) = frame_of.get(&(uid, static_key)).copied() else {
                continue;
            };
            // Raw-вариант (SG16) зеркальной компиляции не имеет — дро в
            // зеркале падает на дефолтный planar-вариант кадра.
            if fg.code.is_some() {
                self.surface_variants[vi].planar_attempted = true;
                continue;
            }
            let label = format!("sg {uid}@{static_key:x} planar");
            let pipes = if fg.graph.kind == SgKind::Free {
                self.compile_planar_free_sg(device, &fg.graph, &fn_source, &label)
            } else {
                self.compile_planar_sg(
                    device,
                    &fg.graph,
                    &fg.statics,
                    &fn_source,
                    custom,
                    fg.graph.render_state,
                    &label,
                )
            };
            self.surface_variants[vi].planar = pipes;
            self.surface_variants[vi].planar_attempted = true;
        }
    }

    /// Варианты, ожидающие ленивой сборки planar-пайплайнов: встречаются в
    /// бакетах зеркала (graph_draws ∪ forward_graph_draws), без ошибки,
    /// сборка ещё не предпринималась. Покрыт юнит-тестом planar_pending_vis_scan.
    pub(crate) fn planar_pending_vis(
        draws_a: &[GraphDraw],
        draws_b: &[GraphDraw],
        variants: &[SurfaceVariant],
    ) -> Vec<usize> {
        let mut pending: Vec<usize> = Vec::new();
        for gd in draws_a.iter().chain(draws_b.iter()) {
            let vi = gd.variant;
            if vi == DEFAULT_PIPELINE_VARIANT || pending.contains(&vi) {
                continue;
            }
            let Some(v) = variants.get(vi) else {
                continue;
            };
            if v.error.is_none() && !v.planar_attempted {
                pending.push(vi);
            }
        }
        pending
    }

    /// Универсальный пасс (SG21c): собрать/обновить рантайм свободного
    /// light-графа. Любая несостыковка (кодоген, реестр, покрытие группы 0,
    /// компиляция) откатывает на встроенный deferred light с ошибкой в
    /// логе — тихо подменять биндинги нельзя.
    pub fn ensure_free_light(
        &mut self,
        device: &Device,
        queue: &Queue,
        free: Option<&crate::snapshot::FreeGraphSnapshot>,
        library: &crate::textures::TextureLibrary,
        data_library: &crate::textures::TextureLibrary,
    ) {
        let Some(free) = free else {
            self.sg_free_light = None;
            return;
        };
        // П.3d: MRT-граф (несколько пинов FreeOutput) — пасс рендерит одну
        // цель (LightBuffer с аддитивным блендингом); мульти-выход не
        // выражается — честный откат на встроенный light.
        let outs = crate::sg_runtime::free_output_count(&free.graph);
        if outs > 1 {
            log::error!(
                "free light: MRT-граф ({outs} выходов @location) — пасс пишет одну цель (LightBuffer)"
            );
            self.sg_free_light = None;
            return;
        }
        // Шейдер пасса — кодоген графа (+ тела его функций).
        let src = match free_source(&free.graph, &free.fns) {
            Ok(src) => src,
            Err(reason) => {
                log::error!("free light: кодоген не сошёлся: {reason}");
                self.sg_free_light = None;
                return;
            }
        };
        let hash = crate::hash::fnv1a(src.as_bytes());
        // Recreate texture BindGroups only when the graph assignment,
        // relevant library generation or physical pool view changes.
        // Unchanged frames reuse their existing groups and texture views.
        let values_hash = self.free_bindings_hash(&free.graph, library, data_library);
        if self.sg_free_light_size == self.rt.size
            && self
                .sg_free_light
                .as_ref()
                .is_some_and(|p| p.hash == hash && p.values_hash == values_hash)
        {
            return;
        }
        // Реестр: каждый ресурс — на слот движка.
        let resolved = match crate::sg_runtime::resolve_resources(&free.graph.resources) {
            Ok(r) => r,
            Err(reason) => {
                log::error!("free light: {reason}");
                self.sg_free_light = None;
                return;
            }
        };
        // fullscreen_draw биндит ровно группу 0 (frame) и группу 1.
        let max_group = free
            .graph
            .resources
            .iter()
            .map(|r| r.group)
            .max()
            .unwrap_or(0);
        if max_group > 1 {
            log::error!("free light: группы до {max_group} — фуллскрин-хелпер биндит 0 и 1");
            self.sg_free_light = None;
            return;
        }
        // chain_out — цель compute-записи (SG21d), фрагменту не биндится.
        if resolved
            .iter()
            .any(|r| r.source == crate::sg_runtime::SgResourceSource::SgChainOut)
        {
            log::error!("free light: chain_out — ресурс compute-графа, не фрагментного");
            self.sg_free_light = None;
            return;
        }
        // Пользовательская storage-запись (1b) — только compute: фрагментному
        // пассу цель записи не подставляется.
        if resolved
            .iter()
            .any(|r| r.source == crate::sg_runtime::SgResourceSource::UserStorageTexture)
        {
            log::error!("free light: пользовательская storage-цель записи — только compute-графам");
            self.sg_free_light = None;
            return;
        }
        // Группа 0 таблицы обязана покрываться слотами bgl_frame (паритет
        // SG21a): бинд-группа 0 — движковая frame_group.
        for r in resolved.iter().filter(|r| r.resource.group == 0) {
            let covered = bgl_specs::bgl_frame_entries()
                .iter()
                .find(|e| e.binding == r.resource.binding)
                .is_some_and(|e| Self::frame_slot_accepts(e, r.resource.class));
            if !covered {
                log::error!(
                    "free light: группа 0 @{} ({:?}) не покрывается bgl_frame",
                    r.resource.binding,
                    r.resource.name
                );
                self.sg_free_light = None;
                return;
            }
        }
        // Граф-собственные буферы (SG21d): пасс владеет, наполняет values.
        let owned: Vec<(String, Buffer)> = resolved
            .iter()
            .filter(|r| r.source == crate::sg_runtime::SgResourceSource::GraphOwned)
            .map(|r| {
                (
                    r.resource.name.clone(),
                    device.create_buffer(&BufferDescriptor {
                        label: Some(&format!("sg owned {}", r.resource.name)),
                        size: r.resource.min_size.max(4),
                        usage: Self::owned_buffer_usage(r.resource.class),
                        mapped_at_creation: false,
                    }),
                )
            })
            .collect();
        // Группа 1 — лейаут из таблицы (SG21a); пустой граф frame-класса
        // получает пустой лейаут (fullscreen_draw всегда биндит слот 1).
        let higher: Vec<crate::shader_graph::SgResource> = free
            .graph
            .resources
            .iter()
            .filter(|r| r.group == 1)
            .cloned()
            .collect();
        // Binding changes (hot reload, pool resize, graph parameters) must
        // NOT recreate a shader module or pipeline if WGSL is unchanged.
        // Reuse the exact original BGL identity: a newly constructed but
        // structurally identical BGL is not interchangeable in wgpu.
        let cached = self.sg_free_light.as_ref().filter(|old| old.hash == hash);
        let cached_layout = cached.map(|old| old.group1_layout.clone());
        let cached_pipeline = cached.map(|old| old.pipeline.clone());
        let group1_layout = if let Some(layout) = cached_layout {
            layout
        } else {
            let mut bgl_cache = crate::sg_runtime::SgBglCache::new();
            let bgls = bgl_cache.bgl_map(device, &higher, wgpu::ShaderStages::FRAGMENT);
            bgls.get(&1).cloned().unwrap_or_else(|| {
                device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                    label: Some("sg free light (пустая группа 1)"),
                    entries: &[],
                })
            })
        };
        let pipeline = if let Some(pipeline) = cached_pipeline {
            pipeline
        } else {
            let slots = [Some(&self.bgl_frame), Some(&group1_layout)];
            let module = device.create_shader_module(ShaderModuleDescriptor {
                label: Some("sg free light"),
                source: ShaderSource::Wgsl(std::borrow::Cow::Owned(resolve_imports(&src))),
            });
            let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("deferred light (sg free)"),
                layout: Some(&pipeline_layout(device, &slots)),
                vertex: fullscreen_vertex_state(&module),
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(&free.graph.entry),
                    targets: &[Some(ColorTargetState {
                        format: gbuffer_spec::light_buffer_format(),
                        blend: Some(Self::light_blend()),
                        write_mask: ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
            if let Some(e) = captured_validation_error(device, guard) {
                log::error!("free light: пайплайн не собрался: {e}");
                self.sg_free_light = None;
                return;
            }
            pipeline
        };
        // Пользовательские текстуры (SG24e/П.3a): полная карта по именам
        // ресурсов (загрузка назначения по требованию, заглушки — внутри).
        let user_views = self.sg_user_views(device, queue, &resolved, library, data_library);
        // Бинд-группы 1 по паритету (shadow_vis — история shadow TAA).
        let groups = std::array::from_fn(|i| {
            let hist = if i == 0 {
                &self.rt.shadow_hist_a
            } else {
                &self.rt.shadow_hist_b
            };
            let entries: Vec<BindGroupEntry> = resolved
                .iter()
                .filter(|r| r.resource.group == 1)
                .map(|r| {
                    let resource = match r.source {
                        crate::sg_runtime::SgResourceSource::GraphOwned => {
                            let (_, buf) = owned
                                .iter()
                                .find(|(n, _)| *n == r.resource.name)
                                .expect("собственный буфер создан выше");
                            BindingResource::Buffer(BufferBinding {
                                buffer: buf,
                                offset: 0,
                                size: BufferSize::new(r.resource.min_size.max(4)),
                            })
                        }
                        src => Self::free_bindable(
                            src,
                            &self.rt,
                            hist,
                            &self.shadow_atlas_view,
                            &self.point_shadow_atlas_view,
                            &self.linear_sampler,
                            &self.comparison_sampler,
                            &self.probe_meta_buffer,
                            &self.probe_sh_buffer,
                            &self.env_spec_view,
                            &self.brdf_lut_view,
                            &user_views,
                            &r.resource.name,
                        ),
                    };
                    BindGroupEntry {
                        binding: r.resource.binding,
                        resource,
                    }
                })
                .collect();
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(if i == 0 {
                    "sg free light group (hist a)"
                } else {
                    "sg free light group (hist b)"
                }),
                layout: &group1_layout,
                entries: &entries,
            })
        });
        log::info!(
            "free light: пайплайн собран ({} нод, {} ресурсов)",
            free.graph.nodes.len(),
            free.graph.resources.len()
        );
        // Значения собственных буферов (SG21d): смена хэша — upload.
        if self.sg_free_light.as_ref().map(|p| p.values_hash) != Some(values_hash) {
            for (name, buf) in &owned {
                let values = resolved
                    .iter()
                    .find(|r| {
                        r.source == crate::sg_runtime::SgResourceSource::GraphOwned
                            && r.resource.name == *name
                    })
                    .map(|r| r.resource.values.as_slice())
                    .unwrap_or(&[]);
                let bytes = Self::pack_owned_values(values, buf.size());
                queue.write_buffer(buf, 0, &bytes);
            }
        }
        self.sg_free_light_size = self.rt.size;
        self.sg_free_light = Some(SgFreeLightPass {
            hash,
            values_hash,
            owned: owned.into_iter().map(|(_, b)| b).collect(),
            pipeline,
            group1_layout,
            groups,
        });
    }

    /// Аддитивный блендинг накопителя света (встроенный и свободный пассы
    /// пишут LightBuffer одинаково — приёмка A/B).
    /// Свободные compute-графы (SG21d) в стеке SG15-стиля: шаг i пишет
    /// chain[i%2], последний — rt.ssao. Несошедшийся шаг убирает весь
    /// стек (откат на шаблонный/built-in GTAO) с ошибкой в логе.
    pub fn ensure_free_compute(
        &mut self,
        device: &Device,
        queue: &Queue,
        free: &[crate::snapshot::FreeGraphSnapshot],
        library: &crate::textures::TextureLibrary,
        data_library: &crate::textures::TextureLibrary,
    ) {
        // Быстрый путь: состав и код стека не менялись И размер кадра тот
        // же (бинд-группы держат виды rt-текстур и пользовательских
        // storage-целей 1б — после ресайза они указывают в мёртвые текстуры).
        if self.sg_free_compute_size == self.rt.size
            && self.sg_free_compute.len() == free.len()
            && free.iter().zip(self.sg_free_compute.iter()).all(|(f, p)| {
                free_source(&f.graph, &f.fns)
                    .map(|s| crate::hash::fnv1a(s.as_bytes()) == p.hash)
                    .unwrap_or(false)
                    && self.free_bindings_hash(&f.graph, library, data_library) == p.values_hash
            })
        {
            return;
        }
        // Keep old pipelines/layouts alive while replacing only the
        // bind groups affected by data, texture or RenderTarget revisions.
        let previous_passes = std::mem::take(&mut self.sg_free_compute);
        let last = free.len().saturating_sub(1);
        let mut out: Vec<SgFreeComputePass> = Vec::new();
        for (i, fc) in free.iter().enumerate() {
            let is_last = i == last;
            let workgroup = fc.graph.entry_workgroup;
            if workgroup == [0, 0, 0] {
                log::error!("free compute[{i}]: {:?} — не compute-entry", fc.graph.entry);
                self.sg_free_compute = Vec::new();
                return;
            }
            let src = match free_source(&fc.graph, &fc.fns) {
                Ok(src) => src,
                Err(reason) => {
                    log::error!("free compute[{i}]: кодоген не сошёлся: {reason}");
                    return;
                }
            };
            let hash = crate::hash::fnv1a(src.as_bytes());
            let values_hash = self.free_bindings_hash(&fc.graph, library, data_library);
            // Contact visibility is generated after the early free-compute chain.
            if fc.graph.resources.iter().any(|r| {
                matches!(
                    r.name.as_str(),
                    "local_contact_mask" | "sg_contact_sun" | "local_shadow_mask"
                )
            }) {
                log::error!("free compute[{i}]: contact visibility is only available to lighting");
                self.sg_free_compute = Vec::new();
                return;
            }
            let resolved = match crate::sg_runtime::resolve_resources(&fc.graph.resources) {
                Ok(r) => r,
                Err(reason) => {
                    log::error!("free compute[{i}]: {reason}");
                    return;
                }
            };
            // Группа 0 — покрытие слотами bgl_frame_compute (frame из #import
            // + собственные буферы графа там запрещены, как у фрагмента).
            for r in resolved.iter().filter(|r| r.resource.group == 0) {
                let covered = bgl_specs::bgl_frame_compute_entries()
                    .iter()
                    .find(|e| e.binding == r.resource.binding)
                    .is_some_and(|e| Self::frame_slot_accepts(e, r.resource.class));
                if !covered {
                    log::error!(
                        "free compute[{i}]: группа 0 @{} ({:?}) не покрывается bgl_frame_compute",
                        r.resource.binding,
                        r.resource.name
                    );
                    return;
                }
            }
            // Собственные буферы графа (SG21d).
            let owned: Vec<(String, Buffer)> = resolved
                .iter()
                .filter(|r| r.source == crate::sg_runtime::SgResourceSource::GraphOwned)
                .map(|r| {
                    (
                        r.resource.name.clone(),
                        device.create_buffer(&BufferDescriptor {
                            label: Some(&format!("sg owned {}", r.resource.name)),
                            size: r.resource.min_size.max(4),
                            usage: Self::owned_buffer_usage(r.resource.class),
                            mapped_at_creation: false,
                        }),
                    )
                })
                .collect();
            // Пользовательские storage-цели записи (1b): формат из decl,
            // размер — внутренний кадр (сетка dispatch по target_size).
            // Usage строго STORAGE_BINDING: rgba32float/r32uint нерендерабельны,
            // RENDER_ATTACHMENT из rt_texture здесь не нужен.
            let owned_tex: Vec<(String, Texture, TextureView)> = resolved
                .iter()
                .filter(|r| r.source == crate::sg_runtime::SgResourceSource::UserStorageTexture)
                .map(|r| {
                    let fmt = crate::sg_runtime::parse_storage_texture(&r.resource.ty)
                        .map(|(f, _)| f)
                        .unwrap_or(TextureFormat::Rgba8Unorm);
                    let tex = device.create_texture(&TextureDescriptor {
                        label: Some(&format!("sg user storage {}", r.resource.name)),
                        size: Extent3d {
                            width: self.rt.size.0.max(1),
                            height: self.rt.size.1.max(1),
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: TextureDimension::D2,
                        format: fmt,
                        usage: TextureUsages::STORAGE_BINDING,
                        view_formats: &[],
                    });
                    let view = tex.create_view(&Default::default());
                    (r.resource.name.clone(), tex, view)
                })
                .collect();
            // Группа 1: chain_out — цель записи шага (chain[p] или ssao).
            let higher: Vec<crate::shader_graph::SgResource> = fc
                .graph
                .resources
                .iter()
                .filter(|r| r.group == 1)
                .cloned()
                .collect();
            let cached = previous_passes.get(i).filter(|old| old.hash == hash);
            let cached_layout = cached.map(|old| old.group1_layout.clone());
            let cached_pipeline = cached.map(|old| old.pipeline.clone());
            let group1_layout = if let Some(layout) = cached_layout {
                layout
            } else {
                let mut bgl_cache = crate::sg_runtime::SgBglCache::new();
                let bgls = bgl_cache.bgl_map(device, &higher, wgpu::ShaderStages::COMPUTE);
                bgls.get(&1).cloned().unwrap_or_else(|| {
                    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                        label: Some("sg free compute (пустая группа 1)"),
                        entries: &[],
                    })
                })
            };
            let parity = i % 2;
            let pipeline = if let Some(pipeline) = cached_pipeline {
                pipeline
            } else {
                let module = device.create_shader_module(ShaderModuleDescriptor {
                    label: Some(&format!("sg free compute {i}")),
                    source: ShaderSource::Wgsl(std::borrow::Cow::Owned(resolve_imports(&src))),
                });
                let slots = [Some(&self.bgl_frame_compute), Some(&group1_layout)];
                let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
                let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
                    label: Some(&format!("sg free compute {i}")),
                    layout: Some(&pipeline_layout(device, &slots)),
                    module: &module,
                    entry_point: Some(&fc.graph.entry),
                    compilation_options: Default::default(),
                    cache: None,
                });
                if let Some(e) = captured_validation_error(device, guard) {
                    log::error!("free compute[{i}]: пайплайн не собрался: {e}");
                    return;
                }
                pipeline
            };
            // Пользовательские текстуры (SG24e/П.3a): карта по именам.
            let user_views = self.sg_user_views(device, queue, &resolved, library, data_library);
            let group1 = {
                let entries: Vec<BindGroupEntry> = resolved
                    .iter()
                    .filter(|r| r.resource.group == 1)
                    .map(|r| {
                        let resource = match r.source {
                            crate::sg_runtime::SgResourceSource::SgChainOut => {
                                BindingResource::TextureView(if is_last {
                                    &self.rt.ssao
                                } else {
                                    &self.rt.sg_chain[parity]
                                })
                            }
                            crate::sg_runtime::SgResourceSource::UserStorageTexture => {
                                let (_, _, view) = owned_tex
                                    .iter()
                                    .find(|(n, _, _)| *n == r.resource.name)
                                    .expect("пользовательская storage-цель создана выше");
                                BindingResource::TextureView(view)
                            }
                            crate::sg_runtime::SgResourceSource::GraphOwned => {
                                let (_, buf) = owned
                                    .iter()
                                    .find(|(n, _)| *n == r.resource.name)
                                    .expect("собственный буфер создан выше");
                                BindingResource::Buffer(BufferBinding {
                                    buffer: buf,
                                    offset: 0,
                                    size: BufferSize::new(r.resource.min_size.max(4)),
                                })
                            }
                            src => Self::free_bindable(
                                src,
                                &self.rt,
                                &self.rt.shadow_hist_a,
                                &self.shadow_atlas_view,
                                &self.point_shadow_atlas_view,
                                &self.linear_sampler,
                                &self.comparison_sampler,
                                &self.probe_meta_buffer,
                                &self.probe_sh_buffer,
                                &self.env_spec_view,
                                &self.brdf_lut_view,
                                &user_views,
                                &r.resource.name,
                            ),
                        };
                        BindGroupEntry {
                            binding: r.resource.binding,
                            resource,
                        }
                    })
                    .collect();
                device.create_bind_group(&BindGroupDescriptor {
                    label: Some(&format!("sg free compute {i} group")),
                    layout: &group1_layout,
                    entries: &entries,
                })
            };
            log::info!(
                "free compute[{i}]: пайплайн собран ({:?}, workgroup {workgroup:?})",
                fc.graph.entry
            );
            out.push(SgFreeComputePass {
                hash,
                values_hash,
                pipeline,
                group1_layout,
                workgroup,
                group1,
                owned,
                owned_tex,
            });
        }
        // Значения собственных буферов (SG21d): стек собран заново —
        // заливаем все values.
        for (i, pass) in out.iter().enumerate() {
            for r in &free[i].graph.resources {
                if r.values.is_empty() {
                    continue;
                }
                if let Some((_, buf)) = pass.owned.iter().find(|(n, _)| *n == r.name) {
                    let bytes = Self::pack_owned_values(&r.values, buf.size());
                    queue.write_buffer(buf, 0, &bytes);
                }
            }
        }
        self.sg_free_compute_size = self.rt.size;
        self.sg_free_compute = out;
    }

    /// Hash only the actual texture assets referenced by this Free Graph.
    /// Updating an unrelated TextureLibrary asset must not rebuild another
    /// graph's BindGroups. Per-asset generations catch reimports, while the
    /// existing physical pool view revision handles native pool replacement
    /// and retirement. Unchanged frames always reuse their GPU bindings.
    pub(crate) fn free_bindings_hash(
        &self,
        graph: &ShaderGraph,
        library: &crate::textures::TextureLibrary,
        data_library: &crate::textures::TextureLibrary,
    ) -> u64 {
        let values = Self::free_values_hash(graph);
        let mut bytes = Vec::with_capacity(8 + graph.resources.len() * 24);
        bytes.extend_from_slice(&values.to_le_bytes());
        let mut uses_textures = false;
        for resource in &graph.resources {
            if resource.class != crate::shader_graph::SgResourceClass::SampledTexture
                || resource.texture.is_empty()
            {
                continue;
            }
            uses_textures = true;
            for name in resource
                .texture
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                // Match runtime resolution priority: Color before Data.
                if let Some(id) = library.id_of(name) {
                    bytes.push(0);
                    bytes.extend_from_slice(&id.to_le_bytes());
                    bytes.extend_from_slice(&library.generation(id as usize).to_le_bytes());
                } else if let Some(id) = data_library.id_of(name) {
                    bytes.push(1);
                    bytes.extend_from_slice(&id.to_le_bytes());
                    bytes.extend_from_slice(&data_library.generation(id as usize).to_le_bytes());
                } else {
                    bytes.push(2);
                    bytes.extend_from_slice(name.as_bytes());
                    bytes.push(0);
                }
            }
        }
        if !uses_textures {
            return values;
        }
        bytes.extend_from_slice(&self.physical_texture_pools.view_revision().to_le_bytes());
        crate::hash::fnv1a(&bytes)
    }

    /// Хэш значений собственных буферов графа (SG21d) + назначений
    /// пользовательских текстур (их смена пересобирает бинд-группы).
    pub(crate) fn free_values_hash(graph: &ShaderGraph) -> u64 {
        let mut t = String::new();
        for r in &graph.resources {
            for v in &r.values {
                t.push_str(&format!("{}:{:x}\n", r.name, v.to_bits()));
            }
            if !r.texture.is_empty() {
                t.push_str(&format!("{}tex={}\n", r.name, r.texture));
            }
        }
        crate::hash::fnv1a(t.as_bytes())
    }

    pub(crate) fn light_blend() -> BlendState {
        BlendState {
            color: BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        }
    }

    /// Слот bgl_frame принимает ресурс такого класса (группа 0 свободного
    /// графа биндится движковой frame-группой).
    pub(crate) fn frame_slot_accepts(
        entry: &wgpu::BindGroupLayoutEntry,
        class: crate::shader_graph::SgResourceClass,
    ) -> bool {
        use crate::shader_graph::SgResourceClass as C;
        matches!(
            (class, &entry.ty),
            (
                C::Uniform,
                wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    ..
                }
            ) | (
                C::StorageRead,
                wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    ..
                }
            )
        )
    }

    /// Usage собственного буфера по классу (SG21d); COPY_DST — под upload
    /// значений из инспектора.
    pub(crate) fn owned_buffer_usage(
        class: crate::shader_graph::SgResourceClass,
    ) -> wgpu::BufferUsages {
        use crate::shader_graph::SgResourceClass as C;
        let base = wgpu::BufferUsages::COPY_DST;
        match class {
            C::Uniform => base | wgpu::BufferUsages::UNIFORM,
            C::StorageRead | C::StorageRw => base | wgpu::BufferUsages::STORAGE,
            _ => base | wgpu::BufferUsages::UNIFORM,
        }
    }

    /// Имена пользовательских текстур, назначенные свободным графам
    /// (хвост SG24e): у читаемой текстуры непустое поле `texture`.
    pub(crate) fn user_texture_names(graphs: &[&ShaderGraph]) -> Vec<String> {
        let mut needed: Vec<String> = Vec::new();
        for g in graphs {
            for r in &g.resources {
                if !r.texture.is_empty()
                    && r.class == crate::shader_graph::SgResourceClass::SampledTexture
                    && !needed.contains(&r.texture)
                {
                    needed.push(r.texture.clone());
                }
            }
        }
        needed
    }

    /// Выселение устаревших пользовательских текстур (хвост SG24e): слоты,
    /// чьё назначение пропало из всех свободных графов кадра, удаляются
    /// (загрузка по требованию — в sg_user_views). Смена назначения при
    /// этом держит оба слота ровно до следующего кадра.
    pub fn ensure_sg_user_textures(&mut self, graphs: &[&ShaderGraph]) {
        let needed = Self::user_texture_names(graphs);
        self.sg_user_textures
            .retain(|name, _| needed.contains(name));
    }

    /// View пользовательской текстуры по назначению ресурса; None —
    /// назначения нет либо текстуры ещё нет в библиотеке (заглушка).
    /// Полная карта пользовательских текстур по ИМЕНИ ресурса: для каждого
    /// SampledTexture — view назначения или заглушка нужной размерности
    /// (2D / массив, П.3a). Вызывается до построения бинд-группы; загрузка
    /// по требованию, выселение — ensure_sg_user_textures.
    pub(crate) fn sg_user_views(
        &mut self,
        device: &Device,
        queue: &Queue,
        resolved: &[crate::sg_runtime::ResolvedResource],
        library: &crate::textures::TextureLibrary,
        data_library: &crate::textures::TextureLibrary,
    ) -> HashMap<String, TextureView> {
        let mut out = HashMap::new();
        for r in resolved
            .iter()
            .filter(|r| r.source == crate::sg_runtime::SgResourceSource::UserTexture)
        {
            if out.contains_key(&r.resource.name) {
                continue;
            }
            let view = self.user_texture_view(device, queue, &r.resource, library, data_library);
            out.insert(r.resource.name.clone(), view);
        }
        out
    }

    /// View пользовательской текстуры ресурса: назначение «имя» — 2D из
    /// библиотеки, «имя;имя;…» — слои texture_2d_array; слоя нет в
    /// библиотеке — белая заглушка нужной размерности (ассет может
    /// доимпортироваться в следующих кадрах — кэш не заполняется).
    pub(crate) fn user_texture_view(
        &mut self,
        device: &Device,
        queue: &Queue,
        r: &crate::shader_graph::SgResource,
        library: &crate::textures::TextureLibrary,
        data_library: &crate::textures::TextureLibrary,
    ) -> TextureView {
        // Reuse the canonical layout classifier. Integer, depth, storage and
        // multisample declarations cannot bind a normalized scalar view.
        if let BindingType::Texture {
            sample_type: TextureSampleType::Float { .. },
            view_dimension,
            multisampled: false,
        } = crate::sg_runtime::entry_of(r, ShaderStages::empty()).ty
        {
            if let Some(view) = crate::scalar_texture::ScalarTexture::shader_view(
                device,
                queue,
                &r.texture,
                view_dimension,
                library,
                data_library,
            ) {
                return view;
            }
        }
        let layers: Vec<String> = r
            .texture
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let is_array = r.ty.contains("_array") || layers.len() > 1;
        let stub = |me: &mut Self| {
            if is_array {
                me.user_white_array_view(device, queue)
            } else {
                me.user_white_view(device, queue)
            }
        };
        if layers.is_empty() {
            return stub(self);
        }
        // Prefer a directly sampled view of the existing native physical
        // pool whenever one asset is already resident. This is a D2 view
        // over one 2DArray slice (or an array view with one slice) with the
        // ORIGINAL compressed/HDR format and all mip levels. In particular,
        // do not touch TextureAsset::rgba: dereferencing it may trigger an
        // expensive CPU decode of the native payload.
        //
        // A multi-asset array cannot use a single physical pool view unless
        // its slices are contiguous. Keep the existing compatibility upload
        // for those combinations rather than invent a second native pool.
        if layers.len() == 1 {
            let dimension = if is_array {
                TextureViewDimension::D2Array
            } else {
                TextureViewDimension::D2
            };
            let name = &layers[0];
            // The color library takes precedence over the data library,
            // even if its native pool is temporarily not resident. Do not
            // silently bind a *different* same-named data asset while the
            // selected color asset should take the compatibility fallback.
            let resident = if let Some(id) = library.id_of(name) {
                self.physical_texture_pools.sampled_layer_view(
                    crate::resources::TextureRole::Color,
                    id as u32,
                    dimension,
                )
            } else if let Some(id) = data_library.id_of(name) {
                self.physical_texture_pools.sampled_layer_view(
                    crate::resources::TextureRole::Data,
                    id as u32,
                    dimension,
                )
            } else {
                None
            };
            if let Some(view) = resident {
                // A former RGBA compatibility allocation is no longer
                // needed now that the same logical asset is native-resident.
                // Existing in-flight BindGroups own their old views until
                // submissions retire; the cache can release its copy.
                self.sg_user_textures.remove(&r.texture);
                return view;
            }
        }
        // Only unsupported residency/dimension combinations use the
        // existing RGBA compatibility path.
        // Слои: цветная библиотека — основной источник пикера, data —
        // фолбэк. Хоть одного нет — заглушка.
        let mut found = Vec::new();
        for name in &layers {
            let px = library
                .id_of(name)
                .map(|i| {
                    (
                        library.asset(i as usize).rgba.clone(),
                        library.generation(i as usize),
                        true,
                    )
                })
                .or_else(|| {
                    data_library.id_of(name).map(|i| {
                        (
                            data_library.asset(i as usize).rgba.clone(),
                            data_library.generation(i as usize),
                            false,
                        )
                    })
                });
            let Some(px) = px else { return stub(self) };
            found.push(px);
        }
        let gen: u64 = found.iter().map(|(_, g, _)| g).sum();
        if let Some((g, _, view)) = self.sg_user_textures.get(&r.texture) {
            if *g == gen {
                return view.clone();
            }
        }
        let srgb = found[0].2;
        let (tex, view) = if is_array {
            upload_user_array(device, queue, &found, srgb)
        } else {
            upload_user_2d(device, queue, &found[0].0, srgb)
        };
        self.sg_user_textures
            .insert(r.texture.clone(), (gen, tex, view.clone()));
        view
    }

    /// Ленивая белая 1×1 заглушка-массив (один слой) для D2Array-слотов.
    pub(crate) fn user_white_array_view(&mut self, device: &Device, queue: &Queue) -> TextureView {
        if let Some(v) = self.sg_user_white_array.as_ref() {
            return v.clone();
        }
        let tex = device.create_texture(&TextureDescriptor {
            label: Some("sg user white array"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[255u8, 255, 255, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: None,
            },
            Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let view = tex.create_view(&TextureViewDescriptor {
            dimension: Some(TextureViewDimension::D2Array),
            ..Default::default()
        });
        self.sg_user_white_array = Some(view.clone());
        view
    }

    /// Ленивая белая 1×1 заглушка пользовательских текстур (SG24e):
    /// создание требует queue, которого FrameResources::new не получает.
    pub(crate) fn user_white_view(&mut self, device: &Device, queue: &Queue) -> TextureView {
        if let Some(v) = self.sg_user_white.as_ref() {
            return v.clone();
        }
        let tex = device.create_texture(&TextureDescriptor {
            label: Some("sg user white"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[255u8, 255, 255, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: None,
            },
            Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let view = tex.create_view(&TextureViewDescriptor::default());
        self.sg_user_white = Some(view.clone());
        view
    }

    pub(crate) fn free_bindable<'a>(
        src: crate::sg_runtime::SgResourceSource,
        rt: &'a RenderTargets,
        hist: &'a TextureView,
        atlas: &'a TextureView,
        point_atlas: &'a TextureView,
        linear: &'a Sampler,
        point_cmp: &'a Sampler,
        // Запечённые проб-вольюмы APV (probes.wgsl @group(1)@10/11).
        probe_meta: &'a Buffer,
        probe_sh: &'a Buffer,
        // Спекулярный IBL (shading.wgsl @group(1)@13/14).
        env_spec: &'a TextureView,
        brdf_lut: &'a TextureView,
        // Карта пользовательских текстур: lookup ВНУТРИ руки UserTexture —
        // карта покрывает только SampledTexture-класс (П.3a), жадный
        // аргумент-lookup паниковал на движковых сэмплерах/depth.
        user_views: &'a HashMap<String, TextureView>,
        resource_name: &str,
    ) -> BindingResource<'a> {
        use crate::sg_runtime::{RtView, SgResourceSource as S};
        match src {
            S::RtView(RtView::GAlbedoAo) => BindingResource::TextureView(&rt.gbuffer0),
            S::RtView(RtView::GNormalRough) => BindingResource::TextureView(&rt.gbuffer1),
            S::RtView(RtView::GMetal) => BindingResource::TextureView(&rt.gbuffer2),
            S::RtView(RtView::SssProfile) => BindingResource::TextureView(&rt.sss_profile),
            S::RtView(RtView::ContactLocal) => BindingResource::TextureView(&rt.contact_local),
            S::RtView(RtView::LocalShadowMask) => {
                BindingResource::TextureView(&rt.local_shadow_mask)
            }
            S::RtView(RtView::ContactSun) => BindingResource::TextureView(&rt.contact_sun),
            S::RtView(RtView::GDepth) => BindingResource::TextureView(&rt.depth),
            S::RtView(RtView::ShadowAtlas) => BindingResource::TextureView(atlas),
            S::RtView(RtView::PointAtlas) => BindingResource::TextureView(point_atlas),
            S::RtView(RtView::ShadowVis) => BindingResource::TextureView(hist),
            S::RtView(RtView::SsaoTex) => BindingResource::TextureView(&rt.ssao),
            S::EnvSpecCube => BindingResource::TextureView(env_spec),
            S::EnvSpecBrdfLut => BindingResource::TextureView(brdf_lut),
            // Атлас-марш зеркала (Э4) свободным графам недоступен —
            // биндится основной атлас (сам марш зеркала идёт штатными
            // пайплайнами, не свободными графами).
            S::SunShadowAtlas => BindingResource::TextureView(atlas),
            S::LinearSampler => BindingResource::Sampler(linear),
            S::ProbeTable => probe_meta.as_entire_binding(),
            S::ProbeSh => probe_sh.as_entire_binding(),
            S::PointComparisonSampler => BindingResource::Sampler(point_cmp),
            // Пользовательские (SG24e/П.3a): сэмплер — линейный пасса,
            // текстура — карта sg_user_views (назначение или заглушка).
            S::UserSampler => BindingResource::Sampler(linear),
            S::UserComparisonSampler => BindingResource::Sampler(point_cmp),
            S::UserTexture => BindingResource::TextureView(
                user_views
                    .get(resource_name)
                    .expect("карта полная: SampledTexture в карте"),
            ),
            S::FrameUniform | S::PointLights | S::LightClusters | S::PostUniform => {
                unreachable!("буферные слоты живут в группе 0")
            }
            S::GraphOwned | S::SgChainOut | S::UserStorageTexture => {
                unreachable!("собственные буферы, chain_out и storage-цели разбирает вызывающий")
            }
        }
    }

    /// Значения собственного буфера в байты (f32 LE, хвост — нули).
    pub(crate) fn pack_owned_values(values: &[f32], size: u64) -> Vec<u8> {
        let mut bytes = vec![0u8; size as usize];
        for (i, v) in values.iter().enumerate() {
            let o = i * 4;
            if o + 4 <= bytes.len() {
                bytes[o..o + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        bytes
    }

    pub(crate) fn compile_particle_variant(
        &self,
        device: &Device,
        uid: u64,
        graph: &ShaderGraph,
        statics: &std::collections::BTreeMap<String, crate::shader_graph::SgParamValue>,
        fns: &dyn crate::shader_graph::SgFnSource,
        custom: &crate::shader_graph::SgCustomParams,
    ) -> ParticleVariant {
        use crate::shader_graph::{self, template_for};
        let static_key = crate::shader_graph::ShaderGraph::static_hash_of(statics);
        let error = |error: String| {
            log::warn!("PARTICLE ВАРИАНТ ОШИБКА uid {uid}@{static_key:x}: {error}");
            ParticleVariant {
                uid,
                static_key,
                pipeline: None,
                depth_pipeline: None,
                merged_depth_pipeline: None,
                motion_pipeline: None,
                depth_motion_pipeline: None,
                hashed_pipeline: None,
                distortion_pipeline: None,
                shadow: None,
                point_shadow: None,
                shadow_uses_depth_fade: false,
            }
        };
        let (template, _) = match template_for(SgKind::Particle) {
            Ok(t) => t,
            Err(e) => return error(e),
        };
        let src = match shader_graph::fragment_source_with(template, graph, statics, fns, custom) {
            Ok(s) => s,
            Err(e) => return error(e.to_string()),
        };
        if let Err(e) = shader_graph::validate_wgsl(&src) {
            return error(e);
        }
        let label = format!("particle sg {uid}@{static_key:x}");
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&label),
            source: ShaderSource::Wgsl(
                native_material_source(device, resolve_imports(&src), NativeMaterialPass::Frame)
                    .into(),
            ),
        });
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pipeline = super::frame_init::create_particle_pipeline(
            device,
            &self.bgl_frame,
            &self.bgl_particles,
            &module,
            &label,
            "vs_particles",
            "fs_particles",
            false,
            false,
            false,
        );
        let depth_pipeline = super::frame_init::create_particle_pipeline(
            device,
            &self.bgl_frame,
            &self.bgl_particles,
            &module,
            &label,
            "vs_particles",
            "fs_particles_depth",
            true,
            false,
            false,
        );
        let merged_depth_pipeline = super::frame_init::create_particle_merged_depth_pipeline(
            device,
            &self.bgl_frame,
            &self.bgl_particles,
            &module,
            &label,
        );
        let motion_pipeline = super::frame_init::create_particle_pipeline(
            device,
            &self.bgl_frame,
            &self.bgl_particles,
            &module,
            &label,
            "vs_particles_motion",
            "fs_particles_motion",
            false,
            true,
            false,
        );
        let depth_motion_pipeline = super::frame_init::create_particle_pipeline(
            device,
            &self.bgl_frame,
            &self.bgl_particles,
            &module,
            &label,
            "vs_particles_motion",
            "fs_particles_depth_motion",
            true,
            true,
            false,
        );
        let hashed_pipeline = super::frame_init::create_particle_pipeline(
            device,
            &self.bgl_frame,
            &self.bgl_particles,
            &module,
            &label,
            "vs_particles_motion",
            "fs_particles_hashed_motion",
            true,
            true,
            true,
        );
        let distortion_pipeline = super::frame_init::create_particle_pipeline(
            device,
            &self.bgl_frame,
            &self.bgl_particles,
            &module,
            &label,
            "vs_particles_distortion",
            "fs_particles_distortion",
            false,
            false,
            false,
        );
        let mut variant = match captured_validation_error(device, guard) {
            Some(e) => return error(e),
            None => ParticleVariant {
                uid,
                static_key,
                pipeline: Some(pipeline),
                depth_pipeline: Some(depth_pipeline),
                merged_depth_pipeline: Some(merged_depth_pipeline),
                motion_pipeline: Some(motion_pipeline),
                depth_motion_pipeline: Some(depth_motion_pipeline),
                hashed_pipeline: Some(hashed_pipeline),
                distortion_pipeline: Some(distortion_pipeline),
                // Тень собирается отдельной ошибкой ниже: валидные color/
                // distortion/depth/motion пайплайны при ней не обнуляются.
                shadow: None,
                point_shadow: None,
                shadow_uses_depth_fade: false,
            },
        };
        let (shadow, point_shadow, shadow_uses_depth_fade) =
            self.compile_particle_shadow_pipelines(device, &label, graph, statics, fns, custom);
        variant.shadow = shadow;
        variant.point_shadow = point_shadow;
        variant.shadow_uses_depth_fade = shadow_uses_depth_fade;
        variant
    }

    /// Теневые пайплайны particle-варианта (CSM и грани точечных): шаблон
    /// particles_shadow.wgsl, блок графа редуцирован до порта «Альфа»
    /// (sg_particle_alpha). Ошибка кодогена/валидации — (None, None):
    /// теневые пассы рисуют built-in пайплайном кадра, color-пайплайны
    /// варианта остаются живыми. ScreenPosition/DepthFade используют
    /// отдельный camera_pos varying; g_depth приходит из bgl_particles b2,
    /// то есть семантика экранных нод совпадает с основным particle-pass.
    fn compile_particle_shadow_pipelines(
        &self,
        device: &Device,
        label: &str,
        graph: &ShaderGraph,
        statics: &std::collections::BTreeMap<String, crate::shader_graph::SgParamValue>,
        fns: &dyn crate::shader_graph::SgFnSource,
        custom: &crate::shader_graph::SgCustomParams,
    ) -> (Option<RenderPipeline>, Option<RenderPipeline>, bool) {
        use crate::shader_graph::{self, PARTICLES_SHADOW_WGSL};
        let src = match shader_graph::shadow_fragment_source(
            PARTICLES_SHADOW_WGSL,
            graph,
            statics,
            fns,
            custom,
        ) {
            Ok(s) => s,
            Err(e) => {
                log::warn!("PARTICLE ТЕНЬ {label}: {e}");
                return (None, None, false);
            }
        };
        // Ищем именно вызов из сгенерированного shadow-alpha блока:
        // определение helper'а имеет сигнатуру camera_pos, поэтому не
        // считается. Такой детект учитывает prune до Alpha и функции .gsf.
        let uses_depth_fade = src.contains("shadow_depth_fade(in.camera_pos,");
        if let Err(e) = shader_graph::validate_wgsl(&src) {
            log::warn!("PARTICLE ТЕНЬ {label}: {e}");
            return (None, None, false);
        }
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&format!("{label} shadow")),
            source: ShaderSource::Wgsl(
                native_material_source(device, resolve_imports(&src), NativeMaterialPass::Shadow)
                    .into(),
            ),
        });
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let csm = super::frame_init::create_particle_shadow_pipeline(
            device,
            &self.bgl_shadow_sg_vp,
            &self.bgl_particles,
            &module,
            &format!("{label} shadow"),
            "vs_particles_shadow",
            "fs_particles_shadow",
        );
        let point = super::frame_init::create_particle_shadow_pipeline(
            device,
            &self.bgl_shadow_sg_vp,
            &self.bgl_particles,
            &module,
            &format!("{label} point shadow"),
            "vs_particles_point_shadow",
            "fs_particles_point_shadow",
        );
        match captured_validation_error(device, guard) {
            Some(e) => {
                log::warn!("PARTICLE ТЕНЬ {label}: {e}");
                (None, None, false)
            }
            None => (Some(csm), Some(point), uses_depth_fade),
        }
    }

    pub(crate) fn compile_surface_variant(
        &self,
        device: &Device,
        uid: u64,
        graph: &ShaderGraph,
        statics: &std::collections::BTreeMap<String, crate::shader_graph::SgParamValue>,
        fns: &dyn crate::shader_graph::SgFnSource,
        custom: &crate::shader_graph::SgCustomParams,
    ) -> SurfaceVariant {
        use crate::shader_graph::{self, template_for, SG_SHADOW_WGSL as SHADOW_TEMPLATE};
        let static_key = crate::shader_graph::ShaderGraph::static_hash_of(statics);
        let label = format!("sg {uid}@{static_key:x}");
        // SG21e: свободный граф с пинами поверхностного контракта —
        // материал: кан-тело инжектируется в %SG-блок шаблона поверхности.
        if graph.kind == SgKind::Free {
            if !crate::shader_graph_universal::is_free_surface(graph) {
                return Self::error_variant(
                    uid,
                    static_key,
                    "свободный граф не поверхностный контракт — пассы света/compute материалами не назначаются".into(),
                );
            }
            let (template, _) = template_for(SgKind::Surface).expect("surface — шаблонный класс");
            // Тела вызовов — из источника мира (автозагрузка волны 4 уже
            // положила их в реестр), вложенные цепочки — замыканием.
            let fn_bodies = crate::shader_graph_universal::used_fn_bodies(graph, fns);
            let src = match crate::shader_graph_universal::free_source_surface(
                graph, template, &fn_bodies,
            ) {
                Ok(s) => s,
                Err(e) => return Self::error_variant(uid, static_key, e),
            };
            if let Err(e) = shader_graph::validate_wgsl(&src) {
                return Self::error_variant(uid, static_key, e);
            }
            let module = device.create_shader_module(ShaderModuleDescriptor {
                label: Some(&label),
                source: ShaderSource::Wgsl(
                    native_material_source(
                        device,
                        resolve_imports(&src),
                        NativeMaterialPass::Frame,
                    )
                    .into(),
                ),
            });
            let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let variant = self.variant_with_pipelines(
                device,
                SgKind::Surface,
                uid,
                static_key,
                &label,
                &module,
                None,
                graph.render_state,
            );
            return match captured_validation_error(device, guard) {
                Some(e) => Self::error_variant(uid, static_key, e),
                // Forward-путь (Э4 v2) собирается ЛЕНИВО (Э5 v2) — по списку
                // forward-бакетов кадра в ensure_forward_pipes (шаблоны
                // forward-пасса, free_source_surface — та же инжекция).
                // Ошибка той сборки не портит deferred-вариант: дро уходит
                // в дефолтные forward-пайплайны.
                None => {
                    let mut variant = variant;
                    variant.early_depth = self.build_early_surface_pipelines(
                        device,
                        &src,
                        &label,
                        graph.render_state,
                        false,
                    );
                    variant
                }
            };
        }
        let (template, _) = match template_for(graph.kind) {
            Ok(t) => t,
            Err(reason) => return Self::error_variant(uid, static_key, reason),
        };
        let src = match shader_graph::fragment_source_with(template, graph, statics, fns, custom) {
            Ok(s) => s,
            Err(e) => return Self::error_variant(uid, static_key, e.to_string()),
        };
        // ВРЕМЕННАЯ диагностика: дамп рантайм-исходника варианта.
        if std::env::var("GRAPHON_SG_DUMP_VARIANT").as_deref() == Ok("1") {
            let _ = std::fs::create_dir_all("artifacts");
            let _ = std::fs::write(
                format!("artifacts/sg_variant_{uid:016x}_{static_key}.wgsl"),
                &src,
            );
        }
        // ВРЕМЕННАЯ диагностика: нормаль в альбедо для unlit-вью.
        let src = if std::env::var("GRAPHON_SG_DEBUG_NORMAL").as_deref() == Ok("1") {
            src.replace(
                "out.gbuffer0 = vec4f(sg_albedo, select(1.0, rough, frame.normals.x > 0.5));",
                "out.gbuffer0 = vec4f(geom_n * 0.5 + vec3f(0.5), select(1.0, rough, frame.normals.x > 0.5));",
            )
        } else if std::env::var("GRAPHON_SG_DEBUG_MARKER").as_deref() == Ok("1") {
            // Маркер: SG-вариант пишет в z-канал g1 значение 0.77 (197/255).
            src.replace(
                "out.gbuffer1 = pack_gbuffer1(n_view, rough, in.pos.xy);",
                "out.gbuffer1 = vec4f(oct_encode(normalize(n_view)), 0.77, 1.0);",
            )
        } else if std::env::var("GRAPHON_SG_DEBUG_GEOMN").as_deref() == Ok("1") {
            src.replace(
                "out.gbuffer1 = pack_gbuffer1(n_view, rough, in.pos.xy);",
                "out.gbuffer1 = vec4f(oct_encode(geom_n), clamp(sg_rough, 0.045, 1.0), 1.0);",
            )
        } else if std::env::var("GRAPHON_SG_DEBUG_NOOCT").as_deref() == Ok("1") {
            src.replace(
                "out.gbuffer1 = pack_gbuffer1(n_view, rough, in.pos.xy);",
                "out.gbuffer1 = vec4f(normalize(n_view) * 0.5 + vec3f(0.5), clamp(sg_rough, 0.045, 1.0), 1.0);",
            )
        } else {
            src
        };
        if let Err(e) = shader_graph::validate_wgsl(&src) {
            return Self::error_variant(uid, static_key, e);
        }
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&label),
            // #import раскрывается здесь же — wgpu не знает директиву движка
            // (validate_wgsl резолвит у себя, сюда приходит сырой шаблон).
            source: ShaderSource::Wgsl(
                native_material_source(
                    device,
                    resolve_imports(&src),
                    if matches!(graph.kind, SgKind::Post | SgKind::Sky) {
                        NativeMaterialPass::PostSky
                    } else {
                        NativeMaterialPass::Frame
                    },
                )
                .into(),
            ),
        });
        // Теневой модуль варианта (per-графный срез альфы в тенях):
        // блок графа редуцирован до порта «Альфы» над шаблоном sg_shadow.
        // Ошибка кодогена/валидации — чистый шаблон: дефолтное тело
        // повторяет семантику fs_shadow, тень не пропадает. Только
        // surface-класс; остальные живут общим default-пайплайном.
        let shadow_module = if graph.kind == SgKind::Surface {
            let shadow_src = match shader_graph::shadow_fragment_source(
                SHADOW_TEMPLATE,
                graph,
                statics,
                fns,
                custom,
            ) {
                Ok(s) => s,
                Err(_) => SHADOW_TEMPLATE.to_string(),
            };
            let shadow_src = match shader_graph::validate_wgsl(&shadow_src) {
                Ok(()) => shadow_src,
                Err(_) => SHADOW_TEMPLATE.to_string(),
            };
            Some(
                device.create_shader_module(ShaderModuleDescriptor {
                    label: Some(&format!("{label} shadow")),
                    source: ShaderSource::Wgsl(
                        native_material_source(
                            device,
                            resolve_imports(&shadow_src),
                            NativeMaterialPass::Shadow,
                        )
                        .into(),
                    ),
                }),
            )
        } else {
            None
        };
        // Поздний custom-indirect вариант (стадия custom_indirect): только
        // графы с экранными GI/SSR-нодами. Ошибка late-компиляции не роняет
        // основной вариант: остаётся ранний direct-only цвет (warn в лог).
        let late_module = if graph.kind == SgKind::Surface
            && shader_graph::graph_uses_screen_indirect(graph, fns)
        {
            match shader_graph::late_fragment_source_with(template, graph, statics, fns, custom) {
                Ok(src) => match shader_graph::validate_wgsl(&src) {
                    Ok(()) => Some(
                        device.create_shader_module(ShaderModuleDescriptor {
                            label: Some(&format!("{label} late indirect")),
                            source: ShaderSource::Wgsl(
                                native_material_source(
                                    device,
                                    resolve_imports(&src),
                                    NativeMaterialPass::Frame,
                                )
                                .into(),
                            ),
                        }),
                    ),
                    Err(e) => {
                        log::warn!("late-indirect вариант uid {uid}@{static_key:x}: {e}");
                        None
                    }
                },
                Err(e) => {
                    log::warn!("late-indirect вариант uid {uid}@{static_key:x}: {e}");
                    None
                }
            }
        } else {
            None
        };
        let mut variant = self.variant_with_pipelines(
            device,
            graph.kind,
            uid,
            static_key,
            &label,
            &module,
            shadow_module.as_ref(),
            graph.render_state,
        );
        // OIT is inappropriate when a Glass graph (including .gsf calls
        // and default unconnected tint) samples the already-composited scene.
        // Keep its Alpha/Additive blend but render it in the layered sorted
        // stream alongside Replace and ordinary PBR refraction.
        if graph.kind == SgKind::Glass
            && shader_graph::graph_requires_layered_refraction(graph, fns)
        {
            variant.glass_oit = None;
        }
        if graph.kind == SgKind::Surface && variant.error.is_none() {
            let depth_src = Self::alpha_only_surface_graph(graph).and_then(|depth_graph| {
                shader_graph::fragment_source_with(template, &depth_graph, statics, fns, custom)
                    .ok()
            });
            variant.early_depth = self.build_early_surface_pipelines(
                device,
                depth_src.as_deref().unwrap_or(&src),
                &label,
                graph.render_state,
                false,
            );
        }
        if let Some(m) = late_module {
            let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let pipes = self.build_late_sg_pipelines(device, &m, &label, graph.render_state);
            match captured_validation_error(device, guard) {
                Some(e) => log::warn!("late-indirect пайплайны uid {uid}@{static_key:x}: {e}"),
                None => variant.late = Some(pipes),
            }
        }
        // Forward-путь непрозрачного материала (render_path=Forward) здесь
        // НЕ собирается (Э5 v2): вариант не видит флага рендер-пути, и жадная
        // сборка fill/lit пар для каждого surface-варианта заметна при
        // десятках SG-графов. Сборка — лениво, по списку forward-бакетов
        // кадра (ensure_forward_pipes): fill/lit пайплайны из forward-
        // шаблонов с блоком графа, ошибка — None, дро падает на дефолтные
        // forward-пайплайны кадра (объект виден).
        variant
    }

    /// Компиляция вариантов MaterialPass: пайплайны по layout'ам pass-list.
    /// Вариант кэшируется по (shader, statics, layout_hash, identity_hash);
    /// ошибка одного прохода не отменяет остальные.
    pub(crate) fn ensure_material_pass_variants(
        &mut self,
        device: &Device,
        pipelines: &[crate::snapshot::MaterialPipelineSnapshot],
        graphs: &[crate::snapshot::SgFrameGraph],
        fns: &[crate::snapshot::SgFnGraph],
        custom: &crate::shader_graph::SgCustomParams,
        association_revision: u64,
        shader_revision: u64,
    ) {
        // Pass definitions and their shader identities are already tracked by
        // the persistent scene-asset associations. An unchanged frame must not
        // rebuild active sets or resolve graph entries for every MaterialPass.
        let current_key = (association_revision, shader_revision, custom.layout_hash());
        if self.material_pass_cache_key == Some(current_key) {
            return;
        }
        if self
            .material_pass_cache_key
            .is_some_and(|previous| previous.2 != current_key.2)
        {
            // Custom parameter declarations are baked into generated WGSL;
            // the existing pipeline keys do not encode this layout.
            self.material_pass_variants.clear();
            self.material_pass_variant_of.clear();
            self.material_pass_groups.clear();
        }
        let key_of = |m: &crate::snapshot::MaterialPipelineSnapshot,
                      p: &crate::snapshot::MaterialPassSnapshot,
                      entry: &crate::snapshot::SgFrameGraph| {
            (
                p.shader,
                p.statics_key,
                p.layout.hash(),
                entry.identity_hash ^ crate::hash::fnv1a(p.name.as_bytes()),
                m.uid ^ crate::hash::fnv1a(p.after.join("\u{1f}").as_bytes()),
            )
        };
        // Активные ключи: правка шейдера/after/параметров не должна копить
        // мёртвые пайплайны и создавать им bind groups каждый кадр.
        let mut active = std::collections::HashSet::new();
        for m in pipelines {
            for p in &m.passes {
                if p.error.is_some() || p.shader == 0 {
                    continue;
                }
                if let Some(entry) = graphs
                    .iter()
                    .find(|g| g.uid == p.shader && g.identity_hash == p.identity_hash)
                {
                    active.insert(key_of(m, p, entry));
                }
            }
        }
        if self
            .material_pass_variant_of
            .keys()
            .any(|k| !active.contains(k))
        {
            self.material_pass_variants.clear();
            self.material_pass_variant_of.clear();
            self.material_pass_groups.clear();
        }
        for m in pipelines {
            for p in &m.passes {
                if p.error.is_some() || p.shader == 0 {
                    continue;
                }
                let Some(entry) = graphs
                    .iter()
                    .find(|g| g.uid == p.shader && g.identity_hash == p.identity_hash)
                else {
                    continue;
                };
                let key = key_of(m, p, entry);
                if let Some(&vi) = self.material_pass_variant_of.get(&key) {
                    // Перестановка pass-list не пересобирает пайплайн, но
                    // scheduler обязан увидеть новый порядок уже в этом кадре.
                    self.material_pass_variants[vi].order = p.order;
                    continue;
                }
                let variant = self.compile_material_pass_variant(
                    device, entry, fns, custom, &p.layout, m.uid, &p.name, p.order, &p.after,
                );
                let vi = self.material_pass_variants.len();
                self.material_pass_variants.push(variant);
                self.material_pass_variant_of.insert(key, vi);
            }
        }
        self.material_pass_cache_key = Some(current_key);
    }

    #[allow(clippy::too_many_arguments)]
    fn compile_material_pass_variant(
        &self,
        device: &Device,
        entry: &crate::snapshot::SgFrameGraph,
        fns: &[crate::snapshot::SgFnGraph],
        custom: &crate::shader_graph::SgCustomParams,
        layout: &crate::material_pass::MaterialPassLayout,
        material_uid: u64,
        pass_name: &str,
        order: usize,
        after: &[String],
    ) -> MaterialPassVariant {
        let label = format!("material pass {}@{}", entry.uid, entry.params_key);
        let error_variant = |e: String| {
            log::warn!("{label}: {e}");
            MaterialPassVariant {
                shader: entry.uid,
                material_uid,
                pass_name: pass_name.to_string(),
                order,
                after: after.to_vec(),
                phase: layout.phase,
                layout: layout.clone(),
                pipeline: None,
                pipeline_skinned: None,
                read_bgl: None,
                error: Some(e),
            }
        };
        let module = if let Some(code) = &entry.code {
            // Рукописный MaterialPass v1 остаётся geometry-only: fullscreen
            // требует общего VsOut-контракта кодогена material_pass.wgsl.
            if layout.execution == crate::material_pass::PassExecution::Fullscreen {
                return error_variant(
                    "рукописный MaterialPass v1 не поддерживает execution=fullscreen; используй .gsg"
                        .into(),
                );
            }
            // Рукописный MaterialPass v1: один vec4 color, без reads и MRT —
            // layout-специфичный контракт group(2) для raw ещё не проверяется.
            if layout.colors.len() != 1 || !layout.reads.is_empty() {
                return error_variant(
                    "рукописный MaterialPass v1: ровно 1 color target и без reads".into(),
                );
            }
            if let Err(e) = crate::shader_code::validate_shader_code(code) {
                return error_variant(e);
            }
            let source = match crate::resources::try_resolve_imports(code) {
                Ok(s) => s,
                Err(e) => return error_variant(e),
            };
            device.create_shader_module(ShaderModuleDescriptor {
                label: Some(&label),
                source: ShaderSource::Wgsl(
                    native_material_source(device, source, NativeMaterialPass::Frame).into(),
                ),
            })
        } else {
            let source = match crate::shader_graph::material_pass_fragment_source(
                crate::shader_graph::MATERIAL_PASS_WGSL,
                &entry.graph,
                &entry.statics,
                &crate::snapshot::FrameFnSource(fns),
                custom,
                layout,
            ) {
                Ok(s) => s,
                Err(e) => return error_variant(format!("{e:?}")),
            };
            let source = match crate::resources::try_resolve_imports(&source) {
                Ok(s) => s,
                Err(e) => return error_variant(e),
            };
            if let Err(e) = crate::shader_graph::validate_wgsl(&source) {
                return error_variant(e);
            }
            device.create_shader_module(ShaderModuleDescriptor {
                label: Some(&label),
                source: ShaderSource::Wgsl(
                    native_material_source(device, source, NativeMaterialPass::Frame).into(),
                ),
            })
        };
        let read_bgl = layout.reads.is_empty().then_some(()).map_or_else(
            || Some(self.material_pass_read_bgl(device, &label, layout)),
            |_| None,
        );
        let mut bgls = vec![&self.bgl_frame, &self.bgl_geometry_sg];
        if let Some(bgl) = &read_bgl {
            bgls.push(bgl);
        }
        let pipe_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(&label),
            bind_group_layouts: &bgls.iter().map(|b| Some(*b)).collect::<Vec<_>>(),
            immediate_size: 0,
        });
        let targets: Vec<Option<wgpu::ColorTargetState>> = layout
            .colors
            .iter()
            .map(|c| {
                Some(wgpu::ColorTargetState {
                    format: c.format,
                    blend: Some(c.blend),
                    write_mask: c.write,
                })
            })
            .collect();
        let depth_stencil = layout.depth.as_ref().map(|d| DepthStencilState {
            format: d.format,
            depth_write_enabled: Some(d.write),
            depth_compare: Some(d.compare),
            stencil: d.stencil.clone().unwrap_or_default(),
            bias: Default::default(),
        });
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let (pipe, pipe_skinned) = match layout.execution {
            crate::material_pass::PassExecution::Geometry => {
                let static_buffers = [Some(vertex_layout())];
                let skinned_buffers = [Some(vertex_layout()), Some(skin_layout())];
                let make = |entry_point: &str, skinned: bool| {
                    device.create_render_pipeline(&RenderPipelineDescriptor {
                        label: Some(&format!("{label} {entry_point}")),
                        layout: Some(&pipe_layout),
                        vertex: VertexState {
                            module: &module,
                            entry_point: Some(entry_point),
                            buffers: if skinned {
                                &skinned_buffers[..]
                            } else {
                                &static_buffers[..]
                            },
                            compilation_options: Default::default(),
                        },
                        fragment: Some(FragmentState {
                            module: &module,
                            entry_point: Some("fs_material_pass"),
                            targets: &targets,
                            compilation_options: Default::default(),
                        }),
                        primitive: PrimitiveState {
                            cull_mode: sg_cull_mode(layout.cull),
                            ..Default::default()
                        },
                        depth_stencil: depth_stencil.clone(),
                        multisample: Default::default(),
                        multiview_mask: None,
                        cache: None,
                    })
                };
                (make("vs_mesh", false), Some(make("vs_mesh_skinned", true)))
            }
            crate::material_pass::PassExecution::Fullscreen => {
                let pipe = device.create_render_pipeline(&RenderPipelineDescriptor {
                    label: Some(&format!("{label} vs_material_pass_fullscreen")),
                    layout: Some(&pipe_layout),
                    vertex: VertexState {
                        module: &module,
                        entry_point: Some("vs_material_pass_fullscreen"),
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(FragmentState {
                        module: &module,
                        entry_point: Some("fs_material_pass"),
                        targets: &targets,
                        compilation_options: Default::default(),
                    }),
                    primitive: PrimitiveState {
                        cull_mode: None,
                        ..Default::default()
                    },
                    depth_stencil: depth_stencil.clone(),
                    multisample: Default::default(),
                    multiview_mask: None,
                    cache: None,
                });
                (pipe, None)
            }
        };
        match captured_validation_error(device, guard) {
            Some(e) => {
                let mut v = error_variant(e);
                v.read_bgl = read_bgl;
                v
            }
            None => MaterialPassVariant {
                shader: entry.uid,
                material_uid,
                pass_name: pass_name.to_string(),
                order,
                after: after.to_vec(),
                phase: layout.phase,
                layout: layout.clone(),
                pipeline: Some(pipe),
                pipeline_skinned: pipe_skinned,
                read_bgl,
                error: None,
            },
        }
    }

    fn material_pass_read_bgl(
        &self,
        device: &Device,
        label: &str,
        layout: &crate::material_pass::MaterialPassLayout,
    ) -> wgpu::BindGroupLayout {
        let entries: Vec<wgpu::BindGroupLayoutEntry> = layout
            .reads
            .iter()
            .enumerate()
            .map(|(i, r)| wgpu::BindGroupLayoutEntry {
                binding: i as u32,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: match r.ty {
                        crate::material_pass::PassReadType::FloatFilterable => {
                            wgpu::TextureSampleType::Float { filterable: true }
                        }
                        crate::material_pass::PassReadType::FloatUnfilterable => {
                            wgpu::TextureSampleType::Float { filterable: false }
                        }
                        crate::material_pass::PassReadType::Depth => wgpu::TextureSampleType::Depth,
                        crate::material_pass::PassReadType::Uint => wgpu::TextureSampleType::Uint,
                    },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            })
            .collect();
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(&format!("{label} reads")),
            entries: &entries,
        })
    }

    /// Material-local render targets: создать/пересоздать по размеру и формату.
    pub(crate) fn ensure_material_targets(
        &mut self,
        device: &Device,
        pipelines: &[crate::snapshot::MaterialPipelineSnapshot],
        frame: u64,
    ) {
        let mut wanted: std::collections::BTreeSet<(u64, String)> =
            std::collections::BTreeSet::new();
        for m in pipelines {
            for p in &m.passes {
                for t in &p.targets {
                    wanted.insert((t.owner, t.name.clone()));
                }
            }
        }
        let internal = self.rt.size;
        for (owner, name) in &wanted {
            let Some(spec) = pipelines
                .iter()
                .flat_map(|m| m.passes.iter())
                .flat_map(|p| p.targets.iter())
                .find(|t| t.owner == *owner && t.name == *name)
            else {
                continue;
            };
            let size = (
                ((internal.0 as f32 * spec.scale).round() as u32).max(1),
                ((internal.1 as f32 * spec.scale).round() as u32).max(1),
            );
            let recreate = self
                .material_targets
                .get(&(spec.owner, spec.name.clone()))
                .is_none_or(|t| t.format != spec.format || t.size != size);
            if recreate {
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(&format!("material target {owner}:{name}")),
                    size: wgpu::Extent3d {
                        width: size.0,
                        height: size.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: spec.format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                self.material_targets.insert(
                    (spec.owner, spec.name.clone()),
                    MaterialTarget {
                        texture,
                        view,
                        format: spec.format,
                        size,
                        last_used: frame,
                    },
                );
            } else if let Some(t) = self
                .material_targets
                .get_mut(&(spec.owner, spec.name.clone()))
            {
                t.last_used = frame;
            }
        }
        // Материал ушёл из кадра — target живёт ещё 120 кадров (правка
        // сцены/undo не должна пересоздавать текстуры каждый кадр).
        self.material_targets
            .retain(|_, t| frame.saturating_sub(t.last_used) < 120);
    }

    /// Bind groups группы 2 для reads: views кадровых/material targets.
    pub(crate) fn build_material_pass_groups(&mut self, device: &Device) {
        let mut active_custom = std::collections::HashSet::new();
        for draw in &self.material_pass_draws {
            let Some(variant) = self.material_pass_variants.get(draw.variant) else {
                continue;
            };
            if variant.error.is_some() || variant.pipeline.is_none() {
                continue;
            }
            for color in &variant.layout.colors {
                if matches!(
                    color.target,
                    crate::material_pass::PassTarget::Custom { .. }
                ) {
                    active_custom.insert(color.target.clone());
                }
            }
            if let Some(depth) = &variant.layout.depth {
                if matches!(
                    depth.target,
                    crate::material_pass::PassTarget::Custom { .. }
                ) {
                    active_custom.insert(depth.target.clone());
                }
            }
        }

        self.material_pass_groups.clear();
        for v in &self.material_pass_variants {
            let Some(bgl) = &v.read_bgl else {
                self.material_pass_groups.push(None);
                continue;
            };
            if v.error.is_some() {
                self.material_pass_groups.push(None);
                continue;
            }
            let entries: Vec<wgpu::BindGroupEntry> = v
                .layout
                .reads
                .iter()
                .enumerate()
                .filter_map(|(i, r)| {
                    if matches!(r.target, crate::material_pass::PassTarget::Custom { .. })
                        && !active_custom.contains(&r.target)
                    {
                        return None;
                    }
                    let view = self.material_pass_target_view(&r.target)?;
                    Some(wgpu::BindGroupEntry {
                        binding: i as u32,
                        resource: wgpu::BindingResource::TextureView(view),
                    })
                })
                .collect();
            if entries.len() != v.layout.reads.len() {
                self.material_pass_groups.push(None);
                continue;
            }
            self.material_pass_groups
                .push(Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("material pass reads"),
                    layout: bgl,
                    entries: &entries,
                })));
        }
    }

    fn material_pass_target_view(
        &self,
        target: &crate::material_pass::PassTarget,
    ) -> Option<&wgpu::TextureView> {
        use crate::material_pass::{FrameTarget, PassTarget};
        match target {
            PassTarget::Frame(t) => Some(match t {
                FrameTarget::Gbuffer0 => &self.rt.gbuffer0,
                FrameTarget::Gbuffer1 => &self.rt.gbuffer1,
                FrameTarget::Gbuffer2 => &self.rt.gbuffer2,
                FrameTarget::LightBuffer => &self.rt.light_buffer,
                FrameTarget::GiApplied => &self.rt.gi_applied_mips[0],
                FrameTarget::Fogged => &self.rt.fogged,
                FrameTarget::Depth => &self.rt.depth,
                FrameTarget::DepthFade => &self.rt.depth_fade,
                FrameTarget::DepthMerged => &self.rt.depth_merged,
                FrameTarget::Velocity => &self.rt.velocity,
                FrameTarget::Mask => &self.rt.mask,
            }),
            PassTarget::Custom { owner, name } => self
                .material_targets
                .get(&(*owner, name.clone()))
                .map(|t| &t.view),
        }
    }

    /// Компиляция рукописного шейдера (SG16): источник — файл целиком.
    /// Статические проверки `shader_code` ловят типовые ошибки до создания
    /// пайплайнов (wgpu на расхождение с лейаутом паникует); error scope
    /// страхует остаточные (рассинхрон varying vs↔fs, интерполяции):
    /// битый шейдер = error-вариант с fallback-пайплайном, кадр живёт.
    pub(crate) fn compile_raw_variant(
        &self,
        device: &Device,
        uid: u64,
        kind: SgKind,
        source: &str,
    ) -> SurfaceVariant {
        let static_key = 0;
        let label = format!("raw {uid} {kind:?}");
        if let Err(e) = crate::shader_code::validate_shader_code(source) {
            return Self::error_variant(uid, static_key, e);
        }
        let Ok(resolved) = try_resolve_imports(source) else {
            return Self::error_variant(uid, static_key, "раскрытие #import не удалось".into());
        };
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&label),
            source: ShaderSource::Wgsl(
                native_material_source(
                    device,
                    resolved,
                    if matches!(kind, SgKind::Post | SgKind::Sky) {
                        NativeMaterialPass::PostSky
                    } else {
                        NativeMaterialPass::Frame
                    },
                )
                .into(),
            ),
        });
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        // Рукописный .wgsl (SG16) — графа и его настроек нет: дефолт.
        let variant = self.variant_with_pipelines(
            device,
            kind,
            uid,
            static_key,
            &label,
            &module,
            None,
            crate::shader_graph::SgRenderState::default(),
        );
        match captured_validation_error(device, guard) {
            Some(e) => Self::error_variant(uid, static_key, e),
            None => {
                let mut variant = variant;
                if kind == SgKind::Surface {
                    variant.early_depth = self.build_raw_depth_pipelines(device, source, &label);
                }
                variant
            }
        }
    }

    /// Битый вариант: пайплайнов нет, текст ошибки — пользователю (панель,
    /// модалка ассетов). Пассы рисуют его инстансы дефолтным пайплайном.
    pub(crate) fn error_variant(uid: u64, static_key: u64, error: String) -> SurfaceVariant {
        log::warn!("ВАРИАНТ ОШИБКА uid {uid}@{static_key:x}: {error}");
        SurfaceVariant {
            uid,
            static_key,
            error: Some(error),
            gbuffer: None,
            gbuffer_skinned: None,
            early_depth: None,
            shadow: None,
            shadow_skinned: None,
            shadow_point: None,
            shadow_point_skinned: None,
            glass: None,
            glass_oit: None,
            glass_motion: None,
            glass_deform_motion: None,
            glass_deform_motion_reset: None,
            glass_depth: None,
            glass_blended: false,
            forward: None,
            forward_attempted: false,
            planar: None,
            planar_attempted: false,
            late: None,
            post: None,
            sky_bake: None,
            compute: None,
        }
    }

    /// Пайплайны варианта по классу — общая ступень граф- (SG2) и
    /// raw-компиляции (SG16). Класс выбирает семейство: Surface — gbuffer
    /// (MRT, запись глубины), Glass — forward по trans-спискам (цвет-replace,
    /// глубина read-only), Post/Compute — пассы полного экрана.
    pub(crate) fn variant_with_pipelines(
        &self,
        device: &Device,
        kind: SgKind,
        uid: u64,
        static_key: u64,
        label: &str,
        module: &wgpu::ShaderModule,
        // Теневой модуль (шаблон sg_shadow.wgsl, блок графа редуцирован до
        // «Альфы»): только surface-варианты; None — класс без теневой
        // стадии (Glass/Post/…).
        shadow_module: Option<&wgpu::ShaderModule>,
        state: crate::shader_graph::SgRenderState,
    ) -> SurfaceVariant {
        match kind {
            // .gsf (SG19) не компилируется как вариант — инвариант extract
            // (функции не попадают в списки графов кадра).
            SgKind::Function => {
                Self::error_variant(uid, static_key, "граф-функция не рендерится сам".into())
            }
            SgKind::Particle => Self::error_variant(
                uid,
                static_key,
                "particle-вариант компилируется через ensure_particle_variants".into(),
            ),
            SgKind::MaterialPass => Self::error_variant(
                uid,
                static_key,
                "MaterialPass компилируется через ensure_material_pass_variants".into(),
            ),
            SgKind::Volume | SgKind::Decal => Self::error_variant(
                uid,
                static_key,
                "Volume/Decal компилируются через специализированный runtime".into(),
            ),
            // Свободные графы (SG20a): конвертер без рантайма до SG21;
            // исполнение из собственной ресурсной таблицы появится с
            // sg_pass (SG21c).
            SgKind::Free => Self::error_variant(
                uid,
                static_key,
                "свободный граф не исполняется (SG21 не реализован)".into(),
            ),
            SgKind::Surface => {
                let (gbuffer, gbuffer_skinned) =
                    self.build_surface_pipelines(device, module, label, state);
                // Error scope: ошибка теневых пайплайнов роняет только
                // тень варианта (дефолтный пайплайн кадра подменит), не
                // весь вариант — gbuffer-часть уже валидна.
                let shadow_quad = shadow_module
                    .map(|m| {
                        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
                        let quad = self.build_shadow_sg_pipelines(device, m, label, state);
                        match captured_validation_error(device, guard) {
                            Some(_) => (None, None, None, None),
                            None => quad,
                        }
                    })
                    .unwrap_or((None, None, None, None));
                SurfaceVariant {
                    uid,
                    static_key,
                    error: None,
                    gbuffer: Some(gbuffer),
                    gbuffer_skinned: Some(gbuffer_skinned),
                    early_depth: None,
                    shadow: shadow_quad.0,
                    shadow_skinned: shadow_quad.1,
                    shadow_point: shadow_quad.2,
                    shadow_point_skinned: shadow_quad.3,
                    glass: None,
                    glass_oit: None,
                    glass_motion: None,
                    glass_deform_motion: None,
                    glass_deform_motion_reset: None,
                    glass_depth: None,
                    glass_blended: false,
                    forward: None,
                    forward_attempted: false,
                    planar: None,
                    planar_attempted: false,
                    late: None,
                    post: None,
                    sky_bake: None,
                    compute: None,
                }
            }
            SgKind::Glass => {
                let glass = self.build_glass_pipeline(device, module, label, state);
                let glass_oit = self.build_glass_oit_pipeline(device, module, label, state);
                let glass_motion =
                    self.build_glass_motion_pipeline(device, module, label, state, false, false);
                let glass_deform_motion =
                    self.build_glass_motion_pipeline(device, module, label, state, true, false);
                let glass_deform_motion_reset =
                    self.build_glass_motion_pipeline(device, module, label, state, true, true);
                // TransparentDepth uses the same glass vertex graph as
                // color, but writes only the independent transparent layer.
                let glass_depth = self.build_glass_depth_pipeline(device, module, label, state);
                SurfaceVariant {
                    uid,
                    static_key,
                    error: None,
                    gbuffer: None,
                    gbuffer_skinned: None,
                    early_depth: None,
                    shadow: None,
                    shadow_skinned: None,
                    shadow_point: None,
                    shadow_point_skinned: None,
                    glass: Some(glass),
                    glass_oit,
                    glass_motion: Some(glass_motion),
                    glass_deform_motion: Some(glass_deform_motion),
                    glass_deform_motion_reset: Some(glass_deform_motion_reset),
                    glass_depth: Some(glass_depth),
                    glass_blended: state.blend != crate::shader_graph::SgBlend::Replace,
                    forward: None,
                    forward_attempted: false,
                    planar: None,
                    planar_attempted: false,
                    late: None,
                    post: None,
                    sky_bake: None,
                    compute: None,
                }
            }
            SgKind::Post => {
                let post = self.build_post_pipeline(device, module, label);
                SurfaceVariant {
                    uid,
                    static_key,
                    error: None,
                    gbuffer: None,
                    gbuffer_skinned: None,
                    early_depth: None,
                    shadow: None,
                    shadow_skinned: None,
                    shadow_point: None,
                    shadow_point_skinned: None,
                    glass: None,
                    glass_oit: None,
                    glass_motion: None,
                    glass_deform_motion: None,
                    glass_deform_motion_reset: None,
                    glass_depth: None,
                    glass_blended: false,
                    forward: None,
                    forward_attempted: false,
                    planar: None,
                    planar_attempted: false,
                    late: None,
                    post: Some(post),
                    sky_bake: None,
                    compute: None,
                }
            }
            SgKind::Sky => {
                let sky_bake = self.build_sky_bake_pipeline(device, module, label);
                SurfaceVariant {
                    uid,
                    static_key,
                    error: None,
                    gbuffer: None,
                    gbuffer_skinned: None,
                    early_depth: None,
                    shadow: None,
                    shadow_skinned: None,
                    shadow_point: None,
                    shadow_point_skinned: None,
                    glass: None,
                    glass_oit: None,
                    glass_motion: None,
                    glass_deform_motion: None,
                    glass_deform_motion_reset: None,
                    glass_depth: None,
                    glass_blended: false,
                    forward: None,
                    forward_attempted: false,
                    planar: None,
                    planar_attempted: false,
                    late: None,
                    post: None,
                    sky_bake: Some(sky_bake),
                    compute: None,
                }
            }
            SgKind::Compute => {
                let compute = self.build_compute_pipeline(device, module, label);
                SurfaceVariant {
                    uid,
                    static_key,
                    error: None,
                    gbuffer: None,
                    gbuffer_skinned: None,
                    early_depth: None,
                    shadow: None,
                    shadow_skinned: None,
                    shadow_point: None,
                    shadow_point_skinned: None,
                    glass: None,
                    glass_oit: None,
                    glass_motion: None,
                    glass_deform_motion: None,
                    glass_deform_motion_reset: None,
                    glass_depth: None,
                    glass_blended: false,
                    forward: None,
                    forward_attempted: false,
                    planar: None,
                    planar_attempted: false,
                    late: None,
                    post: None,
                    sky_bake: None,
                    compute: Some(compute),
                }
            }
        }
    }

    /// Surface: gbuffer-пайплайны (статичный + скин), лейаут
    /// [bgl_frame, bgl_geometry_sg, bgl_fade] — третья группа обязательна:
    /// шаблон mesh.wgsl (fs_gbuffer) сэмплирует fade_depth (mesh blend);
    /// SG-поверхности в prepass не попадают (CPU-бакеты), self-hit нет —
    /// fade для них работает как у deferred.
    /// Keep the camera vertex graph intact, but cut fragment outputs that
    /// cannot affect coverage. In particular late lighting resources must
    /// not disqualify an otherwise compatible alpha/vertex graph.
    fn alpha_only_surface_graph(graph: &ShaderGraph) -> Option<ShaderGraph> {
        if graph.kind != SgKind::Surface {
            return None;
        }
        let (_, finals) = crate::shader_graph::template_for(graph.kind).ok()?;
        let alpha = finals.iter().position(|name| *name == "sg_alpha")?;
        let mut depth = graph.clone();
        let output = depth
            .nodes
            .iter_mut()
            .find(|node| matches!(node.kind, crate::shader_graph::SgNodeKind::SurfaceOutput))?;
        let alpha_name = output.kind.inputs().get(alpha)?.name.clone();
        let output_id = output.id;
        output.defaults.retain(|name, _| name == &alpha_name);
        depth
            .edges
            .retain(|edge| edge.to_node != output_id || edge.to_port == alpha as u32);
        Some(depth)
    }

    /// Same generated vertex and alpha evaluation. Reflect actual entry-point
    /// dependencies: resources written later in the frame are forbidden.
    fn build_early_surface_pipelines(
        &self,
        device: &Device,
        source: &str,
        label: &str,
        state: crate::shader_graph::SgRenderState,
        forward: bool,
    ) -> Option<(RenderPipeline, RenderPipeline)> {
        if !state.zwrite {
            return None;
        }
        let source = if forward {
            // Replace stochastic hashed coverage by its phase-invariant opaque
            // core before extracting the real material alpha path.
            let conservative = source
                .replace(
                    "let coverage = sg_alpha * forward_mesh_fade(fade_depth, object.params6.z, in.pos);",
                    "let coverage = sg_alpha;",
                )
                .replace(
                    "if (!guide_alpha_keep(coverage, in.world))",
                    "if (coverage < 1.0)",
                );
            let signature = "@fragment\nfn fs_forward_fill(in: VsOutForward, @builtin(front_facing) ff: bool) -> ForwardFillOut {";
            let (prefix, body) = conservative.split_once(signature)?;
            let (alpha, _) = body.split_once("// gbuffer1 (Э2 v2): нормаль листвы")?;
            format!("{prefix}@fragment\nfn fs_early_depth(in: VsOutForward, @builtin(front_facing) ff: bool) {{\n{alpha}\n{}", r#"
    if (object.params6.z > 0.0) {
        discard;
    }
}
"#)
        } else {
            // Exclude fade surfaces and make hashed coverage stable. Graph-
            // authored late resource reads still fail reflection.
            let source = source
                .replace(
                    "let coverage = sg_alpha * mesh_blend_fade(object, in.pos);",
                    "let coverage = sg_alpha;",
                )
                .replace(
                    "alpha_cut(object, coverage, in.world);",
                    "occlusion_alpha_cut(object, coverage);",
                );
            format!(
                "{source}\n{}",
                r#"
@fragment
fn fs_early_depth(in: VsOutGBuffer, @builtin(front_facing) ff: bool) {
    let surface = sg_surface(in, ff);
    let object = instances[in.obj];
    if (object.params6.z > 0.0) {
        discard;
    }
}
"#
            )
        };
        self.build_depth_contract_pipelines(device, &source, label, state, forward, false)
    }

    /// Optional raw WGSL contract: the author supplies the same stable
    /// coverage predicate as fs_gbuffer. The engine owns the depth write.
    /// Fade remains excluded; an explicit raw coverage contract is trusted to
    /// describe a stable silhouette, including any hashed-alpha policy.
    fn build_raw_depth_pipelines(
        &self,
        device: &Device,
        source: &str,
        label: &str,
    ) -> Option<(RenderPipeline, RenderPipeline)> {
        if !source.contains("fn graphon_occlusion_coverage(") {
            return None;
        }
        let source = format!(
            "{source}\n{}",
            r#"
@fragment
fn fs_early_depth(in: VsOutGBuffer, @builtin(front_facing) ff: bool) {
    let keep = graphon_occlusion_coverage(in, ff);
    let object = instances[in.obj];
    if (!keep || object.params6.z > 0.0) {
        discard;
    }
}
"#
        );
        self.build_depth_contract_pipelines(
            device,
            &source,
            label,
            crate::shader_graph::SgRenderState::default(),
            false,
            true,
        )
    }

    fn build_depth_contract_pipelines(
        &self,
        device: &Device,
        source: &str,
        label: &str,
        state: crate::shader_graph::SgRenderState,
        forward: bool,
        raw: bool,
    ) -> Option<(RenderPipeline, RenderPipeline)> {
        let resolved = try_resolve_imports(source).ok()?;
        let module_ir = naga::front::wgsl::parse_str(&resolved).ok()?;
        if raw {
            // Fixed-function depth cannot reproduce a custom frag_depth.
            let entry = module_ir
                .entry_points
                .iter()
                .find(|e| e.name == "fs_gbuffer")?;
            if let Some(result) = &entry.function.result {
                let is_depth = |binding: Option<&naga::Binding>| {
                    matches!(
                        binding,
                        Some(naga::Binding::BuiltIn(naga::BuiltIn::FragDepth))
                    )
                };
                if is_depth(result.binding.as_ref()) {
                    return None;
                }
                if let naga::TypeInner::Struct { members, .. } = &module_ir.types[result.ty].inner {
                    if members.iter().any(|m| is_depth(m.binding.as_ref())) {
                        return None;
                    }
                }
            }
        }
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module_ir)
        .ok()?;
        let geometry_group = if forward { 2 } else { 1 };
        for (index, entry) in module_ir.entry_points.iter().enumerate() {
            if !matches!(
                entry.name.as_str(),
                "vs_mesh" | "vs_mesh_skinned" | "fs_early_depth"
            ) {
                continue;
            }
            let used = info.get_entry_point(index);
            for (handle, global) in module_ir.global_variables.iter() {
                if used[handle].is_empty() {
                    continue;
                }
                let Some(binding) = global.binding.as_ref() else {
                    continue;
                };
                let safe = (binding.group == 0 && binding.binding <= 7)
                    || (binding.group == geometry_group
                        && matches!(binding.binding, 0..=3 | 8..=23 | 25 | 30));
                if !safe {
                    return None;
                }
            }
        }
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(label),
            source: ShaderSource::Wgsl(
                native_material_source(device, resolved, NativeMaterialPass::Frame).into(),
            ),
        });
        let groups = if forward {
            [
                Some(&self.bgl_frame),
                Some(&self.bgl_forward_light),
                Some(&self.bgl_geometry_sg),
            ]
        } else {
            [
                Some(&self.bgl_frame),
                Some(&self.bgl_geometry_sg),
                Some(&self.bgl_fade),
            ]
        };
        let layout = pipeline_layout(device, &groups);
        let static_buffers = [Some(vertex_layout())];
        let skinned_buffers = [Some(vertex_layout()), Some(skin_layout())];
        let make = |entry: &str, skinned: bool| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("Shader Graph early depth"),
                layout: Some(&layout),
                vertex: VertexState {
                    module: &module,
                    entry_point: Some(entry),
                    buffers: if skinned {
                        &skinned_buffers[..]
                    } else {
                        &static_buffers[..]
                    },
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some("fs_early_depth"),
                    targets: &[],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState {
                    cull_mode: sg_cull_mode(state.cull),
                    ..Default::default()
                },
                depth_stencil: Some(DepthStencilState {
                    format: gbuffer_spec::DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let pair = (make("vs_mesh", false), make("vs_mesh_skinned", true));
        if let Some(error) = captured_validation_error(device, guard) {
            log::warn!("early depth {label}: {error}");
            None
        } else {
            Some(pair)
        }
    }

    pub(crate) fn build_surface_pipelines(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
        state: crate::shader_graph::SgRenderState,
    ) -> (RenderPipeline, RenderPipeline) {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[
                Some(&self.bgl_frame),
                Some(&self.bgl_geometry_sg),
                Some(&self.bgl_fade),
            ],
            immediate_size: 0,
        });
        let targets = gbuffer_target_states(self.normals_mode);
        let static_buffers = [Some(vertex_layout())];
        let skinned_buffers = [Some(vertex_layout()), Some(skin_layout())];
        let make = |entry: &str, skinned: bool| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(&format!("{label} gbuffer")),
                layout: Some(&layout),
                vertex: VertexState {
                    module,
                    entry_point: Some(entry),
                    buffers: if skinned {
                        &skinned_buffers[..]
                    } else {
                        &static_buffers[..]
                    },
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some("fs_gbuffer"),
                    targets: &targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState {
                    cull_mode: sg_cull_mode(state.cull),
                    ..Default::default()
                },
                depth_stencil: Some(DepthStencilState {
                    format: gbuffer_spec::DEPTH_FORMAT,
                    depth_write_enabled: Some(state.zwrite),
                    // LessEqual — как у дефолтного gbuffer-пайплайна
                    // (Z-prepass перезаписывает равную глубину той же
                    // величиной).
                    depth_compare: Some(CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        (make("vs_mesh", false), make("vs_mesh_skinned", true))
    }

    /// Поздний custom-indirect проход (стадия custom_indirect): модуль тот
    /// же, entry fs_gbuffer_late с единственной целью gi_applied (late-вариант
    /// с настоящими экранными GI/SSR), лейаут
    /// [bgl_frame, bgl_geometry_sg, bgl_fade, bgl_sg_screen_indirect].
    /// Глубина read-only LessEqual — как у forward_lit: ранний
    /// deferred-вариант уже записал точную глубину тем же vs/view_proj,
    /// redraw проходит ровно по этим пикселям. Equal сознательно не
    /// используется: он требует @invariant на vs, а тот меняет кадр на
    /// части драйверов (бит-в-бит регрессия остальных сцен). Материал с
    /// zwrite=false в rt.depth себя не записал → тест его отбросит,
    /// останется ранний direct-only цвет (сознательный фолбэк).
    pub(crate) fn build_late_sg_pipelines(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
        state: crate::shader_graph::SgRenderState,
    ) -> crate::resources::SurfaceLatePipes {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[
                Some(&self.bgl_frame),
                Some(&self.bgl_geometry_sg),
                Some(&self.bgl_fade),
                Some(&self.bgl_sg_screen_indirect),
            ],
            immediate_size: 0,
        });
        let targets = gbuffer_late_target_states();
        let static_buffers = [Some(vertex_layout())];
        let skinned_buffers = [Some(vertex_layout()), Some(skin_layout())];
        let make = |entry: &str, skinned: bool| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(&format!("{label} late indirect")),
                layout: Some(&layout),
                vertex: VertexState {
                    module,
                    entry_point: Some(entry),
                    buffers: if skinned {
                        &skinned_buffers[..]
                    } else {
                        &static_buffers[..]
                    },
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some("fs_gbuffer_late"),
                    targets: &targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState {
                    cull_mode: sg_cull_mode(state.cull),
                    ..Default::default()
                },
                depth_stencil: Some(DepthStencilState {
                    format: gbuffer_spec::DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        crate::resources::SurfaceLatePipes {
            pipe: make("vs_mesh", false),
            pipe_skinned: make("vs_mesh_skinned", true),
        }
    }

    /// Forward-пайплайны surface-варианта (пасс forward_lit, 2026-11-11):
    /// fill — masked-заливка gbuffer, lit — shading поверх gi_applied.
    /// ОБА лейаута трёхгруппные [frame, fwd_light, geometry_sg]: fill-
    /// шаблон импортирует shading.wgsl (декларации группы 1 — биндим тот
    /// же fwd_light-набор, шейдер их не читает) и статически объявляет
    /// инстансы на группе 2. Двухгрупповой fill-лейаут — регресс Э4 v2:
    /// валидация вариантных пайплайнов молча падала и весь SG-forward
    /// уходил в дефолтные пайплайны (материал графа терялся).
    /// fill: 6 целей, write_mask пуст на цветных КРОМЕ gbuffer1, запись
    /// depth. fill-модуль — mesh_forward_fill.wgsl (материал + срез +
    /// velocity/mask/gbuffer1, без шейдинга), lit — mesh_forward.wgsl
    /// (полный шейдинг shading.wgsl).
    pub(crate) fn build_forward_sg_pipes(
        &self,
        device: &Device,
        lit_module: &wgpu::ShaderModule,
        fill_module: &wgpu::ShaderModule,
        label: &str,
        state: crate::shader_graph::SgRenderState,
    ) -> crate::resources::SurfaceForwardPipes {
        let fill_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[
                Some(&self.bgl_frame),
                Some(&self.bgl_forward_light),
                Some(&self.bgl_geometry_sg),
                Some(&self.bgl_fade),
            ],
            immediate_size: 0,
        });
        let lit_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[
                Some(&self.bgl_frame),
                Some(&self.bgl_forward_light),
                Some(&self.bgl_geometry_sg),
                Some(&self.bgl_sg_forward_vgsf),
            ],
            immediate_size: 0,
        });
        let fill_targets = gbuffer_fill_target_states_normals(self.normals_mode);
        let lit_targets = [Some(ColorTargetState {
            format: gbuffer_spec::light_buffer_format(),
            blend: None,
            write_mask: ColorWrites::ALL,
        })];
        let static_buffers = [Some(vertex_layout())];
        let skinned_buffers = [Some(vertex_layout()), Some(skin_layout())];
        let cull = sg_cull_mode(state.cull);
        let mk = |module: &wgpu::ShaderModule,
                  layout: &wgpu::PipelineLayout,
                  entry_vs: &str,
                  entry_fs: &str,
                  targets: &[Option<ColorTargetState>],
                  depth: DepthStencilState,
                  skinned: bool| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(&format!("{label} fwd")),
                layout: Some(layout),
                vertex: VertexState {
                    module,
                    entry_point: Some(entry_vs),
                    buffers: if skinned {
                        &skinned_buffers[..]
                    } else {
                        &static_buffers[..]
                    },
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some(entry_fs),
                    targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState {
                    cull_mode: cull,
                    ..Default::default()
                },
                depth_stencil: Some(depth),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let fill_depth = DepthStencilState {
            format: gbuffer_spec::DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            // LessEqual — как у дефолтного fill-пайплайна gbuffer-пасса.
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let lit_depth = DepthStencilState {
            format: gbuffer_spec::DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };
        crate::resources::SurfaceForwardPipes {
            early_depth: None,
            fill: mk(
                fill_module,
                &fill_layout,
                "vs_mesh",
                "fs_forward_fill",
                &fill_targets,
                fill_depth.clone(),
                false,
            ),
            fill_skinned: mk(
                fill_module,
                &fill_layout,
                "vs_mesh_skinned",
                "fs_forward_fill",
                &fill_targets,
                fill_depth,
                true,
            ),
            lit: mk(
                lit_module,
                &lit_layout,
                "vs_mesh",
                // Mesh blend coverage uses the shared depth copy in group 3.
                "fs_forward",
                &lit_targets,
                lit_depth.clone(),
                false,
            ),
            lit_skinned: mk(
                lit_module,
                &lit_layout,
                "vs_mesh_skinned",
                "fs_forward",
                &lit_targets,
                lit_depth,
                true,
            ),
            late: None,
        }
    }

    /// Optional second geometry shading only for Forward Shader Graphs that
    /// read GI/SSR from the current frame. The standard path never needs it.
    fn build_forward_late_sg_pipes(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
        state: crate::shader_graph::SgRenderState,
    ) -> crate::resources::SurfaceLatePipes {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[
                Some(&self.bgl_frame),
                Some(&self.bgl_forward_light),
                Some(&self.bgl_geometry_sg),
                Some(&self.bgl_sg_screen_indirect),
            ],
            immediate_size: 0,
        });
        let targets = [Some(ColorTargetState {
            format: gbuffer_spec::light_buffer_format(),
            blend: None,
            write_mask: ColorWrites::ALL,
        })];
        let static_buffers = [Some(vertex_layout())];
        let skinned_buffers = [Some(vertex_layout()), Some(skin_layout())];
        let make = |skinned: bool| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(&format!("{label} fwd late")),
                layout: Some(&layout),
                vertex: VertexState {
                    module,
                    entry_point: Some(if skinned {
                        "vs_mesh_skinned"
                    } else {
                        "vs_mesh"
                    }),
                    buffers: if skinned {
                        &skinned_buffers[..]
                    } else {
                        &static_buffers[..]
                    },
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some("fs_forward"),
                    targets: &targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState {
                    cull_mode: sg_cull_mode(state.cull),
                    ..Default::default()
                },
                depth_stencil: Some(DepthStencilState {
                    format: gbuffer_spec::DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        crate::resources::SurfaceLatePipes {
            pipe: make(false),
            pipe_skinned: make(true),
        }
    }
    /// Компиляция forward-пути surface-варианта: два модуля (lit/fill) из
    /// forward-шаблонов с блоком графа (графовые ресурсы — группа 2,
    /// световой набор shading.wgsl занимает 1). Любая ошибка — None: дро
    /// падает на дефолтные forward-пайплайны кадра (объект виден).
    fn compile_forward_sg(
        &self,
        device: &Device,
        graph: &crate::shader_graph::ShaderGraph,
        statics: &std::collections::BTreeMap<String, crate::shader_graph::SgParamValue>,
        fns: &dyn crate::shader_graph::SgFnSource,
        custom: &crate::shader_graph::SgCustomParams,
        state: crate::shader_graph::SgRenderState,
        label: &str,
    ) -> Option<crate::resources::SurfaceForwardPipes> {
        use crate::shader_graph::{
            forward_fragment_source_with, fragment_source_with_group, MESH_FORWARD_FILL_WGSL,
        };
        let lit_src = forward_fragment_source_with(graph, statics, fns, custom).ok()?;
        crate::shader_graph::validate_wgsl(&lit_src).ok()?;
        let fill_src =
            fragment_source_with_group(MESH_FORWARD_FILL_WGSL, graph, statics, fns, custom, 2)
                .ok()?;
        crate::shader_graph::validate_wgsl(&fill_src).ok()?;
        let lit_module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&format!("{label} fwd lit")),
            source: ShaderSource::Wgsl(
                native_material_source(
                    device,
                    resolve_imports(&lit_src),
                    NativeMaterialPass::Frame,
                )
                .into(),
            ),
        });
        let fill_module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&format!("{label} fwd fill")),
            source: ShaderSource::Wgsl(
                native_material_source(
                    device,
                    resolve_imports(&fill_src),
                    NativeMaterialPass::Frame,
                )
                .into(),
            ),
        });
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pipes = self.build_forward_sg_pipes(device, &lit_module, &fill_module, label, state);
        match captured_validation_error(device, guard) {
            Some(error) => {
                log::warn!("{label} Forward fill/base: {error}");
                None
            }
            None => {
                let mut pipes = pipes;
                if crate::shader_graph::graph_requires_forward_late_resolve(graph, fns) {
                    let compile = || -> Result<_, String> {
                        let needed = forward_resolve_sampled_textures();
                        let available = device.limits().max_sampled_textures_per_shader_stage;
                        if available < needed {
                            return Err(format!(
                                "needs {needed} sampled textures, device allows {available}"
                            ));
                        }
                        let source = crate::shader_graph::forward_fragment_late_source_with(
                            graph, statics, fns, custom,
                        )
                        .map_err(|error| error.to_string())?;
                        crate::shader_graph::validate_wgsl(&source)?;
                        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
                        let module = device.create_shader_module(ShaderModuleDescriptor {
                            label: Some(&format!("{label} fwd late")),
                            source: ShaderSource::Wgsl(
                                native_material_source(
                                    device,
                                    resolve_imports(&source),
                                    NativeMaterialPass::Frame,
                                )
                                .into(),
                            ),
                        });
                        let late = self.build_forward_late_sg_pipes(device, &module, label, state);
                        if let Some(error) = captured_validation_error(device, guard) {
                            return Err(error);
                        }
                        Ok(late)
                    };
                    match compile() {
                        Ok(late) => pipes.late = Some(late),
                        Err(error) => {
                            log::warn!(
                                "{label} Forward resolve unavailable, keeping base: {error}"
                            );
                        }
                    }
                }
                let depth_src = Self::alpha_only_surface_graph(graph).and_then(|depth_graph| {
                    fragment_source_with_group(
                        MESH_FORWARD_FILL_WGSL,
                        &depth_graph,
                        statics,
                        fns,
                        custom,
                        2,
                    )
                    .ok()
                });
                pipes.early_depth = self.build_early_surface_pipelines(
                    device,
                    depth_src.as_deref().unwrap_or(&fill_src),
                    label,
                    state,
                    true,
                );
                Some(pipes)
            }
        }
    }

    /// Forward-путь free-surface варианта (Э4 v2): та же инжекция
    /// free_source_surface, но шаблоны forward-пасса (MESH_FORWARD_WGSL /
    /// MESH_FORWARD_FILL_WGSL). Кодоген не зависит от номера группы —
    /// шаблон несёт все декларации (geometry у forward-пайплайнов — группа
    /// 2 после fwd_light). Любая ошибка — None (дефолтные forward-пайплайны).
    fn compile_forward_free_sg(
        &self,
        device: &Device,
        graph: &crate::shader_graph::ShaderGraph,
        fns: &dyn crate::shader_graph::SgFnSource,
        label: &str,
    ) -> Option<crate::resources::SurfaceForwardPipes> {
        use crate::shader_graph::{MESH_FORWARD_FILL_WGSL, MESH_FORWARD_WGSL};
        let fn_bodies = crate::shader_graph_universal::used_fn_bodies(graph, fns);
        let lit_src = crate::shader_graph_universal::free_source_surface(
            graph,
            MESH_FORWARD_WGSL,
            &fn_bodies,
        )
        .ok()?;
        crate::shader_graph::validate_wgsl(&lit_src).ok()?;
        let fill_src = crate::shader_graph_universal::free_source_surface(
            graph,
            MESH_FORWARD_FILL_WGSL,
            &fn_bodies,
        )
        .ok()?;
        crate::shader_graph::validate_wgsl(&fill_src).ok()?;
        let lit_module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&format!("{label} fwd lit")),
            source: ShaderSource::Wgsl(
                native_material_source(
                    device,
                    resolve_imports(&lit_src),
                    NativeMaterialPass::Frame,
                )
                .into(),
            ),
        });
        let fill_module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&format!("{label} fwd fill")),
            source: ShaderSource::Wgsl(
                native_material_source(
                    device,
                    resolve_imports(&fill_src),
                    NativeMaterialPass::Frame,
                )
                .into(),
            ),
        });
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pipes = self.build_forward_sg_pipes(
            device,
            &lit_module,
            &fill_module,
            label,
            graph.render_state,
        );
        match captured_validation_error(device, guard) {
            Some(_) => None,
            None => {
                let mut pipes = pipes;
                pipes.early_depth = self.build_early_surface_pipelines(
                    device,
                    &fill_src,
                    label,
                    graph.render_state,
                    true,
                );
                Some(pipes)
            }
        }
    }

    /// Зеркальная компиляция surface-варианта (Этап 8 доработки отражений):
    /// только lit-модуль fs_forward (fill в зеркале не нужен — нет заливки
    /// gbuffer), пайплайны под таргет зеркала. Любая ошибка — None (дро в
    /// зеркале падает на дефолтный planar-вариант кадра, паритет фолбэков
    /// main-путей).
    fn compile_planar_sg(
        &self,
        device: &Device,
        graph: &crate::shader_graph::ShaderGraph,
        statics: &std::collections::BTreeMap<String, crate::shader_graph::SgParamValue>,
        fns: &dyn crate::shader_graph::SgFnSource,
        custom: &crate::shader_graph::SgCustomParams,
        state: crate::shader_graph::SgRenderState,
        label: &str,
    ) -> Option<crate::resources::SurfacePlanarPipes> {
        use crate::shader_graph::{fragment_source_with_group, MESH_FORWARD_WGSL};
        let lit_src =
            fragment_source_with_group(MESH_FORWARD_WGSL, graph, statics, fns, custom, 2).ok()?;
        crate::shader_graph::validate_wgsl(&lit_src).ok()?;
        let lit_module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&format!("{label} lit")),
            source: ShaderSource::Wgsl(
                native_material_source(
                    device,
                    resolve_imports(&lit_src),
                    NativeMaterialPass::Frame,
                )
                .into(),
            ),
        });
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pipes = self.build_planar_sg_pipes(device, &lit_module, label, state);
        match captured_validation_error(device, guard) {
            Some(_) => None,
            None => Some(pipes),
        }
    }

    /// Зеркальная компиляция free-surface варианта (Этап 8): та же инжекция
    /// free_source_surface, но пайплайны — под таргет зеркала.
    fn compile_planar_free_sg(
        &self,
        device: &Device,
        graph: &crate::shader_graph::ShaderGraph,
        fns: &dyn crate::shader_graph::SgFnSource,
        label: &str,
    ) -> Option<crate::resources::SurfacePlanarPipes> {
        use crate::shader_graph::MESH_FORWARD_WGSL;
        let fn_bodies = crate::shader_graph_universal::used_fn_bodies(graph, fns);
        let lit_src = crate::shader_graph_universal::free_source_surface(
            graph,
            MESH_FORWARD_WGSL,
            &fn_bodies,
        )
        .ok()?;
        crate::shader_graph::validate_wgsl(&lit_src).ok()?;
        let lit_module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&format!("{label} lit")),
            source: ShaderSource::Wgsl(
                native_material_source(
                    device,
                    resolve_imports(&lit_src),
                    NativeMaterialPass::Frame,
                )
                .into(),
            ),
        });
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let pipes = self.build_planar_sg_pipes(device, &lit_module, label, graph.render_state);
        match captured_validation_error(device, guard) {
            Some(_) => None,
            None => Some(pipes),
        }
    }

    /// Пайплайны зеркала для surface-варианта: [bgl_frame, bgl_forward_light,
    /// bgl_geometry_sg], таргет Rgba16Float зеркала 960×540, глубина
    /// Depth32Float с ЗАПИСЬЮ LessEqual (зеркало рисует все бакеты в один
    /// проход, окклюзия — собственная). Cull — перевернутый относительно
    /// main-пайплайнов: зеркальная камера несобственная (det < 0), обмотка
    /// треугольников flip'нута.
    pub(crate) fn build_planar_sg_pipes(
        &self,
        device: &Device,
        lit_module: &wgpu::ShaderModule,
        label: &str,
        state: crate::shader_graph::SgRenderState,
    ) -> crate::resources::SurfacePlanarPipes {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(&format!("{label} planar")),
            bind_group_layouts: &[
                Some(&self.bgl_frame),
                Some(&self.bgl_forward_light),
                Some(&self.bgl_geometry_sg),
            ],
            immediate_size: 0,
        });
        let targets = [Some(ColorTargetState {
            format: TextureFormat::Rgba16Float,
            blend: None,
            write_mask: ColorWrites::ALL,
        })];
        let static_buffers = [Some(vertex_layout())];
        let skinned_buffers = [Some(vertex_layout()), Some(skin_layout())];
        let depth = DepthStencilState {
            format: crate::passes::gbuffer::DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let cull = Self::mirror_cull(sg_cull_mode(state.cull));
        let mk = |entry_vs: &str, skinned: bool| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(&format!("{label} planar")),
                layout: Some(&layout),
                vertex: VertexState {
                    module: lit_module,
                    entry_point: Some(entry_vs),
                    buffers: if skinned {
                        &skinned_buffers[..]
                    } else {
                        &static_buffers[..]
                    },
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: lit_module,
                    // Зеркало — без mesh blend (см. mesh_forward.wgsl).
                    entry_point: Some("fs_forward_planar"),
                    targets: &targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState {
                    cull_mode: cull,
                    ..Default::default()
                },
                depth_stencil: Some(depth.clone()),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        crate::resources::SurfacePlanarPipes {
            lit: mk("vs_mesh", false),
            lit_skinned: mk("vs_mesh_skinned", true),
        }
    }

    /// Перевернуть cull для зеркального прохода: несобственная зеркальная
    /// камера flip'ит обмотку треугольников.
    fn mirror_cull(c: Option<Face>) -> Option<Face> {
        match c {
            Some(Face::Front) => Some(Face::Back),
            Some(Face::Back) => Some(Face::Front),
            None => None,
        }
    }

    /// Теневые depth-only пайплайны surface-варианта (per-графный срез
    /// альфы в тенях): лейаут [bgl_shadow_sg_vp, bgl_shadow_sg_geom], модуль
    /// собран из sg_shadow.wgsl (дефолтное тело = семантика fs_shadow, так что
    /// пайплайны существуют всегда — битый граф даёт материальный срез, а не
    /// отказ от тени). Статичный + скин-вариант; кул/запись как у gbuffer.
    pub(crate) fn build_shadow_sg_pipelines(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
        state: crate::shader_graph::SgRenderState,
    ) -> (
        Option<RenderPipeline>,
        Option<RenderPipeline>,
        Option<RenderPipeline>,
        Option<RenderPipeline>,
    ) {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(&format!("{label} shadow sg")),
            bind_group_layouts: &[Some(&self.bgl_shadow_sg_vp), Some(&self.bgl_shadow_sg_geom)],
            immediate_size: 0,
        });
        let static_buffers = [Some(vertex_layout())];
        let skinned_buffers = [Some(vertex_layout()), Some(skin_layout())];
        let make = |vertex: &str, fragment: &str, skinned: bool| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(&format!("{label} shadow sg")),
                layout: Some(&layout),
                vertex: VertexState {
                    module,
                    entry_point: Some(vertex),
                    buffers: if skinned {
                        &skinned_buffers[..]
                    } else {
                        &static_buffers[..]
                    },
                    compilation_options: Default::default(),
                },
                // Depth-only: цветовых целей нет, запись глубины как у
                // обычного shadow-пайплайна (Less, cull из настроек графа).
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some(fragment),
                    targets: &[],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState {
                    cull_mode: sg_cull_mode(state.cull),
                    ..Default::default()
                },
                depth_stencil: Some(DepthStencilState {
                    format: gbuffer_spec::DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        (
            Some(make("vs_sg_shadow", "fs_sg_shadow", false)),
            Some(make("vs_sg_shadow_skinned", "fs_sg_shadow", true)),
            Some(make("vs_sg_point_shadow", "fs_sg_point_shadow", false)),
            Some(make(
                "vs_sg_point_shadow_skinned",
                "fs_sg_point_shadow",
                true,
            )),
        )
    }

    /// Glass: forward-пайплайн прозрачных, лейаут [bgl_frame, bgl_glass_sg].
    /// Состояние растеризации (SG27f) из настроек графа: cull и блендинг
    /// цели (zwrite glass исторически выкл — см. тело).
    pub(crate) fn build_glass_pipeline(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
        state: crate::shader_graph::SgRenderState,
    ) -> RenderPipeline {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[Some(&self.bgl_frame), Some(&self.bgl_glass_sg)],
            immediate_size: 0,
        });
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some(&format!("{label} glass")),
            layout: Some(&layout),
            vertex: VertexState {
                module,
                entry_point: Some("vs_glass"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module,
                entry_point: Some("fs_glass"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::light_buffer_format(),
                    // SG27f: блендинг из настроек графа (стекло historically
                    // без бленда — refraction со scene copy; альфа/аддитив —
                    // свечения и полупрозрачность). shortcut: бленд-графы в
                    // бакетах сортируются не по глубине, а порядком инстансов
                    // — при артефактах наложения завести сортировку
                    // (scaffold см. draw_list.rs).
                    blend: sg_blend_state(state.blend),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState {
                cull_mode: sg_cull_mode(state.cull),
                ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                // Запись глубины glass-вариантов исторически выключена
                // (SG27f: state.zwrite применяется только gbuffer-пасу).
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Transparent velocity is re-rasterized using the exact same Glass Shader
    /// Graph alpha/discard and vertex displacement as the color pass. Separate
    /// vertex entry points supply per-vertex deformation history when available.
    pub(crate) fn build_glass_motion_pipeline(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
        state: crate::shader_graph::SgRenderState,
        deformed: bool,
        reset: bool,
    ) -> RenderPipeline {
        let vs = match (deformed, reset) {
            (false, _) => "vs_glass",
            (true, false) => "vs_glass_deform_motion",
            (true, true) => "vs_glass_deform_motion_reset",
        };
        let buffers = if deformed {
            vec![
                Some(vertex_layout()),
                Some(crate::deformable_gpu::previous_position_vertex_layout()),
            ]
        } else {
            vec![Some(vertex_layout())]
        };
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[Some(&self.bgl_frame), Some(&self.bgl_glass_sg)],
            immediate_size: 0,
        });
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some(&format!("{label} transparent motion {vs}")),
            layout: Some(&layout),
            vertex: VertexState {
                module,
                entry_point: Some(vs),
                buffers: &buffers,
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module,
                entry_point: Some("fs_glass_motion"),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::Rgba16Float,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState {
                cull_mode: sg_cull_mode(state.cull),
                ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Weighted blended OIT pipeline for Alpha/Additive glass. Replace
    /// variants stay on the globally sorted transparency path because
    /// refraction samples the frozen scene and cannot be accumulated.
    pub(crate) fn build_glass_oit_pipeline(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
        state: crate::shader_graph::SgRenderState,
    ) -> Option<RenderPipeline> {
        let entry_point = match state.blend {
            crate::shader_graph::SgBlend::Replace => return None,
            crate::shader_graph::SgBlend::Alpha => "fs_glass_oit_alpha",
            crate::shader_graph::SgBlend::Additive => "fs_glass_oit_additive",
        };
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(&format!("{label} oit layout")),
            bind_group_layouts: &[Some(&self.bgl_frame), Some(&self.bgl_glass_sg)],
            immediate_size: 0,
        });
        let additive = Some(BlendState {
            color: BlendComponent {
                src_factor: BlendFactor::One,
                dst_factor: BlendFactor::One,
                operation: BlendOperation::Add,
            },
            alpha: BlendComponent {
                src_factor: BlendFactor::One,
                dst_factor: BlendFactor::One,
                operation: BlendOperation::Add,
            },
        });
        let reveal = Some(BlendState {
            color: BlendComponent {
                src_factor: BlendFactor::Zero,
                dst_factor: BlendFactor::OneMinusSrcAlpha,
                operation: BlendOperation::Add,
            },
            alpha: BlendComponent {
                src_factor: BlendFactor::Zero,
                dst_factor: BlendFactor::OneMinusSrcAlpha,
                operation: BlendOperation::Add,
            },
        });
        Some(device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some(&format!("{label} weighted oit")),
            layout: Some(&layout),
            vertex: VertexState {
                module,
                entry_point: Some("vs_glass"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module,
                entry_point: Some(entry_point),
                targets: &[
                    Some(ColorTargetState {
                        format: TextureFormat::Rgba16Float,
                        blend: additive,
                        write_mask: ColorWrites::ALL,
                    }),
                    Some(ColorTargetState {
                        format: TextureFormat::Rgba16Float,
                        blend: reveal,
                        write_mask: ColorWrites::ALL,
                    }),
                    Some(ColorTargetState {
                        format: TextureFormat::Rgba16Float,
                        blend: additive,
                        write_mask: ColorWrites::ALL,
                    }),
                ],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState {
                cull_mode: sg_cull_mode(state.cull),
                ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        }))
    }

    /// Glass-depth: same vertex module, writing only TransparentDepth.
    /// Fullscreen CompositeDepth is resolved separately. Layout —
    /// полный glass_sg: вершина читает instances/cull (группа 1).
    pub(crate) fn build_glass_depth_pipeline(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
        state: crate::shader_graph::SgRenderState,
    ) -> RenderPipeline {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[Some(&self.bgl_frame), Some(&self.bgl_glass_sg)],
            immediate_size: 0,
        });
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some(&format!("{label} glass depth")),
            layout: Some(&layout),
            vertex: VertexState {
                module,
                entry_point: Some("vs_glass"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module,
                entry_point: Some("fs_glass_depth"),
                targets: &[],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState {
                cull_mode: sg_cull_mode(state.cull),
                ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                // LessEqual: совпадающая глубина слоёв одной панели не
                // моргает; ближнее стекло перекрывает дальнее.
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Post: fullscreen-пайплайн цепочки пост-стека, лейаут
    /// [bgl_frame, bgl_sg_post] (vs_fullscreen приходит из common.wgsl).
    pub(crate) fn build_post_pipeline(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
    ) -> RenderPipeline {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[Some(&self.bgl_frame), Some(&self.bgl_sg_post)],
            immediate_size: 0,
        });
        let targets = [Some(ColorTargetState {
            format: gbuffer_spec::light_buffer_format(),
            blend: None,
            write_mask: ColorWrites::ALL,
        })];
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some(&format!("{label} post")),
            layout: Some(&layout),
            vertex: VertexState {
                module,
                entry_point: Some("vs_fullscreen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module,
                entry_point: Some("fs_post"),
                targets: &targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Sky-бейк: тот же fullscreen-контракт, что у пост-пайплайна (лейаут
    /// [bgl_frame, bgl_sg_post]), но entry шаблона sky_graph.wgsl. Таргет —
    /// ВСЕГДА RGBA16F: бейк идёт в sky_env-текстуру (equirect-окружение),
    /// а не в HDR-цепочку сцены (light_buffer_format — выбор формата
    /// сцены, к sky_env отношения не имеет).
    pub(crate) fn build_sky_bake_pipeline(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
    ) -> RenderPipeline {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[Some(&self.bgl_frame), Some(&self.bgl_sg_post)],
            immediate_size: 0,
        });
        let targets = [Some(ColorTargetState {
            format: TextureFormat::Rgba16Float,
            blend: None,
            write_mask: ColorWrites::ALL,
        })];
        device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some(&format!("{label} sky bake")),
            layout: Some(&layout),
            vertex: VertexState {
                module,
                entry_point: Some("vs_fullscreen"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module,
                entry_point: Some("fs_sky_graph"),
                targets: &targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Compute: пайплайн стека сцены, лейаут [bgl_frame_compute, bgl_sg_compute].
    pub(crate) fn build_compute_pipeline(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
    ) -> ComputePipeline {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[Some(&self.bgl_frame_compute), Some(&self.bgl_sg_compute)],
            immediate_size: 0,
        });
        device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some(&format!("{label} compute")),
            layout: Some(&layout),
            module,
            entry_point: Some("cs_main"),
            compilation_options: Default::default(),
            cache: None,
        })
    }

    /// Upload each distinct geometric payload only once. An instance still
    /// references its original MeshId, so transforms, material overrides,
    /// ray tracing, sections and collision metadata remain independent.
    ///
    /// An asset reimport/paint changes generation and triggers a new content
    /// lookup: the edited mesh gets new buffers, while unchanged linked
    /// instances continue using their original shared allocation.
    pub fn ensure_meshes(&mut self, device: &Device, library: &MeshLibrary) -> (usize, u64) {
        // Scene switches can reduce the mesh library. Reclaim old GPU
        // handles and fingerprints instead of retaining the high-water mark
        // of every scene opened by the editor.
        let live_count = library.len();
        if self.mesh_gens.len() > live_count {
            self.meshes.retain(|id, _| (id.0 as usize) < live_count);
            self.mesh_gens.retain(|id, _| (id.0 as usize) < live_count);
            self.mesh_geometry_fingerprints
                .retain(|id, _| (id.0 as usize) < live_count);
            self.gpu_intern_candidates.retain(|_, ids| {
                ids.retain(|id| (id.0 as usize) < live_count);
                !ids.is_empty()
            });
        }
        self.ensure_mesh_ids(device, library, (0..live_count).map(|i| MeshId(i as u32)))
    }

    /// Fine-grained reimport path: a change to one mesh only visits its ID.
    /// Callers must use the full path if a library shrinks or switches lineage.
    pub fn ensure_meshes_subset(
        &mut self,
        device: &Device,
        library: &MeshLibrary,
        dirty: &[MeshId],
    ) -> (usize, u64) {
        self.ensure_mesh_ids(device, library, dirty.iter().copied())
    }

    fn ensure_mesh_ids(
        &mut self,
        device: &Device,
        library: &MeshLibrary,
        ids: impl IntoIterator<Item = MeshId>,
    ) -> (usize, u64) {
        let mut updated = 0;
        let mut uploaded_bytes = 0u64;
        for id in ids {
            if id.0 as usize >= library.len() {
                continue;
            }
            let asset = library.asset(id);
            if self.mesh_gens.get(&id).copied() == Some(asset.generation) {
                continue;
            }

            // A stable content hash is only computed when a mesh generation
            // changes, never for every grass/tree instance or every frame.
            let fingerprint = asset.gpu_geometry_fingerprint();
            let shared = self
                .gpu_intern_candidates
                .get(&fingerprint)
                .and_then(|candidates| {
                    candidates.iter().copied().find_map(|other| {
                        if other == id
                            || self.mesh_gens.get(&other).copied()
                                != library.try_asset(other).map(|a| a.generation)
                        {
                            return None;
                        }
                        let other_asset = library.try_asset(other)?;
                        if !asset.same_gpu_geometry(other_asset) {
                            return None; // defend against content-hash collisions
                        }
                        self.meshes.get(&other).cloned()
                    })
                });

            let (gpu, reused) = match shared {
                Some(gpu) => (gpu, true),
                None => {
                    let built = match &asset.skin {
                        // Skin buffers include JOINTS/WEIGHTS; skeleton/clip
                        // state remains per-entity, not shared through this.
                        Some(skin) => {
                            asset
                                .cpu
                                .build_skinned(skin, device, &format!("mesh {}", asset.name))
                        }
                        None if asset.lods.is_empty() => {
                            asset.cpu.build(device, &format!("mesh {}", asset.name))
                        }
                        None => CpuMesh::build_with_lods(
                            &asset.cpu,
                            &asset.lods,
                            device,
                            &format!("mesh {}", asset.name),
                        ),
                    };
                    uploaded_bytes = uploaded_bytes.saturating_add(
                        built
                            .vertex_buffer
                            .size()
                            .saturating_add(built.index_buffer.size())
                            .saturating_add(built.edge_buffer.size())
                            .saturating_add(
                                built.skin_buffer.as_ref().map_or(0, wgpu::Buffer::size),
                            ),
                    );
                    (std::sync::Arc::new(built), false)
                }
            };
            // Remove the previous lookup entry when this MeshId changes
            // content, or a hot-reload could match a stale old candidate.
            if let Some(old) = self.mesh_geometry_fingerprints.insert(id, fingerprint) {
                let empty = if let Some(candidates) = self.gpu_intern_candidates.get_mut(&old) {
                    candidates.retain(|candidate| *candidate != id);
                    candidates.is_empty()
                } else {
                    false
                };
                if empty {
                    self.gpu_intern_candidates.remove(&old);
                }
            }
            self.gpu_intern_candidates
                .entry(fingerprint)
                .or_default()
                .push(id);
            self.meshes.insert(id, gpu);
            self.mesh_gens.insert(id, asset.generation);
            updated += 1;
            if reused {
                log::debug!(
                    "mesh {} shares GPU geometry with an existing mesh",
                    asset.name
                );
            }
        }
        (updated, uploaded_bytes)
    }

    /// GPU-буферы меша (к моменту пассов `ensure_meshes` уже отработал).
    pub fn mesh(&self, id: MeshId) -> &GpuMesh {
        self.deformable_gpu.mesh(id).unwrap_or(&self.meshes[&id])
    }

    /// Вариант без паники: меши заливаются лениво по плану кадра —
    /// инстанс с cast_shadows может ссылаться на меш вне плана (тени
    /// зеркала, Э4, идут по инстансам, а не по draw-листам).
    pub fn mesh_opt(&self, id: MeshId) -> Option<&GpuMesh> {
        self.deformable_gpu
            .mesh(id)
            .or_else(|| self.meshes.get(&id).map(std::sync::Arc::as_ref))
    }

    /// Deformable solver positions and fracture topology are final. Never
    /// let a stale material-tessellation buffer override their GPU mesh in
    /// Forward, glass-depth, shadow, G-Buffer or auxiliary raster passes.
    pub(crate) fn tess_state(&self, id: MeshId) -> Option<&super::frame_types::TessGpuState> {
        if self.deformable_gpu.is_registered(id) {
            return None;
        }
        self.tess_states.get(&id)
    }

    /// Мутабельное состояние тесселяции (стадия tessellate помечает заполненным).
    pub(crate) fn tess_state_mut(
        &mut self,
        id: MeshId,
    ) -> Option<&mut super::frame_types::TessGpuState> {
        self.tess_states.get_mut(&id)
    }

    /// Задания тесселяции кадра. `stage1` — число тредов стадии 1
    /// (pending или dynamic-режим; 0 — не трогаем), `stage2` — тредов
    /// стадии 2 (пока проксимити-активна; 0 — выключена). Треды =
    /// index_count/3 — один на суб-треугольник.
    pub fn tess_jobs(&self) -> Vec<(MeshId, u64, u64)> {
        self.tess_states
            .iter()
            // The solver has already produced the final mesh. Dispatching
            // material tessellation here wastes GPU time and risks using
            // mismatched vertex/index counts after a cloth tear.
            .filter(|(id, _)| !self.deformable_gpu.is_registered(**id))
            .filter(|(_, st)| {
                st.pending
                    || st.settings.mode == crate::tess::TessMode::Dynamic
                    || (st.factor2 > 0 && st.stage2_active)
            })
            .map(|(id, st)| {
                let stage1 = if st.pending || st.settings.mode == crate::tess::TessMode::Dynamic {
                    st.index_count / 3
                } else {
                    0
                };
                let stage2 = if st.factor2 > 0 && st.stage2_active {
                    st.index2_count / 3
                } else {
                    0
                };
                (*id, stage1, stage2)
            })
            .collect()
    }

    /// Заливает слои equirect-окружений (SG26f) по сменившимся ключам.
    /// Массив фиксированный — write_texture по слою, пересборка групп не
    /// нужна. Слои сверх ёмкости игнорируются (приложение предупреждает).
    pub fn ensure_sg_envs(
        &mut self,
        queue: &Queue,
        layers: &[crate::snapshot::SgEnvLayerSnapshot],
    ) {
        // Первый звонок: занулить весь массив (new() без queue — здесь он
        // есть), иначе незапечённые слои читают неинициализированную память.
        if !self.sg_env_zeroed {
            let zeros = vec![
                0u8;
                (crate::textures::SG_ENV_WIDTH
                    * crate::textures::SG_ENV_HEIGHT
                    * 8 // RGBA f16 — 8 байт на пиксель
                    * crate::textures::SG_ENV_LAYERS as u32) as usize
            ];
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.sg_env_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &zeros,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(crate::textures::SG_ENV_WIDTH * 8),
                    rows_per_image: Some(crate::textures::SG_ENV_HEIGHT),
                },
                Extent3d {
                    width: crate::textures::SG_ENV_WIDTH,
                    height: crate::textures::SG_ENV_HEIGHT,
                    depth_or_array_layers: crate::textures::SG_ENV_LAYERS as u32,
                },
            );
            self.sg_env_zeroed = true;
        }
        for (i, env) in layers
            .iter()
            .enumerate()
            .take(crate::textures::SG_ENV_LAYERS)
        {
            if env.key == 0 || env.key == self.sg_env_keys[i] {
                continue;
            }
            if env.width != crate::textures::SG_ENV_WIDTH
                || env.height != crate::textures::SG_ENV_HEIGHT
            {
                log::warn!(
                    "sg env слой {i}: {}×{}, ожидалось {}×{} — пропуск",
                    env.width,
                    env.height,
                    crate::textures::SG_ENV_WIDTH,
                    crate::textures::SG_ENV_HEIGHT
                );
                continue;
            }
            // RGBA f16 — 8 байт на пиксель, row-major без паддинга.
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.sg_env_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: 0,
                        z: i as u32,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &env.rgba_f16,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(env.width * 8),
                    rows_per_image: Some(env.height),
                },
                Extent3d {
                    width: env.width,
                    height: env.height,
                    depth_or_array_layers: 1,
                },
            );
            self.sg_env_keys[i] = env.key;
        }
    }

    /// View env для sky-группы: бейк sky-графа в режиме «Шейдер-граф»,
    /// иначе сырой HDRI/1×1-плейсхолдер. ЕДИНАЯ точка выбора —
    /// rebuild_rt_groups при ресайзе таргетов обязан биндить то же, что
    /// ensure_sky_env: иначе после смены размера/масштаба рендера небо
    /// молча отдавалось сырому HDRI в режиме графа (2026-11-13).
    fn sky_env_binding(&self) -> &wgpu::TextureView {
        if self.sky_group_bake {
            self.sky_bake_view
                .as_ref()
                .expect("sky group: бейк не создан — ensure_sky_bake раньше ensure_sky_env")
        } else {
            &self.sky_env_view
        }
    }

    /// HDRI-небо (sky-пасс): смена ключа снапшота — заливка equirect
    /// rgba16float полного разрешения и пересбор sky-группы. None →
    /// ключ 0: текстура остаётся с прошлого env (кадрируется frame.sky.x),
    /// группа не трогается. `bake` — режим sky-графа: группа биндит бейк
    /// (ensure_sky_bake обязан пройти раньше), env-ключ игнорируется.
    pub fn ensure_sky_env(
        &mut self,
        device: &Device,
        queue: &Queue,
        env: Option<&crate::snapshot::SkyEnvSnapshot>,
        bake: bool,
    ) {
        let key = env.map_or(0, |e| e.key);
        if key == self.sky_env_key && bake == self.sky_group_bake {
            return;
        }
        if let Some(env) = env {
            let size = Extent3d {
                width: env.width,
                height: env.height,
                depth_or_array_layers: 1,
            };
            self.sky_env_tex = device.create_texture(&TextureDescriptor {
                label: Some("sky env"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba16Float,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            });
            // RGBA f16 — 8 байт на пиксель, row-major без паддинга.
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.sky_env_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &env.rgba_f16,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(env.width * 8),
                    rows_per_image: Some(env.height),
                },
                size,
            );
            self.sky_env_view = self
                .sky_env_tex
                .create_view(&TextureViewDescriptor::default());
        }
        self.sky_env_key = key;
        self.sky_group_bake = bake;
        self.groups.sky = Self::build_sky_group(
            device,
            &self.bgl_sky,
            &self.rt.depth,
            self.sky_env_binding(),
            &self.linear_sampler,
        );
        // Источник радианса бейка IBL — тот же вью, что у sky-группы:
        // пересобираем вместе, иначе после смены HDRI/sky-графа отражения
        // молча остались бы на старом небе (инвариант sky_env_binding).
        self.env_spec_group = Self::build_env_spec_group(
            device,
            &self.bgl_env_spec,
            self.sky_env_binding(),
            &self.linear_sampler,
            &self.env_spec_mip_views,
            &self.brdf_lut_view,
        );
    }

    /// Текстуры тумана (шум + карта высот): пересоздают R8Unorm-текстуры
    /// и view при смене ключей и пересобирают fog scatter group (группа
    /// биндит оба view). None — возврат к 1×1 плейсхолдерам (шум даёт
    /// множитель 1, рельеф/маска реки отключены флагом в uniform).
    pub fn ensure_fog_textures(
        &mut self,
        device: &Device,
        queue: &Queue,
        noise: Option<&crate::snapshot::FogNoiseSnapshot>,
        heightmap: Option<&crate::snapshot::FogNoiseSnapshot>,
    ) {
        let noise_key = noise.map_or(0, |n| n.key);
        let hm_key = heightmap.map_or(0, |n| n.key);
        if noise_key == self.fog_noise_key && hm_key == self.fog_heightmap_key {
            return;
        }
        if let Some(n) = noise {
            self.fog_noise_tex = upload_fog_tex(device, queue, "fog noise", n);
            self.fog_noise_view = self
                .fog_noise_tex
                .create_view(&TextureViewDescriptor::default());
        } else {
            self.fog_noise_view = self.fog_noise_placeholder_view.clone();
        }
        if let Some(n) = heightmap {
            self.fog_heightmap_tex = upload_fog_tex(device, queue, "fog heightmap", n);
            self.fog_heightmap_view = self
                .fog_heightmap_tex
                .create_view(&TextureViewDescriptor::default());
        } else {
            self.fog_heightmap_view = self.fog_heightmap_placeholder_view.clone();
        }
        self.fog_noise_key = noise_key;
        self.fog_heightmap_key = hm_key;
        // Обе scatter-группы (ping-pong in/out, см. groups.rs): смена
        // текстур шума/карты затрагивает их обе.
        let bgl = &self.bgl_fog_scatter;
        let volumes_buf = &self.fog_volumes_buffer;
        let params_buf = &self.fog_params_buffer;
        let mk = |out: &TextureView, hist: &TextureView| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("fog scatter group"),
                layout: bgl,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(out),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(&self.shadow_atlas_view),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(&self.comparison_sampler),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: volumes_buf.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: BindingResource::TextureView(&self.point_shadow_atlas_view),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: params_buf.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 6,
                        resource: BindingResource::TextureView(&self.fog_noise_view),
                    },
                    BindGroupEntry {
                        binding: 7,
                        resource: BindingResource::Sampler(&self.linear_sampler),
                    },
                    BindGroupEntry {
                        binding: 8,
                        resource: BindingResource::TextureView(&self.fog_heightmap_view),
                    },
                    BindGroupEntry {
                        binding: 9,
                        resource: BindingResource::Sampler(&self.material_sampler_clamp),
                    },
                    // История: паритетный том прошлого кадра.
                    BindGroupEntry {
                        binding: 10,
                        resource: BindingResource::TextureView(hist),
                    },
                    BindGroupEntry {
                        binding: 11,
                        resource: BindingResource::Sampler(&self.material_sampler_clamp),
                    },
                ],
            })
        };
        self.groups.fog_scatter = [
            mk(&self.fog_volume_view_a, &self.fog_volume_view_b),
            mk(&self.fog_volume_view_b, &self.fog_volume_view_a),
        ];
    }

    /// Equirect-бейк sky-графа: 2048×1024 rgba16float, приёмник пасса бейка
    /// и env-текстура sky-пасса. Создаётся один раз, содержимое перезаписывает
    /// пасс бейка каждый кадр (анимированные графы — живьём).
    pub fn ensure_sky_bake(&mut self, device: &Device) {
        if self.sky_bake_tex.is_some() {
            return;
        }
        let tex = device.create_texture(&TextureDescriptor {
            label: Some("sky graph bake"),
            size: Extent3d {
                width: SKY_BAKE_WIDTH,
                height: SKY_BAKE_HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::TEXTURE_BINDING
                | TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        self.sky_bake_view = Some(tex.create_view(&TextureViewDescriptor::default()));
        self.sky_bake_tex = Some(tex);
    }

    /// Sky-группа: глубина (ручное перекрытие) + env equirect + сэмплер.
    pub(crate) fn build_sky_group(
        device: &Device,
        layout: &BindGroupLayout,
        depth: &TextureView,
        env: &TextureView,
        linear: &Sampler,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("sky group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(depth),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(env),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        })
    }

    /// Группа бейка спекулярного IBL (env_spec_bake.wgsl): источник —
    /// тот же env-вью, что у sky-группы (`sky_env_binding`), далее мипы
    /// кубмапы storage (вью на уровень, 6 слоёв) + BRDF LUT storage.
    pub(crate) fn build_env_spec_group(
        device: &Device,
        layout: &BindGroupLayout,
        env: &TextureView,
        linear: &Sampler,
        env_spec_mips: &[TextureView; ENV_SPEC_MIPS as usize],
        brdf_lut: &TextureView,
    ) -> BindGroup {
        let mut entries = vec![
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(env),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::Sampler(linear),
            },
        ];
        for (mip, view) in env_spec_mips.iter().enumerate() {
            entries.push(BindGroupEntry {
                binding: 2 + mip as u32,
                resource: BindingResource::TextureView(view),
            });
        }
        entries.push(BindGroupEntry {
            binding: 2 + ENV_SPEC_MIPS,
            resource: BindingResource::TextureView(brdf_lut),
        });
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("env spec bake group"),
            layout,
            entries: &entries,
        })
    }

    /// Ленивая заливка слоёв текстурных массивов из библиотек снапшота
    /// (этап 7b; data-библиотека — 44b): слой = индекс записи (0 — белый,
    /// заливается как прочие). Рост библиотеки сверх ёмкости пересоздаёт
    /// массив (кап снят, верх — лимит устройства на texture array).
    /// Реимпорт (этап 15c): выросло поколение слоя — слой перезаливается.
    /// Rebind every surface and shadow group after a native descriptor buffer
    /// grows or a physical pool TextureView is recreated. A texture reimport
    /// that reuses its current layer never calls this path.
    fn rebind_native_material_groups(&mut self, device: &Device) {
        if !self.gpu_texture_descriptors.material_enabled() {
            return;
        }
        let native = &self.gpu_texture_descriptors;
        self.frame_group_compute = Self::build_frame_compute_group(
            device,
            &self.bgl_frame_compute,
            &self.frame_buffer,
            &self.lights_buffer,
            &self.post_params_buffer,
            &self.material_tex_view,
            &self.material_data_tex_view,
            &self.material_sampler,
            native,
        );
        self.frame_group = Self::build_frame_group(
            device,
            &self.bgl_frame,
            &self.frame_buffer,
            &self.lights_buffer,
            &self.cluster_buffer,
            &self.material_tex_view,
            &self.material_sampler,
            &self.post_params_buffer,
            &self.material_data_tex_view,
            &self.material_sampler_clamp,
            native,
        );
        self.planar_frame_group = Self::build_frame_group(
            device,
            &self.bgl_frame,
            &self.planar_frame_buffer,
            &self.lights_buffer,
            &self.cluster_buffer,
            &self.material_tex_view,
            &self.material_sampler,
            &self.post_params_buffer,
            &self.material_data_tex_view,
            &self.material_sampler_clamp,
            native,
        );
        self.probe_frame_groups = self
            .probe_frame_buffers
            .iter()
            .map(|buffer| {
                Self::build_frame_group(
                    device,
                    &self.bgl_frame,
                    buffer,
                    &self.lights_buffer,
                    &self.cluster_buffer,
                    &self.material_tex_view,
                    &self.material_sampler,
                    &self.post_params_buffer,
                    &self.material_data_tex_view,
                    &self.material_sampler_clamp,
                    native,
                )
            })
            .collect();
        self.shadow_vp_groups = self
            .shadow_vp_buffers
            .iter()
            .enumerate()
            .map(|(i, buffer)| {
                Self::build_shadow_vp_group(
                    device,
                    &self.bgl_shadow_vp,
                    buffer,
                    0,
                    &self.shadow_mesh_ids,
                    &self.shadow_cull_buffer,
                    &self.material_tex_view,
                    &self.material_sampler,
                    &self.shadow_time_buffer,
                    &self.blue_noise_view,
                    self.shadow_cull_binding_words,
                    i,
                    native,
                )
            })
            .collect();
        self.point_face_vp_groups = (0..POINT_FACE_TOTAL)
            .map(|i| {
                Self::build_shadow_vp_group(
                    device,
                    &self.bgl_shadow_vp,
                    &self.point_face_vp_buffer,
                    (i as u64) * UNIFORM_SLOT_BYTES,
                    &self.point_face_ids,
                    &self.shadow_cull_buffer,
                    &self.material_tex_view,
                    &self.material_sampler,
                    &self.shadow_time_buffer,
                    &self.blue_noise_view,
                    self.shadow_cull_binding_words,
                    i,
                    native,
                )
            })
            .collect();
        self.planar_shadow_vp_groups = std::array::from_fn(|cascade| {
            Self::build_shadow_vp_group(
                device,
                &self.bgl_shadow_vp,
                &self.planar_shadow_vp_buffer,
                cascade as u64 * UNIFORM_SLOT_BYTES,
                &self.planar_shadow_sel,
                &self.planar_shadow_list,
                &self.material_tex_view,
                &self.material_sampler,
                &self.shadow_time_buffer,
                &self.blue_noise_view,
                SHADOW_LIST_CAP,
                cascade,
                native,
            )
        });
        self.rebuild_shadow_sg_vp_groups(device);
        self.rebind_material_post_groups(device);
    }

    pub fn ensure_textures(
        &mut self,
        device: &Device,
        queue: &Queue,
        library: &crate::textures::TextureLibrary,
        data_library: &crate::textures::TextureLibrary,
    ) -> (usize, usize, u64, u32) {
        let max_layers = device.limits().max_texture_array_layers;
        // Native pools and logical descriptors must be resolved *before*
        // allocating RGBA compatibility arrays. Only unsupported textures
        // receive a tightly packed physical fallback layer.
        let compact = self.gpu_texture_descriptors.material_enabled();
        let old_fallback = |role: TextureRole, count: usize| -> Vec<Option<u32>> {
            (0..count)
                .map(|index| {
                    self.gpu_texture_descriptors
                        .descriptor(role, index as u32)
                        .and_then(|d| (d.slot_plus_one == 0).then_some(d.layer))
                })
                .collect()
        };
        let old_color_fallback = compact.then(|| old_fallback(TextureRole::Color, library.len()));
        let old_data_fallback =
            compact.then(|| old_fallback(TextureRole::Data, data_library.len()));
        // Phase A: metadata-only pool membership and native slot arbitration.
        let (selected_color, selected_data);
        let addressable_native = compact || self.gpu_texture_descriptors.native_enabled();
        let native = if addressable_native {
            self.physical_texture_pools
                .plan(device, queue, library, data_library);
            (selected_color, selected_data) = self.gpu_texture_descriptors.plan_slots(
                &self.physical_texture_pools,
                library.len(),
                data_library.len(),
            );
            self.physical_texture_pools.commit_selected(
                device,
                queue,
                library,
                data_library,
                &selected_color,
                &selected_data,
            )
        } else {
            (selected_color, selected_data) = (Vec::new(), Vec::new());
            Default::default()
        };
        let initial_descriptors = self.gpu_texture_descriptors.sync(
            device,
            queue,
            &self.physical_texture_pools,
            library.len(),
            data_library.len(),
            &self.material_tex_view,
            &self.material_data_tex_view,
            &self.material_sampler,
            false,
        );
        let color_mapping_changed = old_color_fallback.is_some_and(|previous| {
            previous
                != (0..library.len())
                    .map(|index| {
                        self.gpu_texture_descriptors
                            .descriptor(TextureRole::Color, index as u32)
                            .and_then(|d| (d.slot_plus_one == 0).then_some(d.layer))
                    })
                    .collect::<Vec<_>>()
        });
        let data_mapping_changed = old_data_fallback.is_some_and(|previous| {
            previous
                != (0..data_library.len())
                    .map(|index| {
                        self.gpu_texture_descriptors
                            .descriptor(TextureRole::Data, index as u32)
                            .and_then(|d| (d.slot_plus_one == 0).then_some(d.layer))
                    })
                    .collect::<Vec<_>>()
        });
        if color_mapping_changed {
            self.texture_gens.clear();
            self.textures_uploaded = 0;
        }
        if data_mapping_changed {
            self.data_texture_gens.clear();
            self.data_textures_uploaded = 0;
        }
        // Цветной массив (sRGB): альбедо/emissive — декод на сэмпле.
        let mut grown_color = false;
        let mut grown_data = false;
        // Preserve already resident mip chains across capacity changes. Copy
        // old array layers on GPU, then upload only the changed/new layers.
        // Old textures stay alive until the copy command is submitted.
        let mut migrations: Vec<(Texture, Texture, u32)> = Vec::new();
        let desired_color = if compact {
            (self
                .gpu_texture_descriptors
                .fallback_layer_count(TextureRole::Color) as u32)
                .max(2)
                .min(max_layers)
        } else {
            (((library.len() as u32).max(crate::textures::INITIAL_TEXTURE_LAYERS as u32) + 7) & !7)
                .min(max_layers)
        };
        // Preserve descriptor bindings across small changes; release a pool only
        // when utilisation falls below 25 percent of its allocated capacity.
        let color_resize = if compact {
            (self.material_tex_layers != desired_color).then_some(desired_color)
        } else {
            texture_pool_target_capacity(self.material_tex_layers, desired_color, max_layers)
        };
        if let Some(capacity) = color_resize {
            // Growth is geometric; a lower capacity is chosen only at <25% occupancy.
            if library.len() as u32 > max_layers {
                log::warn!(
                    "текстур {} — лимит устройства {max_layers}, лишние не попадут в рендер",
                    library.len()
                );
            }
            log::info!(
                "текстурный массив: {} → {} слоёв (рост библиотеки)",
                self.material_tex_layers,
                capacity
            );
            let old_capacity = self.material_tex_layers;
            let old_texture = std::mem::replace(
                &mut self.material_tex,
                graphon_gfx::create_texture_with_sharing(
                    device,
                    &TextureDescriptor {
                        label: Some("material textures"),
                        size: Extent3d {
                            width: crate::textures::TEXTURE_SIZE,
                            height: crate::textures::TEXTURE_SIZE,
                            depth_or_array_layers: capacity,
                        },
                        mip_level_count: crate::textures::TEXTURE_MIP_LEVELS,
                        sample_count: 1,
                        dimension: TextureDimension::D2,
                        format: TextureFormat::Rgba8UnormSrgb,
                        usage: TextureUsages::TEXTURE_BINDING
                            | TextureUsages::COPY_SRC
                            | TextureUsages::COPY_DST,
                        view_formats: &[],
                    },
                    graphon_gfx::device_has_async_compute(device),
                ),
            );
            let keep_layers =
                material_texture_migration_layers(self.textures_uploaded, old_capacity, capacity);
            if compact {
                // The logical->physical fallback map can change across
                // assets; a prefix copy would copy the wrong logical image.
                self.textures_uploaded = 0;
                self.texture_gens.clear();
            } else {
                if keep_layers > 0 {
                    migrations.push((old_texture, self.material_tex.clone(), keep_layers));
                }
                self.textures_uploaded = keep_layers as usize;
                self.texture_gens.truncate(keep_layers as usize);
            }
            self.material_tex_view = self.material_tex.create_view(&TextureViewDescriptor {
                label: Some("material textures view"),
                dimension: Some(TextureViewDimension::D2Array),
                ..Default::default()
            });
            // GPU copy retains resident layers. No CPU-side full reupload.
            self.material_tex_layers = capacity;
            grown_color = true;
        }
        // Data-массив (44b): normal/MR — ЛИНЕЙНЫЙ (rgba8unorm, без декода).
        let desired_data = if compact {
            (self
                .gpu_texture_descriptors
                .fallback_layer_count(TextureRole::Data) as u32)
                .max(2)
                .min(max_layers)
        } else {
            (((data_library.len() as u32).max(crate::textures::INITIAL_TEXTURE_LAYERS as u32) + 7)
                & !7)
                .min(max_layers)
        };
        let data_resize = if compact {
            (self.material_data_tex_layers != desired_data).then_some(desired_data)
        } else {
            texture_pool_target_capacity(self.material_data_tex_layers, desired_data, max_layers)
        };
        if let Some(capacity) = data_resize {
            if data_library.len() as u32 > max_layers {
                log::warn!(
                    "карт {} — лимит устройства {max_layers}, лишние не попадут в рендер",
                    data_library.len()
                );
            }
            log::info!(
                "data-массив карт: {} → {} слоёв (рост библиотеки)",
                self.material_data_tex_layers,
                capacity
            );
            let old_capacity = self.material_data_tex_layers;
            let old_texture = std::mem::replace(
                &mut self.material_data_tex,
                graphon_gfx::create_texture_with_sharing(
                    device,
                    &TextureDescriptor {
                        label: Some("material data textures"),
                        size: Extent3d {
                            width: crate::textures::TEXTURE_SIZE,
                            height: crate::textures::TEXTURE_SIZE,
                            depth_or_array_layers: capacity,
                        },
                        mip_level_count: crate::textures::TEXTURE_MIP_LEVELS,
                        sample_count: 1,
                        dimension: TextureDimension::D2,
                        format: TextureFormat::Rgba8Unorm,
                        usage: TextureUsages::TEXTURE_BINDING
                            | TextureUsages::COPY_SRC
                            | TextureUsages::COPY_DST,
                        view_formats: &[],
                    },
                    graphon_gfx::device_has_async_compute(device),
                ),
            );
            let keep_layers = material_texture_migration_layers(
                self.data_textures_uploaded,
                old_capacity,
                capacity,
            );
            if compact {
                self.data_textures_uploaded = 0;
                self.data_texture_gens.clear();
            } else {
                if keep_layers > 0 {
                    migrations.push((old_texture, self.material_data_tex.clone(), keep_layers));
                }
                self.data_textures_uploaded = keep_layers as usize;
                self.data_texture_gens.truncate(keep_layers as usize);
            }
            self.material_data_tex_view =
                self.material_data_tex.create_view(&TextureViewDescriptor {
                    label: Some("material data textures view"),
                    dimension: Some(TextureViewDimension::D2Array),
                    ..Default::default()
                });
            // Инвалидирует кэши бинд-групп с view (тесселяция).
            self.material_data_tex_version += 1;
            self.material_data_tex_layers = capacity;
            grown_data = true;
        }
        if grown_color || grown_data {
            // Клоны view'ов — нельзя заём &self при пересборке группы.
            let color_view = self.material_tex_view.clone();
            let data_view = self.material_data_tex_view.clone();
            self.frame_group_compute = Self::build_frame_compute_group(
                device,
                &self.bgl_frame_compute,
                &self.frame_buffer,
                &self.lights_buffer,
                &self.post_params_buffer,
                &color_view,
                &data_view,
                &self.material_sampler,
                &self.gpu_texture_descriptors,
            );
            self.frame_group = Self::build_frame_group(
                device,
                &self.bgl_frame,
                &self.frame_buffer,
                &self.lights_buffer,
                &self.cluster_buffer,
                &color_view,
                &self.material_sampler,
                &self.post_params_buffer,
                &data_view,
                &self.material_sampler_clamp,
                &self.gpu_texture_descriptors,
            );
            self.planar_frame_group = Self::build_frame_group(
                device,
                &self.bgl_frame,
                &self.planar_frame_buffer,
                &self.lights_buffer,
                &self.cluster_buffer,
                &color_view,
                &self.material_sampler,
                &self.post_params_buffer,
                &data_view,
                &self.material_sampler_clamp,
                &self.gpu_texture_descriptors,
            );
            // Группы граней захвата проб биндят те же массивы — пересборка
            // здесь же (рост библиотеки текстур).
            self.probe_frame_groups = self
                .probe_frame_buffers
                .iter()
                .map(|buf| {
                    Self::build_frame_group(
                        device,
                        &self.bgl_frame,
                        buf,
                        &self.lights_buffer,
                        &self.cluster_buffer,
                        &color_view,
                        &self.material_sampler,
                        &self.post_params_buffer,
                        &data_view,
                        &self.material_sampler_clamp,
                        &self.gpu_texture_descriptors,
                    )
                })
                .collect();
            // Post graphs reference both views; unrelated DLAA/SMAA and
            // blit descriptors remain valid across texture pool reallocations.
            self.rebind_material_post_groups(device);
            // Non-SG shadow groups reference only the color view; data-only
            // changes must not recreate their descriptors.
            if grown_color {
                // Теневые vp-группы несут view того же массива (срез альфы,
                // fs_shadow) — пересборка обязательна.
                self.shadow_vp_groups = self
                    .shadow_vp_buffers
                    .iter()
                    .enumerate()
                    .map(|(i, buffer)| {
                        Self::build_shadow_vp_group(
                            device,
                            &self.bgl_shadow_vp,
                            buffer,
                            0,
                            &self.shadow_mesh_ids,
                            &self.shadow_cull_buffer,
                            &self.material_tex_view,
                            &self.material_sampler,
                            &self.shadow_time_buffer,
                            &self.blue_noise_view,
                            self.shadow_cull_binding_words,
                            i,
                            &self.gpu_texture_descriptors,
                        )
                    })
                    .collect();
                self.point_face_vp_groups = (0..POINT_FACE_TOTAL)
                    .map(|i| {
                        Self::build_shadow_vp_group(
                            device,
                            &self.bgl_shadow_vp,
                            &self.point_face_vp_buffer,
                            (i as u64) * UNIFORM_SLOT_BYTES,
                            &self.point_face_ids,
                            &self.shadow_cull_buffer,
                            &self.material_tex_view,
                            &self.material_sampler,
                            &self.shadow_time_buffer,
                            &self.blue_noise_view,
                            self.shadow_cull_binding_words,
                            i,
                            &self.gpu_texture_descriptors,
                        )
                    })
                    .collect();
            }
            // SG shadow groups reference both the color and data views.
            self.rebuild_shadow_sg_vp_groups(device);
        }
        // A single encoder migrates both format-compatible RGBA pools. Submit
        // before the subsequent Queue::write_texture calls, otherwise staged
        // uploads of dirty layers could be overwritten by the old GPU contents.
        if !migrations.is_empty() {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("material texture pool migrate"),
            });
            for (old, new, layers) in &migrations {
                for mip in 0..crate::textures::TEXTURE_MIP_LEVELS {
                    let extent = Extent3d {
                        width: (crate::textures::TEXTURE_SIZE >> mip).max(1),
                        height: (crate::textures::TEXTURE_SIZE >> mip).max(1),
                        depth_or_array_layers: *layers,
                    };
                    encoder.copy_texture_to_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: old,
                            mip_level: mip,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::TexelCopyTextureInfo {
                            texture: new,
                            mip_level: mip,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        extent,
                    );
                }
            }
            queue.submit([encoder.finish()]);
        }
        let (color_updates, color_bytes) = Self::upload_layers(
            queue,
            library,
            &self.material_tex,
            self.material_tex_layers as usize,
            &mut self.textures_uploaded,
            &mut self.texture_gens,
            compact.then_some((&self.gpu_texture_descriptors, TextureRole::Color)),
        );
        let (data_updates, data_bytes) = Self::upload_layers(
            queue,
            data_library,
            &self.material_data_tex,
            self.material_data_tex_layers as usize,
            &mut self.data_textures_uploaded,
            &mut self.data_texture_gens,
            compact.then_some((&self.gpu_texture_descriptors, TextureRole::Data)),
        );
        let descriptors = if grown_color || grown_data {
            self.gpu_texture_descriptors.sync(
                device,
                queue,
                &self.physical_texture_pools,
                library.len(),
                data_library.len(),
                &self.material_tex_view,
                &self.material_data_tex_view,
                &self.material_sampler,
                grown_color || grown_data,
            )
        } else {
            initial_descriptors
        };
        if descriptors.bind_group_rebuilt || initial_descriptors.bind_group_rebuilt {
            self.rebind_native_material_groups(device);
        }
        if addressable_native {
            // Fallback uploads and descriptor writes are queued before retirement.
            self.physical_texture_pools
                .retire_unselected(&selected_color, &selected_data);
            self.gpu_texture_descriptors
                .acknowledge_unselected_retirement(&self.physical_texture_pools);
        }
        (
            color_updates,
            data_updates,
            color_bytes
                .saturating_add(data_bytes)
                .saturating_add(native.uploaded_bytes)
                .saturating_add(descriptors.uploaded_bytes),
            u32::from(grown_color || grown_data),
        )
    }

    /// Changed texture contents keep their original array-layer descriptor.
    /// A single hot-reloaded layer never walks unrelated texture assets.
    pub fn upload_texture_layers_subset(
        &mut self,
        device: &Device,
        queue: &Queue,
        colors: &crate::textures::TextureLibrary,
        data: &crate::textures::TextureLibrary,
        color_indices: &[usize],
        data_indices: &[usize],
    ) -> (usize, usize, u64, u32) {
        if self.gpu_texture_descriptors.material_enabled() {
            // Ordinary reimports keep their native pool slot or compact RGBA
            // fallback layer. Do not rescan or re-upload the whole library.
            // Structural changes (new slots, reshuffled fallbacks, pool views
            // or logical counts) still use the full safe remapping path.
            if self.gpu_texture_descriptors.counts() != (colors.len(), data.len()) {
                return self.ensure_textures(device, queue, colors, data);
            }
            let fallback_layers = |table: &GpuTextureDescriptorTable,
                                   role: TextureRole,
                                   ids: &[usize]|
             -> Vec<Option<u32>> {
                ids.iter()
                    .map(|&id| {
                        table
                            .descriptor(role, id as u32)
                            .and_then(|d| (d.slot_plus_one == 0).then_some(d.layer))
                    })
                    .collect()
            };
            let old_color = fallback_layers(
                &self.gpu_texture_descriptors,
                TextureRole::Color,
                color_indices,
            );
            let old_data = fallback_layers(
                &self.gpu_texture_descriptors,
                TextureRole::Data,
                data_indices,
            );
            self.physical_texture_pools.plan_dirty(
                device,
                queue,
                colors,
                data,
                color_indices,
                data_indices,
            );
            let (selected_color, selected_data) = self.gpu_texture_descriptors.plan_slots_dirty(
                &self.physical_texture_pools,
                colors.len(),
                data.len(),
                color_indices,
                data_indices,
            );
            let native = self.physical_texture_pools.commit_selected(
                device,
                queue,
                colors,
                data,
                &selected_color,
                &selected_data,
            );
            let descriptors = self.gpu_texture_descriptors.sync_dirty(
                device,
                queue,
                &self.physical_texture_pools,
                colors.len(),
                data.len(),
                color_indices,
                data_indices,
                &self.material_tex_view,
                &self.material_data_tex_view,
                &self.material_sampler,
            );
            let color_changed = old_color
                != fallback_layers(
                    &self.gpu_texture_descriptors,
                    TextureRole::Color,
                    color_indices,
                );
            let data_changed = old_data
                != fallback_layers(
                    &self.gpu_texture_descriptors,
                    TextureRole::Data,
                    data_indices,
                );
            let fallback_capacity_changed = self
                .gpu_texture_descriptors
                .fallback_layer_count(TextureRole::Color)
                .max(2)
                .min(device.limits().max_texture_array_layers as usize)
                != self.material_tex_layers as usize
                || self
                    .gpu_texture_descriptors
                    .fallback_layer_count(TextureRole::Data)
                    .max(2)
                    .min(device.limits().max_texture_array_layers as usize)
                    != self.material_data_tex_layers as usize;
            if descriptors.bind_group_rebuilt
                || color_changed
                || data_changed
                || fallback_capacity_changed
            {
                // sync_dirty may already have rebound native TextureViews.
                // Publish those views to frame/shadow groups before a second
                // full ensure sees an unchanged descriptor-table revision.
                if descriptors.bind_group_rebuilt {
                    self.rebind_native_material_groups(device);
                }
                // Force the full remap to re-upload previously resident
                // fallback slices at their NEW layers (also for untouched
                // TextureIds whose compact layers were renumbered).
                self.texture_gens.clear();
                self.textures_uploaded = 0;
                self.data_texture_gens.clear();
                self.data_textures_uploaded = 0;
                return self.ensure_textures(device, queue, colors, data);
            }
            let (color_updates, color_bytes) = Self::upload_layers_indices(
                queue,
                colors,
                &self.material_tex,
                self.material_tex_layers as usize,
                &mut self.textures_uploaded,
                &mut self.texture_gens,
                color_indices.iter().copied(),
                Some((&self.gpu_texture_descriptors, TextureRole::Color)),
            );
            let (data_updates, data_bytes) = Self::upload_layers_indices(
                queue,
                data,
                &self.material_data_tex,
                self.material_data_tex_layers as usize,
                &mut self.data_textures_uploaded,
                &mut self.data_texture_gens,
                data_indices.iter().copied(),
                Some((&self.gpu_texture_descriptors, TextureRole::Data)),
            );
            self.physical_texture_pools
                .retire_unselected(&selected_color, &selected_data);
            self.gpu_texture_descriptors
                .acknowledge_unselected_retirement(&self.physical_texture_pools);
            return (
                color_updates,
                data_updates,
                color_bytes
                    .saturating_add(data_bytes)
                    .saturating_add(native.uploaded_bytes)
                    .saturating_add(descriptors.uploaded_bytes),
                descriptors.buffer_writes,
            );
        }
        let (color_updates, color_bytes) = Self::upload_layers_indices(
            queue,
            colors,
            &self.material_tex,
            self.material_tex_layers as usize,
            &mut self.textures_uploaded,
            &mut self.texture_gens,
            color_indices.iter().copied(),
            None,
        );
        let (data_updates, data_bytes) = Self::upload_layers_indices(
            queue,
            data,
            &self.material_data_tex,
            self.material_data_tex_layers as usize,
            &mut self.data_textures_uploaded,
            &mut self.data_texture_gens,
            data_indices.iter().copied(),
            None,
        );
        let (selected_color, selected_data);
        let native = if self.gpu_texture_descriptors.native_enabled() {
            self.physical_texture_pools.plan_dirty(
                device,
                queue,
                colors,
                data,
                color_indices,
                data_indices,
            );
            (selected_color, selected_data) = self.gpu_texture_descriptors.plan_slots_dirty(
                &self.physical_texture_pools,
                colors.len(),
                data.len(),
                color_indices,
                data_indices,
            );
            self.physical_texture_pools.commit_selected(
                device,
                queue,
                colors,
                data,
                &selected_color,
                &selected_data,
            )
        } else {
            (selected_color, selected_data) = (Vec::new(), Vec::new());
            Default::default()
        };
        let descriptors = self.gpu_texture_descriptors.sync_dirty(
            device,
            queue,
            &self.physical_texture_pools,
            colors.len(),
            data.len(),
            color_indices,
            data_indices,
            &self.material_tex_view,
            &self.material_data_tex_view,
            &self.material_sampler,
        );
        if descriptors.bind_group_rebuilt {
            self.rebind_native_material_groups(device);
        }
        if self.gpu_texture_descriptors.native_enabled() {
            self.physical_texture_pools
                .retire_unselected(&selected_color, &selected_data);
            self.gpu_texture_descriptors
                .acknowledge_unselected_retirement(&self.physical_texture_pools);
        }
        (
            color_updates,
            data_updates,
            color_bytes
                .saturating_add(data_bytes)
                .saturating_add(native.uploaded_bytes)
                .saturating_add(descriptors.uploaded_bytes),
            0,
        )
    }

    /// Заливка новых/переимпортированных слоёв одного массива (общий
    /// хелпер цветной и data-библиотек, 44b).
    pub(crate) fn upload_layers(
        queue: &Queue,
        library: &crate::textures::TextureLibrary,
        texture: &Texture,
        capacity: usize,
        uploaded: &mut usize,
        gens: &mut Vec<u64>,
        compact: Option<(&GpuTextureDescriptorTable, TextureRole)>,
    ) -> (usize, u64) {
        Self::upload_layers_indices(
            queue,
            library,
            texture,
            capacity,
            uploaded,
            gens,
            0..library.len(),
            compact,
        )
    }

    fn upload_layers_indices(
        queue: &Queue,
        library: &crate::textures::TextureLibrary,
        texture: &Texture,
        capacity: usize,
        uploaded: &mut usize,
        gens: &mut Vec<u64>,
        indices: impl IntoIterator<Item = usize>,
        compact: Option<(&GpuTextureDescriptorTable, TextureRole)>,
    ) -> (usize, u64) {
        let mut updated = 0;
        let mut uploaded_bytes = 0u64;
        let count = if compact.is_some() {
            library.len()
        } else {
            library.len().min(capacity)
        };
        for i in indices {
            if i >= count {
                continue;
            }
            let physical_layer = if let Some((table, role)) = compact {
                let Some(descriptor) = table.descriptor(role, i as u32) else {
                    continue;
                };
                if descriptor.slot_plus_one != 0 || descriptor.layer as usize >= capacity {
                    continue;
                }
                descriptor.layer
            } else {
                i as u32
            };
            let gen = library.generation(i);
            let uploaded_gen = gens.get(i).copied();
            // Новый слой (выше uploaded) или реимпортированный (поколение
            // выросло) — заливаем.
            let is_new = i >= *uploaded;
            if !is_new && uploaded_gen == Some(gen) {
                continue;
            }
            let asset = library.asset(i);
            let (w0, h0) = (crate::textures::TEXTURE_SIZE, crate::textures::TEXTURE_SIZE);
            uploaded_bytes = uploaded_bytes.saturating_add(Self::write_layer_level(
                queue,
                texture,
                physical_layer,
                0,
                w0,
                h0,
                &asset.rgba,
            ));
            for (mi, mip) in asset.mips.iter().enumerate() {
                let w = w0 >> (mi + 1);
                let h = h0 >> (mi + 1);
                uploaded_bytes = uploaded_bytes.saturating_add(Self::write_layer_level(
                    queue,
                    texture,
                    physical_layer,
                    mi as u32 + 1,
                    w,
                    h,
                    mip,
                ));
            }
            record_texture_upload_generation(gens, i, gen);
            updated += 1;
        }
        *uploaded = (*uploaded).max(count);
        (updated, uploaded_bytes)
    }

    /// Upload one tightly packed RGBA8 mip. Unlike copy_buffer_to_texture,
    /// Queue::write_texture accepts unaligned bytes_per_row and internally
    /// stages any required backend alignment. Do not allocate a padded
    /// 256-byte-row copy for every small mip.
    pub(crate) fn write_layer_level(
        queue: &Queue,
        texture: &Texture,
        layer: u32,
        level: u32,
        w: u32,
        h: u32,
        rgba: &[u8],
    ) -> u64 {
        debug_assert_eq!(rgba.len(), (w as usize) * (h as usize) * 4);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: level,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: layer,
                },
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        rgba.len() as u64
    }

    /// Сетка редактора (этап 24a): рост вершинного буфера под кадр.
    /// Прирост округляется до 64 Ki f32 — пересоздание не каждый кадр.
    pub fn ensure_grid_capacity(&mut self, device: &Device, floats: u64) {
        if floats <= self.grid_vertex_capacity {
            return;
        }
        let block = 64 * 1024;
        let capacity = (floats + block - 1) & !(block - 1);
        log::info!(
            "буфер сетки: {} → {} f32",
            self.grid_vertex_capacity,
            capacity
        );
        self.grid_vertex_capacity = capacity;
        self.grid_vertex_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("editor grid lines"),
            size: capacity * 4,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
    }

    /// Вспышка поверхности: рост вершинного буфера под ассет (тот же шаг,
    /// что у сетки — пересоздание разовое, буфер живёт до конца вспышки).
    pub fn ensure_surface_flash_capacity(&mut self, device: &Device, floats: u64) {
        if floats <= self.surface_flash_vertex_capacity {
            return;
        }
        let block = 64 * 1024;
        let capacity = (floats + block - 1) & !(block - 1);
        log::info!(
            "буфер вспышки поверхности: {} → {} f32",
            self.surface_flash_vertex_capacity,
            capacity
        );
        self.surface_flash_vertex_capacity = capacity;
        self.surface_flash_vertex_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("surface flash verts"),
            size: capacity * 4,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
    }

    /// Мировые канвасы (волна 4.15): догнать текстуры/VB/IB/группы до числа
    /// канвасов снапшота. Ленивый рост без усадки. Клип-VB — 256 Б на квад;
    /// бейк-VB/IB — пара НА КАНВАС (write_buffer между draw'ами одного
    /// энкодера виден только после сабмита — буферы обязаны быть личными);
    /// группы квадов — за всеми текстурами бейка.

    pub fn ensure_particle_capacity(&mut self, device: &Device, records: u64) {
        if records <= self.particle_capacity {
            return;
        }
        // Округление до 256 записей — пересоздание не на каждую систему.
        let capacity = (records + 255) & !255;
        log::info!(
            "буфер частиц: {} → {} записей (рост сцены)",
            self.particle_capacity,
            capacity
        );
        self.particle_capacity = capacity;
        self.particle_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("particles storage"),
            size: particle_buffer_size(capacity),
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.groups.particles = Self::build_particles_group(
            device,
            &self.bgl_particles,
            &self.particle_buffer,
            &self.particle_params_buffer,
            &self.graph_params_buffer,
            &self.rt,
        );
    }
}
