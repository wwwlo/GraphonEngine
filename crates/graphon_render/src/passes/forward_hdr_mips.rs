//! On-demand HDR pyramids for screen-independent transparent draws.

/// Materialize the previous bases exactly once upon leaving the optimized path:
/// an early GlassDepth graph may read last frame's rough scene when discarding.
pub(crate) struct OitHdrMips {
    pub(crate) enabled: bool,
    pub(crate) certified: bool,
    pub(crate) defer: bool,
    pub(crate) repair: bool,
    owed_generation: Option<u64>,
}

impl OitHdrMips {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            certified: false,
            defer: false,
            repair: false,
            owed_generation: None,
        }
    }

    pub(crate) fn begin_frame(&mut self, generation: u64, safe_producer: bool) -> bool {
        self.defer = self.enabled && safe_producer;
        self.repair = !self.defer && self.owed_generation == Some(generation);
        self.owed_generation = self.defer.then_some(generation);
        self.defer
    }
}

/// Use the final compiled shader, not just node names: nested functions, vertex
/// displacement, authored defaults and discard can reference the captured HDR.
/// Fail closed without changing the existing material's OIT/Sorted routing.
pub(crate) fn independent_of_hdr(source: &str, oit_fragment: &str) -> bool {
    let Ok(mut module) = naga::front::wgsl::parse_str(source) else {
        return false;
    };
    let entries = [
        oit_fragment,
        "fs_glass_motion",
        "fs_glass_depth",
        "vs_glass",
        "vs_glass_deform_motion",
        "vs_glass_deform_motion_reset",
    ];
    module
        .entry_points
        .retain(|entry| entries.contains(&entry.name.as_str()));
    if module.entry_points.len() != entries.len() {
        return false;
    }
    naga::compact::compact(&mut module, naga::compact::KeepUnused::No);
    let reads_hdr = module.global_variables.iter().any(|(_, var)| {
        var.binding
            .is_some_and(|b| b.group == 1 && matches!(b.binding, 2 | 6))
    });
    !reads_hdr
}

/// The old chains were snapshots as of the producer. Do not defer across an
/// unrecognized stage writing mip zero later in a custom stage order.
pub(crate) fn snapshot_survives_frame<'a>(enabled_stages: impl Iterator<Item = &'a str>) -> bool {
    let mut captured = false;
    for name in enabled_stages {
        if captured
            && !matches!(
                name,
                "forward_transparent"
                    | "forward_refraction"
                    | "forward_transparency_resolve"
                    | "surface_flash"
                    | "editor_grid"
                    | "editor_outline"
                    | "taa"
                    | "path_trace"
                    | "motion_blur"
                    | "shader_post"
                    | "dof"
                    | "bloom_down"
                    | "bloom_up"
                    | "exposure"
                    | "lens_flares"
                    | "local_exposure"
                    | "post_composite"
                    | "dlaa_edge"
                    | "dlaa_fuse"
                    | "smaa_edge"
                    | "smaa_weights"
                    | "smaa_blend"
                    | "cas_sharpen"
                    | "ui_overlay"
                    | "blit_to_swapchain"
            )
        {
            return false;
        }
        captured |= name == "forward_scene_color_pyramid";
    }
    captured
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oit_mip_debt_survives_only_its_render_target_generation() {
        let mut state = OitHdrMips::new(true);
        assert!(state.begin_frame(9, true));
        assert!(!state.repair);
        assert!(state.begin_frame(9, true));
        assert!(!state.repair);
        assert!(!state.begin_frame(9, false));
        assert!(
            state.repair,
            "materialize the previous bases before early glass depth"
        );
        assert!(!state.begin_frame(9, false));
        assert!(!state.repair, "pay only once");
        assert!(state.begin_frame(9, true));
        assert!(!state.begin_frame(10, false));
        assert!(
            !state.repair,
            "never downsample the new target's empty bases"
        );
        state.enabled = false;
        assert!(
            !state.begin_frame(10, true),
            "legacy A builds both chains eagerly"
        );
    }

    #[test]
    fn orders_with_unsafe_mip_zero_writes_keep_eager_builds() {
        assert!(snapshot_survives_frame(
            [
                "glass_depth",
                "particles_distortion",
                "forward_scene_color_pyramid",
                "forward_transparent",
                "taa",
                "post_composite"
            ]
            .into_iter()
        ));
        for tail in [
            "particles_distortion",
            "gi_apply",
            "material_passes_post_fog",
            "unknown",
        ] {
            assert!(!snapshot_survives_frame(
                ["forward_scene_color_pyramid", tail].into_iter()
            ));
        }
        assert!(!snapshot_survives_frame(["glass_depth", "taa"].into_iter()));
    }

    #[test]
    fn proof_traces_nested_calls_from_glass_entry_points_not_global_declarations() {
        let src = r#"
@group(1) @binding(2) var observed: texture_2d<f32>;
@group(1) @binding(6) var reflected: texture_2d<f32>;
fn nested() -> vec4f { return textureLoad(observed, vec2i(0), 2); }
fn wrapper() -> vec4f { return nested(); }
@fragment fn fs_glass_oit_alpha() -> @location(0) vec4f { return vec4f(0); }
@fragment fn fs_glass_motion() -> @location(0) vec4f { return vec4f(1); }
@fragment fn fs_glass_depth() {}
@vertex fn vs_glass() -> @builtin(position) vec4f { return vec4f(0); }
@vertex fn vs_glass_deform_motion() -> @builtin(position) vec4f { return vec4f(0); }
@vertex fn vs_glass_deform_motion_reset() -> @builtin(position) vec4f { return vec4f(0); }
@fragment fn unused() -> @location(0) vec4f { return wrapper(); }
"#;
        assert!(independent_of_hdr(src, "fs_glass_oit_alpha"));
        assert!(!independent_of_hdr(src, "fs_missing"));
        for changed in [
            src.replace("return vec4f(1);", "return wrapper();"),
            src.replace(
                "fn fs_glass_depth() {}",
                "fn fs_glass_depth() { if (wrapper().g > 0.0) { discard; } }",
            ),
            src.replace(
                "return vec4f(1);",
                "return textureLoad(reflected, vec2i(0), 3);",
            ),
            src.replace("return vec4f(0);", "return wrapper();"),
            "invalid WGSL".to_string(),
        ] {
            assert!(!independent_of_hdr(&changed, "fs_glass_oit_alpha"));
        }
    }
}
