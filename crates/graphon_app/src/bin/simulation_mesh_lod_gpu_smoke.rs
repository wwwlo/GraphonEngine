//! GPU raster readback and triangle RT arena lifecycle for authored LOD pins.
//! Run from the repository root with cargo run --bin simulation_mesh_lod_gpu_smoke.
use glam::Vec3;
use graphon_app::{
    asset_ids::{AssetRegistry, ASSETS_ROOT},
    scene::SceneData,
    world::{GiMode, World},
};
use graphon_render::{
    mesh::{self, MeshLod},
    raytracing::RayTracingBackend,
    simulation_mesh_lod::{select_simulation_mesh_lod, SimulationMeshQuality},
    Renderer,
};

const SIZE: (u32, u32) = (320, 256);
const SCENE: &str = r#"
scene:
  version: 1
  name: Simulation mesh LOD GPU probe
settings:
  camera:
    orbit_radius: 5.0
    height: 4.0
    target: [0.0, 0.0, 0.0]
  sun:
    dir: [0.4, 0.8, 0.3]
    color: [1.0, 1.0, 1.0]
    intensity: 3.0
  ambient:
    sky: [0.12, 0.12, 0.13]
    sky_gain: 1.0
    ground: [0.08, 0.08, 0.09]
    ground_gain: 1.0
nodes:
- id: 1
  name: Probe
  kind: mesh
  mesh:
    source:
      path: procedural:plane
    material:
      albedo: [0.8, 0.3, 0.1]
      roughness: 0.8
"#;

