//! Independent GPU equivalence checks for the legacy migration, including both
//! planes of GrassGA compressed pairs and semantic BC5 normals.
use super::{sample_on_pipeline, sample_pipeline, FrameResources, TextureLibrary, TextureRole};
use crate::{
    scalar_texture::ScalarTexture,
    shader_graph::{
        bake_texture_refs_checked, bake_textures, fragment_source, migrate_legacy_textures,
        SgTextureObj, ShaderGraph, MESH_WGSL,
    },
    textures::{
        GrassMode, NativeTextureFormat as F, NativeTextureMip, NativeTexturePayload, TextureAsset,
    },
};
use wgpu::*;

#[test]
#[ignore = "hardware GPU with BC and R16_UNORM"]
fn p1_migration_native_pixel_parity_gpu() {
    let adapter = pollster::block_on(Instance::default().request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        required_features: Features::TEXTURE_COMPRESSION_BC | Features::TEXTURE_FORMAT_16BIT_NORM,
        ..Default::default()
    }))
    .unwrap();
    let mut res = FrameResources::new(
        &device,
        TextureFormat::Bgra8UnormSrgb,
        (32, 32),
        (32, 32),
        Default::default(),
    );
    let mut colors = TextureLibrary::with_white_layer();
    let mut data = TextureLibrary::with_white_layer();
    let make = |name: &str, format: F, srgb: bool, blocks: [Vec<u8>; 2]| {
        TextureAsset::encoded(
            name.into(),
            NativeTexturePayload {
                format,
                srgb,
                mips: blocks
                    .into_iter()
                    .zip([4, 2])
                    .map(|(bytes, n)| NativeTextureMip {
                        width: n,
                        height: n,
                        bytes,
                    })
                    .collect(),
            },
            |_| panic!("BC payload decoded to RGBA"),
        )
        .unwrap()
    };
    let bc1 = vec![0, 0xf8, 0, 0, 0, 0, 0, 0];
    let bc5 = |x, y| vec![x, x, 0, 0, 0, 0, 0, 0, y, y, 0, 0, 0, 0, 0, 0];
    let bc7 = |alpha: u8| {
        let mut bits = 1u128 << 6;
        let mut shift = 7;
        for v in [254u8, 0, 0, alpha] {
            for _ in 0..2 {
                bits |= u128::from(v / 2) << shift;
                shift += 7;
            }
        }
        bits.to_le_bytes().to_vec()
    };
    let ga12 = colors.push_asset(
        make("ga12", F::Bc1, true, [bc1.clone(), bc1])
            .with_grass_pair(
                GrassMode::Ga12,
                make("ga12-ga", F::Bc5, false, [bc5(32, 192), bc5(128, 64)]),
            )
            .unwrap(),
    );
    let ga24 = colors.push_asset(
        make("ga24", F::Bc7, true, [bc7(128), bc7(64)])
            .with_grass_pair(
                GrassMode::Ga24,
                TextureAsset::from_scalar(
                    "ga24-g".into(),
                    ScalarTexture::from_r16_levels(
                        4,
                        4,
                        vec![
                            0x1234u16.to_le_bytes().repeat(16),
                            0xabcdu16.to_le_bytes().repeat(4),
                        ],
                    )
                    .unwrap(),
                ),
            )
            .unwrap(),
    );
    let normal = data.push_asset(make("normal", F::Bc5, false, [bc5(191, 64), bc5(64, 191)]));
    let grid = colors.push(
        "grid".into(),
        &[
            50, 120, 190, 255, 190, 50, 120, 200, 25, 200, 100, 150, 100, 25, 50, 75,
        ],
        2,
        2,
    );
    res.ensure_textures(&device, &queue, &colors, &data);
    for id in [ga12, ga24] {
        let d = res
            .checked_texture_descriptor(TextureRole::Color, id, colors.generation(id as usize))
            .unwrap();
        assert!(
            d.grass_binding().is_some(),
            "must sample paired native planes"
        );
    }
    let resolve = |path: &str| match path {
        "ga12.ggrass" => Some(ga12),
        "ga24.ggrass" => Some(ga24),
        "grid.png" => Some(grid),
        _ => None,
    };
    let read = |source: &str, port: u32| {
        let mut old = ShaderGraph::from_gsg_str(source).unwrap();
        let mut new = old.clone();
        let delta = migrate_legacy_textures(&mut new).expect("migration");
        assert!(delta.changed(), "no migration: {source}");
        let mut expressions = Vec::new();
        for g in [&mut old, &mut new] {
            let not_found = bake_textures(
                g,
                &mut |path| resolve(path),
                &mut |path| (path == "normal.png").then_some(normal),
                &mut |_| None,
            );
            assert!(not_found.is_empty(), "{not_found:?}");
            let missing = bake_texture_refs_checked(g, &mut |path, role, array| {
                if array {
                    return None;
                }
                let (id, lib) = if role == SgTextureObj::MaterialData {
                    ((path == "normal.png").then_some(normal)?, &data)
                } else {
                    (resolve(path)?, &colors)
                };
                Some((id, Some(lib.generation(id as usize))))
            });
            assert!(missing.is_empty(), "{missing:?}");
            let src = fragment_source(MESH_WGSL, Some(g)).expect("compile migrated material");
            let prefix = format!("let sg2_{port} = ");
            let expr = src
                .lines()
                .find_map(|line| line.trim().strip_prefix(prefix.as_str()))
                .and_then(|line| line.strip_suffix(';'))
                .expect("RGBA expression")
                .to_owned();
            expressions.push(if port == 0 {
                format!("vec4f({expr},1.0)")
            } else {
                expr
            });
        }
        expressions
    };
    let mut pairs = Vec::new();
    for (path,kind,ty,mip,extra) in [
        ("ga12.ggrass","constant-texture","default","lod","lod: '0.0'"),
        ("ga12.ggrass","constant-texture","default","gradient","ddx: 'vec2f(0.5,0.0)', ddy: 'vec2f(0.0,0.5)'"),
        ("ga24.ggrass","constant-texture","default","lod","lod: '0.0'"),
        ("ga24.ggrass","constant-texture","default","lod","lod: '1.0'"),
        ("normal.png","constant-texture","normal","lod","lod: '0.0'"),
        ("normal.png","constant-texture","normal","lod","lod: '1.0'"),
        ("grid.png","constant-texture","default","lod","lod: '0.0'"),
        ("grid.png","triplanar-texture","default","lod","world: 'vec3f(0.125,0.625,0.375)', normal: 'vec3f(1,2,1)', sharpness: '2.0', tiling: '1.0', lod: '0.0'"),
    ]{
        let ty_field=if kind=="constant-texture"{format!("ty: {ty}, ")}else{String::new()};
        let uv=if kind=="constant-texture"{"uv: 'vec2f(0.375)', "}else{""};
        let yaml=format!(r#"version: 3
kind: surface
name: Native migration parity
nodes:
  - {{id: 1, kind: surface-output, pos: [0,0]}}
  - {{id: 2, kind: {kind}, path: {path}, {ty_field}mip: {mip}, pos: [0,0], defaults: {{{uv}{extra}}}}}
edges:
  - {{from_node: 2, from_port: 2, to_node: 1, to_port: 0}}
"#);
        pairs.extend(read(&yaml,2));
    }
    pairs.extend(read(
        r#"version: 3
kind: surface
name: Implicit normal parity
nodes:
  - {id: 1, kind: surface-output, pos: [0,0]}
  - {id: 2, kind: sample-normal, mip: lod, pos: [0,0], defaults: {uv: 'vec2f(0.375)', lod: '1.0'}}
edges:
  - {from_node: 2, from_port: 0, to_node: 1, to_port: 3}
"#,
        0,
    ));
    let common = include_str!("../../../../../../shaders/common.wgsl");
    let start = common.find("fn sg_triplanar_lod(").unwrap();
    let tail = &common[start..];
    let end = tail.find("\n}\n").unwrap() + 3;
    let mut shader=format!("{}\n{}\n{}\n@group(0) @binding(3) var material_tex:texture_2d_array<f32>;\n@group(0) @binding(6) var material_data_tex:texture_2d_array<f32>;\n@group(0) @binding(4) var material_sampler:sampler;\n@group(1) @binding(0) var<storage,read_write> output:array<vec4f,{}>;\nstruct Object {{params3: vec4f}}\n@compute @workgroup_size(1) fn cs() {{ let object=Object(vec4f(f32({normal}),0.,0.,0.));\n",
        include_str!("../../../../../../shaders/sg_texture_ref.wgsl"),
        include_str!("../../../../../../shaders/alpha_hash.wgsl"),&tail[..end],pairs.len());
    for (i, e) in pairs.iter().enumerate() {
        shader.push_str(&format!("output[{i}] = {e};\n"));
    }
    shader.push('}');
    let pipeline = sample_pipeline(&device, shader);
    let sampler = device.create_sampler(&SamplerDescriptor {
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        mipmap_filter: MipmapFilterMode::Linear,
        ..Default::default()
    });
    let pixels = sample_on_pipeline(
        &device,
        &queue,
        &res,
        &sampler,
        None,
        &pipeline,
        pairs.len() as u64,
    );
    for (i, ab) in pixels.chunks_exact(8).enumerate() {
        assert!(ab.iter().all(|v| v.is_finite()), "nonfinite read {i}");
        assert!(
            ab[..4] != [1., 0., 1., 1.],
            "diagnostic instead of valid pixel {i}"
        );
        assert!(
            ab[..4]
                .iter()
                .zip(&ab[4..])
                .all(|(a, b)| (*a - *b).abs() < 2e-6),
            "migration pair {i}: {:?} -> {:?}",
            &ab[..4],
            &ab[4..]
        );
        eprintln!("pair {i}: {:?} -> {:?}", &ab[..4], &ab[4..]);
    }
    assert!(
        pixels[1] > 0.1 && pixels[3] < 0.9,
        "GrassGA12 must include G and alpha companion"
    );
    assert!(
        pixels[17] > 0.05 && pixels[20 + 3] < 0.9,
        "GrassGA24 must include R16 auxiliary G"
    );
    assert!(pixels[4 * 8 + 2] > 0.5, "BC5 must reconstruct Z");
    eprintln!(
        "{}: {} valid native legacy/migrated pairs",
        adapter.get_info().name,
        pairs.len() / 2
    );
}
