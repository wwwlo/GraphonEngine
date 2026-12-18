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
    use naga::{AddressSpace, ImageClass, ImageDimension, ScalarKind, TypeInner};
    let module = naga::front::wgsl::parse_str(source).ok()?;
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

/// Calls to graphon-native helpers receive the original fallback texture
/// and sampler; this preserves sampler/clamp/bias/grad behaviour.
fn rewrite_call(
    name: &str,
    arguments: &[&str],
    bindings: &MaterialTextureBindings,
) -> Option<String> {
    let source = arguments.first().map(|arg| arg.trim())?;
    let role = bindings.role(source)?;
    let (function, expected) = match name {
        "sg_triplanar" => ("graphon_native_triplanar", 7),
        "sg_triplanar_lod" => ("graphon_native_triplanar_lod", 8),
        "sg_triplanar_bias" => ("graphon_native_triplanar_bias", 8),
        "sg_triplanar_grad" => ("graphon_native_triplanar_grad", 9),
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
    if !source[start..].trim().is_empty() {
        args.push(source[start..].trim());
    }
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

#[cfg(test)]
fn replace_sampling_calls(source: &str) -> (String, usize) {
    replace_sampling_calls_with_bindings(
        source,
        &MaterialTextureBindings {
            color: Some("material_tex".into()),
            data: Some("material_data_tex".into()),
        },
    )
}

fn replace_sampling_calls_with_bindings(
    source: &str,
    bindings: &MaterialTextureBindings,
) -> (String, usize) {
    const NAMES: [&str; 8] = [
        "sg_triplanar_grad",
        "sg_triplanar_bias",
        "sg_triplanar_lod",
        "sg_triplanar",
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
        if let Some(replacement) = rewrite_call(name, &args, bindings) {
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
    // Inspect Naga globals rather than matching formatted WGSL declarations.
    // Only the engine-owned binding contract can opt into native pool routing.
    let Some(bindings) = material_texture_bindings(&source, pass) else {
        return source;
    };
    let (mut output, count) = replace_sampling_calls_with_bindings(&source, &bindings);
    if count == 0 {
        return output;
    }
    // Nested material calls inside UV/lod expressions must also be resolved.
    // Once rewritten, graphon_native_* cannot match a textureSample prefix.
    loop {
        let (next, count) = replace_sampling_calls_with_bindings(&output, &bindings);
        if count == 0 {
            break;
        }
        output = next;
    }
    // Layer count in Shader Graph codegen and shadow alpha passes is the
    // *logical* library length. The compact RGBA fallback contains only
    // unsupported layers and must never clamp native logical IDs.
    for (role, name, descriptor) in [
        (0, bindings.color.as_deref(), "graphon_native_color_desc"),
        (1, bindings.data.as_deref(), "graphon_native_data_desc"),
    ] {
        let Some(tex) = name else { continue };
        output = output.replace(
            &format!("textureNumLayers({tex})"),
            &format!("{descriptor}[0].slot_plus_one"),
        );
        // Ray footprints are in UV units. Each logical texture has its
        // own native dimensions and mip chain.
        if output.contains("fn rt_texture_lod(") {
            output = output.replace(
                &format!("textureDimensions({tex},0),textureNumLevels({tex})"),
                &format!("graphon_native_dimensions({role}u, {tex}, i32(layer), 0u), graphon_native_levels({role}u, {tex}, i32(layer))"),
            );
        }
    }
    // Hashed alpha LOD must use physical dimensions. Without this, a
    // 4K native cutout paired with a legacy 512x512 copy differs between
    // G-Buffer, depth and shadow when minified or magnified.
    let alpha_layer = match pass {
        NativeMaterialPass::Frame | NativeMaterialPass::Shadow
            if source.contains("system.hashing.x > 0.5 && color_layer > 0") =>
        {
            "color_layer"
        }
        NativeMaterialPass::Frame | NativeMaterialPass::PostSky => "layer",
        NativeMaterialPass::Shadow => "layer_c",
    };
    if let Some(color_tex) = bindings.color.as_deref() {
        output = output.replace(
            &format!("vec2f(textureDimensions({color_tex}, 0))"),
            &format!("vec2f(graphon_native_dimensions(0u, {color_tex}, {alpha_layer}, 0u))"),
        );
    }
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
    fn triplanar_routes_all_projections_by_material_role() {
        let helpers = super::native_triplanar();
        assert_eq!(helpers.matches("role, t,").count(), 12);
        for (suffix, extra) in [
            ("", ""),
            ("_bias", ", bias"),
            ("_lod", ", lod"),
            ("_grad", ", dx, dy"),
        ] {
            for (texture, role) in [
                ("material_tex", "0u"),
                ("material_data_tex", "1u"),
                ("terrain", ""),
            ] {
                let call = format!("sg_triplanar{suffix}({texture}, s, 4, p, n, 1., 4.{extra},)");
                let (out, count) = super::replace_sampling_calls(&call);
                if role.is_empty() {
                    assert_eq!(out, call);
                } else {
                    assert_eq!(count, 1);
                    assert!(out.starts_with(&format!(
                        "graphon_native_triplanar{suffix}({role}, {texture},"
                    )));
                }
            }
        }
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
    return textureSampleLevel(custom_color, sample_state, vec2f(0.5), 2, 1.0);
}
"#;
        let bindings = material_texture_bindings(source, NativeMaterialPass::PostSky)
            .expect("typed Post/Sky engine texture bindings");
        assert_eq!(bindings.color.as_deref(), Some("custom_color"));
        assert_eq!(bindings.data.as_deref(), Some("custom_data"));
        let (rewritten, calls) = replace_sampling_calls_with_bindings(source, &bindings);
        assert_eq!(calls, 1);
        assert!(rewritten.contains(
            "graphon_native_sample_level(0u, custom_color, sample_state, vec2f(0.5), 2, 1.0)"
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
