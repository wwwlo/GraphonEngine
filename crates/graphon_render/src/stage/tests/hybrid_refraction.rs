use super::*;

/// A center-order list must be wrong on one half of these intersecting slabs.
/// The oracle renders each original material alone; it shares no K-buffer logic.
#[test]
#[ignore = "requires a hardware Vulkan adapter"]
fn crossing_slabs_choose_nearest_surface_on_both_sides() {
    let i = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let a = pollster::block_on(i.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(a.get_info().device_type, DeviceType::Cpu);
    let sz = (128, 80);
    let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
        required_features: a.features() & Features::PRIMITIVE_INDEX,
        required_limits: graphon_gfx::desktop_limits(&a),
        ..Default::default()
    }))
    .unwrap();
    let mut r = Renderer::new(&d, TextureFormat::Rgba8UnormSrgb, sz, 1.);
    // K4 fits this budget at 128x80; K8 does not. Exercise both production capacities.
    r.set_hybrid_refraction_budget(512 * 1024);
    let mut s = snap_with(
        std::sync::Arc::new(MeshLibrary::procedural()),
        MeshId::CUBE,
        Mat4::from_translation(Vec3::new(0., 0., -12.)),
    );
    let proj = glam::camera::rh::proj::directx::perspective(65f32.to_radians(), 1.6, 0.1, 100.);
    s.camera.proj = proj;
    s.camera.view_proj = proj;
    s.camera.inv_view_proj = proj.inverse();
    s.taa_enabled = false;
    s.ssao.enabled = false;
    s.ssr_enabled = false;
    s.shadows_enabled = false;
    s.gi_enabled = false;
    s.indirect_enabled = false;
    s.glass_enabled = true;
    s.post.auto_exposure = 0.;
    let red = include_str!("../../../../../assets/shader_graphs/weighted_oit_alpha_red.gsg");
    let green = include_str!("../../../../../assets/shader_graphs/weighted_oit_alpha_green.gsg");
    s.surface_graphs = vec![
        graph(91, &red.replace("blend: alpha", "blend: replace")),
        graph(92, &green.replace("blend: alpha", "blend: replace")),
    ];
    let opaque = s.instances[0].clone();
    let slab = |id, sg, angle| {
        let mut x = opaque.clone();
        x.object_id = id;
        x.transparent = true;
        x.material.shader = sg;
        x.model = Mat4::from_scale_rotation_translation(
            Vec3::new(4., 3., 0.04),
            glam::Quat::from_rotation_y(angle),
            Vec3::new(0., 0., -3.),
        );
        x.prev_model = x.model;
        x
    };
    let red = slab(87, 91, 0.58);
    let green = slab(93, 92, -0.58);
    let render = |r: &mut Renderer, s: &mut RenderSnapshot| {
        picture(&d, &q, r, s, V::Final, sz);
        let (t, f, ss) = r.readback_source("fogged").unwrap();
        let data = gpu_read(&d, &q, &t, f, ss);
        [sz.0 / 2 - 9, sz.0 / 2 + 9].map(|x| {
            let p = ((sz.1 / 2 * sz.0 + x) * 8) as usize;
            <[u8; 6]>::try_from(&data[p..p + 6]).unwrap()
        })
    };
    s.instances = vec![opaque.clone(), red.clone()].into();
    let only_red = render(&mut r, &mut s);
    s.instances = vec![opaque.clone(), green.clone()].into();
    let only_green = render(&mut r, &mut s);
    assert_ne!(only_red, only_green, "oracle shaders must differ");
    s.instances = vec![opaque.clone(), red.clone(), green.clone()].into();
    let crossing = render(&mut r, &mut s);
    println!(
        "{} red={only_red:?} green={only_green:?} crossing={crossing:?}",
        a.get_info().name
    );
    assert_eq!(
        crossing,
        [only_red[0], only_green[1]],
        "center-sort draws one window in front on both sides"
    );
    s.instances = vec![opaque.clone(), green.clone(), red.clone()].into();
    assert_eq!(
        render(&mut r, &mut s),
        crossing,
        "submission order changed depth selection"
    );
    assert!(
        r.resources.hybrid.active,
        "{}",
        r.transparency_status(s.transparency_mode)
    );

    use crate::snapshot::TransparencyMode as M;
    let attachment = |r: &Renderer, key| {
        let (t, f, ss) = r.readback_source(key).unwrap();
        gpu_read(&d, &q, &t, f, ss)
    };
    let attachments =
        |r: &Renderer| ["fogged", "velocity", "depth transparent"].map(|key| attachment(r, key));
    let full = |r: &mut Renderer, s: &mut RenderSnapshot| {
        picture(&d, &q, r, s, V::Final, sz);
        attachments(r)
    };
    let path = |r: &mut Renderer, s: &mut RenderSnapshot| {
        center(&picture(&d, &q, r, s, V::TransparencyPath, sz), sz)
    };

    assert_eq!(r.resources.hybrid.buffer.as_ref().unwrap().layers, 4);
    assert!(
        r.transparency_status(s.transparency_mode)
            .contains("K8 unavailable")
    );
    // K+1 at one location must choose the original full-frame path *now*,
    // including motion and transparent-depth products, not a truncated approximation.
    let mut extra = slab(112, 91, 0.0);
    extra.prev_model = Mat4::from_translation(Vec3::new(-0.2, 0., 0.)) * extra.model;
    s.instances = vec![opaque.clone(), red.clone(), green.clone(), extra].into();
    s.transparency_mode = M::Sorted;
    full(&mut r, &mut s);
    let sorted = full(&mut r, &mut s);
    s.transparency_mode = M::Hybrid;
    let overflow = full(&mut r, &mut s);
    assert!(
        r.resources.hybrid.direct_geometry,
        "exercise gated full original Sorted on this frame"
    );
    for (a, b) in overflow.iter().zip(&sorted) {
        assert_eq!(a, b, "same-frame Sorted fallback changed an attachment");
    }
    let info = r
        .resources
        .hybrid
        .buffer
        .as_ref()
        .unwrap()
        .last_stats()
        .unwrap();
    assert!(
        info.overflow && info.max_count > 4 && info.overflow_pixels > 0,
        "{info:?}"
    );
    let overflow_color = path(&mut r, &mut s);
    assert!(
        overflow_color[0] > overflow_color[2],
        "expected red overflow, got {overflow_color:?}"
    );
    println!(
        "overflow {info:?} debug={overflow_color:?}, {} HDR/velocity/depth bytes matched",
        sorted.iter().map(Vec::len).sum::<usize>()
    );

    s.instances = vec![opaque.clone(), red.clone(), green.clone()].into();
    assert_eq!(
        render(&mut r, &mut s),
        crossing,
        "stale overflow suppressed restored Hybrid"
    );
    let hybrid_color = path(&mut r, &mut s);
    assert!(
        hybrid_color[2] > hybrid_color[0] && hybrid_color[0] > hybrid_color[1],
        "expected violet Hybrid, got {hybrid_color:?}"
    );

    // Layer index/depth and draw arguments must survive GPU early/late culling.
    s.occlusion.enabled = true;
    s.occlusion.min_instances = 0;
    s.occlusion.two_phase = true;
    assert_eq!(
        render(&mut r, &mut s),
        crossing,
        "two-phase culling changed crossing"
    );
    assert!(
        r.resources.frame_two_phase,
        "did not exercise GPU-generated indirect camera arguments"
    );
    assert!(
        !r.resources.hybrid.direct_geometry,
        "GPU-compacted visibility must stay true indirect"
    );
    s.occlusion.two_phase = false;
    s.occlusion.enabled = false;

    s.transparency_mode = M::Sorted;
    let reference = full(&mut r, &mut s);
    r.set_hybrid_refraction_budget(16);
    s.transparency_mode = M::Hybrid;
    let capped = full(&mut r, &mut s);
    assert_eq!(
        capped, reference,
        "budget fallback differed from explicit Sorted"
    );
    assert!(!r.resources.hybrid.active && r.resources.hybrid.buffer.is_none());
    assert!(
        r.resources
            .hybrid
            .reason
            .as_deref()
            .unwrap()
            .contains("budget")
    );
    r.set_hybrid_refraction_budget(crate::resources::hybrid_kbuffer::DEFAULT_BUDGET);

    let mut core = vec![opaque.clone()];
    for j in 0..5 {
        let mut x = slab(200 + j, if j % 2 == 0 { 91 } else { 92 }, 0.);
        x.model = Mat4::from_translation(Vec3::new(0., 0., (j as f32) * 0.1)) * x.model;
        x.prev_model = x.model;
        core.push(x);
    }
    s.instances = core.into();
    s.transparency_mode = M::Sorted;
    let reference8 = full(&mut r, &mut s);
    s.transparency_mode = M::Hybrid;
    let fallback8 = full(&mut r, &mut s);
    assert_eq!(r.resources.hybrid.buffer.as_ref().unwrap().layers, 8);
    let status8 = r
        .resources
        .hybrid
        .buffer
        .as_ref()
        .unwrap()
        .last_stats()
        .unwrap();
    assert!(status8.overflow && status8.max_count > 8, "{status8:?}");
    assert_eq!(
        fallback8, reference8,
        "more than eight layers must fallback immediately"
    );
    println!("K8 overflow verified: {status8:?}");
    // Mixed sorted-order reference: non-intersecting two one-sided thin surfaces.
    let text = include_str!("../../../../../assets/shader_graphs/weighted_oit_alpha_red.gsg");
    let green_text =
        include_str!("../../../../../assets/shader_graphs/weighted_oit_alpha_green.gsg");
    s.surface_graphs
        .push(graph(94, &format!("{}\n  cull: back\n", text)));
    s.surface_graphs.push(graph(
        95,
        &format!(
            "{}\n  cull: back\n",
            green_text.replace("blend: alpha", "blend: additive")
        ),
    ));
    s.surface_graphs.push(graph(
        96,
        &format!(
            "{}\n  cull: back\n",
            text.replace("blend: alpha", "blend: replace")
        ),
    ));
    let shift = |id, shader, z| {
        let mut x = slab(id, shader, 0.);
        x.model = Mat4::from_translation(Vec3::new(0., 0., z)) * x.model;
        x.prev_model = x.model;
        x
    };
    let mixture = vec![
        opaque.clone(),
        shift(8, 94, -1.),
        shift(7, 95, 0.5),
        shift(6, 96, 0.),
    ];
    s.instances = mixture.into();
    s.transparency_mode = M::Sorted;
    let mixed_sorted = full(&mut r, &mut s);
    let sorted_delta = picture(&d, &q, &mut r, &mut s, V::RefractionChange, sz);
    s.transparency_mode = M::Hybrid;
    let mixed_gpu = full(&mut r, &mut s);
    assert_eq!(
        mixed_gpu, mixed_sorted,
        "mixed alpha/additive/replace differs on depth-separable surfaces"
    );
    assert_eq!(
        picture(&d, &q, &mut r, &mut s, V::RefractionChange, sz),
        sorted_delta,
        "non-refractive blend contaminated delta"
    );
    let center_hdr = hdr_at(&d, &q, &r, "fogged");
    println!("mixed center HDR={center_hdr:?}");

    let mut blocker = opaque.clone();
    blocker.model = Mat4::from_scale_rotation_translation(
        Vec3::new(3., 3., 0.1),
        glam::Quat::IDENTITY,
        Vec3::new(0., 0., -1.),
    );
    blocker.prev_model = blocker.model;
    s.instances = vec![blocker.clone(), red.clone(), green.clone()].into();
    let hidden = full(&mut r, &mut s);
    let info = r
        .resources
        .hybrid
        .buffer
        .as_ref()
        .unwrap()
        .last_stats()
        .unwrap();
    assert!(
        !info.overflow && info.max_count == 0,
        "opaque test counted hidden fragments {info:?}"
    );
    s.instances = vec![blocker].into();
    let empty = full(&mut r, &mut s);
    assert_eq!(
        hidden[0], empty[0],
        "opaque foreground changed from occluded refractors"
    );
    assert!(!r.resources.hybrid.active && r.resources.hybrid.buffer.is_none());

    // Stock physical glass must use the exact stock Fresnel/ray evaluation.
    // A one-sided planar sheet has the same previous HDR in both schedules.
    let mut stock = slab(400, 0, 0.);
    stock.mesh = MeshId::PLANE;
    stock.model = Mat4::from_scale_rotation_translation(
        Vec3::splat(1.3),
        glam::Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
        Vec3::new(0., 0., -3.),
    );
    stock.prev_model = Mat4::from_translation(Vec3::new(-0.15, 0., 0.)) * stock.model;
    stock.material.transmission = 1.;
    s.instances = vec![opaque.clone(), stock].into();
    s.transparency_mode = M::Sorted;
    let stock_sorted = full(&mut r, &mut s);
    s.transparency_mode = M::Hybrid;
    let stock_gpu = full(&mut r, &mut s);
    assert!(r.resources.hybrid.active, "default glass was not captured");
    assert!(
        r.resources.hybrid.direct_geometry,
        "stock rigid motion gate was not tested"
    );
    let info = r
        .resources
        .hybrid
        .buffer
        .as_ref()
        .unwrap()
        .last_stats()
        .unwrap();
    assert_eq!(
        info.max_count, 1,
        "reference must actually shade one stock sheet"
    );
    assert_eq!(
        stock_gpu, stock_sorted,
        "single-sheet stock glass or motion changed"
    );
    assert!(
        stock_gpu[1].iter().any(|&b| b != 0),
        "moving sheet produced no velocity"
    );

    s.instances = vec![opaque, red, green].into();
    for (gi, dim) in [
        (true, (112, 64)),
        (false, sz),
        (true, (96, 64)),
        (false, sz),
    ] {
        s.gi_enabled = gi;
        s.ssrtgi.resolution_divisor = if gi { 8 } else { 4 };
        let pixels = picture(&d, &q, &mut r, &mut s, V::TransparencyPath, dim);
        assert!(r.resources.hybrid.active);
        assert_eq!(r.resources.hybrid.buffer.as_ref().unwrap().size, dim);
        let c = center(&pixels, dim);
        assert!(c[2] > c[0] && c[0] > c[1], "hot path {gi} {dim:?}: {c:?}");
    }
    s.glass_enabled = false;
    full(&mut r, &mut s);
    assert!(!r.resources.hybrid.active && r.resources.rt.hybrid_snapshot.is_none());
}

