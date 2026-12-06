//! Stage 8: render actual shader graphs through the late replacement pass.
use super::{hybrid, read_bytes, read_half, LABELS, SIZE};
use glam::Vec3;
use graphon_app::world::World;
use graphon_render::shader_graph::{SgEdge, SgNode, SgNodeKind, ShaderGraph};
use graphon_render::{DebugView, Renderer};
use wgpu::{Device, Queue};

pub(super) fn scene(
    device: &Device,
    queue: &Queue,
    renderer: &mut Renderer,
    world: &mut World,
    draw: impl Fn(&mut Renderer, &graphon_render::snapshot::RenderSnapshot),
) {
    use SgNodeKind::*;
    let edge = |from_node, to_node, to_port| SgEdge {
        from_node,
        from_port: 0,
        to_node,
        to_port,
    };
    let samples = |renderer: &Renderer| {
        let (tex, _, _) = renderer.readback_source("gi applied").unwrap();
        let pixels = read_half(device, queue, &tex);
        let (mask, _, _) = renderer.readback_source("material mask").unwrap();
        let masks = read_bytes(device, queue, &mask, 4);
        let visible: Vec<_> = pixels
            .into_iter()
            .zip(masks.chunks_exact(4))
            .filter(|(_, m)| u32::from_ne_bytes((*m).try_into().unwrap()) != 0)
            .map(|(p, _)| p)
            .collect();
        assert!(visible.len() > 1000 && visible.iter().flatten().all(|v| v.is_finite()));
        visible
    };
    let cases = [
        ("Sample Directional GI", SampleDirectionalGi),
        ("GI Dominant Direction", GiDominantDirection),
        ("GI Directionality", GiDirectionality),
        ("GI Confidence", GiConfidence),
        ("Sample APV GI", SampleApvGi),
        ("legacy Sample Screen GI", SampleScreenGi),
    ];
    for (index, (name, kind)) in cases.into_iter().enumerate() {
        let is_apv = matches!(kind, SampleApvGi);
        let legacy = matches!(kind, SampleScreenGi);
        let is_direction = matches!(kind, GiDominantDirection);
        let mut graph = ShaderGraph::new_surface(name);
        graph.nodes = vec![
            SgNode::new(1, [360.0, 160.0], SurfaceOutput),
            SgNode::new(2, [40.0, 160.0], kind),
        ];
        graph.nodes[0]
            .defaults
            .insert("custom_lighting".into(), "2.0".into());
        if is_direction {
            // Dot(v,v) verifies unit direction without clipping signed xyz.
            graph.nodes.push(SgNode::new(3, [200.0, 160.0], Dot));
            graph.edges = vec![edge(2, 3, 0), edge(2, 3, 1), edge(3, 1, 3)];
        } else {
            graph.edges = vec![edge(2, 1, 3)];
        }
        let uid = 0xD1A0_0000_0000_0100 + index as u64;
        world.shader_graphs.insert(uid, graph);
        for object in &mut world.instances {
            object.instance.material_asset = 0;
            object.instance.material.shader = uid;
            for surface in object.instance.surface_mats.values_mut() {
                surface.material_asset = 0;
                surface.material.shader = uid;
            }
        }
        let mut snap = world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0);
        snap.debug_view = DebugView::Final;
        snap.gi_accum_enabled = false;
        snap.taa_enabled = false;
        snap.ssr_enabled = false;
        snap.env_spec_enabled = false;
        snap.probe_volumes.clear();
        if is_apv {
            snap.probe_volumes.push(hybrid::constant_volume(
                [-12.; 3],
                [24.; 3],
                [2; 3],
                Vec3::new(0.7, 0.2, 0.1),
            ));
        }
        assert!(snap.surface_graphs.iter().any(|g| g.uid == uid));
        renderer.set_directional_sh_enabled(true);
        draw(renderer, &snap);
        let on = samples(renderer);
        let positive = on
            .iter()
            .filter(|p| p[..3].iter().any(|v| *v > 0.001))
            .count();
        assert!(positive > 1000, "{name}: no real node output ({positive})");
        if is_direction {
            assert!(
                on.iter().filter(|p| (p[0] - 1.0).abs() < 0.002).count() > 1000,
                "{name}: dominant vector is not normalized"
            );
        }
        if name == "GI Directionality" {
            assert!(on.iter().all(|p| (0.0..=1.001).contains(&p[0])));
        }
        if name == "GI Confidence" {
            assert!(
                on.iter().filter(|p| (p[0] - 0.125).abs() < 0.001).count() > 1000,
                "{name}: expected fresh history confidence 1/8"
            );
        }
        if is_apv {
            assert!(
                on.iter()
                    .filter(|p| (p[0] - 0.7).abs() < 0.003
                        && (p[1] - 0.2).abs() < 0.003
                        && (p[2] - 0.1).abs() < 0.003)
                    .count()
                    > 1000,
                "APV node must output E exactly once without engine GI: example {:?}",
                on[on.len() / 2]
            );
            snap.probe_volumes.clear();
        } else {
            renderer.set_directional_sh_enabled(false);
            if legacy {
                snap.gi_enabled = false;
            }
        }
        draw(renderer, &snap);
        let off = samples(renderer);
        assert!(
            off.iter().all(|p| p[..3].iter().all(|v| v.abs() < 0.001)),
            "{name}: disabled output not zero"
        );
        if !is_apv {
            assert!(renderer.readback_source(LABELS[0]).is_none());
        }
        println!("Shader Graph {name}: PASS ({positive} lit pixels, disabled zero)");
    }
    renderer.set_directional_sh_enabled(true);
}
