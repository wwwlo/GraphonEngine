//! Runtime material texture sampling rewrite.
//!
//! The logical layer in scene/material/Shader Graph data is a *logical ID*,
//! not the physical layer once native BC pools are enabled. All standard
//! textureSample calls targeting the legacy material arrays are rewritten
//! to a common descriptor-table-aware sampler. Non-material textures
//! (shadow atlas, GI, water, post) are left unchanged.
//!
//! This transformation occurs after import resolution and before the wgpu
//! shader module is created. Offline Shader Graph conformance continues
//! validating the legacy source; it does not require optional GPU features.

use super::texture_descriptor_table::supports_native_material_sampling;
use wgpu::Device;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeMaterialPass {
    Frame,
    Shadow,
    PostSky,
}

/// The engine-owned material slots are identified by their typed Naga
/// resource declarations. Variable names are not part of their identity.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct MaterialTextureBindings {
    color: Option<String>,
    data: Option<String>,
}

impl MaterialTextureBindings {
    fn role(&self, name: &str) -> Option<u32> {
        if self.color.as_deref() == Some(name) {
            Some(0)
        } else if self.data.as_deref() == Some(name) {
            Some(1)
        } else {
            None
        }
    }
}

fn material_texture_bindings(
    source: &str,
    pass: NativeMaterialPass,
) -> Option<MaterialTextureBindings> {
    let module = naga::front::wgsl::parse_str(source).ok()?;
    material_texture_bindings_from_module(&module, pass)
}

fn material_texture_bindings_from_module(
    module: &naga::Module,
    pass: NativeMaterialPass,
) -> Option<MaterialTextureBindings> {
    use naga::{AddressSpace, ImageClass, ImageDimension, ScalarKind, TypeInner};
    let group = match pass {
        NativeMaterialPass::Frame | NativeMaterialPass::Shadow => 0,
        NativeMaterialPass::PostSky => 1,
    };
    let (color_bindings, data_binding): (&[u32], u32) = match pass {
        NativeMaterialPass::Frame => (&[3], 6),
        // Some shadow pipelines inherit the frame texture slot; others
        // bind the shadow material texture at slot 4.
        NativeMaterialPass::Shadow => (&[4, 3], 9),
        NativeMaterialPass::PostSky => (&[3], 5),
    };
    let mut found = MaterialTextureBindings::default();
    for (_, global) in module.global_variables.iter() {
        let Some(binding) = global.binding.as_ref() else {
            continue;
        };
        if binding.group != group || global.space != AddressSpace::Handle {
            continue;
        }
        let TypeInner::Image {
            dim: ImageDimension::D2,
            arrayed: true,
            class:
                ImageClass::Sampled {
                    kind: ScalarKind::Float,
                    multi: false,
                },
        } = &module.types[global.ty].inner
        else {
            continue;
        };
        let Some(name) = global.name.as_ref() else {
            continue;
        };
        if color_bindings.contains(&binding.binding) {
            if found.color.is_none() || binding.binding == color_bindings[0] {
                found.color = Some(name.clone());
            }
        } else if binding.binding == data_binding {
            found.data = Some(name.clone());
        }
    }
    found.color.as_ref()?;
    Some(found)
}

/// An edit at an exact Naga IR expression span. Naga's WGSL frontend
/// records the *identifier* span for a builtin invocation, so replacing
/// the identifier and inserting its native role after the opening '(' keeps
/// arbitrarily nested arguments, comments and user identifiers untouched.
#[derive(Clone, Debug)]
struct NagaSourceEdit {
    range: std::ops::Range<usize>,
    replacement: String,
}

