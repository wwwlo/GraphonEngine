use super::*;
use crate::scene::{FogRuleMode::*, FogRuleOp::*};
use glam::{Quat, Vec3};
fn rule(mode: FogRuleMode, operation: FogRuleOp) -> FogBakeRule {
    FogBakeRule {
        tags: vec!["water".into()],
        include_children: false,
        mode,
        operation,
        priority: 0,
        offset: 0.,
        distance: 2.,
        density: 2.,
        falloff: 1.,
    }
}
fn plane(id: u64, y: f32, tag: &str) -> BakeSource {
    BakeSource {
        id,
        tags: vec![tag.into()],
        triangles: vec![
            [[-100., y, -100.], [-100., y, 100.], [100., y, 100.]],
            [[-100., y, -100.], [100., y, 100.], [100., y, -100.]],
        ],
    }
}
fn cube(id: u64) -> BakeSource {
    let v = [
        [-1., -1., -1.],
        [1., -1., -1.],
        [1., 1., -1.],
        [-1., 1., -1.],
        [-1., -1., 1.],
        [1., -1., 1.],
        [1., 1., 1.],
        [-1., 1., 1.],
    ];
    let faces = [
        [0, 2, 1],
        [0, 3, 2],
        [4, 5, 6],
        [4, 6, 7],
        [0, 1, 5],
        [0, 5, 4],
        [3, 7, 6],
        [3, 6, 2],
        [0, 4, 7],
        [0, 7, 3],
        [1, 2, 6],
        [1, 6, 5],
    ];
    BakeSource {
        id,
        tags: vec!["water".into()],
        triangles: faces.map(|f| f.map(|i| v[i])).to_vec(),
    }
}
fn input(rules: Vec<FogBakeRule>, sources: Vec<BakeSource>) -> BakeInput {
    BakeInput {
        local_to_world: Mat4::IDENTITY,
        resolution: [1, 1, 1],
        format: FogBakeFormat::R8Unorm,
        rules,
        sources,
    }
}
fn result(i: &BakeInput) -> BakeOutput {
    bake(i, 256 << 20, &AtomicBool::new(false), |_, _| {}).unwrap()
}
#[test]
fn bridge_and_multiple_levels_use_world_vertical_and_exact_tags() {
    let mut i = input(
        vec![rule(AboveSurface, Add)],
        vec![
            plane(1, -1., "water"),
            plane(2, -0.25, "bridge"),
            plane(3, 0.5, "water.pond"),
        ],
    );
    assert_eq!(result(&i).density, [1.]);
    i.rules[0].mode = BelowSurface;
    i.rules[0].include_children = true;
    assert_eq!(result(&i).density, [1.5]);
    i.local_to_world = Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2);
    i.resolution = [2, 1, 1];
    assert_eq!(result(&i).density, [1., 2.]);
}
#[test]
fn closest_triangle_distance_covers_edges_vertices_and_falloff() {
    let mut i = input(
        vec![rule(AroundSurface, Add)],
        vec![BakeSource {
            id: 1,
            tags: vec!["water".into()],
            triangles: vec![[[0., 0., 0.], [2., 0., 0.], [0., 0., 2.]]],
        }],
    );
    i.local_to_world = Mat4::from_translation(Vec3::new(-0.3, 0.4, 0.));
    i.rules[0].falloff = 2.;
    assert!((result(&i).density[0] - 1.125).abs() < 1e-5);
}
#[test]
fn combine_once_per_rule_in_priority_and_list_order() {
    let mut i = input(
        vec![rule(AboveSurface, Add); 2],
        vec![plane(2, -1., "water"), plane(1, -1., "water")],
    );
    i.sources[0].tags.push("water".into());
    assert_eq!(result(&i).density, [2.]);
    i.rules[1].operation = Max;
    assert_eq!(result(&i).density, [1.]);
    i.rules[1].operation = Subtract;
    assert_eq!(result(&i).density, [0.]);
    i.rules[1].operation = Replace;
    i.rules[1].distance = 1.;
    assert_eq!(result(&i).density, [0.]);
    i.rules[1].operation = Exclude;
    i.rules[1].priority = -1;
    assert_eq!(result(&i).density, [1.]);
    i.rules[1].priority = 1;
    i.rules[1].distance = 0.25;
    assert_eq!(result(&i).density, [1.]);
    i.rules[1].distance = 1.;
    assert_eq!(result(&i).density, [0.]);
    i.rules.truncate(1);
    i.rules[0].offset = 0.75;
    i.sources.push(plane(3, -0.1, "water"));
    assert_eq!(result(&i).density, [1.75]);
}
#[test]
fn closed_objects_use_union_open_mesh_is_diagnosed() {
    let mut i = input(
        vec![rule(InsideMesh, Replace)],
        vec![cube(3), cube(8), plane(2, 0., "water")],
    );
    let r = result(&i);
    assert_eq!(r.density, [2.]);
    assert!(r.warnings.iter().any(|w| w.contains('2')));
    i.local_to_world = Mat4::from_translation(Vec3::X * 1.1);
    i.resolution = [2, 1, 1];
    assert_eq!(result(&i).density, [2., 0.]);
    i.sources.truncate(0);
    i.sources.push(plane(2, 0., "water"));
    assert!(bake(&i, 1 << 20, &AtomicBool::new(false), |_, _| {}).is_err());
}
#[test]
fn fingerprint_independent_of_source_enumeration_but_tracks_changes() {
    let mut i = input(
        vec![rule(AboveSurface, Add)],
        vec![plane(9, -1., "water"), plane(2, 1., "bridge")],
    );
    let h = fingerprint(&i);
    i.sources.reverse();
    assert_eq!(fingerprint(&i), h);
    i.sources[1].triangles[0][0][1] += 0.5;
    assert_ne!(fingerprint(&i), h);
    let h = fingerprint(&i);
    i.local_to_world = Mat4::from_quat(Quat::from_rotation_z(0.1));
    assert_ne!(fingerprint(&i), h);
}
#[test]
fn memory_cancel_and_invalid_inputs_fail_closed() {
    let mut i = input(vec![rule(AboveSurface, Add)], vec![plane(1, -1., "water")]);
    i.resolution = [64, 32, 64];
    assert!(bake(&i, 1024, &AtomicBool::new(false), |_, _| {}).is_err());
    let cancel = AtomicBool::new(false);
    let mut n = 0;
    assert!(bake(&i, 256 << 20, &cancel, |done, total| {
        n += 1;
        if done > 0 && done < total {
            cancel.store(true, Ordering::Relaxed);
        }
    })
    .is_err());
    assert!(n > 1);
    i.rules[0].distance = f32::NAN;
    assert!(bake(&i, 256 << 20, &AtomicBool::new(false), |_, _| {}).is_err());
}
#[test]
#[ignore = "bench: run explicitly; elapsed wall time is not runtime frame cost"]
fn fog_baker_swamp_half_meter() {
    let mut i = input(
        vec![rule(AboveSurface, Add)],
        vec![plane(1, 0., "water"), plane(2, 2., "bridge")],
    );
    i.local_to_world = Mat4::from_scale(Vec3::new(64., 16., 64.));
    i.resolution = [256, 64, 256];
    let start = std::time::Instant::now();
    let out = result(&i);
    let active = out.density.iter().filter(|v| **v > 0.).count();
    assert_eq!(active, 256 * 256 * 4);
    eprintln!(
        "0.50m grid 256x64x256, nonzero={active}, elapsed={:?}, scalar bytes={}",
        start.elapsed(),
        out.density.len() * 4
    );
}
#[test]
fn rejects_crossing_watertight_shells_in_one_object() {
    let a = cube(1);
    let mut b = a.clone();
    for tri in &mut b.triangles {
        for p in tri {
            p[0] += 0.4;
            p[1] += 0.3;
            p[2] += 0.2;
        }
    }
    let mut crossing = a.clone();
    crossing.triangles.extend(b.triangles.clone());
    let input = input(vec![rule(InsideMesh, Add)], vec![crossing]);
    assert!(bake(&input, DEFAULT_BUDGET, &AtomicBool::new(false), |_, _| {}).is_err());
    // Separate objects intentionally use the union, even if they intersect.
    b.id = 2;
    let input = BakeInput {
        sources: vec![a, b],
        ..input
    };
    assert_eq!(result(&input).density, [2.]);
}
#[test]
fn block_hierarchy_reaches_all_layers_and_uses_actual_nearest() {
    // One source, many irrelevant triangles split across >BLOCK entries. The
    // relevant top face is in the last block and must win over the lower face.
    let mut source = plane(1, -1., "water");
    for i in 0..2200 {
        let x = (i % 100) as f32 + 101.;
        let z = (i / 100) as f32 + 101.;
        source
            .triangles
            .push([[x, 0., z], [x + 0.5, 0., z], [x, 0., z + 0.5]]);
    }
    source.triangles.extend(plane(1, -0.25, "water").triangles);
    let mut i = input(vec![rule(AboveSurface, Add)], vec![source]);
    assert_eq!(result(&i).density, [1.75]);
    i.rules[0].mode = AroundSurface;
    assert_eq!(result(&i).density, [1.75]);
    i.rules[0].offset = 0.5;
    assert_eq!(result(&i).density, [0.]);
}
#[test]
fn payload_cap_checked_before_allocation_even_with_large_cpu_budget() {
    let mut i = input(vec![rule(AboveSurface, Add)], vec![plane(1, -1., "water")]);
    i.resolution = [512, 512, 512];
    let e = bake(&i, usize::MAX, &AtomicBool::new(false), |_, _| {
        panic!("validation must precede progress")
    })
    .unwrap_err();
    assert!(e.contains("payload"));
}
