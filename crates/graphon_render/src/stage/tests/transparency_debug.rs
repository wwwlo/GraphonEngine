//! Run on a real hardware adapter: cargo test -p graphon_render --lib transparency_gpu -- --ignored --nocapture
use super::pt_scene_tests::snap_with;
use crate::{
    mesh::{MeshId, MeshLibrary},
    shader_graph::{params_page, ShaderGraph},
    snapshot::{RenderSnapshot, SgFrameGraph},
    DebugView as V, Renderer,
};
use glam::{Mat4, Vec3};
use wgpu::*;

pub(super) fn gpu_read(
    device: &Device,
    queue: &Queue,
    texture: &Texture,
    format: TextureFormat,
    size: (u32, u32),
) -> Vec<u8> {
    gpu_read_mip(device, queue, texture, format, size, 0)
}
pub(super) fn gpu_read_mip(
    device: &Device,
    queue: &Queue,
    texture: &Texture,
    format: TextureFormat,
    size: (u32, u32),
    mip: u32,
) -> Vec<u8> {
    let bpp = format.block_copy_size(None).unwrap();
    let row = size.0 * bpp;
    let pitch = row.div_ceil(COPY_BYTES_PER_ROW_ALIGNMENT) * COPY_BYTES_PER_ROW_ALIGNMENT;
    let buf = device.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(pitch) * u64::from(size.1),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        TexelCopyTextureInfo {
            mip_level: mip,
            ..texture.as_image_copy()
        },
        TexelCopyBufferInfo {
            buffer: &buf,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: None,
            },
        },
        Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buf.slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let mapped = buf.slice(..).get_mapped_range().unwrap();
    mapped
        .chunks_exact(pitch as usize)
        .flat_map(|r| &r[..row as usize])
        .copied()
        .collect()
}
fn picture(
    d: &Device,
    q: &Queue,
    r: &mut Renderer,
    s: &mut RenderSnapshot,
    v: V,
    size: (u32, u32),
) -> Vec<u8> {
    s.debug_view = v;
    let out = d.create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8UnormSrgb,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    q.submit([r.render(d, q, s, &out.create_view(&Default::default()), size, true)]);
    let (t, f, sz) = r.readback_source("intermediate").unwrap();
    let intermediate = gpu_read(d, q, &t, f, sz);
    // Inspect the output too: enabled DLAA/SMAA/CAS must not recolour coverage.
    if s.render_scale == 1.0 && v.transparency_producers().is_some() {
        let presented = gpu_read(d, q, &out, out.format(), size);
        let max = intermediate
            .iter()
            .zip(presented.iter())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(max <= 1, "post-AA altered {} by {max}", v.as_str());
    }
    intermediate
}
fn half(b: &[u8]) -> f32 {
    let h = u16::from_le_bytes([b[0], b[1]]);
    let e = ((h >> 10) & 31) as i32;
    assert!(e != 31 && h & 0x8000 == 0);
    if e == 0 {
        (h & 1023) as f32 * 2f32.powi(-24)
    } else {
        (1.0 + (h & 1023) as f32 / 1024.) * 2f32.powi(e - 15)
    }
}
fn hdr_at(d: &Device, q: &Queue, r: &Renderer, label: &str) -> [f32; 3] {
    let (t, f, sz) = r.readback_source(label).unwrap();
    assert_eq!(f, TextureFormat::Rgba16Float);
    let bytes = gpu_read(d, q, &t, f, sz);
    let offset = ((sz.1 / 2 * sz.0 + sz.0 / 2) * 8) as usize;
    std::array::from_fn(|i| half(&bytes[offset + 2 * i..]))
}
fn display(x: f32) -> u8 {
    let m = x / (1.0 + x);
    ((if m <= 0.0031308 {
        12.92 * m
    } else {
        1.055 * m.powf(1.0 / 2.4) - 0.055
    }) * 255.)
        .round() as u8
}
fn center(image: &[u8], sz: (u32, u32)) -> [u8; 3] {
    let i = ((sz.1 / 2 * sz.0 + sz.0 / 2) * 4) as usize;
    image[i..i + 3].try_into().unwrap()
}
fn eq(actual: [u8; 3], expected: [u8; 3]) {
    assert!(
        actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2),
        "{actual:?} != {expected:?}"
    );
}
pub(super) fn graph(id: u64, text: &str) -> SgFrameGraph {
    let graph = ShaderGraph::from_gsg_str(text).unwrap();
    let (params_page, missing, _) = params_page(&graph, &mut |_| None, &Default::default());
    assert!(missing.is_empty());
    SgFrameGraph {
        uid: id,
        graph,
        params_key: 0,
        params_page,
        params_storage_rows: None,
        statics: Default::default(),
        identity_hash: id,
        code: None,
    }
}
#[test]
#[ignore = "requires a hardware Vulkan adapter"]
fn transparency_gpu_layered_sources_oit_switches_and_no_stale_pixels() {
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let a = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(a.get_info().device_type, DeviceType::Cpu);
    println!("adapter: {:?}", a.get_info().name);
    let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&a),
        ..Default::default()
    }))
    .unwrap();
    let sz = (96, 64);
    let format = TextureFormat::Rgba8UnormSrgb;
    let mut r = Renderer::new(&d, format, sz, 1.0);
    let place = |z, scale| {
        Mat4::from_scale_rotation_translation(
            Vec3::splat(scale),
            glam::Quat::IDENTITY,
            Vec3::new(0., 0., z),
        )
    };
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        place(-7., 3.),
    );
    let proj = glam::camera::rh::proj::directx::perspective(65f32.to_radians(), 1.5, 0.1, 100.);
    s.camera.proj = proj;
    s.camera.view_proj = proj;
    s.camera.inv_view_proj = proj.inverse();
    s.taa_enabled = false;
    s.shadow_taa_enabled = false;
    s.ssr_enabled = false;
    s.shadows_enabled = false;
    s.gi_enabled = false;
    s.indirect_enabled = false;
    s.ssao.enabled = false;
    s.cas_enabled = true;
    s.post.dlaa_strength = 1.;
    s.post.smaa_threshold = 0.1;
    s.post.auto_exposure = 0.;
    let mut opaque = s.instances[0].clone();
    opaque.object_id = 1;
    opaque.material.albedo = Vec3::new(0.06, 0.18, 0.27);
    opaque.material.emissive_intensity = 1.;
    let layer = |id, z, shader| {
        let mut o = opaque.clone();
        o.object_id = id;
        o.model = place(z, 1.0);
        o.prev_model = o.model;
        o.material.shader = shader;
        o.material.emissive_intensity = 0.;
        o.transparent = true;
        o
    };
    let red = include_str!("../../../../../assets/shader_graphs/weighted_oit_alpha_red.gsg");
    let green = include_str!("../../../../../assets/shader_graphs/weighted_oit_alpha_green.gsg");
    s.surface_graphs = vec![
        graph(91, &red.replace("blend: alpha", "blend: replace")),
        graph(92, &green.replace("blend: alpha", "blend: replace")),
        graph(93, red),
    ];
    let rear = layer(2, -4., 91);
    let front = layer(3, -2., 92);
    s.instances = vec![opaque.clone()].into();
    picture(&d, &q, &mut r, &mut s, V::Final, sz);
    assert!(r.resources.rt.transparency_debug.is_none());
    let base = hdr_at(&d, &q, &r, "fogged");
    s.instances = vec![opaque.clone(), rear.clone(), front.clone()].into();
    let baseline = picture(&d, &q, &mut r, &mut s, V::Final, sz);
    assert!(!r.resources.frame_transparency_oit);
    assert!(!r.resources.hybrid.active);
    assert!(
        r.resources
            .hybrid
            .reason
            .as_deref()
            .is_some_and(|s| s.contains("primitive IDs")),
        "feature-disabled device must keep using original Sorted"
    );
    assert!(r.resources.rt.transparency_debug.is_none());
    let captured = center(
        &picture(&d, &q, &mut r, &mut s, V::RefractionSource, sz),
        sz,
    );
    let middle = hdr_at(&d, &q, &r, "scene color");
    let after = hdr_at(&d, &q, &r, "fogged");
    println!("source={captured:?} base={base:?} before_last={middle:?} after={after:?}");
    eq(captured, base.map(display));
    assert_ne!(
        middle.map(display),
        captured,
        "the sorted mip was not actually overwritten"
    );
    assert_ne!(
        middle.map(display),
        after.map(display),
        "two distinct layers required"
    );
    let resolved = center(
        &picture(&d, &q, &mut r, &mut s, V::TransparentResolved, sz),
        sz,
    );
    eq(resolved, after.map(display));
    let delta = center(
        &picture(&d, &q, &mut r, &mut s, V::RefractionChange, sz),
        sz,
    );
    eq(
        delta,
        std::array::from_fn(|i| {
            display((middle[i] - base[i]).abs() + (after[i] - middle[i]).abs())
        }),
    );
    let cov = center(
        &picture(&d, &q, &mut r, &mut s, V::TransparentCoverage, sz),
        sz,
    );
    // Cube front and back faces survive the glass pass (Cull Off).
    let expected =
        ((1.0 - (1.0_f32 - 0.46).powi(2) * (1.0_f32 - 0.43).powi(2)) * 255.0).round() as u8;
    eq(cov, [expected; 3]);
    let sorted = center(
        &picture(&d, &q, &mut r, &mut s, V::TransparencyPath, sz),
        sz,
    );
    eq(sorted, [cov[0], (cov[0] as f32 * 0.45).round() as u8, 0]);
    let depth = center(
        &picture(&d, &q, &mut r, &mut s, V::TransparentDepthOrder, sz),
        sz,
    );
    eq(depth, [0, 255, 0]);
    s.glass_depth_enabled = false;
    eq(
        center(
            &picture(&d, &q, &mut r, &mut s, V::TransparentDepthOrder, sz),
            sz,
        ),
        [0; 3],
    );
    s.glass_depth_enabled = true;
    let again = picture(&d, &q, &mut r, &mut s, V::Final, sz);
    assert_eq!(baseline, again, "Final changed after diagnosis");
    assert!(r.resources.rt.transparency_debug.is_none());
    let alpha = layer(4, -2., 93);
    s.instances = vec![opaque.clone(), alpha].into();
    let oit = center(
        &picture(&d, &q, &mut r, &mut s, V::TransparencyPath, sz),
        sz,
    );
    assert!(r.resources.frame_transparency_oit);
    let alpha = center(
        &picture(&d, &q, &mut r, &mut s, V::TransparentCoverage, sz),
        sz,
    );
    eq(
        alpha,
        [((1.0 - (1.0_f32 - 0.46).powi(2)) * 255.0).round() as u8; 3],
    );
    eq(oit, [0, (alpha[0] as f32 * 0.8).round() as u8, alpha[0]]);
    eq(
        center(
            &picture(&d, &q, &mut r, &mut s, V::RefractionChange, sz),
            sz,
        ),
        [0; 3],
    );
    println!(
        "two layer: source={captured:?}, before last={:?}, resolved={resolved:?}, delta={delta:?}, coverage={cov:?}, sorted={sorted:?}; OIT coverage={alpha:?}, path={oit:?}",
        middle.map(display)
    );
    // Keep diagnostics continuously active during hot switches. OIT doesn't
    // rewrite SceneColor after capture, so its live mip is an independent oracle.
    s.instances = vec![opaque.clone(), layer(4, -2., 93)].into();
    for (gi, sh, div, sz1) in [
        (true, false, 8, sz),
        (false, false, 4, sz),
        (true, true, 4, (128, 64)),
        (true, false, 1, sz),
        (true, false, 8, sz),
    ] {
        s.gi_enabled = gi;
        s.directional_gi_enabled = sh;
        s.ssrtgi.resolution_divisor = div;
        let mut previous = None;
        for recolour in [Vec3::new(0.7, 0.05, 0.1), Vec3::new(0.1, 0.6, 0.1)] {
            s.instances[0].material.albedo = recolour;
            let source = center(
                &picture(&d, &q, &mut r, &mut s, V::RefractionSource, sz1),
                sz1,
            );
            assert!(r.resources.frame_transparency_oit);
            eq(source, hdr_at(&d, &q, &r, "scene color").map(display));
            if let Some(prev) = previous {
                assert_ne!(
                    source, prev,
                    "background stuck after GI switch gi={gi} sh={sh} div={div}"
                );
                println!(
                    "GI gi={gi} sh={sh} divisor={div} viewport={sz1:?}: {prev:?} -> {source:?}"
                );
            }
            previous = Some(source);
        }
    }
    // An absent or reordered upstream producer must never reuse the last capture.
    let index = r
        .stages
        .iter()
        .position(|stage| stage.name == "forward_scene_color_pyramid")
        .unwrap();
    let producer = r.stages.remove(index);
    let absent = picture(&d, &q, &mut r, &mut s, V::RefractionSource, sz);
    assert!(absent.chunks_exact(4).all(|c| c[..3] == [0, 0, 0]));
    r.stages.insert(index, producer);
    // Occluded nearest transparent depth remains useful; it is not the coverage mask.
    let mut hidden = s.instances[1].clone();
    hidden.model = place(-12., 2.);
    hidden.prev_model = hidden.model;
    s.instances = vec![opaque.clone(), hidden].into();
    eq(
        center(
            &picture(&d, &q, &mut r, &mut s, V::TransparentDepthOrder, sz),
            sz,
        ),
        [255, 0, 0],
    );
    s.render_scale = 0.5;
    let scaled = picture(&d, &q, &mut r, &mut s, V::TransparentDepthOrder, sz);
    eq(center(&scaled, (48, 32)), [255, 0, 0]);
    s.render_scale = 1.;
    s.glass_enabled = false;
    for v in [
        V::TransparentCoverage,
        V::TransparentDepthOrder,
        V::RefractionSource,
        V::TransparentResolved,
        V::RefractionChange,
        V::TransparencyPath,
    ] {
        let px = picture(&d, &q, &mut r, &mut s, v, sz);
        assert!(px.chunks_exact(4).all(|c| c[..3] == [0, 0, 0]));
        assert!(r.resources.rt.transparency_debug.is_none());
    }
    s.glass_enabled = true;
    s.instances = Vec::new().into();
    let empty = picture(&d, &q, &mut r, &mut s, V::RefractionChange, sz);
    assert!(empty.chunks_exact(4).all(|c| c[..3] == [0, 0, 0]));
}

