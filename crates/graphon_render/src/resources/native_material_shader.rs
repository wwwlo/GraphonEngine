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

#[cfg(test)]
mod helper_gpu;
mod helper_roles;
#[cfg(test)]
mod spom_gpu;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeMaterialPass {
    Frame,
    Shadow,
    PostSky,
}

/// The engine-owned material slots are identified by their typed Naga
/// resource declarations. Variable names are not part of their identity.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct MaterialTextureBindings {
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
    found.color.as_ref().or(found.data.as_ref())?;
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
    let at = skip_wgsl_trivia(source, from)?;
    (source.as_bytes().get(at) == Some(&b'(')).then_some(at)
}

fn skip_wgsl_trivia(source: &str, from: usize) -> Option<usize> {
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
            return Some(i);
        }
    }
}

fn engine_helper(name: &str) -> Option<(&'static str, usize)> {
    Some(match name {
        "sg_material_normal" => ("graphon_native_normal", 3),
        "sg_material_dimensions" => ("graphon_native_dimensions", 3),
        "sg_material_levels" => ("graphon_native_levels", 2),
        "sg_material_sample_slice_level" => ("graphon_native_sample_slice_level", 6),
        "sg_triplanar" => ("graphon_native_triplanar", 7),
        "sg_triplanar_lod" => ("graphon_native_triplanar_lod", 8),
        "sg_triplanar_bias" => ("graphon_native_triplanar_bias", 8),
        "sg_triplanar_grad" => ("graphon_native_triplanar_grad", 9),
        _ => return None,
    })
}

/// Find calls to the project's triplanar helper through Naga's typed
/// Statement::Call arguments and CallResult source spans. The helper
/// definition itself is NOT rewritten, and a call forwarding a texture
/// parameter or a non-material resource is left alone.
fn collect_typed_material_helper_calls(
    source: &str,
    module: &naga::Module,
    function: &naga::Function,
    block: &naga::Block,
    bindings: &MaterialTextureBindings,
    roles: &[Option<u32>],
    edits: &mut Vec<NagaSourceEdit>,
) -> Option<usize> {
    use naga::Statement;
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
                // Logical value handles have no image argument to specialize.
                // Identify the call via Naga so definitions and comments stay intact.
                let marker = match (name, arguments.len()) {
                    ("sg_resource_valid_2d", 1) => Some(("graphon_checked_valid_2d", false)),
                    ("sg_resource_ref_2d", 2) => Some(("graphon_checked_ref_2d", false)),
                    ("sg_resource_sample_level", 4) => Some(("graphon_checked_sample_level", true)),
                    ("sg_resource_array_level", 5) => Some(("graphon_checked_array_level", true)),
                    ("sg_resource_array_grad", 6) => Some(("graphon_checked_array_grad", true)),
                    ("sg_resource_sample_grad", 5) => Some(("graphon_checked_sample_grad", true)),
                    _ => None,
                };
                if let Some((replacement, sample)) = marker {
                    let span = function.expressions.get_span(*result).to_range()?;
                    if !source.get(span.clone())?.starts_with(name) {
                        return None;
                    }
                    let end = span.start + name.len();
                    edits.push(NagaSourceEdit {
                        range: span.start..end,
                        replacement: replacement.into(),
                    });
                    if sample {
                        let open = wgsl_call_open(source, end)?;
                        let color = bindings.color.as_ref()?;
                        let data = bindings.data.as_ref()?;
                        edits.push(NagaSourceEdit {
                            range: open + 1..open + 1,
                            replacement: format!("{color}, {data}, "),
                        });
                    }
                    rewritten += 1;
                    continue;
                }
                let Some((replacement, arity)) = engine_helper(name) else {
                    continue;
                };
                if arguments.len() != arity {
                    continue;
                }
                let Some(role) = helper_roles::image_role(
                    module,
                    function,
                    *arguments.first()?,
                    bindings,
                    roles,
                ) else {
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
                rewritten += collect_typed_material_helper_calls(
                    source, module, function, child, bindings, roles, edits,
                )?;
            }
            Statement::If { accept, reject, .. } => {
                rewritten += collect_typed_material_helper_calls(
                    source, module, function, accept, bindings, roles, edits,
                )?;
                rewritten += collect_typed_material_helper_calls(
                    source, module, function, reject, bindings, roles, edits,
                )?;
            }
            Statement::Loop {
                body, continuing, ..
            } => {
                rewritten += collect_typed_material_helper_calls(
                    source, module, function, body, bindings, roles, edits,
                )?;
                rewritten += collect_typed_material_helper_calls(
                    source, module, function, continuing, bindings, roles, edits,
                )?;
            }
            Statement::Switch { cases, .. } => {
                for case in cases {
                    rewritten += collect_typed_material_helper_calls(
                        source, module, function, &case.body, bindings, roles, edits,
                    )?;
                }
            }
            _ => {}
        }
    }
    Some(rewritten)
}

