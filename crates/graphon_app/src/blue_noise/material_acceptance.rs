//! End-to-end R8 production-material acceptance, distinct from the native-array compute graph.
use super::{acceptance::hardware, Algorithm, BitDepth, Parameters, Spectrum};
use crate::asset_ids::AssetRegistry;
use std::path::Path;

#[test]
#[ignore = "full renderer material graph on a real GPU"]
fn blue_noise_surface_material_albedo() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let file = "scenes/blue_noise_material.ges";
    let p = Parameters {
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
    let size = (64, 64);
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = graphon_render::Renderer::new(&d, format, size, 1.);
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
    let mut draw = |snap: &graphon_render::snapshot::RenderSnapshot| {
        let cmd = renderer.render(&d, &q, snap, &view, size, false);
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
    };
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
    println!("Actual R8 material through GBuffer: {changed} changed pixels; {} distinct material-red values",levels.len());
    assert!(
        changed > 256 && levels.len() > 8,
        "no visible generated texture on the assigned material"
    );
}
