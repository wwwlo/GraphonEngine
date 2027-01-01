//! Рантайм-фаза ensure_*: ёмкости, варианты поверхностей, аплоады текстур/мешей (этап R2: механический вынос из resources.rs без изменения логики).
use super::frame_init::{fullscreen_vertex_state, pipeline_layout, upload_fog_tex};
use super::*;
use graphon_runtime_config::Key as RuntimeKey;

// Only shrink after sustained under-use. Crossing a LOD boundary on alternating
// frames must never recreate storage buffers or invalidate draw bindings repeatedly.
const SKIN_SHRINK_FRAMES: u16 = 120;

fn skin_capacity_step(capacity: u64, used: u64, underused: &mut u16) -> u64 {
    let used = used.max(1);
    let goal = if used <= 64 {
        used.next_power_of_two()
    } else {
        used.div_ceil(64) * 64
    };
    if goal < capacity && used <= capacity / 2 {
        *underused += 1;
        if *underused < SKIN_SHRINK_FRAMES {
            return capacity;
        }
    } else if used <= capacity {
        *underused = 0;
        return capacity;
    }
    *underused = 0;
    goal
}

impl FrameResources {
    /// Legacy dense entry point: both buffers need the same number of slots.
    #[must_use]
    pub fn ensure_skin_capacity(&mut self, device: &Device, matrices: u64) -> bool {
        self.ensure_skin_upload_capacity(
            device,
            matrices.max(self.skin_palette_buffer.size() / 64),
            matrices.max(self.prev_skin_palette_buffer.size() / 64),
        )
    }

    /// The current buffer may also carry a morph sidecar; never duplicate
    /// that reserved space in the previous-pose buffer.
    pub(crate) fn ensure_skin_upload_capacity(
        &mut self,
        device: &Device,
        current: u64,
        previous: u64,
    ) -> bool {
        let old_cur = self.skin_palette_buffer.size() / 64;
        let old_prev = self.prev_skin_palette_buffer.size() / 64;
        let limit = self.skin_slot_limit;
        let fits = current.max(previous) <= limit;
        let (cur, prev) = if fits {
            (
                skin_capacity_step(old_cur, current, &mut self.skin_underused_frames[0]).min(limit),
                skin_capacity_step(old_prev, previous, &mut self.skin_underused_frames[1])
                    .min(limit),
            )
        } else {
            // A partial pose can mix an unrelated actor's transforms or metadata.
            // One identity slot makes both tagged and dense paths safely bypass
            // deformation; no oversized buffer or partial morph tail is exposed.
            self.skin_underused_frames = [0; 2];
            if !self.skin_budget_bypassed {
                log::warn!(
                    "Skin storage budget exceeded ({current}/{previous} slots, limit {limit}); bypassing raster skin and morph deformation"
                );
            }
            (1, 1)
        };
        self.skin_budget_bypassed = !fits;
        if (cur, prev) == (old_cur, old_prev) {
            return fits;
        }
        let storage = |label, slots| {
            device.create_buffer(&BufferDescriptor {
                label: Some(label),
                size: slots * 64u64,
                usage: skin_storage_usage(),
                mapped_at_creation: false,
            })
        };
        if cur != old_cur {
            self.skin_palette_buffer = storage("skin palette", cur);
        }
        if prev != old_prev {
            self.prev_skin_palette_buffer = storage("previous skin palette", prev);
        }
        self.geometry_group = Self::build_geometry_group(
            device,
            &self.bgl_geometry,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
            &self.prev_skin_palette_buffer,
        );
        // Includes planar, capture, and notably the shadow SG group, which
        // otherwise keeps reading the old palette after a grow or shrink.
        self.rebuild_geometry_sg_group(device);
        fits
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
            &self.planar_sample_view,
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
            &self.planar_white_array,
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
            &self.planar_white_array,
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
        let candidate = graphon_gfx::create_buffer_with_sharing(
            device,
            &BufferDescriptor {
                label: Some("gi proxies"),
                size: capacity,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            },
            graphon_gfx::device_has_async_compute(device),
        );
        self.install_gi_proxy_buffer(device, candidate, capacity);
    }

    /// Validate all sections in one ordered transaction. Allocation/upload failure
    /// leaves the original bind groups usable; the caller immediately writes legacy proxies.
    pub(crate) fn upload_terrain_proxy_prefix(
        &mut self,
        device: &Device,
        queue: &wgpu::Queue,
        size: u64,
        sections: [&[u8]; 3],
        write_terrain: bool,
    ) -> Result<(), String> {
        let capacity = size.checked_add(4095).ok_or("GI arena capacity overflow")? & !4095;
        let growing = capacity > self.gi_proxy_capacity;
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let invalid = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let candidate = if growing {
            graphon_gfx::create_buffer_with_sharing(
                device,
                &BufferDescriptor {
                    label: Some("terrain + proxy arena"),
                    size: capacity,
                    usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                },
                graphon_gfx::device_has_async_compute(device),
            )
        } else {
            self.gi_proxy_buffer.clone()
        };
        let [before, terrain, after] = sections;
        queue.write_buffer(&candidate, 0, before);
        if growing || write_terrain {
            queue.write_buffer(&candidate, before.len() as u64, terrain);
        }
        queue.write_buffer(&candidate, (before.len() + terrain.len()) as u64, after);
        let errors = [
            super::hybrid_kbuffer::error_in(invalid),
            super::hybrid_kbuffer::error_in(oom),
            super::hybrid_kbuffer::error_in(internal),
        ];
        for result in errors {
            if let Some(reason) =
                result.map_err(|_| "backend did not confirm terrain allocation/upload")?
            {
                return Err(reason);
            }
        }
        if growing {
            self.install_gi_proxy_buffer(device, candidate, capacity);
        }
        Ok(())
    }