/// WGSL offsets must remain constant expressions even inside a specialized
/// sampler. Naga folds local constants before producing image operations.
pub(crate) fn image_offset(
    function: &naga::Function,
    h: naga::Handle<naga::Expression>,
) -> Option<String> {
    use naga::{Expression, Literal};
    let scalar = |index| match function.expressions[index] {
        Expression::Literal(Literal::I32(value)) => Some(value),
        _ => None,
    };
    match &function.expressions[h] {
        Expression::Literal(Literal::I32(value)) => Some(format!("{value}i")),
        Expression::Compose { components, .. } => {
            let values = components
                .iter()
                .map(|&h| scalar(h).map(|v| v.to_string()))
                .collect::<Option<Vec<_>>>()?;
            Some(format!("vec{}i({})", values.len(), values.join(", ")))
        }
        Expression::Splat { size, value } => {
            Some(format!("vec{}i({})", *size as u8, scalar(*value)?))
        }
        Expression::ZeroValue(_) => Some("vec2i(0)".into()),
        _ => None,
    }
}

/// Gather components and integer offsets cannot be forwarded as dynamic
/// parameters. Specialize those calls only, leaving ordinary samples shared.
fn specialized_sample(
    name: &str,
    role: u32,
    slots: u32,
    builtin: &str,
    component: Option<naga::SwizzleComponent>,
    offset: &str,
) -> String {
    let (params, prep, args) = match builtin {
        "textureSample" => ("", "let gx=dpdx(uv); let gy=dpdy(uv);", ",gx,gy"),
        "textureSampleBias" => (
            ",bias:f32",
            "let gx=dpdx(uv)*exp2(bias); let gy=dpdy(uv)*exp2(bias);",
            ",gx,gy",
        ),
        "textureSampleGrad" => (",gx:vec2f,gy:vec2f", "", ",gx,gy"),
        "textureSampleLevel" => (",lod:f32", "", ",lod"),
        "textureGather" => ("", "", ""),
        _ => unreachable!(),
    };
    let op = if matches!(builtin, "textureSample" | "textureSampleBias") {
        "textureSampleGrad"
    } else {
        builtin
    };
    let channel = component.map(|c| c as u32);
    let role_name = if role == 0 { "color" } else { "data" };
    let raw_params = match args {
        ",gx,gy" => ",gx:vec2f,gy:vec2f",
        ",lod" => ",lod:f32",
        _ => "",
    };
    let raw = |suffix: &str, ch: Option<u32>| {
        let comp = ch.map(|v| format!("{v},")).unwrap_or_default();
        let sample = |tex: &str| format!("{op}({comp}{tex},sam,uv,i32(d.layer){args}{offset})");
        let mut code = format!("\nfn {name}{suffix}(t:texture_2d_array<f32>,sam:sampler,uv:vec2f,d:GraphonNativeTextureDescriptor{raw_params})->vec4f{{switch d.slot_plus_one{{");
        for slot in 0..slots {
            let tex = format!("graphon_native_{role_name}_view_{slot}");
            code.push_str(&format!("case {}u:{{return {};}}", slot + 1, sample(&tex)));
        }
        code + &format!("default:{{return {};}}}}}}\n", sample("t"))
    };
    let call = |suffix: &str, d: &str| format!("{name}{suffix}(t,sam,uv,{d}{args})");
    let mut helper = raw("_plane", channel);
    // Gather returns a quartet of one constant component. Select the plane
    // and remapped component before the operation, not individual lanes.
    if role == 0 && matches!(channel, Some(1 | 3)) {
        helper.push_str(&raw("_aux", Some(if channel == Some(1) { 0 } else { 1 })));
    }
    helper.push_str(&format!("fn {name}(t:texture_2d_array<f32>,sam:sampler,uv:vec2f,id:i32{params})->vec4f{{ {prep} let d=graphon_native_descriptor({role}u,id); "));
    let missing = channel.map_or("vec4f(1,0,1,1)", |c| {
        if c == 1 {
            "vec4f(0)"
        } else {
            "vec4f(1)"
        }
    });
    helper.push_str(&format!("if d.format==255u{{return {missing};}}"));
    let primary = call("_plane", "d");
    if role == 0 && matches!(channel, None | Some(1 | 3)) {
        let condition = if channel == Some(3) {
            " && (d.format&255u)==5u"
        } else {
            ""
        };
        helper.push_str(&format!("if (d.format&0x80000000u)!=0u{condition}{{let other=graphon_native_color_desc[1u+((d.format&0x7fffff00u)>>8u)];"));
        if channel.is_some() {
            helper.push_str(&format!("return {};}}", call("_aux", "other")));
        } else {
            helper.push_str(&format!("let p={primary};let a={};return vec4f(p.r,a.r,p.b,select(p.a,a.g,(d.format&255u)==5u));}}",call("_plane","other")));
        }
    }
    helper.push_str(&format!("return {primary};}}\n"));
    helper
}