/// WGSL allows whitespace and comments between the callee and '('.
/// Only advance through syntax trivia, never a later unrelated call.
fn wgsl_call_open(source: &str, from: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut i = from;
    loop {
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        if bytes.get(i..i + 2) == Some(b"//") {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes.get(i..i + 2) == Some(b"/*") {
            i += 2;
            let mut depth = 1u32;
            while depth != 0 {
                if bytes.get(i..i + 2) == Some(b"/*") {
                    depth += 1;
                    i += 2;
                } else if bytes.get(i..i + 2) == Some(b"*/") {
                    depth -= 1;
                    i += 2;
                } else if i < bytes.len() {
                    i += 1;
                } else {
                    return None;
                }
            }
        } else {
            return (bytes.get(i) == Some(&b'(')).then_some(i);
        }
    }
}

/// Find calls to the project's triplanar helper through Naga's typed
/// Statement::Call arguments and CallResult source spans. The helper
/// definition itself is NOT rewritten, and a call forwarding a texture
/// parameter or a non-material resource is left alone.
fn collect_typed_triplanar_calls(
    source: &str,
    module: &naga::Module,
    function: &naga::Function,
    block: &naga::Block,
    bindings: &MaterialTextureBindings,
    edits: &mut Vec<NagaSourceEdit>,
) -> Option<usize> {
    use naga::{Expression, Statement};
    let mut rewritten = 0;
    for statement in block.iter() {
        match statement {
            Statement::Call {
                function: target,
                arguments,
                result: Some(result),
            } => {
                let Some(name) = module.functions[*target].name.as_deref() else {
                    continue;
                };
                let (replacement, arity) = match name {
                    "sg_triplanar" => ("graphon_native_triplanar", 7),
                    "sg_triplanar_lod" => ("graphon_native_triplanar_lod", 8),
                    "sg_triplanar_bias" => ("graphon_native_triplanar_bias", 8),
                    "sg_triplanar_grad" => ("graphon_native_triplanar_grad", 9),
                    _ => continue,
                };
                if arguments.len() != arity {
                    continue;
                }
                let Expression::GlobalVariable(texture) =
                    function.expressions[*arguments.first()?]
                else {
                    continue;
                };
                let Some(texture_name) = module.global_variables[texture].name.as_deref() else {
                    continue;
                };
                let Some(role) = bindings.role(texture_name) else {
                    continue;
                };
                let span = function.expressions.get_span(*result).to_range()?;
                let slice = source.get(span.clone())?;
                if !slice.starts_with(name) {
                    // Unexpected frontend span: do not guess a source offset.
                    return None;
                }
                let name_span = span.start..span.start + name.len();
                let open = wgsl_call_open(source, name_span.end)?;
                edits.push(NagaSourceEdit {
                    range: name_span,
                    replacement: replacement.into(),
                });
                edits.push(NagaSourceEdit {
                    range: open + 1..open + 1,
                    replacement: format!("{role}u, "),
                });
                rewritten += 1;
            }
            Statement::Block(child) => {
                rewritten += collect_typed_triplanar_calls(
                    source, module, function, child, bindings, edits,
                )?;
            }
            Statement::If { accept, reject, .. } => {
                rewritten += collect_typed_triplanar_calls(
                    source, module, function, accept, bindings, edits,
                )?;
                rewritten += collect_typed_triplanar_calls(
                    source, module, function, reject, bindings, edits,
                )?;
            }
            Statement::Loop {
                body, continuing, ..
            } => {
                rewritten +=
                    collect_typed_triplanar_calls(source, module, function, body, bindings, edits)?;
                rewritten += collect_typed_triplanar_calls(
                    source, module, function, continuing, bindings, edits,
                )?;
            }
            Statement::Switch { cases, .. } => {
                for case in cases {
                    rewritten += collect_typed_triplanar_calls(
                        source, module, function, &case.body, bindings, edits,
                    )?;
                }
            }
            _ => {}
        }
    }
    Some(rewritten)
}

/// Resolve a query's logical material layer from the nearest typed
/// ImageSample of the *same* texture in this function. That covers alpha
/// cutout in Mesh/Forward/Shadow/Particles without relying on fixed variable
/// names or an unrelated query in another function. RT footprint helpers
/// have no sample, so use their explicitly declared logical-layer argument.
fn logical_layer_identifier(
    function: &naga::Function,
    handle: naga::Handle<naga::Expression>,
) -> Option<String> {
    use naga::Expression;
    if let Some(name) = function.named_expressions.get(&handle) {
        return Some(name.clone());
    }
    match function.expressions[handle] {
        Expression::Load { pointer } => logical_layer_identifier(function, pointer),
        Expression::As { expr, .. } => logical_layer_identifier(function, expr),
        Expression::LocalVariable(local) => function.local_variables[local].name.clone(),
        Expression::FunctionArgument(index) => function
            .arguments
            .get(index as usize)
            .and_then(|argument| argument.name.clone()),
        _ => None,
    }
}

fn material_query_layer(
    function: &naga::Function,
    image: naga::Handle<naga::Expression>,
    query_start: usize,
) -> Option<String> {
    use naga::Expression;
    // A single WGSL global may have multiple distinct expression handles
    // in the function arena. Compare the typed GlobalVariable identity,
    // never the use-site expression handle.
    let Expression::GlobalVariable(query_global) = function.expressions[image] else {
        return None;
    };
    let sample_layer = function
        .expressions
        .iter()
        .filter_map(|(handle, expression)| {
            let Expression::ImageSample {
                image: sampled_image,
                array_index: Some(array_index),
                ..
            } = expression
            else {
                return None;
            };
            let Expression::GlobalVariable(sample_global) = function.expressions[*sampled_image]
            else {
                return None;
            };
            if sample_global != query_global {
                return None;
            }
            let name = logical_layer_identifier(function, *array_index)?;
            let span = function.expressions.get_span(handle).to_range()?;
            Some((span.start.abs_diff(query_start), name))
        })
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, name)| name);
    if sample_layer.is_some() {
        return sample_layer;
    }
    // RT LOD queries are in helpers that receive a logical layer but do
    // not sample in the same function. A *declared argument* is required;
    // never guess a local identifier based on the rendering pass.
    function
        .arguments
        .iter()
        .find(|argument| argument.name.as_deref() == Some("layer"))
        .and_then(|argument| argument.name.clone())
}

/// The source span of a Naga image-query mip expression provides the exact
/// input to preserve for physical-pool dimensions. No textual query pattern
/// or forced base mip is necessary.
fn image_query_mip(
    source: &str,
    function: &naga::Function,
    level: Option<naga::Handle<naga::Expression>>,
) -> Option<String> {
    match level {
        None => Some("0u".into()),
        Some(expression) => {
            let range = function.expressions.get_span(expression).to_range()?;
            let text = source.get(range)?.trim();
            (!text.is_empty()).then(|| format!("u32({text})"))
        }
    }
}

/// Convert the actual Naga ImageSample and ImageQuery operations that use
/// an engine-owned material array. This does not depend on textual WGSL
/// declarations or global string matching of textureSample* calls. Parsing
/// happens once; unrecognized image sources and builtin overloads remain
/// completely unchanged.
fn rewrite_typed_material_calls(
    source: &str,
    pass: NativeMaterialPass,
) -> Option<(String, usize, MaterialTextureBindings)> {
    use naga::{Expression, ImageQuery, SampleLevel};
    let module = naga::front::wgsl::parse_str(source).ok()?;
    let bindings = material_texture_bindings_from_module(&module, pass)?;
    let mut edits = Vec::<NagaSourceEdit>::new();
    let mut converted = 0usize;

    for function in module
        .functions
        .iter()
        .map(|(_, f)| f)
        .chain(module.entry_points.iter().map(|ep| &ep.function))
    {
        for (expr_handle, expr) in function.expressions.iter() {
            let (image, is_sample) = match expr {
                Expression::ImageSample {
                    image,
                    gather: None,
                    depth_ref: None,
                    offset: None,
                    ..
                } => (*image, true),
                Expression::ImageQuery {
                    image,
                    query: ImageQuery::NumLayers | ImageQuery::NumLevels | ImageQuery::Size { .. },
                } => (*image, false),
                _ => continue,
            };
            let Expression::GlobalVariable(global_handle) = function.expressions[image] else {
                // Texture parameters passed into custom helper functions
                // have no fixed material role at definition time.
                continue;
            };
            let name = module.global_variables[global_handle].name.as_deref()?;
            let Some(role) = bindings.role(name) else {
                continue;
            };
            let span = function.expressions.get_span(expr_handle).to_range()?;
            let builtin = source.get(span.clone())?;
            let open = wgsl_call_open(source, span.end)?;
            if is_sample {
                let Expression::ImageSample { level, .. } = expr else {
                    unreachable!();
                };
                let replacement = match (builtin, level) {
                    ("textureSample", SampleLevel::Auto) => "graphon_native_sample",
                    ("textureSampleLevel", SampleLevel::Exact(_) | SampleLevel::Zero) => {
                        "graphon_native_sample_level"
                    }
                    ("textureSampleBias", SampleLevel::Bias(_)) => "graphon_native_sample_bias",
                    ("textureSampleGrad", SampleLevel::Gradient { .. }) => {
                        "graphon_native_sample_grad"
                    }
                    _ => continue,
                };
                edits.push(NagaSourceEdit {
                    range: span,
                    replacement: replacement.into(),
                });
                edits.push(NagaSourceEdit {
                    range: open + 1..open + 1,
                    replacement: format!("{role}u, "),
                });
            } else {
                let Expression::ImageQuery { query, .. } = expr else {
                    unreachable!();
                };
                let replacement = match (builtin, query) {
                    ("textureNumLayers", ImageQuery::NumLayers) => {
                        let desc = if role == 0 {
                            "graphon_native_color_desc"
                        } else {
                            "graphon_native_data_desc"
                        };
                        format!("{desc}[0].slot_plus_one")
                    }
                    ("textureDimensions", ImageQuery::Size { level }) => {
                        let Some(layer) = material_query_layer(function, image, span.start) else {
                            continue;
                        };
                        let mip = image_query_mip(source, function, *level)?;
                        format!("graphon_native_dimensions({role}u, {name}, i32({layer}), {mip})")
                    }
                    ("textureNumLevels", ImageQuery::NumLevels) => {
                        let Some(layer) = material_query_layer(function, image, span.start) else {
                            continue;
                        };
                        format!("graphon_native_levels({role}u, {name}, i32({layer}))")
                    }
                    _ => continue,
                };
                let close = find_call_end(source, open)?;
                edits.push(NagaSourceEdit {
                    range: span.start..close + 1,
                    replacement,
                });
            }
            converted += 1;
        }
        converted += collect_typed_triplanar_calls(
            source,
            &module,
            function,
            &function.body,
            &bindings,
            &mut edits,
        )?;
    }
    // Apply from right to left so all ranges keep their original Naga
    // offsets. Insertions at '(' occur after the callee replacement.
    edits.sort_unstable_by(|a, b| b.range.start.cmp(&a.range.start));
    let mut output = source.to_owned();
    for edit in edits {
        output.replace_range(edit.range, &edit.replacement);
    }
    Some((output, converted, bindings))
}

