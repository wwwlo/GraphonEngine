//! graphon_render — каркас кадра GraphonEngine.
//!
//! Три принципа (см. docs/RENDER_PIPELINE.md §3):
//! 1. Рендер видит только [`snapshot::RenderSnapshot`] (extract-снапшот мира).
//! 2. Базовое расписание (HDR-подцепочка переставляется сценой) — список [`stage::default_stages`], не граф.
//! 3. Геометрия собирается в draw-листы со своей сортировкой ([`draw_list`]).

pub mod anim;
pub mod atmosphere;
pub mod blend_space;
pub mod bvh;
pub mod celestial;
pub mod clouds;
pub mod compute_preview;
pub mod csm;
pub mod debug_view;
pub mod deformable_gpu;
mod deformable_modifier;
pub mod hybrid_trace;
pub use deformable_modifier::{PostModifierBinding, PostModifierResource};
pub mod draw_list;
pub mod draw_witness;
pub mod foliage;
pub mod gem;
pub mod gpu_timer;
pub mod hash;
pub mod mesh;
pub mod nla;
pub mod paint;
pub mod pose_mod;
mod post_chain;
pub mod preview;
pub mod probe;
pub mod procedural_geometry;
pub mod procedural_scatter;
pub mod profiler_audit;
pub mod profiler_export;
pub mod simulation_billboard;
pub mod simulation_mesh_lod;
pub mod vertex_composition;
pub mod passes {
    pub(crate) mod atmosphere;
    pub mod blit;
    pub mod bloom;
    pub(crate) mod cloud_thickness;
    pub(crate) mod clouds;
    pub mod composite_depth;
    pub mod cull;
    pub mod custom_indirect;
    pub mod decals;
    pub mod depth_pyramid;
    pub mod dlaa;
    pub mod dof;
    pub mod env_spec;
    pub mod exposure;
    pub mod fade_depth_copy;
    pub mod flares;
    pub mod forward;
    pub mod forward_lit;
    pub mod gbuffer;
    pub mod gi;
    pub mod glass_depth;
    pub mod grid;
    pub mod gtao;
    pub mod indirect;
    pub mod light;
    pub mod material_passes;
    mod mesh_bindings;
    pub mod outline;
    pub mod overdraw;
    pub mod particles;
    pub mod pathtrace;
    pub mod planar;
    pub mod planar_mips;
    pub mod planar_shadow;
    pub mod point_shadow;
    pub mod post;
    pub mod probe_capture;
    pub mod probe_prefilter;
    pub mod sao;
    pub mod sg_compute;
    pub mod shadow;
    pub mod shadow_cull;
    pub mod shadow_denoise;
    pub mod shadow_taa;
    pub mod sky;
    pub mod smaa;
    pub mod ssr;
    pub mod ssr_accumulate;
    pub mod surface_flash;
    pub mod taa;
    pub mod tessellate;
    pub mod ui;
    pub mod volumetric_fog;
    pub mod wireframe;
}
mod advanced_post;
pub mod anamorphic_streaks;
pub mod kuwahara;
pub mod lens_dirt;
pub mod lens_distortion;
mod optical_mix;
pub mod sharpen_deblur;
pub use anamorphic_streaks::AnamorphicStreaksSettings;
pub use kuwahara::KuwaharaSettings;
pub use lens_dirt::{LensDirtMask, LensDirtSettings};
pub use lens_distortion::LensDistortionSettings;
pub use sharpen_deblur::{SharpenDeblurMode, SharpenDeblurSettings};
pub mod bokeh_dof;
pub mod local_exposure;
pub mod lut3d;
pub mod motion_blur;
pub use bokeh_dof::BokehDofSettings;
pub use local_exposure::LocalExposureSettings;
pub use lut3d::Lut3dSettings;
pub use motion_blur::MotionBlurSettings;
pub mod graph_texture;
pub mod material_pass;
mod raster_morph;
pub mod raytracing;
pub mod render_graph;
pub mod resources;
mod sah;
pub mod scalar_texture;
pub mod sg_runtime;
pub mod shader_code;
pub mod shader_graph;
pub mod shader_graph_import;
pub mod shader_graph_universal;
pub mod snapshot;
pub mod stage;
pub mod terrain;
pub mod tess;
pub mod textures;
mod transport_probe;
pub mod tri_bvh;
pub mod ui_designer;

