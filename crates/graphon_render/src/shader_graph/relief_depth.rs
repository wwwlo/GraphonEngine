//! Opt-in raster specialization. Only the canonical engine Surface hosts are
//! rewritten. No extra interstage locations, bindings or fragment depth in the
//! default variant. The same ReliefPoint drives depth in every camera pass.
const DEPTH: &str = include_str!("../../../../shaders/sg_relief_depth.wgsl");
const POINT: &str =
    "let relief_hit = relief_point(in.world, in.clip_now, in.pos.z, sg_relief_depth_offset);";
const COV: &str = "if (!(sg_relief_coverage >= 0.5)) { discard; }";
pub(super) fn specialize_source(
    source: &mut String,
    depth: bool,
    coverage: bool,
    visibility: bool,
) {
    if !(depth || coverage || visibility) {
        return;
    }
    let gbuffer = source.contains("struct SgSurfaceVals {");
    let fill = source.contains("struct ForwardFillOut {");
    let lit = source.contains("fn fs_forward_impl(in: VsOutForward,");
    if !(gbuffer || fill || lit) {
        return;
    }
    let mut setup = String::new();
    if coverage {
        setup.push_str(COV);
        setup.push_str("\n    ");
    }
    if depth {
        setup.push_str(POINT);
        setup.push_str("\n    ");
    }
    let anchor = if lit {
        "if (object.params3.w > 0.0 || object.params6.z > 0.0) {"
    } else {
        "let coverage = sg_alpha"
    };
    if !setup.is_empty() {
        *source = source.replacen(anchor, &format!("{setup}{anchor}"), 1);
    }
    if visibility {
        if gbuffer {
            *source = source
                .replace(
                    "struct SgSurfaceVals {",
                    "struct SgSurfaceVals {\n    relief_visibility: f32,",
                )
                .replace(
                    "return surface;",
                    "surface.relief_visibility = sg_relief_visibility;\n    return surface;",
                );
        }
        if gbuffer || fill {
            let vis = if gbuffer {
                "surface.relief_visibility"
            } else {
                "sg_relief_visibility"
            };
            let end = source
                .split_once("out.sss_profile = pack_sss_profile(")
                .and_then(|(_, rest)| {
                    rest.find(';')
                        .map(|bound| source.len() - rest.len() + bound + 1)
                });
            if let Some(p) = end {
                source.insert_str(
                    p,
                    &format!(
                        "\n    out.sss_profile = with_relief_visibility(out.sss_profile, {vis});"
                    ),
                );
            }
        } else {
            *source = source
                .replace(
                    "result += sun_lighting(",
                    "result += saturate(sg_relief_visibility) * sun_lighting(",
                )
                .replace(
                    "let forward_relief_visibility = 1.0;",
                    "let forward_relief_visibility = saturate(sg_relief_visibility);",
                );
        }
    }
    if !depth {
        return;
    }
    if gbuffer || fill {
        let call = if fill {
            "forward_mesh_fade(fade_depth, object.params6.z, in.pos)"
        } else {
            "mesh_blend_fade(object, in.pos)"
        };
        let corrected = call.replace("in.pos)", "vec4f(in.pos.xy, relief_hit.depth, in.pos.w))");
        *source = source.replace(call, &corrected);
    }
    if gbuffer {
        *source = source
            .replace(
                "struct SgSurfaceVals {",
                "struct SgSurfaceVals {\n    relief: ReliefPoint,",
            )
            .replace(
                "return surface;",
                "surface.relief = relief_hit;\n    return surface;",
            )
            .replace(
                "struct GBufferOut {",
                "struct GBufferOut {\n    @builtin(frag_depth) depth: f32,",
            )
            .replace(
                "var out: GBufferOut;",
                "var out: GBufferOut;\n    out.depth = surface.relief.depth;",
            )
            .replace(
                "ff: bool) -> @location(0) vec4f {\n    let surface = sg_surface(in, ff);",
                "ff: bool) -> ReliefColorDepth {\n    let surface = sg_surface(in, ff);",
            )
            .replace(
                "return vec4f(surface.emissive, 1.0);",
                "return ReliefColorDepth(vec4f(surface.emissive, 1.0), surface.relief.depth);",
            );
    }
    if fill {
        *source = source
            .replace(
                "struct ForwardFillOut {",
                "struct ForwardFillOut {\n    @builtin(frag_depth) depth: f32,",
            )
            .replace(
                "var out: ForwardFillOut;",
                "var out: ForwardFillOut;\n    out.depth = relief_hit.depth;",
            );
    }
    if gbuffer || fill {
        let p = if fill { "relief_hit" } else { "surface.relief" };
        *source = source.replace(
            "let ndc_prev = in.clip_prev.xy / in.clip_prev.w;",
            &format!(
                "let ndc_prev = relief_previous_ndc(in.local, in.clip_prev, {p}, object, ndc_now);"
            ),
        );
    }
    if lit {
        *source = source
            .replace(
                "ff: bool) -> @location(0) vec4f {",
                "ff: bool) -> ReliefColorDepth {",
            )
            .replace(
                "struct ForwardSssTargets {",
                "struct ForwardSssTargets {\n    @builtin(frag_depth) depth: f32,",
            )
            .replace(
                "ForwardSssTargets(shaded, late_sss_source, late_sss_profile)",
                "ForwardSssTargets(shaded.depth, shaded.color, late_sss_source, late_sss_profile)",
            )
            .replace(
                "ff: bool, fade: f32) -> vec4f {",
                "ff: bool, fade_scene_z: f32) -> ReliefColorDepth {",
            )
            .replace(
                "return vec4f(result, 1.0);",
                "return ReliefColorDepth(vec4f(result, 1.0), relief_hit.depth);",
            );
        *source = source.replace(
            "let fade = forward_mesh_fade(fade_depth, object.params6.z, in.pos);",
            "var fade = 1.0; if (object.params6.z > 0.0) { fade = textureLoad(fade_depth, vec2i(in.pos.xy), 0); }")
            .replace(POINT, &format!("{POINT}\n    let fade = relief_fade(fade_scene_z, relief_hit.depth, object.params6.z);"));
        // Apply lighting at the displaced position, not at the proxy surface.
        let body_range = source
            .find("let screen_uv = in.pos.xy * frame.viewport.zw;")
            .and_then(|start| {
                source[start..]
                    .find("return ReliefColorDepth")
                    .map(|len| (start, len))
            });
        if let Some((start, end)) = body_range {
            let body = source[start..start + end].replace("in.world", "relief_world");
            source.replace_range(
                start..start + end,
                &format!("let relief_world = in.world + relief_hit.delta;\n    {body}"),
            );
        }
    }
    // Forward prepass extracts the declarations preceding fs_forward_fill.
    // Keep helpers in that shared prefix (after WGSL module directives/imports).
    if let Some(i) = source.find("struct VsIn {") {
        source.insert_str(i, DEPTH);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::FrameResources;
    use crate::shader_graph::{
        validate_wgsl, MESH_FORWARD_FILL_WGSL, MESH_FORWARD_WGSL, MESH_WGSL,
    };

    #[test]
    fn relief_depth_projection_preserves_wires_and_literals_but_not_lighting() {
        use crate::shader_graph::{
            fragment_source_with_group, NoFnSource, SgEdge, SgNode, SgNodeKind, ShaderGraph,
        };
        for wired in [true, false] {
            let mut graph = ShaderGraph::new_surface("prepass");
            graph.nodes.push(SgNode::new(
                20,
                [0.0; 2],
                SgNodeKind::ConstantScalar { value: 0.125 },
            ));
            let inputs = graph.nodes[0].kind.inputs();
            for name in [
                "alpha",
                "relief_coverage",
                "relief_depth_offset",
                "relief_visibility",
            ] {
                let port = inputs.iter().position(|p| p.name == name).unwrap() as u32;
                graph.nodes[0]
                    .defaults
                    .insert(name.to_owned(), "0.125".into());
                if wired {
                    graph.edges.push(SgEdge {
                        from_node: 20,
                        from_port: 0,
                        to_node: 1,
                        to_port: port,
                    });
                }
            }
            let reduced = FrameResources::surface_depth_graph(&graph).unwrap();
            assert_eq!(reduced.edges.len(), if wired { 3 } else { 0 });
            assert_eq!(reduced.nodes[0].defaults.len(), 3);
            assert!(!reduced.nodes[0].defaults.contains_key("relief_visibility"));
            for (host, group, forward) in [(MESH_WGSL, 1, false), (MESH_FORWARD_FILL_WGSL, 2, true)]
            {
                let src = fragment_source_with_group(
                    host,
                    &reduced,
                    &Default::default(),
                    &NoFnSource,
                    &Default::default(),
                    group,
                )
                .unwrap();
                let early = FrameResources::early_surface_source(&src, forward).unwrap();
                validate_wgsl(&early).unwrap();
                assert!(early.contains("ff: bool) -> @builtin(frag_depth) f32"));
                assert!(early.contains(COV));
                assert!(!early.contains("out.sss_profile = with_relief_visibility"));
                assert!(!early.contains("forward_mesh_fade(fade_depth, object.params6.z,"));
                assert!(
                    !early.contains("mesh_blend_fade(object, vec4f(in.pos.xy, relief_hit.depth,")
                );
            }
        }
    }

    #[test]
    fn relief_depth_all_camera_hosts_and_prepasses_validate() {
        for (host, base) in [
            ("gbuffer", MESH_WGSL),
            ("forward_fill", MESH_FORWARD_FILL_WGSL),
            ("forward", MESH_FORWARD_WGSL),
        ] {
            for mode in 0..8 {
                let (d, c, v) = (mode & 1 != 0, mode & 2 != 0, mode & 4 != 0);
                let mut graph = crate::shader_graph::ShaderGraph::new_surface("relief-hosts");
                for (enabled, socket, value) in [
                    (d, "relief_depth_offset", "0.125"),
                    (c, "relief_coverage", "0.75"),
                    (v, "relief_visibility", "0.25"),
                ] {
                    if enabled {
                        graph.nodes[0].defaults.insert(socket.into(), value.into());
                    }
                }
                let src = crate::shader_graph::fragment_source_with_group(
                    base,
                    &graph,
                    &Default::default(),
                    &crate::shader_graph::NoFnSource,
                    &Default::default(),
                    if host == "gbuffer" { 1 } else { 2 },
                )
                .unwrap();
                validate_wgsl(&src).unwrap_or_else(|e| panic!("{host}, mode {mode}: {e}"));
                assert_eq!(src.contains("@builtin(frag_depth)"), d, "{host}/{mode}");
                assert_eq!(src.contains(COV), c, "{host}/{mode}");
                if host == "forward" {
                    assert_eq!(
                        src.contains("saturate(sg_relief_visibility) * sun_lighting"),
                        v
                    );
                    assert_eq!(src.contains("return ReliefColorDepth(vec4f(result"), d);
                    assert_eq!(src.contains("deferred_ambient_lighting(relief_world"), d);
                    continue;
                }
                assert_eq!(src.contains("out.sss_profile = with_relief_visibility"), v);
                assert_eq!(src.contains("let ndc_prev = relief_previous_ndc("), d);
                let early =
                    FrameResources::early_surface_source(&src, host == "forward_fill").unwrap();
                validate_wgsl(&early)
                    .unwrap_or_else(|e| panic!("{host} prepass, mode {mode}: {e}"));
                assert_eq!(early.contains("ff: bool) -> @builtin(frag_depth) f32"), d);
                if d {
                    let write = if host == "gbuffer" {
                        "return surface.relief.depth;"
                    } else {
                        "return relief_hit.depth;"
                    };
                    assert!(early.contains(write), "{host}");
                }
            }
        }
    }
}