#[path = "hybrid_refraction.rs"]
mod hybrid;
#[path = "hybrid_transport_gpu.rs"]
mod hybrid_transport;
#[path = "hybrid_triangle_order_gpu.rs"]
mod hybrid_triangle_order;

#[test]
#[ignore = "requires a hardware Vulkan adapter"]
fn transparency_gpu_sorted_zwrite_exact_motion_depth_and_opaque_isolation() {
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let a = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(a.get_info().device_type, DeviceType::Cpu);
    let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
        required_features: a.features() & Features::PRIMITIVE_INDEX,
        required_limits: graphon_gfx::desktop_limits(&a),
        ..Default::default()
    }))
    .unwrap();
    let sz = (96, 64);
    let mut r = Renderer::new(&d, TextureFormat::Rgba8UnormSrgb, sz, 1.0);
    let place = |z, scale| {
        Mat4::from_scale_rotation_translation(
            Vec3::splat(scale),
            glam::Quat::IDENTITY,
            Vec3::new(0., 0., z),
        )
    };
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        place(-7., 3.),
    );
    let proj = glam::camera::rh::proj::directx::perspective(65f32.to_radians(), 1.5, 0.1, 100.);
    s.camera.proj = proj;
    s.camera.view_proj = proj;
    s.camera.inv_view_proj = proj.inverse();
    s.taa_enabled = false;
    s.shadow_taa_enabled = false;
    s.ssr_enabled = false;
    s.shadows_enabled = false;
    s.gi_enabled = false;
    s.indirect_enabled = false;
    s.ssao.enabled = false;
    s.transparency_mode = crate::snapshot::TransparencyMode::Hybrid;
    let opaque = s.instances[0].clone();
    let layer = |id, z, shader| {
        let mut o = opaque.clone();
        o.object_id = id;
        o.model = place(z, 1.0);
        o.prev_model = place(z - 0.1, 1.0);
        o.material.shader = shader;
        o.transparent = true;
        o
    };
    let red = include_str!("../../../../../assets/shader_graphs/weighted_oit_alpha_red.gsg");
    let green = include_str!("../../../../../assets/shader_graphs/weighted_oit_alpha_green.gsg");
    let mut red = graph(191, red);
    red.graph.render_state.glass_zwrite = true;
    // Equal center depths use the sort-priority tie break: draw the larger,
    // closer geometric surface first.
    red.graph.render_state.sort_priority = -10;
    let mut green = graph(192, green);
    green.graph.render_state.glass_zwrite = true;
    green.graph.render_state.sort_priority = 10;
    s.surface_graphs = vec![red, green];
    let read_opaque = |r: &Renderer| {
        let (t, f, sz) = r.readback_source("depth").unwrap();
        gpu_read(&d, &q, &t, f, sz)
    };
    let mut rear_hidden = layer(4, -10., 192);
    rear_hidden.model = place(-10., 1.);
    s.instances = vec![opaque.clone()].into();
    picture(&d, &q, &mut r, &mut s, V::Final, sz);
    assert!(r.resources.rt.glass_forward_depth.is_none());
    let opaque_depth = read_opaque(&r);
    // Geometry completely behind the opaque cube must write neither replay target.
    s.instances = vec![opaque.clone(), rear_hidden.clone()].into();
    picture(&d, &q, &mut r, &mut s, V::Final, sz);
    let depths = r.resources.rt.glass_forward_depth.as_ref().unwrap();
    let color = gpu_read(&d, &q, &depths.color_tex, TextureFormat::Depth32Float, sz);
    let motion = gpu_read(&d, &q, &depths.motion_tex, TextureFormat::Depth32Float, sz);
    assert_eq!(color, opaque_depth, "opaque rejection failed");
    assert_eq!(motion, color, "motion rejection differs from color");
    assert_eq!(read_opaque(&r), opaque_depth, "opaque depth mutated");

    // Same center, same mesh: the larger red cube has the earlier surface.
    // The smaller green cube lies entirely behind it in screen space.
    let mut front = layer(2, -4., 191);
    front.model = place(-4., 4.);
    front.prev_model = place(-4.1, 4.);
    let rear = layer(3, -4., 192);
    s.instances = vec![opaque.clone(), front.clone()].into();
    picture(&d, &q, &mut r, &mut s, V::Final, sz);
    let depths = r.resources.rt.glass_forward_depth.as_ref().unwrap();
    let front_depth = gpu_read(&d, &q, &depths.color_tex, TextureFormat::Depth32Float, sz);
    assert_ne!(front_depth, opaque_depth);
    let front_hdr = hdr_at(&d, &q, &r, "fogged");
    s.instances = vec![opaque.clone(), front, rear, rear_hidden].into();
    picture(&d, &q, &mut r, &mut s, V::Final, sz);
    assert!(!r.resources.hybrid.active && !r.resources.frame_transparency_oit);
    let priorities: Vec<_> = r
        .resources
        .glass_graph_draws()
        .iter()
        .filter(|gd| gd.depth == 4.0)
        .map(|gd| r.resources.surface_variant(gd.variant).glass_sort_priority)
        .collect();
    assert_eq!(
        priorities,
        [-10, 10],
        "equal-center overlap must replay front first"
    );
    assert_eq!(
        hdr_at(&d, &q, &r, "fogged"),
        front_hdr,
        "depth-rejected rear changed composited color"
    );
    let depths = r.resources.rt.glass_forward_depth.as_ref().unwrap();
    let color = gpu_read(&d, &q, &depths.color_tex, TextureFormat::Depth32Float, sz);
    let motion = gpu_read(&d, &q, &depths.motion_tex, TextureFormat::Depth32Float, sz);
    assert_eq!(
        color, front_depth,
        "rear transparent geometry passed earlier ZWrite"
    );
    assert_eq!(
        motion, color,
        "motion must replay identical ZWrite and compare"
    );
    assert_eq!(read_opaque(&r), opaque_depth, "opaque depth mutated");
    s.instances = vec![opaque].into();
    picture(&d, &q, &mut r, &mut s, V::Final, sz);
    assert!(
        r.resources.rt.glass_forward_depth.is_none(),
        "unused depth copies remain allocated"
    );
}
