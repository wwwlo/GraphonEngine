//! Stock material raster states. Off keeps the original pipeline. One-sided variants
//! are retained per pass and winding, and compiled only on first use.
use crate::shader_graph::SgCull;
use std::{ops::Deref, sync::OnceLock};
use wgpu::*;

type BuildVariant = dyn Fn(SgCull, bool) -> RenderPipeline + Send + Sync;

pub struct PbrCullPipeline {
    off: RenderPipeline,
    variants: [OnceLock<RenderPipeline>; 4],
    build: Box<BuildVariant>,
}

impl Deref for PbrCullPipeline {
    type Target = RenderPipeline;
    fn deref(&self) -> &Self::Target {
        &self.off
    }
}

fn one_sided_state(base: PrimitiveState, cull: SgCull, reverse: bool) -> PrimitiveState {
    let front_face = match (base.front_face, reverse) {
        (FrontFace::Ccw, true) => FrontFace::Cw,
        (FrontFace::Cw, true) => FrontFace::Ccw,
        (face, _) => face,
    };
    PrimitiveState {
        front_face,
        cull_mode: match cull {
            SgCull::Off => None,
            SgCull::Back => Some(Face::Back),
            SgCull::Front => Some(Face::Front),
        },
        ..base
    }
}

impl PbrCullPipeline {
    pub(crate) fn new(device: &Device, desc: &RenderPipelineDescriptor<'_>) -> Self {
        Self::create(device, desc, false)
    }

    /// The stock shading entry point declares PBR_SURVIVING_FACE. Depth-only paths
    /// merely change the fixed-function rasterizer, never the material/alpha test.
    pub(crate) fn shaded(device: &Device, desc: &RenderPipelineDescriptor<'_>) -> Self {
        Self::create(device, desc, true)
    }

    fn create(device: &Device, desc: &RenderPipelineDescriptor<'_>, shaded: bool) -> Self {
        let off = device.create_render_pipeline(desc);
        let device = device.clone();
        let label = desc.label.unwrap_or("stock material").to_owned();
        let layout = desc.layout.cloned();
        let cache = desc.cache.cloned();
        let primitive = desc.primitive;
        let depth_stencil = desc.depth_stencil.clone();
        let multisample = desc.multisample;
        let multiview_mask = desc.multiview_mask;
        let vs = desc.vertex.module.clone();
        let vertex_entry = desc.vertex.entry_point.map(str::to_owned);
        let buffers: Vec<_> = desc
            .vertex
            .buffers
            .iter()
            .map(|b| {
                b.as_ref()
                    .map(|b| (b.array_stride, b.step_mode, b.attributes.to_vec()))
            })
            .collect();
        let fragment = desc.fragment.as_ref().map(|f| {
            (
                f.module.clone(),
                f.entry_point.map(str::to_owned),
                f.targets.to_vec(),
            )
        });
        // Recipes used here have no overrides of their own.
        assert!(desc.vertex.compilation_options.constants.is_empty());
        assert!(desc
            .fragment
            .as_ref()
            .is_none_or(|f| f.compilation_options.constants.is_empty()));
        let vz = desc
            .vertex
            .compilation_options
            .zero_initialize_workgroup_memory;
        let fz = desc
            .fragment
            .as_ref()
            .is_none_or(|f| f.compilation_options.zero_initialize_workgroup_memory);
        let build = move |cull: SgCull, reverse: bool| {
            let buffers: Vec<_> = buffers
                .iter()
                .map(|b| {
                    b.as_ref()
                        .map(|(array_stride, step_mode, attrs)| VertexBufferLayout {
                            array_stride: *array_stride,
                            step_mode: *step_mode,
                            attributes: attrs,
                        })
                })
                .collect();
            let constants = [(
                "PBR_SURVIVING_FACE",
                if cull == SgCull::Back { 1. } else { 2. },
            )];
            let label = format!(
                "{label} / {cull:?}{}",
                if reverse { " reversed" } else { "" }
            );
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(&label),
                layout: layout.as_ref(),
                cache: cache.as_ref(),
                primitive: one_sided_state(primitive, cull, reverse),
                depth_stencil: depth_stencil.clone(),
                multisample,
                multiview_mask,
                vertex: VertexState {
                    module: &vs,
                    entry_point: vertex_entry.as_deref(),
                    buffers: &buffers,
                    compilation_options: PipelineCompilationOptions {
                        constants: &[],
                        zero_initialize_workgroup_memory: vz,
                    },
                },
                fragment: fragment
                    .as_ref()
                    .map(|(module, entry, targets)| FragmentState {
                        module,
                        entry_point: entry.as_deref(),
                        targets,
                        compilation_options: PipelineCompilationOptions {
                            constants: if shaded { &constants } else { &[] },
                            zero_initialize_workgroup_memory: fz,
                        },
                    }),
            })
        };
        Self {
            off,
            variants: Default::default(),
            build: Box::new(build),
        }
    }

    pub(crate) fn select(&self, cull: SgCull, reverse_winding: bool) -> &RenderPipeline {
        let side = match cull {
            SgCull::Off => return &self.off,
            SgCull::Back => 0,
            SgCull::Front => 2,
        };
        self.variants[side + usize::from(reverse_winding)]
            .get_or_init(|| (self.build)(cull, reverse_winding))
    }

    /// Return the pair expected by the common bind path without ever compiling
    /// a skinned PSO for a static mesh (or vice versa).
    pub(crate) fn draw_pair<'a>(
        &'a self,
        skinned: &'a Self,
        draw: &super::GraphDraw,
        reflected_view: bool,
        uses_skin: bool,
    ) -> (&'a RenderPipeline, &'a RenderPipeline) {
        if uses_skin {
            (&self.off, skinned.for_draw(draw, reflected_view))
        } else {
            (self.for_draw(draw, reflected_view), &skinned.off)
        }
    }
    pub(crate) fn for_draw(
        &self,
        draw: &super::GraphDraw,
        reflected_view: bool,
    ) -> &RenderPipeline {
        self.select(
            draw.pbr_cull().unwrap_or(SgCull::Off),
            draw.pbr_mirrored() ^ reflected_view,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stock_cull_model_and_view_orientation_compose_without_changing_logical_face() {
        for (cull, face) in [(SgCull::Back, Face::Back), (SgCull::Front, Face::Front)] {
            for model in [false, true] {
                for view in [false, true] {
                    let p = one_sided_state(Default::default(), cull, model ^ view);
                    assert_eq!(p.cull_mode, Some(face));
                    assert_eq!(p.front_face == FrontFace::Cw, model != view);
                }
            }
        }
    }
}
