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
}

/// Calls to graphon-native helpers receive the original fallback texture
/// and sampler; this preserves sampler/clamp/bias/grad behaviour.
fn rewrite_call(name: &str, arguments: &[&str]) -> Option<String> {
    let source = arguments.first().map(|arg| arg.trim())?;
    let role = match source {
        "material_tex" => 0u32,
        "material_data_tex" => 1u32,
        _ => return None,
    };
    let (function, expected) = match name {
        "textureSample" => ("graphon_native_sample", 4),
        "textureSampleLevel" => ("graphon_native_sample_level", 5),
        "textureSampleBias" => ("graphon_native_sample_bias", 5),
        "textureSampleGrad" => ("graphon_native_sample_grad", 6),
        _ => return None,
    };
    if arguments.len() != expected {
        return None;
    }
    Some(format!("{function}({role}u, {})", arguments.join(", ")))
}

/// Split only top-level commas, not commas within expressions, array
/// indices, or nested vec/matrix constructors. Shaders have no strings.
fn split_arguments(source: &str) -> Vec<&str> {
    let mut args = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, ch) in source.char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                args.push(source[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    args.push(source[start..].trim());
    args
}

fn find_call_end(source: &str, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (offset, ch) in source[open..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + offset);
                }
            }
            _ => {}
        }
    }
    None
}

fn replace_sampling_calls(source: &str) -> (String, usize) {
    const NAMES: [&str; 4] = [
        "textureSampleGrad",
        "textureSampleLevel",
        "textureSampleBias",
        "textureSample",
    ];
    let mut output = String::with_capacity(source.len() + 256);
    let mut cursor = 0usize;
    let mut replaced = 0usize;
    while cursor < source.len() {
        let next = NAMES
            .iter()
            .filter_map(|name| {
                source[cursor..]
                    .find(name)
                    .map(|delta| (cursor + delta, *name))
            })
            .min_by_key(|(index, _)| *index);
        let Some((index, name)) = next else {
            break;
        };
        let end = index + name.len();
        if (index > 0
            && (source.as_bytes()[index - 1].is_ascii_alphanumeric()
                || source.as_bytes()[index - 1] == b'_'))
            || (end < source.len()
                && (source.as_bytes()[end].is_ascii_alphanumeric()
                    || source.as_bytes()[end] == b'_'))
        {
            output.push_str(&source[cursor..end]);
            cursor = end;
            continue;
        }
        let open = end
            + source[end..]
                .find(|ch: char| !ch.is_whitespace())
                .unwrap_or(source.len() - end);
        if source.as_bytes().get(open) != Some(&b'(') {
            output.push_str(&source[cursor..end]);
            cursor = end;
            continue;
        }
        let Some(close) = find_call_end(source, open) else {
            output.push_str(&source[cursor..end]);
            cursor = end;
            continue;
        };
        let args = split_arguments(&source[open + 1..close]);
        if let Some(replacement) = rewrite_call(name, &args) {
            output.push_str(&source[cursor..index]);
            output.push_str(&replacement);
            cursor = close + 1;
            replaced += 1;
        } else {
            output.push_str(&source[cursor..end]);
            cursor = end;
        }
    }
    output.push_str(&source[cursor..]);
    (output, replaced)
}

