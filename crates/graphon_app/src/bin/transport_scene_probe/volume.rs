//! Authored SG smoke fixture for exact A/B, kept out of the editor and scenes.
use glam::{Mat4, Vec3};
use graphon_render::shader_graph::ShaderGraph;
use graphon_render::snapshot::{FogVolumeSnapshot, RenderSnapshot, SgFrameGraph, VolumeShape};

pub(super) fn configure(s: &mut RenderSnapshot, change: &str, frame: u32, pivot: u32) {
    // All visibility for this fixture is medium self-shadowing and per-pixel opaque
    // depth; external shadow atlases intentionally do not have a revision contract.
    s.shadows_enabled = change == "shadow";
    for l in &mut s.lights {
        l.cast_shadows = change == "shadow";
    }
    s.fog_enabled = true;
    s.fog.density = 0.;
    let uid = 0xCE11_5A01;
    let mut g = ShaderGraph::new_volume("transport acceptance smoke");
    g.edges.clear();
    let output = &mut g.nodes[1];
    // Heterogeneous density, not a constant slab; this expression uses the same
    // signed local coordinates and math in the original and the replay variants.
    output.defaults.insert(
        "density".into(),
        "0.5 + 0.35*cos(3.0*in.local.x)*cos(3.0*in.local.z)".into(),
    );
    output
        .defaults
        .insert("emission".into(), "vec3f(0.06,0.12,0.025)".into());
    output.defaults.insert("anisotropy".into(), "0.42".into());
    if change == "dynamic" {
        s.time_s += frame as f32 * 0.13;
        output.defaults.insert(
            "density".into(),
            "0.5 + 0.35*cos(frame.params.x + in.local.x)".into(),
        );
    }
    let center = Vec3::new(0.0, 1.8, 0.6);
    let extent = Vec3::new(2.5, 1.6, 2.1);
    let moved = change == "medium" && frame >= pivot;
    let shift = if moved {
        Vec3::new(1.25, 0., 0.)
    } else {
        Vec3::ZERO
    };
    let density = match change {
        "zero" => 0.,
        "thick" => 22.,
        _ if moved => 1.15,
        _ => 0.4,
    };
    s.fog_volumes = vec![FogVolumeSnapshot {
        center: center + shift,
        radius: 2.5,
        tint: Vec3::new(0.16, 0.84, 0.30),
        density,
        shader: uid,
        texture_layer: None,
        atlas: [1, 1],
        steps: 32,
        shadow_steps: 4,
        shadow_distance: 4.,
        world_to_local: (Mat4::from_translation(center + shift) * Mat4::from_scale(extent))
            .inverse(),
        shape: VolumeShape::Box,
    }];
    if change == "overlap" {
        // Second, differently coloured segment must still blend after the first.
        let mut back = s.fog_volumes[0];
        let shift = Vec3::new(0.7, 0.1, -0.5);
        back.center += shift;
        back.world_to_local = back.world_to_local * Mat4::from_translation(-shift);
        back.tint = Vec3::new(1.0, 0.06, 0.05);
        back.density = 0.9;
        back.shape = VolumeShape::Sphere;
        s.fog_volumes.push(back);
    }
    s.volume_graphs = vec![SgFrameGraph {
        uid,
        graph: g,
        params_key: 0,
        params_page: [0.; graphon_render::shader_graph::SG_PARAMS_PAGE_FLOATS],
        params_storage_rows: None,
        statics: Default::default(),
        identity_hash: uid,
        code: None,
    }];
}
