//! Ordinary Surface material and G-buffer acceptance, independent of the free compute graph.
use super::{acceptance::hardware, Algorithm, BitDepth, Parameters, Spectrum};
use crate::asset_ids::AssetRegistry;
use std::path::Path;

#[test]
#[ignore = "full renderer material graph on a real GPU"]
fn blue_noise_surface_material_albedo() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let file = "scenes/blue_noise_material.ges";
    let p = Parameters {
        // The shipped PNG and its metadata retain generation v1.
        generation_version: 1,
        size: 16,
        algorithm: Algorithm::Classic,
        layers: 64,
        seed: 37,
        bit_depth: BitDepth::R8,
        spectrum: Spectrum {
            optimization_iterations: 256,
            ..Default::default()
        },
        ..Default::default()
    };
    let path = root.join("textures/blue_noise_classic.png");
    assert_eq!(
        crate::asset_ids::blue_noise_parameters_of(&path),
        Some(p.clone())
    );
    assert_eq!(
        super::codec::import(&path).unwrap().pixels,
        super::generate(&p, |_| {}, || false).unwrap().pixels
    );
    let reg = AssetRegistry::scan_read_only(&root);
    let doc = std::fs::read_to_string(root.join(file)).unwrap();
    let scene = crate::scene::SceneData::from_ges_str(&doc, &reg).unwrap();
    let mut world = crate::world::World::from_scene_in(&scene, &reg);
    world.set_free_camera(glam::vec3(0., 0., 4.), glam::Vec3::ZERO);
    world.taa_enabled = false;
    world.update(1.0 / 60.0);
    let mut snap = world.extract(1.0, 50.0, 0.1, 80.0);
    assert_eq!(snap.instances.len(), 1);
    let m = &snap.instances[0].material;
    assert_ne!(m.shader, 0, "Surface Shader Graph not assigned");
    assert_ne!(m.texture, 0, "missing texture assignment");
    let layer = m.texture as usize;
    let (d, q) = hardware();
    let mut draw = material_gbuffer(&d, &q);
    let noise = draw(&snap);
    assert!(std::sync::Arc::make_mut(&mut snap.textures).replace_layer(layer, &[255; 4], 1, 1));
    let white = draw(&snap);
    let changed = noise
        .chunks_exact(4)
        .zip(white.chunks_exact(4))
        .filter(|(a, b)| a[0].abs_diff(b[0]) > 8)
        .count();
    let levels: std::collections::BTreeSet<_> = noise
        .chunks_exact(4)
        .zip(white.chunks_exact(4))
        .filter(|(a, b)| a[0].abs_diff(b[0]) > 8)
        .map(|(a, _)| a[0])
        .collect();
    println!(
        "Actual R8 material through GBuffer: {changed} changed pixels; {} distinct material-red values",
        levels.len()
    );
    assert!(
        changed > 256 && levels.len() > 8,
        "no visible generated texture on the assigned material"
    );
}

fn material_gbuffer<'a>(
    d: &'a wgpu::Device,
    q: &'a wgpu::Queue,
) -> impl FnMut(&graphon_render::snapshot::RenderSnapshot) -> Vec<u8> + 'a {
    let size = (64, 64);
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = graphon_render::Renderer::new(d, format, size, 1.);
    let target = d.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    move |snap: &graphon_render::snapshot::RenderSnapshot| {
        let cmd = renderer.render(d, q, snap, &view, size, false);
        q.submit([cmd]);
        let (gb, fmt, _) = renderer.readback_source("gbuffer0").unwrap();
        assert!(matches!(
            fmt,
            wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb
        ));
        let read = d.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 256 * 64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = d.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            gb.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &read,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(64),
                },
            },
            gb.size(),
        );
        q.submit([enc.finish()]);
        let sl = read.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        sl.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let bytes = sl.get_mapped_range().unwrap().to_vec();
        read.unmap();
        bytes
    }
}

