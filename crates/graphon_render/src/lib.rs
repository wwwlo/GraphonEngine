//! graphon_render — каркас кадра GraphonEngine.
//!
//! Три принципа (см. docs/RENDER_PIPELINE.md §3):
//! 1. Рендер видит только [`snapshot::RenderSnapshot`] (extract-снапшот мира).
//! 2. Порядок пассов — фиксированный список [`stage::default_stages`], не граф.
//! 3. Геометрия собирается в draw-листы со своей сортировкой ([`draw_list`]).

pub mod csm;
pub mod debug_view;
pub mod draw_list;
pub mod mesh;
pub mod passes {
    pub mod blit;
    pub mod decals;
    pub mod forward;
    pub mod gbuffer;
    pub mod gi;
    pub mod light;
    pub mod post;
    pub mod shadow;
    pub mod sky;
    pub mod ssao;
    pub mod ssr;
    pub mod taa;
    pub mod volumetric_fog;
}
pub mod resources;
pub mod snapshot;
pub mod stage;

pub use debug_view::DebugView;
pub use snapshot::RenderSnapshot;
pub use stage::{FrameContext, Renderer, Stage, default_stages};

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
                "shadow_csm",
                "depth_prepass",
                "gbuffer",
                "decals",
                "ssao",
                "deferred_light",
                "sky",
                "ssr",
                "gi_trace",
                "gi_apply",
                "volumetric_fog",
                "forward_transparent",
                "taa",
                "post_composite",
                "cas_sharpen",
                "blit_to_swapchain",
            ]
        );
    }

    /// WGSL-шейдеры обязаны парситься naga (ловим опечатки без запуска GPU).
    #[test]
    fn wgsl_shaders_parse() {
        for (name, src) in [
            ("blit.wgsl", include_str!("../../../shaders/blit.wgsl")),
            ("mesh.wgsl", include_str!("../../../shaders/mesh.wgsl")),
            ("shadow.wgsl", include_str!("../../../shaders/shadow.wgsl")),
            ("light.wgsl", include_str!("../../../shaders/light.wgsl")),
            ("sky.wgsl", include_str!("../../../shaders/sky.wgsl")),
            ("composite.wgsl", include_str!("../../../shaders/composite.wgsl")),
            ("ssao.wgsl", include_str!("../../../shaders/ssao.wgsl")),
            ("taa.wgsl", include_str!("../../../shaders/taa.wgsl")),
            ("ssr.wgsl", include_str!("../../../shaders/ssr.wgsl")),
            ("gi_trace.wgsl", include_str!("../../../shaders/gi_trace.wgsl")),
            ("gi_apply.wgsl", include_str!("../../../shaders/gi_apply.wgsl")),
            ("cas.wgsl", include_str!("../../../shaders/cas.wgsl")),
            ("decal.wgsl", include_str!("../../../shaders/decal.wgsl")),
            ("fog_scatter.wgsl", include_str!("../../../shaders/fog_scatter.wgsl")),
            ("fog_apply.wgsl", include_str!("../../../shaders/fog_apply.wgsl")),
        ] {
            naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }

    /// Frame-uniform: смещения и размер побайтно согласованы со шейдерами.
    /// 4 mat4 + 9 vec4 + 4 mat4 (csm) + prev + taa + fog + post = 192 флоата = 768 байт.
    #[test]
    fn frame_uniform_size_matches_shader_layout() {
        let floats = 4 * 16 + 9 * 4 + 4 * 16 + 16 + 4 + 4 + 4;
        assert_eq!(floats * 4, resources::FRAME_UNIFORM_SIZE as usize);
    }
}