/// Convert the actual Naga ImageSample and ImageQuery operations that use
/// an engine-owned material array. This does not depend on textual WGSL
/// declarations or global string matching of textureSample* calls. Parsing
/// happens once; unrecognized image sources and builtin overloads remain
/// completely unchanged.
#[cfg(test)]
fn rewrite_typed_material_calls(
    source: &str,
    pass: NativeMaterialPass,
) -> Option<(String, usize, MaterialTextureBindings)> {
    lower_material(source, pass, None, true, 2)
}

pub(super) fn lower_material(
    source: &str,
    pass: NativeMaterialPass,
    base: Option<u32>,
    native: bool,
    slots: u32,
) -> Option<(String, usize, MaterialTextureBindings)> {
    use naga::{Expression, ImageQuery, SampleLevel};
    let module = naga::front::wgsl::parse_str(source).ok()?;
    let bindings = material_texture_bindings_from_module(&module, pass)?;
    let expanded;
    let specialized_module;
    let mut role_map = helper_roles::RoleMap::new();
    let (source, module) = if native {
        match helper_roles::expand(source, &module, &bindings) {
            Ok(Some((text, contexts))) => {
                expanded = text;
                role_map = contexts;
                match naga::front::wgsl::parse_str(&expanded) {
                    Ok(parsed) => {
                        specialized_module = parsed;
                        (expanded.as_str(), &specialized_module)
                    }
                    Err(error) => {
                        log::error!(target: "graphon::shader", "Invalid generated material helper: {error}");
                        return Some((format!("{source}\nconst_assert false; // Invalid generated material helper"),0,bindings));
                    }
                }
            }
            Ok(None) => (source, &module),
            Err(reason) => {
                log::error!(target: "graphon::shader", "Material helper specialization failed: {reason}");
                return Some((format!("{source}\nconst_assert false; // Material helper specialization failed: {reason}"),0,bindings));
            }
        }
    } else {
        (source, &module)
    };
    let mut edits = Vec::<NagaSourceEdit>::new();
    let mut converted = 0usize;
    let mut special = String::new();
    if let Some(base) = base {
        for (handle, global) in module.global_variables.iter() {
            let Some(role) = global.name.as_deref().and_then(|n| bindings.role(n)) else {
                continue;
            };
            let span = module.global_variables.get_span(handle).to_range()?;
            let attr = source[..span.end].rfind("@binding")?;
            let open = wgsl_call_open(source, attr + 8)?;
            let close = find_call_end(source, open)?;
            edits.push(NagaSourceEdit {
                range: open + 1..close,
                replacement: (base + role).to_string(),
            });
        }
    }
    for function in module
        .functions
        .iter()
        .map(|(_, f)| f)
        .chain(module.entry_points.iter().map(|ep| &ep.function))
    {
        if !native {
            break;
        }
        let roles = function
            .name
            .as_ref()
            .and_then(|n| role_map.get(n))
            .map(Vec::as_slice)
            .unwrap_or_default();
        for (expr_handle, expr) in function.expressions.iter() {
            let (image, is_sample) = match expr {
                Expression::ImageSample {
                    image,
                    depth_ref: None,
                    ..
                } => (*image, true),
                Expression::ImageLoad {
                    image,
                    array_index: Some(_),
                    level: Some(_),
                    sample: None,
                    ..
                } => (*image, false),
                Expression::ImageQuery {
                    image,
                    query: ImageQuery::NumLayers | ImageQuery::NumLevels | ImageQuery::Size { .. },
                } => (*image, false),
                _ => continue,
            };
            let Some(role) = helper_roles::image_role(module, function, image, &bindings, roles)
            else {
                continue;
            };
            let span = function.expressions.get_span(expr_handle).to_range()?;
            let builtin = source.get(span.clone())?;
            let open = wgsl_call_open(source, span.end)?;
            if builtin == "textureLoad" && matches!(expr, Expression::ImageLoad { .. }) {
                // Insert conversions around arguments without swallowing nested image edits.
                let mut commas = Vec::new();
                let close = scan_call(source, open, &mut commas)?;
                let [first, second, third, ..] = commas.as_slice() else {
                    return None;
                };
                edits.push(NagaSourceEdit {
                    range: span,
                    replacement: "graphon_native_load".into(),
                });
                edits.push(NagaSourceEdit {
                    range: open + 1..open + 1,
                    replacement: format!("{role}u, "),
                });
                for (pos, replacement) in [
                    (*first, ", vec2i("),
                    (*second, "), i32("),
                    (*third, "), i32("),
                ] {
                    edits.push(NagaSourceEdit {
                        range: pos..pos + 1,
                        replacement: replacement.into(),
                    });
                }
                let end = commas.get(3).copied().unwrap_or(close);
                edits.push(NagaSourceEdit {
                    range: end..end,
                    replacement: ")".into(),
                });
            } else if is_sample {
                let Expression::ImageSample {
                    level,
                    gather,
                    offset,
                    ..
                } = expr
                else {
                    unreachable!();
                };
                if gather.is_some() || offset.is_some() {
                    let mut commas = Vec::new();
                    let close = scan_call(source, open, &mut commas)?;
                    let first = if gather.is_some() { 1 } else { 0 };
                    if first == 1 {
                        edits.push(NagaSourceEdit {
                            range: open + 1..commas[0] + 1,
                            replacement: String::new(),
                        });
                    }
                    let mut suffix = String::new();
                    if let Some(h) = offset {
                        let index = first
                            + match builtin {
                                "textureSampleGrad" => 6,
                                "textureSampleBias" | "textureSampleLevel" => 5,
                                _ => 4,
                            };
                        let comma = *commas.get(index - 1)?;
                        let end = commas.get(index).copied().unwrap_or(close);
                        let literal = image_offset(function, *h)
                            .unwrap_or_else(|| source[comma + 1..end].to_owned());
                        suffix = format!(",{literal}");
                        edits.push(NagaSourceEdit {
                            range: comma..close,
                            replacement: String::new(),
                        });
                    }
                    let helper = format!("graphon_special_{converted}");
                    special.push_str(&specialized_sample(
                        &helper, role, slots, builtin, *gather, &suffix,
                    ));
                    edits.push(NagaSourceEdit {
                        range: span,
                        replacement: helper,
                    });
                    converted += 1;
                    continue;
                }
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
                    ("textureDimensions", ImageQuery::Size { .. })
                    | ("textureNumLevels", ImageQuery::NumLevels) => {
                        // These builtins query the declared array, not a logical
                        // TextureId. Preserve WGSL semantics: the physical pool
                        // of a particular asset is queried only by the explicit
                        // sg_material_dimensions/levels helpers.
                        log::warn!(target: "graphon::shader",
                            "Array-wide material image query in {} at byte {}; use sg_material_dimensions/levels for a logical texture",
                            function.name.as_deref().unwrap_or("<entry>"), span.start);
                        continue;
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
        converted += collect_typed_material_helper_calls(
            source,
            &module,
            function,
            &function.body,
            &bindings,
            roles,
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
    output.push_str(&special);
    Some((output, converted, bindings))
}

/// Find the matching WGSL call ')' without interpreting parentheses in
/// line or nested block comments as syntax. The Naga span supplies the
/// exact opening offset; this scan never searches for a callee by name.
fn find_call_end(source: &str, open: usize) -> Option<usize> {
    scan_call(source, open, &mut Vec::new())
}

fn scan_call(source: &str, open: usize, commas: &mut Vec<usize>) -> Option<usize> {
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
            b',' if depth == 1 => commas.push(i),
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
    native_material_source_config(
        source,
        pass,
        supports_native_material_sampling(device),
        super::texture_descriptor_table::native_pool_slots(device) as u32,
    )
}

// Keep device policy separate from the deterministic source transformation so
// the actual production lowering order is testable without GPU hardware.
fn native_material_source_config(
    source: String,
    pass: NativeMaterialPass,
    native: bool,
    slots: u32,
) -> String {
    let base = match pass {
        NativeMaterialPass::Frame => 8,
        NativeMaterialPass::Shadow => 16,
        NativeMaterialPass::PostSky => 7,
    };
    let Some((mut output, count, _bindings)) = lower_material(
        &source,
        pass,
        Some(base),
        native,
        slots,
    ) else {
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
    output.push('\n');
    output.push_str(&native_extension(
        base + 2,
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
    // Native lowering also runs on standalone material WGSL without common.wgsl.
    // Generate a separately named copy from the one canonical normal decoder,
    // rather than requiring a source-sensitive import or a second formula.
    let mut extension = include_str!("../../../../shaders/alpha_hash.wgsl")
        .split_once("// GRAPHON_NORMAL_DECODE_BEGIN")
        .unwrap()
        .1
        .split_once("// GRAPHON_NORMAL_DECODE_END")
        .unwrap()
        .0
        .replace("graphon_tangent_", "graphon_native_tangent_");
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
    fn spom_forward_material_validates_after_native_binding_remap() {
        use crate::shader_graph::{
            forward_fragment_source_with, forward_fragment_late_source_with,
            fragment_source_with_group, validate_wgsl, ShaderGraph, NoFnSource,
            MESH_FORWARD_FILL_WGSL, MESH_FORWARD_WGSL,
        };
        use std::collections::BTreeMap;
        let mut graph = ShaderGraph::from_gsg_str(r#"version: 3
kind: surface
name: SPOM Forward binding regression
nodes:
  - {id: 1, kind: surface-output, pos: [0, 0]}
  - {id: 2, kind: spom, pos: [0, 0]}
  - {id: 3, kind: texture-asset-2d, path: textures/test_height.png, role: material-data, pos: [0, 0]}
edges:
  - {from_node: 3, from_port: 0, to_node: 2, to_port: 0}
  - {from_node: 2, from_port: 2, to_node: 1, to_port: 13}
  - {from_node: 2, from_port: 3, to_node: 1, to_port: 14}
  - {from_node: 2, from_port: 4, to_node: 1, to_port: 15}
"#).unwrap();
        crate::shader_graph::bake_texture_refs(&mut graph, &mut |_, _| Some((9, Some(77))));
        let statics = BTreeMap::new();
        let custom = Default::default();
        for (stage, source) in [
            ("lit", forward_fragment_source_with(&graph, &statics, &NoFnSource, &custom)),
            ("fill", fragment_source_with_group(MESH_FORWARD_FILL_WGSL, &graph, &statics, &NoFnSource, &custom, 2)),
            ("late", forward_fragment_late_source_with(&graph, &statics, &NoFnSource, &custom)),
            ("planar", fragment_source_with_group(MESH_FORWARD_WGSL, &graph, &statics, &NoFnSource, &custom, 2)),
        ] {
            let source = source.unwrap_or_else(|e| panic!("{stage}: generation {e}"));
            let resolved = crate::resources::try_resolve_imports(&source).unwrap();
            let lowered = native_material_source_config(resolved, NativeMaterialPass::Frame, true, 2);
            assert!(lowered.contains("let r = graphon_checked_sample_grad("), "{stage}: no native SPOM sampling");
            validate_wgsl(&lowered).unwrap_or_else(|e| panic!("{stage}: lowered {e}"));
        }
    }

    #[test]
    fn universal_material_helper_roles_nested_mixed_and_direct() {
        let source = r#"
@group(0) @binding(3) var colors: texture_2d_array<f32>;
@group(0) @binding(6) var masks: texture_2d_array<f32>;
@group(1) @binding(2) var plain: texture_2d_array<f32>;
@group(1) @binding(3) var sam: sampler;
@group(1) @binding(4) var<storage, read_write> outp: vec4f;
fn sg_material_levels(t: texture_2d_array<f32>, id: i32) -> u32 { return textureNumLevels(t); }
fn fetch(a: texture_2d_array<f32>, b: texture_2d_array<f32>, id: i32) -> vec4f {
    return textureLoad(a, vec2i(0), id, 0) + textureSampleLevel(b,sam,vec2f(0.5),id,0.) +
        vec4f(f32(sg_material_levels(a,id)));
}
fn relay(a: texture_2d_array<f32>, b: texture_2d_array<f32>, id: i32, p: ptr<function, vec4f>) {
    *p += fetch /* nested */ (a,b,id);
}
@compute @workgroup_size(1) fn main() {
    var v = vec4f(0.);
    relay(colors,masks,2,&v);
    relay(masks,plain,2,&v);
    relay(plain,plain,2,&v);
    relay(colors,masks,3,&v);
    outp = v;
}
"#;
        let (mut output, _, _) =
            rewrite_typed_material_calls(source, NativeMaterialPass::Frame).unwrap();
        assert_eq!(output.matches("graphon_native_load(0u,").count(), 1);
        assert_eq!(output.matches("graphon_native_load(1u,").count(), 1);
        assert_eq!(output.matches("graphon_native_sample_level(1u,").count(), 1);
        assert_eq!(output.matches("graphon_native_levels(0u,").count(), 1);
        assert_eq!(output.matches("graphon_native_levels(1u,").count(), 1);
        assert!(output.contains("relay(plain,plain,2,&v)"));
        output.push_str(&native_extension(10, 2, false));
        let module = naga::front::wgsl::parse_str(&output).expect("re-parse specialized helpers");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("validate mixed helper graph");
    }

    #[test]
    fn universal_material_helper_collision_attributes_and_budget() {
        // Comments containing delimiters are trivia, not declaration boundaries.
        let source = r#"
@group(0) @binding(3) var colors: texture_2d_array<f32>;
const graphon_helper_role_0 = 0u;
@must_use /* ; } */ fn /* name */ custom(t:texture_2d_array<f32>)->vec4f {
    return textureLoad(t,vec2i(0),0,0);
}
fn use_it()->vec4f { return custom(colors); }
"#;
        let (output, _, _) =
            rewrite_typed_material_calls(source, NativeMaterialPass::Frame).unwrap();
        assert_eq!(output.matches("@must_use").count(), 2);
        assert!(output.contains("fn /* name */ graphon_helper_role_x0"));
        let module =
            naga::front::wgsl::parse_str(&(output + &native_extension(10, 2, false))).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();

        // Nine material arguments admit 512 role vectors: exercise the
        // synthetic-size guard, never fall back silently to the indexed pool.
        let params = (0..9)
            .map(|i| format!("a{i}:texture_2d_array<f32>"))
            .collect::<Vec<_>>()
            .join(",");
        let mut many=format!("@group(0) @binding(3) var c:texture_2d_array<f32>; @group(0) @binding(6) var d:texture_2d_array<f32>; fn f({params}) {{}} fn go() {{");
        for bits in 0..257 {
            let args = (0..9)
                .map(|i| if bits & (1 << i) == 0 { "c" } else { "d" })
                .collect::<Vec<_>>()
                .join(",");
            many.push_str(&format!("f({args});"));
        }
        many.push('}');
        let (error, _, _) = rewrite_typed_material_calls(&many, NativeMaterialPass::Frame).unwrap();
        assert!(error.contains(
            "const_assert false; // Material helper specialization failed: more than 256"
        ));
    }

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
        let before = resources.indexed_pool_reserved_bytes();
        let (_, _, bytes, resized) = resources.ensure_textures(&device, &queue, &colors, &data);
        assert!(bytes > 0);
        assert_eq!(resized, 1);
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
            resources
                .gpu_texture_descriptors
                .indexed_pool(TextureRole::Color)
                .capacity(),
            2,
            "only reserved compatibility sentinels"
        );
        assert_eq!(
            resources
                .gpu_texture_descriptors
                .indexed_pool(TextureRole::Data)
                .capacity(),
            2
        );
        assert_eq!(before, 0);
        assert_eq!(resources.indexed_pool_reserved_bytes(), 4 * 1_398_100);
        assert!(resources.native_texture_pool_reserved_bytes() > 0);
        assert_eq!(resources.compatibility_duplicate_bytes(), 0);

        let mut user = crate::shader_graph::SgResource {
            name: "source".into(),
            class: crate::shader_graph::SgResourceClass::SampledTexture,
            ty: "texture_2d<f32>".into(),
            group: 1,
            binding: 0,
            min_size: 0,
            values: Vec::new(),
            texture: "procedural-native-color".into(),
            imported: false,
        };
        let single = resources
            .user_texture_view(&device, &queue, &user, &colors, &data)
            .unwrap();
        assert_eq!(
            single.texture().format(),
            wgpu::TextureFormat::Rgba8UnormSrgb
        );
        assert_eq!(resources.material_texture_memory().graph_assembly_bytes, 0);
        user.ty = "texture_cube<f32>".into();
        user.texture = vec![user.texture; 6].join(";");
        let cube = resources
            .user_texture_view(&device, &queue, &user, &colors, &data)
            .unwrap();
        assert_eq!(cube.texture().depth_or_array_layers(), 6);
        assert_eq!(
            resources.material_texture_memory().graph_assembly_bytes,
            6 * 1_398_100
        );
        resources.ensure_sg_user_textures(&[]);
        assert_eq!(resources.material_texture_memory().graph_assembly_bytes, 0);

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

        let previous = colors.generation(color_id as usize);
        assert!(colors.replace_layer(color_id as usize, &[0, 255, 0, 255], 1, 1));
        let current = colors.generation(color_id as usize);
        assert_eq!(
            resources.checked_texture_descriptor(TextureRole::Color, color_id, current),
            None
        );
        let (rgba_uploads, data_uploads, uploaded_bytes, descriptor_writes) = resources
            .upload_texture_layers_subset(
                &device,
                &queue,
                &colors,
                &data,
                &[color_id as usize],
                &[],
            );
        assert_eq!(
            resources.checked_texture_descriptor(TextureRole::Color, color_id, previous),
            None
        );
        assert_eq!(
            resources.checked_texture_descriptor(TextureRole::Color, color_id, current),
            Some(desc_color)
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
        assert_eq!(
            resources
                .gpu_texture_descriptors
                .indexed_pool(TextureRole::Color)
                .capacity(),
            3
        );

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
        assert_eq!(
            resources
                .gpu_texture_descriptors
                .indexed_pool(TextureRole::Color)
                .capacity(),
            2
        );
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
        let unchanged_gen = resources
            .gpu_texture_descriptors
            .indexed_pool(TextureRole::Color)
            .owner(old_stable.layer);
        let old_layers = resources
            .gpu_texture_descriptors
            .indexed_pool(TextureRole::Color)
            .capacity();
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
            mip_bytes(color_asset) + mip_bytes(data_asset) + 2 * size_of::<u64>() as u64
        );
        assert_eq!(
            resources
                .gpu_texture_descriptors
                .indexed_pool(TextureRole::Color)
                .capacity(),
            old_layers
        );
        assert_eq!(
            resources
                .gpu_texture_descriptors
                .indexed_pool(TextureRole::Color)
                .owner(old_stable.layer),
            unchanged_gen
        );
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
            (
                resources
                    .gpu_texture_descriptors
                    .indexed_pool(TextureRole::Color)
                    .texture(),
                old_changed.layer,
                0_u64,
            ),
            (
                resources
                    .gpu_texture_descriptors
                    .indexed_pool(TextureRole::Data)
                    .texture(),
                old_data.layer,
                face_bytes,
            ),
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
        assert_eq!(
            resources
                .gpu_texture_descriptors
                .indexed_pool(TextureRole::Color)
                .capacity(),
            old_layers - 1
        );
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("native dirty fallback remap readback"),
        });
        encoder.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture: resources
                    .gpu_texture_descriptors
                    .indexed_pool(TextureRole::Color)
                    .texture(),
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
        assert_eq!(resources.indexed_pool_reserved_bytes(), 0);
        let (_, _, bytes, resized) = resources.ensure_textures(&device, &queue, &colors, &data);
        assert!(bytes > 0 && resized > 0);
        assert_eq!(
            resources
                .gpu_texture_descriptors
                .indexed_pool(TextureRole::Color)
                .capacity(),
            3
        );
        assert_eq!(
            resources
                .gpu_texture_descriptors
                .indexed_pool(TextureRole::Data)
                .capacity(),
            2
        );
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
        // Four initial sentinel layers plus exactly one overflow layer.
        assert_eq!(resources.indexed_pool_reserved_bytes(), 5 * 1_398_100);
        assert_eq!(resources.compatibility_duplicate_bytes(), 0);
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
        assert_eq!(
            resources
                .gpu_texture_descriptors
                .indexed_pool(TextureRole::Color)
                .capacity(),
            4
        );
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
        assert_eq!(
            resources
                .gpu_texture_descriptors
                .indexed_pool(TextureRole::Color)
                .capacity(),
            3
        );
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
            assert!(converted.contains("@group(1) @binding(9) var<storage, read> graphon_native_color_desc"));
            let data_binding=10+crate::resources::texture_descriptor_table::native_pool_slots(&device);
            assert!(converted.contains(&format!("@group(1) @binding({data_binding}) var<storage, read> graphon_native_data_desc")));
            assert!(converted.contains("graphon_native_sample_level"));
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(converted.into()),
            });
            if sky {
                let _pipeline = resources.build_sky_bake_pipeline(&device, &module, label);
            } else {
                let _pipeline = resources.build_post_pipeline(&device, &module, label, Default::default());
            }
        }
    }

    #[test]
    fn typed_offsets_and_gather_validate() {
        let src = r#"
@group(1) @binding(3) var map:texture_2d_array<f32>;
@group(1) @binding(2) var samp:sampler;
@fragment fn fs()->@location(0) vec4f{
    const off=vec2i(1,-1);
    let uv=vec2f(0.5);
    let a=textureSample(map,samp,uv,2,off);
    let b=textureSampleLevel(map,samp,uv,2,1.0,vec2i(-1));
    let c=textureSampleGrad(map,samp,uv,2,dpdx(uv),dpdy(uv),vec2i(0));
    return a+b+c+textureGather(2,map,samp,uv,2,vec2i(1,1))
        +textureGather(1,map,samp,uv,2,vec2i(0))+textureGather(3,map,samp,uv,2,vec2i(0));
}"#;
        let (mut output, count, _) =
            rewrite_typed_material_calls(src, NativeMaterialPass::PostSky).unwrap();
        assert_eq!(count, 6);
        output.push_str(&native_extension(7, 2, true));
        let module = naga::front::wgsl::parse_str(&output).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }
    #[test]
    fn typed_load_routes_unsigned_coordinates_layer_and_mip() {
        let source = r#"
@group(1) @binding(5) var maps: texture_2d_array<f32>;
@fragment fn fs() -> @location(0) vec4f {
    return textureLoad(maps, vec2u(1,2), /* , */ textureNumLayers(maps)-1u, 0u,);
}"#;
        let (mut output, count, _) =
            rewrite_typed_material_calls(source, NativeMaterialPass::PostSky).unwrap();
        assert_eq!(count, 2);
        assert!(output.contains("graphon_native_load(1u, maps"));
        output.push_str(&native_extension(7, 2, true));
        let module = naga::front::wgsl::parse_str(&output).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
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
    // The offset stays constant in the specialized helper.
    let f = textureSample(material_tex, material_sampler, uv, 2, vec2i(1, 1));
    let dims = textureDimensions(material_tex, 0);
    return a + b + c + d + e + f + vec4f(f32(dims.x));
}
"#;
        let (output, count, _) = rewrite_typed_material_calls(source, NativeMaterialPass::PostSky)
            .expect("Naga must resolve engine material arrays");
        assert_eq!(count, 6, "five samples plus NumLayers query");
        assert!(output.contains(
            "graphon_native_sample(0u, material_tex, material_sampler, uv, clamp(1, 0, 7))"
        ));
        assert!(output.contains("graphon_native_sample_level(1u, "));
        assert!(output.contains("f32(graphon_native_color_desc[0].slot_plus_one)"));
        assert!(output.contains("graphon_native_sample_grad(0u, material_tex"));
        assert!(output.contains("graphon_native_sample_bias(1u, material_data_tex"));
        assert!(output.contains("textureSample(sky_tex, sky_sampler, uv)"));
        assert!(output.contains("graphon_special_") && output.contains("vec2i(1, 1)"));
        assert!(output.contains("textureDimensions(material_tex, 0)"));
        assert!(output.contains("// Must NOT rewrite: textureSample(material_tex"));
    }

    #[test]
    fn query_cannot_capture_a_later_or_out_of_scope_sample_layer() {
        let source = r#"
@group(0) @binding(3) var colors: texture_2d_array<f32>;
@group(0) @binding(7) var samp: sampler;
fn late(a: i32) -> vec4f {
    let extent = textureDimensions(colors, 0);
    let future = a + 1;
    return textureLoad(colors, vec2i(0), future, 0) + vec4f(vec2f(extent),0,0);
}
fn sibling(a: i32) -> vec4f {
    var value = vec4f(0);
    if a > 0 {
        let inner = a + 1;
        value = textureLoad(colors, vec2i(0), inner, 0);
    }
    let extent = textureDimensions(colors, 0);
    return value + vec4f(vec2f(extent),0,0);
}
"#;
        let (output, _, _) =
            rewrite_typed_material_calls(source, NativeMaterialPass::Frame).unwrap();
        assert_eq!(
            output
                .matches("let extent = textureDimensions(colors, 0);")
                .count(),
            2
        );
    }

    #[test]
    fn ambiguous_material_dimensions_do_not_guess_a_nearby_layer() {
        let source = r#"
@group(0) @binding(3) var colors: texture_2d_array<f32>;
@group(0) @binding(7) var samp: sampler;
fn two_layers(a: i32, b: i32, uv: vec2f) -> vec4f {
    let first = textureSampleLevel(colors, samp, uv, a, 0.0);
    let extent = textureDimensions(colors, 0);
    let levels = textureNumLevels(colors);
    let second = textureLoad(colors, vec2i(0), b, 0);
    return first + second + vec4f(vec2f(extent), f32(levels), 0.0);
}
"#;
        let (output, _, _) =
            rewrite_typed_material_calls(source, NativeMaterialPass::Frame).unwrap();
        assert!(output.contains("let extent = textureDimensions(colors, 0);"));
        assert!(output.contains("let levels = textureNumLevels(colors);"));
    }

    #[test]
    fn typed_physical_dimensions_follow_explicit_logical_layers() {
        let source = r#"
@group(0) @binding(3) var colors: texture_2d_array<f32>;
@group(0) @binding(6) var data: texture_2d_array<f32>;
@group(2) @binding(1) var unrelated: texture_2d_array<f32>;
fn sg_material_dimensions(t: texture_2d_array<f32>, logical: i32, mip: u32) -> vec2u { return textureDimensions(t,mip); }
fn sg_material_levels(t: texture_2d_array<f32>, logical: i32) -> u32 { return textureNumLevels(t); }
fn footprint(a: i32, b: i32, mip: u32) -> vec2u {
    let second = sg_material_dimensions(colors, b, mip);
    let first = sg_material_dimensions(colors, a, mip + 1u);
    let levels = sg_material_levels(data, b);
    let other = sg_material_dimensions(unrelated, a, mip);
    return first + second + other + vec2u(levels);
}
"#;
        let (output, n, _) =
            rewrite_typed_material_calls(source, NativeMaterialPass::Frame).unwrap();
        assert_eq!(n, 3);
        assert!(output.contains("graphon_native_dimensions(0u, colors, b, mip)"));
        assert!(output.contains("graphon_native_dimensions(0u, colors, a, mip + 1u)"));
        assert!(output.contains("graphon_native_levels(1u, data, b)"));
        assert!(output.contains("sg_material_dimensions(unrelated, a, mip)"));
        let (low, _, _) =
            lower_material(source, NativeMaterialPass::Frame, None, false, 0).unwrap();
        assert!(!low.contains("graphon_native_dimensions"));
        assert!(naga::front::wgsl::parse_str(&low).is_ok());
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
        let (unchanged, edits, bindings) =
            rewrite_typed_material_calls(&unrelated, NativeMaterialPass::PostSky).unwrap();
        assert_eq!(bindings.color, None);
        assert_eq!(edits, 0);
        assert_eq!(unchanged, unrelated);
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
    fn tessellation_height_dimensions_use_the_displacement_id() {
        let source =
            crate::resources::resolve_imports(include_str!("../../../../shaders/tessellate.wgsl"));
        let (output, _, _) = rewrite_typed_material_calls(&source, NativeMaterialPass::Frame)
            .expect("stock displacement compute");
        assert!(output.contains("graphon_native_dimensions(1u, height_tex, layer, 0u)"));
        assert!(output.contains("graphon_native_load(1u, height_tex"));
        assert!(!output.contains("textureDimensions(height_tex)"));
    }

    #[test]
    fn stock_normal_consumers_lower_to_the_data_descriptor() {
        for (root, source, uses) in [
            ("mesh", include_str!("../../../../shaders/mesh.wgsl"), 1),
            (
                "mesh_forward",
                include_str!("../../../../shaders/mesh_forward.wgsl"),
                1,
            ),
            (
                "mesh_forward_fill",
                include_str!("../../../../shaders/mesh_forward_fill.wgsl"),
                1,
            ),
            ("decal", include_str!("../../../../shaders/decal.wgsl"), 1),
            (
                "particles",
                include_str!("../../../../shaders/particles.wgsl"),
                2,
            ),
            (
                "triangle query",
                include_str!("../../../../shaders/ssr_fallback.wgsl"),
                2,
            ),
        ] {
            let resolved = crate::resources::resolve_imports(source);
            let (rewritten, _, _) =
                rewrite_typed_material_calls(&resolved, NativeMaterialPass::Frame)
                    .unwrap_or_else(|| panic!("normal material lowering: {root}"));
            assert!(
                rewritten
                    .matches("graphon_native_normal(1u, material_data_tex")
                    .count()
                    >= uses,
                "{root}: normal reads must carry the data role and current logical layer"
            );
        }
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