#[test]
#[ignore = "real native R16/STBN material through Surface and GBuffer"]
fn blue_noise_surface_r16_dynamic_slice_low_bits() {
    use graphon_render::scalar_texture::ScalarTexture;
    use graphon_render::shader_graph::SgParamValue;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let reg = AssetRegistry::scan_read_only(&root);
    let doc = std::fs::read_to_string(root.join("scenes/blue_noise_surface_stbn.ges")).unwrap();
    let scene = crate::scene::SceneData::from_ges_str(&doc, &reg).unwrap();
    let mut world = crate::world::World::from_scene_in(&scene, &reg);
    world.set_free_camera(glam::vec3(0., 0., 4.), glam::Vec3::ZERO);
    world.taa_enabled = false;
    world.update(1. / 60.);
    let (d, q) = hardware();
    assert!(d
        .features()
        .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM));
    let mut draw = material_gbuffer(&d, &q);
    let first = world.extract(1., 50., 0.1, 80.);
    let material = &first.instances[0].material;
    assert_ne!(material.shader, 0);
    let id = material.texture as usize;
    let named = first.textures.asset(id).name.clone();
    let source = first
        .textures
        .asset(id)
        .scalar
        .as_ref()
        .expect("assigned KTX2 was not imported as a scalar asset");
    assert_eq!(source.format, wgpu::TextureFormat::R16Unorm);
    assert_eq!(source.layers, 8);
    assert!(draw(&first).chunks_exact(4).any(|p| p[0] > 220));
    let mut fixture_library = first.textures.clone();
    drop(first);
    // Two R16 layers, two levels. 32766 and 32767 quantize to the same R8
    // value. Mip 1 swaps the layers' values to catch dropped mip chains.
    let encoded = two_mip_r16_threshold_fixture();
    assert_eq!((32766u32 + 128) / 257, (32767u32 + 128) / 257);
    // Change the asset once, not once per selection. Across the next five
    // frames only the material parameters change; the texture generation
    // and descriptor remain unchanged.
    assert!(
        std::sync::Arc::make_mut(&mut fixture_library).replace_asset(
            id,
            graphon_render::textures::TextureAsset::from_scalar(
                named,
                ScalarTexture::from_ktx2(&encoded).unwrap(),
            ),
        )
    );
    let mut pixels = Vec::new();
    for (frame, lod) in [(0u32, 0u32), (1, 0), (0, 1), (1, 1), (0, 0)] {
        let overrides = std::collections::BTreeMap::from([
            ("Frame".into(), SgParamValue::Scalar(frame as f32)),
            ("Lod".into(), SgParamValue::Scalar(lod as f32)),
            ("Threshold".into(), SgParamValue::Scalar(32766.5 / 65535.0)),
        ]);
        world.set_instance_sg_params(0, overrides.clone());
        for sub in world.instances[0].instance.surface_mats.values_mut() {
            sub.sg_params.extend(overrides.clone());
        }
        let mut snap = world.extract(1., 50., 0.1, 80.);
        let entry = snap
            .surface_graphs
            .iter()
            .find(|g| {
                g.uid == snap.instances[0].material.shader
                    && g.params_key == snap.instances[0].material.sg_params_key
            })
            .unwrap();
        assert_eq!(entry.params_page[0], frame as f32);
        snap.textures = fixture_library.clone();
        pixels.push(draw(&snap));
    }
    assert_eq!(
        pixels[0], pixels[4],
        "returning to frame 0 changed the Surface result"
    );
    assert_eq!(pixels[1], pixels[2], "tail mip of slice 0 must be bright");
    assert_eq!(pixels[0], pixels[3], "tail mip of slice 1 must be dark");
    let changed = pixels[0]
        .chunks_exact(4)
        .zip(pixels[1].chunks_exact(4))
        .filter(|(a, b)| a[0] < 16 && b[0] > 230)
        .count();
    println!(
        "native R16 Surface selects 32766/32767 in distinct slices: {changed} G-buffer pixels"
    );
    assert!(
        changed > 256,
        "slice selection or low bits lost; {changed} pixels crossed threshold"
    );
}

