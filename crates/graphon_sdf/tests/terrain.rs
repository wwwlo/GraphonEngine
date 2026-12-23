#[path = "support/terrain_dump.rs"]
mod terrain_dump;
use glam::{Mat4, Vec3};
use graphon_sdf::terrain::{TerrainConfig, TerrainField, TerrainInput};
const FACES: [u32; 6] = [0, 2, 1, 1, 2, 3];
fn patch(lo: f32, hi: f32, y: impl Fn(f32) -> f32) -> [[f32; 3]; 4] {
    [
        [lo, y(lo), 0.],
        [hi, y(hi), 0.],
        [lo, y(lo), 8.],
        [hi, y(hi), 8.],
    ]
}
fn input<'a>(owner: u32, identity: &'a str, positions: &'a [[f32; 3]]) -> TerrainInput<'a> {
    TerrainInput {
        owner,
        identity,
        revision: 7,
        transform: Mat4::IDENTITY,
        positions,
        indices: &FACES,
    }
}
#[test]
fn slope_is_metric_not_vertical_and_seams_do_not_change_it() {
    let a = patch(0., 8., |x| x);
    let b = patch(8., 16., |x| x);
    let inputs = [
        input(4, "terrain.blend#left", &a),
        input(9, "terrain.blend#right", &b),
    ];
    let f = TerrainField::bake(&inputs, TerrainConfig::testing()).unwrap();
    f.validate().unwrap();
    for x in [7.999f32, 8., 8.001] {
        for dy in [-0.5f32, 0.5] {
            let d = f.query(Vec3::new(x, x + dy, 4.)).unwrap();
            assert_eq!(d.heightfield, true);
            assert!((d.distance - dy * std::f32::consts::FRAC_1_SQRT_2).abs() < 2e-4);
        }
    }
    let l = f.lattice_sample([1, 0], [8, 8, 4]).unwrap();
    let r = f.lattice_sample([2, 0], [8, 8, 4]).unwrap();
    assert_eq!(l.to_bits(), r.to_bits());
    assert!(f.query(Vec3::new(1e4, 0., 0.)).is_none());
}
#[test]
fn submeshes_same_uid_survive_order_and_neighbor_edit() {
    let a = patch(0., 8., |_| 0.);
    let b = patch(8., 16., |_| 0.);
    let c = patch(8., 16., |x| (x - 8.) * 0.25);
    let bake = |v: &[TerrainInput<'_>]| TerrainField::bake(v, TerrainConfig::testing()).unwrap();
    let a1 = bake(&[
        input(4, "terrain.blend#left", &a),
        input(9, "terrain.blend#right", &b),
    ]);
    let a2 = bake(&[
        input(9, "terrain.blend#right", &b),
        input(4, "terrain.blend#left", &a),
    ]);
    let a3 = bake(&[
        input(9, "terrain.blend#right", &c),
        input(4, "terrain.blend#left", &a),
    ]);
    assert_eq!(a1.key, a2.key);
    assert_ne!(a1.key, a3.key);
    assert_eq!(
        bytemuck::cast_slice::<_, u8>(&a1.words),
        bytemuck::cast_slice::<_, u8>(&a2.words)
    );
    assert_ne!(
        a1.query(Vec3::new(14., 0.4, 4.)).unwrap().heightfield
            && a1.query(Vec3::new(14., 0.4, 4.)).unwrap().distance < 0.,
        a3.query(Vec3::new(14., 0.4, 4.)).unwrap().distance < 0.
    );
}
#[test]
fn overhang_is_not_filled_and_missing_coverage_is_unknown() {
    let floor = patch(0., 8., |_| 0.);
    let roof = patch(2., 6., |_| 2.);
    let f = TerrainField::bake(
        &[input(1, "land#floor", &floor), input(2, "land#roof", &roof)],
        TerrainConfig::testing(),
    )
    .unwrap();
    assert!(!f.query(Vec3::new(4., 1., 4.)).unwrap().heightfield);
    assert!(f.query(Vec3::new(4., 1., 4.)).unwrap().distance > 0.);
    assert!(f.query(Vec3::new(6.5, -0.5, 4.)).unwrap().distance < 0.);
    assert!(f
        .query(Vec3::new(9., -0.1, 4.))
        .is_none_or(|q| !q.heightfield));
}

/// Optional acceptance on a dump of resolved editor vertices, never a synthetic mesh.
#[test]
#[ignore = "set GRAPHON_TERRAIN_ORACLE_DUMP to the resolved scene"]
fn resolved_scene_cold_bake() {
    use std::time::Instant;
    let parts = terrain_dump::load();
    let count = parts.len();
    let inputs: Vec<_> = parts
        .iter()
        .map(|(owner, name, p, idx)| TerrainInput {
            owner: *owner,
            identity: name,
            positions: p,
            indices: idx,
            revision: 1,
            transform: Mat4::IDENTITY,
        })
        .collect();
    let time = Instant::now();
    let f = TerrainField::bake(&inputs, TerrainConfig::default()).unwrap();
    let cold = time.elapsed();
    let time = Instant::now();
    f.validate().unwrap();
    println!("physical scene: owners={} tris={} tile-owner-leaves={} bytes={} cold_ms={:.1} validation_ms={:.1} key={:02x?}",
        count,inputs.iter().map(|i|i.indices.len()/3).sum::<usize>(),f.tiles.len(), f.bytes(),cold.as_secs_f64()*1000.,time.elapsed().as_secs_f64()*1000.,f.key);
    let mut grid_cells = std::collections::BTreeMap::new();
    let mut max_owner = 0usize;
    let mut max_core = 0usize;
    for t in &f.tiles {
        let at = t.start as usize;
        let n = f.words[at + 1][0] as usize + 1;
        let ny = f.words[at + 1][1] as usize;
        grid_cells.entry(t.cell).or_insert(n * n * ny);
        max_owner = max_owner.max(f.words[at + 2][3] as usize);
        max_core = max_core.max(f.words[at + 4][1] as usize);
    }
    println!(
        "world xz tiles={} lattice samples={} max owner faces/tile={} max core faces/tile={}",
        grid_cells.len(),
        grid_cells.values().sum::<usize>(),
        max_owner,
        max_core
    );
    let p = Vec3::new(94.540215, 3.331926, -41.794415);
    println!("camera1 terrain query {:?}", f.query(p));
    assert_eq!(
        f.tiles
            .iter()
            .map(|t| t.owner)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        count as usize
    );
}
#[test]
fn incomplete_generation_and_failed_source_do_not_authorize_replacement() {
    let land = patch(0., 8., |_| 0.);
    let cfg = TerrainConfig::testing();
    let mut field = TerrainField::bake(&[input(1, "land#001", &land)], cfg).unwrap();
    // Truncated packed upload or the disappearance of a core tile invalidates
    // the whole owner, rather than silently turning that hole into sky.
    let word = field.words.pop().unwrap();
    assert!(field.validate().is_err());
    field.words.push(word);
    let tile = field.tiles.pop().unwrap();
    assert!(field.validate().is_err());
    field.tiles.push(tile);
    field.validate().unwrap();
    let mut bad = input(1, "land#001", &land);
    bad.indices = &[0, u32::MAX, 1];
    assert!(TerrainField::bake(&[bad], cfg).is_err());
    let limited = TerrainConfig {
        max_bytes: 1024,
        ..cfg
    };
    assert!(TerrainField::bake(&[input(1, "land#001", &land)], limited).is_err());
    let duplicate = [input(1, "land#001", &land), input(1, "land#002", &land)];
    assert!(TerrainField::bake(&duplicate, cfg).is_err());
    let old = field.key;
    let mut moved = input(1, "land#001", &land);
    moved.transform = Mat4::from_translation(Vec3::Y);
    let next = TerrainField::bake(&[moved], cfg).unwrap();
    assert_ne!(old, next.key);
    assert!(next.query(Vec3::new(1.7, 0.5, 3.8)).unwrap().distance < 0.);
    assert!(field.query(Vec3::new(1.7, 0.5, 3.8)).unwrap().distance > 0.);
}
#[test]
fn ceiling_or_vertical_face_cannot_claim_all_space_below() {
    let ceiling = patch(0., 8., |_| 2.);
    let mut rev = input(1, "ceiling#sheet", &ceiling);
    rev.indices = &[0, 1, 2, 1, 3, 2];
    let wall = [[3., -4., 0.], [3., 5., 0.], [3., -4., 6.], [3., 5., 6.]];
    let f = TerrainField::bake(
        &[rev, input(2, "wall#sheet", &wall)],
        TerrainConfig::testing(),
    )
    .unwrap();
    for p in [Vec3::new(3., 0., 4.), Vec3::new(5., -20., 4.)] {
        assert!(!f.query(p).unwrap().heightfield);
    }
}
#[path = "support/terrain_shelf.rs"]
mod terrain_shelf;
#[test]
fn ambiguous_shelf_rejects_an_interior_reuse_donor_not_the_real_hole_or_sky() {
    let i = TerrainInput {
        owner: 1,
        identity: "cliff#shelf",
        revision: 1,
        transform: Mat4::IDENTITY,
        positions: &terrain_shelf::V,
        indices: &terrain_shelf::I,
    };
    let f = TerrainField::bake(&[i], TerrainConfig::testing()).unwrap();
    // At 12.5 cm under the top this passes the legacy 11 mm near guard and
    // keeps .25 orientation weight at a 1 m probe spacing. The segment ending
    // 0.1 mm before the receiver never crosses the actual rim.
    let inside = f.query(Vec3::new(1.7, 1.875, 2.1)).unwrap();
    assert!(!inside.heightfield && inside.distance > 0.011);
    assert!(
        inside.reuse_blocked,
        "interior donor would pass the truncated receiver segment"
    );
    let above = f.query(Vec3::new(1.7, 2.2, 2.1)).unwrap();
    assert!(!above.reuse_blocked);
    let no_cover = f.query(Vec3::new(3.4, 1.2, 2.1)).unwrap();
    assert!(!no_cover.reuse_blocked);
}
