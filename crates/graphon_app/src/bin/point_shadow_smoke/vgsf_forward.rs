//! GPU A/B: graph emission vs real current-frame directional VGSF inputs.
use super::*;
use graphon_render::shader_graph::{SgEdge, SgNode, SgNodeKind as K};
use graphon_render::snapshot::RenderSnapshot;

fn half(pixel: &[u8], lane: usize) -> f32 {
    let bits = u16::from_le_bytes([pixel[lane * 2], pixel[lane * 2 + 1]]);
    let sign = if bits & 0x8000 == 0 { 1.0 } else { -1.0 };
    let exponent = i32::from((bits >> 10) & 31);
    let fraction = f32::from(bits & 1023) / 1024.0;
    sign * if exponent == 0 {
        fraction * 2.0f32.powi(-14)
    } else {
        assert!(exponent < 31, "non-finite HDR readback");
        (1.0 + fraction) * 2.0f32.powi(exponent - 15)
    }
}

fn graph(kinds: [K; 3], uid: u64) -> SgFrameGraph {
    let mut g = ShaderGraph::new_surface("VGSF Forward A/B");
    g.nodes = vec![
        SgNode::new(1, [0.0; 2], K::SurfaceOutput),
        SgNode::new(2, [0.0; 2], K::CombineVec3),
    ];
    for (lane, kind) in kinds.into_iter().enumerate() {
        let id = lane as u64 + 3;
        g.nodes.push(SgNode::new(id, [0.0; 2], kind));
        g.edges.push(SgEdge {
            from_node: id,
            from_port: 0,
            to_node: 2,
            to_port: lane as _,
        });
    }
    g.edges.push(SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 1,
        to_port: 3,
    });
    SgFrameGraph {
        uid,
        graph: g,
        params_key: uid,
        params_page: [0.0; SG_PARAMS_PAGE_FLOATS],
        params_storage_rows: None,
        statics: Default::default(),
        identity_hash: uid,
        code: None,
    }
}

fn render(
    snapshot: &mut RenderSnapshot,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::TextureView,
    graph: SgFrameGraph,
) -> (Renderer, Vec<u8>) {
    let uid = graph.uid;
    let statics_key = ShaderGraph::static_hash_of(&graph.statics);
    let mut receiver = 0;
    for instance in &mut snapshot.instances {
        if instance.object_id == 1 {
            instance.material.forward = true;
            instance.material.shader = uid;
            instance.material.sg_params_key = graph.params_key;
            instance.material.sg_statics_key = statics_key;
            receiver += 1;
        }
    }
    assert!(receiver > 0, "floor receiver missing");
    snapshot.has_forward = true;
    snapshot.surface_graphs = vec![graph];
    let mut renderer = Renderer::new(
        device,
        wgpu::TextureFormat::Bgra8UnormSrgb,
        (WIDTH, HEIGHT),
        1.0,
    );
    for frame in 0..8 {
        snapshot.reset_history = frame == 0;
        snapshot.time_s = frame as f32 / 60.0;
        queue.submit([renderer.render(device, queue, snapshot, target, (WIDTH, HEIGHT), false)]);
    }
    assert_eq!(
        renderer.readback_source("gi applied").unwrap().1,
        wgpu::TextureFormat::Rgba16Float
    );
    let image = read_contact_mask(device, queue, &renderer, "gi applied", 8);
    (renderer, image)
}

pub(super) fn run(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::TextureView,
) {
    world.sun.intensity = 3.0;
    world.shadows_enabled = true;
    world.shadows.blur_enabled = false;
    world.shadows.contact.enabled = false;
    world.shadows.denoiser.enabled = true;
    world.shadows.denoiser.local_shadows = false;
    world.taa_enabled = false;
    world.debug_view = graphon_render::DebugView::Final;
    let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    snapshot.render_scale = 1.0;
    snapshot.particles_enabled = false;
    for instance in &mut snapshot.instances {
        instance.prev_model = instance.model;
    }
    let zero = || K::ConstantScalar { value: 0.0 };
    let (baseline_renderer, baseline) = render(
        &mut snapshot,
        device,
        queue,
        target,
        graph([zero(), zero(), zero()], 77001),
    );
    let baseline_mask = read_contact_mask(device, queue, &baseline_renderer, "material mask", 4);
    drop(baseline_renderer);
    for (case, names, kinds) in [
        (
            0,
            ["raw", "variance", "confidence"],
            [
                K::RawShadowAtten,
                K::ShadowVariance,
                K::ShadowHistoryConfidence,
            ],
        ),
        (
            1,
            ["penumbra", "hit_distance", "raw"],
            [K::ShadowPenumbra, K::ShadowHitDistance, K::RawShadowAtten],
        ),
    ] {
        let (renderer, image) = render(
            &mut snapshot,
            device,
            queue,
            target,
            graph(kinds, 77002 + case),
        );
        let mask = read_contact_mask(device, queue, &renderer, "material mask", 4);
        let raw = read_contact_mask(device, queue, &renderer, "shadow vis", 1);
        let moments = read_contact_mask(device, queue, &renderer, "shadow_moments", 16);
        let guide = read_contact_mask(device, queue, &renderer, "shadow_guide", 16);
        let penumbra = read_contact_mask(device, queue, &renderer, "shadow_penumbra", 4);
        let mut signal = [0usize; 3];
        let mut matched = [0usize; 3];
        let mut valid = 0;
        for i in 0..raw.len() {
            let at = i * 4;
            if mask[at + 3] & 128 == 0 || baseline_mask[at + 3] & 128 == 0 {
                continue;
            }
            let m = &moments[i * 16..i * 16 + 16];
            if f32::from_le_bytes(m[12..16].try_into().unwrap()) < 1.0 {
                continue;
            }
            valid += 1;
            let raw = f32::from(raw[i]) / 255.0;
            let expected = if case == 0 {
                [
                    raw,
                    f32::from_le_bytes(m[8..12].try_into().unwrap()),
                    f32::from(u16::from_le_bytes([guide[i * 16 + 14], guide[i * 16 + 15]]))
                        / 65535.0,
                ]
            } else {
                let p = &penumbra[i * 4..i * 4 + 4];
                [half(p, 1), half(p, 0), raw]
            };
            for lane in 0..3 {
                let v = expected[lane];
                // Count only non-neutral values so even a mostly lit scene
                // cannot pass with the fallback implementation.
                let informative = match names[lane] {
                    "raw" => (v - 1.0).abs() > 0.005,
                    "hit_distance" => v > 0.005,
                    _ => v.abs() > 0.005,
                };
                if !informative {
                    continue;
                }
                signal[lane] += 1;
                let measured =
                    half(&image[i * 8..i * 8 + 8], lane) - half(&baseline[i * 8..i * 8 + 8], lane);
                if (measured - v).abs() <= 0.003 + 0.01 * v.abs() {
                    matched[lane] += 1;
                }
            }
        }
        assert!(valid > 1000, "no Forward receiver pixels");
        for lane in 0..3 {
            println!(
                "VGSF FORWARD {}: matched={}/{} receiver_pixels={valid}",
                names[lane], matched[lane], signal[lane]
            );
            assert!(
                signal[lane] > 10 && matched[lane] * 100 >= signal[lane] * 95,
                "Forward {} does not match the actual VGSF input",
                names[lane]
            );
        }
    }
    println!("VGSF FORWARD OK: all five diagnostic nodes");
}
