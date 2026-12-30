//! Билдеры бинд-групп кадра: build_groups/build_rt_groups и мелкие build_*_group (этап R2: механический вынос из resources.rs без изменения логики).
use super::*;

pub(crate) fn point_lights_binding(lights: &Buffer) -> BindingResource<'_> {
    BindingResource::Buffer(BufferBinding {
        buffer: lights,
        offset: 0,
        size: BufferSize::new(LIGHTS_UNIFORM_SIZE),
    })
}

impl FrameResources {
    /// Группы, зависящие от рендер-таргетов и теневого атласа: сам атлас,
    /// RenderTargets, rt-группы, пост-группы и SG-варианты geometry/glass.
    /// Вызывается после create_buffers — биндит его буферы.
    pub(crate) fn build_groups(
        device: &Device,
        layouts: &FrameLayouts,
        buffers: &FrameBuffers,
        native: &GpuTextureDescriptorTable,
        target_format: TextureFormat,
        size: (u32, u32),
        full: (u32, u32),
        normals_mode: crate::passes::gbuffer::NormalsMode,
        sky_env: &TextureView,
        env_spec: &TextureView,
        brdf_lut: &TextureView,
        blue_noise: &TextureView,
        gi_stbn: &TextureView,
        sg_env: &TextureView,
        // Planar reflections (Etap 5): belaya 1x1 dlya ssao/sao/shadow_vis
        // zerkalnogo svetovogo nabora.
        planar_white: &TextureView,
        planar_white_array: &TextureView,
        planar_params: &Buffer,
        planar_zero_params: &Buffer,
        planar_debug: &TextureView,
        planar_reflect: &TextureView,
        // Параметры темпорального накопителя SSR (Этап 3 плана «аналог
        // HDRP») — copy-режим/α/speed rejection, пишется prepare'ем.
        ssr_acc_params: &Buffer,
        // Тени солнца в зеркале (Э4): мини-атлас planar_shadow — биндится
        // в световой набор зеркала (b15).
        planar_shadow_atlas: &TextureView,
        fog_noise: &TextureView,
        fog_fields: [&TextureView; super::fog_media::FIELD_SLOTS],
        // Reflection-пробы (Этап 4 плана «аналог HDRP»): куб-кэш и
        // параметры проб для gi_apply/ssr_fallback-групп.
        probe_cubes: &TextureView,
        probe_params: &Buffer,
        probe_zero_cubes: &TextureView,
        probe_zero_params: &Buffer,
    ) -> FrameGroups {
        let FrameLayouts {
            bgl_geometry_sg,
            bgl_light,
            bgl_forward_light,
            bgl_forward_late_light,
            bgl_sky,
            bgl_composite,
            bgl_blit,
            bgl_sg_post,
            bgl_gtao_main,
            bgl_gtao_denoise,
            bgl_sao,
            bgl_sao_blur,
            bgl_sg_compute,
            bgl_taa,
            bgl_bloom,
            bgl_exposure,
            bgl_depth_pyramid_seed,
            bgl_depth_pyramid_down,
            bgl_dof,
            bgl_flares,
            bgl_fog_scatter,
            bgl_fog_apply,
            bgl_ssr,
            bgl_ssr_acc,
            bgl_cas,
            bgl_dlaa,
            bgl_smaa_weights: _,
            bgl_smaa_blend,
            bgl_easu,
            bgl_rcas,
            bgl_shadow_march,
            bgl_shadow_taa,
            bgl_shadow_blur,
            bgl_gi_trace,
            bgl_ssr_fallback,
            bgl_gi_apply,
            bgl_sg_screen_indirect,
            bgl_pt,
            bgl_pt_filter,
            bgl_pt_post,
            bgl_indirect_apply,
            bgl_glass,
            bgl_glass_sg,
            bgl_particles,
            bgl_fade,
            bgl_decal,
            bgl_cull_compute,
            bgl_shadow_sg_geom,
            ..
        } = layouts.clone();
        let FrameBuffers {
            fog_volumes_buffer,
            fog_params_buffer,
            exposure_buffer,
            gi_proxy_buffer,
            probe_meta_buffer,
            probe_sh_buffer,
            skin_palette_buffer,
            prev_skin_palette_buffer,
            sg_surface_params_buffer,
            sg_material_params_buffer,
            instances_buffer,
            graph_params_buffer,
            cull_buffer,
            occl_counters,
            occl_stats_buffer,
            occl_flags,
            occl_params_buffer,
            ssr_miss_buffer,
            particle_buffer,
            particle_params_buffer,
            pt_accum_a,
            pt_accum_b,
            pt_sq_a,
            pt_sq_b,
            pt_sample,
            pt_filter_a,
            pt_filter_b,
            pt_filter_params,
            material_sampler_clamp,
            sg_preset_samplers,
            ..
        } = buffers.clone();
        // --- Тени, геометрия, сэмплеры ------------------------------------
        // Стартовый размер — дефолт настройки узла «Мир»; смена в рантайме
        // идёт через FrameResources::ensure_shadow_atlas.
        let (shadow_atlas, shadow_atlas_view) = rt_texture(
            device,
            "shadow atlas",
            gbuffer_spec::DEPTH_FORMAT,
            (
                crate::snapshot::DEFAULT_SHADOW_CASCADE_SIZE * 2,
                crate::snapshot::DEFAULT_SHADOW_CASCADE_SIZE * 2,
            ),
            TextureUsages::COPY_SRC, // диагностика: дамп атласа
        );
        // Атлас точечных (38d): depth, сэмплируется light/fog (TEXTURE_BINDING
        // внутри rt_texture), дамп для диагностики.
        let (_point_shadow_atlas, point_shadow_atlas_view) = rt_texture(
            device,
            "point shadow atlas",
            gbuffer_spec::DEPTH_FORMAT,
            (POINT_SHADOW_ATLAS_SIZE, POINT_SHADOW_ATLAS_SIZE),
            TextureUsages::COPY_SRC,
        );
        // Froxels — от ПОЛНОГО размера: туман — объёмный термин, сетка не
        // должна расти scale² при SSAA-масштабе >1; развязано от render scale.
        let (fog_volume_a, fog_volume_view_a, fog_volume_b, fog_volume_view_b, fog_grid) =
            fog_volume_pair(device, full);

        let linear_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("linear"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let comparison_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("shadow comparison"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            compare: Some(CompareFunction::Less),
            ..Default::default()
        });

        // SG-вариант geometry-группы (SG8+SG12): создаётся здесь, а не рядом
        // с geometry_group — биндит теневой атлас, созданный выше.
        let geometry_sg_group = Self::build_geometry_sg_group(
            device,
            &bgl_geometry_sg,
            &gi_proxy_buffer,
            &instances_buffer,
            &cull_buffer,
            &skin_palette_buffer,
            &prev_skin_palette_buffer,
            &graph_params_buffer,
            &shadow_atlas_view,
            &linear_sampler,
            &sg_surface_params_buffer,
            &sg_material_params_buffer,
            sg_env,
            planar_params,
            planar_reflect,
            &sg_preset_samplers,
            &point_shadow_atlas_view,
            &probe_meta_buffer,
            &probe_sh_buffer,
            probe_cubes,
            probe_params,
        );
        // Зеркально-безопасная копия geometry_sg (доработка отражений,
        // Этап 8): тот же лейаут, но PlanarParams обнулены (enabled=0), а
        // текстура зеркала — белая 1×1. Пасс planar reflection биндит её для
        // SG-draw'ов: нода «Планарное отражение» в шейдере, рисующем В
        // зеркало, даёт 0 вместо рекурсивного сэмпла таргета пасса (иначе
        // feedback: attachment и sampled одновременно — ошибка валидации).
        let planar_geometry_sg_group = Self::build_geometry_sg_group(
            device,
            &bgl_geometry_sg,
            &gi_proxy_buffer,
            &instances_buffer,
            &cull_buffer,
            &skin_palette_buffer,
            &prev_skin_palette_buffer,
            &graph_params_buffer,
            &shadow_atlas_view,
            &linear_sampler,
            &sg_surface_params_buffer,
            &sg_material_params_buffer,
            sg_env,
            planar_zero_params,
            planar_white_array,
            &sg_preset_samplers,
            &point_shadow_atlas_view,
            &probe_meta_buffer,
            &probe_sh_buffer,
            probe_cubes,
            probe_params,
        );
        // Capture-safe копия: помимо planar-заглушек, reflection-нода внутри
        // захвата видит нулевые params и dummy cube вместо записываемого кэша.
        let capture_geometry_sg_group = Self::build_geometry_sg_group(
            device,
            &bgl_geometry_sg,
            &gi_proxy_buffer,
            &instances_buffer,
            &cull_buffer,
            &skin_palette_buffer,
            &prev_skin_palette_buffer,
            &graph_params_buffer,
            &shadow_atlas_view,
            &linear_sampler,
            &sg_surface_params_buffer,
            &sg_material_params_buffer,
            sg_env,
            planar_zero_params,
            planar_white_array,
            &sg_preset_samplers,
            &point_shadow_atlas_view,
            &probe_meta_buffer,
            &probe_sh_buffer,
            probe_zero_cubes,
            probe_zero_params,
        );
        // Группа 1 теневых SG-пайплайнов: geometry_sg БЕЗ теневого атласа
        // (таргет пасса — биндинг дал бы feedback-ошибку валидации).
        let shadow_sg_geom_group = Self::build_shadow_geometry_sg_group(
            device,
            &bgl_shadow_sg_geom,
            &gi_proxy_buffer,
            &instances_buffer,
            &cull_buffer,
            &skin_palette_buffer,
            &graph_params_buffer,
            &sg_surface_params_buffer,
            &sg_material_params_buffer,
            sg_env,
            &sg_preset_samplers,
        );

        let rt = RenderTargets::new(device, target_format, size, full, normals_mode);
        // Кулл-группа биндит пирамиду глубины (окклюзионный тест cs_cull) —
        // собирается только после rt.
        let cull_group = Self::build_cull_group(
            device,
            &bgl_cull_compute,
            &instances_buffer,
            &cull_buffer,
            &occl_params_buffer,
            &rt.occlusion_hiz.view,
            &occl_counters,
            &occl_stats_buffer,
            &occl_flags,
        );
        let groups = Self::build_rt_groups(
            device,
            &rt,
            &graph_params_buffer,
            &shadow_atlas_view,
            &point_shadow_atlas_view,
            &fog_volume_view_a,
            &fog_volume_view_b,
            &gi_proxy_buffer,
            &probe_meta_buffer,
            &probe_sh_buffer,
            &ssr_miss_buffer,
            &pt_accum_a,
            &pt_accum_b,
            &pt_sq_a,
            &pt_sq_b,
            &pt_sample,
            &pt_filter_a,
            &pt_filter_b,
            &pt_filter_params,
            &instances_buffer,
            &cull_buffer,
            &particle_buffer,
            &particle_params_buffer,
            &exposure_buffer,
            &fog_volumes_buffer,
            &fog_params_buffer,
            &buffers.decal_storage,
            sky_env,
            env_spec,
            brdf_lut,
            blue_noise,
            gi_stbn,
            fog_noise,
            fog_fields,
            planar_debug,
            planar_reflect,
            planar_params,
            ssr_acc_params,
            probe_cubes,
            probe_params,
            RtLayouts {
                light: &bgl_light,
                fwd_light: &bgl_forward_light,
                fwd_late_light: &bgl_forward_late_light,
                sky: &bgl_sky,
                composite: &bgl_composite,
                blit: &bgl_blit,
                gtao_main: &bgl_gtao_main,
                gtao_denoise: &bgl_gtao_denoise,
                sao: &bgl_sao,
                sao_blur: &bgl_sao_blur,
                sg_compute: &bgl_sg_compute,
                taa: &bgl_taa,
                fog_scatter: &bgl_fog_scatter,
                fog_apply: &bgl_fog_apply,
                ssr: &bgl_ssr,
                ssr_acc: &bgl_ssr_acc,
                gi_trace: &bgl_gi_trace,
                gi_apply: &bgl_gi_apply,
                sg_screen_indirect: &bgl_sg_screen_indirect,
                cas: &bgl_cas,
                easu: &bgl_easu,
                rcas: &bgl_rcas,
                march: &bgl_shadow_march,
                shadow_taa: &bgl_shadow_taa,
                shadow_blur: &bgl_shadow_blur,
                ssr_fallback: &bgl_ssr_fallback,
                pt: &bgl_pt,
                pt_filter: &bgl_pt_filter,
                pt_post: &bgl_pt_post,
                indirect_apply: &bgl_indirect_apply,
                glass: &bgl_glass,
                particles: &bgl_particles,
                fade: &bgl_fade,
                bloom: &bgl_bloom,
                exposure: &bgl_exposure,
                dof: &bgl_dof,
                flares: &bgl_flares,
                depth_pyramid_seed: &bgl_depth_pyramid_seed,
                depth_pyramid_down: &bgl_depth_pyramid_down,
                decal: &bgl_decal,
            },
            (
                &linear_sampler,
                &comparison_sampler,
                &material_sampler_clamp,
            ),
        );
        let post_groups = Self::build_post_groups(
            device,
            &rt,
            &bgl_sg_post,
            &linear_sampler,
            &graph_params_buffer,
            native,
        );
        // DLAA (порт GShade DLAA.fx): edge — src intermediate, fuse — src
        // dlaa; общий bgl_dlaa (цвет + linear-сэмплер).
        let make_dlaa_group = |label: &str, src: &TextureView| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(label),
                layout: &bgl_dlaa,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(src),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Sampler(&linear_sampler),
                    },
                ],
            })
        };
        let dlaa_edge_group = make_dlaa_group("dlaa edge", &rt.intermediate);
        let dlaa_fuse_group = make_dlaa_group("dlaa fuse", &rt.dlaa);
        // SMAA 1x (порт SMAA.h v2.8): edge читает intermediate (bgl_dlaa,
        // тот же состав), бленд читает intermediate + веса. Группа весов
        // ленивая — биндит area/search LUT, которые заливаются queue в
        // prepare (у Texture нет mapped_at_creation).
        let smaa_edge_group = make_dlaa_group("smaa edge", &rt.intermediate);
        let smaa_blend_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("smaa blend"),
            layout: &bgl_smaa_blend,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&rt.intermediate),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&rt.smaa_weights),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&linear_sampler),
                },
            ],
        });
        // Стекло SG-вариантов (SG8): bgl_glass_sg + страница параметров.
        let glass_sg_group = Self::build_glass_sg_group(
            device,
            &bgl_glass_sg,
            sky_env,
            &gi_proxy_buffer,
            &sg_preset_samplers,
            &instances_buffer,
            &cull_buffer,
            &rt,
            &linear_sampler,
            &graph_params_buffer,
            planar_params,
            planar_reflect,
        );
        // Planar reflections (Этап 5): световой набор зеркала — см.
        // build_planar_fwd_group. Живёт в FrameGroups (не RtGroups):
        // point_atlas меняется со сменой атласа — пересборка рядом с
        // geometry_sg (ensure_shadow_atlas).
        let planar_fwd_group = Self::build_planar_fwd_group(
            device,
            &bgl_forward_light,
            &linear_sampler,
            &comparison_sampler,
            planar_white,
            &point_shadow_atlas_view,
            planar_shadow_atlas,
            &probe_meta_buffer,
            &probe_sh_buffer,
            env_spec,
            brdf_lut,
            "planar fwd light group",
        );
        FrameGroups {
            shadow_atlas,
            shadow_atlas_view,
            point_shadow_atlas_view,
            fog_volume_a,
            fog_volume_view_a,
            fog_volume_b,
            fog_volume_view_b,
            fog_grid,
            linear_sampler,
            comparison_sampler,
            geometry_sg_group,
            planar_geometry_sg_group,
            capture_geometry_sg_group,
            shadow_sg_geom_group,
            cull_group,
            rt,
            groups,
            post_groups,
            dlaa_edge_group,
            dlaa_fuse_group,
            smaa_edge_group,
            smaa_blend_group,
            smaa_weights_group: None,
            glass_sg_group,
            planar_fwd_group,
        }
    }

    /// Группа весов SMAA (bgl_smaa_weights): edges + area/search LUT +
    /// linear/nearest сэмплеры. Собирается после заливки LUT (prepare) и
    /// при ресайзе (rebuild_post_groups).
    pub(crate) fn build_smaa_weights_group(
        device: &Device,
        bgl: &BindGroupLayout,
        rt: &RenderTargets,
        linear: &Sampler,
        area: &TextureView,
        search: &TextureView,
        nearest: &Sampler,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("smaa weights"),
            layout: bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&rt.smaa_edges),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(area),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(search),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Sampler(nearest),
                },
            ],
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_rt_groups(
        device: &Device,
        rt: &RenderTargets,
        graph_params_buffer: &Buffer,
        atlas: &TextureView,
        point_atlas: &TextureView,
        fog_volume_view_a: &TextureView,
        fog_volume_view_b: &TextureView,
        gi_proxy: &Buffer,
        probe_meta: &Buffer,
        probe_sh: &Buffer,
        ssr_miss_buffer: &Buffer,
        pt_accum_a: &Buffer,
        pt_accum_b: &Buffer,
        pt_sq_a: &Buffer,
        pt_sq_b: &Buffer,
        pt_sample: &Buffer,
        pt_filter_a: &Buffer,
        pt_filter_b: &Buffer,
        pt_filter_params: &Buffer,
        instances_buffer: &Buffer,
        cull_buffer: &Buffer,
        particle_buffer: &Buffer,
        particle_params: &Buffer,
        exposure_buffer: &Buffer,
        fog_volumes_buffer: &Buffer,
        fog_params_buffer: &Buffer,
        decal_storage: &Buffer,
        sky_env: &TextureView,
        env_spec: &TextureView,
        brdf_lut: &TextureView,
        // Blue-noise тайл джиттера SSR (Этап 2 плана отражений).
        blue_noise: &TextureView,
        gi_stbn: &TextureView,
        fog_noise: &TextureView,
        fog_fields: [&TextureView; super::fog_media::FIELD_SLOTS],
        // Зеркальный кадр воды: debug-режим «Планарное зеркало» (composite
        // биндит его в binding 23) читает тот же вью; glass-группы (Этап 9
        // доработки) биндят его в b8, PlanarParams — в b7.
        planar_debug: &TextureView,
        planar_reflect: &TextureView,
        planar_params: &Buffer,
        // Параметры темпорального накопителя SSR (Этап 3 плана «аналог
        // HDRP») — copy-режим/α/speed rejection, пишется prepare'ем.
        ssr_acc_params: &Buffer,
        // Reflection-пробы (Этап 4 плана «аналог HDRP»): куб-кэш (gi_apply
        // сэмплит R) и параметры активных проб (gi_apply весит/сэмплит,
        // ssr_fallback гейтит небо-фолбэк). Оба фиксированы — буфер
        // перезаписывается prepare'ем по месту.
        probe_cubes: &TextureView,
        probe_params: &Buffer,
        layouts: RtLayouts<'_>,
        samplers: (&Sampler, &Sampler, &Sampler),
    ) -> RtGroups {
        let RtLayouts {
            light,
            fwd_light,
            fwd_late_light,
            sky,
            composite,
            blit: blit_layout,
            gtao_main,
            gtao_denoise,
            sao,
            sao_blur,
            sg_compute,
            taa,
            fog_scatter,
            fog_apply,
            ssr,
            ssr_acc,
            gi_trace,
            gi_apply,
            sg_screen_indirect,
            cas: cas_layout,
            easu,
            rcas,
            march,
            shadow_taa,
            shadow_blur,
            ssr_fallback,
            pt,
            pt_filter: pt_filter_bgl,
            pt_post: pt_post_bgl,
            indirect_apply,
            glass,
            particles: particles_bgl,
            fade: fade_bgl,
            bloom,
            exposure,
            dof,
            flares,
            depth_pyramid_seed,
            depth_pyramid_down,
            decal: decal_bgl,
        } = layouts;
        let (linear, comparison, clamp_sampler) = samplers;
        fn tex(view: &TextureView) -> BindingResource<'_> {
            BindingResource::TextureView(view)
        }

        // Декали: storage-массив + копии GBuffer0/1/2 и маски, глубина сцены — декаль
        // читает прежние каналы и лерпит сама (у пайплайна blend выключен).
        let decal = device.create_bind_group(&BindGroupDescriptor {
            label: Some("decal group"),
            layout: decal_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: decal_storage.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(&rt.decal_copies[0].1),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.decal_copies[1].1),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.decal_copies[2].1),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: tex(&rt.decal_copies[3].1),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: tex(&rt.decal_copies[4].1),
                },
            ],
        });

        // Пирамида глубины (этап 34b): сид читает главную глубину и пишет
        // уровень 0; каждый down-уровень читает предыдущий мип, пишет свой.
        let depth_pyramid_seed = device.create_bind_group(&BindGroupDescriptor {
            label: Some("depth pyramid seed"),
            layout: depth_pyramid_seed,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(&rt.depth_pyramid_writes[0]),
                },
            ],
        });
        let depth_pyramid_down = (1..rt.depth_pyramid_levels)
            .map(|level| {
                device.create_bind_group(&BindGroupDescriptor {
                    label: Some("depth pyramid downsample"),
                    layout: depth_pyramid_down,
                    entries: &[
                        BindGroupEntry {
                            binding: 2,
                            resource: tex(&rt.depth_pyramid_reads[(level - 1) as usize]),
                        },
                        BindGroupEntry {
                            binding: 3,
                            resource: tex(&rt.depth_pyramid_writes[level as usize]),
                        },
                    ],
                })
            })
            .collect();

        // Пари 0 пишет историю A → свет читает A; пари 1 — B.
        let (light_a, light_b) = Self::build_light_pair(
            device,
            light,
            rt,
            atlas,
            linear,
            comparison,
            point_atlas,
            probe_meta,
            probe_sh,
            env_spec,
            brdf_lut,
        );
        // Forward-пасс: тот же световой набор без gbuffer/атласа CSM
        // (b15 — атлас солнца для декларации shading.wgsl, атлас-марш
        // зеркала; основной кадр его не маршит — биндится основной атлас).
        let (fwd_fill, fwd_receiver, fwd_late_receiver) = Self::build_forward_light_groups(
            device,
            fwd_light,
            fwd_late_light,
            rt,
            linear,
            comparison,
            point_atlas,
            atlas,
            probe_meta,
            probe_sh,
            env_spec,
            brdf_lut,
        );
        let shadow_march = device.create_bind_group(&BindGroupDescriptor {
            label: Some("shadow march group"),
            layout: march,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(atlas),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        });
        // Обратная пара: пари 0 пишет A → TAA читает B (hist b→a) и наоборот.
        let [shadow_taa_a, shadow_taa_b] = std::array::from_fn(|i| {
            let hist = if i == 0 {
                &rt.csm_hist_b
            } else {
                &rt.csm_hist_a
            };
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(if i == 0 {
                    "shadow taa group (hist b→a)"
                } else {
                    "shadow taa group (hist a→b)"
                }),
                layout: shadow_taa,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(&rt.shadow_vis),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: tex(hist),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: tex(&rt.depth),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: BindingResource::Sampler(linear),
                    },
                ],
            })
        });
        // Blur поля видимости: H читает vis → пишет tmp; V читает tmp → vis.
        let shadow_blur_h = device.create_bind_group(&BindGroupDescriptor {
            label: Some("shadow blur (vis→tmp)"),
            layout: shadow_blur,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.shadow_vis),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        });
        let shadow_blur_v = device.create_bind_group(&BindGroupDescriptor {
            label: Some("shadow blur (tmp→vis)"),
            layout: shadow_blur,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.shadow_blur_tmp),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        });
        let sky = Self::build_sky_group(device, sky, &rt.depth, sky_env, linear);
        // GTAO: интеграл → ao_raw; денойз ×2: ao_raw→ao_hist→ssao.
        let gtao_main = device.create_bind_group(&BindGroupDescriptor {
            label: Some("gtao main group"),
            layout: gtao_main,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.ao_raw),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.depth_pyramid),
                },
                BindGroupEntry {
                    binding: 9,
                    resource: gi_proxy.as_entire_binding(),
                },
            ],
        });
        let gtao_denoise_a = device.create_bind_group(&BindGroupDescriptor {
            label: Some("gtao denoise (raw→hist)"),
            layout: gtao_denoise,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: tex(&rt.ao_raw),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: tex(&rt.ao_hist),
                },
            ],
        });
        let gtao_denoise_b = device.create_bind_group(&BindGroupDescriptor {
            label: Some("gtao denoise (hist→ssao)"),
            layout: gtao_denoise,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: tex(&rt.ao_hist),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: tex(&rt.ssao),
                },
            ],
        });
        // SAO (второй AO): расчёт (глубина) → блюр V (a→b) → блюр H (b→sao).
        // Лейауты разные: sao-пасс пишет sao_a (сам её не читает), блюр
        // читает прошлый таргет (лин: 1, тех: 2).
        let sao_main = device.create_bind_group(&BindGroupDescriptor {
            label: Some("sao main group"),
            layout: sao,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: tex(&rt.depth),
            }],
        });
        let sao_blur_v = device.create_bind_group(&BindGroupDescriptor {
            label: Some("sao blur v group"),
            layout: sao_blur,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.sao_a),
                },
            ],
        });
        let sao_blur_h = device.create_bind_group(&BindGroupDescriptor {
            label: Some("sao blur h group"),
            layout: sao_blur,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.sao_b),
                },
            ],
        });
        // Стек compute-графов (SG15): шаг i читает chain[1−p], пишет
        // chain[p] (p = i%2); последние две группы пишут в ssao — ими
        // завершается стек, потребители AO ничего не знают о цепочке.
        let sg_compute_group = |step_parity: usize, to_ssao: bool| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("sg compute chain"),
                layout: sg_compute,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(&rt.depth),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: tex(&rt.gbuffer1),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: tex(&rt.depth_pyramid),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: tex(&rt.sg_chain[1 - step_parity]),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: tex(if to_ssao {
                            &rt.ssao
                        } else {
                            &rt.sg_chain[step_parity]
                        }),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: BindingResource::Buffer(BufferBinding {
                            buffer: &graph_params_buffer,
                            offset: 0,
                            size: BufferSize::new(SG_PARAMS_PAGE_BYTES),
                        }),
                    },
                ],
            })
        };
        let sg_compute = [
            sg_compute_group(0, false),
            sg_compute_group(1, false),
            sg_compute_group(0, true),
            sg_compute_group(1, true),
        ];
        // Froxel-туман: temporal ping-pong (см. fog_scatter.wgsl). Scatter
        // [0]: out=A/hist=B; [1]: наоборот. Apply [i] читает том, записанный
        // scatter[i] этого кадра. История и запечённые поля используют ClampToEdge.
        let fog_scatter_group = |hist: &TextureView, out: &TextureView| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("fog scatter group"),
                layout: fog_scatter,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(out),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: tex(atlas),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(comparison),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: fog_volumes_buffer.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: tex(point_atlas),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: fog_params_buffer.as_entire_binding(),
                    },
                    // Шум тумана: luma8-тайлинг; сэмплер тот же linear (Repeat).
                    BindGroupEntry {
                        binding: 6,
                        resource: tex(fog_noise),
                    },
                    BindGroupEntry {
                        binding: 7,
                        resource: BindingResource::Sampler(linear),
                    },
                    BindGroupEntry {
                        binding: 8,
                        resource: tex(fog_fields[0]),
                    },
                    BindGroupEntry {
                        binding: 9,
                        resource: tex(fog_fields[1]),
                    },
                    BindGroupEntry {
                        binding: 12,
                        resource: tex(fog_fields[2]),
                    },
                    BindGroupEntry {
                        binding: 13,
                        resource: tex(fog_fields[3]),
                    },
                    // История: паритетный том прошлого кадра.
                    BindGroupEntry {
                        binding: 10,
                        resource: tex(hist),
                    },
                    BindGroupEntry {
                        binding: 11,
                        resource: BindingResource::Sampler(clamp_sampler),
                    },
                ],
            })
        };
        let fog_scatter = [
            fog_scatter_group(fog_volume_view_b, fog_volume_view_a),
            fog_scatter_group(fog_volume_view_a, fog_volume_view_b),
        ];
        let fog_apply_group = |vol: &TextureView| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("fog apply group"),
                layout: fog_apply,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(vol),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Sampler(linear),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: tex(&rt.depth),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: tex(&rt.gi_applied),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: fog_params_buffer.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: tex(&rt.particle_depth_test),
                    },
                    BindGroupEntry {
                        binding: 6,
                        resource: tex(atlas),
                    },
                    BindGroupEntry {
                        binding: 7,
                        resource: BindingResource::Sampler(comparison),
                    },
                ],
            })
        };
        let fog_apply = [
            fog_apply_group(fog_volume_view_a),
            fog_apply_group(fog_volume_view_b),
        ];
        let ssr = device.create_bind_group(&BindGroupDescriptor {
            label: Some("ssr group"),
            layout: ssr,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.light_buffer),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.gbuffer2),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: tex(&rt.gbuffer0),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: tex(blue_noise),
                },
                // Hi-Z мapч (Этап 1 плана «аналог HDRP»): max-пирамида
                // глубины, базовое вью несёт всю мип-цепочку.
                BindGroupEntry {
                    binding: 7,
                    resource: tex(&rt.ssr_bounds.view),
                },
            ],
        });
        // Темпоральный накопитель SSR (Этап 3 плана «аналог HDRP»):
        // паритет с taa_a/b — группа a читает историю дельты A (пишет в B),
        // группа b — наоборот. b0 — текущий reflect, b1 — история ДЕЛЬТЫ
        // (ssr_delta; накапливается только вклад SSR, не весь кадр —
        // иначе слабый фильтр без валидации даёт шлейфы сцены, баг
        // 2026-11-24), b3 — чистая глубина (паритет velocity, идиома
        // репроекции fs_taa), b6 — light_buffer (сцена до SSR — база
        // дельты и композита), b7/b8/b9 — GBuffer0/1 и object id для
        // edge-aware фильтра и variance-clamp истории.
        let ssr_acc_a = device.create_bind_group(&BindGroupDescriptor {
            label: Some("ssr accumulate group a→b"),
            layout: ssr_acc,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.reflect),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(&rt.ssr_delta_a),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: tex(&rt.velocity),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: ssr_acc_params.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: tex(&rt.light_buffer),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: tex(&rt.gbuffer0),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: tex(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 9,
                    resource: tex(&rt.mask),
                },
                BindGroupEntry {
                    binding: 10,
                    resource: tex(&rt.gbuffer2),
                },
            ],
        });
        let ssr_acc_b = device.create_bind_group(&BindGroupDescriptor {
            label: Some("ssr accumulate group b→a"),
            layout: ssr_acc,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.reflect),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(&rt.ssr_delta_b),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: tex(&rt.velocity),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: ssr_acc_params.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: tex(&rt.light_buffer),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: tex(&rt.gbuffer0),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: tex(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 9,
                    resource: tex(&rt.mask),
                },
                BindGroupEntry {
                    binding: 10,
                    resource: tex(&rt.gbuffer2),
                },
            ],
        });
        // GI читает НАКОПЛЕННЫЙ SSR (выход накопителя этого кадра): паритет
        // 0 — выход B, паритет 1 — выход A (паритет накопителя совпадает с
        // паритетом кадра TAA/композита).
        let gi_trace_a = Self::build_gi_trace_group(
            device,
            gi_trace,
            sky_env,
            &rt.ssr_hist_b,
            rt,
            gi_proxy,
            linear,
            probe_meta,
            probe_sh,
            gi_stbn,
        );
        let gi_trace_b = Self::build_gi_trace_group(
            device,
            gi_trace,
            sky_env,
            &rt.ssr_hist_a,
            rt,
            gi_proxy,
            linear,
            probe_meta,
            probe_sh,
            gi_stbn,
        );
        fn gi_apply_entries<'a>(
            radiance: &'a TextureView,
            rt: &'a RenderTargets,
            linear: &'a Sampler,
        ) -> [BindGroupEntry<'a>; 9] {
            [
                BindGroupEntry {
                    binding: 0,
                    resource: tex(radiance),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(&rt.gi),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.gbuffer0),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: tex(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: tex(&rt.ssao),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: tex(&rt.gbuffer2),
                },
                BindGroupEntry {
                    // Код reflection-пробы объекта (этап Г) — биты 25..29.
                    binding: 12,
                    resource: tex(&rt.mask),
                },
            ]
        }
        let gi_apply_a = device.create_bind_group(&BindGroupDescriptor {
            label: Some("gi apply group (ssr acc b)"),
            layout: gi_apply,
            entries: &gi_apply_entries(&rt.ssr_hist_b, rt, linear),
        });
        let gi_apply_b = device.create_bind_group(&BindGroupDescriptor {
            label: Some("gi apply group (ssr acc a)"),
            layout: gi_apply,
            entries: &gi_apply_entries(&rt.ssr_hist_a, rt, linear),
        });
        // Поздний custom-indirect проход: b0 = gi, b1 = ssr_delta выхода
        // текущего кадра (паритет — как у gi_trace/gi_apply), b2 = depth.
        let [sg_screen_indirect_a, sg_screen_indirect_b] =
            rt.build_screen_indirect_pair(device, sg_screen_indirect, false);
        let cas = device.create_bind_group(&BindGroupDescriptor {
            label: Some("cas group"),
            layout: cas_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.intermediate),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        });
        // SMAA 1x: второй вариант CAS-группы — читает выход бленда
        // (rt.smaa_output) вместо intermediate; пасс выбирает по снапшоту.
        let cas_smaa = device.create_bind_group(&BindGroupDescriptor {
            label: Some("cas smaa group"),
            layout: cas_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.smaa_output),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(linear),
                },
            ],
        });
        let make_taa = |current: &TextureView, history: &TextureView| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("taa inputs"),
                layout: taa,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(current),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: tex(history),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(linear),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: tex(&rt.depth),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: tex(&rt.velocity),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: tex(&rt.taa_depth_hist),
                    },
                    BindGroupEntry {
                        binding: 6,
                        resource: tex(&rt.taa_id_hist),
                    },
                    BindGroupEntry {
                        binding: 7,
                        resource: tex(&rt.mask),
                    },
                    BindGroupEntry {
                        binding: 8,
                        resource: tex(&rt.gbuffer1),
                    },
                    BindGroupEntry {
                        binding: 9,
                        resource: fog_params_buffer.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 10,
                        resource: tex(&rt.fog_mask),
                    },
                    BindGroupEntry {
                        binding: 11,
                        resource: tex(&rt.transparent_motion.view),
                    },
                ],
            })
        };
        let taa_a = make_taa(&rt.fogged, &rt.taa_a);
        let taa_b = make_taa(&rt.fogged, &rt.taa_b);
        let taa_pre = [
            make_taa(&rt.post_a, &rt.taa_a),
            make_taa(&rt.post_a, &rt.taa_b),
        ];
        #[allow(clippy::too_many_arguments)]
        fn composite_entry<'a>(
            view: &'a TextureView,
            ssao: &'a TextureView,
            sao: &'a TextureView,
            velocity: &'a TextureView,
            gi: &'a TextureView,
            gi_applied: &'a TextureView,
            mask: &'a TextureView,
            depth: &'a TextureView,
            g0: &'a TextureView,
            g1: &'a TextureView,
            g2: &'a TextureView,
            shadow_hist: &'a TextureView,
            pt_display: &'a TextureView,
            pt_display_pol: &'a TextureView,
            bloom: &'a TextureView,
            flares: &'a TextureView,
            depth_pyramid: &'a TextureView,
            light_raw: &'a TextureView,
            shadow_atlas: &'a TextureView,
            // Отражения (debug modes 48–50): НАКОПЛЕННЫЙ SSR (выход
            // ssr_accumulate), rt.ssr_miss, зеркальный кадр воды.
            reflect: &'a TextureView,
            ssr_miss: &'a TextureView,
            planar_reflect: &'a TextureView,
            contact_sun: &'a TextureView,
            contact_local: &'a TextureView,
            linear: &'a Sampler,
            exposure_state: &'a Buffer,
        ) -> Vec<BindGroupEntry<'a>> {
            vec![
                BindGroupEntry {
                    binding: 0,
                    resource: tex(view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(depth),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(g0),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(g1),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: tex(g2),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: tex(ssao),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: tex(velocity),
                },
                BindGroupEntry {
                    binding: 9,
                    resource: tex(gi),
                },
                BindGroupEntry {
                    binding: 12,
                    resource: tex(gi_applied),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: tex(mask),
                },
                BindGroupEntry {
                    binding: 10,
                    resource: tex(shadow_hist),
                },
                BindGroupEntry {
                    binding: 11,
                    resource: tex(pt_display),
                },
                BindGroupEntry {
                    binding: 14,
                    resource: tex(pt_display_pol),
                },
                BindGroupEntry {
                    binding: 16,
                    resource: tex(bloom),
                },
                BindGroupEntry {
                    binding: 18,
                    resource: tex(flares),
                },
                BindGroupEntry {
                    binding: 19,
                    resource: tex(depth_pyramid),
                },
                BindGroupEntry {
                    binding: 20,
                    resource: tex(light_raw),
                },
                BindGroupEntry {
                    binding: 21,
                    resource: tex(sao),
                },
                BindGroupEntry {
                    binding: 22,
                    resource: tex(shadow_atlas),
                },
                BindGroupEntry {
                    binding: 13,
                    resource: tex(reflect),
                },
                BindGroupEntry {
                    binding: 15,
                    resource: tex(ssr_miss),
                },
                BindGroupEntry {
                    binding: 23,
                    resource: tex(planar_reflect),
                },
                BindGroupEntry {
                    binding: 24,
                    resource: tex(contact_sun),
                },
                BindGroupEntry {
                    binding: 25,
                    resource: tex(contact_local),
                },
                BindGroupEntry {
                    binding: 17,
                    resource: exposure_state.as_entire_binding(),
                },
            ]
        }
        // Теневая история — та же, что читает light-пасс этого паритета:
        // пари 0 пишет A → свет и композит читают A; пари 1 — B.
        let hdr_inputs = [&rt.taa_b, &rt.taa_a, &rt.post_a, &rt.post_b];
        let composite_groups = std::array::from_fn(|parity| {
            std::array::from_fn(|source| {
                let hdr = [hdr_inputs[parity], &rt.post_a, &rt.post_b][source];
                device.create_bind_group(&BindGroupDescriptor {
                    label: Some("composite HDR"),
                    layout: composite,
                    entries: &composite_entry(
                        hdr,
                        &rt.ssao,
                        &rt.sao,
                        &rt.velocity,
                        &rt.gi,
                        &rt.gi_applied,
                        &rt.mask,
                        &rt.depth_merged,
                        &rt.gbuffer0,
                        &rt.gbuffer1,
                        &rt.gbuffer2,
                        [&rt.shadow_hist_a, &rt.shadow_hist_b][parity],
                        &rt.pt_display,
                        &rt.pt_display_pol_b,
                        &rt.bloom_up[BLOOM_UP_LEVELS - 1],
                        &rt.flares,
                        &rt.depth_pyramid,
                        &rt.light_buffer,
                        atlas,
                        [&rt.ssr_hist_b, &rt.ssr_hist_a][parity],
                        &rt.ssr_miss,
                        planar_debug,
                        &rt.contact_sun,
                        &rt.contact_local,
                        linear,
                        exposure_buffer,
                    ),
                })
            })
        });
        // Four HDR choices for the first downsample; later steps use the previous mip.
        let bloom_down_groups: [BindGroup; BLOOM_DOWN_GROUPS] = std::array::from_fn(|i| {
            let src = if i < hdr_inputs.len() {
                hdr_inputs[i]
            } else {
                &rt.bloom_down[i - hdr_inputs.len()]
            };
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("bloom down"),
                layout: bloom,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(src),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: tex(src),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(linear),
                    },
                ],
            })
        });
        let bloom_up_src: [&TextureView; BLOOM_UP_LEVELS] = std::array::from_fn(|j| {
            if j == 0 {
                &rt.bloom_down[BLOOM_DOWN_LEVELS - 1]
            } else {
                &rt.bloom_up[j - 1]
            }
        });
        let bloom_up_add: [&TextureView; BLOOM_UP_LEVELS] =
            std::array::from_fn(|j| &rt.bloom_down[BLOOM_DOWN_LEVELS - 2 - j]);
        let bloom_up_groups: [BindGroup; BLOOM_UP_LEVELS] = std::array::from_fn(|j| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("bloom up"),
                layout: bloom,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(&bloom_up_src[j]),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: tex(&bloom_up_add[j]),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(linear),
                    },
                ],
            })
        });
        // Shared exposure state, selectable HDR tap.
        let exposure_groups: [BindGroup; 4] = std::array::from_fn(|p| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("exposure"),
                layout: exposure,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(hdr_inputs[p]),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Sampler(linear),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: exposure_buffer.as_entire_binding(),
                    },
                ],
            })
        });
        // DoF and flares share the same four source alternatives.
        let dof_groups: [BindGroup; 4] = std::array::from_fn(|p| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("dof"),
                layout: dof,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(hdr_inputs[p]),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: tex(&rt.depth_merged),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(linear),
                    },
                ],
            })
        });
        let flares_groups: [BindGroup; 4] = std::array::from_fn(|p| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("flares"),
                layout: flares,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(hdr_inputs[p]),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: tex(&rt.depth_merged),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(linear),
                    },
                ],
            })
        });
        let make_blit = |view: &TextureView| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("blit group"),
                layout: blit_layout,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(view),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Sampler(linear),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: tex(&rt.overlay),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: tex(&rt.ui_overlay),
                    },
                ],
            })
        };
        let make_easu = |view: &TextureView| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("easu group"),
                layout: easu,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: tex(view),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Sampler(linear),
                    },
                ],
            })
        };
        let blit = make_blit(&rt.sharpened);
        let easu = make_easu(&rt.sharpened);
        let blit_fallback = make_blit(&rt.intermediate);
        let easu_fallback = make_easu(&rt.intermediate);
        let rcas = device.create_bind_group(&BindGroupDescriptor {
            label: Some("rcas group"),
            layout: rcas,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.upscaled),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.overlay),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.ui_overlay),
                },
            ],
        });
        let ssr_fallback_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("ssr fallback group"),
            layout: ssr_fallback,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.ssr_miss),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: ssr_miss_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.light_buffer),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: tex(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: tex(&rt.gbuffer2),
                },
                BindGroupEntry {
                    // Альбедо для F0 металлов (Этап 2 плана отражений).
                    binding: 6,
                    resource: tex(&rt.gbuffer0),
                },
                BindGroupEntry {
                    binding: 9,
                    resource: gi_proxy.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::TextureView(&rt.reflect),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    // Префильтр окружения — небо-фолбэк SSR (Этап 3).
                    binding: 10,
                    resource: tex(env_spec),
                },
                // Reflection-пробы (Этап 4 плана «аналог HDRP»): полный
                // промах в объёме пробы покроет gi_apply — небо-фолбэк
                // там гасим (радианс одного источника на пиксель).
                BindGroupEntry {
                    binding: 11,
                    resource: probe_params.as_entire_binding(),
                },
                BindGroupEntry {
                    // Код reflection-пробы объекта (этап Г): Off не гасит
                    // небо, Simple гасит только якорной пробой.
                    binding: 12,
                    resource: tex(&rt.mask),
                },
                BindGroupEntry {
                    // Общий blue-noise тайл GGX/VNDF (паритет ssr.wgsl).
                    binding: 13,
                    resource: tex(blue_noise),
                },
                BindGroupEntry {
                    binding: 14,
                    resource: tex(brdf_lut),
                },
                BindGroupEntry {
                    binding: 15,
                    resource: tex(&rt.ssao),
                },
                BindGroupEntry {
                    binding: 16,
                    resource: tex(&rt.sao),
                },
                BindGroupEntry {
                    binding: 17,
                    resource: tex(probe_cubes),
                },
            ],
        });
        // Паритет 0: читаем A, пишем B; паритет 1: читаем B, пишем A.
        let (pt_a, pt_b) = Self::build_pt_groups(
            device,
            pt,
            sky_env,
            linear,
            pt_accum_a,
            pt_accum_b,
            pt_sq_a,
            pt_sq_b,
            pt_sample,
            pt_filter_b,
            rt,
            gi_proxy,
        );
        let pt_filter = [
            Self::build_pt_filter_groups(
                device,
                pt_filter_bgl,
                pt_sample,
                pt_accum_a,
                pt_sq_a,
                pt_filter_a,
                pt_filter_b,
                pt_filter_params,
                rt,
            ),
            Self::build_pt_filter_groups(
                device,
                pt_filter_bgl,
                pt_sample,
                pt_accum_b,
                pt_sq_b,
                pt_filter_a,
                pt_filter_b,
                pt_filter_params,
                rt,
            ),
        ];
        let pt_post = Self::build_pt_post_groups(device, pt_post_bgl, pt_filter_params, rt);
        let indirect_apply = device.create_bind_group(&BindGroupDescriptor {
            label: Some("indirect apply group"),
            layout: indirect_apply,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.pt_display),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: tex(&rt.depth),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.pt_display_pol_b),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: tex(&rt.gbuffer2),
                },
            ],
        });
        // Стекло: список прозрачных — транзитный динамический оффсет (base).
        let glass = Self::build_glass_group(
            device,
            glass,
            sky_env,
            instances_buffer,
            cull_buffer,
            &rt,
            linear,
            planar_params,
            planar_reflect,
        );
        let scene_color_copy = device.create_bind_group(&BindGroupDescriptor {
            label: Some("scene color copy group"),
            layout: blit_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: tex(&rt.fogged),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(linear),
                },
                // bgl_blit общий с финальным блитом — оверлеи формальные
                // (passthrough fs_blit_linear/копия сцены их не сэмплят).
                BindGroupEntry {
                    binding: 2,
                    resource: tex(&rt.overlay),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: tex(&rt.ui_overlay),
                },
            ],
        });
        // Мип-цепочки экранных текстур (размытие проб по roughness): [l] —
        // блит уровня l → l+1; оверлеи формальные, как у копии сцены.
        let mip_groups = |views: &[TextureView]| {
            views
                .windows(2)
                .map(|w| {
                    device.create_bind_group(&BindGroupDescriptor {
                        label: Some("mip blit group"),
                        layout: blit_layout,
                        entries: &[
                            BindGroupEntry {
                                binding: 0,
                                resource: tex(&w[0]),
                            },
                            BindGroupEntry {
                                binding: 1,
                                resource: BindingResource::Sampler(linear),
                            },
                            BindGroupEntry {
                                binding: 2,
                                resource: tex(&rt.overlay),
                            },
                            BindGroupEntry {
                                binding: 3,
                                resource: tex(&rt.ui_overlay),
                            },
                        ],
                    })
                })
                .collect()
        };
        let scene_color_mips = mip_groups(&rt.scene_color_mips);
        let gi_applied_mips = mip_groups(&rt.gi_applied_mips);
        let particles = Self::build_particles_group(
            device,
            particles_bgl,
            particle_buffer,
            particle_params,
            graph_params_buffer,
            rt,
        );
        // Mesh blend: единственный вход — копия prepass-глубины без
        // fade-инстансов; пересобирается здесь же при ресайзе (rt-зависимая).
        let fade = device.create_bind_group(&BindGroupDescriptor {
            label: Some("fade group"),
            layout: fade_bgl,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&rt.depth_fade),
            }],
        });
        RtGroups {
            light_a,
            light_b,
            fwd_fill,
            fwd_receiver,
            fwd_late_receiver,
            sky,
            gtao_main,
            gtao_denoise_a,
            gtao_denoise_b,
            sao_main,
            sao_blur_v,
            sao_blur_h,
            sg_compute,
            ssr,
            ssr_acc_a,
            ssr_acc_b,
            gi_trace_a,
            gi_trace_b,
            gi_apply_a,
            gi_apply_b,
            sg_screen_indirect_a,
            sg_screen_indirect_b,
            cas,
            cas_smaa,
            fog_scatter,
            fog_apply,
            taa_a,
            taa_b,
            taa_pre,
            composite: composite_groups,
            blit_fallback,
            easu_fallback,
            blit,
            easu,
            rcas,
            shadow_march,
            shadow_taa_a,
            shadow_taa_b,
            shadow_blur_h,
            shadow_blur_v,
            ssr_fallback: ssr_fallback_group,
            pt_a,
            pt_b,
            pt_filter,
            pt_post,
            indirect_apply,
            glass,
            scene_color_copy,
            scene_color_mips,
            gi_applied_mips,
            particles,
            fade,
            bloom_down: bloom_down_groups,
            bloom_up: bloom_up_groups,
            exposure: exposure_groups,
            dof: dof_groups,
            flares: flares_groups,
            depth_pyramid_seed,
            depth_pyramid_down,
            decal,
        }
    }

    /// Группа gi_trace (фаза 5: выделена — пересоздаётся при росте
    /// GI-прокси буфера).
    /// Пара light-групп (паритет истории теней A/B) — общая сборка в
    /// build_groups и пересборка в ensure_probe_capacity (рост SH-буфера
    /// проб пересоздаёт буфер — группы биндят его целиком).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_light_pair(
        device: &Device,
        layout: &BindGroupLayout,
        rt: &RenderTargets,
        atlas: &TextureView,
        linear: &Sampler,
        comparison: &Sampler,
        point_atlas: &TextureView,
        probe_meta: &Buffer,
        probe_sh: &Buffer,
        env_spec: &TextureView,
        brdf_lut: &TextureView,
    ) -> (BindGroup, BindGroup) {
        #[allow(clippy::too_many_arguments)]
        fn entries<'a>(
            rt: &'a RenderTargets,
            atlas: &'a TextureView,
            linear: &'a Sampler,
            comparison: &'a Sampler,
            point_atlas: &'a TextureView,
            probe_meta: &'a Buffer,
            probe_sh: &'a Buffer,
            hist: &'a TextureView,
            env_spec: &'a TextureView,
            brdf_lut: &'a TextureView,
        ) -> Vec<BindGroupEntry<'a>> {
            vec![
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&rt.gbuffer0),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&rt.gbuffer2),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::TextureView(atlas),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: BindingResource::TextureView(hist),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::TextureView(&rt.ssao),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: BindingResource::TextureView(point_atlas),
                },
                BindGroupEntry {
                    binding: 9,
                    resource: BindingResource::Sampler(comparison),
                },
                BindGroupEntry {
                    binding: 10,
                    resource: probe_meta.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 11,
                    resource: probe_sh.as_entire_binding(),
                },
                // SAO (второй AO): ambient *= min(gtao, sao) в light.wgsl.
                BindGroupEntry {
                    binding: 12,
                    resource: BindingResource::TextureView(&rt.sao),
                },
                // Спекулярный IBL (shading.wgsl env_specular): префильтр
                // кубмапы + BRDF LUT — номера общие с bgl_forward_light.
                BindGroupEntry {
                    binding: 13,
                    resource: BindingResource::TextureView(env_spec),
                },
                BindGroupEntry {
                    binding: 14,
                    resource: BindingResource::TextureView(brdf_lut),
                },
                // Атлас теней солнца: слот декларации shading.wgsl b15
                // (атлас-марш зеркала, Э4 — у основного кадра марч идёт
                // через shadow_vis, биндится основной атлас).
                BindGroupEntry {
                    binding: 15,
                    resource: BindingResource::TextureView(atlas),
                },
                BindGroupEntry {
                    binding: 16,
                    resource: BindingResource::TextureView(&rt.sss_profile),
                },
                BindGroupEntry {
                    binding: 17,
                    resource: BindingResource::TextureView(&rt.contact_local),
                },
                BindGroupEntry {
                    binding: 19,
                    resource: BindingResource::TextureView(&rt.local_shadow_mask),
                },
            ]
        }
        let make = |hist: &TextureView, label: &str| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &entries(
                    rt,
                    atlas,
                    linear,
                    comparison,
                    point_atlas,
                    probe_meta,
                    probe_sh,
                    hist,
                    env_spec,
                    brdf_lut,
                ),
            })
        };
        (
            make(&rt.shadow_hist_a, "light pass group (hist a)"),
            make(&rt.shadow_hist_b, "light pass group (hist b)"),
        )
    }

    /// Световой набор forward-пасса (forward_lit): b5 linear, b6 shadow_vis
    /// (по паритету), b7 ssao, b8/b9 атлас+компаратор точечных теней,
    /// b10/b11 пробы APV, b12 sao, b13/b14 спекулярный IBL — номера общие
    /// с bgl_light (shading.wgsl).
    fn build_forward_light_groups(
        device: &Device,
        layout: &BindGroupLayout,
        late_layout: &BindGroupLayout,
        rt: &RenderTargets,
        linear: &Sampler,
        comparison: &Sampler,
        point_atlas: &TextureView,
        sun_shadow_atlas: &TextureView,
        probe_meta: &Buffer,
        probe_sh: &Buffer,
        env_spec: &TextureView,
        brdf_lut: &TextureView,
    ) -> ([BindGroup; 2], [[BindGroup; 2]; 2], [[BindGroup; 2]; 2]) {
        fn entries<'a>(
            rt: &'a RenderTargets,
            linear: &'a Sampler,
            comparison: &'a Sampler,
            point_atlas: &'a TextureView,
            sun_shadow_atlas: &'a TextureView,
            probe_meta: &'a Buffer,
            probe_sh: &'a Buffer,
            hist: &'a TextureView,
            env_spec: &'a TextureView,
            brdf_lut: &'a TextureView,
        ) -> Vec<BindGroupEntry<'a>> {
            vec![
                BindGroupEntry {
                    binding: 5,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: BindingResource::TextureView(hist),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::TextureView(&rt.ssao),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: BindingResource::TextureView(point_atlas),
                },
                BindGroupEntry {
                    binding: 9,
                    resource: BindingResource::Sampler(comparison),
                },
                BindGroupEntry {
                    binding: 10,
                    resource: probe_meta.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 11,
                    resource: probe_sh.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 12,
                    resource: BindingResource::TextureView(&rt.sao),
                },
                // Спекулярный IBL — общие номера с bgl_light (shading.wgsl).
                BindGroupEntry {
                    binding: 13,
                    resource: BindingResource::TextureView(env_spec),
                },
                BindGroupEntry {
                    binding: 14,
                    resource: BindingResource::TextureView(brdf_lut),
                },
                // Атлас теней солнца: слот декларации shading.wgsl b15
                // (атлас-марш зеркала, Э4) — основной кадр маршит не здесь,
                // биндится основной атлас.
                BindGroupEntry {
                    binding: 15,
                    resource: BindingResource::TextureView(sun_shadow_atlas),
                },
                BindGroupEntry {
                    binding: 17,
                    resource: BindingResource::TextureView(&rt.contact_local),
                },
                BindGroupEntry {
                    binding: 18,
                    resource: BindingResource::TextureView(&rt.contact_sun),
                },
                BindGroupEntry {
                    binding: 19,
                    resource: BindingResource::TextureView(&rt.local_shadow_mask),
                },
            ]
        }
        let (_, black) = rt_texture(
            device,
            "neutral Forward receiver",
            TextureFormat::Rgba16Float,
            (1, 1),
            TextureUsages::empty(),
        );
        let (_, no_owner) = rt_texture(
            device,
            "neutral Forward owner",
            TextureFormat::R32Uint,
            (1, 1),
            TextureUsages::empty(),
        );
        let make = |parity: usize, receiver: bool, late: bool, sss: bool| {
            let hist = [&rt.shadow_hist_a, &rt.shadow_hist_b][parity];
            let mut bindings = entries(
                rt,
                linear,
                comparison,
                point_atlas,
                sun_shadow_atlas,
                probe_meta,
                probe_sh,
                hist,
                env_spec,
                brdf_lut,
            );
            // Fill uses the same pipeline layout, but must never bind its own writable attachments.
            let views = [
                if receiver { &rt.gbuffer0 } else { &black },
                if receiver { &rt.gbuffer1 } else { &black },
                if receiver { &rt.gbuffer2 } else { &black },
                if receiver { &rt.mask } else { &no_owner },
                if sss { &rt.sss_diffuse } else { &black },
            ];
            bindings.extend(views.into_iter().enumerate().map(|(i, v)| BindGroupEntry {
                binding: i as u32,
                resource: BindingResource::TextureView(v),
            }));
            if late {
                bindings.retain(|entry| forward_late_uses_light_binding(entry.binding));
                for (binding, target) in [(20, &rt.decal_copies[0].1), (21, &rt.oit_accum)] {
                    bindings.push(BindGroupEntry {
                        binding,
                        resource: BindingResource::TextureView(target),
                    });
                }
            }
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(if late {
                    "Forward late receiver"
                } else if receiver {
                    "Forward receiver"
                } else {
                    "Forward Fill (neutral receiver)"
                }),
                layout: if late { late_layout } else { layout },
                entries: &bindings,
            })
        };
        let pair = |receiver, late, sss| std::array::from_fn(|i| make(i, receiver, late, sss));
        (
            pair(false, false, false),
            std::array::from_fn(|sss| pair(true, false, sss != 0)),
            std::array::from_fn(|sss| pair(true, true, sss != 0)),
        )
    }

    /// b0 — радианс экранных попаданий: НАКОПЛЕННЫЙ SSR (выход
    /// ssr_accumulate этого кадра; передаётся паритетный вью).
    pub(crate) fn build_gi_trace_group(
        device: &Device,
        layout: &BindGroupLayout,
        sky: &TextureView,
        radiance: &TextureView,
        rt: &RenderTargets,
        gi_proxy: &Buffer,
        linear: &Sampler,
        probe_meta: &Buffer,
        probe_sh: &Buffer,
        gi_stbn: &TextureView,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("gi trace group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 82,
                    resource: BindingResource::TextureView(sky),
                },
                BindGroupEntry {
                    binding: 83,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 13,
                    resource: rt.world_cascade.table.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 14,
                    resource: rt.ambient_cube.table.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(radiance),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&rt.depth),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&rt.gbuffer1),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::TextureView(&rt.gi_hist),
                },
                BindGroupEntry {
                    binding: 9,
                    resource: BindingResource::Buffer(gi_proxy.as_entire_buffer_binding()),
                },
                // Запечённый объём световых проб (APV этап 1) — ветка
                // ProbeVolume сэмплит объём по world-позиции (см. probes.wgsl).
                BindGroupEntry {
                    binding: 10,
                    resource: probe_meta.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 11,
                    resource: probe_sh.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 12,
                    resource: BindingResource::TextureView(gi_stbn),
                },
            ],
        })
    }

    /// Гарантирует вместимость палитры скиннинга (этап 13c). Палитру читает

    pub(crate) fn build_geometry_group(
        device: &Device,
        layout: &BindGroupLayout,
        instances: &Buffer,
        cull: &Buffer,
        skin_palette: &Buffer,
        prev_skin_palette: &Buffer,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("geometry group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: instances.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: cull,
                        offset: 0,
                        // Регион списка одного меша; смещение задаёт
                        // set_bind_group (динамический offset).
                        size: BufferSize::new(instances.size() / INSTANCE_RECORD_SIZE * 4),
                    }),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: skin_palette.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 25,
                    resource: prev_skin_palette.as_entire_binding(),
                },
            ],
        })
    }

    /// SG-вариант geometry-группы (SG8): + страница параметров (b3).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_geometry_sg_group(
        device: &Device,
        layout: &BindGroupLayout,
        shared_vertices: &Buffer,
        instances: &Buffer,
        cull: &Buffer,
        skin_palette: &Buffer,
        prev_skin_palette: &Buffer,
        params: &Buffer,
        shadow_atlas_view: &TextureView,
        linear: &Sampler,
        surface_params: &Buffer,
        material_params: &Buffer,
        sg_env_view: &TextureView,
        // Planar reflections (Etap 5): PlanarParams + zerk. tekstura.
        planar_params: &Buffer,
        planar_reflect: &TextureView,
        preset_samplers: &[Sampler],
        // Атлас теней точечных (38d): нода point-shadow-atten (b24).
        point_shadow_atlas_view: &TextureView,
        // Ручной indirect: APV и reflection-пробы (b26..b29).
        apv_meta: &Buffer,
        apv_sh: &Buffer,
        reflection_cubes: &TextureView,
        reflection_params: &Buffer,
    ) -> BindGroup {
        // Пресеты сэмплеров (SamplerState): 1:1 к shader_graph::SG_PRESETS,
        // биндинги g1b(SG_PRESET_BINDING_BASE + i) — как в bgl_specs.
        let mut entries = vec![
            BindGroupEntry {
                binding: 0,
                resource: instances.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::Buffer(BufferBinding {
                    buffer: cull,
                    offset: 0,
                    size: BufferSize::new(instances.size() / INSTANCE_RECORD_SIZE * 4),
                }),
            },
            BindGroupEntry {
                binding: 2,
                resource: skin_palette.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 25,
                resource: prev_skin_palette.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 3,
                resource: BindingResource::Buffer(BufferBinding {
                    buffer: params,
                    offset: 0,
                    // Окно одной страницы; смещение задаёт set_bind_group.
                    size: BufferSize::new(SG_PARAMS_PAGE_BYTES),
                }),
            },
            // Теневой атлас (SG12): кастомное освещение шейдер-графов.
            BindGroupEntry {
                binding: 6,
                resource: BindingResource::TextureView(shadow_atlas_view),
            },
            BindGroupEntry {
                binding: 7,
                resource: BindingResource::Sampler(linear),
            },
            // Кастомные параметры поверхностей (42a) и материала (42b):
            // блоки по инстансам.
            BindGroupEntry {
                binding: 9,
                resource: surface_params.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 10,
                resource: material_params.as_entire_binding(),
            },
            // Equirect-окружения (SG26f): массив слоёв, сэмпл
            // направлением (sg_env_sample в инжектируемых декларациях).
            BindGroupEntry {
                binding: 8,
                resource: BindingResource::TextureView(sg_env_view),
            },
            // Planar reflections (Etap 5): noda «Planarnoe otrazhenie».
            BindGroupEntry {
                binding: 4,
                resource: planar_params.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 5,
                resource: BindingResource::TextureView(planar_reflect),
            },
            // Атлас теней точечных (38d): нода point-shadow-atten.
            BindGroupEntry {
                binding: 24,
                resource: BindingResource::TextureView(point_shadow_atlas_view),
            },
            BindGroupEntry {
                binding: 26,
                resource: apv_meta.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 27,
                resource: apv_sh.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 28,
                resource: BindingResource::TextureView(reflection_cubes),
            },
            BindGroupEntry {
                binding: 29,
                resource: reflection_params.as_entire_binding(),
            },
        ];
        if crate::raytracing::shared_deformation_enabled() {
            entries.push(BindGroupEntry {
                binding: 30,
                resource: shared_vertices.as_entire_binding(),
            });
        }
        for (i, s) in preset_samplers.iter().enumerate() {
            entries.push(BindGroupEntry {
                binding: crate::shader_graph::SG_PRESET_BINDING_BASE + i as u32,
                resource: BindingResource::Sampler(s),
            });
        }
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("geometry sg group"),
            layout,
            entries: &entries,
        })
    }

    /// SG-вариант glass-группы (SG8): + страница параметров (b5).
    pub(crate) fn build_glass_sg_group(
        device: &Device,
        layout: &BindGroupLayout,
        sky: &TextureView,
        shared_vertices: &Buffer,
        preset_samplers: &[Sampler],
        instances: &Buffer,
        cull: &Buffer,
        rt: &RenderTargets,
        linear: &Sampler,
        params: &Buffer,
        // Planar-отражение (Этап 9 доработки): b7/b8 — нода разрешена в
        // glass-графах (вода): PlanarParams пишет prepare, текстура — кадр
        // зеркала (рисуется до forward_transparent, лаг 1 кадр).
        planar_params: &Buffer,
        planar_reflect: &TextureView,
    ) -> BindGroup {
        let mut entries = vec![
            sky_entries(sky, linear)[0].clone(),
            sky_entries(sky, linear)[1].clone(),
            BindGroupEntry {
                binding: 0,
                resource: instances.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::Buffer(BufferBinding {
                    buffer: cull,
                    offset: 0,
                    size: BufferSize::new(instances.size() / INSTANCE_RECORD_SIZE * 4),
                }),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::TextureView(&rt.scene_color),
            },
            BindGroupEntry {
                binding: 3,
                resource: BindingResource::TextureView(&rt.depth),
            },
            BindGroupEntry {
                binding: 4,
                resource: BindingResource::Sampler(linear),
            },
            BindGroupEntry {
                binding: 5,
                resource: BindingResource::Buffer(BufferBinding {
                    buffer: params,
                    offset: 0,
                    size: BufferSize::new(SG_PARAMS_PAGE_BYTES),
                }),
            },
            // gi_applied — отражённая проба стекла (Этап 4), общий
            // слот b6 с bgl_glass.
            BindGroupEntry {
                binding: 6,
                resource: BindingResource::TextureView(&rt.gi_applied),
            },
            // Planar-отражение (Этап 9 доработки): общие слоты b7/b8.
            BindGroupEntry {
                binding: 7,
                resource: planar_params.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 8,
                resource: BindingResource::TextureView(planar_reflect),
            },
        ];
        if crate::raytracing::shared_deformation_enabled() {
            entries.push(BindGroupEntry {
                binding: 30,
                resource: shared_vertices.as_entire_binding(),
            });
        }
        for (i, sampler) in preset_samplers.iter().enumerate() {
            entries.push(BindGroupEntry {
                binding: crate::shader_graph::SG_PRESET_BINDING_BASE + i as u32,
                resource: BindingResource::Sampler(sampler),
            });
        }
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("glass sg group"),
            layout,
            entries: &entries,
        })
    }

    /// Planar reflections (Этап 5): световой набор зеркального кадра.
    /// b6/b7/b12 — белая 1×1 (AO/shadow_vis главной камеры зеркалу
    /// чужды; солнце в отражении без теней — frame.shadows.x=0 зеркального
    /// uniform), b13/14 — общие env_spec/BRDF LUT. Пересборка при смене
    /// атласа теней (point_atlas на b8).
    pub(crate) fn build_planar_fwd_group(
        device: &Device,
        layout: &BindGroupLayout,
        linear: &Sampler,
        comparison: &Sampler,
        planar_white: &TextureView,
        point_atlas: &TextureView,
        sun_shadow_atlas: &TextureView,
        probe_meta: &Buffer,
        probe_sh: &Buffer,
        env_spec: &TextureView,
        brdf_lut: &TextureView,
        label: &str,
    ) -> BindGroup {
        // Capture cameras must never sample main-camera contact visibility.
        // An unwritten WebGPU texture is initialized to zero on first use;
        // zero is the packed invalid-light entry (neutral visibility).
        let (_, contact_neutral) = rt_texture(
            device,
            "capture contact neutral",
            TextureFormat::Rgba16Uint,
            (1, 1),
            TextureUsages::empty(),
        );
        let (_, black) = rt_texture(
            device,
            "capture neutral Forward receiver",
            TextureFormat::Rgba16Float,
            (1, 1),
            TextureUsages::empty(),
        );
        device.create_bind_group(&BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&black),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&black),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&black),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(&contact_neutral),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::TextureView(&black),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: BindingResource::TextureView(planar_white),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::TextureView(planar_white),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: BindingResource::TextureView(point_atlas),
                },
                BindGroupEntry {
                    binding: 9,
                    resource: BindingResource::Sampler(comparison),
                },
                BindGroupEntry {
                    binding: 10,
                    resource: probe_meta.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 11,
                    resource: probe_sh.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 12,
                    resource: BindingResource::TextureView(planar_white),
                },
                BindGroupEntry {
                    binding: 13,
                    resource: BindingResource::TextureView(env_spec),
                },
                BindGroupEntry {
                    binding: 14,
                    resource: BindingResource::TextureView(brdf_lut),
                },
                // Атлас теней солнца: МИНИ-АТЛАС зеркала (Э4) — шейдинг
                // зеркала маршит его при planar.shadows (флаг debug_extra.z).
                BindGroupEntry {
                    binding: 15,
                    resource: BindingResource::TextureView(sun_shadow_atlas),
                },
                BindGroupEntry {
                    binding: 17,
                    resource: BindingResource::TextureView(&contact_neutral),
                },
                BindGroupEntry {
                    binding: 18,
                    resource: BindingResource::TextureView(planar_white),
                },
                BindGroupEntry {
                    binding: 19,
                    resource: BindingResource::TextureView(&contact_neutral),
                },
            ],
        })
    }

    /// Группа конволюции reflection-пробы (Этап 4 плана «аналог HDRP»):
    /// sampled-вью mip0 слоя + storage-вью мипов 1.. назначения (индекс
    /// dst = mip − 1). Биндинги фиксированы — собирается один раз.
    pub(crate) fn build_probe_prefilter_group(
        device: &Device,
        layout: &BindGroupLayout,
        src: &TextureView,
        linear: &Sampler,
        dst: &[TextureView],
    ) -> BindGroup {
        let mut entries = vec![
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(src),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::Sampler(linear),
            },
        ];
        for (i, view) in dst.iter().enumerate() {
            entries.push(BindGroupEntry {
                binding: 2 + i as u32,
                resource: BindingResource::TextureView(view),
            });
        }
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("probe prefilter group"),
            layout,
            entries: &entries,
        })
    }

    /// Группы даунсэмпла мип-цепочки зеркала planar (Э5 плана снятия
    /// ограничений): [l] блитит уровень l → l+1 общим mip_blit (билиней
    /// с тексельных центров = box 2×2). Оверлеи — формальные, как у
    /// экранных цепочек. Пересборка — в ensure_planar_size (таргет).
    pub(crate) fn build_planar_mip_groups(
        device: &Device,
        blit_layout: &BindGroupLayout,
        linear: &Sampler,
        overlay: &TextureView,
        ui_overlay: &TextureView,
        views: &[TextureView],
    ) -> Vec<BindGroup> {
        views
            .windows(2)
            .map(|w| {
                device.create_bind_group(&BindGroupDescriptor {
                    label: Some("planar mip blit group"),
                    layout: blit_layout,
                    entries: &[
                        BindGroupEntry {
                            binding: 0,
                            resource: BindingResource::TextureView(&w[0]),
                        },
                        BindGroupEntry {
                            binding: 1,
                            resource: BindingResource::Sampler(linear),
                        },
                        BindGroupEntry {
                            binding: 2,
                            resource: BindingResource::TextureView(overlay),
                        },
                        BindGroupEntry {
                            binding: 3,
                            resource: BindingResource::TextureView(ui_overlay),
                        },
                    ],
                })
            })
            .collect()
    }

    /// «Зеркально-безопасная» glass-группа (Э6 плана снятия ограничений):
    /// тот же bgl_glass, что и основной стекольный набор, но экранные
    /// текстуры подменены зеркальными — scene_color (b2) и gi_applied (b6)
    /// = копия зеркального кадра (стекло преломляет/отражает отражённую
    /// сцену), depth (b3) = глубина зеркала (пробы стекла маршат по ней),
    /// PlanarParams (b7) нулевые + planar_reflect_tex (b8) белая 1×1 —
    /// нода «Планарное отражение» в шейдере, рисующем В зеркало, даёт 0
    /// (feedback-защита). Шейдер стекла не меняется — только биндинги.
    pub(crate) fn build_planar_glass_group(
        device: &Device,
        layout: &BindGroupLayout,
        instances: &Buffer,
        cull: &Buffer,
        scene: &TextureView,
        depth: &TextureView,
        linear: &Sampler,
        zero_params: &Buffer,
        white: &TextureView,
        sky: &TextureView,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("planar glass group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 82,
                    resource: BindingResource::TextureView(sky),
                },
                BindGroupEntry {
                    binding: 83,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 0,
                    resource: instances.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    // Регион списка одного меша; смещение задаёт
                    // set_bind_group (динамический offset) — как в основной
                    // glass-группе.
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: cull,
                        offset: 0,
                        size: BufferSize::new(instances.size() / INSTANCE_RECORD_SIZE * 4),
                    }),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(scene),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: BindingResource::TextureView(scene),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: zero_params.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: BindingResource::TextureView(white),
                },
            ],
        })
    }

    /// Группа копии зеркального кадра (Э6): блит planar[0] → planar_scene
    /// общим mip_blit (та же линейная выборка, размеры равны).
    pub(crate) fn build_planar_copy_group(
        device: &Device,
        blit_layout: &BindGroupLayout,
        src: &TextureView,
        linear: &Sampler,
        overlay: &TextureView,
        ui_overlay: &TextureView,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("planar scene copy group"),
            layout: blit_layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(src),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(overlay),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(ui_overlay),
                },
            ],
        })
    }

    /// Группа cs_cull: инстансы + cull-буфер + окклюзионный набор (параметры,
    /// пирамида глубины кадра N−1, счётчики гистерезиса, слово статистики).
    /// Пирамиду биндит весь вью (все mip'ы) — шейдер выбирает уровень
    /// textureLoad'ом, как GTAO.
    pub(crate) fn build_cull_group(
        device: &Device,
        layout: &BindGroupLayout,
        instances: &Buffer,
        cull: &Buffer,
        occl_params: &Buffer,
        hi_z: &TextureView,
        occl_counters: &Buffer,
        occl_stats: &Buffer,
        occl_flags: &Buffer,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("cull group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: instances.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: cull.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: occl_params.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(hi_z),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: occl_counters.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: occl_stats.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: occl_flags.as_entire_binding(),
                },
            ],
        })
    }

    /// Тесселяция: группа cs_tessellate на меш (буферы источника и
    /// результата + общий data-массив карт; параметры — динамический
    /// offset на слот MeshId общего tess_params_buffer).
    pub(crate) fn build_tess_group(
        device: &Device,
        layout: &BindGroupLayout,
        src_vb: &Buffer,
        src_ib: &Buffer,
        dst_vb: &Buffer,
        dst_ib: &Buffer,
        table: &GpuTextureDescriptorTable,
        params: &Buffer,
    ) -> BindGroup {
        let mut entries = vec![
            BindGroupEntry {
                binding: 0,
                resource: src_vb.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: src_ib.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: dst_vb.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 3,
                resource: dst_ib.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 9,
                resource: BindingResource::TextureView(table.pool_view(TextureRole::Data)),
            },
            BindGroupEntry {
                binding: 5,
                // Sized-биндинг: буфер общий на все меши, слот выбирает
                // динамический offset (id·2·256 / +256 стадия 2) —
                // с as_entire_binding offset обязан быть 0 (wgpu).
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: params,
                    offset: 0,
                    size: wgpu::BufferSize::new(super::TESS_PARAMS_SIZE),
                }),
            },
        ];
        if table.material_enabled() {
            entries.extend(table.material_bindings(8));
        }
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("tess group"),
            layout,
            entries: &entries,
        })
    }

    pub(crate) fn build_frame_compute_group(
        cloud_shadow_view: &TextureView,
        device: &Device,
        layout: &BindGroupLayout,
        frame: &Buffer,
        lights: &Buffer,
        post: &Buffer,
        sampler: &Sampler,
        native_descriptors: &GpuTextureDescriptorTable,
    ) -> BindGroup {
        let mut entries = vec![
            BindGroupEntry {
                binding: 0,
                resource: frame.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: point_lights_binding(lights),
            },
            BindGroupEntry {
                binding: 8,
                resource: BindingResource::TextureView(
                    native_descriptors.pool_view(TextureRole::Color),
                ),
            },
            BindGroupEntry {
                binding: 4,
                resource: BindingResource::Sampler(sampler),
            },
            BindGroupEntry {
                binding: 5,
                resource: post.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 9,
                resource: BindingResource::TextureView(
                    native_descriptors.pool_view(TextureRole::Data),
                ),
            },
        ];
        entries.push(BindGroupEntry {
            binding: 3,
            resource: BindingResource::TextureView(cloud_shadow_view),
        });
        entries.push(BindGroupEntry {
            binding: CELESTIAL_BINDING,
            resource: BindingResource::Buffer(BufferBinding {
                buffer: lights,
                offset: CELESTIAL_OFFSET,
                size: BufferSize::new(CELESTIAL_BYTES),
            }),
        });
        entries.push(BindGroupEntry {
            binding: CLOUD_PROJECTION_BINDING,
            resource: BindingResource::Buffer(BufferBinding {
                buffer: lights,
                offset: LIGHTS_UNIFORM_SIZE,
                size: BufferSize::new(CLOUD_PROJECTION_BYTES),
            }),
        });
        if native_descriptors.material_enabled() {
            entries.extend(native_descriptors.material_bindings(8));
        }
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("frame group compute"),
            layout,
            entries: &entries,
        })
    }

    pub(crate) fn build_frame_group(
        cloud_shadow_view: &TextureView,
        device: &Device,
        layout: &BindGroupLayout,
        frame: &Buffer,
        lights: &Buffer,
        cluster: &Buffer,
        material_sampler: &Sampler,
        post_params: &Buffer,
        material_sampler_clamp: &Sampler,
        native_descriptors: &GpuTextureDescriptorTable,
    ) -> BindGroup {
        let mut entries = vec![
            BindGroupEntry {
                binding: 0,
                resource: frame.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: point_lights_binding(lights),
            },
            BindGroupEntry {
                binding: 2,
                resource: cluster.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 8,
                resource: BindingResource::TextureView(
                    native_descriptors.pool_view(TextureRole::Color),
                ),
            },
            BindGroupEntry {
                binding: 4,
                resource: BindingResource::Sampler(material_sampler),
            },
            BindGroupEntry {
                binding: 5,
                resource: post_params.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 9,
                resource: BindingResource::TextureView(
                    native_descriptors.pool_view(TextureRole::Data),
                ),
            },
            BindGroupEntry {
                binding: 7,
                resource: BindingResource::Sampler(material_sampler_clamp),
            },
        ];
        entries.push(BindGroupEntry {
            binding: 3,
            resource: BindingResource::TextureView(cloud_shadow_view),
        });
        entries.push(BindGroupEntry {
            binding: CELESTIAL_BINDING,
            resource: BindingResource::Buffer(BufferBinding {
                buffer: lights,
                offset: CELESTIAL_OFFSET,
                size: BufferSize::new(CELESTIAL_BYTES),
            }),
        });
        entries.push(BindGroupEntry {
            binding: CLOUD_PROJECTION_BINDING,
            resource: BindingResource::Buffer(BufferBinding {
                buffer: lights,
                offset: LIGHTS_UNIFORM_SIZE,
                size: BufferSize::new(CLOUD_PROJECTION_BYTES),
            }),
        });
        if native_descriptors.material_enabled() {
            entries.extend(native_descriptors.material_bindings(8));
        }
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("frame group"),
            layout,
            entries: &entries,
        })
    }

    pub(crate) fn build_glass_group(
        device: &Device,
        layout: &BindGroupLayout,
        sky: &TextureView,
        instances: &Buffer,
        cull: &Buffer,
        rt: &RenderTargets,
        linear: &Sampler,
        planar_params: &Buffer,
        planar_reflect: &TextureView,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("glass group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 82,
                    resource: BindingResource::TextureView(sky),
                },
                BindGroupEntry {
                    binding: 83,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    binding: 0,
                    resource: instances.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: cull,
                        offset: 0,
                        // Регион списка одного меша; смещение задаёт
                        // set_bind_group (динамический offset).
                        size: BufferSize::new(instances.size() / INSTANCE_RECORD_SIZE * 4),
                    }),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&rt.scene_color),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(&rt.depth),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Sampler(linear),
                },
                BindGroupEntry {
                    // gi_applied — отражённая проба стекла (Этап 4):
                    // SSR+GI мира в зеркале стекла (b6 — b5 свободен,
                    // у SG-лейаута там страница параметров).
                    binding: 6,
                    resource: BindingResource::TextureView(&rt.gi_applied),
                },
                // Planar-отражение (Этап 9 доработки): общие слоты b7/b8 —
                // декларации инжектит кодоген только для графов с нодой,
                // дефолтный glass-пайплайн их не читает.
                BindGroupEntry {
                    binding: 7,
                    resource: planar_params.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: BindingResource::TextureView(planar_reflect),
                },
            ],
        })
    }

    /// Группа пассов частиц: записи + storage-параметры систем + глубина и
    /// grab-копия scene_color для distortion.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_particles_group(
        device: &Device,
        layout: &BindGroupLayout,
        particle_buffer: &Buffer,
        params_buffer: &Buffer,
        graph_params_buffer: &Buffer,
        rt: &RenderTargets,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("particles group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: particle_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: params_buffer.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    // Main-camera depth copy. До shadow-пассов содержит
                    // ранний Z-prepass (если shadow DepthFade нужен); перед
                    // color particles перезаписывается полной rt.depth, чтобы
                    // depth-write частицы не читали собственный attachment.
                    resource: BindingResource::TextureView(&rt.depth_fade),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: BindingResource::TextureView(&rt.scene_color),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: graph_params_buffer,
                        offset: 0,
                        size: BufferSize::new(SG_PARAMS_PAGE_BYTES),
                    }),
                },
            ],
        })
    }

    pub(crate) fn build_shadow_vp_group(
        device: &Device,
        layout: &BindGroupLayout,
        vp: &Buffer,
        vp_offset: u64,
        shadow_mesh_ids: &Buffer,
        shadow_cull: &Buffer,
        material_sampler: &Sampler,
        shadow_time: &Buffer,
        blue_noise: &TextureView,
        list_binding_words: u64,
        index: usize,
        native_descriptors: &GpuTextureDescriptorTable,
    ) -> BindGroup {
        let mut entries = vec![
            // VP: под-диапазон буфера (грани точечных живут в одном
            // буфере слотами по 256 Б; каскады — offset 0). size None —
            // до конца буфера: шейдер читает первые 64 Б, а малый
            // явный размер range не доходил до шейдера (смок теней).
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::Buffer(BufferBinding {
                    buffer: vp,
                    offset: vp_offset,
                    size: None,
                }),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::Buffer(BufferBinding {
                    buffer: shadow_mesh_ids,
                    offset: 0,
                    size: BufferSize::new(32),
                }),
            },
            // Список кастеров (объём, меш): vs_shadow берёт инстанс
            // косвенно (динамический offset задаёт теневой пасс).
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::Buffer(BufferBinding {
                    buffer: shadow_cull,
                    offset: 0,
                    size: BufferSize::new(list_binding_words * 4),
                }),
            },
            // Альбедо-массив + сэмплер (срез альфы, fs_shadow).
            BindGroupEntry {
                binding: 16,
                resource: BindingResource::TextureView(
                    native_descriptors.pool_view(TextureRole::Color),
                ),
            },
            BindGroupEntry {
                binding: 4,
                resource: BindingResource::Sampler(material_sampler),
            },
            // Время кадра (dither среза альфы, fs_shadow): x — секунды,
            // y — индекс кадра для золотого фазирования blue-noise.
            BindGroupEntry {
                binding: 5,
                resource: shadow_time.as_entire_binding(),
            },
            // Blue-noise тайл дизера (Э2): сэмплер общий material_sampler
            // (Repeat — тайл бесшовен).
            BindGroupEntry {
                binding: 6,
                resource: BindingResource::TextureView(blue_noise),
            },
        ];
        if native_descriptors.material_enabled() {
            entries.extend(native_descriptors.material_bindings(16));
        }
        device.create_bind_group(&BindGroupDescriptor {
            label: Some(&format!("build_shadow_vp_group {index}")),
            layout,
            entries: &entries,
        })
    }

    /// Группа 0 теневых SG-пайплайнов (per-графный срез альфы): b0 frame и
    /// b5 post объявлены common.wgsl — биндятся кадровыми uniform'ами; свои
    /// слоты: cascade_vp b1, sel b2, shadow_list b3, материальный массив
    /// b4 (+ сэмплер b6), shadow_time b7, огни b8, data-массив b9, clamp
    /// b10. Одна группа на каскад/грань (VP — под-диапазоном буфера).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_shadow_sg_vp_group(
        device: &Device,
        layout: &BindGroupLayout,
        vp: &Buffer,
        vp_offset: u64,
        shadow_mesh_ids: &Buffer,
        shadow_cull: &Buffer,
        material_sampler: &Sampler,
        shadow_time: &Buffer,
        frame: &Buffer,
        lights: &Buffer,
        clamp_sampler: &Sampler,
        post_params: &Buffer,
        blue_noise: &TextureView,
        index: usize,
        native_descriptors: &GpuTextureDescriptorTable,
    ) -> BindGroup {
        let mut entries = vec![
            // b0 — frame (объявлен common.wgsl).
            BindGroupEntry {
                binding: 0,
                resource: frame.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::Buffer(BufferBinding {
                    buffer: vp,
                    offset: vp_offset,
                    size: None,
                }),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::Buffer(BufferBinding {
                    buffer: shadow_mesh_ids,
                    offset: 0,
                    size: BufferSize::new(32),
                }),
            },
            BindGroupEntry {
                binding: 3,
                resource: BindingResource::Buffer(BufferBinding {
                    buffer: shadow_cull,
                    offset: 0,
                    size: BufferSize::new(SHADOW_LIST_CAP * 4),
                }),
            },
            BindGroupEntry {
                binding: 16,
                resource: BindingResource::TextureView(
                    native_descriptors.pool_view(TextureRole::Color),
                ),
            },
            // b5 — post (объявлен common.wgsl): размер совпадает, чтения нет.
            BindGroupEntry {
                binding: 5,
                resource: post_params.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 6,
                resource: BindingResource::Sampler(material_sampler),
            },
            BindGroupEntry {
                binding: 7,
                resource: shadow_time.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 8,
                resource: point_lights_binding(lights),
            },
            BindGroupEntry {
                binding: 17,
                resource: BindingResource::TextureView(
                    native_descriptors.pool_view(TextureRole::Data),
                ),
            },
            BindGroupEntry {
                binding: 10,
                resource: BindingResource::Sampler(clamp_sampler),
            },
            // Blue-noise дизер среза альфы (Э2), сэмплер — material_sampler.
            BindGroupEntry {
                binding: 11,
                resource: BindingResource::TextureView(blue_noise),
            },
        ];
        if native_descriptors.material_enabled() {
            entries.extend(native_descriptors.material_bindings(16));
        }
        device.create_bind_group(&BindGroupDescriptor {
            label: Some(&format!("build_shadow_sg_vp_group {index}")),
            layout,
            entries: &entries,
        })
    }

    /// Группа 1 теневых SG-пайплайнов: geometry_sg БЕЗ теневого атласа
    /// (b6/b7 пропущены — таргет пасса). Остальные биндинги совпадают с
    /// build_geometry_sg_group (та же нумерация). Окно b1 — ровно один
    /// 256-словный graph-слот, а не полный cull-list.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_shadow_geometry_sg_group(
        device: &Device,
        layout: &BindGroupLayout,
        shared_vertices: &Buffer,
        instances: &Buffer,
        cull: &Buffer,
        skin_palette: &Buffer,
        params: &Buffer,
        surface_params: &Buffer,
        material_params: &Buffer,
        sg_env_view: &TextureView,
        preset_samplers: &[Sampler],
    ) -> BindGroup {
        let mut entries = vec![
            BindGroupEntry {
                binding: 0,
                resource: instances.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::Buffer(BufferBinding {
                    buffer: cull,
                    offset: 0,
                    size: BufferSize::new(GRAPH_SLOT_BYTES),
                }),
            },
            BindGroupEntry {
                binding: 2,
                resource: skin_palette.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 3,
                resource: BindingResource::Buffer(BufferBinding {
                    buffer: params,
                    offset: 0,
                    size: BufferSize::new(SG_PARAMS_PAGE_BYTES),
                }),
            },
            BindGroupEntry {
                binding: 9,
                resource: surface_params.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 10,
                resource: material_params.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 8,
                resource: BindingResource::TextureView(sg_env_view),
            },
        ];
        if crate::raytracing::shared_deformation_enabled() {
            entries.push(BindGroupEntry {
                binding: 30,
                resource: shared_vertices.as_entire_binding(),
            });
        }
        for (i, s) in preset_samplers.iter().enumerate() {
            entries.push(BindGroupEntry {
                binding: crate::shader_graph::SG_PRESET_BINDING_BASE + i as u32,
                resource: BindingResource::Sampler(s),
            });
        }
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("shadow geometry sg group"),
            layout,
            entries: &entries,
        })
    }

    /// Группа compute-куллера кастеров (38c).
    pub(crate) fn build_shadow_cull_group(
        device: &Device,
        layout: &BindGroupLayout,
        instances: &Buffer,
        shadow_cull: &Buffer,
        volume_vps: &Buffer,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("shadow cull group"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: instances.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: shadow_cull.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: volume_vps.as_entire_binding(),
                },
            ],
        })
    }

    /// Группы денойза à-trous по паритету (σ-вес читает accum/sq ТОГО ЖЕ
    /// паритета, что и resolve): [iter0 sample→a(шаг 1), iter1 a→b(2),
    /// iter2 b→a(4), iter3 a→b(8), identity sample→b].
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_pt_filter_groups(
        device: &Device,
        layout: &BindGroupLayout,
        pt_sample: &Buffer,
        hist_mean: &Buffer,
        hist_sq: &Buffer,
        filter_a: &Buffer,
        filter_b: &Buffer,
        params: &Buffer,
        rt: &RenderTargets,
    ) -> [BindGroup; 5] {
        let make = |label: &str, input: &Buffer, out: &Buffer, slot: usize| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &[
                    BindGroupEntry {
                        binding: 15,
                        resource: input.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 16,
                        resource: out.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 17,
                        resource: BindingResource::TextureView(&rt.depth),
                    },
                    BindGroupEntry {
                        binding: 18,
                        resource: BindingResource::TextureView(&rt.gbuffer0),
                    },
                    BindGroupEntry {
                        binding: 19,
                        resource: BindingResource::TextureView(&rt.gbuffer1),
                    },
                    BindGroupEntry {
                        binding: 20,
                        resource: BindingResource::Buffer(BufferBinding {
                            buffer: params,
                            offset: (slot as u64) * UNIFORM_SLOT_BYTES,
                            size: BufferSize::new(16),
                        }),
                    },
                    BindGroupEntry {
                        binding: 21,
                        resource: hist_sq.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 22,
                        resource: hist_mean.as_entire_binding(),
                    },
                    // Material-маска (id-хэши объектов): id edge-stop денойза.
                    BindGroupEntry {
                        binding: 29,
                        resource: BindingResource::TextureView(&rt.mask),
                    },
                ],
            })
        };
        [
            make("pt filter i0 (sample→a, шаг 1)", pt_sample, filter_a, 0),
            make("pt filter i1 (a→b, шаг 2)", filter_a, filter_b, 1),
            make("pt filter i2 (b→a, шаг 4)", filter_b, filter_a, 2),
            make("pt filter i3 (a→b, шаг 8)", filter_a, filter_b, 3),
            make("pt filter identity (sample→b)", pt_sample, filter_b, 4),
        ]
    }

    /// Группы пост-полировки накопителя: [pol0: pt_display→pol_a (шаг 4),
    /// pol1: pol_a→pol_b (шаг 8)].
    pub(crate) fn build_pt_post_groups(
        device: &Device,
        layout: &BindGroupLayout,
        params: &Buffer,
        rt: &RenderTargets,
    ) -> [BindGroup; 2] {
        let make = |label: &str, input: &TextureView, out: &TextureView, slot: usize| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &[
                    BindGroupEntry {
                        binding: 23,
                        resource: BindingResource::TextureView(input),
                    },
                    BindGroupEntry {
                        binding: 24,
                        resource: BindingResource::TextureView(out),
                    },
                    BindGroupEntry {
                        binding: 25,
                        resource: BindingResource::TextureView(&rt.depth),
                    },
                    BindGroupEntry {
                        binding: 26,
                        resource: BindingResource::TextureView(&rt.gbuffer0),
                    },
                    BindGroupEntry {
                        binding: 27,
                        resource: BindingResource::TextureView(&rt.gbuffer1),
                    },
                    BindGroupEntry {
                        binding: 28,
                        resource: BindingResource::Buffer(BufferBinding {
                            buffer: params,
                            offset: (slot as u64) * UNIFORM_SLOT_BYTES,
                            size: BufferSize::new(16),
                        }),
                    },
                ],
            })
        };
        [
            make(
                "pt post 0 (display→pol_a, шаг 4)",
                &rt.pt_display,
                &rt.pt_display_pol_a,
                5,
            ),
            make(
                "pt post 1 (pol_a→pol_b, шаг 8)",
                &rt.pt_display_pol_a,
                &rt.pt_display_pol_b,
                6,
            ),
        ]
    }

    /// Группы path tracer'а по паритету (пересоздаются при росте прокси-
    /// буфера и ресайзе). Возвращает (история A, история B). Единственное
    /// место сборки PT-биндингов — раскладка bgl_pt и shaders/pathtrace.wgsl.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_sky_miss_group(
        device: &Device,
        layout: &BindGroupLayout,
        sky: &TextureView,
        sampler: &Sampler,
    ) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("selected sky for misses"),
            layout,
            entries: &sky_entries(sky, sampler),
        })
    }

    pub(crate) fn build_pt_groups(
        device: &Device,
        layout: &BindGroupLayout,
        sky: &TextureView,
        linear: &Sampler,
        pt_accum_a: &Buffer,
        pt_accum_b: &Buffer,
        pt_sq_a: &Buffer,
        pt_sq_b: &Buffer,
        pt_sample: &Buffer,
        pt_filter_b: &Buffer,
        rt: &RenderTargets,
        gi_proxy: &Buffer,
    ) -> (BindGroup, BindGroup) {
        let make = |label: &str, hist: &Buffer, out: &Buffer, sq_in: &Buffer, sq_out: &Buffer| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &[
                    BindGroupEntry {
                        binding: 82,
                        resource: BindingResource::TextureView(sky),
                    },
                    BindGroupEntry {
                        binding: 83,
                        resource: BindingResource::Sampler(linear),
                    },
                    BindGroupEntry {
                        binding: 0,
                        resource: hist.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::TextureView(&rt.pt_display),
                    },
                    BindGroupEntry {
                        binding: 9,
                        resource: gi_proxy.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: BindingResource::TextureView(&rt.depth),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: BindingResource::TextureView(&rt.gbuffer0),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: BindingResource::TextureView(&rt.gbuffer1),
                    },
                    BindGroupEntry {
                        binding: 6,
                        resource: pt_sample.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 7,
                        resource: BindingResource::TextureView(&rt.velocity),
                    },
                    BindGroupEntry {
                        binding: 10,
                        resource: out.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 11,
                        resource: BindingResource::TextureView(&rt.pt_depth_hist),
                    },
                    BindGroupEntry {
                        binding: 12,
                        resource: sq_in.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 13,
                        resource: sq_out.as_entire_binding(),
                    },
                    // Денойзнутый сэмпл (выход cs_filter, всегда filter_b).
                    BindGroupEntry {
                        binding: 14,
                        resource: pt_filter_b.as_entire_binding(),
                    },
                    // Материальная маска: id-хэш текущего пикселя (валидация
                    // cs_resolve) и прошлого (pt_id_hist).
                    BindGroupEntry {
                        binding: 29,
                        resource: BindingResource::TextureView(&rt.mask),
                    },
                    BindGroupEntry {
                        binding: 30,
                        resource: BindingResource::TextureView(&rt.pt_id_hist),
                    },
                ],
            })
        };
        (
            make(
                "pathtrace group (hist a → out b)",
                pt_accum_a,
                pt_accum_b,
                pt_sq_a,
                pt_sq_b,
            ),
            make(
                "pathtrace group (hist b → out a)",
                pt_accum_b,
                pt_accum_a,
                pt_sq_b,
                pt_sq_a,
            ),
        )
    }

    /// Пересоздаёт таргеты, если размеры кадров изменились.
    /// Ресайз внутренних таргетов. Возвращает true, если RenderTargets
    /// пересозданы — пирамида глубины новая (неинициализированная), и кадр
    /// после ресайза окклюзионный тест cs_cull пропускает (gate на стороне
    /// stage: `pyramid_valid`).

    /// Глубина и альбедо-массив общие.
    pub(crate) fn build_post_groups(
        device: &Device,
        rt: &RenderTargets,
        bgl: &BindGroupLayout,
        sampler: &Sampler,
        params: &Buffer,
        native: &GpuTextureDescriptorTable,
    ) -> [BindGroup; 8] {
        // 0 = taa_b (чётный кадр — выход TAA композита), 1 = taa_a
        // (нечётный), 2 = post_a, 3 = post_b (ping-pong цепочки). b4 —
        // страницы параметров (SG8), offset выбирает draw пост-цепочки;
        // b3/b5 — цветной и линейный массивы (ParamTexture по знаку слоя).
        // An unavailable scene history is black, never a texture from another world.
        let empty_history = device
            .create_texture(&TextureDescriptor {
                label: Some("sky empty scene history"),
                size: Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8Unorm,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        [
            &rt.taa_b,
            &rt.taa_a,
            &rt.post_a,
            &rt.post_b,
            &empty_history,
            &rt.fogged,
            &rt.intermediate,
            &rt.sharpened,
        ]
        .map(|src| {
            let mut entries = vec![
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(src),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&rt.depth),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(sampler),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::TextureView(native.pool_view(TextureRole::Color)),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: params,
                        offset: 0,
                        size: BufferSize::new(SG_PARAMS_PAGE_BYTES),
                    }),
                },
                BindGroupEntry {
                    binding: 8,
                    resource: BindingResource::TextureView(native.pool_view(TextureRole::Data)),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: BindingResource::TextureView(
                        rt.dither_camera
                            .as_ref()
                            .map_or(&rt.gbuffer0, |camera| camera.coverage_view()),
                    ),
                },
            ];
            if native.material_enabled() {
                entries.extend(native.material_bindings(7));
            }
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("sg post group"),
                layout: bgl,
                entries: &entries,
            })
        })
    }

    /// Update only the SG post descriptors that reference material texture views.
    /// Texture imports must not rebuild DLAA, SMAA, or blit bindings.
    pub(crate) fn rebind_material_post_groups(&mut self, device: &Device) {
        self.post_groups = Self::build_post_groups(
            device,
            &self.rt,
            &self.bgl_sg_post,
            &self.linear_sampler,
            &self.graph_params_buffer,
            &self.gpu_texture_descriptors,
        );
    }

    /// Rebuild all post bindings only when the render-target views themselves
    /// change, not when a material texture library grows or is reimported.
    pub(crate) fn rebuild_post_groups(&mut self, device: &Device) {
        self.rebind_material_post_groups(device);
        // DLAA: edge — src intermediate, fuse — src dlaa.
        let make_dlaa_group = |src: &TextureView| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("dlaa"),
                layout: &self.bgl_dlaa,
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(src),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Sampler(&self.linear_sampler),
                    },
                ],
            })
        };
        self.dlaa_edge_group = make_dlaa_group(&self.rt.intermediate);
        self.dlaa_fuse_group = make_dlaa_group(&self.rt.dlaa);
        // SMAA: edge/blend — как DLAA; веса — только если LUT уже залиты
        // (ленивая заливка в prepare, ресайз после неё пересоберёт и их).
        self.smaa_edge_group = make_dlaa_group(&self.rt.intermediate);
        self.smaa_blend_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("smaa blend"),
            layout: &self.bgl_smaa_blend,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&self.rt.intermediate),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&self.rt.smaa_weights),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::Sampler(&self.linear_sampler),
                },
            ],
        });
        if let (Some(area), Some(search), Some(nearest)) = (
            self.smaa_area_lut.as_ref(),
            self.smaa_search_lut.as_ref(),
            self.smaa_nearest_sampler.as_ref(),
        ) {
            self.smaa_weights_group = Some(Self::build_smaa_weights_group(
                device,
                &self.bgl_smaa_weights,
                &self.rt,
                &self.linear_sampler,
                &area.1,
                &search.1,
                nearest,
            ));
        }
    }
}
