//! Конструирование FrameResources: new + create_layouts/shaders/pipelines/buffers (этап R2: механический вынос из resources.rs без изменения логики).
use super::*;
use graphon_runtime_config::Key as RuntimeKey;
mod pipelines_editor;
mod pipelines_geometry;
mod pipelines_light;
mod pipelines_post;
mod pipelines_shadow;
mod pipelines_trace;
use pipelines_shadow::ShadowPipelines;
// pub(crate): пересоздание gbuffer-семейства при смене режима нормалей
// (ensure_gbuffer_normals_mode в ensure.rs).
use crate::shader_graph::{SgSmpFilter, SgSmpWrap, SG_PRESETS};
use pipelines_editor::EditorPipelines;
#[cfg(test)]
pub(crate) use pipelines_geometry::default_forward_fill_source;
pub(crate) use pipelines_geometry::{
    create_particle_merged_depth_pipeline, create_particle_pipeline,
    create_particle_shadow_pipeline, GeometryPipelines,
};
use pipelines_light::LightPipelines;
pub(crate) use pipelines_light::PrelitLightPipeline;
use pipelines_post::PostPipelines;
use pipelines_trace::TracePipelines;

/// Общий pipeline-лейаут всех пайплайнов кадра (без immediate-блока).
pub(crate) fn pipeline_layout(
    device: &Device,
    layouts: &[Option<&BindGroupLayout>],
) -> wgpu::PipelineLayout {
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
        normals_mode: crate::passes::gbuffer::NormalsMode,
    ) -> Self {
        let gpu_texture_descriptors = GpuTextureDescriptorTable::new(device);
        let layouts = Self::create_layouts(device);
        let native_rt = layouts
            .bgl_native_rt
            .clone()
            .map(|layout| crate::raytracing::hardware::LiveHardwareScene::new(device, layout));
        let volume_runtime = VolumeRuntime::new(device);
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
        let fog_fields = super::fog_media::Fields::new(device);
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
        // Blue-noise тайл 64×64 для дизера теней (Э2, Wolfe 2021): генерируется
        // void-and-cluster; заливка ленивая в prepare (у new нет queue, как
        // у sg_user_white). R8, адресация Repeat.
        let blue_noise_tex = device.create_texture(&TextureDescriptor {
            label: Some("blue noise"),
            size: Extent3d {
                width: blue_noise::BLUE_NOISE_TILE as u32,
                height: blue_noise::BLUE_NOISE_TILE as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let blue_noise_view = blue_noise_tex.create_view(&TextureViewDescriptor::default());
        // Dedicated RG8 2D-array for GI ray selection. Uploaded on first
        // prepare, not tied to the alpha-dither setting or shadow sampler.
        let gi_stbn_tex = device.create_texture(&TextureDescriptor {
            label: Some("GI spatiotemporal blue noise RG8"),
            size: Extent3d {
                width: blue_noise::GI_STBN_SIZE as u32,
                height: blue_noise::GI_STBN_SIZE as u32,
                depth_or_array_layers: blue_noise::GI_STBN_FRAMES as u32,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rg8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let gi_stbn_view = gi_stbn_tex.create_view(&TextureViewDescriptor {
            label: Some("GI STBN array view"),
            dimension: Some(TextureViewDimension::D2Array),
            ..Default::default()
        });
        // Спекулярный IBL (Этап 1 плана отражений): префильтрованная
        // кубмапа окружения (полная мип-цепочка; вью на каждый уровень —
        // storage-биндинг пасса бейка) + BRDF LUT. Содержимое — бейк
        // env_spec по хэшу неба; до первого бейка кубмапа неинициализирована,
        // но чтение защищено гейтом frame.sky.w.
        let env_spec_tex = device.create_texture(&TextureDescriptor {
            label: Some("env spec cube"),
            size: Extent3d {
                width: ENV_SPEC_SIZE,
                height: ENV_SPEC_SIZE,
                depth_or_array_layers: 6,
            },
            mip_level_count: ENV_SPEC_MIPS,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::TEXTURE_BINDING
                | TextureUsages::STORAGE_BINDING
                | TextureUsages::COPY_SRC, // readback-проверки бейка
            view_formats: &[],
        });
        let env_spec_view = env_spec_tex.create_view(&TextureViewDescriptor {
            label: Some("env spec cube view"),
            dimension: Some(TextureViewDimension::Cube),
            ..Default::default()
        });
        let env_spec_mip_views: [TextureView; ENV_SPEC_MIPS as usize] =
            std::array::from_fn(|mip| {
                env_spec_tex.create_view(&TextureViewDescriptor {
                    label: Some("env spec mip"),
                    dimension: Some(TextureViewDimension::D2Array),
                    base_mip_level: mip as u32,
                    mip_level_count: Some(1),
                    base_array_layer: 0,
                    array_layer_count: Some(6),
                    ..Default::default()
                })
            });
        let brdf_lut_tex = device.create_texture(&TextureDescriptor {
            label: Some("env spec brdf lut"),
            size: Extent3d {
                width: BRDF_LUT_SIZE,
                height: BRDF_LUT_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::TEXTURE_BINDING
                | TextureUsages::STORAGE_BINDING
                | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let brdf_lut_view = brdf_lut_tex.create_view(&TextureViewDescriptor::default());
        let shader_start = std::time::Instant::now();
        let shaders = Self::create_shaders(
            device,
            super::ray_cache::GraphicsPipelineCache::open(device),
        );
        let shader_ms = shader_start.elapsed().as_secs_f64() * 1000.;
        let pipelines_start = std::time::Instant::now();
        let ssr_indirect = RuntimeKey::SsrIndirect.enabled();
        log::debug!(
            "SSR BVH fallback dispatch: {}",
            if ssr_indirect { "indirect" } else { "direct" }
        );
        let pipelines = Self::create_pipelines(
            device,
            &layouts,
            &shaders,
            target_format,
            normals_mode,
            ssr_indirect,
        );
        if RuntimeKey::CullProfileDetail.enabled() {
            log::info!(
                "shader_setup eager modules_ms={shader_ms:.3} pipelines_ms={:.3}",
                pipelines_start.elapsed().as_secs_f64() * 1000.
            );
        }
        let buffers = Self::create_buffers(
            device,
            &layouts,
            size,
            &blue_noise_view,
            &gpu_texture_descriptors,
        );
        // Planar reflections (Этап 5): зеркальный кадр. Размер — доля
        // внутреннего кадра (Э2 плана снятия ограничений; смена доли/ресайз
        // — пересоздание в ensure_planar_size). Второй Frame-uniform
        // зеркальной камеры, белая 1×1 для ssao/sao/shadow_vis зеркала
        // (экранные буферы главной камеры ему не принадлежат) и буфер
        // PlanarParams (зеркальный VP + плоскость — читает нода воды).
        // Keep valid render/sample bindings at startup without allocating a viewport-sized mirror.
        let planar_size = (1u32, 1u32);
        // Capture mip0 plus roughness mip chain. The auxiliary reflection
        // format matches the shared probe/planar PSOs even when the main
        // camera operates in adapter-selected R11G11B10.
        let (planar_reflect_tex, planar_reflect_view, planar_reflect_mips) =
            super::render_targets::rt_texture_mips(
                device,
                "planar reflection",
                REFLECTION_CAPTURE_FORMAT,
                planar_size,
                TextureUsages::COPY_SRC,
            );
        // Копия зеркального кадра для стекла в отражении (Э6): стекло
        // преломляет/отражает уже нарисованную зеркальную сцену.
        let planar_scene_tex = device.create_texture(&TextureDescriptor {
            label: Some("planar scene copy"),
            size: Extent3d {
                width: planar_size.0.max(1),
                height: planar_size.1.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: REFLECTION_CAPTURE_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let planar_scene_view = planar_scene_tex.create_view(&TextureViewDescriptor::default());
        let planar_depth_tex = device.create_texture(&TextureDescriptor {
            label: Some("planar reflection depth"),
            size: Extent3d {
                width: planar_size.0,
                height: planar_size.1,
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
        let planar_reflect_depth = planar_depth_tex.create_view(&TextureViewDescriptor::default());
        // Белый 1×1 (mapped_at_creation — у new нет queue).
        let planar_white_tex = device.create_texture(&TextureDescriptor {
            label: Some("planar white"),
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
        let planar_white_view = planar_white_tex.create_view(&TextureViewDescriptor::default());

        let planar_white_array = super::planar_targets::sample_array_view(&planar_white_tex);
        let planar_sample_view = super::planar_targets::sample_array_view(&planar_reflect_tex);
        // Keep a separate zero image: a valid 1x1 capture may be rendered in direct resource tests.
        let planar_debug_black = device.create_texture(&TextureDescriptor {
            label: Some("planar debug invalid"),
            size: Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1, sample_count: 1, dimension: TextureDimension::D2,
            format: REFLECTION_CAPTURE_FORMAT,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let planar_params_buffer = uniform_buffer(device, "planar params", PLANAR_TABLE_BYTES);
        // Параметры темпорального накопителя SSR (Этап 3 плана «аналог
        // HDRP»): copy-режим (сброс/выкл), базовый α, speed rejection.
        // Пишется prepare'ем каждый кадр (как planar params).
        let ssr_acc_params = uniform_buffer(device, "ssr accumulate params", 16);
        // Обнулённые PlanarParams (enabled=0): «зеркально-безопасная»
        // geometry_sg-группа биндит их в b4 вместо боевых параметров —
        // SG-объект с нодой PlanarReflection, нарисованный В зеркало, видит
        // «пасс выключен» и не сэмплит таргет пасса (feedback-ошибка).
        // Свежий wgpu-буфер нулевой — записи не требуется.
        let planar_zero_params_buffer =
            uniform_buffer(device, "planar zero params", PLANAR_TABLE_BYTES);
        // ─── Reflection-пробы (Этап 4 плана «аналог HDRP») ───
        // Кэш кубмап: фиксированный размер (PROBE_CUBE_SIZE, мипы
        // PROBE_CUBE_MIPS — паритет env_spec), слои под
        // MAX_REFLECTION_PROBES проб. mip0 грани пишется пассом захвата
        // (RENDER_ATTACHMENT), мипы 1.. — конволюцией (STORAGE_BINDING),
        // целиком массив сэмплит gi_apply (TEXTURE_BINDING). COPY_SRC —
        // бейк запечённой пробы (этап В: readback слоя после
        // capture+prefilter), COPY_DST — заливка запечённых слоёв
        // (write_texture из ассета .gecube); больше никому не нужны.
        let probe_cube_tex = device.create_texture(&TextureDescriptor {
            label: Some("probe cube array"),
            size: Extent3d {
                width: PROBE_CUBE_SIZE,
                height: PROBE_CUBE_SIZE,
                depth_or_array_layers: 6 * crate::snapshot::MAX_REFLECTION_PROBES as u32,
            },
            mip_level_count: PROBE_CUBE_MIPS,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: REFLECTION_CAPTURE_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::STORAGE_BINDING
                | TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_SRC
                | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let probe_cube_view = probe_cube_tex.create_view(&TextureViewDescriptor {
            label: Some("probe cube array view"),
            dimension: Some(TextureViewDimension::CubeArray),
            ..Default::default()
        });
        // Capture-safe SG-группа: в момент рисования грани нельзя биндить
        // тот же cube-array как sampled. Нулевые params делают radiance 0,
        // dummy cube исключает feedback даже при статическом сэмпле в WGSL.
        let probe_zero_cube_tex = device.create_texture(&TextureDescriptor {
            label: Some("probe zero cube array"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 6,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: REFLECTION_CAPTURE_FORMAT,
            usage: TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let probe_zero_cube_view = probe_zero_cube_tex.create_view(&TextureViewDescriptor {
            label: Some("probe zero cube array view"),
            dimension: Some(TextureViewDimension::CubeArray),
            ..Default::default()
        });
        let probe_zero_params_buffer = uniform_buffer(
            device,
            "probe zero params",
            crate::snapshot::MAX_REFLECTION_PROBES as u64 * 112,
        );
        // Общая глубина захвата: грани рисуются по очереди (свой clear на
        // грань) — одного depth-таргета достаточно.
        let probe_depth_tex = device.create_texture(&TextureDescriptor {
            label: Some("probe depth"),
            size: Extent3d {
                width: PROBE_CUBE_SIZE,
                height: PROBE_CUBE_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: gbuffer_spec::DEPTH_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let probe_depth = probe_depth_tex.create_view(&TextureViewDescriptor::default());
        // Временный таргет грани: жёсткая правая куб-камера пишет сюда,
        // flip-x блит переносит в грань cube-array (рамка грани WebGPU
        // левосторонняя — см. probe_face_blit.wgsl).
        let probe_tmp_tex = device.create_texture(&TextureDescriptor {
            label: Some("probe capture tmp"),
            size: Extent3d {
                width: PROBE_CUBE_SIZE,
                height: PROBE_CUBE_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: REFLECTION_CAPTURE_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let probe_tmp_view = probe_tmp_tex.create_view(&TextureViewDescriptor::default());
        // Вью грани (attachment захвата): слот × 6 + грань, single-mip.
        let mut probe_face_views: Vec<TextureView> =
            Vec::with_capacity(crate::snapshot::MAX_REFLECTION_PROBES * 6);
        for slot in 0..crate::snapshot::MAX_REFLECTION_PROBES {
            for face in 0..6u32 {
                probe_face_views.push(probe_cube_tex.create_view(&TextureViewDescriptor {
                    label: Some("probe face"),
                    dimension: Some(TextureViewDimension::D2),
                    base_mip_level: 0,
                    mip_level_count: Some(1),
                    base_array_layer: (slot as u32) * 6 + face,
                    array_layer_count: Some(1),
                    ..Default::default()
                }));
            }
        }
        // Sampled-источник конволюции: mip0 слоя (disjoint с storage-мипами
        // назначения — чтение и запись одной текстуры без overlap
        // подресурсов валидатором разрешены).
        let mut probe_prefilter_src: Vec<TextureView> =
            Vec::with_capacity(crate::snapshot::MAX_REFLECTION_PROBES);
        for slot in 0..crate::snapshot::MAX_REFLECTION_PROBES {
            probe_prefilter_src.push(probe_cube_tex.create_view(&TextureViewDescriptor {
                label: Some("probe prefilter src"),
                dimension: Some(TextureViewDimension::Cube),
                base_mip_level: 0,
                mip_level_count: Some(1),
                base_array_layer: (slot as u32) * 6,
                array_layer_count: Some(6),
                ..Default::default()
            }));
        }
        // Storage-назначения: мипы 1..PROBE_CUBE_MIPS слоя.
        let mut probe_prefilter_dst: Vec<TextureView> = Vec::with_capacity(
            crate::snapshot::MAX_REFLECTION_PROBES * (PROBE_CUBE_MIPS as usize - 1),
        );
        for slot in 0..crate::snapshot::MAX_REFLECTION_PROBES {
            for mip in 1..PROBE_CUBE_MIPS {
                probe_prefilter_dst.push(probe_cube_tex.create_view(&TextureViewDescriptor {
                    label: Some("probe prefilter dst"),
                    dimension: Some(TextureViewDimension::D2Array),
                    base_mip_level: mip,
                    mip_level_count: Some(1),
                    base_array_layer: (slot as u32) * 6,
                    array_layer_count: Some(6),
                    ..Default::default()
                }));
            }
        }
        let probe_capture_slot = -1i32;
        // Параметры активных проб (16 × 7 vec4: pos+radius, blend+intensity+
        // форма+projection, центр бокса, полуразмеры, 3 строки обратного
        // поворота) — читают gi_apply (вес/сэмпл) и ssr_fallback (гейт
        // фолбэка); пишет prepare каждый кадр, пустые слоты — radius 0.
        // Создаётся вместе с текстурами: gi_apply-группы (сборка ниже)
        // биндят буфер.
        let probe_params_buffer = uniform_buffer(
            device,
            "probe params",
            crate::snapshot::MAX_REFLECTION_PROBES as u64 * 112,
        );
        // Пайплайн конволюции; группы собираются ниже (нужен linear_sampler
        // из FrameGroups — раньше в зоне видимости его нет).
        let probe_prefilter_pipeline_layout =
            pipeline_layout(device, &[Some(&layouts.bgl_probe_prefilter)]);
        let probe_prefilter_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("probe prefilter"),
            layout: Some(&probe_prefilter_pipeline_layout),
            module: &shaders.probe_prefilter_shader,
            entry_point: Some("cs_probe_prefilter"),
            compilation_options: Default::default(),
            cache: None,
        });
        // Flip-блит грани: [frame, blit] — как у planar-копии, шейдер свой
        // (зеркало по x). Формат выхода RGBA16F (грань cube-array).
        let probe_blit_pipeline_layout =
            pipeline_layout(device, &[Some(&layouts.bgl_frame), Some(&layouts.bgl_blit)]);
        let probe_blit_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("probe face blit"),
            layout: Some(&probe_blit_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shaders.probe_face_blit_shader,
                entry_point: Some("vs_fullscreen"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shaders.probe_face_blit_shader,
                entry_point: Some("fs_probe_face_blit"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: REFLECTION_CAPTURE_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        // Тени солнца в зеркале (Э4 плана снятия ограничений): свой
        // depth-атлас (2 каскада по 1024² — верхний ряд общей 2×2-сетки
        // марша) + vp-буфер каскадов + свои sel/list/args под CPU-списки
        // инстансов (без cs_shadow_cull; рост — ensure_cull_capacity).
        let planar_shadow_atlas = super::planar_targets::make_shadow_atlas(device, false);
        let planar_shadow_atlas_view =
            planar_shadow_atlas.create_view(&TextureViewDescriptor::default());
        let planar_shadow_vp_buffer = uniform_buffer(
            device,
            "planar shadow vp",
            PLANAR_SHADOW_CASCADES as u64 * UNIFORM_SLOT_BYTES,
        );
        let planar_shadow_sel = device.create_buffer(&BufferDescriptor {
            label: Some("planar shadow sel"),
            size: UNIFORM_SLOT_BYTES,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let planar_shadow_list = device.create_buffer(&BufferDescriptor {
            label: Some("planar shadow list"),
            size: PLANAR_SHADOW_LIST_STRIDE,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let planar_shadow_args = device.create_buffer(&BufferDescriptor {
            label: Some("planar shadow args"),
            size: 32,
            usage: BufferUsages::INDIRECT | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let groups = Self::build_groups(
            device,
            &layouts,
            &buffers,
            &gpu_texture_descriptors,
            target_format,
            size,
            full,
            normals_mode,
            &sky_env_view,
            &env_spec_view,
            &brdf_lut_view,
            &blue_noise_view,
            &gi_stbn_view,
            &sg_env_view,
            &planar_white_view,
            &planar_white_array,
            &planar_params_buffer,
            &planar_zero_params_buffer,
            &planar_reflect_view,
            &planar_sample_view,
            &ssr_acc_params,
            &planar_shadow_atlas_view,
            &fog_noise_view,
            fog_fields.views(),
            &probe_cube_view,
            &probe_params_buffer,
            &probe_zero_cube_view,
            &probe_zero_params_buffer,
        );

        // GPU-буферы мешей создаются ЛЕНИВО из библиотеки снапшота
        // (ensure_meshes) — к первому кадру процедурные и файловые залиты
        // одинаково.
        let meshes: HashMap<MeshId, std::sync::Arc<GpuMesh>> = HashMap::new();
        let mesh_gens: HashMap<MeshId, u64> = HashMap::new();
        let mesh_geometry_fingerprints: HashMap<MeshId, u64> = HashMap::new();
        let gpu_intern_candidates: HashMap<u64, Vec<MeshId>> = HashMap::new();

        // Распаковка пучков: литерал ниже остаётся единой картой полей
        // FrameResources.

        let FrameLayouts {
            bgl_frame,
            bgl_geometry,
            bgl_geometry_sg,
            bgl_cull_compute,
            bgl_shadow_vp,
            bgl_shadow_sg_vp,
            bgl_shadow_sg_geom,
            bgl_shadow_cull,
            bgl_light,
            bgl_forward_light,
            bgl_forward_late_light,
            bgl_sky,
            bgl_env_spec,
            bgl_composite,
            bgl_blit,
            bgl_ui,
            bgl_sg_post,
            bgl_gtao_main,
            bgl_gtao_denoise,
            bgl_frame_compute,
            bgl_sg_compute,
            bgl_taa,
            bgl_bloom,
            bgl_sao,
            bgl_sao_blur,
            bgl_exposure,
            bgl_depth_pyramid_seed,
            bgl_depth_pyramid_down,
            bgl_dof,
            bgl_flares,
            bgl_decal,
            bgl_fog_scatter,
            bgl_fog_apply,
            bgl_ssr,
            bgl_ssr_acc,
            bgl_cas,
            bgl_dlaa,
            bgl_smaa_weights,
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
            bgl_probe_prefilter,
            bgl_pt,
            bgl_pt_filter,
            bgl_pt_post,
            bgl_indirect_apply,
            bgl_glass,
            bgl_glass_sg,
            bgl_particles,
            bgl_fade,
            bgl_surface_flash,
            bgl_outline_edge,
            bgl_tessellate,
            ..
        } = layouts;
        let FramePipelines {
            shadow_pipeline,
            shadow_skinned_pipeline,
            shadow_point_pipeline,
            shadow_point_skinned_pipeline,
            shadow_sg_default_pipeline,
            shadow_sg_default_skinned_pipeline,
            shadow_sg_default_point_pipeline,
            shadow_sg_default_point_skinned_pipeline,
            gbuffer_pipeline,
            gbuffer_skinned_pipeline,
            prepass_pipeline,
            prepass_skinned_pipeline,
            occlusion_prepass_pipeline,
            occlusion_prepass_skinned_pipeline,
            gbuffer_fill_pipeline,
            gbuffer_fill_skinned_pipeline,
            forward_lit_pipeline,
            forward_lit_skinned_pipeline,
            planar_lit_pipeline,
            planar_lit_skinned_pipeline,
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
            prelit_light_pipeline,
            sky_pipeline,
            probe_sky_pipeline,
            env_spec_pipeline,
            env_spec_brdf_pipeline,
            composite_pipeline,
            blit_pipeline,
            ui_pipeline,
            gtao_main_pipeline,
            gtao_denoise_pipeline,
            gtao_denoise_final_pipeline,
            sao_pipeline,
            sao_blur_v_pipeline,
            sao_blur_h_pipeline,
            taa_pipeline,
            bloom_down0_pipeline,
            bloom_down_pipeline,
            bloom_up_pipeline,
            dof_pipeline,
            dlaa_edge_pipeline,
            dlaa_fuse_pipeline,
            smaa_edge_pipeline,
            smaa_weights_pipeline,
            smaa_blend_pipeline,
            flares_pipeline,
            decal_pipeline,
            fog_apply_pipeline,
            ssr_pipeline,
            ssr_acc_pipeline,
            cas_pipeline,
            shadow_blur_pipeline_h,
            shadow_blur_pipeline_v,
            shadow_march_pipeline,
            shadow_taa_pipeline,
            indirect_apply_pipeline,
            scene_color_copy_pipeline,
            mip_blit_pipeline,
            planar_mip_blit_pipeline,
            glass_pipeline,
            planar_glass_pipeline,
            glass_motion_pipeline,
            glass_deform_motion_pipeline,
            glass_deform_motion_reset_pipeline,
            glass_depth_pipeline,
            particle_pipeline,
            particle_depth_pipeline,
            particle_merged_depth_pipeline,
            particle_motion_pipeline,
            particle_depth_motion_pipeline,
            particle_hashed_pipeline,
            particle_distortion_pipeline,
            particle_shadow_pipeline,
            particle_shadow_point_pipeline,
            easu_pipeline,
            rcas_pipeline,
            downsample_pipeline,
            gi_world_trace_pipeline,
            gi_trace_pipeline,
            gi_directional_trace_pipeline,
            gi_apply_pipeline,
            cull_pipeline,
            cull_late_pipeline,
            graph_early_pipeline,
            graph_final_pipeline,
            shadow_cull_pipeline,
            exposure_pipeline,
            depth_pyramid_seed_pipeline,
            depth_pyramid_down_pipeline,
            fog_scatter_pipeline,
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
            tessellate_pipeline,
        } = pipelines;
        let FrameBuffers {
            planar_frame_group,
            planar_frame_buffer,
            frame_buffer,
            lights_buffer,
            post_params_buffer,
            fog_volumes_buffer,
            fog_params_buffer,
            exposure_buffer,
            cluster_buffer,
            planar_cluster_buffer,
            gi_proxy_buffer,
            skin_palette_buffer,
            prev_skin_palette_buffer,
            sg_surface_params_buffer,
            sg_material_params_buffer,
            instances_buffer,
            graph_params_buffer,
            cull_buffer,
            ssr_miss_buffer,
            particle_buffer,
            particle_params_buffer,
            particle_vertex_buffer,
            ui_atlas_tex,
            ui_atlas_view,
            ui_sampler,
            ui_group,
            ui_vertex_buffer,
            ui_index_buffer,
            pt_accum_a,
            pt_accum_b,
            pt_sq_a,
            pt_sq_b,
            pt_sample,
            pt_filter_a,
            pt_filter_b,
            pt_filter_params,
            material_sampler,
            material_sampler_clamp,
            sg_preset_samplers,
            frame_group,
            cloud_shadow_view,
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
            shadow_sg_vp_groups,
            shadow_cull_buffer,
            shadow_volume_vps,
            shadow_cull_group,
            point_face_vp_buffer,
            point_face_ids,
            point_face_vp_groups,
            decal_storage,
            probe_meta_buffer,
            probe_sh_buffer,
            tess_params_buffer,
        } = buffers;
        // Reflection-пробы (Этап 4 плана «аналог HDRP»): шесть кадровых
        // uniform'ов граней захвата и их группы (тот же набор, что у
        // frame_group, с буфером грани в b0; пересборка при росте
        // библиотеки текстур — рядом с frame_group в ensure_textures).
        let probe_frame_buffers: Vec<Buffer> = (0..6)
            .map(|_| uniform_buffer(device, "probe frame uniform", FRAME_UNIFORM_SIZE))
            .collect();
        let probe_frame_groups: Vec<BindGroup> = probe_frame_buffers
            .iter()
            .map(|buf| {
                Self::build_frame_group(
                    &cloud_shadow_view,
                    device,
                    &bgl_frame,
                    buf,
                    &lights_buffer,
                    &cluster_buffer,
                    &material_sampler,
                    &post_params_buffer,
                    &material_sampler_clamp,
                    &gpu_texture_descriptors,
                )
            })
            .collect();
        // Вспышка поверхности: uniform (модель+цвет) с постоянной группой;
        // вершины льются в surface_flash_vertex_buffer из render().
        let surface_flash_uniform_buffer = uniform_buffer(device, "surface flash uniform", 80);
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
            smaa_weights_group,
            glass_sg_group,
            planar_fwd_group,
        } = groups;
        let sss_diffusion = SssDiffusion::new(device, &bgl_frame, &bgl_light, &rt);
        let contact_shadows = ContactShadows::new(
            device,
            &bgl_frame,
            &bgl_frame_compute,
            native_rt.as_ref().map(|native| &native.layout),
            &rt,
            &blue_noise_view,
            &gi_proxy_buffer,
        );

        // Тени зеркала (Э4): vp-группы каскадов — по шаблону теневых
        // (bgl_shadow_vp) над собственными sel/list (CPU-заполнение,
        // prepare) + общие материальный массив/время/blue-noise. Рост
        // буферов — ensure_planar_shadow_capacity (пересобирает и группы).
        let planar_shadow_vp_groups: [BindGroup; PLANAR_SHADOW_CASCADES] =
            std::array::from_fn(|cascade| {
                Self::build_shadow_vp_group(
                    device,
                    &bgl_shadow_vp,
                    &planar_shadow_vp_buffer,
                    cascade as u64 * UNIFORM_SLOT_BYTES,
                    &planar_shadow_sel,
                    &planar_shadow_list,
                    &material_sampler,
                    &shadow_time_buffer,
                    &blue_noise_view,
                    SHADOW_LIST_CAP,
                    cascade,
                    &gpu_texture_descriptors,
                )
            });
        // Мип-цепочка зеркала (Э5): группы даунсэмпла (l → l+1), лейаут
        // bgl_blit общий с экранными цепочками; пересборка в
        // ensure_planar_size вместе с таргетом.
        let planar_reflect_mip_groups = Self::build_planar_mip_groups(
            device,
            &bgl_blit,
            &linear_sampler,
            &rt.overlay,
            &rt.ui_overlay,
            &planar_reflect_mips,
        );
        // Э6 (стекло в зеркале): копия planar[0] → planar_scene и
        // «зеркально-безопасная» glass-группа (scene_color/gi_applied =
        // копия зеркала, depth = глубина зеркала, feedback-защита b7/b8).
        let planar_copy_group = Self::build_planar_copy_group(
            device,
            &bgl_blit,
            &planar_reflect_mips[0],
            &linear_sampler,
            &rt.overlay,
            &rt.ui_overlay,
        );
        // Группа flip-блита грани проб: тот же bgl_blit (b0/b1 — свой
        // временный таргет и сэмплер; оверлеи биндятся формально, как у
        // planar-копии), таргет блита меняется per face — вью вне группы.
        let probe_blit_group = Self::build_planar_copy_group(
            device,
            &bgl_blit,
            &probe_tmp_view,
            &linear_sampler,
            &rt.overlay,
            &rt.ui_overlay,
        );
        let planar_glass_group = Self::build_planar_glass_group(
            device,
            &bgl_glass,
            &instances_buffer,
            &cull_buffer,
            &planar_scene_view,
            &planar_reflect_depth,
            &linear_sampler,
            &planar_zero_params_buffer,
            &planar_white_array,
            &sky_env_view,
        );
        // Световой набор захвата проб: как зеркальный (белая 1×1 вместо
        // экранных буферов), но с МАИН-атласом солнца (своего мини-CSM у
        // проб нет — солнце в пробе без теней, гейт зеркального uniform);
        // пересборка рядом с planar_fwd_group (смена атласа теней).
        let probe_fwd_group = Self::build_planar_fwd_group(
            device,
            &bgl_forward_light,
            &linear_sampler,
            &comparison_sampler,
            &planar_white_view,
            &point_shadow_atlas_view,
            &shadow_atlas_view,
            &probe_meta_buffer,
            &probe_sh_buffer,
            &env_spec_view,
            &brdf_lut_view,
            "probe fwd light group",
        );
        // Группы конволюции по слотам (вью фиксированы — собираются разом).
        let probe_prefilter_groups: Vec<BindGroup> = (0..crate::snapshot::MAX_REFLECTION_PROBES)
            .map(|slot| {
                let base = slot * (PROBE_CUBE_MIPS as usize - 1);
                Self::build_probe_prefilter_group(
                    device,
                    &bgl_probe_prefilter,
                    &probe_prefilter_src[slot],
                    &linear_sampler,
                    &probe_prefilter_dst[base..base + (PROBE_CUBE_MIPS as usize - 1)],
                )
            })
            .collect();

        // Группа бейка спекулярного IBL: источник — 1×1 плейсхолдер неба;
        // первый prepare пересоберёт её через ensure_sky_env (тот же вью,
        // что у sky-группы, — инвариант sky_env_binding).
        let neutral_air = crate::passes::atmosphere::neutral(device, &fog_apply_pipeline);
        let sky_miss_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("selected sky for compute misses"),
            entries: &sky_layout(ShaderStages::COMPUTE),
        });
        let sky_miss_group =
            Self::build_sky_miss_group(device, &sky_miss_layout, &sky_env_view, &linear_sampler);
        let env_spec_group = Self::build_env_spec_group(
            device,
            &bgl_env_spec,
            &sky_env_view,
            &linear_sampler,
            &env_spec_mip_views,
            &brdf_lut_view,
        );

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

        let bgl_sg_forward_vgsf = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl SG forward VGSF"),
            entries: &bgl_sg_forward_vgsf_entries(),
        });

        let ssr_miss_dispatch = super::ssr_miss_dispatch::SsrMissDispatch::new(
            device,
            &rt.ssr_miss,
            &ssr_miss_buffer,
            ssr_indirect,
        );
        let hybrid_default =
            super::hybrid_material::HybridMaterial::stock(device, &bgl_frame, &bgl_glass);
        let mut result = Self {
            bgl_frame,
            bgl_geometry,
            bgl_geometry_sg,
            bgl_cull_compute,
            foliage_gpu: crate::foliage::FoliageGpuStorage::new_with_shadow(
                device,
                &shadow_cull_pipeline,
            ),
            bgl_light,
            bgl_forward_light,
            bgl_forward_late_light,
            normals_mode,
            rt_size_generation: 0,
            rt_shared_generation: 0,
            advanced_post: Default::default(),
            local_graph_mix: None,
            bgl_sky,
            bgl_env_spec,
            bgl_composite,
            bgl_bloom,
            bgl_exposure,
            bgl_depth_pyramid_seed,
            bgl_depth_pyramid_down,
            bgl_dof,
            bgl_flares,
            bgl_blit,
            bgl_ui,
            bgl_sg_post,
            bgl_frame_compute,
            bgl_gtao_main,
            bgl_gtao_denoise,
            bgl_sg_compute,
            bgl_taa,
            bgl_sao,
            bgl_sao_blur,
            bgl_decal,
            bgl_fog_scatter,
            bgl_fog_apply,
            bgl_ssr,
            bgl_ssr_acc,
            bgl_gi_trace,
            bgl_gi_apply,
            bgl_sg_screen_indirect,
            bgl_sg_forward_vgsf,
            bgl_cas,
            bgl_dlaa,
            bgl_smaa_weights,
            bgl_smaa_blend,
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
            bgl_fade,
            bgl_tessellate,
            shadow_pipeline,
            shadow_skinned_pipeline,
            gbuffer_pipeline,
            gbuffer_skinned_pipeline,
            prepass_pipeline,
            prepass_skinned_pipeline,
            occlusion_prepass_pipeline,
            occlusion_prepass_skinned_pipeline,
            gbuffer_fill_pipeline,
            gbuffer_fill_skinned_pipeline,
            forward_lit_pipeline,
            forward_lit_skinned_pipeline,
            planar_lit_pipeline,
            planar_lit_skinned_pipeline,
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
            prelit_light_pipeline,
            sss_diffusion,
            contact_shadows,
            sg_free_light: None,
            sg_free_light_size: (0, 0),
            sg_free_compute: Vec::new(),
            sg_free_compute_size: (0, 0),
            sky_pipeline,
            probe_sky_pipeline,
            env_spec_pipeline,
            env_spec_brdf_pipeline,
            composite_pipeline,
            bloom_down0_pipeline,
            bloom_down_pipeline,
            bloom_up_pipeline,
            exposure_pipeline,
            depth_pyramid_seed_pipeline,
            depth_pyramid_down_pipeline,
            dof_pipeline,
            dlaa_edge_pipeline,
            dlaa_fuse_pipeline,
            smaa_edge_pipeline,
            smaa_weights_pipeline,
            smaa_blend_pipeline,
            flares_pipeline,
            blit_pipeline,
            ui_pipeline,
            gtao_main_pipeline,
            gtao_denoise_pipeline,
            gtao_denoise_final_pipeline,
            sao_pipeline,
            sao_blur_v_pipeline,
            sao_blur_h_pipeline,
            taa_pipeline,
            decal_pipeline,
            fog_scatter_pipeline,
            fog_apply_pipeline,
            ssr_pipeline,
            ssr_acc_pipeline,
            gi_world_trace_pipeline,
            gi_trace_pipeline,
            gi_directional_trace_pipeline,
            gi_apply_pipeline,
            cas_pipeline,
            late_dispatch_buffer: device.create_buffer(&BufferDescriptor {
                label: Some("occlusion late dispatch"),
                size: 12,
                usage: BufferUsages::INDIRECT | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            frame_has_sided_pbr: false,
            frame_disable_sided_pbr: false,
            frame_two_phase: false,
            frame_planar_shadow_cascades: 0,
            planar_updates: Default::default(),
            planar_resident_sizes: [None; crate::snapshot::MAX_PLANAR_CAPTURES],
            planar_frame_params: [[0.;24]; crate::snapshot::MAX_PLANAR_CAPTURES],
            planar_resolved: Default::default(),
            planar_frame_sizes: [None; crate::snapshot::MAX_PLANAR_CAPTURES],
            planar_slot_upload: std::array::from_fn(|_| None),
            planar_slot_shadows: [0; crate::snapshot::MAX_PLANAR_CAPTURES],
            planar_slot_glass: std::array::from_fn(|_| Vec::new()),
            planar_capture_scheduled: false,
            planar_clear_clusters: false,
            frame_history_hiz_scheduled: false,
            forward_exact_depth_enabled: RuntimeKey::ForwardExactDepth.enabled(),
            forward_fill_reuse_enabled: RuntimeKey::ForwardFillReuse.enabled(),
            frame_forward_fill_reuse: false,
            frame_forward_depth_matched: false,
            frame_forward_sss_valid: false,
            cull_pipeline,
            cull_late_pipeline,
            graph_early_pipeline,
            graph_final_pipeline,
            shadow_cull_pipeline,
            easu_pipeline,
            rcas_pipeline,
            downsample_pipeline,
            shadow_blur_pipeline_h,
            shadow_blur_pipeline_v,
            shadow_march_pipeline,
            shadow_taa_pipeline,
            ssr_fallback_pipeline,
            pt_trace_pipeline,
            wavefront: crate::raytracing::wavefront::WavefrontRuntime::new(device),
            webray_profile: crate::raytracing::webray_profile::Runtime::new(device),
            pt_resolve_pipeline,
            pt_filter_pipeline,
            pt_post_pipeline,
            indirect_apply_pipeline,
            hybrid_default,
            glass_pipeline,
            planar_glass_pipeline,
            glass_motion_pipeline,
            glass_deform_motion_pipeline,
            glass_deform_motion_reset_pipeline,
            glass_depth_pipeline,
            scene_color_copy_pipeline,
            mip_blit_pipeline,
            planar_mip_blit_pipeline,
            particle_pipeline,
            particle_depth_pipeline,
            particle_merged_depth_pipeline,
            particle_motion_pipeline,
            particle_depth_motion_pipeline,
            particle_hashed_pipeline,
            particle_distortion_pipeline,
            particle_shadow_pipeline,
            particle_shadow_point_pipeline,
            tessellate_pipeline,
            frame_buffer,
            lights_buffer,
            post_params_buffer,
            fog_volumes_buffer,
            fog_params_buffer,
            exposure_buffer,
            cluster_buffer,
            planar_cluster_buffer,
            gi_proxy_buffer,
            planar_clusters_had_lights: false,
            gi_proxy_capacity: GI_PROXY_BUFFER_SIZE,
            terrain_sdf_published: false,
            ssrtgi_hybrid: Default::default(),
            ssrtgi_miss_queue: Default::default(),
            probe_meta_buffer,
            probe_sh_buffer,
            probe_sh_capacity: PROBE_SH_INITIAL,
            skin_palette_buffer,
            prev_skin_palette_buffer,
            skin_underused_frames: [0; 2],
            skin_slot_limit: {
                let limits = device.limits();
                limits
                    .max_buffer_size
                    .min(u64::from(limits.max_storage_buffer_binding_size))
                    / 64
            },
            skin_budget_bypassed: false,
            sg_surface_params_buffer,
            sg_surface_params_blocks: 1,
            sg_surface_params_block_bytes: 16,
            sg_material_params_buffer,
            sg_material_params_blocks: 1,
            sg_material_params_block_bytes: 16,
            instances_buffer,
            instance_capacity: INITIAL_INSTANCE_CAPACITY as u64,
            cull_buffer,
            tess_params_buffer,
            tess_params_capacity: INITIAL_MESH_CAPACITY,
            tess_states: HashMap::new(),
            tess_prepared_for_rt: false,
            native_rt,
            occl_counters,
            occl_stats_buffer,
            occl_flags,
            occl_params_buffer,
            particle_buffer,
            particle_capacity: PARTICLE_INITIAL_CAPACITY,
            particle_params_buffer,
            particle_vertex_buffer,
            ui_atlas_tex,
            ui_atlas_view,
            ui_sampler,
            ui_group,
            ui_vertex_buffer,
            ui_index_buffer,
            ssr_miss_buffer,
            ssr_miss_dispatch,
            pt_accum_a,
            pt_accum_b,
            pt_sq_a,
            pt_sq_b,
            pt_filter_a,
            pt_filter_b,
            pt_filter_params,
            transport_publisher: super::transport_links::Publisher::new(device, &pt_sample, size),
            pt_sample,
            frame_group,
            post_groups,
            dlaa_edge_group,
            dlaa_fuse_group,
            smaa_edge_group,
            smaa_blend_group,
            smaa_weights_group,
            material_sampler,
            material_sampler_clamp,
            sg_preset_samplers,
            sky_env_tex,
            sky_env_view,
            sky_env_key: None,
            fog_noise_tex,
            fog_noise_view,
            fog_noise_placeholder_view,
            fog_noise_key: 0,
            fog_fields,
            sg_env_tex,
            sg_env_view,
            blue_noise_tex,
            blue_noise_view,
            blue_noise_uploaded: false,
            gi_stbn_tex,
            gi_stbn_view,
            gi_stbn_uploaded: false,
            sg_env_keys: [0; crate::textures::SG_ENV_LAYERS],
            sg_env_zeroed: false,
            sky_bake_tex: None,
            sky_bake_view: None,
            sky_group_bake: false,
            env_spec_tex,
            env_spec_view,
            env_spec_mip_views,
            brdf_lut_tex,
            brdf_lut_view,
            env_spec_group,
            env_spec_hash: None,
            brdf_lut_ready: false,
            sky_bake_hash: None,
            atmosphere: None,
            cloud_thickness: None,
            clouds: None,
            cloud_shadow: None,
            neutral_air,
            sky_miss_layout,
            sky_miss_group,
            pt_cloud_time: None,
            celestial_extinction: Default::default(),
            last_celestial: Some([[0.; 4]; crate::celestial::SKY_OPTICS_ROWS]),
            sky_plan: Default::default(),
            indirect_frame_sky: None,
            planar_reflect_tex,
            planar_reflect_view,
            planar_white_array,
            planar_sample_view,
            // Debug remains black until at least one plane has a publishable capture.
            planar_debug_slot: super::planar_targets::NO_DEBUG_SLOT,
            planar_debug_black,
            planar_target_layout: [None; crate::snapshot::MAX_PLANAR_CAPTURES],
            planar_scratch_resident: false,
            planar_publication_generation: 0,
            planar_extra_targets: [None, None, None],
            planar_output_array: None,
            planar_reflect_mips,
            planar_reflect_mip_groups,
            planar_scene_tex,
            planar_scene_view,
            planar_copy_group,
            planar_glass_group,
            planar_glass_draws: Vec::new(),
            planar_reflect_depth,
            planar_size,
            planar_shadow_atlas,
            planar_shadow_atlas_view,
            planar_shadow_vp_buffer,
            planar_shadow_vp_groups,
            planar_shadow_sel,
            planar_shadow_list,
            planar_shadow_args,
            planar_shadow_mesh_capacity: 1,
            planar_frame_buffer,
            planar_frame_group,
            planar_white_tex,
            planar_white_view,
            planar_fwd_group,
            planar_params_buffer,
            planar_zero_params_buffer,
            ssr_acc_params,
            probe_cube_tex,
            probe_cube_view,
            probe_zero_cube_tex,
            probe_zero_cube_view,
            probe_zero_params_buffer,
            probe_depth,
            probe_tmp_tex,
            probe_tmp_view,
            probe_blit_pipeline,
            probe_blit_group,
            probe_face_views,
            probe_prefilter_src,
            probe_prefilter_dst,
            probe_prefilter_groups,
            probe_prefilter_pipeline,
            probe_params_buffer,
            probe_frame_buffers,
            probe_frame_groups,
            probe_fwd_group,
            probe_capture_slot,
            probe_base: None,
            planar_cull: None,
            material_data_tex_version: 0,
            physical_texture_pools: PhysicalTexturePools::default(),
            gpu_texture_descriptors,
            cloud_shadow_view,
            frame_group_compute,
            geometry_group,
            geometry_sg_group,
            planar_geometry_sg_group,
            capture_geometry_sg_group,
            glass_sg_group,
            graph_params_buffer,
            cull_group,
            shadow_cull_group,
            shadow_cull_buffer,
            cull_capacity: INITIAL_MESH_CAPACITY,
            graph_draw_capacity: GraphDrawCapacity::default(),
            shadow_cull_capacity: INITIAL_MESH_CAPACITY,
            shadow_cull_slot_capacity: INITIAL_SHADOW_SLOT_CAPACITY,
            shadow_cull_list_capacity: INITIAL_SHADOW_LIST_WORDS,
            shadow_cull_binding_words: SHADOW_LIST_CAP,
            shadow_slot_lod: Vec::new(),
            shadow_volume_vps,
            point_face_vp_buffer,
            point_face_ids,
            point_face_vp_groups,
            shadow_point_pipeline,
            shadow_point_skinned_pipeline,
            shadow_sg_default_pipeline,
            shadow_sg_default_skinned_pipeline,
            shadow_sg_default_point_pipeline,
            shadow_sg_default_point_skinned_pipeline,
            frame_mesh_count: 0,
            frame_cull_offsets: Vec::new(),
            frame_cull_counts: Vec::new(),
            frame_shadow_slots: Vec::new(),
            frame_shadow_list_prefix: Vec::new(),
            frame_shadow_draw_pairs: Vec::new(),
            frame_shadow_total: 0,
            surface_variants: Vec::new(),
            surface_variant_of: HashMap::new(),
            volume_runtime,
            decal_graph_pipeline: None,
            decal_graph_key: Vec::new(),
            material_pass_variants: Vec::new(),
            material_pass_variant_of: HashMap::new(),
            material_pass_cache_key: None,
            material_pass_groups: Vec::new(),
            material_targets: HashMap::new(),
            material_pass_draws: Vec::new(),
            particle_variants: Vec::new(),
            graphics_cache: shaders.graphics_cache.clone(),
            variant_hashes: HashMap::new(),
            graph_draws: Vec::new(),
            glass_graph_draws: Vec::new(),
            frame_transparency_oit: false,
            oit_hdr_mips: crate::passes::forward::hdr_mips::OitHdrMips::new(
                RuntimeKey::OitDeferHdrMips.enabled(),
            ),
            hybrid: Default::default(),
            forward_graph_draws: Vec::new(),
            shadow_graph_draws: Vec::new(),
            shadow_graph_volume_mask: Vec::new(),
            bgl_shadow_vp,
            bgl_shadow_sg_vp,
            bgl_shadow_sg_geom,
            bgl_shadow_cull,
            decal_storage,
            shadow_vp_buffers,
            shadow_time_buffer,
            shadow_mesh_ids,
            shadow_vp_groups,
            shadow_sg_vp_groups,
            shadow_sg_geom_group,
            shadow_atlas,
            shadow_atlas_view,
            fog_volume_a,
            fog_volume_view_a,
            fog_volume_b,
            fog_volume_view_b,
            fog_grid,
            point_shadow_atlas_view,
            meshes,
            deformable_gpu: crate::deformable_gpu::DeformableGpuBridge::new(device),
            mesh_gens,
            mesh_geometry_fingerprints,
            gpu_intern_candidates,
            linear_sampler,
            comparison_sampler,
            sg_user_white: HashMap::new(),
            smaa_area_lut: None,
            smaa_search_lut: None,
            smaa_nearest_sampler: None,
            sg_user_textures: HashMap::new(),
            rt,
            ui_overlay_content: false,
            groups,
            target_format,
        };
        result.rebuild_ui_group(device);
        result
    }

    /// Лейауты бинд-групп кадра: статичные дескрипторы, общие для всех
    /// пайплайнов и групп (device нужен только на create_bind_group_layout).
    pub(crate) fn create_layouts(device: &Device) -> FrameLayouts {
        // --- Лейауты -----------------------------------------------------
        let mut frame_entries = bgl_frame_entries();
        if texture_descriptor_table::supports_native_material_sampling(device) {
            frame_entries.extend(texture_descriptor_table::native_material_layout_entries(
                device, 8,
            ));
        }
        let bgl_frame = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl frame"),
            entries: &frame_entries,
        });

        // Тот же Frame-uniform для compute-стадий (fog scatter).
        let mut compute_entries = bgl_frame_compute_entries();
        if texture_descriptor_table::supports_native_material_sampling(device) {
            let mut pools = texture_descriptor_table::native_material_layout_entries(device, 8);
            for entry in &mut pools {
                entry.visibility = wgpu::ShaderStages::COMPUTE;
            }
            compute_entries.extend(pools);
        }
        let bgl_frame_compute = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl frame compute"),
            entries: &compute_entries,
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

        let mut shadow_vp_entries = bgl_shadow_vp_entries();
        if texture_descriptor_table::supports_native_material_sampling(device) {
            shadow_vp_entries.extend(texture_descriptor_table::native_material_layout_entries(
                device, 16,
            ));
        }
        let bgl_shadow_vp = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow vp"),
            entries: &shadow_vp_entries,
        });

        // Теневой SG-пайплайн (per-графный срез альфы): vp-группа +
        // контекст поверхности (frame/огни/data/clamp) и geometry_sg без
        // теневого атласа (таргет пасса — биндинг дал бы feedback-ошибку).
        let mut shadow_sg_vp_entries = bgl_shadow_sg_vp_entries();
        if texture_descriptor_table::supports_native_material_sampling(device) {
            shadow_sg_vp_entries.extend(texture_descriptor_table::native_material_layout_entries(
                device, 16,
            ));
        }
        let bgl_shadow_sg_vp = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow sg vp"),
            entries: &shadow_sg_vp_entries,
        });
        let bgl_shadow_sg_geom = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow sg geom"),
            entries: &bgl_shadow_sg_geom_entries(),
        });

        let bgl_shadow_cull = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl shadow cull"),
            entries: &bgl_shadow_cull_entries(),
        });

        let bgl_light = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl light pass"),
            entries: &bgl_light_entries(),
        });

        // Световой набор forward-пасса (b5..b12, без gbuffer/атласа CSM).
        let bgl_forward_light = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl forward light"),
            entries: &bgl_forward_light_entries(),
        });
        let bgl_forward_late_light = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl forward late light"),
            entries: &bgl_forward_late_light_entries(),
        });

        let bgl_sky = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl sky"),
            entries: &bgl_sky_entries(),
        });

        // Бейк спекулярного IBL (env_spec_bake.wgsl): env-источник +
        // сэмплер, мипы кубмапы storage, BRDF LUT storage.
        let bgl_env_spec = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl env spec"),
            entries: &bgl_env_spec_entries(),
        });

        let bgl_composite = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl composite"),
            entries: &bgl_composite_entries(),
        });

        let bgl_blit = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl blit"),
            entries: &bgl_blit_entries(),
        });
        // Игровой UI (Этап 1, docs/ui.md): атлас + сэмплер пасса ui_overlay.
        let bgl_ui = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl ui"),
            entries: &bgl_ui_entries(),
        });

        // Шейдер-графы (SG4): входы пост-пасса — цвет, глубина, сэмплер,
        // альбедо-массив (зеркалит shaders/post_graph.wgsl).
        let mut sg_post_entries = bgl_sg_post_entries();
        if texture_descriptor_table::supports_native_material_sampling(device) {
            sg_post_entries.extend(texture_descriptor_table::native_material_layout_entries(
                device, 7,
            ));
        }
        let bgl_sg_post = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl sg post"),
            entries: &sg_post_entries,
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

        // SAO (второй AO поверх GTAO): расчёт (глубина) и блюр (сэмплер +
        // вход) — два лейаута: sao-пасс пишет sao_a, который читает блюр,
        // общая текстура в одном пассе конфликтовала бы по usage.
        let bgl_sao = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl sao"),
            entries: &bgl_sao_entries(),
        });
        let bgl_sao_blur = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl sao blur"),
            entries: &bgl_sao_blur_entries(),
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

        let fog_slots = fog_sampled_textures();
        let texture_limit = device.limits().max_sampled_textures_per_shader_stage;
        log::info!("Froxel fog: {fog_slots}/{texture_limit} sampled textures per compute stage (4 baked volumes)");
        debug_assert!(
            fog_slots <= texture_limit,
            "froxel textures exceed device limit"
        );
        let bgl_fog_scatter = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl fog scatter"),
            entries: &bgl_fog_scatter_entries(),
        });

        let bgl_fog_apply = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl fog apply"),
            entries: &bgl_fog_apply_entries(),
        });

        // Тесселяция (compute): источник/результат + текстура высот + параметры.
        let mut tess_entries = bgl_tessellate_entries();
        if texture_descriptor_table::supports_native_material_sampling(device) {
            tess_entries.extend(
                texture_descriptor_table::native_material_layout_entries(device, 8)
                    .into_iter()
                    .map(|mut entry| {
                        entry.visibility = wgpu::ShaderStages::COMPUTE;
                        entry
                    }),
            );
        }
        let bgl_tessellate = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl tessellate"),
            entries: &tess_entries,
        });

        let bgl_ssr = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl ssr"),
            entries: &bgl_ssr_entries(),
        });

        let bgl_ssr_acc = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl ssr accumulate"),
            entries: &bgl_ssr_acc_entries(),
        });

        // Конволюция reflection-проб (Этап 4 плана «аналог HDRP»).
        let bgl_probe_prefilter = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl probe prefilter"),
            entries: &bgl_probe_prefilter_entries(),
        });

        let bgl_cas = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl cas"),
            entries: &bgl_cas_entries(),
        });

        // DLAA (порт GShade DLAA.fx): общий для edge/fuse — цвет + сэмплер.
        let bgl_dlaa = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl dlaa"),
            entries: &bgl_dlaa_entries(),
        });

        // SMAA 1x (порт SMAA.h v2.8): веса (edges + area/search LUT + 2
        // сэмплера) и финальный бленд (цвет + веса + сэмплер). Edge-пасс
        // переиспользует bgl_dlaa.
        let bgl_smaa_weights = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl smaa weights"),
            entries: &bgl_smaa_weights_entries(),
        });
        let bgl_smaa_blend = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl smaa blend"),
            entries: &bgl_smaa_blend_entries(),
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

        // Поздний custom-indirect проход (стадия custom_indirect): группа 3
        // late-пайплайна surface-графов с экранными GI/SSR-нодами.
        let bgl_sg_screen_indirect = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl sg screen indirect"),
            entries: &bgl_sg_screen_indirect_entries(),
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

        // Mesh blend (depth fade): копия prepass-глубины без fade-инстансов —
        // единственный вход, группа одна на кадр (пересборка при ресайзе).
        let bgl_fade = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("bgl fade"),
            entries: &bgl_fade_entries(),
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
            bgl_native_rt: crate::raytracing::hardware::LiveHardwareScene::layout(device),
            bgl_frame,
            bgl_frame_compute,
            bgl_geometry,
            bgl_geometry_sg,
            bgl_cull_compute,
            bgl_shadow_vp,
            bgl_shadow_sg_vp,
            bgl_shadow_sg_geom,
            bgl_shadow_cull,
            bgl_light,
            bgl_forward_light,
            bgl_forward_late_light,
            bgl_sky,
            bgl_env_spec,
            bgl_composite,
            bgl_blit,
            bgl_ui,
            bgl_sg_post,
            bgl_gtao_main,
            bgl_gtao_denoise,
            bgl_sg_compute,
            bgl_taa,
            bgl_bloom,
            bgl_sao,
            bgl_sao_blur,
            bgl_exposure,
            bgl_depth_pyramid_seed,
            bgl_depth_pyramid_down,
            bgl_dof,
            bgl_flares,
            bgl_decal,
            bgl_fog_scatter,
            bgl_fog_apply,
            bgl_ssr,
            bgl_ssr_acc,
            bgl_cas,
            bgl_dlaa,
            bgl_smaa_weights,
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
            bgl_probe_prefilter,
            bgl_pt,
            bgl_pt_filter,
            bgl_pt_post,
            bgl_indirect_apply,
            bgl_glass,
            bgl_glass_sg,
            bgl_particles,
            bgl_fade,
            bgl_surface_flash,
            bgl_outline_edge,
            bgl_tessellate,
        }
    }

    /// Модули шейдеров кадра: WGSL грузится include_str! и компилируется
    /// разом на старте — ошибки валидации видны до первого кадра.
    pub(crate) fn create_shaders(
        device: &Device,
        graphics_cache: super::ray_cache::GraphicsPipelineCache,
    ) -> FrameShaders {
        let mesh_shader = shader(
            device,
            "mesh.wgsl",
            concat!(
                include_str!("../../../../shaders/mesh.wgsl"),
                "\n",
                include_str!("../../../../shaders/occlusion_depth.wgsl")
            ),
        );
        let mesh_forward_shader = shader(
            device,
            "mesh_forward.wgsl",
            concat!(
                include_str!("../../../../shaders/mesh_forward.wgsl"),
                "\n",
                include_str!("../../../../shaders/pbr_capture.wgsl")
            ),
        );
        let shadow_shader = shader(
            device,
            "shadow.wgsl",
            include_str!("../../../../shaders/shadow.wgsl"),
        );
        let sg_shadow_shader = shader(
            device,
            "sg_shadow.wgsl",
            include_str!("../../../../shaders/sg_shadow.wgsl"),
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
        let ui_shader = shader(
            device,
            "ui.wgsl",
            include_str!("../../../../shaders/ui.wgsl"),
        );
        let gtao_shader = RayShader::new(
            device,
            "gtao.wgsl",
            include_str!("../../../../shaders/gtao.wgsl"),
        );
        let sao_shader = shader(
            device,
            "sao.wgsl",
            include_str!("../../../../shaders/sao.wgsl"),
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
        // A/B-флаги плана «аналог HDRP» (Этап 1 — Hi-Z, Этап 2 — VNDF):
        // подмена констант шейдера на уровне пайплайна. Значение по
        // умолчанию — новый путь; =0 — прежняя форма (паритет картинки).
        let mut ssr_src = include_str!("../../../../shaders/ssr.wgsl").to_string();
        if !RuntimeKey::SsrHiz.enabled() {
            ssr_src = ssr_src.replace(
                "const SSR_HIZ: bool = true;",
                "const SSR_HIZ: bool = false;",
            );
        }
        if !RuntimeKey::SsrVndf.enabled() {
            ssr_src = ssr_src.replace(
                "const SSR_VNDF: bool = true;",
                "const SSR_VNDF: bool = false;",
            );
        }
        let ssr_shader = shader(device, "ssr.wgsl", &ssr_src);
        // Лёгкий пространственный денойз и variance-clamp истории SSR.
        // =0 — прежний temporal-only путь для A/B качества и GPU-замера.
        let mut ssr_acc_src = include_str!("../../../../shaders/ssr_accumulate.wgsl").to_string();
        if !RuntimeKey::SsrSpatial.enabled() {
            let replaced = ssr_acc_src.replace(
                "const SSR_SPATIAL: bool = true;",
                "const SSR_SPATIAL: bool = false;",
            );
            assert!(
                replaced != ssr_acc_src,
                "GRAPHON_SSR_SPATIAL=0: маркер SSR_SPATIAL не найден в ssr_accumulate.wgsl"
            );
            ssr_acc_src = replaced;
        }
        let ssr_acc_shader = shader(device, "ssr_accumulate.wgsl", &ssr_acc_src);
        let probe_prefilter_shader = shader(
            device,
            "probe_prefilter.wgsl",
            include_str!("../../../../shaders/probe_prefilter.wgsl"),
        );
        let probe_face_blit_shader = shader(
            device,
            "probe_face_blit.wgsl",
            include_str!("../../../../shaders/probe_face_blit.wgsl"),
        );
        let cas_shader = shader(
            device,
            "cas.wgsl",
            include_str!("../../../../shaders/cas.wgsl"),
        );
        let gi_trace_shader = RayShader::new(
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
        let dlaa_shader = shader(
            device,
            "dlaa.wgsl",
            include_str!("../../../../shaders/dlaa.wgsl"),
        );
        // Бейк спекулярного IBL: префильтр кубмапы + BRDF LUT (план
        // отражений, Этап 1) — два entry одного модуля.
        let env_spec_shader = shader(
            device,
            "env_spec_bake.wgsl",
            include_str!("../../../../shaders/env_spec_bake.wgsl"),
        );
        let smaa_shader = shader(
            device,
            "smaa.wgsl",
            include_str!("../../../../shaders/smaa.wgsl"),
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
        let mut ssr_fallback_src =
            include_str!("../../../../shaders/ssr_fallback.wgsl").to_string();
        if !RuntimeKey::SsrVndf.enabled() {
            let replaced = ssr_fallback_src.replace(
                "const SSR_VNDF: bool = true;",
                "const SSR_VNDF: bool = false;",
            );
            assert!(
                replaced != ssr_fallback_src,
                "GRAPHON_SSR_VNDF=0: маркер SSR_VNDF не найден в ssr_fallback.wgsl"
            );
            ssr_fallback_src = replaced;
        }
        let ssr_fallback_shader = RayShader::new(device, "ssr_fallback.wgsl", &ssr_fallback_src);
        let pt_source = include_str!("../../../../shaders/pathtrace.wgsl");
        let pt_shader = if super::transport_links::adaptive_enabled() {
            RayShader::new(
                device,
                "pathtrace.wgsl",
                &pt_source.replace(
                    "const PT_ADAPTIVE_GI: bool = false;",
                    "const PT_ADAPTIVE_GI: bool = true;",
                ),
            )
        } else if RuntimeKey::TransportReuse.enabled() {
            RayShader::new(
                device,
                "pathtrace.wgsl",
                &pt_source.replace(
                    "const PT_TRANSPORT_LINKS: bool = false;",
                    "const PT_TRANSPORT_LINKS: bool = true;",
                ),
            )
        } else {
            RayShader::new(device, "pathtrace.wgsl", pt_source)
        };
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
        // Built-in тени частиц (alpha-only depth для CSM/граней точечных).
        let particle_shadow_shader = shader(
            device,
            "particles_shadow.wgsl",
            include_str!("../../../../shaders/particles_shadow.wgsl"),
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
        let tessellate_shader = shader(
            device,
            "tessellate.wgsl",
            include_str!("../../../../shaders/tessellate.wgsl"),
        );
        FrameShaders {
            graphics_cache,
            blit_shader,
            ui_shader,
            bloom_shader,
            cas_shader,
            composite_shader,
            cull_shader,
            shadow_cull_shader,
            decal_shader,
            dlaa_shader,
            env_spec_shader,
            smaa_shader,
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
            mesh_forward_shader,
            mesh_shader,
            outline_shader,
            particle_shader,
            particle_shadow_shader,
            pt_shader,
            shadow_blur_shader,
            shadow_march_shader,
            shadow_shader,
            sg_shadow_shader,
            shadow_taa_shader,
            sky_shader,
            gtao_shader,
            sao_shader,
            ssr_fallback_shader,
            ssr_shader,
            ssr_acc_shader,
            probe_prefilter_shader,
            probe_face_blit_shader,
            taa_shader,
            surface_flash_shader,
            tessellate_shader,
        }
    }

    /// Пайплайны кадра: связывают лейауты с шейдерами; форматы таргетов —
    /// из gbuffer_spec/RenderTargets, расхождение ловит валидатор wgpu.
    /// Пайплайны кадра: связывают лейауты с шейдерами; форматы таргетов —
    /// из gbuffer_spec/RenderTargets, расхождение ловит валидатор wgpu.
    /// Создание сгруппировано по доменам в [`pipelines_*`] (этап R12);
    /// здесь — только сборка [`FramePipelines`].
    pub(crate) fn create_pipelines(
        device: &Device,
        layouts: &FrameLayouts,
        shaders: &FrameShaders,
        target_format: TextureFormat,
        normals_mode: crate::passes::gbuffer::NormalsMode,
        ssr_indirect: bool,
    ) -> FramePipelines {
        let shadow = || ShadowPipelines::create(device, layouts, shaders);
        let geometry = || GeometryPipelines::create(device, layouts, shaders, normals_mode);
        let editor = || EditorPipelines::create(device, layouts, shaders);
        let light = || LightPipelines::create(device, layouts, shaders);
        let post = || PostPipelines::create(device, layouts, shaders, target_format);
        let trace = || TracePipelines::create(device, layouts, shaders, ssr_indirect);
        let (shadow, geometry, editor, light, post, trace) =
            if let Some(pool) = super::startup_compile::pool(device) {
                pool.install(|| {
                    let ((geometry, (shadow, editor)), (light, (post, trace))) = rayon::join(
                        || rayon::join(geometry, || rayon::join(shadow, editor)),
                        || rayon::join(light, || rayon::join(post, trace)),
                    );
                    (shadow, geometry, editor, light, post, trace)
                })
            } else {
                (shadow(), geometry(), editor(), light(), post(), trace())
            };
        // Тесселяция (compute): один диспетч на меш, группа с буферами меша.
        let tessellate_pipeline_layout = pipeline_layout(device, &[Some(&layouts.bgl_tessellate)]);
        let tessellate_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("tessellate"),
            layout: Some(&tessellate_pipeline_layout),
            module: &shaders.tessellate_shader,
            entry_point: Some("cs_tessellate"),
            compilation_options: Default::default(),
            cache: shaders.graphics_cache.get(),
        });
        // Игровой UI (Этап 1, docs/ui.md): квады из атласа (глифы/заливки)
        // с tint; premultiply в fs_ui, бленд ONE/ONE_MINUS_SRC_ALPHA.
        let ui_pipeline_layout = pipeline_layout(device, &[Some(&layouts.bgl_ui)]);
        let ui_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("ui overlay"),
            layout: Some(&ui_pipeline_layout),
            vertex: VertexState {
                module: &shaders.ui_shader,
                entry_point: Some("vs_ui"),
                compilation_options: Default::default(),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: 56,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &[
                        VertexAttribute {
                            offset: 0,
                            shader_location: 0,
                            format: VertexFormat::Float32x2,
                        },
                        VertexAttribute {
                            offset: 8,
                            shader_location: 1,
                            format: VertexFormat::Float32x2,
                        },
                        VertexAttribute {
                            offset: 16,
                            shader_location: 2,
                            format: VertexFormat::Float32x4,
                        },
                        // extra: (msdf-флаг, screen px_range) — волна 3 MSDF.
                        VertexAttribute {
                            offset: 32,
                            shader_location: 3,
                            format: VertexFormat::Float32x2,
                        },
                        VertexAttribute {
                            offset: 40,
                            shader_location: 4,
                            format: VertexFormat::Float32x4,
                        },
                    ],
                })],
            },
            fragment: Some(FragmentState {
                module: &shaders.ui_shader,
                entry_point: Some("fs_ui"),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::Bgra8UnormSrgb,
                    // Premultiply в fs_ui; бленд как у egui-оверлея
                    // (ONE / ONE_MINUS_SRC_ALPHA).
                    blend: Some(BlendState {
                        color: BlendComponent {
                            src_factor: BlendFactor::One,
                            dst_factor: BlendFactor::OneMinusSrcAlpha,
                            operation: BlendOperation::Add,
                        },
                        alpha: BlendComponent {
                            src_factor: BlendFactor::One,
                            dst_factor: BlendFactor::OneMinusSrcAlpha,
                            operation: BlendOperation::Add,
                        },
                    }),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: shaders.graphics_cache.get(),
        });
        FramePipelines {
            shadow_pipeline: shadow.shadow_pipeline,
            shadow_skinned_pipeline: shadow.shadow_skinned_pipeline,
            shadow_point_pipeline: shadow.shadow_point_pipeline,
            shadow_point_skinned_pipeline: shadow.shadow_point_skinned_pipeline,
            shadow_sg_default_pipeline: shadow.shadow_sg_default_pipeline,
            shadow_sg_default_skinned_pipeline: shadow.shadow_sg_default_skinned_pipeline,
            shadow_sg_default_point_pipeline: shadow.shadow_sg_default_point_pipeline,
            shadow_sg_default_point_skinned_pipeline: shadow
                .shadow_sg_default_point_skinned_pipeline,
            gbuffer_pipeline: geometry.gbuffer_pipeline,
            gbuffer_skinned_pipeline: geometry.gbuffer_skinned_pipeline,
            prepass_pipeline: geometry.prepass_pipeline,
            prepass_skinned_pipeline: geometry.prepass_skinned_pipeline,
            occlusion_prepass_pipeline: geometry.occlusion_prepass_pipeline,
            occlusion_prepass_skinned_pipeline: geometry.occlusion_prepass_skinned_pipeline,
            gbuffer_fill_pipeline: geometry.gbuffer_fill_pipeline,
            gbuffer_fill_skinned_pipeline: geometry.gbuffer_fill_skinned_pipeline,
            forward_lit_pipeline: geometry.forward_lit_pipeline,
            forward_lit_skinned_pipeline: geometry.forward_lit_skinned_pipeline,
            planar_lit_pipeline: geometry.planar_lit_pipeline,
            planar_lit_skinned_pipeline: geometry.planar_lit_skinned_pipeline,
            debug_override_pipeline: geometry.debug_override_pipeline,
            debug_override_skinned_pipeline: geometry.debug_override_skinned_pipeline,
            debug_wireframe_pipeline: geometry.debug_wireframe_pipeline,
            debug_wireframe_skinned_pipeline: geometry.debug_wireframe_skinned_pipeline,
            debug_overdraw_pipeline: geometry.debug_overdraw_pipeline,
            debug_overdraw_skinned_pipeline: geometry.debug_overdraw_skinned_pipeline,
            selection_mask_pipeline: editor.selection_mask_pipeline,
            outline_edge_pipeline: editor.outline_edge_pipeline,
            grid_pipeline: editor.grid_pipeline,
            light_pipeline: light.light_pipeline,
            prelit_light_pipeline: light.prelit_light_pipeline,
            sky_pipeline: light.sky_pipeline,
            probe_sky_pipeline: light.probe_sky_pipeline,
            env_spec_pipeline: light.env_spec_pipeline,
            env_spec_brdf_pipeline: light.env_spec_brdf_pipeline,
            composite_pipeline: post.composite_pipeline,
            blit_pipeline: post.blit_pipeline,
            gtao_main_pipeline: light.gtao_main_pipeline,
            gtao_denoise_pipeline: light.gtao_denoise_pipeline,
            gtao_denoise_final_pipeline: light.gtao_denoise_final_pipeline,
            sao_pipeline: light.sao_pipeline,
            sao_blur_v_pipeline: light.sao_blur_v_pipeline,
            sao_blur_h_pipeline: light.sao_blur_h_pipeline,
            taa_pipeline: post.taa_pipeline,
            bloom_down0_pipeline: post.bloom_down0_pipeline,
            bloom_down_pipeline: post.bloom_down_pipeline,
            bloom_up_pipeline: post.bloom_up_pipeline,
            dof_pipeline: post.dof_pipeline,
            dlaa_edge_pipeline: post.dlaa_edge_pipeline,
            dlaa_fuse_pipeline: post.dlaa_fuse_pipeline,
            smaa_edge_pipeline: post.smaa_edge_pipeline,
            smaa_weights_pipeline: post.smaa_weights_pipeline,
            smaa_blend_pipeline: post.smaa_blend_pipeline,
            flares_pipeline: post.flares_pipeline,
            decal_pipeline: geometry.decal_pipeline,
            fog_apply_pipeline: light.fog_apply_pipeline,
            ssr_pipeline: trace.ssr_pipeline,
            ssr_acc_pipeline: trace.ssr_acc_pipeline,
            cas_pipeline: post.cas_pipeline,
            shadow_blur_pipeline_h: shadow.shadow_blur_pipeline_h,
            shadow_blur_pipeline_v: shadow.shadow_blur_pipeline_v,
            shadow_march_pipeline: shadow.shadow_march_pipeline,
            shadow_taa_pipeline: shadow.shadow_taa_pipeline,
            indirect_apply_pipeline: light.indirect_apply_pipeline,
            scene_color_copy_pipeline: light.scene_color_copy_pipeline,
            mip_blit_pipeline: light.mip_blit_pipeline,
            planar_mip_blit_pipeline: light.planar_mip_blit_pipeline,
            glass_pipeline: geometry.glass_pipeline,
            planar_glass_pipeline: geometry.planar_glass_pipeline,
            glass_motion_pipeline: geometry.glass_motion_pipeline,
            glass_deform_motion_pipeline: geometry.glass_deform_motion_pipeline,
            glass_deform_motion_reset_pipeline: geometry.glass_deform_motion_reset_pipeline,
            glass_depth_pipeline: geometry.glass_depth_pipeline,
            particle_pipeline: geometry.particle_pipeline,
            particle_depth_pipeline: geometry.particle_depth_pipeline,
            particle_merged_depth_pipeline: geometry.particle_merged_depth_pipeline,
            particle_motion_pipeline: geometry.particle_motion_pipeline,
            particle_depth_motion_pipeline: geometry.particle_depth_motion_pipeline,
            particle_hashed_pipeline: geometry.particle_hashed_pipeline,
            particle_distortion_pipeline: geometry.particle_distortion_pipeline,
            particle_shadow_pipeline: geometry.particle_shadow_pipeline,
            particle_shadow_point_pipeline: geometry.particle_shadow_point_pipeline,
            easu_pipeline: post.easu_pipeline,
            rcas_pipeline: post.rcas_pipeline,
            downsample_pipeline: post.downsample_pipeline,
            gi_world_trace_pipeline: light.gi_world_trace_pipeline,
            gi_trace_pipeline: light.gi_trace_pipeline,
            gi_directional_trace_pipeline: light.gi_directional_trace_pipeline,
            gi_apply_pipeline: light.gi_apply_pipeline,

            cull_pipeline: trace.cull_pipeline,
            cull_late_pipeline: trace.cull_late_pipeline,
            graph_early_pipeline: trace.graph_early_pipeline,
            graph_final_pipeline: trace.graph_final_pipeline,
            shadow_cull_pipeline: trace.shadow_cull_pipeline,
            exposure_pipeline: post.exposure_pipeline,
            depth_pyramid_seed_pipeline: trace.depth_pyramid_seed_pipeline,
            depth_pyramid_down_pipeline: trace.depth_pyramid_down_pipeline,
            fog_scatter_pipeline: light.fog_scatter_pipeline,
            ssr_fallback_pipeline: trace.ssr_fallback_pipeline,
            pt_trace_pipeline: trace.pt_trace_pipeline,
            pt_resolve_pipeline: trace.pt_resolve_pipeline,
            pt_filter_pipeline: trace.pt_filter_pipeline,
            pt_post_pipeline: trace.pt_post_pipeline,
            grid_vertex_buffer: editor.grid_vertex_buffer,
            grid_vertex_capacity: editor.grid_vertex_capacity,
            surface_flash_pipeline: editor.surface_flash_pipeline,
            surface_flash_vertex_buffer: editor.surface_flash_vertex_buffer,
            surface_flash_vertex_capacity: editor.surface_flash_vertex_capacity,
            tessellate_pipeline,
            ui_pipeline,
        }
    }

    /// Uniform/storage-буферы кадра и их базовые бинд-группы: frame,
    /// geometry, cull, каскады теней, декали.
    pub(crate) fn create_buffers(
        device: &Device,
        layouts: &FrameLayouts,
        size: (u32, u32),
        blue_noise: &TextureView,
        native_descriptors: &GpuTextureDescriptorTable,
    ) -> FrameBuffers {
        let FrameLayouts {
            bgl_frame,
            bgl_frame_compute,
            bgl_geometry,
            // Кулл-группа собирается в build_groups (биндит пирамиду глубины).
            bgl_cull_compute: _,
            bgl_shadow_vp,
            bgl_shadow_sg_vp,
            // Геом-группа теневых SG собирается в build_groups (биндит sg_env).
            bgl_shadow_sg_geom: _,
            bgl_shadow_cull,
            // Декальная группа собирается в build_rt_groups (с копиями GBuffer).
            bgl_decal: _,
            bgl_ui,
            ..
        } = layouts.clone();
        // --- Uniform-буферы и группы --------------------------------------
        // Native async compute: буферы, которые читает compute-стек (frame/
        // lights/post_params/graph_params), создаются CONCURRENT-shared.
        // На обычном устройстве shared=false — прежние EXCLUSIVE-буферы.
        let async_shared = graphon_gfx::device_has_async_compute(device);
        let frame_buffer =
            uniform_buffer_with_sharing(device, "frame uniform", FRAME_UNIFORM_SIZE, async_shared);
        let lights_buffer = graphon_gfx::create_buffer_with_sharing(
            device,
            &BufferDescriptor {
                label: Some("lights and private cloud projection"),
                size: CELESTIAL_OFFSET + CELESTIAL_BYTES,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            },
            async_shared,
        );
        let post_params_buffer =
            uniform_buffer_with_sharing(device, "post params", POST_PARAMS_SIZE, async_shared);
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
        let light_cluster_buffer = |label| {
            graphon_gfx::create_buffer_with_sharing(
                device,
                &BufferDescriptor {
                    label: Some(label),
                    size: CLUSTER_BUFFER_SIZE,
                    usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
                async_shared,
            )
        };
        let cluster_buffer = light_cluster_buffer("light clusters");
        let planar_cluster_buffer = cluster_buffer.clone(); // inactive binding; never written by a mirror pass
        let gi_proxy_buffer = graphon_gfx::create_buffer_with_sharing(
            device,
            &BufferDescriptor {
                label: Some("gi proxies"),
                size: GI_PROXY_BUFFER_SIZE,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            },
            async_shared,
        );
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
        // Storage bindings must exist even in scenes without skinned meshes.
        let skin_palette_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("skin palette"),
            size: SKIN_PALETTE_INITIAL * 64,
            usage: skin_storage_usage(),
            mapped_at_creation: false,
        });
        let prev_skin_palette_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("previous skin palette"),
            size: SKIN_PALETTE_INITIAL * 64,
            usage: skin_storage_usage(),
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
            size: INSTANCE_RECORD_SIZE * INITIAL_INSTANCE_CAPACITY as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        // Параметры графов (SG8): страницы uniform, размер статичен.
        let graph_params_buffer = graphon_gfx::create_buffer_with_sharing(
            device,
            &BufferDescriptor {
                label: Some("sg graph params"),
                size: (SG_PARAMS_PAGES * crate::shader_graph::SG_PARAMS_PAGE_FLOATS * 4) as u64,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
            async_shared,
        );
        // Cull-буфер: счётчики + indirect-аргументы + списки видимых.
        // INDIRECT — draw_indexed_indirect читает аргументы отсюда же.
        // Раскладка зависит от числа мешей — растёт через ensure_cull_capacity.
        let cull_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("cull buffer"),
            size: cull_buffer_size(INITIAL_MESH_CAPACITY, INITIAL_INSTANCE_CAPACITY as u64),
            usage: BufferUsages::STORAGE
                | BufferUsages::INDIRECT
                | BufferUsages::COPY_DST
                | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        // Тесселяция: uniform-параметры cs_tessellate, слот на меш (256 Б;
        // динамический offset биндинга = MeshId·UNIFORM_SLOT_BYTES). Растёт
        // с библиотекой — ensure_tess_capacity.
        let tess_params_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("tess params"),
            // Два слота на меш: параметры стадий 1 и 2 (offset = id·2·256).
            size: INITIAL_MESH_CAPACITY * 2 * UNIFORM_SLOT_BYTES,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Окклюзионный куллинг (Hi-Z против пирамиды глубины кадра N−1).
        // Persistent per-slot history: object hash, hysteresis, state, epoch
        // and the GPU-selected LOD. Keep this stride in sync with cull.wgsl.
        let occl_counters = device.create_buffer(&BufferDescriptor {
            label: Some("occlusion counters"),
            size: occlusion_history_size(INITIAL_INSTANCE_CAPACITY as u64),
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let occl_stats_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("occlusion stats"),
            size: 24,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        // Флаги видимости по слоту инстанса (0 = видим — буфер нулевой;
        // 1 = окклюзирован). Персистентны; CPU забирает readback'ом.
        let occl_flags = device.create_buffer(&BufferDescriptor {
            label: Some("occlusion flags"),
            size: INITIAL_INSTANCE_CAPACITY as u64 * 4,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let occl_params_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("occlusion params"),
            // COPY_SRC — readback отладки значений в шейдере. 48 Б:
            // occlusion settings + previous camera + GPU LOD controls.
            size: 48,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        // Список SSR-промахов: слово 0 — счётчик, дальше упакованные пиксели.
        // Вместимость = пиксели внутреннего кадра (см. ssr_miss_list_size) —
        // размер следует за окном, пересоздание в ensure_size.
        let ssr_miss_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("ssr miss list"),
            size: ssr_miss_list_size(size),
            usage: BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        // Частицы: буфер записей (растёт через ensure_particle_capacity),
        // storage-параметры систем и статичный квад (2 треугольника, ±0.5).
        let particle_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("particles storage"),
            size: particle_buffer_size(PARTICLE_INITIAL_CAPACITY),
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let particle_params_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("particles system params"),
            size: crate::snapshot::MAX_PARTICLE_SYSTEMS as u64
                * crate::snapshot::PARTICLE_SYSTEM_PARAMS_BYTES,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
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
        // Игровой UI (Этап 1, docs/ui.md): атлас (фиксированный, ресайз-неза-
        // висим), сэмплер, группа и динамические буферы кадра. Ёмкости —
        // passes/ui.rs (UI_VERT_CAP/UI_IDX_CAP): shortcut фикс-размера,
        // апгрейд — растущие буферы по образу частиц.
        let (ui_atlas_tex, ui_atlas_view) = {
            let tex = device.create_texture(&TextureDescriptor {
                label: Some("ui atlas"),
                size: Extent3d {
                    width: crate::passes::ui::ATLAS_TEX_SIZE,
                    height: crate::passes::ui::ATLAS_TEX_SIZE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8Unorm,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = tex.create_view(&Default::default());
            (tex, view)
        };
        let ui_sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("ui sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let ui_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("ui group"),
            layout: &bgl_ui,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&ui_atlas_view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&ui_sampler),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&ui_atlas_view),
                },
            ],
        });
        let ui_vertex_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("ui vertices"),
            // 56 байт: pos2/uv2/color4/extra2/effect4.
            size: (crate::passes::ui::UI_VERT_CAP * 56) as u64,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ui_index_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("ui indices"),
            size: (crate::passes::ui::UI_IDX_CAP * 4) as u64,
            usage: BufferUsages::INDEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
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
        let pt_sample = super::transport_links::new_sample(device, size);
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
                p.slice(off..off + 4).copy_from_slice(&step.to_ne_bytes());
            }
        }
        pt_filter_params.unmap();
        // Альбедо-текстуры материалов (этап 7b): массив слоёв одной
        // размерности; заливка ленивая из библиотеки снапшота
        // (ensure_textures), слой 0 инициализирован белым. Число слоёв
        // растёт с библиотекой (кап снят, пересоздание при росте).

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
        // Пресеты сэмплеров (SamplerState, по образцу Unity): дескрипторы
        // строятся из shader_graph::SG_PRESETS (тот же источник, что имена
        // в кодогене и биндинги в bgl_specs). Статические: per-material
        // ничего не биндится.
        let sg_preset_samplers = SG_PRESETS
            .iter()
            .map(|p| {
                let (mag, min, mip) = match p.filter {
                    SgSmpFilter::Point => (
                        FilterMode::Nearest,
                        FilterMode::Nearest,
                        wgpu::MipmapFilterMode::Nearest,
                    ),
                    SgSmpFilter::Linear => (
                        FilterMode::Linear,
                        FilterMode::Linear,
                        wgpu::MipmapFilterMode::Nearest,
                    ),
                    SgSmpFilter::Trilinear => (
                        FilterMode::Linear,
                        FilterMode::Linear,
                        wgpu::MipmapFilterMode::Linear,
                    ),
                };
                let (au, av) = match p.wrap {
                    SgSmpWrap::Repeat => (wgpu::AddressMode::Repeat, wgpu::AddressMode::Repeat),
                    SgSmpWrap::Clamp => (
                        wgpu::AddressMode::ClampToEdge,
                        wgpu::AddressMode::ClampToEdge,
                    ),
                    SgSmpWrap::Mirror => (
                        wgpu::AddressMode::MirrorRepeat,
                        wgpu::AddressMode::MirrorRepeat,
                    ),
                };
                device.create_sampler(&SamplerDescriptor {
                    label: Some(p.name),
                    address_mode_u: au,
                    address_mode_v: av,
                    address_mode_w: au, // Native volume sampling uses all three coordinates.
                    mag_filter: mag,
                    min_filter: min,
                    mipmap_filter: mip,
                    anisotropy_clamp: p.aniso.clamp(),
                    ..Default::default()
                })
            })
            .collect::<Vec<_>>();
        // Карты данных материала (44b): normal/MR — ЛИНЕЙНЫЙ массив
        // (rgba8unorm — БЕЗ sRGB-декода: данные, не цвет). Слой 0 — белый;
        // использование слоя 0 шейдер гасит селектом.

        let cloud_shadow_view = crate::passes::clouds::shadow_texture(device);
        let frame_group = Self::build_frame_group(
            &cloud_shadow_view,
            device,
            &bgl_frame,
            &frame_buffer,
            &lights_buffer,
            &cluster_buffer,
            &material_sampler,
            &post_params_buffer,
            &material_sampler_clamp,
            native_descriptors,
        );
        // Planar reflections (Etap 5): zerkalnyj frame-uniform i gruppa
        // (tot zhe nabor, chto u frame group; buffer zerkalnyj).
        let planar_frame_buffer = frame_buffer.clone(); // allocate dedicated scratch on first consumer

        let planar_frame_group = Self::build_frame_group(
            &cloud_shadow_view,
            device,
            &bgl_frame,
            &planar_frame_buffer,
            &lights_buffer,
            &planar_cluster_buffer,
            &material_sampler,
            &post_params_buffer,
            &material_sampler_clamp,
            native_descriptors,
        );
        let frame_group_compute = Self::build_frame_compute_group(
            &cloud_shadow_view,
            device,
            &bgl_frame_compute,
            &frame_buffer,
            &lights_buffer,
            &post_params_buffer,
            &material_sampler,
            native_descriptors,
        );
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
            &prev_skin_palette_buffer,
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
            size: shadow_cull_buffer_size(
                INITIAL_MESH_CAPACITY,
                INITIAL_SHADOW_SLOT_CAPACITY,
                INITIAL_SHADOW_LIST_WORDS,
                SHADOW_LIST_CAP,
            ),
            usage: BufferUsages::STORAGE | BufferUsages::INDIRECT | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // VP теневых объёмов: CPU пишет активные каскады (с 38d — грани)
        // каждый кадр, cs_shadow_cull тестирует сферы против их плоскостей.
        let shadow_volume_vps = uniform_buffer(
            device,
            "shadow cull normalized planes",
            SHADOW_CULL_PLANE_BUFFER_SIZE,
        );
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
                    &material_sampler,
                    &shadow_time_buffer,
                    blue_noise,
                    SHADOW_LIST_CAP,
                    i,
                    &native_descriptors,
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
                    &material_sampler,
                    &shadow_time_buffer,
                    blue_noise,
                    SHADOW_LIST_CAP,
                    i,
                    &native_descriptors,
                )
            })
            .collect();

        // Теневые SG-группы (per-графный срез альфы): каскады и грани в
        // одном векторе, каскады первыми — индекс = объём (0..4 каскады,
        // далее грани точечных). VP биндится под-диапазоном буфера, как у
        // обычных теневых групп; сверху контекст поверхности (frame/огни/
        // data-массив/clamp) для редуцированного до «Альфы» блока графа.
        let mut shadow_sg_vp_groups: Vec<BindGroup> = shadow_vp_buffers
            .iter()
            .enumerate()
            .map(|(i, buffer)| {
                Self::build_shadow_sg_vp_group(
                    device,
                    &bgl_shadow_sg_vp,
                    buffer,
                    0,
                    &shadow_mesh_ids,
                    &shadow_cull_buffer,
                    &material_sampler,
                    &shadow_time_buffer,
                    &frame_buffer,
                    &lights_buffer,
                    &material_sampler_clamp,
                    &post_params_buffer,
                    blue_noise,
                    i,
                    &native_descriptors,
                )
            })
            .collect();
        shadow_sg_vp_groups.extend((0..POINT_FACE_TOTAL).map(|i| {
            Self::build_shadow_sg_vp_group(
                device,
                &bgl_shadow_sg_vp,
                &point_face_vp_buffer,
                (i as u64) * UNIFORM_SLOT_BYTES,
                &point_face_ids,
                &shadow_cull_buffer,
                &material_sampler,
                &shadow_time_buffer,
                &frame_buffer,
                &lights_buffer,
                &material_sampler_clamp,
                &post_params_buffer,
                blue_noise,
                SHADOW_CASCADES as usize + i,
                &native_descriptors,
            )
        }));

        // Декали: storage-массив записей и 256-битные маски экранных тайлов,
        // bind group собирается в build_rt_groups вместе с копиями GBuffer.
        let decal_storage = device.create_buffer(&BufferDescriptor {
            label: Some("decal storage"),
            size: decal_storage_size(device.limits().max_texture_dimension_2d),
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        FrameBuffers {
            planar_frame_group,
            planar_frame_buffer,
            frame_buffer,
            lights_buffer,
            post_params_buffer,
            fog_volumes_buffer,
            fog_params_buffer,
            exposure_buffer,
            cluster_buffer,
            planar_cluster_buffer,
            gi_proxy_buffer,
            skin_palette_buffer,
            prev_skin_palette_buffer,
            sg_surface_params_buffer,
            sg_material_params_buffer,
            instances_buffer,
            graph_params_buffer,
            cull_buffer,
            tess_params_buffer,
            ssr_miss_buffer,
            probe_meta_buffer,
            probe_sh_buffer,
            particle_buffer,
            particle_params_buffer,
            particle_vertex_buffer,
            ui_atlas_tex,
            ui_atlas_view,
            ui_sampler,
            ui_group,
            ui_vertex_buffer,
            ui_index_buffer,
            pt_accum_a,
            pt_accum_b,
            pt_sq_a,
            pt_sq_b,
            pt_sample,
            pt_filter_a,
            pt_filter_b,
            pt_filter_params,
            material_sampler,
            material_sampler_clamp,
            sg_preset_samplers,
            frame_group,
            cloud_shadow_view,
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
            shadow_sg_vp_groups,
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
