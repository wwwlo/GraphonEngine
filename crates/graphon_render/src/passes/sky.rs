//! `sky_bake`, `sky` — небо прямо в LightBuffer (emissive-семантика Flax).
//!
//! Фаза 1: процедурный градиент + солнечный диск; перекрытие проверяется
//! вручную по depth (textureLoad + discard), без depth-attachment.
//! Фаза 2: HDRI equirect / sky-граф (бейк — пасс ниже, сэмпл как env).
//! Фаза 3: скайбокс-кубмапа, LUT-атмосфера (Unigine Common Pass / Bevy).

use crate::stage::{fullscreen_draw, FrameContext};

/// Reflected at shader compile time, including calls to nested graph functions.
/// Unknown uniform dependencies remain dynamic rather than freezing animation.
#[derive(Clone, Copy, Default)]
pub(crate) struct SkyDependencies {
    pub frame: bool,
    pub history: bool,
    pub params: bool,
    pub camera: bool,
    pub globals: bool,
    pub textures: bool,
}

impl SkyDependencies {
    pub(crate) fn of(wgsl: &str) -> Self {
        Self::of_entry(wgsl, "fs_sky_graph")
    }

    pub(crate) fn of_entry(wgsl: &str, entry: &str) -> Self {
        let Ok(mut module) = naga::front::wgsl::parse_str(wgsl) else {
            return Self {
                frame: true,
                history: true,
                textures: true,
                ..Default::default()
            };
        };
        module.entry_points.retain(|ep| ep.name == entry);
        // Drop the fullscreen vertex entry and unrelated common.wgsl helpers.
        naga::compact::compact(&mut module, naga::compact::KeepUnused::No);
        let mut deps = Self::default();
        for (_, global) in module.global_variables.iter() {
            if let Some(binding) = global.binding {
                match (binding.group, binding.binding) {
                    (0, 0) | (1, 2 | 4) => {}
                    (1, 0) => deps.history = true,
                    (1, 1 | 6) => deps.frame = true,
                    (1, _) => deps.textures = true,
                    _ => deps.frame = true,
                }
            }
        }
        let Some((frame, global)) = module
            .global_variables
            .iter()
            .find(|(_, var)| var.binding.is_some_and(|b| b.group == 0 && b.binding == 0))
        else {
            return deps;
        };
        let naga::TypeInner::Struct { members, .. } = &module.types[global.ty].inner else {
            deps.frame = true;
            return deps;
        };
        for f in module
            .functions
            .iter()
            .map(|(_, f)| f)
            .chain(module.entry_points.iter().map(|ep| &ep.function))
        {
            let is_frame = |base| matches!(f.expressions[base], naga::Expression::GlobalVariable(g) if g == frame);
            for (_, expr) in f.expressions.iter() {
                match *expr {
                    naga::Expression::AccessIndex { base, index } if is_frame(base) => {
                        match members[index as usize].name.as_deref() {
                            Some("sun_dir" | "sun_color" | "ambient_sky" | "ambient_ground") => {}
                            Some("globals") => deps.globals = true,
                            Some("params") => deps.params = true,
                            Some("camera_pos") => deps.camera = true,
                            _ => deps.frame = true,
                        }
                    }
                    naga::Expression::Load { pointer } if is_frame(pointer) => deps.frame = true,
                    _ => {}
                }
            }
        }
        deps
    }
}

pub fn run_bake(ctx: &mut FrameContext) {
    if ctx.snapshot.sky_source.atmosphere().is_some() {
        return super::atmosphere::bake(ctx);
    }
    if ctx.snapshot.sky_source.graph().is_none() {
        ctx.note_skip("no sky graph");
        return;
    }
    let plan = ctx.resources.sky_plan;
    if ctx.resources.sky_bake_hash == Some(plan.key) {
        ctx.note_skip("sky graph: source unchanged");
        return;
    }
    let stamp = ctx.gpu_stamp("sky graph bake");
    // Бейк создаётся в prepare (ensure_sky_bake) раньше любого кадра с
    // графом — здесь он есть безусловно.
    let bake_view = ctx
        .resources
        .sky_bake_view()
        .expect("sky bake: текстура не создана");
    let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("sky graph bake"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: bake_view,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: stamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    // Clear is authoritative even when the requested graph failed to compile:
    // neither the visible sky nor IBL is allowed to reuse the previous graph.
    ctx.side_effects.sky_bake_hash = Some(plan.key);
    let Some(vi) = plan.variant else {
        return;
    };
    let (pipeline, _) = ctx
        .resources
        .surface_variant(vi)
        .sky_bake
        .as_ref()
        .expect("prepared sky pipeline");
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
    pass.set_bind_group(
        1,
        ctx.resources.post_group(
            if plan.scene_history
                && (ctx.scene_changed
                    || ctx.frame_index == 0
                    || ctx.post_plan.invalidate_pre_history)
            {
                4 // immutable black, never a previous world or incompatible Before TAA stack
            } else {
                1 - (ctx.frame_index as usize & 1) // previous, not current output
            },
        ),
        &[crate::resources::sg_params_page_offset(
            crate::resources::SG_SKY_PARAM_PAGE,
        )],
    );
    pass.draw(0..3, 0..1);
}

pub fn run(ctx: &mut FrameContext) {
    let stamp = ctx.gpu_stamp("sky");
    fullscreen_draw(
        ctx.encoder,
        &ctx.resources,
        "sky",
        &ctx.resources.sky_pipeline,
        ctx.resources.sky_group(),
        &ctx.resources.rt.light_buffer,
        wgpu::LoadOp::Load,
        stamp,
    );
}