/// Find the matching WGSL call ')' without interpreting parentheses in
/// line or nested block comments as syntax. The Naga span supplies the
/// exact opening offset; this scan never searches for a callee by name.
fn find_call_end(source: &str, open: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(open) != Some(&b'(') {
        return None;
    }
    let mut i = open;
    let mut depth = 0usize;
    while i < bytes.len() {
        if bytes.get(i..i + 2) == Some(b"//") {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes.get(i..i + 2) == Some(b"/*") {
            i += 2;
            let mut comments = 1usize;
            while comments > 0 {
                if bytes.get(i..i + 2) == Some(b"/*") {
                    comments += 1;
                    i += 2;
                } else if bytes.get(i..i + 2) == Some(b"*/") {
                    comments -= 1;
                    i += 2;
                } else if i < bytes.len() {
                    i += 1;
                } else {
                    return None;
                }
            }
            continue;
        }
        match bytes[i] {
            b'(' => depth += 1,
            b')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

pub fn native_material_source(device: &Device, source: String, pass: NativeMaterialPass) -> String {
    if !supports_native_material_sampling(device) {
        return source;
    }
    // Naga identifies both the engine resource and each actual builtin
    // image operation. Perform all edits at their original source spans;
    // no repeated textual textureSample* search, including nested calls.
    let Some((mut output, count, _bindings)) = rewrite_typed_material_calls(&source, pass) else {
        return source;
    };
    if count == 0 {
        return output;
    }
    // Size and mip queries now use typed ImageQuery operations and the
    // logical layer of the corresponding material sample or RT argument.
    // There are no textual RT/alpha dimension substitutions in this path.
    if output.contains("graphon_native_triplanar") {
        output.push_str(&native_triplanar());
    }
    let base = match pass {
        NativeMaterialPass::Frame => 8,
        NativeMaterialPass::Shadow => 16,
        NativeMaterialPass::PostSky => 7,
    };
    let slots = super::texture_descriptor_table::native_pool_slots(device) as u32;
    output.push('\n');
    output.push_str(&native_extension(
        base,
        slots,
        pass == NativeMaterialPass::PostSky,
    ));
    output
}

// Specialize the shared projections because the texture parameter inside
// sg_triplanar no longer identifies the material role.
fn native_triplanar() -> String {
    include_str!("../../../../shaders/common.wgsl")
        .split_once("// GRAPHON_TRIPLANAR_BEGIN")
        .unwrap()
        .1
        .split_once("// GRAPHON_TRIPLANAR_END")
        .unwrap()
        .0
        .replace("fn sg_triplanar", "fn graphon_native_triplanar")
        .replace("(t: texture_2d_array", "(role: u32, t: texture_2d_array")
        .replace("textureSample(t,", "graphon_native_sample(role, t,")
        .replace(
            "textureSampleLevel(t,",
            "graphon_native_sample_level(role, t,",
        )
        .replace(
            "textureSampleBias(t,",
            "graphon_native_sample_bias(role, t,",
        )
        .replace(
            "textureSampleGrad(t,",
            "graphon_native_sample_grad(role, t,",
        )
}

fn native_extension(base: u32, slots: u32, post: bool) -> String {
    let data = base + 1 + slots;
    let template = include_str!("../../../../shaders/material_native_inline.wgsl")
        .replace("__C_DESC__", &base.to_string())
        .replace("__D_DESC__", &data.to_string());
    let mut extension = String::new();
    for line in template.lines() {
        if line.contains("__SLOT__") && !line.starts_with("//") {
            for slot in 0..slots {
                extension.push_str(
                    &line
                        .replace("__SLOT__", &slot.to_string())
                        .replace("__INDEX__", &(slot + 1).to_string())
                        .replace("__C_VIEW__", &(base + 1 + slot).to_string())
                        .replace("__D_VIEW__", &(data + 1 + slot).to_string()),
                );
                extension.push('\n');
            }
        } else {
            extension.push_str(line);
            extension.push('\n');
        }
    }
    if post {
        extension.replace("@group(0)", "@group(1)")
    } else {
        extension
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn naga_image_spans_expose_calls() {
        let source = r#"
@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(5) var samp: sampler;
fn f(uv: vec2f) -> vec4f {
    return textureSampleLevel(material_tex, samp, uv, 1, 0.0) +
        textureSampleLevel(material_tex, samp, uv, 2, 1.0);
}
"#;
        let module = naga::front::wgsl::parse_str(source).unwrap();
        let spans = module
            .functions
            .iter()
            .flat_map(|(_, func)| {
                func.expressions.iter().filter_map(|(handle, expr)| {
                    matches!(expr, naga::Expression::ImageSample { .. })
                        .then(|| source.get(func.expressions.get_span(handle).to_range()?))
                        .flatten()
                })
            })
            .collect::<Vec<_>>();
        assert_eq!(spans, ["textureSampleLevel", "textureSampleLevel"]);
        let (output, count, _) = rewrite_typed_material_calls(source, NativeMaterialPass::Frame)
            .expect("Naga typed image rewrite");
        assert_eq!(count, 2);
        assert_eq!(output.matches("graphon_native_sample_level(0u,").count(), 2);
    }

    #[test]
    fn triplanar_routes_all_projections_by_typed_material_role() {
        let helpers = super::native_triplanar();
        assert_eq!(helpers.matches("role, t,").count(), 12);
        let source = r#"
@group(1) @binding(3) var material_tex: texture_2d_array<f32>;
@group(1) @binding(5) var material_data_tex: texture_2d_array<f32>;
@group(1) @binding(6) var sample_state: sampler;
@group(1) @binding(12) var terrain: texture_2d_array<f32>;
fn sg_triplanar(t: texture_2d_array<f32>, s: sampler, a: f32, b: f32, c: f32, d: f32, e: f32) -> vec4f {
    return vec4f(0.0);
}
fn sg_triplanar_lod(t: texture_2d_array<f32>, s: sampler, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> vec4f {
    return vec4f(0.0);
}
fn sg_triplanar_bias(t: texture_2d_array<f32>, s: sampler, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> vec4f {
    return vec4f(0.0);
}
fn sg_triplanar_grad(t: texture_2d_array<f32>, s: sampler, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32, g: f32) -> vec4f {
    return vec4f(0.0);
}
@fragment
fn fs() -> @location(0) vec4f {
    let a = sg_triplanar(material_tex, sample_state, 1., 2., 3., 4., 5.);
    let b = sg_triplanar_lod(material_data_tex, sample_state, 1., 2., 3., 4., 5., 6.);
    let c = sg_triplanar_bias(material_tex, sample_state, 1., 2., 3., 4., 5., 6.);
    let d = sg_triplanar_grad(material_data_tex, sample_state, 1., 2., 3., 4., 5., 6., 7.);
    let e = sg_triplanar(terrain, sample_state, 1., 2., 3., 4., 5.);
    // sg_triplanar(material_tex, sample_state, 1., 2., 3., 4., 5.)
    return a + b + c + d + e;
}
"#;
        let (output, count, _) = rewrite_typed_material_calls(source, NativeMaterialPass::PostSky)
            .expect("typed Naga custom function calls");
        assert_eq!(count, 4);
        for (function, role, texture) in [
            ("graphon_native_triplanar", 0, "material_tex"),
            ("graphon_native_triplanar_lod", 1, "material_data_tex"),
            ("graphon_native_triplanar_bias", 0, "material_tex"),
            ("graphon_native_triplanar_grad", 1, "material_data_tex"),
        ] {
            assert!(
                output.contains(&format!("{function}({role}u, {texture},")),
                "{function}"
            );
        }
        assert!(output.contains("fn sg_triplanar("));
        assert!(output.contains("sg_triplanar(terrain, sample_state"));
        assert!(output.contains("// sg_triplanar(material_tex, sample_state"));
    }

    #[test]
    #[ignore = "requires hardware GPU with fixed native material sampling"]
    fn native_rgba8_stock_pipeline_gpu_smoke() {
        use crate::resources::physical_texture_pools::TextureRole;
        use crate::textures::TextureLibrary;
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("hardware GPU");
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        if adapter.limits().max_sampled_textures_per_shader_stage < 48 {
            eprintln!("fixed native material sampling not supported by this adapter");
            return;
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("native RGBA8 stock material smoke"),
            required_limits: graphon_gfx::desktop_limits(&adapter),
            ..Default::default()
        }))
        .expect("hardware device");
        assert!(super::supports_native_material_sampling(&device));
        let mut resources = crate::resources::FrameResources::new(
            &device,
            wgpu::TextureFormat::Bgra8UnormSrgb,
            (64, 64),
            (64, 64),
            crate::passes::gbuffer::NormalsMode::default(),
        );
        let mut colors = TextureLibrary::with_white_layer();
        let mut data = TextureLibrary::with_white_layer();
        let color_id = colors.push("procedural-native-color".into(), &[255, 0, 0, 255], 1, 1);
        let data_id = data.push("procedural-native-data".into(), &[128, 128, 255, 255], 1, 1);
        assert!(colors.asset(color_id as usize).native.is_none());
        assert!(data.asset(data_id as usize).native.is_none());
        let before = resources.legacy_rgba_reserved_bytes();
        let (_, _, bytes, resized) = resources.ensure_textures(&device, &queue, &colors, &data);
        assert!(bytes > 0 && resized > 0);
        let desc_color = resources
            .gpu_texture_descriptor(TextureRole::Color, color_id)
            .unwrap();
        let desc_data = resources
            .gpu_texture_descriptor(TextureRole::Data, data_id)
            .unwrap();
        assert_ne!(
            desc_color.slot_plus_one, 0,
            "ordinary RGBA color must be native"
        );
        assert_ne!(
            desc_data.slot_plus_one, 0,
            "ordinary RGBA data must be native"
        );
        assert_eq!(
            resources.material_tex_layers, 2,
            "only reserved compatibility sentinels"
        );
        assert_eq!(resources.material_data_tex_layers, 2);
        assert!(resources.legacy_rgba_reserved_bytes() < before);
        assert!(resources.native_texture_pool_reserved_bytes() > 0);
        assert_eq!(resources.legacy_rgba_compatibility_duplicate_bytes(), 0);

        let graph = crate::shader_graph::ShaderGraph::new_surface("native rgba8 smoke");
        let generated =
            crate::shader_graph::fragment_source(crate::shader_graph::MESH_WGSL, Some(&graph))
                .expect("surface shader");
        let native = native_material_source(
            &device,
            crate::resources::resolve_imports(&generated),
            NativeMaterialPass::Frame,
        );
        assert!(native.contains("graphon_native_sample"));
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("native RGBA8 surface pipeline"),
            source: wgpu::ShaderSource::Wgsl(native.into()),
        });
        let (_pipeline, _skinned) = resources.build_surface_pipelines(
            &device,
            &module,
            "native RGBA8 stock pipeline",
            crate::shader_graph::SgRenderState::default(),
        );

        assert!(colors.replace_layer(color_id as usize, &[0, 255, 0, 255], 1, 1));
        let (rgba_uploads, data_uploads, uploaded_bytes, descriptor_writes) = resources
            .upload_texture_layers_subset(
                &device,
                &queue,
                &colors,
                &data,
                &[color_id as usize],
                &[],
            );
        assert_eq!((rgba_uploads, data_uploads), (0, 0));
        assert_eq!(descriptor_writes, 0);
        assert!(
            uploaded_bytes > 0,
            "native pool must receive the dirty mip chain"
        );
        assert_eq!(
            resources.gpu_texture_descriptor(TextureRole::Color, color_id),
            Some(desc_color),
            "hot reload within the RGBA8 pool must keep logical->physical mapping"
        );

        assert!(colors.set_native_rgba_enabled(color_id, false));
        resources.upload_texture_layers_subset(
            &device,
            &queue,
            &colors,
            &data,
            &[color_id as usize],
            &[],
        );
        assert_eq!(
            resources
                .gpu_texture_descriptor(TextureRole::Color, color_id)
                .unwrap()
                .slot_plus_one,
            0,
            "forced compatibility path must remain functional"
        );
        assert_eq!(resources.material_tex_layers, 3);

        assert!(colors.set_native_rgba_enabled(color_id, true));
        resources.upload_texture_layers_subset(
            &device,
            &queue,
            &colors,
            &data,
            &[color_id as usize],
            &[],
        );
        assert_ne!(
            resources
                .gpu_texture_descriptor(TextureRole::Color, color_id)
                .unwrap()
                .slot_plus_one,
            0
        );
        assert_eq!(resources.material_tex_layers, 2);
    }

    /// An isolated fallback hot reload must upload only the changed RGBA8
    /// layers, while a later native promotion must repack even untouched
    /// fallback pixels at their newly assigned physical layers.
    #[test]
    #[ignore = "requires hardware GPU with fixed native material sampling"]
    fn native_dirty_fallback_upload_and_membership_remap_gpu() {
        use crate::resources::physical_texture_pools::TextureRole;
        use crate::textures::{TextureLibrary, TEXTURE_SIZE};
        use wgpu::{
            BufferDescriptor, BufferUsages, CommandEncoderDescriptor, Extent3d, MapMode, Origin3d,
            PollType, TexelCopyBufferInfo, TexelCopyBufferLayout, TexelCopyTextureInfo,
            TextureAspect,
        };
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("hardware GPU");
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        if adapter.limits().max_sampled_textures_per_shader_stage < 48 {
            eprintln!("fixed native material sampling not supported by this adapter");
            return;
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("native dirty fallback isolation GPU test"),
            required_limits: graphon_gfx::desktop_limits(&adapter),
            ..Default::default()
        }))
        .expect("hardware device");
        let mut resources = crate::resources::FrameResources::new(
            &device,
            wgpu::TextureFormat::Bgra8UnormSrgb,
            (64, 64),
            (64, 64),
            crate::passes::gbuffer::NormalsMode::default(),
        );
        let mut colors = TextureLibrary::with_white_layer();
        let mut data = TextureLibrary::with_white_layer();
        let changed_color = colors.push("dirty-fallback-color".into(), &[6, 7, 8, 255], 1, 1);
        let stable_color = colors.push("stable-fallback-color".into(), &[1, 2, 3, 255], 1, 1);
        let native_color = colors.push("native-color".into(), &[22, 33, 44, 255], 1, 1);
        let changed_data = data.push("dirty-fallback-data".into(), &[9, 10, 11, 255], 1, 1);
        for id in [changed_color, stable_color] {
            assert!(colors.set_native_rgba_enabled(id, false));
        }
        assert!(data.set_native_rgba_enabled(changed_data, false));
        resources.ensure_textures(&device, &queue, &colors, &data);
        assert_ne!(
            resources
                .gpu_texture_descriptor(TextureRole::Color, native_color)
                .unwrap()
                .slot_plus_one,
            0
        );
        let old_changed = resources
            .gpu_texture_descriptor(TextureRole::Color, changed_color)
            .unwrap();
        let old_stable = resources
            .gpu_texture_descriptor(TextureRole::Color, stable_color)
            .unwrap();
        let old_data = resources
            .gpu_texture_descriptor(TextureRole::Data, changed_data)
            .unwrap();
        assert_eq!(
            (old_changed.layer, old_stable.layer, old_data.layer),
            (2, 3, 2)
        );
        let unchanged_gen = resources.texture_gens[stable_color as usize];
        let old_layers = resources.material_tex_layers;
        assert!(colors.replace_layer(changed_color as usize, &[20, 30, 40, 255], 1, 1));
        assert!(data.replace_layer(changed_data as usize, &[50, 60, 70, 255], 1, 1));
        let (color_uploads, data_uploads, uploaded_bytes, descriptor_writes) = resources
            .upload_texture_layers_subset(
                &device,
                &queue,
                &colors,
                &data,
                &[changed_color as usize, changed_color as usize],
                &[changed_data as usize],
            );
        assert_eq!((color_uploads, data_uploads, descriptor_writes), (1, 1, 0));
        let color_asset = colors.asset(changed_color as usize);
        let data_asset = data.asset(changed_data as usize);
        let mip_bytes = |asset: &crate::textures::TextureAsset| {
            (asset.rgba.len() + asset.mips.iter().map(Vec::len).sum::<usize>()) as u64
        };
        assert_eq!(
            uploaded_bytes,
            mip_bytes(color_asset) + mip_bytes(data_asset)
        );
        assert_eq!(resources.material_tex_layers, old_layers);
        assert_eq!(resources.texture_gens[stable_color as usize], unchanged_gen);
        assert_eq!(
            resources.gpu_texture_descriptor(TextureRole::Color, changed_color),
            Some(old_changed)
        );
        assert_eq!(
            resources.gpu_texture_descriptor(TextureRole::Color, stable_color),
            Some(old_stable)
        );

        let face_bytes = (TEXTURE_SIZE * TEXTURE_SIZE * 4) as u64;
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("native dirty fallback readback"),
            size: face_bytes * 2,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("native dirty fallback pixel copies"),
        });
        for (texture, layer, offset) in [
            (&resources.material_tex, old_changed.layer, 0_u64),
            (&resources.material_data_tex, old_data.layer, face_bytes),
        ] {
            encoder.copy_texture_to_buffer(
                TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: Origin3d {
                        x: 0,
                        y: 0,
                        z: layer,
                    },
                    aspect: TextureAspect::All,
                },
                TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: TexelCopyBufferLayout {
                        offset,
                        bytes_per_row: Some(TEXTURE_SIZE * 4),
                        rows_per_image: Some(TEXTURE_SIZE),
                    },
                },
                Extent3d {
                    width: TEXTURE_SIZE,
                    height: TEXTURE_SIZE,
                    depth_or_array_layers: 1,
                },
            );
        }
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(MapMode::Read, move |result| tx.send(result).unwrap());
        device.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        {
            let pixels = slice.get_mapped_range().unwrap();
            assert_eq!(&pixels[0..4], &[20, 30, 40, 255]);
            assert_eq!(
                &pixels[face_bytes as usize..face_bytes as usize + 4],
                &[50, 60, 70, 255]
            );
        }
        readback.unmap();

        // Promotion changes the fallback layout of an untouched texture.
        // The slow remap must explicitly invalidate cached RGBA generations,
        // even though sync_dirty has already updated the descriptor table.
        assert!(colors.set_native_rgba_enabled(changed_color, true));
        resources.upload_texture_layers_subset(
            &device,
            &queue,
            &colors,
            &data,
            &[changed_color as usize],
            &[],
        );
        let new_stable = resources
            .gpu_texture_descriptor(TextureRole::Color, stable_color)
            .unwrap();
        assert_eq!(new_stable.layer, 2);
        assert_eq!(new_stable.slot_plus_one, 0);
        assert_eq!(resources.material_tex_layers, old_layers - 1);
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("native dirty fallback remap readback"),
        });
        encoder.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture: &resources.material_tex,
                mip_level: 0,
                origin: Origin3d {
                    x: 0,
                    y: 0,
                    z: new_stable.layer,
                },
                aspect: TextureAspect::All,
            },
            TexelCopyBufferInfo {
                buffer: &readback,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(TEXTURE_SIZE * 4),
                    rows_per_image: Some(TEXTURE_SIZE),
                },
            },
            Extent3d {
                width: TEXTURE_SIZE,
                height: TEXTURE_SIZE,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(MapMode::Read, move |result| tx.send(result).unwrap());
        device.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        {
            let pixels = slice.get_mapped_range().unwrap();
            assert_eq!(
                &pixels[0..4],
                &[1, 2, 3, 255],
                "remapped untouched fallback must preserve its own RGBA pixels"
            );
        }
        readback.unmap();
    }

    #[test]
    #[ignore = "requires hardware GPU with native BC sampling"]
    fn native_material_stock_pipeline_gpu_smoke() {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("hardware GPU");
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        // Deliberately omit bindless features: the fixed pool bindings must
        // work on hardware that cannot index a texture binding array.
        let features = wgpu::Features::TEXTURE_COMPRESSION_BC;
        if !adapter.features().contains(features)
            || adapter.limits().max_sampled_textures_per_shader_stage < 48
        {
            eprintln!("native BC or 48 sampled textures per stage unavailable");
            return;
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("native stock material pipeline smoke"),
            required_features: features,
            required_limits: graphon_gfx::desktop_limits(&adapter),
            ..Default::default()
        }))
        .expect("native stock GPU device");
        assert!(super::supports_native_material_sampling(&device));
        assert!(!crate::resources::texture_descriptor_table::supports_native_descriptors(&device));
        let mut resources = crate::resources::FrameResources::new(
            &device,
            wgpu::TextureFormat::Bgra8UnormSrgb,
            (64, 64),
            (64, 64),
            crate::passes::gbuffer::NormalsMode::default(),
        );
        // A BC1 asset and an ordinary RGBA fallback must coexist without
        // duplicating the BC1 image in VRAM. Logical IDs stay unchanged.
        use crate::resources::physical_texture_pools::TextureRole;
        use crate::textures::{
            NativeTextureFormat, NativeTextureMip, NativeTexturePayload, TextureLibrary,
        };
        let rgba = vec![255u8; 4 * 4 * 4];
        let mut colors = TextureLibrary::with_white_layer();
        let data = TextureLibrary::with_white_layer();
        let native_id = colors.push("gpu-bc1".into(), &rgba, 4, 4);
        let fallback_id = colors.push("gpu-png".into(), &rgba, 4, 4);
        // Keep this legacy compatibility smoke independent from the new
        // native RGBA8 route; the latter has its own hardware test.
        assert!(colors.set_native_rgba_enabled(fallback_id, false));
        assert!(colors.set_native_rgba_enabled(native_id, false));
        let native_payload = NativeTexturePayload {
            format: NativeTextureFormat::Bc1,
            srgb: false,
            mips: vec![NativeTextureMip {
                width: 4,
                height: 4,
                bytes: vec![0x00, 0xF8, 0, 0, 0, 0, 0, 0],
            }],
        };
        colors
            .set_native_texture(native_id, Some(native_payload.clone()))
            .unwrap();
        let old_allocated_bytes = resources.legacy_rgba_reserved_bytes();
        let (_, _, bytes, resized) = resources.ensure_textures(&device, &queue, &colors, &data);
        assert!(bytes > 0 && resized > 0);
        assert_eq!(resources.material_tex_layers, 3);
        assert_eq!(resources.material_data_tex_layers, 2);
        let native = resources
            .gpu_texture_descriptor(TextureRole::Color, native_id)
            .unwrap();
        assert_ne!(
            native.slot_plus_one, 0,
            "BC1 must use the native texture pool"
        );
        let fallback = resources
            .gpu_texture_descriptor(TextureRole::Color, fallback_id)
            .unwrap();
        assert_eq!(fallback.slot_plus_one, 0);
        assert_eq!(
            fallback.layer, 2,
            "fallback layer must be packed, not native logical ID"
        );
        assert!(resources.legacy_rgba_reserved_bytes() < old_allocated_bytes);
        assert_eq!(resources.legacy_rgba_compatibility_duplicate_bytes(), 0);
        // A hot-reimport changing representation must repack only fallback
        // slices and must restore the compact allocation when native returns.
        colors.set_native_texture(native_id, None).unwrap();
        resources.upload_texture_layers_subset(
            &device,
            &queue,
            &colors,
            &data,
            &[native_id as usize],
            &[],
        );
        assert_eq!(resources.material_tex_layers, 4);
        assert_eq!(
            resources
                .gpu_texture_descriptor(TextureRole::Color, fallback_id)
                .unwrap()
                .layer,
            3
        );
        colors
            .set_native_texture(native_id, Some(native_payload))
            .unwrap();
        resources.upload_texture_layers_subset(
            &device,
            &queue,
            &colors,
            &data,
            &[native_id as usize],
            &[],
        );
        assert_eq!(resources.material_tex_layers, 3);
        assert_eq!(
            resources
                .gpu_texture_descriptor(TextureRole::Color, fallback_id)
                .unwrap()
                .layer,
            2
        );
        for shader in [
            include_str!("../../../../shaders/gi_trace.wgsl"),
            include_str!("../../../../shaders/pathtrace.wgsl"),
            include_str!("../../../../shaders/gtao.wgsl"),
            include_str!("../../../../shaders/ssr_fallback.wgsl"),
        ] {
            let resolved = crate::resources::resolve_ray_source(shader, true);
            let native = native_material_source(&device, resolved, NativeMaterialPass::Frame);
            assert!(native.contains("graphon_native_levels(1u, material_data_tex"));
            assert!(!native.contains("textureSampleLevel(material_tex"));
            let _module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("RT native material GPU smoke"),
                source: wgpu::ShaderSource::Wgsl(native.into()),
            });
        }
        // Shader Graph variants are compiled lazily after FrameResources::new.
        // Test a real generated Surface, not only the engine's default meshes.
        let graph = crate::shader_graph::ShaderGraph::new_surface("native smoke");
        let generated =
            crate::shader_graph::fragment_source(crate::shader_graph::MESH_WGSL, Some(&graph))
                .expect("generated surface shader");
        let resolved = crate::resources::resolve_imports(&generated);
        let native = native_material_source(&device, resolved, NativeMaterialPass::Frame);
        assert!(native.contains("graphon_native_sample"));
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Shader Graph native material GPU smoke"),
            source: wgpu::ShaderSource::Wgsl(native.into()),
        });
        let (_pipe, _skinned) = resources.build_surface_pipelines(
            &device,
            &module,
            "Shader Graph native material smoke",
            crate::shader_graph::SgRenderState::default(),
        );
        // Both Shader Graph kinds share the same group(1) descriptor layout
        // and must compile with real native BC-compatible pool bindings.
        for (label, template, original, replacement, sky) in [
            (
                "native Post Shader Graph",
                include_str!("../../../../shaders/post_graph.wgsl"),
                "let sg_color = textureSampleLevel(scene_color, linear_sampler, in.uv, 0.0).rgb;",
                "let sg_color = textureSampleLevel(material_tex, linear_sampler, in.uv, 0, 0.0).rgb;",
                false,
            ),
            (
                "native Sky Shader Graph",
                include_str!("../../../../shaders/sky_graph.wgsl"),
                "let sg_color = sky_radiance(sg_sky_dir, 1.0);",
                "let sg_color = textureSampleLevel(material_data_tex, linear_sampler, in.uv, 0, 0.0).rgb;",
                true,
            ),
        ] {
            assert!(template.contains(original));
            let edited = template.replace(original, replacement);
            let resolved = crate::resources::resolve_imports(&edited);
            let converted = native_material_source(&device, resolved, NativeMaterialPass::PostSky);
            assert!(converted.contains("@group(1) @binding(7) var<storage, read> graphon_native_color_desc"));
            let data_binding=8+crate::resources::texture_descriptor_table::native_pool_slots(&device);
            assert!(converted.contains(&format!("@group(1) @binding({data_binding}) var<storage, read> graphon_native_data_desc")));
            assert!(converted.contains("graphon_native_sample_level"));
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(converted.into()),
            });
            if sky {
                let _pipeline = resources.build_sky_bake_pipeline(&device, &module, label);
            } else {
                let _pipeline = resources.build_post_pipeline(&device, &module, label);
            }
        }
    }

    #[test]
    fn only_typed_material_array_image_operations_are_rewritten() {
        let source = r#"
@group(1) @binding(3) var material_tex: texture_2d_array<f32>;
@group(1) @binding(5) var material_data_tex: texture_2d_array<f32>;
@group(1) @binding(6) var material_sampler: sampler;
@group(1) @binding(12) var sky_tex: texture_2d<f32>;
@group(1) @binding(13) var sky_sampler: sampler;
@fragment
fn fs() -> @location(0) vec4f {
    let uv = vec2f(0.5, 0.5);
    // Must NOT rewrite: textureSample(material_tex, material_sampler, uv, 99)
    let a = textureSample(material_tex, material_sampler, uv, clamp(1, 0, 7));
    let b = textureSampleLevel(
        material_data_tex, material_sampler, vec2f(uv.x, uv.y),
        i32(2), f32(textureNumLayers(material_tex /* ) /* nested ) */ still ) */)) * 0.01);
    let c = textureSampleGrad(material_tex, material_sampler, uv, 3, dpdx(uv), dpdy(uv));
    let d = textureSampleBias(material_data_tex, material_sampler, uv, 4, 0.2);
    let e = textureSample(sky_tex, sky_sampler, uv);
    // Explicit constant offsets have no native helper overload yet.
    let f = textureSample(material_tex, material_sampler, uv, 2, vec2i(1, 1));
    let dims = textureDimensions(material_tex, 0);
    return a + b + c + d + e + f + vec4f(f32(dims.x));
}
"#;
        let (output, count, _) = rewrite_typed_material_calls(source, NativeMaterialPass::PostSky)
            .expect("Naga must resolve engine material arrays");
        assert_eq!(count, 5, "four samples plus NumLayers query");
        assert!(output.contains(
            "graphon_native_sample(0u, material_tex, material_sampler, uv, clamp(1, 0, 7))"
        ));
        assert!(output.contains("graphon_native_sample_level(1u, "));
        assert!(output.contains("f32(graphon_native_color_desc[0].slot_plus_one)"));
        assert!(output.contains("graphon_native_sample_grad(0u, material_tex"));
        assert!(output.contains("graphon_native_sample_bias(1u, material_data_tex"));
        assert!(output.contains("textureSample(sky_tex, sky_sampler, uv)"));
        assert!(
            output.contains("textureSample(material_tex, material_sampler, uv, 2, vec2i(1, 1))")
        );
        assert!(output.contains("textureDimensions(material_tex, 0)"));
        assert!(output.contains("// Must NOT rewrite: textureSample(material_tex"));
    }

    #[test]
    fn typed_physical_dimensions_follow_per_sample_logical_layers() {
        let source = r#"
@group(0) @binding(3) var tex_color: texture_2d_array<f32>;
@group(0) @binding(6) var tex_data: texture_2d_array<f32>;
@group(0) @binding(7) var samp: sampler;
fn mesh_alpha(uv: vec2f) -> vec4f {
    let layer = i32(3);
    let dimensions = textureDimensions(tex_color /* ) nested /* ) */ */, 0);
    let alpha = textureSampleLevel(tex_color, samp, uv, layer, 0.0);
    return alpha + vec4f(vec2f(dimensions), 0.0, 0.0);
}
fn particle_alpha(uv: vec2f) -> vec4f {
    let layer = i32(1);
    let color_layer = i32(5);
    let dimensions = textureDimensions (tex_color, 0);
    let alpha = textureSampleLevel(tex_color, samp, uv, color_layer, 0.0);
    return alpha + vec4f(vec2f(dimensions), 0.0, 0.0);
}
fn shadow_alpha(uv: vec2f) -> vec4f {
    let layer = i32(9);
    let layer_c = max(min(layer, 4), 0);
    let dimensions = textureDimensions(tex_color, 0);
    let alpha = textureSampleLevel(tex_color, samp, uv, layer_c, 0.0);
    return alpha + vec4f(vec2f(dimensions), 0.0, 0.0);
}
fn rt_color_lod(layer: u32) -> vec2u {
    let dimensions = textureDimensions(tex_color, 0);
    let levels = textureNumLevels(tex_color);
    return dimensions + vec2u(levels);
}
fn rt_data_lod(layer: u32) -> vec2u {
    let dimensions = textureDimensions(tex_data, 0);
    let levels = textureNumLevels(tex_data);
    return dimensions + vec2u(levels);
}
fn no_layer() -> vec2u {
    return textureDimensions(tex_color, 0);
}
"#;
        let (output, _, _) = rewrite_typed_material_calls(source, NativeMaterialPass::Frame)
            .expect("Naga typed material image queries");
        assert_eq!(
            output
                .matches("graphon_native_dimensions(0u, tex_color, i32(layer),")
                .count(),
            2,
            "mesh alpha and RT color must use the material layer"
        );
        assert_eq!(
            output
                .matches("graphon_native_dimensions(0u, tex_color, i32(color_layer),")
                .count(),
            1,
            "particle cutout must use its color layer, not a local layer with another role"
        );
        assert_eq!(
            output
                .matches("graphon_native_dimensions(0u, tex_color, i32(layer_c),")
                .count(),
            1,
            "shadow cutout must use the clamped alpha layer"
        );
        assert_eq!(
            output
                .matches("graphon_native_dimensions(1u, tex_data, i32(layer),")
                .count(),
            1
        );
        assert!(output.contains("graphon_native_levels(0u, tex_color, i32(layer))"));
        assert!(output.contains("graphon_native_levels(1u, tex_data, i32(layer))"));
        assert!(
            output.contains("return textureDimensions(tex_color, 0);"),
            "queries without a determinable logical layer are never rewritten"
        );
        assert!(
            !output.contains("/* ) nested /* ) */ */"),
            "the entire image query, including comments in its argument list, must be replaced"
        );
    }

    #[test]
    fn native_texture_bindings_resolve_naga_types_independently_of_wgsl_formatting() {
        let source = r#"
@group(1)
@binding(3)
var custom_color : texture_2d_array<f32>;
@group(1)   @binding(5)
var custom_data: texture_2d_array<f32>;
@group(1) @binding(6) var sample_state: sampler;

@fragment
fn fs() -> @location(0) vec4f {
    return textureSampleLevel /* inner /* nested */ comment */ (custom_color, sample_state, vec2f(0.5), 2, 1.0);
}
"#;
        let bindings = material_texture_bindings(source, NativeMaterialPass::PostSky)
            .expect("typed Post/Sky engine texture bindings");
        assert_eq!(bindings.color.as_deref(), Some("custom_color"));
        assert_eq!(bindings.data.as_deref(), Some("custom_data"));
        let (rewritten, calls, _) =
            rewrite_typed_material_calls(source, NativeMaterialPass::PostSky).unwrap();
        assert_eq!(calls, 1);
        assert!(rewritten.contains(
            "graphon_native_sample_level /* inner /* nested */ comment */ (0u, custom_color, sample_state, vec2f(0.5), 2, 1.0)"
        ));
        assert!(!rewritten.contains("graphon_native_sample_level(1u"));

        // An identically named texture at another slot must remain untouched.
        let unrelated = source.replace("@binding(3)", "@binding(12)");
        assert!(material_texture_bindings(&unrelated, NativeMaterialPass::PostSky).is_none());
        let wrong_dimension = source.replace("texture_2d_array<f32>", "texture_3d<f32>");
        assert!(material_texture_bindings(&wrong_dimension, NativeMaterialPass::PostSky).is_none());
    }

    #[test]
    fn native_shadow_texture_bindings_accept_shadow_and_frame_layouts() {
        let shadow = "@group(0) @binding(4) var shadow_color: texture_2d_array<f32>;";
        let frame = "@group(0) @binding(3) var frame_color: texture_2d_array<f32>;";
        assert_eq!(
            material_texture_bindings(shadow, NativeMaterialPass::Shadow)
                .unwrap()
                .color
                .as_deref(),
            Some("shadow_color")
        );
        assert_eq!(
            material_texture_bindings(frame, NativeMaterialPass::Shadow)
                .unwrap()
                .color
                .as_deref(),
            Some("frame_color")
        );
    }

    #[test]
    fn stock_shaders_route_material_samples_from_naga_expressions() {
        for (source, pass) in [
            (
                include_str!("../../../../shaders/mesh.wgsl"),
                NativeMaterialPass::Frame,
            ),
            (
                include_str!("../../../../shaders/mesh_forward.wgsl"),
                NativeMaterialPass::Frame,
            ),
            (
                include_str!("../../../../shaders/shadow.wgsl"),
                NativeMaterialPass::Shadow,
            ),
            (
                include_str!("../../../../shaders/sg_shadow.wgsl"),
                NativeMaterialPass::Shadow,
            ),
        ] {
            let resolved = crate::resources::resolve_imports(source);
            let (rewritten, count, _) =
                rewrite_typed_material_calls(&resolved, pass).expect("stock Naga parsing");
            assert!(count > 0, "expected material texture operations");
            assert!(rewritten.contains("graphon_native_sample"));
        }
    }
}