    fn install_gi_proxy_buffer(&mut self, device: &Device, buffer: wgpu::Buffer, capacity: u64) {
        self.gi_proxy_capacity = capacity;
        self.gi_proxy_buffer = buffer;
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
            self.sky_env_binding(),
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
            self.sky_env_binding(),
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
        self.rebind_planar_fwd_light(device);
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
                &self.gpu_texture_descriptors,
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
                    &self.gpu_texture_descriptors,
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
    pub(super) fn set_planar_shadow_capacity(&mut self, device: &Device, capacity: u64) {
        if capacity == self.planar_shadow_mesh_capacity {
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
        let cull_bytes = self
            .graph_draw_capacity
            .cull_buffer_size(self.cull_capacity, capacity);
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

        self.rebuild_rt_groups(device);
        self.contact_shadows
            .ensure_excluded_capacity(device, capacity);
        true
    }

    /// Allocate for the emitted frame before queuing any writes to the cull
    /// buffer. GPU descriptor offsets must remain representable as u32.
    pub(crate) fn ensure_graph_draw_capacity(
        &mut self,
        device: &Device,
        camera: usize,
        shadow: usize,
    ) -> Result<bool, String> {
        if camera <= self.graph_draw_capacity.camera && shadow <= self.graph_draw_capacity.shadow {
            return Ok(false);
        }
        let layout = self.graph_draw_capacity.reserve(
            camera,
            shadow,
            self.cull_capacity,
            self.instance_capacity,
            &device.limits(),
        )?;
        Ok(self.set_graph_draw_capacity(device, layout))
    }

    pub(crate) fn set_graph_draw_capacity(
        &mut self,
        device: &Device,
        layout: GraphDrawCapacity,
    ) -> bool {
        if layout == self.graph_draw_capacity {
            return false;
        }
        let cull_bytes = layout.cull_buffer_size(self.cull_capacity, self.instance_capacity);
        self.cull_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("expanded camera and shadow draw lists"),
            size: cull_bytes,
            usage: BufferUsages::STORAGE
                | BufferUsages::INDIRECT
                | BufferUsages::COPY_DST
                | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        self.graph_params_buffer = graphon_gfx::create_buffer_with_sharing(
            device,
            &BufferDescriptor {
                label: Some("expanded SG draw pages"),
                size: layout.pages() as u64 * SG_PARAMS_PAGE_BYTES,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
            graphon_gfx::device_has_async_compute(device),
        );
        self.graph_draw_capacity = layout;
        self.geometry_group = Self::build_geometry_group(
            device,
            &self.bgl_geometry,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.skin_palette_buffer,
            &self.prev_skin_palette_buffer,
        );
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
        self.rebuild_geometry_sg_group(device);
        self.rebuild_rt_groups(device);
        self.rebind_material_post_groups(device);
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
            size: self
                .graph_draw_capacity
                .cull_buffer_size(capacity, self.instance_capacity),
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
        if self.planar_shadow_atlas.width() > 1 {
            self.set_planar_shadow_capacity(device, capacity);
        }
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
            self.sky_env_binding(),
            &self.instances_buffer,
            &self.cull_buffer,
            &self.rt,
            &self.linear_sampler,
            &self.planar_params_buffer,
            &self.planar_sample_view,
        );
        self.rebind_planar_capture_groups(device);
        self.rebuild_glass_sg_group(device);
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
                    &self.material_sampler,
                    &self.shadow_time_buffer,
                    &self.frame_buffer,
                    &self.lights_buffer,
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
                &self.material_sampler,
                &self.shadow_time_buffer,
                &self.frame_buffer,
                &self.lights_buffer,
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
            self.shadow_cull_capacity,
            mesh_capacity,
            self.shadow_cull_slot_capacity,
            slot_capacity,
            self.shadow_cull_list_capacity,
            list_capacity,
            self.shadow_cull_binding_words,
            binding_words,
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
        self.ensure_size_with_gi_layout(
            device,
            internal,
            full,
            gi_divisor,
            self.rt.compact_gi_history,
        )
    }

    pub(crate) fn ensure_size_with_gi_layout(
        &mut self,
        device: &Device,
        internal: (u32, u32),
        full: (u32, u32),
        gi_divisor: u32,
        compact_history: bool,
    ) -> bool {
        if self.rt.size != internal
            || self.rt.full_size != full
            || self.rt.gi_divisor != gi_divisor
            || self.rt.compact_gi_history != compact_history
        {
            let had_directional_sh = self.rt.directional_sh().is_some();
            self.rt = RenderTargets::new_with_gi(
                device,
                self.target_format,
                internal,
                full,
                self.normals_mode,
                gi_divisor,
                compact_history,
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
            self.ssr_miss_dispatch
                .rebind(device, &self.rt.ssr_miss, &self.ssr_miss_buffer);
            self.pt_sample = super::transport_links::new_sample(device, internal);
            self.transport_publisher =
                super::transport_links::Publisher::new(device, &self.pt_sample, internal);
            // Накопители PT следуют размеру внутреннего кадра (сброс при
            // ресайзе допустим: счётчики обнулятся вместе с буферами).
            for (label, slot) in [
                ("pt accumulation a", &mut self.pt_accum_a),
                ("pt accumulation b", &mut self.pt_accum_b),
                ("pt second moment a", &mut self.pt_sq_a),
                ("pt second moment b", &mut self.pt_sq_b),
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
    pub(super) fn resize_legacy_planar_target(&mut self, device: &Device, size: (u32, u32)) -> bool {
        if self.planar_size == size {
            return false;
        }
        log::info!(
            "planar reflection: {:?} → {:?} (доля кадра/ресайз)",
            self.planar_size,
            size
        );
        // Keep mirror capture format independent of camera HDR, on every resize.
        let (planar_reflect_tex, planar_reflect_view, planar_reflect_mips) =
            super::render_targets::rt_texture_mips(
                device,
                "planar reflection",
                REFLECTION_CAPTURE_FORMAT,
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
            format: REFLECTION_CAPTURE_FORMAT,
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
        self.planar_size = size;
        true
    }

    fn rebuild_glass_sg_group(&mut self, device: &Device) {
        self.glass_sg_group = Self::build_glass_sg_group(
            device,
            &self.bgl_glass_sg,
            self.sky_env_binding(),
            &self.gi_proxy_buffer,
            &self.sg_preset_samplers,
            &self.instances_buffer,
            &self.cull_buffer,
            &self.rt,
            &self.linear_sampler,
            &self.graph_params_buffer,
            &self.planar_params_buffer,
            &self.planar_sample_view,
        );
    }

    /// Пересборка всех rt-групп (вынесено из ensure_size): та же операция
    /// нужна при смене размера теневого атласа (ensure_shadow_atlas).
    pub(crate) fn rebuild_rt_groups(&mut self, device: &Device) {
        self.rebind_planar_capture_groups(device);
        // SG glass samples scene color, depth and applied GI from the current RT.
        // GI quality/mode switches can replace all RTs without resizing the window.
        self.rebuild_glass_sg_group(device);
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
            self.fog_fields.views(),
            &self.planar_reflect_view,
            &self.planar_sample_view,
            &self.planar_params_buffer,
            &self.ssr_acc_params,
            &self.probe_cube_view,
            &self.probe_params_buffer,
            RtLayouts {
                light: &self.bgl_light,
                fwd_light: &self.bgl_forward_light,
                fwd_late_light: &self.bgl_forward_late_light,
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
        // The spatial fog apply group also samples the solar atlas at the eye.
        if self
            .rt
            .signal_filters
            .as_ref()
            .is_some_and(|f| f.fog.is_some())
        {
            self.rt.signal_filters = None;
        }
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
        // The reprojection bind group retains the previous normal texture view.
        self.rt.rgb_motion = None;
        self.rt.ycocg = None;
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
        let shaders = Self::create_shaders(device, self.graphics_cache.clone());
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
        let mut jobs = Vec::new();
        let mut pending = std::collections::HashMap::new();
        for &fg in frames {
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
                    let stage_key = if fg.graph.kind == SgKind::Post {
                        match fg.graph.post_stage {
                            crate::shader_graph::PostStage::HdrStack => 0,
                            crate::shader_graph::PostStage::BeforeTaa => 0x73c0_5e59_a4d2_2bf1,
                            crate::shader_graph::PostStage::BeforeFinalAa => 0x3385_11d7_9c03_770f,
                        }
                    } else {
                        0
                    };
                    (sk, fg.identity_hash ^ custom.layout_hash() ^ stage_key)
                }
            };
            let cache_key = (fg.uid, static_key);
            if pending
                .get(&cache_key)
                .or_else(|| self.variant_hashes.get(&cache_key))
                == Some(&hash)
            {
                continue;
            }
            pending.insert(cache_key, hash);
            jobs.push((cache_key, hash, fg));
        }
        if jobs.is_empty() {
            return;
        }
        let detail = RuntimeKey::CullProfileDetail.enabled();
        let batch_start = std::time::Instant::now();
        let pool = (jobs.len() > 1)
            .then(|| super::startup_compile::pool(device))
            .flatten();
        let threads = pool.map_or(1, rayon::ThreadPool::current_num_threads);
        // Keep only one replacement per worker alive before publishing. A hot
        // reload of many graphs must not double the scene's pipeline residency.
        for batch in jobs.chunks(threads) {
            let compile = |(cache_key, hash, fg): &((u64, u64), u64, &SgFrameGraph)| {
                let start = detail.then(std::time::Instant::now);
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
                if let Some(start) = start {
                    log::info!(
                        "shader_setup variant uid={:016x} static={:016x} kind={:?} ms={:.3}",
                        fg.uid,
                        cache_key.1,
                        fg.graph.kind,
                        start.elapsed().as_secs_f64() * 1000.0
                    );
                }
                (*cache_key, *hash, variant)
            };
            let results: Vec<_> = if let Some(pool) = pool {
                use rayon::prelude::*;
                pool.install(|| batch.par_iter().map(compile).collect())
            } else {
                batch.iter().map(compile).collect()
            };
            // Indexed collection preserves input order and existing slot identities.
            for (cache_key, hash, variant) in results {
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
        if detail {
            log::info!(
                "shader_setup batch jobs={} threads={} ms={:.3}",
                jobs.len(),
                threads,
                batch_start.elapsed().as_secs_f64() * 1000.0
            );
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
            if stock_pbr_cull(vi).is_some() || pending.contains(&vi) {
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
            if stock_pbr_cull(vi).is_some() || pending.contains(&vi) {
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
        let hash = Self::free_pipeline_hash(&src, &free.graph, ShaderStages::FRAGMENT);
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
                cache: self.graphics_cache.get(),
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
        let user_views = match self.sg_user_views(device, queue, &resolved, library, data_library) {
            Ok(views) => views,
            Err(e) => {
                log::error!("free light: {e}");
                self.sg_free_light = None;
                return;
            }
        };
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
                            self.free_graph_sampler(&r.resource.name),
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
                    .map(|s| {
                        Self::free_pipeline_hash(&s, &f.graph, ShaderStages::COMPUTE) == p.hash
                    })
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
            let hash = Self::free_pipeline_hash(&src, &fc.graph, ShaderStages::COMPUTE);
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
                    cache: self.graphics_cache.get(),
                });
                if let Some(e) = captured_validation_error(device, guard) {
                    log::error!("free compute[{i}]: пайплайн не собрался: {e}");
                    return;
                }
                pipeline
            };
            // Пользовательские текстуры (SG24e/П.3a): карта по именам.
            let user_views =
                match self.sg_user_views(device, queue, &resolved, library, data_library) {
                    Ok(views) => views,
                    Err(e) => {
                        log::error!("free compute[{i}]: {e}");
                        return;
                    }
                };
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
                                self.free_graph_sampler(&r.resource.name),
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

    fn free_pipeline_hash(src: &str, graph: &ShaderGraph, stage: ShaderStages) -> u64 {
        // A load-only float declaration has the same WGSL type, but cannot reuse a filterable BGL.
        crate::hash::fnv1a(src.as_bytes())
            ^ crate::sg_runtime::SgBglCache::key(&graph.resources, stage).rotate_left(17)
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
            if !matches!(
                resource.class,
                crate::shader_graph::SgResourceClass::SampledTexture
                    | crate::shader_graph::SgResourceClass::DepthTexture
            ) || resource.texture.is_empty()
            {
                continue;
            }
            uses_textures = true;
            let assignment = crate::graph_texture::GraphImageBinding::key(&resource.texture);
            if let Ok((owner, name)) = crate::graph_texture::parse_target_key(assignment) {
                use std::hash::{Hash, Hasher};
                if let Some(t) = self.material_targets.get(&(owner, name.into())) {
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    t.texture.hash(&mut h);
                    t.free_readable.hash(&mut h);
                    bytes.extend_from_slice(&h.finish().to_le_bytes());
                }
                continue;
            }
            for name in assignment
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                // Match runtime resolution priority: Color before Data.
                if let Some((_, generation)) = library.graph_asset(name) {
                    bytes.push(0);
                    bytes.extend_from_slice(&generation.to_le_bytes());
                } else if let Some((_, generation)) = data_library.graph_asset(name) {
                    bytes.push(1);
                    bytes.extend_from_slice(&generation.to_le_bytes());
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
        bytes.extend_from_slice(&self.material_data_tex_version.to_le_bytes());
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
            .retain(|(name, _), _| needed.contains(name));
    }

    /// Resolve all user bindings before creating the group. Invalid named
    /// sources must fail here, before a placeholder can enter the cache.
    pub(crate) fn sg_user_views(
        &mut self,
        device: &Device,
        queue: &Queue,
        resolved: &[crate::sg_runtime::ResolvedResource],
        library: &crate::textures::TextureLibrary,
        data_library: &crate::textures::TextureLibrary,
    ) -> Result<HashMap<String, TextureView>, String> {
        let mut out = HashMap::new();
        for r in resolved
            .iter()
            .filter(|r| r.source == crate::sg_runtime::SgResourceSource::UserTexture)
        {
            if out.contains_key(&r.resource.name) {
                continue;
            }
            use crate::graph_texture::GraphImageBinding;
            let name = GraphImageBinding::key(&r.resource.texture).trim();
            let binding = GraphImageBinding::from_resource(&r.resource)
                .ok_or_else(|| format!("invalid texture type {}", r.resource.ty))?;
            // A free user binding is exactly one texture view, not a material
            // descriptor. Never expose a raw split plane as a complete albedo.
            if name.split(';').map(str::trim).any(|n| {
                [library, data_library]
                    .iter()
                    .any(|lib| lib.graph_asset(n).is_some_and(|(a, _)| a.is_grass_plane()))
            }) {
                return Err(format!(
                    "{}: GrassGA needs material descriptor sampling, not a single Free Graph image",
                    r.resource.name
                ));
            }
            let view = if name.starts_with("target:") {
                let (owner, target_name) = crate::graph_texture::parse_target_key(name)?;
                let target = self
                    .material_targets
                    .get(&(owner, target_name.into()))
                    .filter(|t| t.free_readable)
                    .ok_or_else(|| {
                        format!("{}: no stored pre-light writer for {name}", r.resource.name)
                    })?;
                binding.check(
                    target.format,
                    TextureViewDimension::D2,
                    target.texture.sample_count(),
                    device.features(),
                )?;
                if binding.is_depth() && target.format.has_stencil_aspect() {
                    target.texture.create_view(&wgpu::TextureViewDescriptor {
                        aspect: wgpu::TextureAspect::DepthOnly,
                        ..Default::default()
                    })
                } else {
                    target.view.clone()
                }
            } else if let Some(data) = [library, data_library]
                .into_iter()
                .find_map(|lib| lib.graph_asset(name))
                .and_then(|(a, _)| a.graph_texture.as_ref())
            {
                data.view(device, queue, binding)?
            } else if binding.needs_typed_asset() {
                return Err(format!(
                    "{}: missing matching typed KTX2 or attachment: {name}",
                    r.resource.name
                ));
            } else {
                self.user_texture_view(device, queue, &r.resource, library, data_library)?
            };
            out.insert(r.resource.name.clone(), view);
        }
        Ok(out)
    }

    /// Only unassigned float bindings use the white authoring default.
    pub(crate) fn user_texture_view(
        &mut self,
        device: &Device,
        queue: &Queue,
        r: &crate::shader_graph::SgResource,
        library: &crate::textures::TextureLibrary,
        data_library: &crate::textures::TextureLibrary,
    ) -> Result<TextureView, String> {
        use crate::graph_texture::GraphImageBinding;
        let binding = GraphImageBinding::from_resource(r).ok_or("invalid user texture type")?;
        let dimension = binding.dimension;
        let name = GraphImageBinding::key(&r.texture).trim();
        if name.is_empty() {
            return Ok(self.user_white_view(device, queue, dimension));
        }
        let libraries = [
            (TextureRole::Color, library),
            (TextureRole::Data, data_library),
        ];
        if let Some((role, lib, id)) = libraries
            .into_iter()
            .find_map(|(role, lib)| Some((role, lib, lib.id_of(name)?)))
        {
            if let Some(scalar) = lib.asset(id as usize).scalar.as_ref() {
                let expected = if scalar.array {
                    TextureViewDimension::D2Array
                } else {
                    TextureViewDimension::D2
                };
                binding.check(scalar.format, expected, 1, device.features())?;
                if let Some(view) = self.physical_texture_pools.sampled_scalar_view(
                    role,
                    id,
                    lib.generation(id as usize),
                    dimension,
                    scalar.layers,
                ) {
                    return Ok(view);
                }
                return scalar.view(device, queue, dimension);
            }
        }
        let layers: Vec<_> = name.split(';').map(str::trim).collect();
        let valid = match dimension {
            TextureViewDimension::D2 => layers.len() == 1,
            TextureViewDimension::D2Array => !layers.is_empty(),
            TextureViewDimension::Cube => layers.len() == 6,
            TextureViewDimension::CubeArray => !layers.is_empty() && layers.len() % 6 == 0,
            _ => false,
        };
        if !valid || layers.len() > device.limits().max_texture_array_layers as usize {
            return Err(format!("{}: invalid layer count for {dimension:?}", r.name));
        }
        let mut sources = Vec::with_capacity(layers.len());
        for name in &layers {
            let source = libraries.into_iter().find_map(|(role, lib)| {
                let id = lib.id_of(name)?;
                Some((role, id, lib.generation(id as usize)))
            });
            let Some(source) = source else {
                return Err(format!("{}: missing texture {name}", r.name));
            };
            sources.push(source);
        }
        let assets: Vec<_> = sources
            .iter()
            .map(|&(role, id, _)| {
                let lib = if role == TextureRole::Color {
                    library
                } else {
                    data_library
                };
                (role, lib.asset(id as usize))
            })
            .collect();
        let pool_key = physical_texture_pools::sampled_view_key(device, dimension, &assets)?;
        binding.check(pool_key.format, dimension, 1, device.features())?;
        let key = (r.texture.clone(), dimension);
        if let Some(view) = self
            .physical_texture_pools
            .sampled_layers_view(&sources, dimension)
            .or_else(|| {
                let (role, id, generation) = sources[0];
                let table = &self.gpu_texture_descriptors;
                let desc = self.checked_texture_descriptor(role, id, generation)?;
                if desc.slot_plus_one != 0 || assets.iter().any(|(_, a)| a.native.is_some()) {
                    return None;
                }
                table
                    .indexed_pool(role)
                    .sampled_view(desc.layer, &sources, dimension)
            })
        {
            self.sg_user_textures.remove(&key);
            return Ok(view);
        }
        if let Some((cached, _, view, _)) = self.sg_user_textures.get(&key) {
            if cached == &sources {
                return Ok(view.clone());
            }
        }
        let (texture, view, bytes) = physical_texture_pools::assemble_sampled_view(
            device, queue, dimension, &assets, pool_key,
        );
        self.sg_user_textures
            .insert(key, (sources, texture, view.clone(), bytes));
        Ok(view)
    }

    fn user_white_view(
        &mut self,
        device: &Device,
        queue: &Queue,
        dimension: TextureViewDimension,
    ) -> TextureView {
        self.sg_user_white
            .entry(dimension)
            .or_insert_with(|| {
                let faces = if matches!(
                    dimension,
                    TextureViewDimension::Cube | TextureViewDimension::CubeArray
                ) {
                    6
                } else {
                    1
                };
                let size = Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: faces,
                };
                let texture = device.create_texture(&TextureDescriptor {
                    label: Some("unassigned Shader Graph texture"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: TextureFormat::Rgba8Unorm,
                    usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                queue.write_texture(
                    texture.as_image_copy(),
                    &[255; 24][..faces as usize * 4],
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(4),
                        rows_per_image: Some(1),
                    },
                    size,
                );
                texture.create_view(&TextureViewDescriptor {
                    dimension: Some(dimension),
                    ..Default::default()
                })
            })
            .clone()
    }

    /// Explicit graph sampler presets reuse the very same GPU samplers as Surface.
    /// Non-preset sampler declarations retain their historical linear behavior.
    pub(crate) fn free_graph_sampler(&self, name: &str) -> &Sampler {
        crate::shader_graph::SG_PRESETS
            .iter()
            .position(|p| p.name == name)
            .and_then(|i| self.sg_preset_samplers.get(i))
            .unwrap_or(&self.linear_sampler)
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
            S::FrameUniform
            | S::PointLights
            | S::LightClusters
            | S::PostUniform
            | S::CloudProjection
            | S::CloudShadowMap => {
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
                graph.post_stage,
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
        if RuntimeKey::SgDump.enabled() {
            let _ = std::fs::create_dir_all("artifacts");
            let _ = std::fs::write(
                format!("artifacts/sg_variant_{uid:016x}_{static_key}.wgsl"),
                &src,
            );
        }
        // ВРЕМЕННАЯ диагностика: нормаль в альбедо для unlit-вью.
        let src = if RuntimeKey::SgNormal.enabled() {
            src.replace(
                "out.gbuffer0 = vec4f(sg_albedo, select(1.0, rough, frame.normals.x > 0.5));",
                "out.gbuffer0 = vec4f(geom_n * 0.5 + vec3f(0.5), select(1.0, rough, frame.normals.x > 0.5));",
            )
        } else if RuntimeKey::SgMarker.enabled() {
            // Маркер: SG-вариант пишет в z-канал g1 значение 0.77 (197/255).
            src.replace(
                "out.gbuffer1 = pack_gbuffer1(n_view, rough, in.pos.xy);",
                "out.gbuffer1 = vec4f(oct_encode(normalize(n_view)), 0.77, 1.0);",
            )
        } else if RuntimeKey::SgGeomN.enabled() {
            src.replace(
                "out.gbuffer1 = pack_gbuffer1(n_view, rough, in.pos.xy);",
                "out.gbuffer1 = vec4f(oct_encode(geom_n), clamp(sg_rough, 0.045, 1.0), 1.0);",
            )
        } else if RuntimeKey::SgNoOct.enabled() {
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
        // Lower native texture bindings once: Sorted and optional Hybrid replay must
        // use exactly the same resolved Shader Graph source and typed sampling helpers.
        let native_src = native_material_source(
            device,
            resolve_imports(&src),
            if matches!(graph.kind, SgKind::Post | SgKind::Sky) {
                NativeMaterialPass::PostSky
            } else {
                NativeMaterialPass::Frame
            },
        );
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&label),
            source: ShaderSource::Wgsl(native_src.as_str().into()),
        });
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
            graph.post_stage,
        );
        if graph.post_stage == crate::shader_graph::PostStage::BeforeTaa {
            if let Some((_, samples_materials)) = variant.post.as_mut() {
                *samples_materials =
                    crate::passes::sky::SkyDependencies::of_entry(&native_src, "fs_post").textures;
            }
        }
        if let Some((_, deps)) = variant.sky_bake.as_mut() {
            *deps = crate::passes::sky::SkyDependencies::of(&native_src);
        }
        // OIT is inappropriate when a Glass graph (including .gsf calls
        // and default unconnected tint) samples the already-composited scene.
        // Keep its Alpha/Additive blend but render it in the layered sorted
        // stream alongside Replace and ordinary PBR refraction.
        if graph.kind == SgKind::Glass
            && variant.error.is_none()
            && !graph.render_state.glass_zwrite
            && graph.render_state.glass_depth_compare
                == crate::shader_graph::SgGlassDepthCompare::Less
        {
            variant.hybrid = super::hybrid_material::HybridMaterial::graph(
                device,
                &self.bgl_frame,
                &self.bgl_glass_sg,
                &native_src,
                &label,
                graph.render_state,
            );
        }
        if graph.kind == SgKind::Glass
            && (shader_graph::graph_requires_layered_refraction(graph, fns)
                || graph.render_state.glass_zwrite
                || graph.render_state.glass_depth_compare
                    != crate::shader_graph::SgGlassDepthCompare::Less)
        {
            variant.glass_oit = None;
        }
        if let Some(oit) = &mut variant.glass_oit {
            let entry = if graph.render_state.blend == crate::shader_graph::SgBlend::Additive {
                "fs_glass_oit_additive"
            } else {
                "fs_glass_oit_alpha"
            };
            oit.independent_of_hdr =
                crate::passes::forward::hdr_mips::independent_of_hdr(&native_src, entry);
        }
        if graph.kind == SgKind::Surface && variant.error.is_none() {
            let depth_src = Self::surface_depth_graph(graph).and_then(|depth_graph| {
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
        let samples = layout.samples.count();
        if let Some(format) = layout
            .colors
            .iter()
            .map(|c| c.format)
            .chain(layout.depth.iter().map(|d| d.format))
            .find(|&format| {
                !crate::material_pass::supports_target_samples(device.features(), format, samples)
            })
        {
            return error_variant(format!(
                "unsupported material attachment {format:?} at {samples}x"
            ));
        }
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
                    blend: (c.blend != wgpu::BlendState::REPLACE).then_some(c.blend),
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
                        multisample: wgpu::MultisampleState {
                            count: layout.samples.count(),
                            ..Default::default()
                        },
                        multiview_mask: None,
                        cache: self.graphics_cache.get(),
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
                    multisample: wgpu::MultisampleState {
                        count: layout.samples.count(),
                        ..Default::default()
                    },
                    multiview_mask: None,
                    cache: self.graphics_cache.get(),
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
            if !crate::material_pass::supports_target_samples(
                device.features(),
                spec.format,
                spec.sample_count,
            ) {
                // Invalidate any previous, incompatible allocation rather than publishing its old view.
                self.material_targets.remove(&(*owner, name.clone()));
                continue;
            }
            let size = (
                ((internal.0 as f32 * spec.scale).round() as u32).max(1),
                ((internal.1 as f32 * spec.scale).round() as u32).max(1),
            );
            let recreate = self
                .material_targets
                .get(&(spec.owner, spec.name.clone()))
                .is_none_or(|t| {
                    t.format != spec.format
                        || t.size != size
                        || t.texture.sample_count() != spec.sample_count
                });
            if recreate {
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(&format!("material target {owner}:{name}")),
                    size: wgpu::Extent3d {
                        width: size.0,
                        height: size.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: spec.sample_count,
                    dimension: wgpu::TextureDimension::D2,
                    format: spec.format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING
                        | if spec.sample_count == 1 {
                            wgpu::TextureUsages::COPY_SRC
                        } else {
                            wgpu::TextureUsages::empty()
                        },
                    view_formats: &[],
                });
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                self.material_targets.insert(
                    (spec.owner, spec.name.clone()),
                    MaterialTarget {
                        free_readable: false,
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

    /// Publish only initialized outputs of this frame's scheduled pre-light passes.
    /// Allocations deliberately survive inactivity for 120 frames; availability must not.
    pub(crate) fn publish_material_targets(&mut self, pre_light_runs: bool) {
        use crate::material_pass::{PassPhase, PassTarget};
        for target in self.material_targets.values_mut() {
            target.free_readable = false;
        }
        if !pre_light_runs || self.material_targets.is_empty() {
            return;
        }
        let order = crate::passes::material_passes::order_phase_passes(
            &self.material_pass_variants,
            &self.material_pass_draws,
            PassPhase::PreLighting,
        );
        let mut valid = std::collections::BTreeSet::new();
        for vi in order {
            let v = &self.material_pass_variants[vi];
            if v.pipeline.is_none()
                || (!v.layout.reads.is_empty()
                    && self
                        .material_pass_groups
                        .get(vi)
                        .and_then(Option::as_ref)
                        .is_none())
            {
                continue;
            }
            let attachments = v
                .layout
                .colors
                .iter()
                .map(|c| &c.target)
                .chain(v.layout.depth.iter().map(|d| &d.target));
            if attachments
                .into_iter()
                .any(|a| self.material_pass_target_view(a).is_none())
            {
                continue;
            }
            let inputs_ready = v.layout.reads.iter().all(|r| {
                !matches!(r.target, PassTarget::Custom { .. }) || valid.contains(&r.target)
            });
            let mut store = |target: &PassTarget, clear: bool, op: wgpu::StoreOp| {
                if !matches!(target, PassTarget::Custom { .. }) {
                    return;
                }
                let initialized = crate::material_pass::exported_target_is_initialized(
                    inputs_ready,
                    clear,
                    op,
                    valid.contains(target),
                );
                if initialized {
                    valid.insert(target.clone());
                } else {
                    valid.remove(target);
                }
            };
            for c in &v.layout.colors {
                store(&c.target, matches!(c.load, wgpu::LoadOp::Clear(_)), c.store);
            }
            if let Some(d) = &v.layout.depth {
                store(&d.target, matches!(d.load, wgpu::LoadOp::Clear(_)), d.store);
            }
        }
        for target in valid {
            if let PassTarget::Custom { owner, name } = target {
                if let Some(t) = self.material_targets.get_mut(&(owner, name)) {
                    t.free_readable = true;
                }
            }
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
        let source_native = native_material_source(
            device,
            resolved,
            if matches!(kind, SgKind::Post | SgKind::Sky) {
                NativeMaterialPass::PostSky
            } else {
                NativeMaterialPass::Frame
            },
        );
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&label),
            source: ShaderSource::Wgsl(source_native.as_str().into()),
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
            Default::default(),
        );
        match captured_validation_error(device, guard) {
            Some(e) => Self::error_variant(uid, static_key, e),
            None => {
                let mut variant = variant;
                if let Some((_, deps)) = variant.sky_bake.as_mut() {
                    *deps = crate::passes::sky::SkyDependencies::of(&source_native);
                }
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
            hybrid: None,
            glass_motion: None,
            glass_deform_motion: None,
            glass_deform_motion_reset: None,
            glass_zwrite: false,
            glass_depth: None,
            glass_blended: false,
            glass_sort_priority: 0,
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
        post_stage: crate::shader_graph::PostStage,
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
                    hybrid: None,
                    glass_motion: None,
                    glass_deform_motion: None,
                    glass_deform_motion_reset: None,
                    glass_zwrite: false,
                    glass_depth: None,
                    glass_blended: false,
                    glass_sort_priority: 0,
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
                let glass_oit = self
                    .build_glass_oit_pipeline(device, module, label, state)
                    .map(|pipeline| GlassOitPipeline {
                        pipeline,
                        independent_of_hdr: false,
                    });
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
                    hybrid: None,
                    glass_motion: Some(glass_motion),
                    glass_deform_motion: Some(glass_deform_motion),
                    glass_deform_motion_reset: Some(glass_deform_motion_reset),
                    glass_zwrite: state.glass_zwrite,
                    glass_depth: Some(glass_depth),
                    glass_blended: state.blend != crate::shader_graph::SgBlend::Replace,
                    glass_sort_priority: state.sort_priority,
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
                let post = self.build_post_pipeline(device, module, label, post_stage);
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
                    hybrid: None,
                    glass_motion: None,
                    glass_deform_motion: None,
                    glass_deform_motion_reset: None,
                    glass_zwrite: false,
                    glass_depth: None,
                    glass_blended: false,
                    glass_sort_priority: 0,
                    forward: None,
                    forward_attempted: false,
                    planar: None,
                    planar_attempted: false,
                    late: None,
                    post: Some((post, false)),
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
                    hybrid: None,
                    glass_motion: None,
                    glass_deform_motion: None,
                    glass_deform_motion_reset: None,
                    glass_zwrite: false,
                    glass_depth: None,
                    glass_blended: false,
                    glass_sort_priority: 0,
                    forward: None,
                    forward_attempted: false,
                    planar: None,
                    planar_attempted: false,
                    late: None,
                    post: None,
                    sky_bake: Some((sky_bake, Default::default())),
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
                    hybrid: None,
                    glass_motion: None,
                    glass_deform_motion: None,
                    glass_deform_motion_reset: None,
                    glass_zwrite: false,
                    glass_depth: None,
                    glass_blended: false,
                    glass_sort_priority: 0,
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
    pub(crate) fn surface_depth_graph(graph: &ShaderGraph) -> Option<ShaderGraph> {
        if graph.kind != SgKind::Surface {
            return None;
        }
        let mut depth = graph.clone();
        let output = depth
            .nodes
            .iter_mut()
            .find(|node| matches!(node.kind, crate::shader_graph::SgNodeKind::SurfaceOutput))?;
        let inputs = output.kind.inputs();
        let output_id = output.id;
        let affects_depth =
            |name: &str| matches!(name, "alpha" | "relief_depth_offset" | "relief_coverage");
        output.defaults.retain(|name, _| affects_depth(name));
        depth.edges.retain(|edge| {
            edge.to_node != output_id
                || inputs
                    .get(edge.to_port as usize)
                    .is_some_and(|port| affects_depth(&port.name))
        });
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
        let source = Self::early_surface_source(source, forward)?;
        self.build_depth_contract_pipelines(device, &source, label, state, forward, false)
    }

    pub(crate) fn early_surface_source(source: &str, forward: bool) -> Option<String> {
        let writes_relief = source.contains("fn relief_point(");
        // A prepass excludes faded objects. Restore the unshifted placeholder
        // for its coverage-only extraction; it must not bind or read fade_depth.
        let coverage_source = writes_relief
            .then(|| source.replace("vec4f(in.pos.xy, relief_hit.depth, in.pos.w))", "in.pos)"));
        let source = coverage_source.as_deref().unwrap_or(source);
        // Opt-in camera relief must write the same depth in prepass, fill and
        // lighting. Never seed Hi-Z with the flat front face of a recessed texel.
        let result = if writes_relief {
            " -> @builtin(frag_depth) f32"
        } else {
            ""
        };
        Some(if forward {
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
            let depth = if writes_relief {
                "return relief_hit.depth;"
            } else {
                ""
            };
            format!(
                "{prefix}@fragment\nfn fs_early_depth(in: VsOutForward, @builtin(front_facing) ff: bool){result} {{\n{alpha}\n    if (object.params6.z > 0.0) {{ discard; }}\n    {depth}\n}}\n"
            )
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
            let depth = if writes_relief {
                "return surface.relief.depth;"
            } else {
                ""
            };
            format!(
                "{source}\n@fragment\nfn fs_early_depth(in: VsOutGBuffer, @builtin(front_facing) ff: bool){result} {{\n    let surface = sg_surface(in, ff);\n    let object = instances[in.obj];\n    if (object.params6.z > 0.0) {{ discard; }}\n    {depth}\n}}\n"
            )
        })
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
                cache: self.graphics_cache.get(),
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
                cache: self.graphics_cache.get(),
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
                cache: self.graphics_cache.get(),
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
        prelit_source: Option<&str>,
        try_fill_depth: bool,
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
        let mk = |vertex_module: &wgpu::ShaderModule,
                  fragment_module: &wgpu::ShaderModule,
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
                    module: vertex_module,
                    entry_point: Some(entry_vs),
                    buffers: if skinned {
                        &skinned_buffers[..]
                    } else {
                        &static_buffers[..]
                    },
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: fragment_module,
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
                cache: self.graphics_cache.get(),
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
        // A validation failure in the optional specialization must not take
        // down either of the stock Forward pipelines.
        let prelit_fill = prelit_source.and_then(|source| {
            let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let shader = device.create_shader_module(ShaderModuleDescriptor {
                label: Some("Forward prelit color in Fill"),
                source: ShaderSource::Wgsl(source.into()),
            });
            let targets = gbuffer_target_states(self.normals_mode);
            let pipe = |entry, skinned| {
                mk(
                    fill_module,
                    &shader,
                    &fill_layout,
                    entry,
                    "fs_forward_fill",
                    &targets,
                    fill_depth.clone(),
                    skinned,
                )
            };
            let pair = (pipe("vs_mesh", false), pipe("vs_mesh_skinned", true));
            if let Some(error) = captured_validation_error(device, guard) {
                log::warn!("{label}: Forward prelit Fill unavailable: {error}");
                None
            } else {
                Some(pair)
            }
        });
        let mut pipes = crate::resources::SurfaceForwardPipes {
            prelit_fill,
            early_depth: None,
            fill: mk(
                fill_module,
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
                lit_module,
                &lit_layout,
                "vs_mesh_skinned",
                "fs_forward",
                &lit_targets,
                lit_depth.clone(),
                true,
            ),
            lit_fill_depth: None,
            late: None,
            late_sss: None,
        };
        if try_fill_depth {
            // Validate independently: layout/driver rejection must keep the
            // original LessEqual lit pipelines and the generated Fill.
            let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let exact = mk(
                fill_module,
                lit_module,
                &lit_layout,
                "vs_mesh",
                "fs_forward",
                &lit_targets,
                DepthStencilState {
                    depth_compare: Some(CompareFunction::Equal),
                    ..lit_depth
                },
                false,
            );
            if let Some(error) = captured_validation_error(device, guard) {
                log::debug!("{label} Forward Fill-matched depth unavailable: {error}");
            } else {
                pipes.lit_fill_depth = Some(exact);
            }
        }
        pipes
    }

    /// Optional second geometry shading only for Forward Shader Graphs that
    /// read GI/SSR from the current frame. The standard path never needs it.
    fn build_forward_late_sg_pipes(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
        state: crate::shader_graph::SgRenderState,
        split_sss: bool,
    ) -> crate::resources::SurfaceLatePipes {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[
                Some(&self.bgl_frame),
                Some(&self.bgl_forward_late_light),
                Some(&self.bgl_geometry_sg),
                Some(&self.bgl_sg_screen_indirect),
            ],
            immediate_size: 0,
        });
        let target = |format| {
            Some(ColorTargetState {
                format,
                blend: None,
                write_mask: ColorWrites::ALL,
            })
        };
        let targets = [
            target(gbuffer_spec::light_buffer_format()),
            target(TextureFormat::Rgba16Float),
            target(TextureFormat::Rgba32Uint),
        ];
        let active_targets = if split_sss {
            &targets[..]
        } else {
            &targets[..1]
        };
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
                    entry_point: Some(if split_sss {
                        "fs_forward_split"
                    } else {
                        "fs_forward"
                    }),
                    targets: active_targets,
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
                cache: self.graphics_cache.get(),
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
        let compile_source = |source: Result<String, crate::shader_graph::SgError>, stage: &str| {
            let result = source
                .map_err(|error| error.to_string())
                .and_then(|source| {
                    let lowered = Self::validated_forward_material_source(device, &source)?;
                    Ok((source, lowered))
                });
            match result {
                Ok(pair) => Some(pair),
                Err(error) => {
                    log::warn!("{label} Forward {stage}: {error}");
                    None
                }
            }
        };
        let (_, lit_native) = compile_source(
            forward_fragment_source_with(graph, statics, fns, custom),
            "lit",
        )?;
        let (fill_src, fill_native) = compile_source(
            fragment_source_with_group(MESH_FORWARD_FILL_WGSL, graph, statics, fns, custom, 2),
            "fill",
        )?;
        let prelit_source = (self.forward_fill_reuse_enabled
            && crate::passes::forward_lit::supports_prelit_fill(graph, state))
        .then(|| {
            fill_src
                .replace("//%SG_PRELIT_FIELD%", "@location(0) prelit: vec4f,")
                .replace(
                    "//%SG_PRELIT_COLOR%",
                    "out.prelit = vec4f(sg_emissive + sg_custom_diffuse, 1.0);",
                )
        })
        .and_then(|source| {
            Self::validated_forward_material_source(device, &source)
                .inspect_err(|err| log::warn!("{label}: optional Forward prelit source: {err}"))
                .ok()
        });
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let lit_module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&format!("{label} fwd lit")),
            source: ShaderSource::Wgsl(lit_native.into()),
        });
        let fill_module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&format!("{label} fwd fill")),
            source: ShaderSource::Wgsl(fill_native.into()),
        });
        let pipes = self.build_forward_sg_pipes(
            device,
            &lit_module,
            &fill_module,
            label,
            state,
            prelit_source.as_deref(),
            self.forward_exact_depth_enabled
                && crate::passes::forward_lit::supports_fill_matched_depth(graph, state),
        );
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
                        let source = Self::validated_forward_material_source(device, &source)?;
                        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
                        let module = device.create_shader_module(ShaderModuleDescriptor {
                            label: Some(&format!("{label} fwd late")),
                            source: ShaderSource::Wgsl(source.into()),
                        });
                        let late =
                            self.build_forward_late_sg_pipes(device, &module, label, state, false);
                        let late_sss = self.sss_diffusion.enabled().then(|| {
                            self.build_forward_late_sg_pipes(device, &module, label, state, true)
                        });
                        if let Some(error) = captured_validation_error(device, guard) {
                            return Err(error);
                        }
                        Ok((late, late_sss))
                    };
                    match compile() {
                        Ok((late, late_sss)) => {
                            pipes.late = Some(late);
                            pipes.late_sss = late_sss;
                        }
                        Err(error) => {
                            log::warn!(
                                "{label} Forward resolve unavailable, keeping base: {error}"
                            );
                        }
                    }
                }
                let depth_src = Self::surface_depth_graph(graph).and_then(|depth_graph| {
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

    /// The authoring template still declares placeholder material arrays at
    /// g0b3/b6, whereas the Forward lighting imports use these slots for the
    /// cloud resources. Validate the real layout only after the native
    /// material lowerer has moved the placeholders to g0b8/b9.
    fn validated_forward_material_source(device: &Device, source: &str) -> Result<String, String> {
        let resolved = try_resolve_imports(source)?;
        let lowered = native_material_source(device, resolved, NativeMaterialPass::Frame);
        crate::shader_graph::validate_wgsl(&lowered)?;
        Ok(lowered)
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
            None,
            false,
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
        // The planar entry point shares the Forward material placeholders
        // and cloud-light bindings. Validate the final native ABI here too.
        let lit_src =
            match fragment_source_with_group(MESH_FORWARD_WGSL, graph, statics, fns, custom, 2)
                .map_err(|error| error.to_string())
                .and_then(|source| Self::validated_forward_material_source(device, &source))
            {
                Ok(source) => source,
                Err(error) => {
                    log::warn!("{label} Planar material: {error}");
                    return None;
                }
            };
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let lit_module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(&format!("{label} lit")),
            source: ShaderSource::Wgsl(lit_src.into()),
        });
        let pipes = self.build_planar_sg_pipes(device, &lit_module, label, state);
        match captured_validation_error(device, guard) {
            Some(error) => {
                log::warn!("{label} Planar material pipeline: {error}");
                None
            }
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
            format: REFLECTION_CAPTURE_FORMAT,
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
                cache: self.graphics_cache.get(),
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
                cache: self.graphics_cache.get(),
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
                // Opt-in writes use the independent Sorted forward depth.
                // Other transparency modes require legacy read-only Less.
                depth_write_enabled: Some(state.glass_zwrite),
                depth_compare: Some(state.glass_depth_compare.wgpu()),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: self.graphics_cache.get(),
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
                depth_write_enabled: Some(state.glass_zwrite),
                depth_compare: Some(state.glass_depth_compare.wgpu()),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: self.graphics_cache.get(),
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
        if state.glass_zwrite
            || state.glass_depth_compare != crate::shader_graph::SgGlassDepthCompare::Less
        {
            return None;
        }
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
            cache: self.graphics_cache.get(),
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
            cache: self.graphics_cache.get(),
        })
    }

    /// Post: fullscreen-пайплайн цепочки пост-стека, лейаут
    /// [bgl_frame, bgl_sg_post] (vs_fullscreen приходит из common.wgsl).
    pub(crate) fn build_post_pipeline(
        &self,
        device: &Device,
        module: &wgpu::ShaderModule,
        label: &str,
        stage: crate::shader_graph::PostStage,
    ) -> RenderPipeline {
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: &[Some(&self.bgl_frame), Some(&self.bgl_sg_post)],
            immediate_size: 0,
        });
        let targets = [Some(ColorTargetState {
            format: if stage == crate::shader_graph::PostStage::BeforeFinalAa {
                crate::resources::ldr_format_of(self.target_format)
            } else {
                gbuffer_spec::light_buffer_format()
            },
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
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: if stage == crate::shader_graph::PostStage::BeforeTaa {
                        &[("sg_pre_taa", 1.0)]
                    } else {
                        &[]
                    },
                    ..Default::default()
                },
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: self.graphics_cache.get(),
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
            cache: self.graphics_cache.get(),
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
            cache: self.graphics_cache.get(),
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
    pub(crate) fn sky_env_binding(&self) -> &wgpu::TextureView {
        if self.sky_group_bake {
            self.sky_bake_view
                .as_ref()
                .expect("sky group: бейк не создан — ensure_sky_bake раньше ensure_sky_env")
        } else {
            &self.sky_env_view
        }
    }

    /// Bind one active renderer source. Release a dormant HDRI or graph bake
    /// instead of retaining two full-resolution environment textures.
    pub fn ensure_sky_env(
        &mut self,
        device: &Device,
        queue: &Queue,
        env: Option<&crate::snapshot::SkyEnvSnapshot>,
        bake: bool,
    ) {
        let key = env.map(|e| (e.key, e.width, e.height));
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
        // A dormant HDRI is a path on the World, not a second resident sky.
        if env.is_none() && self.sky_env_key.is_some() {
            self.sky_env_tex = device.create_texture(&TextureDescriptor {
                label: Some("sky env placeholder"),
                size: Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba16Float,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            self.sky_env_view = self.sky_env_tex.create_view(&Default::default());
        }
        if !bake && self.sky_group_bake {
            self.sky_bake_view = None;
            self.sky_bake_tex = None;
            self.sky_bake_hash = None;
        }
        self.sky_env_key = key;
        self.sky_group_bake = bake;
        // A source-view change is rare. Rebind the GI, glass, path-trace and sky
        // owners together, including both history parities. No steady-frame rebuild.
        self.rebuild_rt_groups(device);
        self.sky_miss_group = Self::build_sky_miss_group(
            device,
            &self.sky_miss_layout,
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

    pub fn ensure_fog_textures(
        &mut self,
        device: &Device,
        queue: &Queue,
        noise: Option<&crate::snapshot::FogNoiseSnapshot>,
        fields_changed: bool,
    ) {
        let noise_key = noise.map_or(0, |n| n.key);
        if noise_key == self.fog_noise_key && !fields_changed {
            return;
        }
        if noise_key != self.fog_noise_key {
            if let Some(n) = noise {
                self.fog_noise_tex = upload_fog_tex(device, queue, "fog noise", n);
                self.fog_noise_view = self.fog_noise_tex.create_view(&Default::default());
            } else {
                self.fog_noise_view = self.fog_noise_placeholder_view.clone();
            }
            self.fog_noise_key = noise_key;
        }
        let fields = self.fog_fields.views();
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
                        resource: BindingResource::TextureView(fields[0]),
                    },
                    BindGroupEntry {
                        binding: 9,
                        resource: BindingResource::TextureView(fields[1]),
                    },
                    BindGroupEntry {
                        binding: 12,
                        resource: BindingResource::TextureView(fields[2]),
                    },
                    BindGroupEntry {
                        binding: 13,
                        resource: BindingResource::TextureView(fields[3]),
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
            label: Some("sky bake"),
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
                | TextureUsages::COPY_SRC
                | TextureUsages::STORAGE_BINDING,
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

    /// Rebind every surface and shadow group after a native descriptor buffer
    /// grows or a physical pool TextureView is recreated. A texture reimport
    /// that reuses its current layer never calls this path.
    fn rebind_native_material_groups(&mut self, device: &Device) {
        let native = &self.gpu_texture_descriptors;
        self.frame_group_compute = Self::build_frame_compute_group(
            &self.cloud_shadow_view,
            device,
            &self.bgl_frame_compute,
            &self.frame_buffer,
            &self.lights_buffer,
            &self.post_params_buffer,
            &self.material_sampler,
            native,
        );
        self.frame_group = Self::build_frame_group(
            &self.cloud_shadow_view,
            device,
            &self.bgl_frame,
            &self.frame_buffer,
            &self.lights_buffer,
            &self.cluster_buffer,
            &self.material_sampler,
            &self.post_params_buffer,
            &self.material_sampler_clamp,
            native,
        );
        self.planar_frame_group = Self::build_frame_group(
            &self.cloud_shadow_view,
            device,
            &self.bgl_frame,
            &self.planar_frame_buffer,
            &self.lights_buffer,
            &self.planar_cluster_buffer,
            &self.material_sampler,
            &self.post_params_buffer,
            &self.material_sampler_clamp,
            native,
        );
        self.probe_frame_groups = self
            .probe_frame_buffers
            .iter()
            .map(|buffer| {
                Self::build_frame_group(
                    &self.cloud_shadow_view,
                    device,
                    &self.bgl_frame,
                    buffer,
                    &self.lights_buffer,
                    &self.cluster_buffer,
                    &self.material_sampler,
                    &self.post_params_buffer,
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
        self.sync_material_pools(device, queue, library, data_library, None)
    }

    pub fn upload_texture_layers_subset(
        &mut self,
        device: &Device,
        queue: &Queue,
        colors: &crate::textures::TextureLibrary,
        data: &crate::textures::TextureLibrary,
        color_ids: &[usize],
        data_ids: &[usize],
    ) -> (usize, usize, u64, u32) {
        let dirty = (self.gpu_texture_descriptors.counts() == (colors.len(), data.len()))
            .then_some((color_ids, data_ids));
        self.sync_material_pools(device, queue, colors, data, dirty)
    }

    fn sync_material_pools(
        &mut self,
        device: &Device,
        queue: &Queue,
        colors: &crate::textures::TextureLibrary,
        data: &crate::textures::TextureLibrary,
        dirty: Option<(&[usize], &[usize])>,
    ) -> (usize, usize, u64, u32) {
        let pools = &mut self.physical_texture_pools;
        let table = &mut self.gpu_texture_descriptors;
        let (selected_color, selected_data) =
            if !(table.material_enabled() || table.native_enabled()) {
                pools.note_indexed_grass(TextureRole::Color, colors, dirty.map(|d| d.0));
                pools.note_indexed_grass(TextureRole::Data, data, dirty.map(|d| d.1));
                (Vec::new(), Vec::new())
            } else if let Some((c, d)) = dirty {
                pools.plan_dirty(device, queue, colors, data, c, d);
                table.plan_slots_dirty(pools, colors.len(), data.len(), c, d)
            } else {
                pools.plan(device, queue, colors, data);
                table.plan_slots(pools, colors.len(), data.len())
            };
        let native =
            pools.commit_selected(device, queue, colors, data, &selected_color, &selected_data);
        let desc = if let Some((c, d)) = dirty {
            table.sync_dirty(
                device,
                queue,
                pools,
                colors.len(),
                data.len(),
                c,
                d,
                &self.material_sampler,
            )
        } else {
            table.sync(
                device,
                queue,
                pools,
                colors.len(),
                data.len(),
                &self.material_sampler,
            )
        };
        // Slot reassignment may move unchanged IDs. Compare the owner and
        // generation of each destination slice before uploading it.
        let subset = dirty.filter(|_| !desc.remapped);
        let (cu, cb) = table.upload_indexed(queue, TextureRole::Color, colors, subset.map(|v| v.0));
        let (du, db) = table.upload_indexed(queue, TextureRole::Data, data, subset.map(|v| v.1));
        pools.retire_unselected(&selected_color, &selected_data);
        table.acknowledge_unselected_retirement(pools);
        if desc.resized || desc.bind_group_rebuilt || (desc.remapped && desc.buffer_writes != 0) {
            self.material_data_tex_version = self.material_data_tex_version.wrapping_add(1);
            self.rebind_native_material_groups(device);
        }
        let writes = if dirty.is_some() {
            desc.buffer_writes
        } else {
            u32::from(desc.resized)
        };
        (
            cu,
            du,
            cb + db + native.uploaded_bytes + desc.uploaded_bytes + desc.generation_bytes,
            writes,
        )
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
