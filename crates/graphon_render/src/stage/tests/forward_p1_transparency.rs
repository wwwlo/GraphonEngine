//! Differential transparency tests compare full images, not center swatches.
//! The readbacks also prove that compressed IDs switch width and stale HDR
//! mips are reconstructed before the next consumer after a material change.
use super::*;
use crate::{stage::tests::transparency_debug::gpu_read_mip, Renderer};
use wgpu::*;
const RED: &str = include_str!("../../../../../assets/shader_graphs/weighted_oit_alpha_red.gsg");
const GREEN: &str =
    include_str!("../../../../../assets/shader_graphs/weighted_oit_alpha_green.gsg");

fn hybrid_harness() -> Harness {
    let inst = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let ad = pollster::block_on(inst.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(ad.get_info().device_type, DeviceType::Cpu);
    assert!(ad.features().contains(Features::PRIMITIVE_INDEX));
    let (d, q) = pollster::block_on(ad.request_device(&DeviceDescriptor {
        required_features: Features::PRIMITIVE_INDEX,
        required_limits: graphon_gfx::desktop_limits(&ad),
        ..Default::default()
    }))
    .unwrap();
    let fmt = TextureFormat::Rgba8UnormSrgb;
    let r = Renderer::new(&d, fmt, (W as u32, H as u32), 1.);
    let target = d
        .create_texture(&TextureDescriptor {
            label: Some("P1 transparency target"),
            size: Extent3d {
                width: W as u32,
                height: H as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: fmt,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default());
    Harness { d, q, r, target }
}
fn glass_scene() -> RenderSnapshot {
    let mut s = scene();
    s.glass_enabled = true;
    s.instances[0].model = place(0., -7., Vec3::new(5.5, 4., 0.2));
    s.instances[0].prev_model = s.instances[0].model;
    s.instances[0].material.albedo = Vec3::new(0.08, 0.42, 0.18);
    s.instances[0].material.emissive_intensity = 1.;
    s.surface_graphs = vec![
        graph(911, RED),
        graph(912, &GREEN.replace("blend: alpha", "blend: additive")),
        graph(913, &RED.replace("blend: alpha", "blend: replace")),
        graph(914, &GREEN.replace("blend: alpha", "blend: replace")),
    ];
    s
}
fn panes(s: &mut RenderSnapshot, materials: &[u64], extra: usize) {
    let base = s.instances[0].clone();
    let mut objects = vec![base.clone()];
    for (j, id) in materials.iter().enumerate() {
        let mut x = base.clone();
        x.transparent = true;
        x.material.shader = *id;
        x.material.emissive_intensity = 0.;
        x.object_id = 20 + j as u64;
        x.model = Mat4::from_scale_rotation_translation(
            Vec3::new(2., 2., 0.035),
            Quat::from_rotation_y(if j % 2 == 0 { 0.55 } else { -0.55 }),
            Vec3::new(0., 0., -3. - 0.02 * j as f32),
        );
        x.prev_model = x.model;
        objects.push(x);
    }
    for j in 0..extra {
        let mut x = objects[1].clone();
        x.object_id = 100 + j as u64;
        // Tiny in-frustum cubes acquire real stable ranges without
        // overlapping the center crossing planes or one another.
        x.model = Mat4::from_scale_rotation_translation(
            Vec3::splat(0.025),
            Quat::IDENTITY,
            Vec3::new(
                -2.2 + (j % 5) as f32 * 0.15,
                0.6 + (j / 5) as f32 * 0.15,
                -4.,
            ),
        );
        x.prev_model = x.model;
        objects.push(x);
    }
    s.instances = objects.into();
    s.scene_version += 1;
    s.scene_serial += 1;
}
fn frame(h: &mut Harness, s: &RenderSnapshot) -> (Vec<String>, [Vec<u8>; 3]) {
    let cmd = h.record(s);
    h.q.submit(cmd);
    let at = ["fogged", "depth transparent", "velocity"].map(|name| {
        let (t, f, sz) = h.r.readback_source(name).unwrap();
        gpu_read(&h.d, &h.q, &t, f, sz)
    });
    let report = h.r.take_frame_report().unwrap();
    (
        report
            .stages
            .into_iter()
            .flat_map(|stage| stage.sub_passes)
            .collect(),
        at,
    )
}
fn identical(a: &[Vec<u8>], b: &[Vec<u8>], label: &str) {
    assert_eq!(a.len(), b.len());
    for (i, (x, y)) in a.iter().zip(b).enumerate() {
        assert_eq!(x.len(), y.len());
        assert_eq!(
            x.iter().zip(y).filter(|(p, q)| p != q).count(),
            0,
            "{label} attachment {i}"
        );
    }
}
#[test]
#[ignore = "requires hardware Vulkan"]
fn forward_p1_oit_mip_hot_switch_gpu() {
    let mut a = harness();
    // One device/queue, two independent renderers: no multi-device driver
    // teardown after exercising two concurrent sets of mip readbacks.
    let mut b = Harness {
        d: a.d.clone(),
        q: a.q.clone(),
        r: Renderer::new(
            &a.d,
            TextureFormat::Rgba8UnormSrgb,
            (W as u32, H as u32),
            1.,
        ),
        target: a.target.clone(),
    };
    a.r.resources.oit_hdr_mips.enabled = false;
    b.r.resources.oit_hdr_mips.enabled = true;
    let mut s = glass_scene();
    let sequence = [
        TransparencyMode::Auto,
        TransparencyMode::Auto,
        TransparencyMode::Sorted,
        TransparencyMode::Auto,
        TransparencyMode::Sorted,
    ];
    let mut last_pixel = None;
    for (i, mode) in sequence.into_iter().enumerate() {
        s.transparency_mode = mode;
        let pure = mode == TransparencyMode::Auto;
        // A purely uniform sky would hide stale mips. Change the coloured receiver.
        s.instances[0].material.albedo = if i % 2 == 0 {
            Vec3::new(0.7, 0.25, 0.08)
        } else {
            Vec3::new(0.02, 0.13, 0.80)
        };
        panes(&mut s, if pure { &[911, 912] } else { &[913, 914] }, 0);
        let (old, ra) = frame(&mut a, &s);
        let (new, rb) = frame(&mut b, &s);
        identical(&ra, &rb, "OIT/Sorted switch");
        assert_eq!(b.r.resources.frame_transparency_oit, pure);
        for name in ["scene color mips", "gi applied mips"] {
            assert!(
                old.iter().any(|v| v == name),
                "reference skipped {name}: {old:?}"
            );
            assert_eq!(new.iter().any(|v| v == name), !pure, "{i}: {new:?}");
        }
        let base = center(&read_target(&a, "scene color"));
        if pure && i == 1 {
            assert!(distance(last_pixel.unwrap(), base) > 0.1);
        }
        last_pixel = Some(base);
        let mut count = 0;
        if !pure {
            for name in ["scene color", "gi applied"] {
                let (t, fmt, (w, h)) = a.r.readback_source(name).unwrap();
                let (tb, _, _) = b.r.readback_source(name).unwrap();
                assert!(t.mip_level_count() >= 4);
                for mip in 1..t.mip_level_count() {
                    let sz = ((w >> mip).max(1), (h >> mip).max(1));
                    let expected = gpu_read_mip(&a.d, &a.q, &t, fmt, sz, mip);
                    let actual = gpu_read_mip(&b.d, &b.q, &tb, fmt, sz, mip);
                    assert_eq!(
                        expected.iter().zip(&actual).filter(|(p, q)| p != q).count(),
                        0,
                        "stale {name} mip {mip}"
                    );
                    count += 1;
                }
            }
        }
        println!("Forward P1 {mode:?} frame {i}: HDR/depth/velocity byte exact, {} mip producers avoided, {count} higher levels compared",2*usize::from(pure));
    }
    a.d.poll(PollType::wait_indefinitely()).unwrap();
    // Explicitly destroy the render target views and all frame resources
    // while the shared device is still valid, then drain deferred destruction.
    drop(b.r);
    drop(a.r);
    drop(b.target);
    drop(a.target);
    a.d.poll(PollType::wait_indefinitely()).unwrap();
    println!("Forward P1 OIT: both resource sets released and GPU idle");
}
#[test]
#[ignore = "requires hardware Vulkan and primitive_index"]
fn forward_p1_packed_k8_image_abi_gpu() {
    let mut a = hybrid_harness();
    let mut b = Harness {
        d: a.d.clone(),
        q: a.q.clone(),
        r: Renderer::new(
            &a.d,
            TextureFormat::Rgba8UnormSrgb,
            (W as u32, H as u32),
            1.,
        ),
        target: a.target.clone(),
    };
    a.r.set_hybrid_refraction_compact_ids(false);
    b.r.set_hybrid_refraction_compact_ids(true);
    let mut s = glass_scene();
    s.transparency_mode = TransparencyMode::Hybrid;
    let sequence = [(2, 0, 8), (2, 25, 16), (5, 0, 16), (2, 0, 16)];
    for (n, extra, bits) in sequence {
        let mats = (0..n)
            .map(|i| if i % 2 == 0 { 913 } else { 914 })
            .collect::<Vec<_>>();
        panes(&mut s, &mats, extra);
        let (_, ra) = frame(&mut a, &s);
        let (_, rb) = frame(&mut b, &s);
        identical(&ra, &rb, "packed K8");
        let u = a.r.resources.hybrid.buffer.as_ref().unwrap();
        let k = b.r.resources.hybrid.buffer.as_ref().unwrap();
        assert!(a.r.resources.hybrid.active && b.r.resources.hybrid.active);
        assert_eq!((u.layers, u.ids.bits()), (8, 32));
        assert_eq!((k.layers, k.ids.bits()), (8, bits));
        assert!(k.resident_bytes < u.resident_bytes);
        let stats = k.last_stats().unwrap();
        let draws = &b.r.resources.hybrid.draws;
        println!(
            "K8 fixture: draws={}, indices={}",
            draws.len(),
            draws.iter().map(|d| d.index_count).sum::<u32>()
        );
        assert!(draws.len() >= n + extra, "visible promotion ranges culled");
        assert_eq!(
            stats.overflow,
            n == 5,
            "expected crossing/overflow witness {stats:?}"
        );
        assert!(stats.max_count >= 4);
        println!("Forward P1 K8 {bits} vs 32 bits: HDR/depth/velocity byte-exact, {}/{} payload bytes, {stats:?}",k.resident_bytes,u.resident_bytes);
    }
    a.d.poll(PollType::wait_indefinitely()).unwrap();
    drop(b.r);
    drop(a.r);
    drop(b.target);
    drop(a.target);
    a.d.poll(PollType::wait_indefinitely()).unwrap();
    println!("Forward P1 K8: both resource sets released and GPU idle");
}