pub use debug_view::{DebugCategory, DebugView};
pub use render_graph::{EdgeKind, FrameReport, PassCategory, ReportSlot};
pub use resources::ssrtgi_miss_queue::SsrtgiMissQueueStatus;
pub use shader_code::{
    validate_shader_code, STARTER_COMPUTE, STARTER_GLASS, STARTER_MATERIAL_PASS, STARTER_POST,
    STARTER_SURFACE,
};
pub use shader_graph::{SgKind, SgNode, SgNodeKind, ShaderGraph};
pub use snapshot::{EditorGrid, RenderSnapshot, SgFrameGraph, SurfaceFlashSnapshot};
pub use stage::{default_stages, FrameContext, Renderer, Stage};

use std::sync::atomic::{AtomicU64, Ordering};

/// Глобальный счётчик поколений контента ассетов: меши
/// ([`mesh::MeshAsset::generation`]) и слои текстур
/// ([`textures::TextureLibrary`]). Каждое новое содержимое — push в свежую
/// библиотеку (новая сцена строит новые библиотеки) или реимпорт на месте —
/// получает ещё никогда не выдававшееся значение. Кэши рендера
/// (`mesh_gens`, `texture_gens`) сравнивают поколения на равенство:
/// уникальность гарантирует, что библиотека новой сцены не совпадёт с кэшем
/// прошлой — иначе под тем же MeshId/слоем остались бы меши и пиксели
/// прошлой сцены, а cull писал бы новые indexCount поверх старых буферов.
static NEXT_ASSET_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Очередное уникальное поколение контента ассета: больше всех выданных
/// раньше (значение 0 никогда не выдаётся — зарезервировано как «нет данных»).
pub(crate) fn next_asset_generation() -> u64 {
    NEXT_ASSET_GENERATION.fetch_add(1, Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Порядок стадий — часть спецификации (docs/RENDER_PIPELINE.md §4).
    #[test]
    fn stages_are_in_spec_order() {
        let names: Vec<&str> = default_stages().iter().map(|s| s.name).collect();
        assert_eq!(
            names,
            vec![
                "gpu_cull",
                "tessellate",
                "depth_prepass",
                "gpu_cull_late",
                "depth_prepass_late",
                "fade_depth_copy",
                "shadow_cull",
                "shadow_csm",
                "point_shadow",
                "cloud_shadow",
                "planar_shadow",
                "planar_reflection",
                "planar_mips",
                "gbuffer",
                "material_passes_pre_light",
                "decals",
                "glass_depth",
                "composite_depth",
                "depth_pyramid",
                "debug_wireframe",
                "debug_overdraw",
                "ssao",
                "sao",
                "shadow_taa",
                "sky_bake",
                "env_spec",
                "probe_capture",
                "probe_prefilter",
                "deferred_light",
                "sky",
                "forward_opaque_base",
                "indirect_apply",
                "ssr",
                "ssr_accumulate",
                "gi_trace",
                "gi_apply",
                "custom_indirect",
                "forward_opaque_resolve",
                "material_passes_post_light",
                "particles",
                "composite_depth_late",
                "cloud_trace",
                "volumetric_fog",
                "particles_distortion",
                "material_passes_post_fog",
                "forward_scene_color_pyramid",
                "forward_transparent",
                "forward_refraction",
                "forward_transparency_resolve",
                "surface_flash",
                "editor_grid",
                "editor_outline",
                "taa",
                "path_trace",
                "motion_blur",
                "shader_post",
                "dof",
                "bloom_down",
                "bloom_up",
                "exposure",
                "lens_flares",
                "local_exposure",
                "post_composite",
                "dlaa_edge",
                "dlaa_fuse",
                "smaa_edge",
                "smaa_weights",
                "smaa_blend",
                "cas_sharpen",
                "ui_overlay",
                "blit_to_swapchain",
            ]
        );
    }

    /// WGSL-шейдеры обязаны парситься naga (ловим опечатки без запуска GPU).
    /// Парсим ПОСЛЕ раскрытия #import — как это делает shader() в resources.rs;
    /// общие модули (common/objects/proxies) проверяем и сами по себе.
    #[test]
    fn wgsl_shaders_parse() {
        for mapped in [false, true] {
            let src =
                crate::passes::cloud_thickness::shader(crate::passes::atmosphere::SOURCE, mapped);
            naga::front::wgsl::parse_str(&src).unwrap();
        }
        for (name, raw) in [
            (
                "cloud_density.wgsl",
                include_str!("../../../shaders/cloud_density.wgsl"),
            ),
            (
                "cloud_noise_gen.wgsl",
                include_str!("../../../shaders/cloud_noise_gen.wgsl"),
            ),
            (
                "cloud_shadow.wgsl",
                include_str!("../../../shaders/cloud_shadow.wgsl"),
            ),
            (
                "cloud_resolve.wgsl",
                include_str!("../../../shaders/cloud_resolve.wgsl"),
            ),
            (
                "cloud_trace.wgsl",
                include_str!("../../../shaders/cloud_trace.wgsl"),
            ),
        ] {
            let resolved = crate::passes::cloud_thickness::shader(raw, true);
            let module = naga::front::wgsl::parse_str(&resolved).unwrap_or_else(|e| {
                panic!("{name}: {}\n{}", e.emit_to_string(&resolved), e.message())
            });
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name} validate: {e}"));
        }
        for source in [
            include_str!("../../../shaders/shadow_denoise_variance.wgsl"),
            include_str!("../../../shaders/shadow_denoise_atrous.wgsl"),
            include_str!("../../../shaders/shadow_denoise_resolve.wgsl"),
            include_str!("../../../shaders/shadow_local_march.wgsl"),
            include_str!("../../../shaders/shadow_local_pack.wgsl"),
            include_str!("../../../shaders/contact_vgsf.wgsl"),
            include_str!("../../../shaders/shadow_tile_classify.wgsl"),
            include_str!("../../../shaders/shadow_denoise_debug.wgsl"),
        ] {
            let source = resources::resolve_imports(source);
            let module = naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|e| panic!("shadow denoiser: {}", e.emit_to_string(&source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .expect("shadow denoiser must validate");
        }
        let contact =
            resources::resolve_imports(include_str!("../../../shaders/contact_shadows.wgsl"));
        let module = naga::front::wgsl::parse_str(&contact)
            .unwrap_or_else(|e| panic!("contact shadows: {}", e.emit_to_string(&contact)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("contact shadows shader must validate");
        let bounds = include_str!("../../../shaders/depth_bounds.wgsl");
        let module = naga::front::wgsl::parse_str(bounds)
            .unwrap_or_else(|e| panic!("depth bounds: {}", e.emit_to_string(bounds)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("depth bounds shader must validate");
        let filter =
            resources::resolve_imports(include_str!("../../../shaders/contact_filter.wgsl"));
        let module = naga::front::wgsl::parse_str(&filter)
            .unwrap_or_else(|e| panic!("contact filter: {}", e.emit_to_string(&filter)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("contact filter shader must validate");
        let tiles = include_str!("../../../shaders/contact_tiles.wgsl");
        let module = naga::front::wgsl::parse_str(tiles).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("contact tile classifier must validate");
        let queue = include_str!("../../../shaders/contact_rt_queue.wgsl");
        let module = naga::front::wgsl::parse_str(queue)
            .unwrap_or_else(|e| panic!("contact RT queue: {}", e.emit_to_string(queue)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("contact RT queue must validate");
        let hybrid = resources::resolve_imports(&resources::ContactShadows::hybrid_source());
        for source in [hybrid.clone(), resources::native_ray_source(hybrid)] {
            let module = naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|e| panic!("hybrid contact: {}", e.emit_to_string(&source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .expect("hybrid contact shader must validate");
        }
        let native = resources::native_ray_source(resources::resolve_imports(include_str!(
            "../../../shaders/gi_trace.wgsl"
        )));
        let module = naga::front::wgsl::parse_str(&native)
            .unwrap_or_else(|e| panic!("native RT: {}", e.emit_to_string(&native)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("native RT shader must validate");
        let sh_test = resources::resolve_imports(concat!(
            "#import \"spherical_harmonics.wgsl\"\n#import \"gi_sh_sampling.wgsl\"\n",
            include_str!("../tests/directional_sh_test.wgsl"),
        ));
        let module = naga::front::wgsl::parse_str(&sh_test)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&sh_test)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("directional SH math and compute harness must validate");
        for (name, src) in [
            ("common.wgsl", include_str!("../../../shaders/common.wgsl")),
            (
                "ambient_cube_update.wgsl",
                include_str!("../../../shaders/ambient_cube_update.wgsl"),
            ),
            (
                "world_cascade_update.wgsl",
                include_str!("../../../shaders/world_cascade_update.wgsl"),
            ),
            (
                "objects.wgsl",
                include_str!("../../../shaders/objects.wgsl"),
            ),
            (
                "proxies.wgsl",
                include_str!("../../../shaders/proxies.wgsl"),
            ),
            (
                "proxy_shading.wgsl",
                include_str!("../../../shaders/proxy_shading.wgsl"),
            ),
            (
                "triangle_query.wgsl",
                include_str!("../../../shaders/triangle_query.wgsl"),
            ),
            (
                "triangle_build.wgsl",
                include_str!("../../../shaders/triangle_build.wgsl"),
            ),
            (
                "triangle_wide_build.wgsl",
                include_str!("../../../shaders/triangle_wide_build.wgsl"),
            ),
            (
                "triangle_refit.wgsl",
                include_str!("../../../shaders/triangle_refit.wgsl"),
            ),
            (
                "triangle_tess_transfer.wgsl",
                include_str!("../../../shaders/triangle_tess_transfer.wgsl"),
            ),
            (
                "probe_bake.wgsl",
                concat!(
                    include_str!("../../../shaders/triangle_intersect.wgsl"),
                    "\n",
                    include_str!("../../../shaders/triangle_wide_query.wgsl"),
                    "\n",
                    include_str!("../../../shaders/celestial_model.wgsl"),
                    "\n",
                    include_str!("../../../shaders/sky_radiance.wgsl"),
                    "\n",
                    include_str!("../../../shaders/probe_bake.wgsl")
                ),
            ),
            (
                "triangle_hardware_transfer.wgsl",
                include_str!("../../../shaders/triangle_hardware_transfer.wgsl"),
            ),
            ("blit.wgsl", include_str!("../../../shaders/blit.wgsl")),
            ("mesh.wgsl", include_str!("../../../shaders/mesh.wgsl")),
            (
                "mesh_forward.wgsl",
                include_str!("../../../shaders/mesh_forward.wgsl"),
            ),
            (
                "mesh_forward_fill.wgsl",
                include_str!("../../../shaders/mesh_forward_fill.wgsl"),
            ),
            ("shadow.wgsl", include_str!("../../../shaders/shadow.wgsl")),
            ("light.wgsl", include_str!("../../../shaders/light.wgsl")),
            (
                "sss_light.wgsl",
                include_str!("../../../shaders/sss_light.wgsl"),
            ),
            (
                "sss_diffusion.wgsl",
                include_str!("../../../shaders/sss_diffusion.wgsl"),
            ),
            ("sky.wgsl", include_str!("../../../shaders/sky.wgsl")),
            (
                "env_spec_bake.wgsl",
                include_str!("../../../shaders/env_spec_bake.wgsl"),
            ),
            (
                "composite.wgsl",
                include_str!("../../../shaders/composite.wgsl"),
            ),
            ("gtao.wgsl", include_str!("../../../shaders/gtao.wgsl")),
            ("taa.wgsl", include_str!("../../../shaders/taa.wgsl")),
            (
                "dither_camera.wgsl",
                include_str!("../../../shaders/dither_camera.wgsl"),
            ),
            (
                "dither_spatial.wgsl",
                include_str!("../../../shaders/dither_spatial.wgsl"),
            ),
            (
                "signal_atrous.wgsl",
                include_str!("../../../shaders/signal_atrous.wgsl"),
            ),
            (
                "gi_sh_atrous.wgsl",
                include_str!("../../../shaders/gi_sh_atrous.wgsl"),
            ),
            (
                "fog_atrous.wgsl",
                include_str!("../../../shaders/fog_atrous.wgsl"),
            ),
            ("ssr.wgsl", include_str!("../../../shaders/ssr.wgsl")),
            (
                "ssr_accumulate.wgsl",
                include_str!("../../../shaders/ssr_accumulate.wgsl"),
            ),
            (
                "gi_trace.wgsl",
                include_str!("../../../shaders/gi_trace.wgsl"),
            ),
            (
                "gi_sh_copy.wgsl",
                include_str!("../../../shaders/gi_sh_copy.wgsl"),
            ),
            (
                "gi_rgb_temporal.wgsl",
                include_str!("../../../shaders/gi_rgb_temporal.wgsl"),
            ),
            (
                "gi_sh_temporal.wgsl",
                include_str!("../../../shaders/gi_sh_temporal.wgsl"),
            ),
            (
                "gi_sh_spatial.wgsl",
                include_str!("../../../shaders/gi_sh_spatial.wgsl"),
            ),
            (
                "gi_apply.wgsl",
                include_str!("../../../shaders/gi_apply.wgsl"),
            ),
            ("cas.wgsl", include_str!("../../../shaders/cas.wgsl")),
            ("dlaa.wgsl", include_str!("../../../shaders/dlaa.wgsl")),
            ("smaa.wgsl", include_str!("../../../shaders/smaa.wgsl")),
            ("decal.wgsl", include_str!("../../../shaders/decal.wgsl")),
            (
                "fog_scatter.wgsl",
                include_str!("../../../shaders/fog_scatter.wgsl"),
            ),
            (
                "fog_apply.wgsl",
                include_str!("../../../shaders/fog_apply.wgsl"),
            ),
            ("cull.wgsl", include_str!("../../../shaders/cull.wgsl")),
            (
                "tessellate.wgsl",
                include_str!("../../../shaders/tessellate.wgsl"),
            ),
            (
                "shadow_march.wgsl",
                include_str!("../../../shaders/shadow_march.wgsl"),
            ),
            (
                "contact_shadows.wgsl",
                include_str!("../../../shaders/contact_shadows.wgsl"),
            ),
            (
                "depth_bounds.wgsl",
                include_str!("../../../shaders/depth_bounds.wgsl"),
            ),
            (
                "shadow_taa.wgsl",
                include_str!("../../../shaders/shadow_taa.wgsl"),
            ),
            (
                "shadow_blur.wgsl",
                include_str!("../../../shaders/shadow_blur.wgsl"),
            ),
            (
                "ssr_fallback.wgsl",
                include_str!("../../../shaders/ssr_fallback.wgsl"),
            ),
            (
                "pathtrace.wgsl",
                include_str!("../../../shaders/pathtrace.wgsl"),
            ),
            (
                "indirect_apply.wgsl",
                include_str!("../../../shaders/indirect_apply.wgsl"),
            ),
            ("glass.wgsl", include_str!("../../../shaders/glass.wgsl")),
            (
                "outline.wgsl",
                include_str!("../../../shaders/outline.wgsl"),
            ),
            ("grid.wgsl", include_str!("../../../shaders/grid.wgsl")),
            (
                "surface_flash.wgsl",
                include_str!("../../../shaders/surface_flash.wgsl"),
            ),
            (
                "preview.wgsl",
                include_str!("../../../shaders/preview.wgsl"),
            ),
            (
                "particles.wgsl",
                include_str!("../../../shaders/particles.wgsl"),
            ),
            (
                "particles_shadow.wgsl",
                include_str!("../../../shaders/particles_shadow.wgsl"),
            ),
            ("starter_surface.wgsl", crate::shader_code::STARTER_SURFACE),
            (
                "starter_material_pass.wgsl",
                crate::shader_code::STARTER_MATERIAL_PASS,
            ),
            ("starter_glass.wgsl", crate::shader_code::STARTER_GLASS),
            ("starter_post.wgsl", crate::shader_code::STARTER_POST),
            ("starter_compute.wgsl", crate::shader_code::STARTER_COMPUTE),
        ] {
            let resolved = resources::resolve_imports(src);
            naga::front::wgsl::parse_str(&resolved).unwrap_or_else(|e| {
                panic!("{name}: {}\n{}", e.emit_to_string(&resolved), e.message())
            });
        }
    }

    /// Frame-uniform: смещения и размер побайтно согласованы со шейдерами.
    /// 4 mat4 + 9 vec4 + 4 mat4 (csm) + prev + taa + fog + post + shadows
    /// + pt_temporal + sky + gi_accum + shadow_params + gtao + sao + viewport
    /// + globals (42e, 4 vec4) + shadow_extra + debug_extra + normals + output
    /// (ручной sRGB финального блита) + dither params + packed R8 tile.
    #[test]
    fn frame_uniform_size_matches_shader_layout() {
        let floats = 4 * 16
            + 9 * 4
            + 4 * 16
            + 16
            + 4
            + 4
            + 4
            + 4
            + 4
            + 4
            + 4
            + 4
            + 4
            + 4
            + 4
            + 16
            + 4
            + 4
            + 4
            + 4
            + 4
            + 256 * 4
            + 3 * 4; // SSRTGI trace, quality, and resolve settings
        assert_eq!(floats * 4, resources::FRAME_UNIFORM_SIZE as usize);
    }

    /// Размеры uniform/storage-структур выводятся из самих WGSL-файлов
    /// (нативный подсчёт полей): правка шейдера без обновления константы
    /// resources.rs падает здесь, а не молча едет по кадру. Незнакомый тип
    /// поля — panic: новый тип в шейдере обязан сопровождаться правкой теста.
    #[test]
    fn wgsl_struct_sizes_match_constants() {
        fn type_size(ty: &str, field: &str) -> usize {
            if let Some(inner) = ty.strip_prefix("array<") {
                let inner = inner.trim_end_matches('>').trim();
                let (elem, count) = inner
                    .rsplit_once(',')
                    .unwrap_or_else(|| panic!("{field}: array без длины: {ty}"));
                return type_size(elem.trim(), field)
                    * count
                        .trim()
                        .parse::<usize>()
                        .unwrap_or_else(|_| panic!("{field}: длина array не число: {ty}"));
            }
            match ty {
                "mat4x4f" => 64,
                "vec4f" | "vec4u" => 16,
                "f32" => 4,
                other => panic!("{field}: незнакомый тип {other} — обнови тест"),
            }
        }
        fn struct_size(src: &str, name: &str) -> usize {
            let anchor = format!("struct {name} {{");
            let from = src
                .find(&anchor)
                .unwrap_or_else(|| panic!("{name}: не найден в WGSL"));
            let body = &src[from + anchor.len()..];
            let body = body
                .get(..body.find('}').expect("struct не закрыт"))
                .expect("тело struct");
            body.lines()
                .filter_map(|line| {
                    let line = line.split("//").next().unwrap().trim();
                    let (field, ty) = line.split_once(':')?;
                    let ty = ty.trim().trim_end_matches(',').trim();
                    if ty.is_empty() {
                        return None;
                    }
                    Some(type_size(ty, field.trim()))
                })
                .sum()
        }
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../shaders");
        let common = std::fs::read_to_string(format!("{dir}/common.wgsl")).expect("common.wgsl");
        let objects = std::fs::read_to_string(format!("{dir}/objects.wgsl")).expect("objects.wgsl");
        assert_eq!(
            struct_size(&common, "Frame"),
            resources::FRAME_UNIFORM_SIZE as usize
        );
        assert_eq!(
            struct_size(&common, "PostParams"),
            resources::POST_PARAMS_SIZE as usize
        );
        assert_eq!(
            struct_size(&objects, "Object"),
            resources::INSTANCE_RECORD_SIZE as usize
        );
    }

    /// Четвёртая дальняя граница CSM приходит из заполненного Rust слота w,
    /// а не из far камеры: SG ShadowAtten использует её для max_distance-гейта.
    #[test]
    fn cascade_split_far_uses_packed_fourth_split() {
        let common = include_str!("../../../shaders/common.wgsl");
        let start = common
            .find("fn cascade_split_far")
            .expect("cascade_split_far");
        let rest = &common[start..];
        let end = rest
            .find("fn cascade_split_near")
            .expect("cascade_split_near");
        let body = &rest[..end];
        assert!(body.contains("return frame.csm_splits.w;"));
        assert!(!body.contains("frame.misc.y"));
    }

    /// Раскладка storage-буферов фазы 5 согласована с шейдерами
    /// (Object в cull/mesh.wgsl = 320 байт; cull-буфер — динамическая
    /// раскладка от числа мешей, базы выровнены; значения при n=8 —
    /// регрессионный якорь исторической раскладки с капом 8).
    #[test]
    fn gpu_driven_buffer_layouts_match_shaders() {
        assert_eq!(resources::INSTANCE_RECORD_SIZE, 336);
        // 3 mat4 (48 float) + albedo + params + params2 + bounds + meta +
        // params3 (слои карт + срез альфы, 44b) + params4 (секция) +
        // params5 (флаг moved окклюзионного куллинга) + params6 (render_path/
        // alpha_mode forward-пасса) = 84 f.
        assert_eq!(84 * 4, resources::INSTANCE_RECORD_SIZE as usize);
        assert_eq!(resources::CULL_ARGS_STRIDE, 8);
        assert_eq!(resources::OCCLUSION_HISTORY_WORDS, 5);
        assert_eq!(
            resources::occlusion_history_size(crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64),
            crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64 * 5 * 4
        );
        let cull_src = include_str!("../../../shaders/cull.wgsl");
        assert!(
            cull_src.contains("i * 5u"),
            "cull.wgsl history stride must match OCCLUSION_HISTORY_WORDS"
        );
        // Раскладка 49d при 8 мешах: слоты (меш, уровень), LOD_MAX = 4 —
        // аргументы тремя регионами (opaque/trans/forward) по 260 слов,
        // списки с 832 (конец аргументов 772 → вверх до кратного 64 слов).
        let mm = 8;
        let lod = resources::CULL_LOD_MAX;
        assert_eq!(lod, 4);
        assert_eq!(resources::cull_args_words(mm), mm * lod * 8);
        assert_eq!(resources::cull_trans_args_base(mm), 4 + mm * lod * 8);
        assert_eq!(resources::cull_forward_args_base(mm), 4 + 2 * mm * lod * 8);
        assert_eq!(resources::cull_list_base(mm), 832);
        assert_eq!(
            resources::cull_graph_words_base(mm, crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64),
            832 + resources::cull_compact_words(
                mm,
                crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64
            )
        );
        assert_eq!(resources::cull_args_slot(2, 1), (2 * lod + 1) * 8);
        // Слот выровнен на 256 Б (динамические offset'ы биндинга cull).
        for slot in 0..resources::MAX_GRAPH_DRAWS {
            assert_eq!(
                resources::cull_graph_slot_bytes(
                    mm,
                    slot,
                    crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64
                ) % 256,
                0,
                "slot={slot}: смещение не выровнено"
            );
        }
        assert_eq!(
            resources::cull_buffer_size(mm, crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64),
            (resources::cull_camera_graph_list_base(
                mm,
                true,
                crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64
            ) + resources::MAX_CAMERA_CULL_DRAWS as u64 * resources::GRAPH_SLOT_ENTRIES
                + crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64)
                * 4
        );
        assert_eq!(resources::cull_header_args_words(mm), 4 + 3 * mm * lod * 8);
        for n in [0u64, 1, 8, 17, 100, 103] {
            let base = resources::cull_list_base(n);
            assert_eq!(base % 64, 0);
            let mut counts = vec![0u32; (n * lod * 3) as usize];
            if n > 0 {
                counts[0] = 1;
                counts[1] = 65;
                let last = counts.len() - 1;
                counts[last] = crate::snapshot::INITIAL_INSTANCE_CAPACITY as u32 - 66;
            }
            let offsets = resources::cull_compact_ranges(
                n,
                &counts,
                crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64,
            );
            let mut end = base;
            for (&offset, &count) in offsets.iter().zip(&counts) {
                let offset = u64::from(offset);
                assert_eq!(offset % 64, 0);
                if count != 0 {
                    assert!(offset >= end);
                    end = offset + u64::from(count);
                }
            }
            assert!(
                end <= resources::cull_graph_words_base(
                    n,
                    crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64
                )
            );
        }
        // Заголовок входит в буфер: размер слов ≥ конца аргументов.
        for n in [1u64, 8, 100] {
            assert!(
                resources::cull_buffer_size(n, crate::snapshot::INITIAL_INSTANCE_CAPACITY as u64)
                    / 4
                    >= resources::cull_header_args_words(n)
            );
        }
    }
}
