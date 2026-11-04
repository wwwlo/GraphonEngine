//! Конструирование FrameResources: new + create_layouts/shaders/pipelines/buffers (этап R2: механический вынос из resources.rs без изменения логики).
use super::*;

/// Общий pipeline-лейаут всех пайплайнов кадра (без immediate-блока).
pub(crate) fn pipeline_layout(device: &Device, layouts: &[Option<&BindGroupLayout>]) -> wgpu::PipelineLayout {
    device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("pipeline layout"),
        bind_group_layouts: layouts,
        immediate_size: 0,
    })
}

/// Общая vertex-стадия фуллскрин-пассов (квад из vs_fullscreen, без буферов).
pub(crate) fn fullscreen_vertex_state(module: &wgpu::ShaderModule) -> VertexState<'_> {
    VertexState {
        module,
        entry_point: Some("vs_fullscreen"),
        buffers: &[],
        compilation_options: Default::default(),
    }
}

/// Заливка luma8-снимка туманной текстуры в R8Unorm: строки доводятся
/// до кратности 256 Б — требование write_texture к bytes_per_row.
pub(crate) fn upload_fog_tex(
    device: &Device,
    queue: &Queue,
    label: &str,
    n: &crate::snapshot::FogNoiseSnapshot,
) -> Texture {
    let size = Extent3d {
        width: n.width,
        height: n.height,
        depth_or_array_layers: 1,
    };
    let tex = device.create_texture(&TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::R8Unorm,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let row = n.width as usize;
    // Ряды пададятся до кратности COPY_BYTES_PER_ROW_ALIGNMENT — требование
    // write_texture к bytes_per_row.
    let stride = row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize)
        * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
    let mut padded = vec![0u8; stride * n.height as usize];
    for (y, src) in n.gray8.chunks(row).enumerate() {
        padded[y * stride..y * stride + row].copy_from_slice(src);
    }
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &padded,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride as u32),
            rows_per_image: Some(n.height),
        },
        size,
    );
    tex
}