/// Two levels (2x2 and 1x1), two R16 layers, level index ordered base→tail;
/// bytes ordered tail→base as required by the KTX2 specification.
fn two_mip_r16_threshold_fixture() -> Vec<u8> {
    let (lo, hi) = (32766u16, 32767u16);
    let base: Vec<u8> = [lo, lo, lo, lo, hi, hi, hi, hi]
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect();
    let single = super::codec::encode_scalar_ktx2(2, 2, 2, 2, &base).unwrap();
    let mut b = single[..80].to_vec();
    b[40..44].copy_from_slice(&2u32.to_le_bytes());
    b[48..52].copy_from_slice(&128u32.to_le_bytes());
    b[56..64].fill(0);
    for v in [176u64, 16, 16, 172, 4, 4] {
        b.extend(v.to_le_bytes());
    }
    b.extend(&single[104..148]);
    b.extend(hi.to_le_bytes());
    b.extend(lo.to_le_bytes());
    b.extend(base);
    b
}

/// Prove the new Texture2D pin against the actual native Surface/G-buffer
/// pipelines, including one-bit R16 separation, mip selection and live params.
#[test]
#[ignore = "real hardware native 2D textures through Surface and GBuffer"]
fn sample_texture_asset_gpu_r16_assets_lod_named_override_and_reload() {
    use graphon_render::shader_graph::{SgParamValue, SgTexture};
    use std::collections::BTreeMap;

    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let scratch =
        Scratch(std::env::temp_dir().join(format!("graphon-sg-native-2d-{}", std::process::id())));
    std::fs::create_dir(&scratch.0).unwrap();
    let a_path = scratch.0.join("dark.ktx2");
    let b_path = scratch.0.join("bright_normal.ktx2");
    let path_a = a_path.to_str().unwrap().replace('\\', "/");
    let path_b = b_path.to_str().unwrap().replace('\\', "/");
    let (lo, hi) = (32766, 32767);
    assert_eq!((32766u32 + 128) / 257, (32767u32 + 128) / 257);
    std::fs::write(&a_path, two_mip_r16_d2(lo, hi)).unwrap();
    std::fs::write(&b_path, two_mip_r16_d2(hi, lo)).unwrap();

    let reg = AssetRegistry::scan_read_only(&scratch.0);
    let doc = r#"scene: {version: 1, name: Native R16 D2}
settings:
  camera: {orbit_radius: 4.0, height: 1.0, target: [0.0, 0.0, 0.0]}
  sun: {dir: [0.45, 0.75, 0.35], color: [1.0, 1.0, 1.0], intensity: 1.0}
  ambient: {sky: [0.3, 0.3, 0.3], sky_gain: 1.0, ground: [0.2, 0.2, 0.2], ground_gain: 1.0}
nodes:
- id: 1
  name: Cube
  kind: mesh
  transform: {scale: [2.0, 2.0, 2.0]}
  mesh:
    source: {path: 'procedural:cube'}
"#;
    let scene = crate::scene::SceneData::from_ges_str(doc, &reg).unwrap();
    let mut world = crate::world::World::from_scene_in(&scene, &reg);
    world.set_free_camera(glam::vec3(0., 0., 4.), glam::Vec3::ZERO);
    world.taa_enabled = false;
    let (d, q) = hardware();
    assert!(d
        .features()
        .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM));
    let mut draw = material_gbuffer(&d, &q);
    let shader = |file: &str, producer: &str, path: &str| {
        let path = serde_yaml_ng::to_string(path).unwrap().trim().to_owned();
        let code = format!(
            r#"version: 3
kind: surface
name: Native R16 Texture2D
params:
  - {{name: Lod, default: 0.0}}
  - {{name: Map, default: {{path: {path}}}}}
nodes:
  - {{id: 1, pos: [420, 100], kind: surface-output}}
  - {{id: 2, pos: [180, 100], kind: sample-texture, mip: lod, defaults: {{uv: 'vec2f(0.25, 0.25)'}}}}
  - {{id: 3, pos: [0, 100], {producer}}}
  - {{id: 4, pos: [280, 100], kind: step, defaults: {{edge: '{}'}}}}
  - {{id: 5, pos: [0, 160], kind: param-scalar, name: Lod}}
edges:
  - {{from_node: 5, from_port: 0, to_node: 2, to_port: 2}}
  - {{from_node: 3, from_port: 0, to_node: 2, to_port: 3}}
  - {{from_node: 2, from_port: 3, to_node: 4, to_port: 1}}
  - {{from_node: 4, from_port: 0, to_node: 1, to_port: 0}}
"#,
            32766.5f32 / 65535.
        );
        let graph_path = scratch.0.join(file);
        std::fs::write(&graph_path, code).unwrap();
        graph_path.to_str().unwrap().replace('\\', "/")
    };
    let static_a = shader(
        "static-color.gsg",
        &format!(
            "kind: texture-asset-2d, role: material-color, path: '{}'",
            path_a.replace('\'', "''")
        ),
        &path_a,
    );
    let static_b = shader(
        "static-data.gsg",
        &format!(
            "kind: texture-asset-2d, role: material-data, path: '{}'",
            path_b.replace('\'', "''")
        ),
        &path_b,
    );
    let named = shader(
        "named.gsg",
        "kind: texture-asset-parameter, name: Map",
        &path_a,
    );
    let a = world.load_shader_graph(&static_a).unwrap();
    let b = world.load_shader_graph(&static_b).unwrap();
    let live = world.load_shader_graph(&named).unwrap();

    let params = |lod, replacement: Option<&str>| {
        let mut p = BTreeMap::from([("Lod".into(), SgParamValue::Scalar(lod))]);
        if let Some(path) = replacement {
            p.insert(
                "Map".into(),
                SgParamValue::Texture(SgTexture {
                    path: path.into(),
                    ..Default::default()
                }),
            );
        }
        p
    };
    let snapshot = |world: &mut crate::world::World, uid, lod, replacement| {
        let instance = &mut world.instances[0].instance;
        instance.material_asset = 0;
        instance.surface_mats.clear();
        instance.material.shader = uid;
        world.set_instance_sg_params(0, params(lod, replacement));
        world.update(1. / 60.);
        let snap = world.extract(1., 50., 0.1, 80.);
        assert_eq!(snap.instances[0].material.shader, uid);
        snap
    };
    let dark = snapshot(&mut world, a, 0., None);
    let bright = snapshot(&mut world, b, 0., None);
    let a_idx = dark.textures.id_of(&path_a).unwrap() as usize;
    let b_idx = bright.textures_data.id_of(&path_b).unwrap() as usize;
    for native in [
        dark.textures.asset(a_idx),
        bright.textures_data.asset(b_idx),
    ] {
        let scalar = native.scalar.as_ref().unwrap();
        assert_eq!(scalar.format, wgpu::TextureFormat::R16Unorm);
        assert_eq!(scalar.layers, 1);
        assert!(!scalar.array);
        assert_eq!(scalar.levels.len(), 2);
    }
    let pixels_dark = draw(&dark);
    let pixels_bright = draw(&bright);
    let changed = pixels_dark
        .chunks_exact(4)
        .zip(pixels_bright.chunks_exact(4))
        .filter(|(x, y)| x[0] < 16 && y[0] > 230)
        .count();
    println!("Actual native R16 D2 Color/Data: {changed} pixels distinguish 32766 from 32767");
    assert!(changed > 256);
    assert_eq!(draw(&snapshot(&mut world, a, 1., None)), pixels_bright);
    assert_eq!(draw(&snapshot(&mut world, b, 1., None)), pixels_dark);

    let named_default = snapshot(&mut world, live, 0., None);
    let named_override = snapshot(&mut world, live, 0., Some(&path_b));
    let frame_entry = |s: &graphon_render::snapshot::RenderSnapshot| {
        s.surface_graphs
            .iter()
            .find(|g| g.uid == live)
            .unwrap()
            .clone()
    };
    let d0 = frame_entry(&named_default);
    let d1 = frame_entry(&named_override);
    assert_eq!(d0.identity_hash, d1.identity_hash);
    assert_ne!(d0.params_key, d1.params_key);
    assert_eq!(draw(&named_default), pixels_dark);
    assert_eq!(draw(&named_override), pixels_bright);

    // Check the migration through a saved, reopened .gsg and real material overrides.
    use graphon_render::shader_graph::{SgMipMode, SgNodeKind, ShaderGraph};
    let mut legacy = ShaderGraph::from_gsg_str(&std::fs::read_to_string(&named).unwrap()).unwrap();
    legacy.nodes.retain(|node| node.id != 3);
    legacy.edges.retain(|edge| edge.from_node != 3);
    legacy
        .nodes
        .iter_mut()
        .find(|node| node.id == 2)
        .unwrap()
        .kind = SgNodeKind::ParamTexture {
        name: "Map".into(),
        clamp: true,
        mip: SgMipMode::Lod,
    };
    let legacy_file = scratch.0.join("migration.gsg");
    let legacy_path = legacy_file.to_str().unwrap().replace('\\', "/");
    std::fs::write(&legacy_file, legacy.to_gsg_string().unwrap()).unwrap();
    let legacy_uid = world.load_shader_graph(&legacy_path).unwrap();
    let reference = [
        draw(&snapshot(&mut world, legacy_uid, 0., None)),
        draw(&snapshot(&mut world, legacy_uid, 0., Some(&path_b))),
    ];
    assert_eq!(reference[0], pixels_dark);
    assert_eq!(reference[1], pixels_bright);
    assert_eq!(legacy.migrate_legacy_texture_properties(), 1);
    std::fs::write(&legacy_file, legacy.to_gsg_string().unwrap()).unwrap();
    assert_eq!(world.load_shader_graph(&legacy_path).unwrap(), legacy_uid);
    assert_eq!(
        draw(&snapshot(&mut world, legacy_uid, 0., None)),
        reference[0]
    );
    assert_eq!(
        draw(&snapshot(&mut world, legacy_uid, 0., Some(&path_b))),
        reference[1]
    );
    println!("Migrated texture-property preserves every G-buffer byte for both material overrides");

    // A second real Surface graph emits the raw sampled RGB, so a stale
    // generation can be distinguished from either valid R16 threshold result.
    let mut raw = ShaderGraph::from_gsg_str(&std::fs::read_to_string(&named).unwrap()).unwrap();
    raw.nodes.retain(|node| node.id != 4);
    raw.edges
        .retain(|edge| edge.from_node != 4 && edge.to_node != 4);
    raw.edges.push(graphon_render::shader_graph::SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 1,
        to_port: 0,
    });
    let raw_file = scratch.0.join("raw.gsg");
    let raw_path = raw_file.to_str().unwrap().replace('\\', "/");
    std::fs::write(&raw_file, raw.to_gsg_string().unwrap()).unwrap();
    let raw_uid = world.load_shader_graph(&raw_path).unwrap();
    let raw_entry = |s: &graphon_render::snapshot::RenderSnapshot| {
        s.surface_graphs
            .iter()
            .find(|g| g.uid == raw_uid && g.params_key == s.instances[0].material.sg_params_key)
            .unwrap()
            .clone()
    };
    let captured_raw = snapshot(&mut world, raw_uid, 0., Some(&path_b));
    let captured_page = raw_entry(&captured_raw);
    let version = named_override.textures_data.generation(b_idx);
    let row_index = captured_page
        .params_page
        .chunks_exact(4)
        .position(|row| {
            row[0] == b_idx as f32
                && row[1] == 1.25
                && row[2].to_bits() == version as u32
                && row[3].to_bits() == (version >> 32) as u32
        })
        .expect("actual Data2D Blackboard row captures the old full generation");
    std::fs::write(&b_path, two_mip_r16_d2(lo, hi)).unwrap();
    world
        .reimport_texture(&scratch.0, "bright_normal.ktx2", &b_path)
        .unwrap();
    let reloaded = snapshot(&mut world, live, 0., Some(&path_b));
    assert_ne!(reloaded.textures_data.generation(b_idx), version);
    assert_eq!(frame_entry(&reloaded).identity_hash, d1.identity_hash);
    // The logical graph/pipeline stays the same, but its captured texture
    // generation is part of the checked uniform page and must be republished.
    let new_key = frame_entry(&reloaded).params_key;
    assert_ne!(
        new_key, d1.params_key,
        "hot reload must invalidate the captured generation"
    );
    println!(
        "R16 reimport refreshed the captured uniform identity: {} -> {new_key}",
        d1.params_key
    );
    assert_eq!(draw(&reloaded), pixels_dark);
    assert_eq!(
        reloaded.textures_data.id_of(&path_b),
        Some(b_idx as u32),
        "logical asset ID must remain stable"
    );
    let generation = reloaded.textures_data.generation(b_idx);
    let mut raw_fresh = snapshot(&mut world, raw_uid, 0., Some(&path_b));
    let fresh_page = raw_entry(&raw_fresh);
    assert_eq!(fresh_page.identity_hash, captured_page.identity_hash);
    assert_ne!(fresh_page.params_key, captured_page.params_key);
    let row = &fresh_page.params_page[row_index * 4..row_index * 4 + 4];
    assert_eq!((row[0], row[1]), (b_idx as f32, 1.25));
    assert_eq!(
        (row[2].to_bits(), row[3].to_bits()),
        (generation as u32, (generation >> 32) as u32)
    );
    let fresh_pixels = draw(&raw_fresh);
    // Reuse only the old captured uniform page with the fresh texture library.
    // Do not re-publish an old TextureLibrary or fake the readback.
    let entry = raw_fresh
        .surface_graphs
        .iter_mut()
        .find(|g| g.uid == raw_uid && g.params_key == fresh_page.params_key)
        .unwrap();
    entry.params_key = captured_page.params_key;
    entry.params_page = captured_page.params_page;
    raw_fresh.instances[0].material.sg_params_key = captured_page.params_key;
    let stale_pixels = draw(&raw_fresh);
    let rejected = fresh_pixels
        .chunks_exact(4)
        .zip(stale_pixels.chunks_exact(4))
        .filter(|(valid, rejected)| {
            valid[0] > 100
                && valid[0] < 200
                && valid[2] < 16
                && rejected[0] > 230
                && rejected[2] > 230
                && rejected[1] < 16
        })
        .count();
    assert!(rejected>256, "stale R16 captured page must render diagnostic magenta, not live/reused texels: {rejected}");
    assert_eq!(
        draw(&snapshot(&mut world, raw_uid, 0., Some(&path_b))),
        fresh_pixels
    );
    println!("R16 real GBuffer hot reimport: same logical ID {b_idx}, full generation {version}->{generation}; {rejected} stale-page pixels rejected, fresh raw output recovered");
}

fn two_mip_r16_d2(base: u16, tail: u16) -> Vec<u8> {
    let base: Vec<u8> = [base; 4].into_iter().flat_map(u16::to_le_bytes).collect();
    let one = super::codec::encode_scalar_ktx2(2, 2, 0, 2, &base).unwrap();
    let mut out = one[..80].to_vec();
    out[40..44].copy_from_slice(&2u32.to_le_bytes());
    out[48..52].copy_from_slice(&128u32.to_le_bytes());
    out[56..64].fill(0);
    for value in [176u64, 8, 8, 172, 2, 2] {
        out.extend(value.to_le_bytes());
    }
    out.extend(&one[104..148]);
    out.extend(tail.to_le_bytes());
    out.extend([0; 2]);
    out.extend(base);
    out
}