pub fn native_material_source(device: &Device, source: String, pass: NativeMaterialPass) -> String {
    if !supports_native_material_sampling(device) {
        return source;
    }
    // Raw shaders may declare material_tex with a different group/binding,
    // which must not accidentally be redirected to the engine's frame pool.
    let standard_frame =
        source.contains("@group(0) @binding(3) var material_tex: texture_2d_array<f32>;");
    let standard_shadow =
        source.contains("@group(0) @binding(4) var material_tex: texture_2d_array<f32>;");
    if !match pass {
        NativeMaterialPass::Frame => standard_frame,
        NativeMaterialPass::Shadow => standard_frame || standard_shadow,
    } {
        return source;
    }
    let (mut output, count) = replace_sampling_calls(&source);
    if count == 0 {
        return output;
    }
    // Nested material calls inside UV/lod expressions must also be resolved.
    // Once rewritten, graphon_native_* cannot match a textureSample prefix.
    loop {
        let (next, count) = replace_sampling_calls(&output);
        if count == 0 {
            break;
        }
        output = next;
    }
    // Hashed alpha LOD must use physical dimensions. Without this, a
    // 4K native cutout paired with a legacy 512x512 copy differs between
    // G-Buffer, depth and shadow when minified or magnified.
    let alpha_layer = match pass {
        NativeMaterialPass::Frame
            if source.contains("system.hashing.x > 0.5 && color_layer > 0") =>
        {
            "color_layer"
        }
        NativeMaterialPass::Frame => "layer",
        NativeMaterialPass::Shadow => "layer_c",
    };
    output = output.replace(
        "vec2f(textureDimensions(material_tex, 0))",
        &format!("vec2f(graphon_native_dimensions(0u, material_tex, {alpha_layer}, 0u))"),
    );
    let base = match pass {
        NativeMaterialPass::Frame => 8,
        NativeMaterialPass::Shadow => 16,
    };
    let mut extension = include_str!("../../../../shaders/material_native_inline.wgsl")
        .replace("__C_DESC__", &base.to_string())
        .replace("__D_DESC__", &(base + 5).to_string());
    for slot in 0..4 {
        extension = extension
            .replace(
                &format!("__C_VIEW_{slot}__"),
                &(base + 1 + slot).to_string(),
            )
            .replace(
                &format!("__D_VIEW_{slot}__"),
                &(base + 6 + slot).to_string(),
            );
    }
    output.push('\n');
    output.push_str(&extension);
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires hardware GPU with texture binding arrays and BC"]
    fn native_material_stock_pipeline_gpu_smoke() {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("hardware GPU");
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        let features = wgpu::Features::TEXTURE_COMPRESSION_BC
            | wgpu::Features::TEXTURE_BINDING_ARRAY
            | wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING;
        if !adapter.features().contains(features)
            || adapter.limits().max_binding_array_elements_per_shader_stage < 8
        {
            eprintln!("optional native texture binding feature set unavailable");
            return;
        }
        let (device, _queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("native stock material pipeline smoke"),
                required_features: features,
                required_limits: graphon_gfx::desktop_limits(&adapter),
                ..Default::default()
            }))
            .expect("native stock GPU device");
        assert!(super::supports_native_material_sampling(&device));
        let resources = crate::resources::FrameResources::new(
            &device,
            wgpu::TextureFormat::Bgra8UnormSrgb,
            (64, 64),
            (64, 64),
            crate::passes::gbuffer::NormalsMode::default(),
        );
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
    }

    #[test]
    fn only_material_array_samples_are_rewritten() {
        let src = r#"
let a = textureSample(material_tex, material_sampler, uv, clamp(i32(x), 0, 7));
let b = textureSampleLevel(
    material_data_tex, material_sampler_clamp, vec2f(uv.x, uv.y),
    i32(y), select(0.0, 3.0, smooth));
let c = textureSampleGrad(material_tex, material_sampler, uv, n, dpdx(uv), dpdy(uv));
let d = textureSampleBias(material_data_tex, material_sampler, uv, n, bias);
let e = textureSample(sky_tex, sky_sampler, uv);
let f = textureDimensions(material_tex, 0);
"#;
        let (output, n) = replace_sampling_calls(src);
        assert_eq!(n, 4);
        assert!(output.contains(
            "graphon_native_sample(0u, material_tex, material_sampler, uv, clamp(i32(x), 0, 7))"
        ));
        assert!(output.contains("graphon_native_sample_level(1u, material_data_tex, material_sampler_clamp, vec2f(uv.x, uv.y), i32(y), select(0.0, 3.0, smooth))"));
        assert!(output.contains("graphon_native_sample_grad(0u, material_tex, material_sampler, uv, n, dpdx(uv), dpdy(uv))"));
        assert!(output.contains(
            "graphon_native_sample_bias(1u, material_data_tex, material_sampler, uv, n, bias)"
        ));
        assert!(output.contains("textureSample(sky_tex, sky_sampler, uv)"));
        assert!(output.contains("textureDimensions(material_tex, 0)"));
    }

    #[test]
    fn stock_shaders_have_no_unsupported_material_sample_arity() {
        for source in [
            include_str!("../../../../shaders/mesh.wgsl"),
            include_str!("../../../../shaders/mesh_forward.wgsl"),
            include_str!("../../../../shaders/shadow.wgsl"),
            include_str!("../../../../shaders/sg_shadow.wgsl"),
        ] {
            let (rewritten, n) = replace_sampling_calls(source);
            assert!(n > 0);
            assert!(rewritten.contains("graphon_native_sample"));
            for line in rewritten.lines() {
                if line.contains("textureSample(material_")
                    || line.contains("textureSampleLevel(material_")
                {
                    panic!("unexpected material sample left in source: {line}");
                }
            }
        }
    }
}