impl FrameResources {
    pub fn new(
        device: &Device,
        target_format: TextureFormat,
        size: (u32, u32),
        full: (u32, u32),
    ) -> Self {
        let layouts = Self::create_layouts(device);
        // HDRI-небо: пустая 1×1 (процедурное небо) — ensure_sky_env заменит
        // при непустом снапшоте и пересоберёт sky-группу.
        let sky_env_tex = device.create_texture(&TextureDescriptor {
            label: Some("sky env"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let sky_env_view = sky_env_tex.create_view(&TextureViewDescriptor::default());
        // Шум тумана: 1×1 белый плейсхолдер (состояние «нет ассета»,
        // множитель плотности 1); ensure_fog_noise пересоздаёт текстуру,
        // view и fog scatter group при смене ключа.
        let fog_noise_tex = device.create_texture(&TextureDescriptor {
            label: Some("fog noise (placeholder)"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let fog_noise_placeholder_view =
            fog_noise_tex.create_view(&TextureViewDescriptor::default());
        let fog_noise_view = fog_noise_placeholder_view.clone();
        // Карта высот (лента «рельеф»): тот же формат, сэмплится с Clamp.
        let fog_heightmap_tex = device.create_texture(&TextureDescriptor {
            label: Some("fog heightmap (placeholder)"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let fog_heightmap_placeholder_view =
            fog_heightmap_tex.create_view(&TextureViewDescriptor::default());
        let fog_heightmap_view = fog_heightmap_placeholder_view.clone();
        // Equirect-окружения для нод «Окружение (equirect)» (SG26f): слой 0
        // чёрный (нет env / пропуск ключа), слои заливаются ensure_sg_envs.
        let sg_env_tex = device.create_texture(&TextureDescriptor {
            label: Some("sg env"),
            size: Extent3d {
                width: crate::textures::SG_ENV_WIDTH,
                height: crate::textures::SG_ENV_HEIGHT,
                depth_or_array_layers: crate::textures::SG_ENV_LAYERS as u32,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let sg_env_view = sg_env_tex.create_view(&TextureViewDescriptor::default());
        let shaders = Self::create_shaders(device);
        let pipelines = Self::create_pipelines(device, &layouts, &shaders, target_format);
        let buffers = Self::create_buffers(device, &layouts, size);
        let groups = Self::build_groups(
            device,
            &layouts,
            &buffers,
            target_format,
            size,
            full,
            &sky_env_view,
            &sg_env_view,
            &fog_noise_view,
            &fog_heightmap_view,
        );

        // GPU-буферы мешей создаются ЛЕНИВО из библиотеки снапшота
        // (ensure_meshes) — к первому кадру процедурные и файловые залиты
        // одинаково.
        let meshes: HashMap<MeshId, GpuMesh> = HashMap::new();
        let mesh_gens: HashMap<MeshId, u64> = HashMap::new();

        // Распаковка пучков: литерал ниже остаётся единой картой полей
        // FrameResources.
        let FrameLayouts {
            bgl_frame,
            bgl_geometry,
            bgl_geometry_sg,
            bgl_cull_compute,
            bgl_shadow_vp,
            bgl_shadow_cull,
            bgl_light,
            bgl_sky,
            bgl_composite,
            bgl_blit,
            bgl_sg_post,
            bgl_gtao_main,
            bgl_gtao_denoise,
            bgl_frame_compute,
            bgl_sg_compute,
            bgl_taa,
            bgl_bloom,
            bgl_exposure,
            bgl_depth_pyramid_seed,
            bgl_depth_pyramid_down,
            bgl_dof,
            bgl_flares,
            bgl_decal,
            bgl_fog_scatter,
            bgl_fog_apply,
            bgl_ssr,
            bgl_cas,
            bgl_easu,
            bgl_rcas,
            bgl_shadow_march,
            bgl_shadow_taa,
            bgl_shadow_blur,
            bgl_gi_trace,
            bgl_ssr_fallback,
            bgl_gi_apply,
            bgl_pt,
            bgl_pt_filter,
            bgl_pt_post,
            bgl_indirect_apply,
            bgl_glass,
            bgl_glass_sg,
            bgl_particles,
            bgl_surface_flash,
            bgl_outline_edge,
            ..
        } = layouts;
        let FramePipelines {
            shadow_pipeline,
            shadow_skinned_pipeline,
            shadow_point_pipeline,
            shadow_point_skinned_pipeline,
            gbuffer_pipeline,
            gbuffer_skinned_pipeline,
            debug_override_pipeline,
            debug_override_skinned_pipeline,
            debug_wireframe_pipeline,
            debug_wireframe_skinned_pipeline,
            debug_overdraw_pipeline,
            debug_overdraw_skinned_pipeline,
            selection_mask_pipeline,
            outline_edge_pipeline,
            grid_pipeline,
            light_pipeline,
            sky_pipeline,
            composite_pipeline,
            post_blit_pipeline,
            blit_pipeline,
            gtao_main_pipeline,
            gtao_denoise_pipeline,
            gtao_denoise_final_pipeline,
            taa_pipeline,
            bloom_down0_pipeline,
            bloom_down_pipeline,
            bloom_up_pipeline,
            dof_pipeline,
            flares_pipeline,
            decal_pipeline,
            fog_apply_pipeline,
            ssr_pipeline,
            cas_pipeline,
            shadow_blur_pipeline_h,
            shadow_blur_pipeline_v,
            shadow_march_pipeline,
            shadow_taa_pipeline,
            indirect_apply_pipeline,
            scene_color_copy_pipeline,
            glass_pipeline,
            particle_pipeline_additive,
            particle_pipeline_alpha,
            easu_pipeline,
            rcas_pipeline,
            gi_trace_pipeline,
            gi_apply_pipeline,
            cull_pipeline,
            shadow_cull_pipeline,
            exposure_pipeline,
            depth_pyramid_seed_pipeline,
            depth_pyramid_down_pipeline,
            fog_scatter_pipeline,
            ssr_compact_pipeline,
            ssr_zero_pipeline,
            ssr_fallback_pipeline,
            pt_trace_pipeline,
            pt_resolve_pipeline,
            pt_filter_pipeline,
            pt_post_pipeline,
            grid_vertex_buffer,
            grid_vertex_capacity,
            surface_flash_pipeline,
            surface_flash_vertex_buffer,
            surface_flash_vertex_capacity,
        } = pipelines;
        let FrameBuffers {
            frame_buffer,
            lights_buffer,
            post_params_buffer,
            fog_volumes_buffer,
            fog_params_buffer,
            exposure_buffer,
            cluster_buffer,
            gi_proxy_buffer,
            skin_palette_buffer,
            sg_surface_params_buffer,
            sg_material_params_buffer,
            instances_buffer,
            graph_params_buffer,
            cull_buffer,
            ssr_miss_buffer,
            particle_buffer,
            particle_params_buffer,
            particle_vertex_buffer,
            pt_accum_a,
            pt_accum_b,
            pt_sq_a,
            pt_sq_b,
            pt_sample,
            pt_filter_a,
            pt_filter_b,
            pt_filter_params,
            material_tex,
            material_tex_view,
            material_sampler,
            material_sampler_clamp,
            material_data_tex,
            material_data_tex_view,
            frame_group,
            frame_group_compute,
            geometry_group,
            occl_counters,
            occl_stats_buffer,
            occl_flags,
            occl_params_buffer,
            shadow_vp_buffers,
            shadow_time_buffer,
            shadow_mesh_ids,
            shadow_vp_groups,
            shadow_cull_buffer,
            shadow_volume_vps,
            shadow_cull_group,
            point_face_vp_buffer,
            point_face_ids,
            point_face_vp_groups,
            decal_storage,
            probe_meta_buffer,
            probe_sh_buffer,
        } = buffers;
        // Вспышка поверхности: uniform (модель+цвет) с постоянной группой;
        // вершины льются в surface_flash_vertex_buffer из render().
        let surface_flash_uniform_buffer =
            uniform_buffer(device, "surface flash uniform", 80);
        let surface_flash_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("surface flash"),
            layout: &bgl_surface_flash,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: surface_flash_uniform_buffer.as_entire_binding(),
            }],
        });
        let FrameGroups {
            shadow_atlas,
            shadow_atlas_view,
            point_shadow_atlas_view,
            fog_volume,
            fog_volume_view,
            fog_grid,
            linear_sampler,
            comparison_sampler,
            geometry_sg_group,
            cull_group,
            rt,
            groups,
            post_groups,
            post_blit_group,
            glass_sg_group,
        } = groups;

        // Контур выделения: маска кадра под сэмплер края (пересобирается
        // в ensure_size вместе с rt).
        let outline_mask_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("outline mask"),
            layout: &bgl_outline_edge,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&rt.selection_mask),
            }],
        });

        Self {
            bgl_frame,
            bgl_geometry,
            bgl_geometry_sg,
            bgl_cull_compute,
            bgl_light,
            bgl_sky,
            bgl_composite,
            bgl_bloom,
            bgl_exposure,
            bgl_depth_pyramid_seed,
            bgl_depth_pyramid_down,
            bgl_dof,
            bgl_flares,
            bgl_blit,
            bgl_sg_post,
            bgl_frame_compute,
            bgl_gtao_main,
            bgl_gtao_denoise,
            bgl_sg_compute,
            bgl_taa,
            bgl_decal,
            bgl_fog_scatter,
            bgl_fog_apply,
            bgl_ssr,
            bgl_gi_trace,
            bgl_gi_apply,
            bgl_cas,
            bgl_easu,
            bgl_rcas,
            bgl_shadow_march,
            bgl_shadow_taa,
            bgl_shadow_blur,
            bgl_ssr_fallback,
            bgl_pt,
            bgl_pt_filter,
            bgl_pt_post,
            bgl_indirect_apply,
            bgl_glass,
            bgl_glass_sg,
            bgl_particles,
            shadow_pipeline,
            shadow_skinned_pipeline,
            gbuffer_pipeline,
            gbuffer_skinned_pipeline,
            debug_override_pipeline,
            debug_override_skinned_pipeline,
            debug_wireframe_pipeline,
            debug_wireframe_skinned_pipeline,
            debug_overdraw_pipeline,
            debug_overdraw_skinned_pipeline,
            selection_mask_pipeline,
            outline_edge_pipeline,
            bgl_outline_edge,
            outline_mask_group,
            grid_pipeline,
            grid_vertex_buffer,
            grid_vertex_count: 0,
            grid_vertex_capacity,
            surface_flash_pipeline,
            surface_flash_vertex_buffer,
            surface_flash_vertex_count: 0,
            surface_flash_vertex_capacity,
            surface_flash_uniform_buffer,
            surface_flash_group,
            surface_flash_verts_uploaded: 0,
            light_pipeline,
            sg_free_light: None,
            sg_free_light_size: (0, 0),
            sg_free_compute: Vec::new(),
            sg_free_compute_size: (0, 0),
            sky_pipeline,
            composite_pipeline,
            bloom_down0_pipeline,
            bloom_down_pipeline,
            bloom_up_pipeline,
            exposure_pipeline,
            depth_pyramid_seed_pipeline,
            depth_pyramid_down_pipeline,
            dof_pipeline,
            flares_pipeline,
            blit_pipeline,
            gtao_main_pipeline,
            gtao_denoise_pipeline,
            gtao_denoise_final_pipeline,
            taa_pipeline,
            decal_pipeline,
            fog_scatter_pipeline,
            fog_apply_pipeline,
            ssr_pipeline,
            gi_trace_pipeline,
            gi_apply_pipeline,
            cas_pipeline,
            cull_pipeline,
            shadow_cull_pipeline,
            easu_pipeline,
            rcas_pipeline,
            shadow_blur_pipeline_h,
            shadow_blur_pipeline_v,
            shadow_march_pipeline,
            shadow_taa_pipeline,
            ssr_compact_pipeline,
            ssr_zero_pipeline,
            ssr_fallback_pipeline,
            pt_trace_pipeline,
            pt_resolve_pipeline,
            pt_filter_pipeline,
            pt_post_pipeline,
            indirect_apply_pipeline,
            glass_pipeline,
            scene_color_copy_pipeline,
            particle_pipeline_additive,
            particle_pipeline_alpha,
            frame_buffer,
            lights_buffer,
            post_params_buffer,
            fog_volumes_buffer,
            fog_params_buffer,
            exposure_buffer,
            cluster_buffer,
            gi_proxy_buffer,
            gi_proxy_capacity: GI_PROXY_BUFFER_SIZE,
            probe_meta_buffer,
            probe_sh_buffer,
            probe_sh_capacity: PROBE_SH_INITIAL,
            skin_palette_buffer,
            skin_palette_capacity: SKIN_PALETTE_INITIAL,
            sg_surface_params_buffer,
            sg_surface_params_blocks: 1,
            sg_surface_params_block_bytes: 16,
            sg_material_params_buffer,
            sg_material_params_blocks: 1,
            sg_material_params_block_bytes: 16,
            instances_buffer,
            cull_buffer,
            occl_counters,
            occl_stats_buffer,
            occl_flags,
            occl_params_buffer,
            particle_buffer,
            particle_capacity: PARTICLE_INITIAL_CAPACITY,
            particle_params_buffer,
            particle_vertex_buffer,
            ssr_miss_buffer,
            pt_accum_a,
            pt_accum_b,
            pt_sq_a,
            pt_sq_b,
            pt_filter_a,
            pt_filter_b,
            pt_filter_params,
            pt_sample,
            frame_group,
            material_tex,
            material_tex_view,
            post_groups,
            post_blit_pipeline,
            post_blit_group,
            material_sampler,
            material_sampler_clamp,
            material_tex_layers: INITIAL_TEXTURE_LAYERS,
            sky_env_tex,
            sky_env_view,
            sky_env_key: 0,
            fog_noise_tex,
            fog_noise_view,
            fog_noise_placeholder_view,
            fog_noise_key: 0,
            fog_heightmap_tex,
            fog_heightmap_view,
            fog_heightmap_placeholder_view,
            fog_heightmap_key: 0,
            sg_env_tex,
            sg_env_view,
            sg_env_keys: [0; crate::textures::SG_ENV_LAYERS],
            sg_env_zeroed: false,
            sky_bake_tex: None,
            sky_bake_view: None,
            sky_group_bake: false,
            textures_uploaded: 0,
            texture_gens: Vec::new(),
            material_data_tex,
            material_data_tex_view,
            material_data_tex_layers: INITIAL_TEXTURE_LAYERS,
            data_textures_uploaded: 0,
            data_texture_gens: Vec::new(),
            frame_group_compute,
            geometry_group,
            geometry_sg_group,
            glass_sg_group,
            graph_params_buffer,
            cull_group,
            shadow_cull_group,
            shadow_cull_buffer,
            cull_capacity: INITIAL_MESH_CAPACITY,
            shadow_cull_capacity: INITIAL_MESH_CAPACITY,
            shadow_volume_vps,
            point_face_vp_buffer,
            point_face_ids,
            point_face_vp_groups,
            shadow_point_pipeline,
            shadow_point_skinned_pipeline,
            frame_mesh_count: 0,
            frame_shadow_slots: Vec::new(),
            frame_shadow_total: 0,
            surface_variants: Vec::new(),
            variant_hashes: HashMap::new(),
            graph_draws: Vec::new(),
            glass_graph_draws: Vec::new(),
            bgl_shadow_vp,
            bgl_shadow_cull,
            decal_storage,
            shadow_vp_buffers,
            shadow_time_buffer,
            shadow_mesh_ids,
            shadow_vp_groups,
            shadow_atlas,
            shadow_atlas_view,
            fog_volume,
            fog_volume_view,
            fog_grid,
            point_shadow_atlas_view,
            meshes,
            mesh_gens,
            linear_sampler,
            comparison_sampler,
            sg_user_white: None,
            sg_user_white_array: None,
            sg_user_textures: HashMap::new(),
            rt,
            groups,
            target_format,
        }
    }

    /// Лейауты бинд-групп кадра: статичные дескрипторы, общие для всех
    /// пайплайнов и групп (device нужен только на create_bind_group_layout).
    pub(crate) fn create_layouts(device: &Device) -> FrameLayouts {
        // --- Лейауты -----------------------------------------------------
        let bgl_frame = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl frame"),
            entries: &bgl_frame_entries(),
        });

        // Тот же Frame-uniform для compute-стадий (fog scatter).
        let bgl_frame_compute = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl frame compute"),
            entries: &bgl_frame_compute_entries(),
        });