fn read_gbuffer(renderer: &Renderer, device: &wgpu::Device, queue: &wgpu::Queue) -> Vec<u8> {
    let (tex, _, _) = renderer.readback_source("gbuffer0").expect("gbuffer0");
    let (w, h) = (tex.width(), tex.height());
    let row = (w * 4).div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("simulation LOD readback"),
        size: u64::from(row) * u64::from(h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let data = buffer.slice(..).get_mapped_range().unwrap();
    let mut result = Vec::with_capacity((w * h * 4) as usize);
    for line in data.chunks_exact(row as usize) {
        result.extend_from_slice(&line[..(w * 4) as usize]);
    }
    drop(data);
    buffer.unmap();
    result
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("GPU adapter");
    let info = adapter.get_info();
    println!("Adapter: {:?}", info);
    assert_ne!(
        info.device_type,
        wgpu::DeviceType::Cpu,
        "software adapter is not a GPU smoke"
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("simulation mesh LOD GPU smoke"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("GPU device");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, SIZE, 1.);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("simulation mesh LOD target"),
        size: wgpu::Extent3d {
            width: SIZE.0,
            height: SIZE.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let assets = AssetRegistry::scan_read_only(std::path::Path::new(ASSETS_ROOT));
    let scene = SceneData::from_ges_str(SCENE, &assets).unwrap();
    let mut world = World::from_scene_in(&scene, &assets);
    world.taa_enabled = false;
    world.shadows_enabled = false;
    world.gi_mode = GiMode::Webray;
    world.ray_backend = RayTracingBackend::SoftwareTriangles;
    world.ssao.enabled = false;
    world.bloom_enabled = false;
    world.dof_enabled = false;
    world.auto_exposure_enabled = false;
    world.fog_enabled = false;
    world.set_free_camera(Vec3::new(0., 4., 3.), Vec3::ZERO);
    let mesh = world
        .instances
        .iter()
        .find(|o| o.id == 1)
        .unwrap()
        .instance
        .mesh;
    // Two separated quads: the lower LODs remove entire visible triangles.
    let mut base = mesh::plane();
    for v in &mut base.vertices {
        v[0] -= 0.6;
    }
    let mut second = mesh::plane();
    for v in &mut second.vertices {
        v[0] += 0.6;
    }
    let offset = base.vertices.len() as u32;
    base.vertices.extend(second.vertices);
    base.indices
        .extend(second.indices.into_iter().map(|i| i + offset));
    let mut reduced = base.clone();
    reduced.indices.truncate(6);
    let mut coarse = base.clone();
    coarse.indices.truncate(3);
    assert!(std::sync::Arc::make_mut(&mut world.meshes).replace_full(
        mesh,
        base,
        None,
        None,
        None,
        vec![],
        vec![
            MeshLod {
                name: "reduced".into(),
                cpu: reduced,
                surfaces: vec![]
            },
            MeshLod {
                name: "abstract".into(),
                cpu: coarse,
                surfaces: vec![]
            }
        ],
        vec![]
    ));
    let asset = world.meshes.asset(mesh);
    let reduced = select_simulation_mesh_lod(asset, None, SimulationMeshQuality::Reduced).unwrap();
    let coarse = select_simulation_mesh_lod(asset, None, SimulationMeshQuality::Abstract).unwrap();
    let mut snapshot = world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50., 0.1, 80.);
    snapshot.instances.retain(|i| i.object_id == 1);
    assert_eq!(snapshot.instances.len(), 1);
    let original = snapshot.instances[0].clone();
    let mut draw = |pin: Option<u8>| {
        snapshot.instances.clear();
        if let Some(pin) = pin {
            let mut item = original.clone();
            item.lod_override = Some(pin);
            snapshot.instances.push(item);
        }
        // Repeat so asynchronous culling/history settles, without timing claims.
        for _ in 0..3 {
            queue.submit([renderer.render(&device, &queue, &snapshot, &view, SIZE, false)]);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
        let stats = renderer.prep_breakdown().ray_scene;
        let expected = match pin {
            None => 0,
            Some(0) => 4,
            Some(1) => 2,
            Some(2) => 1,
            _ => panic!("invalid fixture pin"),
        };
        assert_eq!(
            stats.instances,
            u32::from(pin.is_some()),
            "RT instance count for {pin:?}"
        );
        assert_eq!(stats.triangles, expected, "RT triangles for {pin:?}");
        read_gbuffer(&renderer, &device, &queue)
    };
    let empty = draw(None);
    let full = draw(Some(0));
    let reduced_frame = draw(Some(reduced));
    let coarse_frame = draw(Some(coarse));
    let restored = draw(Some(0));
    let detached = draw(None);
    let difference = |a: &[u8], b: &[u8]| {
        a.chunks_exact(4)
            .zip(b.chunks_exact(4))
            .filter(|(x, y)| x != y)
            .count()
    };
    let f = difference(&full, &empty);
    let r = difference(&reduced_frame, &empty);
    let c = difference(&coarse_frame, &empty);
    println!("Raster coverage: full={f} reduced={r} abstract={c}");
    assert!(
        c > 64 && r > c + 64 && f > r + 64,
        "GPU did not render distinct LOD geometry"
    );
    assert_eq!(
        difference(&restored, &full),
        0,
        "Full geometry did not restore"
    );
    assert_eq!(
        difference(&detached, &empty),
        0,
        "Strategic geometry remained visible"
    );
    println!("SIMULATION_MESH_LOD_GPU PASS");

    // A real RGBA cutout on the same camera-facing plane used by Simulation.
    // No disk assets or changes to the earlier mesh fixture.
    use graphon_render::simulation_billboard::billboard_model;
    let proxy_mesh = std::sync::Arc::make_mut(&mut snapshot.meshes)
        .push("billboard GPU probe".into(), mesh::plane());
    let mut rgba = vec![255u8; 8 * 8 * 4];
    for y in 0..8 {
        for x in 0..8 {
            let at = (y * 8 + x) * 4;
            rgba[at..at + 4].copy_from_slice(&[200, 80, 30, if x < 4 { 255 } else { 0 }]);
        }
    }
    let layer = std::sync::Arc::make_mut(&mut snapshot.textures).push(
        "billboard alpha GPU probe".into(),
        &rgba,
        8,
        8,
    );
    let mut proxy = original.clone();
    proxy.mesh = proxy_mesh;
    proxy.model = billboard_model(
        Vec3::ZERO,
        [2., 2.],
        snapshot.camera.position,
        snapshot.camera.inv_view.y_axis.truncate(),
    )
    .unwrap();
    proxy.prev_model = proxy.model;
    proxy.lod_override = Some(0);
    proxy.cast_shadows = false;
    proxy.material.texture = layer;
    proxy.material.alpha_cutoff = 0.;
    let mut render_proxy = |item: Option<graphon_render::snapshot::InstanceSnapshot>| {
        snapshot.instances.clear();
        snapshot.instances.extend(item);
        for _ in 0..3 {
            queue.submit([renderer.render(&device, &queue, &snapshot, &view, SIZE, false)]);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        }
        let stats = renderer.prep_breakdown().ray_scene;
        assert_eq!(
            stats.triangles,
            if snapshot.instances.is_empty() { 0 } else { 2 }
        );
        read_gbuffer(&renderer, &device, &queue)
    };
    let empty = render_proxy(None);
    let opaque = render_proxy(Some(proxy.clone()));
    proxy.material.alpha_cutoff = 0.5;
    let cutout = render_proxy(Some(proxy));
    let detached = render_proxy(None);
    let opaque_pixels = difference(&opaque, &empty);
    let cutout_pixels = difference(&cutout, &empty);
    println!("Billboard coverage: opaque={opaque_pixels} cutout={cutout_pixels}");
    assert!(
        opaque_pixels > 128
            && cutout_pixels > opaque_pixels / 3
            && cutout_pixels < opaque_pixels * 2 / 3,
        "GPU alpha cutoff did not mask half the quad"
    );
    assert_eq!(difference(&detached, &empty), 0);
    println!("SIMULATION_BILLBOARD_GPU PASS");
}