/// The fast static vertex path must never bind a second vertex stream speculatively.
/// Both modes receive their own previous-frame deformable history from identical rest/moved poses.
#[test]
#[ignore = "requires a hardware Vulkan adapter"]
fn deformed_transparent_sheet_keeps_sorted_color_depth_and_motion() {
    use crate::{deformable_gpu::GpuDeformableStream, snapshot::TransparencyMode};
    use wgpu::util::DeviceExt;
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let (d, q) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_features: Features::PRIMITIVE_INDEX,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let sz = (96, 64);
    let meshes = std::sync::Arc::new(MeshLibrary::procedural());
    let v = &meshes.asset(MeshId::PLANE).cpu.vertices;
    let rest = v.iter().map(|p| [p[0], p[1], p[2], 1.]).collect::<Vec<_>>();
    let moved = rest
        .iter()
        .map(|p| [p[0] + 0.12 + 0.07 * p[2], p[1], p[2], 1.])
        .collect::<Vec<_>>();
    let normals = v.iter().map(|p| [p[3], p[4], p[5], 0.]).collect::<Vec<_>>();
    let tangents = v
        .iter()
        .map(|p| [p[8], p[9], p[10], p[11]])
        .collect::<Vec<_>>();
    let bytes = |xs: &[[f32; 4]]| {
        xs.iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>()
    };
    let buf = |label, data: &[[f32; 4]]| {
        d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: &bytes(data),
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        })
    };
    let run = |mode| {
        let mut r = Renderer::new(&d, TextureFormat::Rgba8UnormSrgb, sz, 1.);
        let mut s = snap_with(
            meshes.clone(),
            MeshId::CUBE,
            Mat4::from_scale_rotation_translation(
                Vec3::new(20., 18., 0.1),
                glam::Quat::IDENTITY,
                Vec3::new(0., 0., -8.),
            ),
        );
        let proj = glam::camera::rh::proj::directx::perspective(65f32.to_radians(), 1.5, 0.1, 100.);
        s.camera.proj = proj;
        s.camera.view_proj = proj;
        s.camera.inv_view_proj = proj.inverse();
        s.taa_enabled = false;
        s.ssao.enabled = false;
        s.ssr_enabled = false;
        s.shadows_enabled = false;
        s.gi_enabled = false;
        s.indirect_enabled = false;
        s.glass_enabled = true;
        s.post.auto_exposure = 0.;
        s.transparency_mode = mode;
        let opaque = s.instances[0].clone();
        let mut sheet = opaque.clone();
        sheet.object_id = 19021;
        sheet.mesh = MeshId::PLANE;
        sheet.transparent = true;
        sheet.material.transmission = 1.;
        sheet.model = Mat4::from_scale_rotation_translation(
            Vec3::splat(1.3),
            glam::Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
            Vec3::new(0., 0., -3.),
        );
        sheet.prev_model = sheet.model;
        let mut stream = GpuDeformableStream {
            object_id: sheet.object_id,
            mesh: sheet.mesh,
            current: buf("deform capture positions", &rest),
            previous: buf("deform capture previous", &rest),
            normals: buf("deform capture normals", &normals),
            tangents: buf("deform capture tangents", &tangents),
            vertices: rest.len() as u32,
            topology: None,
            topology_generation: 1,
            reset_history: false,
        };
        r.publish_gpu_deformable(stream.clone()).unwrap();
        s.instances = vec![opaque, sheet].into();
        picture(&d, &q, &mut r, &mut s, V::Final, sz);
        q.write_buffer(&stream.current, 0, &bytes(&moved));
        let capture = |r: &mut Renderer, s: &mut RenderSnapshot| {
            picture(&d, &q, r, s, V::Final, sz);
            assert!(
                r.resources
                    .deformable_gpu
                    .previous_positions(MeshId::PLANE)
                    .is_some()
            );
            if mode == TransparencyMode::Hybrid {
                assert!(r.resources.hybrid.active);
                assert!(!r.resources.hybrid.direct_geometry);
            }
            ["fogged", "velocity", "depth transparent"].map(|key| {
                let (t, f, ss) = r.readback_source(key).unwrap();
                gpu_read(&d, &q, &t, f, ss)
            })
        };
        let moving = capture(&mut r, &mut s);
        assert!(
            moving[1].iter().any(|b| *b != 0),
            "deformation must produce nonzero transparent velocity"
        );
        stream.reset_history = true;
        r.publish_gpu_deformable(stream).unwrap();
        let reset = capture(&mut r, &mut s);
        (moving, reset)
    };
    let (sr, ss) = run(TransparencyMode::Sorted);
    let (hr, hs) = run(TransparencyMode::Hybrid);
    assert_eq!(sr, hr, "deformed frame");
    assert_eq!(ss, hs, "deformed history reset");
}