        // Геометрия (фаза 5): storage-инстансы + cull-буфер для vertex-пуллинга.
        let bgl_geometry = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl geometry"),
            entries: &bgl_geometry_entries(),
        });

        // Тот же набор + страница параметров графов (SG8, b3): layout
        // ТОЛЬКО surface-вариантов — дефолтный путь (и тени, чей layout
        // делит bgl_geometry) не получает лишний биндинг.
        let bgl_geometry_sg = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl geometry sg"),
            entries: &bgl_geometry_sg_entries(),
        });

        // Тот же набор с записью для compute-куллинга.
        let bgl_cull_compute = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl cull compute"),
            entries: &bgl_cull_compute_entries(),
        });

        let bgl_shadow_vp = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow vp"),
            entries: &bgl_shadow_vp_entries(),
        });

        let bgl_shadow_cull = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow cull"),
            entries: &bgl_shadow_cull_entries(),
        });

        let bgl_light = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl light pass"),
            entries: &bgl_light_entries(),
        });

        let bgl_sky = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl sky"),
            entries: &bgl_sky_entries(),
        });

        let bgl_composite = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl composite"),
            entries: &bgl_composite_entries(),
        });

        let bgl_blit = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl blit"),
            entries: &bgl_blit_entries(),
        });

        // Шейдер-графы (SG4): входы пост-пасса — цвет, глубина, сэмплер,
        // альбедо-массив (зеркалит shaders/post_graph.wgsl).
        let bgl_sg_post = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl sg post"),
            entries: &bgl_sg_post_entries(),
        });

        let bgl_gtao_main = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl gtao main"),
            entries: &bgl_gtao_main_entries(),
        });

        let bgl_gtao_denoise = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl gtao denoise"),
            entries: &bgl_gtao_denoise_entries(),
        });

        // Compute-графы (SG15): входы шаблона compute_graph.wgsl.
        let bgl_sg_compute = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl sg compute"),
            entries: &bgl_sg_compute_entries(),
        });

        let bgl_taa = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl taa"),
            entries: &bgl_taa_entries(),
        });

        // Bloom (Beautify): источник + слой ре-адда + сэмплер (общая для
        // down/up-пассов; down-пассы биндят src в оба слота).
        let bgl_bloom = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl bloom"),
            entries: &bgl_bloom_entries(),
        });

        // Автоэкспозиция: TAA-выход + сэмплер + состояние (storage rw).
        let bgl_exposure = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl exposure"),
            entries: &bgl_exposure_entries(),
        });

        // Пирамида глубины (этап 34b): сид (глубина → storage) и даунсемпл
        // (мип → мип). Биндинги 0/1 и 2/3 — два разных типа источника.
        let bgl_depth_pyramid_seed = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl depth pyramid seed"),
            entries: &bgl_depth_pyramid_seed_entries(),
        });
        let bgl_depth_pyramid_down = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl depth pyramid down"),
            entries: &bgl_depth_pyramid_down_entries(),
        });

        // DoF v1: выход TAA + главная глубина + сэмплер.
        let bgl_dof = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl dof"),
            entries: &bgl_dof_entries(),
        });

        // Lens flares: выход TAA + глубина + сэмплер.
        let bgl_flares = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl flares"),
            entries: &bgl_flares_entries(),
        });

        let bgl_decal = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl decal"),
            entries: &bgl_decal_entries(),
        });

        let bgl_fog_scatter = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl fog scatter"),
            entries: &bgl_fog_scatter_entries(),
        });

        let bgl_fog_apply = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl fog apply"),
            entries: &bgl_fog_apply_entries(),
        });

        let bgl_ssr = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl ssr"),
            entries: &bgl_ssr_entries(),
        });

        let bgl_cas = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl cas"),
            entries: &bgl_cas_entries(),
        });

        // FSR 1.0 (фаза 5): EASU читает текстуру сэмплером, RCAS — texelFetch.
        let bgl_easu = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl easu"),
            entries: &bgl_easu_entries(),
        });
        let bgl_rcas = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl rcas"),
            entries: &bgl_rcas_entries(),
        });

        // Мягкие тени Tiny Glade (фаза 5b): марч читает атлас, TAA — массивы.
        let bgl_shadow_march = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow march"),
            entries: &bgl_shadow_march_entries(),
        });
        let bgl_shadow_taa = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow taa"),
            entries: &bgl_shadow_taa_entries(),
        });

        // Blur поля видимости теней: источник R8 + линейный сэмплер.
        let bgl_shadow_blur = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow blur"),
            entries: &bgl_shadow_blur_entries(),
        });

        let bgl_gi_trace = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl gi trace"),
            entries: &bgl_gi_trace_entries(),
        });

        // SSR-фолбэк (фаза 5c): компакция промахов + трасса по прокси-BVH.
        let bgl_ssr_fallback = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl ssr fallback"),
            entries: &bgl_ssr_fallback_entries(),
        });

        let bgl_gi_apply = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl gi apply"),
            entries: &bgl_gi_apply_entries(),
        });

        // Path tracer (фаза 5d): compute — accum read_write, HDR-таргет write,
        // прокси на слоте 9 (конвенция proxies.wgsl).
        let bgl_pt = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl pathtrace"),
            entries: &bgl_pt_entries(),
        });

        // Денойз à-trous (группа фильтра): вход/выход-буферы, GBuffer для
        // edge-stopping весов, params (шаг итерации). Флаг денойза живёт в
        // frame.shadows.w — params пишутся один раз при создании (шаги —
        // константы), а флаг меняется в рантайме без пересборки групп.
        let bgl_pt_filter = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl pathtrace filter"),
            entries: &bgl_pt_filter_entries(),
        });

        // Пост-полировка накопителя (этап B): вход-текстура (pt_display или
        // pol_a), выход-storage pol, GBuffer для весов, params (шаг 4/8).
        let bgl_pt_post = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl pathtrace post"),
            entries: &bgl_pt_post_entries(),
        });

        // Аддитивное применение непрямого света (indirect_apply.wgsl).
        let bgl_indirect_apply = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl indirect apply"),
            entries: &bgl_indirect_apply_entries(),
        });

        // Стекло (forward-пасс прозрачных): инстансы, trans-список (динамич.
        // offset), копия сцены, глубина, сэмплер.
        let bgl_glass = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl glass"),
            entries: &bgl_glass_entries(),
        });

        // Стекло SG-вариантов (SG8): то же + страница параметров (b5).
        // Дефолтный glass-пайплайн остаётся на bgl_glass без лишнего
        // биндинга.
        let bgl_glass_sg = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl glass sg"),
            entries: &bgl_glass_sg_entries(),
        });

        // Частицы (этап 17): записи + uniform системы (динамический offset)
        // + глубина для мягких частиц.
        let bgl_particles = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl particles"),
            entries: &bgl_particles_entries(),
        });

        // Вспышка поверхности (клик в «Поверхностях»): uniform mat4 модели
        // + vec4 цвета на кадр.
        let bgl_surface_flash = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl surface flash"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(80),
                },
                count: None,
            }],
        });

        // Контур выделения (Unity-стиль): маска R8, поиск края во фрагменте.
        let bgl_outline_edge = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl outline edge"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        FrameLayouts {
            bgl_frame,
            bgl_frame_compute,
            bgl_geometry,
            bgl_geometry_sg,
            bgl_cull_compute,
            bgl_shadow_vp,
            bgl_shadow_cull,
            bgl_light,
            bgl_sky,
            bgl_composite,
            bgl_blit,
            bgl_sg_post,
            bgl_gtao_main,
            bgl_gtao_denoise,
            bgl_sg_compute,
            bgl_taa,
            bgl_bloom,
            bgl_exposure,
            bgl_depth_pyramid_seed,
            bgl_depth_pyramid_down,
            bgl_dof,
            bgl_flares,
            bgl_decal,
            bgl_fog_scatter,
            bgl_fog_apply,
            bgl_ssr,
            bgl_cas,
            bgl_easu,
            bgl_rcas,
            bgl_shadow_march,
            bgl_shadow_taa,
            bgl_shadow_blur,
            bgl_gi_trace,
            bgl_ssr_fallback,
            bgl_gi_apply,
            bgl_pt,
            bgl_pt_filter,
            bgl_pt_post,
            bgl_indirect_apply,
            bgl_glass,
            bgl_glass_sg,
            bgl_particles,
            bgl_surface_flash,
            bgl_outline_edge,
        }
    }

    /// Модули шейдеров кадра: WGSL грузится include_str! и компилируется
    /// разом на старте — ошибки валидации видны до первого кадра.
    pub(crate) fn create_shaders(device: &Device) -> FrameShaders {
        let mesh_shader = shader(
            device,
            "mesh.wgsl",
            include_str!("../../../../shaders/mesh.wgsl"),
        );
        let shadow_shader = shader(
            device,
            "shadow.wgsl",
            include_str!("../../../../shaders/shadow.wgsl"),
        );
        let light_shader = shader(
            device,
            "light.wgsl",
            include_str!("../../../../shaders/light.wgsl"),
        );
        let sky_shader = shader(
            device,
            "sky.wgsl",
            include_str!("../../../../shaders/sky.wgsl"),
        );
        let composite_shader = shader(
            device,
            "composite.wgsl",
            include_str!("../../../../shaders/composite.wgsl"),
        );
        let blit_shader = shader(
            device,
            "blit.wgsl",
            include_str!("../../../../shaders/blit.wgsl"),
        );
        let gtao_shader = shader(
            device,
            "gtao.wgsl",
            include_str!("../../../../shaders/gtao.wgsl"),
        );
        let taa_shader = shader(
            device,
            "taa.wgsl",
            include_str!("../../../../shaders/taa.wgsl"),
        );
        let decal_shader = shader(
            device,
            "decal.wgsl",
            include_str!("../../../../shaders/decal.wgsl"),
        );
        let fog_scatter_shader = shader(
            device,
            "fog_scatter.wgsl",
            include_str!("../../../../shaders/fog_scatter.wgsl"),
        );
        let fog_apply_shader = shader(
            device,
            "fog_apply.wgsl",
            include_str!("../../../../shaders/fog_apply.wgsl"),
        );
        let ssr_shader = shader(
            device,
            "ssr.wgsl",
            include_str!("../../../../shaders/ssr.wgsl"),
        );
        let cas_shader = shader(
            device,
            "cas.wgsl",
            include_str!("../../../../shaders/cas.wgsl"),
        );
        let gi_trace_shader = shader(
            device,
            "gi_trace.wgsl",
            include_str!("../../../../shaders/gi_trace.wgsl"),
        );
        let gi_apply_shader = shader(
            device,
            "gi_apply.wgsl",
            include_str!("../../../../shaders/gi_apply.wgsl"),
        );
        let outline_shader = shader(
            device,
            "outline.wgsl",
            include_str!("../../../../shaders/outline.wgsl"),
        );
        let grid_shader = shader(
            device,
            "grid.wgsl",
            include_str!("../../../../shaders/grid.wgsl"),
        );
        let surface_flash_shader = shader(
            device,
            "surface_flash.wgsl",
            include_str!("../../../../shaders/surface_flash.wgsl"),
        );
        let bloom_shader = shader(
            device,
            "bloom.wgsl",
            include_str!("../../../../shaders/bloom.wgsl"),
        );
        let exposure_shader = shader(
            device,
            "exposure.wgsl",
            include_str!("../../../../shaders/exposure.wgsl"),
        );
        let dof_shader = shader(
            device,
            "dof.wgsl",
            include_str!("../../../../shaders/dof.wgsl"),
        );
        let flares_shader = shader(
            device,
            "flares.wgsl",
            include_str!("../../../../shaders/flares.wgsl"),
        );
        let shadow_blur_shader = shader(
            device,
            "shadow_blur.wgsl",
            include_str!("../../../../shaders/shadow_blur.wgsl"),
        );
        let shadow_march_shader = shader(
            device,
            "shadow_march.wgsl",
            include_str!("../../../../shaders/shadow_march.wgsl"),
        );
        let shadow_taa_shader = shader(
            device,
            "shadow_taa.wgsl",
            include_str!("../../../../shaders/shadow_taa.wgsl"),
        );
        let ssr_fallback_shader = shader(
            device,
            "ssr_fallback.wgsl",
            include_str!("../../../../shaders/ssr_fallback.wgsl"),
        );
        let pt_shader = shader(
            device,
            "pathtrace.wgsl",
            include_str!("../../../../shaders/pathtrace.wgsl"),
        );
        let indirect_apply_shader = shader(
            device,
            "indirect_apply.wgsl",
            include_str!("../../../../shaders/indirect_apply.wgsl"),
        );
        let glass_shader = shader(
            device,
            "glass.wgsl",
            include_str!("../../../../shaders/glass.wgsl"),
        );
        let particle_shader = shader(
            device,
            "particles.wgsl",
            include_str!("../../../../shaders/particles.wgsl"),
        );
        let cull_shader = shader(
            device,
            "cull.wgsl",
            include_str!("../../../../shaders/cull.wgsl"),
        );
        let shadow_cull_shader = shader(
            device,
            "shadow_cull.wgsl",
            include_str!("../../../../shaders/shadow_cull.wgsl"),
        );
        FrameShaders {
            blit_shader,
            bloom_shader,
            cas_shader,
            composite_shader,
            cull_shader,
            shadow_cull_shader,
            decal_shader,
            dof_shader,
            exposure_shader,
            flares_shader,
            fog_apply_shader,
            fog_scatter_shader,
            gi_apply_shader,
            gi_trace_shader,
            glass_shader,
            grid_shader,
            indirect_apply_shader,
            light_shader,
            mesh_shader,
            outline_shader,
            particle_shader,
            pt_shader,
            shadow_blur_shader,
            shadow_march_shader,
            shadow_shader,
            shadow_taa_shader,
            sky_shader,
            gtao_shader,
            ssr_fallback_shader,
            ssr_shader,
            taa_shader,
            surface_flash_shader,
        }
    }

    /// Пайплайны кадра: связывают лейауты с шейдерами; форматы таргетов —
    /// из gbuffer_spec/RenderTargets, расхождение ловит валидатор wgpu.
    pub(crate) fn create_pipelines(
        device: &Device,
        layouts: &FrameLayouts,
        shaders: &FrameShaders,
        target_format: TextureFormat,
    ) -> FramePipelines {
        let FrameLayouts {
            bgl_frame,
            bgl_frame_compute,
            bgl_geometry,
            bgl_cull_compute,
            bgl_shadow_vp,
            bgl_shadow_cull,
            bgl_light,
            bgl_sky,
            bgl_composite,
            bgl_blit,
            bgl_gtao_main,
            bgl_gtao_denoise,
            bgl_taa,
            bgl_bloom,
            bgl_exposure,
            bgl_depth_pyramid_seed,
            bgl_depth_pyramid_down,
            bgl_dof,
            bgl_flares,
            bgl_decal,
            bgl_fog_scatter,
            bgl_fog_apply,
            bgl_ssr,
            bgl_cas,
            bgl_easu,
            bgl_rcas,
            bgl_shadow_march,
            bgl_shadow_taa,
            bgl_shadow_blur,
            bgl_gi_trace,
            bgl_ssr_fallback,
            bgl_gi_apply,
            bgl_pt,
            bgl_pt_filter,
            bgl_pt_post,
            bgl_indirect_apply,
            bgl_glass,
            bgl_particles,
            bgl_surface_flash,
            bgl_outline_edge,
            ..
        } = layouts.clone();
        let FrameShaders {
            blit_shader,
            bloom_shader,
            cas_shader,
            composite_shader,
            cull_shader,
            shadow_cull_shader,
            decal_shader,
            dof_shader,
            exposure_shader,
            flares_shader,
            fog_apply_shader,
            fog_scatter_shader,
            gi_apply_shader,
            gi_trace_shader,
            glass_shader,
            grid_shader,
            indirect_apply_shader,
            light_shader,
            mesh_shader,
            outline_shader,
            particle_shader,
            pt_shader,
            shadow_blur_shader,
            shadow_march_shader,
            shadow_shader,
            shadow_taa_shader,
            sky_shader,
            gtao_shader,
            ssr_fallback_shader,
            ssr_shader,
            taa_shader,
            surface_flash_shader,
        } = shaders.clone();
        // --- Пайплайны -------------------------------------------------
        let shadow_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shadow depth"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_shadow_vp), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_shadow"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            // Фрагментная стадия (срез альфы, листва): depth-only запись
            // остаётся, цветовых целей нет.
            fragment: Some(FragmentState {
                module: &shadow_shader,
                entry_point: Some("fs_shadow"),
                targets: &[],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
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
        });

        // Скин-вариант shadow (этап 13c): + вторая vertex-запись, вход
        // vs_shadow_skinned (JOINTS/WEIGHTS, палитра в bgl_geometry@2).
        let shadow_skinned_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shadow depth skinned"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_shadow_vp), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_shadow_skinned"),
                buffers: &[Some(vertex_layout()), Some(skin_layout())],
                compilation_options: Default::default(),
            },
            // Фрагментная стадия (срез альфы, листва): depth-only запись
            // остаётся, цветовых целей нет.
            fragment: Some(FragmentState {
                module: &shadow_shader,
                entry_point: Some("fs_shadow"),
                targets: &[],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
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
        });

        // Грани точечных (38d): те же BGL, глубина — линейная дистанция
        // (перезапись z в vs_point_shadow; сэмплер сравнивает ту же величину).
        let shadow_point_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("point shadow depth"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_shadow_vp), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_point_shadow"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            // Фрагментная стадия (срез альфы, листва): depth-only запись
            // остаётся, цветовых целей нет.
            fragment: Some(FragmentState {
                module: &shadow_shader,
                entry_point: Some("fs_shadow"),
                targets: &[],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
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
        });
        // Скин-вариант граней (JOINTS/WEIGHTS второй записью).
        let shadow_point_skinned_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("point shadow depth skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_shadow_vp), Some(&bgl_geometry)],
                )),
                vertex: VertexState {
                    module: &shadow_shader,
                    entry_point: Some("vs_point_shadow_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                // Фрагментная стадия (срез альфы, листва): depth-only запись
                // остаётся, цветовых целей нет.
                fragment: Some(FragmentState {
                    module: &shadow_shader,
                    entry_point: Some("fs_shadow"),
                    targets: &[],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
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
            });

        let gbuffer_targets = gbuffer_target_states();
        let gbuffer_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("gbuffer"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &mesh_shader,
                entry_point: Some("vs_mesh"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &mesh_shader,
                entry_point: Some("fs_gbuffer"),
                targets: &gbuffer_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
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
        });

        // Скин-вариант gbuffer (этап 13c): vs_mesh_skinned с JOINTS/WEIGHTS.
        let gbuffer_skinned_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("gbuffer skinned"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &mesh_shader,
                entry_point: Some("vs_mesh_skinned"),
                buffers: &[Some(vertex_layout()), Some(skin_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &mesh_shader,
                entry_point: Some("fs_gbuffer"),
                targets: &gbuffer_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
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
        });

        // Material override (этап 34c): та же геометрия, что у gbuffer, но
        // атрибут режима пишется прямо в LightBuffer (свет-стадии скипнуты).
        let debug_override_shader = shader(
            device,
            "debug_override.wgsl",
            include_str!("../../../../shaders/debug_override.wgsl"),
        );
        let debug_override_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("debug override"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &debug_override_shader,
                entry_point: Some("vs_override"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &debug_override_shader,
                entry_point: Some("fs_override"),
                targets: &gbuffer_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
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
        });
        let debug_override_skinned_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("debug override skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_geometry)],
                )),
                vertex: VertexState {
                    module: &debug_override_shader,
                    entry_point: Some("vs_override_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &debug_override_shader,
                    entry_point: Some("fs_override"),
                    targets: &gbuffer_targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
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
            });

        // Wireframe (этап 34d): LineList по edge-индексам меша, один таргет
        // (LightBuffer), глубина read-only с pull-байсом — линии лежат на
        // поверхностях и без него мерцают z-файтингом.
        let debug_wireframe_shader = shader(
            device,
            "debug_wireframe.wgsl",
            include_str!("../../../../shaders/debug_wireframe.wgsl"),
        );
        // Без depth bias: WebGPU запрещает bias для не-triangle топологий;
        // LessEqual хватает — глубина рёбер совпадает с глубиной поверхности.
        let wireframe_depth = || DepthStencilState {
            format: gbuffer_spec::DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let debug_wireframe_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("debug wireframe"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &debug_wireframe_shader,
                entry_point: Some("vs_wireframe"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &debug_wireframe_shader,
                entry_point: Some("fs_wireframe"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState {
                topology: PrimitiveTopology::LineList,
                ..Default::default()
            },
            depth_stencil: Some(wireframe_depth()),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        // Overdraw-хитмапы (этап 34e): те же дро, аддитивный блендинг 1/32
        // на слой, depth test off — счёт слоёв читает композит (jet-шкала).
        let overdraw_blend = Some(BlendState {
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
        });
        let overdraw_targets = &[Some(ColorTargetState {
            format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
            blend: overdraw_blend,
            write_mask: ColorWrites::ALL,
        })];
        let debug_overdraw_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("debug overdraw"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &debug_override_shader,
                entry_point: Some("vs_override"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &debug_override_shader,
                entry_point: Some("fs_overdraw"),
                targets: overdraw_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let debug_overdraw_skinned_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("debug overdraw skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_geometry)],
                )),
                vertex: VertexState {
                    module: &debug_override_shader,
                    entry_point: Some("vs_override_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &debug_override_shader,
                    entry_point: Some("fs_overdraw"),
                    targets: overdraw_targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        let debug_wireframe_skinned_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("debug wireframe skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_geometry)],
                )),
                vertex: VertexState {
                    module: &debug_wireframe_shader,
                    entry_point: Some("vs_wireframe_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &debug_wireframe_shader,
                    entry_point: Some("fs_wireframe"),
                    targets: &[Some(ColorTargetState {
                        format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState {
                    topology: PrimitiveTopology::LineList,
                    ..Default::default()
                },
                depth_stencil: Some(wireframe_depth()),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        // Оверлей редактора (этап 3): инвертированный хулл выделенного
        // инстанса. Depth read-only (тест по готовой глубине, запись —
        // только в fogged), cull Front — рисуются задние грани расширенного
        // хулла = силуэт. Материалы инстансов не трогает (PT-сброс не нужен).
        // Контур выделения (Unity-стиль), шаг 1: заливка выделенных
        // инстансов в маску R8 по глубине сцены (read-only LessEqual,
        // cull нет — плоскости тоже дают силуэт).
        let selection_mask_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("editor selection mask"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &outline_shader,
                entry_point: Some("vs_selection_mask"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &outline_shader,
                entry_point: Some("fs_selection_mask"),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::R8Unorm,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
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
        });
        // Шаг 2: fullscreen поиск края маски (крест Робертса) — оранжевый
        // контур ~2 px с мягкой альфой поверх кадра (fogged, до TAA).
        let outline_edge_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("editor outline edge"),
            layout: Some(&pipeline_layout(device, &[Some(&bgl_outline_edge)])),
            vertex: fullscreen_vertex_state(&outline_shader),
            fragment: Some(FragmentState {
                module: &outline_shader,
                entry_point: Some("fs_outline_edge"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Сетка земли редактора (этап 24a): CPU-линии одним LineList-дро.
        // Blend поверх кадра (fogged), глубина read-only LessEqual — сетка
        // за геометрией скрыта. Материалы не трогает (PT-сброс не нужен).
        let grid_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("editor grid"),
            layout: Some(&pipeline_layout(device, &[Some(&bgl_frame)])),
            vertex: VertexState {
                module: &grid_shader,
                entry_point: Some("vs_grid"),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: 24,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &[
                        VertexAttribute {
                            offset: 0,
                            shader_location: 0,
                            format: VertexFormat::Float32x3,
                        },
                        VertexAttribute {
                            offset: 12,
                            shader_location: 1,
                            format: VertexFormat::Float32x3,
                        },
                    ],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &grid_shader,
                entry_point: Some("fs_grid"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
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
        });
        let grid_vertex_capacity: u64 = 256 * 1024; // f32 (1 МиБ)
        let grid_vertex_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("editor grid lines"),
            size: grid_vertex_capacity * 4,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // Вспышка поверхности (клик в «Поверхностях» инспектора): CPU-
        // треугольники локальных координат одним TriangleList-дро. Аддитив
        // в fogged (как свет в LightBuffer) — видна на любом альбедо;
        // глубина read-only LessEqual + bias: совпадает с полигонами меша
        // без z-fight. Начальная ёмкость — 1 МиБ f32, растёт по ассету.
        let surface_flash_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("surface flash"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_surface_flash)],
            )),
            vertex: VertexState {
                module: &surface_flash_shader,
                entry_point: Some("vs_surface_flash"),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: 12,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &[VertexAttribute {
                        offset: 0,
                        shader_location: 0,
                        format: VertexFormat::Float32x3,
                    }],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &surface_flash_shader,
                entry_point: Some("fs_surface_flash"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    // Аддитив по rgb (альфа кадра не трогаем) — как у света.
                    blend: Some(Self::light_blend()),
                    write_mask: ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                // Сдвиг к камере — в вершинном шейдере (−w·ε в клипе): bias
                // для float-глубины работает в сырых единицах глубины и
                // константой лишь уводит вспышку за поверхность.
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let surface_flash_vertex_capacity: u64 = 256 * 1024; // f32 (1 МиБ)
        let surface_flash_vertex_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("surface flash verts"),
            size: surface_flash_vertex_capacity * 4,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // Свет копится аддитивно в LightBuffer, где уже лежит emissive (Flax).
        let additive = Self::light_blend();
        let light_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("deferred light"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_light)],
            )),
            vertex: fullscreen_vertex_state(&light_shader),
            fragment: Some(FragmentState {
                module: &light_shader,
                entry_point: Some("fs_deferred_light"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: Some(additive),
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

        let sky_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("sky"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_sky)],
            )),
            vertex: fullscreen_vertex_state(&sky_shader),
            fragment: Some(FragmentState {
                module: &sky_shader,
                entry_point: Some("fs_sky"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let composite_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("post composite"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_composite)],
            )),
            vertex: fullscreen_vertex_state(&composite_shader),
            fragment: Some(FragmentState {
                module: &composite_shader,
                entry_point: Some("fs_composite"),
                targets: &[Some(ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let post_blit_targets = [Some(ColorTargetState {
            format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
            blend: None,
            write_mask: ColorWrites::ALL,
        })];
        let post_blit_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("sg post readback blit"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_blit)],
            )),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_blit"),
                targets: &post_blit_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let blit_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("blit copy"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_blit)],
            )),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_blit"),
                targets: &[Some(ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // GTAO (XeGTAO-подобный, compute): интеграл + две итерации денойза.
        let gtao_main_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("gtao main"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_gtao_main)],
            )),
            module: &gtao_shader,
            entry_point: Some("cs_main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let gtao_denoise_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("gtao denoise"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_gtao_denoise)],
            )),
            module: &gtao_shader,
            entry_point: Some("cs_denoise"),
            compilation_options: Default::default(),
            cache: None,
        });
        let gtao_denoise_final_pipeline =
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("gtao denoise final"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame_compute), Some(&bgl_gtao_denoise)],
                )),
                module: &gtao_shader,
                entry_point: Some("cs_denoise_final"),
                compilation_options: Default::default(),
                cache: None,
            });

        let taa_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("taa resolve"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_taa)],
            )),
            vertex: fullscreen_vertex_state(&taa_shader),
            fragment: Some(FragmentState {
                module: &taa_shader,
                entry_point: Some("fs_taa"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Bloom (Beautify): bright-pass + даунсемпл и прогрессивный апсемпл.
        let bloom_fragment = |entry: &'static str| FragmentState {
            module: &bloom_shader,
            entry_point: Some(entry),
            targets: &[Some(ColorTargetState {
                format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        };
        let bloom_down0_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("bloom down0"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_bloom)],
            )),
            vertex: fullscreen_vertex_state(&bloom_shader),
            fragment: Some(bloom_fragment("fs_bloom_down0")),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let bloom_down_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("bloom down"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_bloom)],
            )),
            vertex: fullscreen_vertex_state(&bloom_shader),
            fragment: Some(bloom_fragment("fs_bloom_down")),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let bloom_up_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("bloom up"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_bloom)],
            )),
            vertex: fullscreen_vertex_state(&bloom_shader),
            fragment: Some(bloom_fragment("fs_bloom_up")),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Автоэкспозиция (Beautify): compute-редукция средней яркости.
        let exposure_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("eye adaptation"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_exposure)],
            )),
            module: &exposure_shader,
            entry_point: Some("cs_exposure"),
            compilation_options: Default::default(),
            cache: None,
        });

        // Пирамида глубины (этап 34b): сид и max-даунсемпл 2×2; модуль общий,
        // лейауты разные (texture_depth_2d vs texture_2d<f32>).
        let depth_pyramid_shader = shader(
            device,
            "depth_pyramid.wgsl",
            include_str!("../../../../shaders/depth_pyramid.wgsl"),
        );
        let depth_pyramid_seed_pipeline =
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("depth pyramid seed"),
                layout: Some(&pipeline_layout(device, &[Some(&bgl_depth_pyramid_seed)])),
                module: &depth_pyramid_shader,
                entry_point: Some("cs_seed"),
                compilation_options: Default::default(),
                cache: None,
            });
        let depth_pyramid_down_pipeline =
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("depth pyramid downsample"),
                layout: Some(&pipeline_layout(device, &[Some(&bgl_depth_pyramid_down)])),
                module: &depth_pyramid_shader,
                entry_point: Some("cs_downsample"),
                compilation_options: Default::default(),
                cache: None,
            });

        // DoF v1 (Beautify «Blur»): CoC-размытие выхода TAA.
        let dof_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("dof"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_dof)],
            )),
            vertex: fullscreen_vertex_state(&dof_shader),
            fragment: Some(FragmentState {
                module: &dof_shader,
                entry_point: Some("fs_dof"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Lens flares (Beautify): anamorphic + sun ghosts/galo, ¼-res.
        let flares_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("lens flares"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_flares)],
            )),
            vertex: fullscreen_vertex_state(&flares_shader),
            fragment: Some(FragmentState {
                module: &flares_shader,
                entry_point: Some("fs_flares"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Декали (50a): blend выключен — шейдер читает копии GBuffer и лерпит
        // каналы сам, флаги DecalSnapshot.blend дают честное «канал не трогать».
        let decal_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("decals"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_decal)],
            )),
            vertex: VertexState {
                module: &decal_shader,
                entry_point: Some("vs_decal"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &decal_shader,
                entry_point: Some("fs_decal"),
                targets: &[
                    // MRT0 light_buffer — декали его не пишут, но пасс связан
                    // с 6-таргетным фреймбуфером.
                    Some(ColorTargetState {
                        format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                        blend: None,
                        write_mask: ColorWrites::empty(),
                    }),
                    Some(ColorTargetState {
                        format: gbuffer_spec::GBUFFER_FORMATS[0],
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                    // gbuffer1: нормали (RG) + roughness (B), альфа не трогаем.
                    Some(ColorTargetState {
                        format: gbuffer_spec::GBUFFER_FORMATS[1],
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                    // gbuffer2: металличность (R) — флагом; остальное из копии.
                    Some(ColorTargetState {
                        format: gbuffer_spec::GBUFFER_FORMATS[2],
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                    Some(ColorTargetState {
                        format: gbuffer_spec::VELOCITY_FORMAT,
                        blend: None,
                        write_mask: ColorWrites::empty(),
                    }),
                    // Material Mask: uint-таргет без блендинга — пишем бит поверх.
                    Some(ColorTargetState {
                        format: TextureFormat::R32Uint,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                ],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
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
        });

        let fog_scatter_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("fog scatter"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame_compute), Some(&bgl_fog_scatter)],
                )),
                module: &fog_scatter_shader,
                entry_point: Some("cs_froxel"),
                compilation_options: Default::default(),
                cache: None,
            });

        let fog_apply_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("fog apply"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_fog_apply)],
            )),
            vertex: fullscreen_vertex_state(&fog_apply_shader),
            fragment: Some(FragmentState {
                module: &fog_apply_shader,
                entry_point: Some("fs_fog_apply"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let ssr_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("ssr"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_ssr)],
            )),
            vertex: fullscreen_vertex_state(&ssr_shader),
            fragment: Some(FragmentState {
                module: &ssr_shader,
                entry_point: Some("fs_ssr"),
                targets: &[
                    Some(ColorTargetState {
                        format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                    // Маска промахов для BVH-фолбэка (фаза 5c).
                    Some(ColorTargetState {
                        format: TextureFormat::R8Unorm,
                        blend: None,
                        write_mask: ColorWrites::RED,
                    }),
                ],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let cas_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("cas"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_cas)],
            )),
            vertex: fullscreen_vertex_state(&cas_shader),
            fragment: Some(FragmentState {
                module: &cas_shader,
                entry_point: Some("fs_cas"),
                targets: &[Some(ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Мягкие тени Tiny Glade (фаза 5b): марч по атласу и накопление.
        let shadow_r8 = || {
            Some(ColorTargetState {
                format: TextureFormat::R8Unorm,
                blend: None,
                write_mask: ColorWrites::ALL,
            })
        };
        let shadow_march_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shadow march"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_shadow_march)],
            )),
            vertex: fullscreen_vertex_state(&shadow_march_shader),
            fragment: Some(FragmentState {
                module: &shadow_march_shader,
                entry_point: Some("fs_march"),
                targets: &[shadow_r8()],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let shadow_taa_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shadow taa"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_shadow_taa)],
            )),
            vertex: fullscreen_vertex_state(&shadow_taa_shader),
            fragment: Some(FragmentState {
                module: &shadow_taa_shader,
                entry_point: Some("fs_resolve"),
                targets: &[shadow_r8()],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Blur поля видимости теней: сепарабельный H/V над R8 (vis/tmp).
        let make_blur_pipeline = |label: &str, entry: &str| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_shadow_blur)],
                )),
                vertex: fullscreen_vertex_state(&shadow_blur_shader),
                fragment: Some(FragmentState {
                    module: &shadow_blur_shader,
                    entry_point: Some(entry),
                    targets: &[shadow_r8()],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let shadow_blur_pipeline_h = make_blur_pipeline("shadow blur h", "fs_blur_h");
        let shadow_blur_pipeline_v = make_blur_pipeline("shadow blur v", "fs_blur_v");

        // SSR-фолбэк (фаза 5c): компакция промахов и трасса по BVH.
        let ssr_compact_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("ssr compact"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame_compute), Some(&bgl_ssr_fallback)],
                )),
                module: &ssr_fallback_shader,
                entry_point: Some("cs_compact"),
                compilation_options: Default::default(),
                cache: None,
            });
        let ssr_zero_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("ssr zero"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_ssr_fallback)],
            )),
            module: &ssr_fallback_shader,
            entry_point: Some("cs_zero"),
            compilation_options: Default::default(),
            cache: None,
        });
        let ssr_fallback_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("ssr fallback"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame_compute), Some(&bgl_ssr_fallback)],
                )),
                module: &ssr_fallback_shader,
                entry_point: Some("cs_fallback"),
                compilation_options: Default::default(),
                cache: None,
            });

        // Path tracer (фаза 5d, webray-style): прогрессивное накопление.
        // Структура Unigine: сэмпл-генератор и temporal-накопитель — два
        // пайплайна одной группы (cs_trace → pt_raw, cs_resolve → pt_display).
        let pt_trace_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pathtrace trace"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_pt)],
            )),
            module: &pt_shader,
            entry_point: Some("cs_trace"),
            compilation_options: Default::default(),
            cache: None,
        });
        let pt_resolve_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("pathtrace resolve"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame_compute), Some(&bgl_pt)],
                )),
                module: &pt_shader,
                entry_point: Some("cs_resolve"),
                compilation_options: Default::default(),
                cache: None,
            });
        // Пространственный денойз свежего сэмпла (à-trous, порядок Unigine
        // «денойз → temporal»): между cs_trace и cs_resolve, 1–4 итерации.
        let pt_filter_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pathtrace filter"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_pt_filter)],
            )),
            module: &pt_shader,
            entry_point: Some("cs_filter"),
            compilation_options: Default::default(),
            cache: None,
        });
        let pt_post_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pathtrace post"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_pt_post)],
            )),
            module: &pt_shader,
            entry_point: Some("cs_filter_display"),
            compilation_options: Default::default(),
            cache: None,
        });

        // Непрямое освещение (фаза 5e): аддитивное применение накопленного
        // терма к LightBuffer — тот же аддитивный блендинг, что у deferred_light.
        let indirect_apply_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("indirect apply"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_indirect_apply)],
            )),
            vertex: fullscreen_vertex_state(&indirect_apply_shader),
            fragment: Some(FragmentState {
                module: &indirect_apply_shader,
                entry_point: Some("fs_indirect_apply"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: Some(additive),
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

        // Копия fogged → scene_color для стекла: fs_blit, но в HDR-формате
        // LightBuffer (blit_pipeline целится в свопчейн).
        let scene_color_copy_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("scene color copy"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_blit)],
            )),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_blit"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Стекло (webray-диэлектрик в реальном времени): forward-пасс поверх
        // LightBuffer, depth read-only, цвет — replace (фон внутри рефракции).
        let glass_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("glass forward"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_glass)],
            )),
            vertex: VertexState {
                module: &glass_shader,
                entry_point: Some("vs_glass"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &glass_shader,
                entry_point: Some("fs_glass"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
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
        });

        // Частицы (этап 17): квад из статичного вершинного буфера, инстансы
        // — записи storage-буфера. Depth read-only (тест по готовой глубине,
        // запись не нужна — прозрачные). Два режима блендинга: additive
        // (RGB One/One) и классический alpha (записи сортирует CPU).
        let particle_vertex_layout = wgpu::VertexBufferLayout {
            array_stride: 8,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 0,
                shader_location: 0,
            }],
        };
        let particle_depth = DepthStencilState {
            format: gbuffer_spec::DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            // Equal-случай разрешаем: частица вплотную к поверхности не
            // мерцает (строгий Less отрезал бы и её).
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let mk_particle_pipeline = |label: &'static str, blend: BlendState, writes: ColorWrites| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_particles)],
                )),
                vertex: VertexState {
                    module: &particle_shader,
                    entry_point: Some("vs_particles"),
                    buffers: &[Some(particle_vertex_layout.clone())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &particle_shader,
                    entry_point: Some("fs_particles"),
                    targets: &[Some(ColorTargetState {
                        format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                        blend: Some(blend),
                        write_mask: writes,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: Some(particle_depth.clone()),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let particle_pipeline_additive = mk_particle_pipeline(
            "particles additive",
            BlendState {
                color: BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: BlendComponent::REPLACE,
            },
            // Канал альфы LightBuffer не трогаем (как indirect_apply).
            ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
        );
        let particle_pipeline_alpha = mk_particle_pipeline(
            "particles alpha",
            BlendState {
                color: BlendComponent {
                    src_factor: wgpu::BlendFactor::SrcAlpha,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: BlendComponent::REPLACE,
            },
            ColorWrites::ALL,
        );

        // FSR 1.0 (фаза 5): EASU (sharpened → upscaled) и RCAS (upscaled →
        // вывод). Оба в формате таргета; шарпénинг только при апскейле.
        let easu_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("fsr easu"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_easu)],
            )),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_easu"),
                targets: &[Some(ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let rcas_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("fsr rcas"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_rcas)],
            )),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_rcas"),
                targets: &[Some(ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let gi_trace_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("gi trace"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_gi_trace)],
            )),
            vertex: fullscreen_vertex_state(&gi_trace_shader),
            fragment: Some(FragmentState {
                module: &gi_trace_shader,
                entry_point: Some("fs_gi_trace"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let gi_apply_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("gi apply"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_gi_apply)],
            )),
            vertex: fullscreen_vertex_state(&gi_apply_shader),
            fragment: Some(FragmentState {
                module: &gi_apply_shader,
                entry_point: Some("fs_gi_apply"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::LIGHT_BUFFER_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Куллинг (фаза 5): фрустум-компакция. Счётчики обнуляет CPU
        // (заголовок + аргументы перезаписываются каждый кадр) — cs_zero
        // больше не нужен.
        let cull_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("cull"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_cull_compute)],
            )),
            module: &cull_shader,
            entry_point: Some("cs_cull"),
            compilation_options: Default::default(),
            cache: None,
        });
        // Отсев кастеров теней (38c): та же атомарная компакция, что cs_cull,
        // но по объёмам теней (каскады CSM, с 38d грани точечных) и с фильтром
        // cast_shadows (38a, params2.w).
        let shadow_cull_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("shadow cull"),
                layout: Some(&pipeline_layout(device, &[Some(&bgl_shadow_cull)])),
                module: &shadow_cull_shader,
                entry_point: Some("cs_shadow_cull"),
                compilation_options: Default::default(),
                cache: None,
            });
        FramePipelines {
            shadow_pipeline,
            shadow_skinned_pipeline,
            shadow_point_pipeline,
            shadow_point_skinned_pipeline,
            gbuffer_pipeline,
            gbuffer_skinned_pipeline,
            debug_override_pipeline,
            debug_override_skinned_pipeline,
            debug_wireframe_pipeline,
            debug_wireframe_skinned_pipeline,
            debug_overdraw_pipeline,
            debug_overdraw_skinned_pipeline,
            selection_mask_pipeline,
            outline_edge_pipeline,
            grid_pipeline,
            light_pipeline,
            sky_pipeline,
            composite_pipeline,
            post_blit_pipeline,
            blit_pipeline,
            gtao_main_pipeline,
            gtao_denoise_pipeline,
            gtao_denoise_final_pipeline,
            taa_pipeline,
            bloom_down0_pipeline,
            bloom_down_pipeline,
            bloom_up_pipeline,
            dof_pipeline,
            flares_pipeline,
            decal_pipeline,
            fog_apply_pipeline,
            ssr_pipeline,
            cas_pipeline,
            shadow_blur_pipeline_h,
            shadow_blur_pipeline_v,
            shadow_march_pipeline,
            shadow_taa_pipeline,
            indirect_apply_pipeline,
            scene_color_copy_pipeline,
            glass_pipeline,
            particle_pipeline_additive,
            particle_pipeline_alpha,
            easu_pipeline,
            rcas_pipeline,
            gi_trace_pipeline,
            gi_apply_pipeline,
            cull_pipeline,
            shadow_cull_pipeline,
            exposure_pipeline,
            depth_pyramid_seed_pipeline,
            depth_pyramid_down_pipeline,
            fog_scatter_pipeline,
            ssr_compact_pipeline,
            ssr_zero_pipeline,
            ssr_fallback_pipeline,
            pt_trace_pipeline,
            pt_resolve_pipeline,
            pt_filter_pipeline,
            pt_post_pipeline,
            grid_vertex_buffer,
            grid_vertex_capacity,
            surface_flash_pipeline,
            surface_flash_vertex_buffer,
            surface_flash_vertex_capacity,
        }
    }

    /// Uniform/storage-буферы кадра и их базовые бинд-группы: frame,
    /// geometry, cull, каскады теней, декали.
    pub(crate) fn create_buffers(device: &Device, layouts: &FrameLayouts, size: (u32, u32)) -> FrameBuffers {
        let FrameLayouts {
            bgl_frame,
            bgl_frame_compute,
            bgl_geometry,
            // Кулл-группа собирается в build_groups (биндит пирамиду глубины).
            bgl_cull_compute: _,
            bgl_shadow_vp,
            bgl_shadow_cull,
            // Декальная группа собирается в build_rt_groups (с копиями GBuffer).
            bgl_decal: _,
            ..
        } = layouts.clone();
        // --- Uniform-буферы и группы --------------------------------------
        let frame_buffer = uniform_buffer(device, "frame uniform", FRAME_UNIFORM_SIZE);
        let lights_buffer = uniform_buffer(device, "lights uniform", LIGHTS_UNIFORM_SIZE);
        let post_params_buffer = uniform_buffer(device, "post params", POST_PARAMS_SIZE);
        let fog_volumes_buffer = uniform_buffer(device, "fog volumes", FOG_VOLUMES_UNIFORM_SIZE);
        let fog_params_buffer = uniform_buffer(device, "fog params", FOG_PARAMS_UNIFORM_SIZE);
        // Состояние автоэкспозиции (adapted живёт между кадрами; ресайз не
        // пересоздаёт — адаптация не рвётся).
        let exposure_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("exposure state"),
            size: 16,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: true,
        });
        exposure_buffer_mapped_init(&exposure_buffer);
        let cluster_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("light clusters"),
            size: CLUSTER_BUFFER_SIZE,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let gi_proxy_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("gi proxies"),
            size: GI_PROXY_BUFFER_SIZE,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Запечённые объёмы световых проб (APV этап 2, мультивольюмы):
        // meta — uniform-таблица (шапка 4 f32 + MAX_PROBE_TABLE_ENTRIES × 16 f32),
        // нулевая запись = «вольюмов нет», шейдеры фолбэкаются на hemi;
        // SH-атлас — минимальная вместимость на старте, растёт
        // ensure_probe_capacity.
        let probe_meta_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("probe meta"),
            size: crate::probe::PROBE_TABLE_BYTES as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let probe_sh_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("probe sh"),
            size: PROBE_SH_INITIAL,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Палитра скиннинга (этап 13c): начально 256 матриц (4 персонажа
        // по 64 джойнта); растёт через ensure_skin_capacity.
        let skin_palette_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("skin palette"),
            size: SKIN_PALETTE_INITIAL * 64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Кастомные параметры поверхностей (42a): минимальный блок 16 Б —
        // лейаут проекта неизвестен до кадра; растёт через
        // ensure_surface_params_capacity (смена layout тоже).
        let sg_surface_params_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("sg surface params"),
            size: 16,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Материальный набор (42b) — зеркально поверхностному.
        let sg_material_params_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("sg material params"),
            size: 16,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Инстансы (фаза 5): один storage-буфер записей по 256 байт.
        let instances_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("instances storage"),
            size: INSTANCE_RECORD_SIZE * MAX_INSTANCES as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        // Параметры графов (SG8): страницы uniform, размер статичен.
        let graph_params_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("sg graph params"),
            size: (SG_PARAMS_PAGES * crate::shader_graph::SG_PARAMS_PAGE_FLOATS * 4) as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Cull-буфер: счётчики + indirect-аргументы + списки видимых.
        // INDIRECT — draw_indexed_indirect читает аргументы отсюда же.
        // Раскладка зависит от числа мешей — растёт через ensure_cull_capacity.
        let cull_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("cull buffer"),
            size: cull_buffer_size(INITIAL_MESH_CAPACITY),
            usage: BufferUsages::STORAGE
                | BufferUsages::INDIRECT
                | BufferUsages::COPY_DST
                | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        // Окклюзионный куллинг (Hi-Z против пирамиды глубины кадра N−1).
        // Счётчики создаются нулевыми: [id объекта, счётчик кадров в
        // окклюзии] на инстанс — шейдер сам перепривязывает слот при смене
        // объекта, протухший счётчик чужой объект не роняет.
        let occl_counters = device.create_buffer(&BufferDescriptor {
            label: Some("occlusion counters"),
            size: MAX_INSTANCES as u64 * 2 * 4,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let occl_stats_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("occlusion stats"),
            size: 16,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        // Флаги видимости по слоту инстанса (0 = видим — буфер нулевой;
        // 1 = окклюзирован). Персистентны; CPU забирает readback'ом.
        let occl_flags = device.create_buffer(&BufferDescriptor {
            label: Some("occlusion flags"),
            size: MAX_INSTANCES as u64 * 4,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let occl_params_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("occlusion params"),
            // COPY_SRC — readback отладки значений в шейдере. 32 Б:
            // настройки + позиция камеры кадра N−1 (см. OcclParams в cull.wgsl).
            size: 32,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        // Список SSR-промахов: слово 0 — счётчик, дальше упакованные пиксели.
        let ssr_miss_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("ssr miss list"),
            size: (1 + SSR_MISS_CAP) * 4,
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        // Частицы (этап 17): буфер записей (растёт через
        // ensure_particle_capacity), uniforms систем (слот 256 Б на систему)
        // и статичный квад (2 треугольника, corner ±0.5).
        let particle_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("particles storage"),
            size: particle_buffer_size(PARTICLE_INITIAL_CAPACITY),
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let particle_params_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("particles system params"),
            size: crate::snapshot::MAX_PARTICLE_SYSTEMS as u64 * UNIFORM_SLOT_BYTES,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let particle_vertex_buffer = {
            // Квад 2 треугольниками, corner ±0.5 (то же, что stage::f32_bytes).
            let quad: Vec<f32> = vec![
                -0.5, -0.5, 0.5, -0.5, 0.5, 0.5, -0.5, -0.5, 0.5, 0.5, -0.5, 0.5,
            ];
            let bytes =
                unsafe { std::slice::from_raw_parts(quad.as_ptr().cast::<u8>(), quad.len() * 4) };
            use wgpu::util::DeviceExt;
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("particle quad"),
                contents: bytes,
                usage: BufferUsages::VERTEX,
            })
        };
        // Накопители path tracer'а: слот на пиксель (rgb-сумма, счётчик).
        // Два буфера — ping-pong истории (см. pt_accum_a/b).
        let pt_accum_a = device.create_buffer(&BufferDescriptor {
            label: Some("pt accumulation a"),
            size: pt_accum_size(size),
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let pt_accum_b = device.create_buffer(&BufferDescriptor {
            label: Some("pt accumulation b"),
            size: pt_accum_size(size),
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        // Вторые моменты (суммы квадратов): ping-pong и EMA-вес совпадают с
        // accum, var = E[X²] − E[X]² → σ распределения пикселя (см. комментарий
        // у pt_sq_a/b и PT_TEMPORAL_OUTLIER_K в stage.rs).
        let pt_sq_a = device.create_buffer(&BufferDescriptor {
            label: Some("pt second moment a"),
            size: pt_accum_size(size),
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let pt_sq_b = device.create_buffer(&BufferDescriptor {
            label: Some("pt second moment b"),
            size: pt_accum_size(size),
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let pt_sample = device.create_buffer(&BufferDescriptor {
            label: Some("pt sample"),
            size: pt_accum_size(size),
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        // Рабочие буферы денойза à-trous (царапина кадра, НЕ ping-pong по
        // кадрам): цепочка итераций pt_sample→a→b→a→b, cs_resolve всегда
        // читает b (identity-режим тоже пишет в b).
        let pt_filter_a = device.create_buffer(&BufferDescriptor {
            label: Some("pt filter a"),
            size: pt_accum_size(size),
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let pt_filter_b = device.create_buffer(&BufferDescriptor {
            label: Some("pt filter b"),
            size: pt_accum_size(size),
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        // Шаги итераций à-trous (константы): 7 слотов по UNIFORM_SLOT_BYTES —
        // 4 итерации pre-фильтра (1/2/4/8), identity (1), 2 итерации
        // пост-полировки (4/8). Флаг денойза в frame.shadows.w — буфер
        // пишется один раз.
        let pt_filter_params = device.create_buffer(&BufferDescriptor {
            label: Some("pt filter params"),
            size: 7 * UNIFORM_SLOT_BYTES,
            usage: BufferUsages::UNIFORM,
            mapped_at_creation: true,
        });
        {
            let steps: [f32; 7] = [1.0, 2.0, 4.0, 8.0, 1.0, 4.0, 8.0];
            let mut p = pt_filter_params
                .get_mapped_range_mut(..)
                .expect("params map");
            for (slot, step) in steps.iter().enumerate() {
                let off = slot * UNIFORM_SLOT_BYTES as usize;
                p.slice(off..off + 4)
                    .copy_from_slice(&step.to_ne_bytes());
            }
        }
        pt_filter_params.unmap();
        // Альбедо-текстуры материалов (этап 7b): массив слоёв одной
        // размерности; заливка ленивая из библиотеки снапшота
        // (ensure_textures), слой 0 инициализирован белым. Число слоёв
        // растёт с библиотекой (кап снят, пересоздание при росте).
        let material_tex = device.create_texture(&TextureDescriptor {
            label: Some("material textures"),
            size: Extent3d {
                width: crate::textures::TEXTURE_SIZE,
                height: crate::textures::TEXTURE_SIZE,
                depth_or_array_layers: INITIAL_TEXTURE_LAYERS,
            },
            mip_level_count: crate::textures::TEXTURE_MIP_LEVELS,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let material_tex_view = material_tex.create_view(&TextureViewDescriptor {
            label: Some("material textures view"),
            dimension: Some(TextureViewDimension::D2Array),
            ..Default::default()
        });
        let material_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("material sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            // Мип-цепочки слоёв (импорт текстур по образцу Unigine) —
            // трилинейная фильтрация.
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        // Сэмплер ClampToEdge (SG26e): текстурные ноды шейдер-графа с флагом
        // clamp (UI-виджет в «Деталях») — выбор сэмплера статический, на
        // кодогене (вариант пересобирается при смене флага).
        let material_sampler_clamp = device.create_sampler(&SamplerDescriptor {
            label: Some("material sampler clamp"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        // Карты данных материала (44b): normal/MR — ЛИНЕЙНЫЙ массив
        // (rgba8unorm — БЕЗ sRGB-декода: данные, не цвет). Слой 0 — белый;
        // использование слоя 0 шейдер гасит селектом.
        let material_data_tex = device.create_texture(&TextureDescriptor {
            label: Some("material data textures"),
            size: Extent3d {
                width: crate::textures::TEXTURE_SIZE,
                height: crate::textures::TEXTURE_SIZE,
                depth_or_array_layers: INITIAL_TEXTURE_LAYERS,
            },
            mip_level_count: crate::textures::TEXTURE_MIP_LEVELS,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let material_data_tex_view = material_data_tex.create_view(&TextureViewDescriptor {
            label: Some("material data textures view"),
            dimension: Some(TextureViewDimension::D2Array),
            ..Default::default()
        });
        let frame_group = Self::build_frame_group(
            device,
            &bgl_frame,
            &frame_buffer,
            &lights_buffer,
            &cluster_buffer,
            &material_tex_view,
            &material_sampler,
            &post_params_buffer,
            &material_data_tex_view,
            &material_sampler_clamp,
        );
        let frame_group_compute = device.create_bind_group(&BindGroupDescriptor {
            label: Some("frame group compute"),
            layout: &bgl_frame_compute,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: frame_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: lights_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: post_params_buffer.as_entire_binding(),
                },
            ],
        });
        // Геометрия кадра: одна группа на все меши — динамический offset
        // ведёт биндинг на регион списка видимых своего меша (256-байтное
        // выравнивание соблюдено), число мешей ограничено лишь ёмкостью
        // cull-буфера (ensure_cull_capacity).
        let geometry_group = Self::build_geometry_group(
            device,
            &bgl_geometry,
            &instances_buffer,
            &cull_buffer,
            &skin_palette_buffer,
        );
        // SG-вариант (SG8): тот же набор + страница параметров (b3) +
        // теневой атлас (SG12, b6/b7). Создаётся ПОСЛЕ атласа — см. ниже,
        // перед RenderTargets (build_geometry_sg_group биндит его).
        // Cull-группа строится в build_groups (после RenderTargets) —
        // окклюзионный тест cs_cull биндит пирамиду глубины.

        // Отсев кастеров теней (38c): заголовок/аргументы пишет CPU каждый
        // кадр, списки — cs_shadow_cull; биндится vs_shadow (динамический
        // offset списка) и draw_indexed_indirect. Лейаут на ВСЕ 40 объёмов:
        // 38d добавит грани точечных без переезда региона.
        let shadow_cull_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("shadow cull buffer"),
            size: shadow_cull_buffer_size(INITIAL_MESH_CAPACITY),
            usage: BufferUsages::STORAGE | BufferUsages::INDIRECT | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // VP теневых объёмов: CPU пишет активные каскады (с 38d — грани)
        // каждый кадр, cs_shadow_cull тестирует сферы против их плоскостей.
        let shadow_volume_vps =
            uniform_buffer(device, "shadow volume vps", MAX_SHADOW_VOLUMES * 64);
        let shadow_cull_group = Self::build_shadow_cull_group(
            device,
            &bgl_shadow_cull,
            &instances_buffer,
            &shadow_cull_buffer,
            &shadow_volume_vps,
        );
        let shadow_vp_buffers: Vec<Buffer> = (0..SHADOW_CASCADES)
            .map(|i| uniform_buffer(device, &format!("cascade vp {i}"), SHADOW_VP_SIZE))
            .collect();
        // Слоты по UNIFORM_SLOT_BYTES (слот m содержит id меша m): vs_shadow
        // отбрасывает инстансы чужих мешей (без фильтра атлас заполняли
        // «линзы»: матрица земли на сфер/куб-мешах). Ёмкость растёт с
        // библиотекой.
        let shadow_mesh_ids: Buffer = uniform_buffer(
            device,
            "shadow mesh ids",
            INITIAL_MESH_CAPACITY * UNIFORM_SLOT_BYTES,
        );
        // Время кадра для dither-хэша fs_shadow (срез альфы, листва).
        let shadow_time_buffer = uniform_buffer(device, "shadow time", 16);
        let shadow_vp_groups: Vec<BindGroup> = shadow_vp_buffers
            .iter()
            .enumerate()
            .map(|(i, buffer)| {
                Self::build_shadow_vp_group(
                    device,
                    &bgl_shadow_vp,
                    buffer,
                    0,
                    &shadow_mesh_ids,
                    &shadow_cull_buffer,
                    &material_tex_view,
                    &material_sampler,
                    &shadow_time_buffer,
                    i,
                )
            })
            .collect();
        // Грани точечных (38d): матрица грани — b0, слот огня — b1 (позиция
        // + 1/радиус), список кастеров — общий shadow_cull. VP — один буфер
        // на все грани (слоты по UNIFORM_SLOT_BYTES, группа грани биндит свой
        // под-диапазон): покадровая запись одной операцией, 36 отдельных
        // write_buffer ≈ 45 мс/кадр (узкое место точечных теней на 6 FPS).
        let point_face_vp_buffer: Buffer = uniform_buffer(
            device,
            "point face vps",
            POINT_FACE_TOTAL as u64 * UNIFORM_SLOT_BYTES,
        );
        let point_face_ids: Buffer = uniform_buffer(
            device,
            "point face ids",
            POINT_FACE_TOTAL as u64 * INITIAL_MESH_CAPACITY * UNIFORM_SLOT_BYTES,
        );
        let point_face_vp_groups: Vec<BindGroup> = (0..POINT_FACE_TOTAL)
            .map(|i| {
                Self::build_shadow_vp_group(
                    device,
                    &bgl_shadow_vp,
                    &point_face_vp_buffer,
                    (i as u64) * UNIFORM_SLOT_BYTES,
                    &point_face_ids,
                    &shadow_cull_buffer,
                    &material_tex_view,
                    &material_sampler,
                    &shadow_time_buffer,
                    i,
                )
            })
            .collect();

        // Декали (50a): один storage-массив на все записи (176 Б × MAX_DECALS),
        // bind group собирается в build_rt_groups вместе с копиями GBuffer.
        let decal_storage = device.create_buffer(&BufferDescriptor {
            label: Some("decal storage"),
            size: MAX_DECALS as u64 * DECAL_RECORD_SIZE,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        FrameBuffers {
            frame_buffer,
            lights_buffer,
            post_params_buffer,
            fog_volumes_buffer,
            fog_params_buffer,
            exposure_buffer,
            cluster_buffer,
            gi_proxy_buffer,
            skin_palette_buffer,
            sg_surface_params_buffer,
            sg_material_params_buffer,
            instances_buffer,
            graph_params_buffer,
            cull_buffer,
            ssr_miss_buffer,
            probe_meta_buffer,
            probe_sh_buffer,
            particle_buffer,
            particle_params_buffer,
            particle_vertex_buffer,
            pt_accum_a,
            pt_accum_b,
            pt_sq_a,
            pt_sq_b,
            pt_sample,
            pt_filter_a,
            pt_filter_b,
            pt_filter_params,
            material_tex,
            material_tex_view,
            material_sampler,
            material_sampler_clamp,
            material_data_tex,
            material_data_tex_view,
            frame_group,
            frame_group_compute,
            geometry_group,
            occl_counters,
            occl_stats_buffer,
            occl_flags,
            occl_params_buffer,
            shadow_vp_buffers,
            shadow_time_buffer,
            shadow_mesh_ids,
            shadow_vp_groups,
            shadow_cull_buffer,
            shadow_volume_vps,
            shadow_cull_group,
            point_face_vp_buffer,
            point_face_ids,
            point_face_vp_groups,
            decal_storage,
        }
    }

}
