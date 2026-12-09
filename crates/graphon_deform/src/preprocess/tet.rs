// Based on tinyNeDO mesh.js, Copyright 2026 wrong-nebula, Apache-2.0.
// Modified: Rust validation, orientation repair, heterogeneous materials and invalid tet filtering.
use super::*;
use crate::material::NeoHookeanMaterial;

pub fn build_tets(
    raw: &[[f32; 3]],
    tets: &[[u32; 4]],
    pins: &[bool],
    opts: MeshOptions,
) -> Result<PreparedMesh, &'static str> {
    build_tets_impl(raw, tets, pins, opts, None)
}

/// Builds a tetrahedral mesh with one material record per source tetrahedron.
/// Degenerate/duplicate tets are filtered while their corresponding material is
/// filtered with them, preserving heterogeneous elasticity.
pub fn build_tets_with_materials(
    raw: &[[f32; 3]],
    tets: &[[u32; 4]],
    pins: &[bool],
    opts: MeshOptions,
    materials: &[NeoHookeanMaterial],
) -> Result<PreparedMesh, &'static str> {
    if materials.len() != tets.len() {
        return Err("tet material count mismatch");
    }
    for material in materials {
        material.validate()?;
    }
    build_tets_impl(raw, tets, pins, opts, Some(materials))
}

fn build_tets_impl(
    raw: &[[f32; 3]],
    tets: &[[u32; 4]],
    pins: &[bool],
    opts: MeshOptions,
    materials: Option<&[NeoHookeanMaterial]>,
) -> Result<PreparedMesh, &'static str> {
    let (pos, mut out) = input(raw, pins, opts)?;
    let mut adj = vec![BTreeSet::new(); pos.len()];
    let mut mass = vec![0f32; pos.len()];
    let mut face_index = BTreeMap::new();
    let mut faces: Vec<([u32; 3], usize)> = Vec::new();
    let mut unique = BTreeSet::new();
    let default_material = NeoHookeanMaterial {
        density: opts.density,
        young_modulus: opts.young,
        poisson_ratio: opts.poisson,
    };
    default_material.validate()?;

    for (source_index, &tet) in tets.iter().enumerate() {
        let material = materials
            .map(|values| values[source_index])
            .unwrap_or(default_material);
        let lame = material.lame_coefficients()?;

        let mut t = remap(tet, &out.render_to_physics)?;
        let mut key = t;
        key.sort_unstable();
        if repeated(t) || !unique.insert(key) {
            out.dropped_elements += 1;
            continue;
        }
        let p = t.map(|i| pos[i as usize]);
        let a = delta(p[1], p[0]);
        let mut b = delta(p[2], p[0]);
        let mut c = delta(p[3], p[0]);
        let mut det = dot(a, cross(b, c));
        if det.abs() <= 1e-12 {
            out.dropped_elements += 1;
            continue;
        }
        if det < 0.0 {
            t.swap(2, 3);
            std::mem::swap(&mut b, &mut c);
            det = -det;
        }
        let vol = (det / 6.0).max(1e-10);
        let inv = 1.0 / det.max(1e-12);
        let rows = [cross(b, c), cross(c, a), cross(a, b)].map(|r| {
            [
                (r[0] * inv) as f32,
                (r[1] * inv) as f32,
                (r[2] * inv) as f32,
                0.0,
            ]
        });
        out.tets.push(t);
        out.tet_dm_inv.push(rows);
        out.tet_mat.push([
            vol as f32,
            lame.mu as f32,
            lame.lambda as f32,
            0.0,
        ]);
        for (i, &v) in t.iter().enumerate() {
            mass[v as usize] =
                (mass[v as usize] as f64 + material.density * vol * 0.25) as f32;
            for &w in &t[i + 1..] {
                adj[v as usize].insert(w);
                adj[w as usize].insert(v);
            }
        }
        let [a, b, c, d] = t;
        for face in [[a, c, b], [a, b, d], [b, c, d], [a, d, c]] {
            let mut key = face;
            key.sort_unstable();
            let i = *face_index.entry(key).or_insert_with(|| {
                faces.push((face, 0));
                faces.len() - 1
            });
            faces[i].1 += 1;
            if faces[i].1 > 2 {
                return Err("nonmanifold tet face");
            }
        }
    }
    if out.tets.is_empty() {
        return Err("no valid tetrahedra");
    }
    for (p, m) in out.positions.iter_mut().zip(mass) {
        p[3] = m.max(1e-4);
    }
    let mut seen = BTreeSet::new();
    for (f, n) in faces {
        if n != 1 {
            continue;
        }
        let [a, b, c] = f;
        out.faces.push([a, b, c, 0]);
        out.face_dm_inv.push([0.0; 4]);
        out.face_area.push(0.0);
        for [u, v] in [[a, b], [b, c], [c, a]] {
            let edge = [u.min(v), u.max(v)];
            if seen.insert(edge) {
                out.edges.push(edge);
            }
        }
    }
    out.rest_excl_r2 = 0.01;
    finish(&mut out, adj, opts.cluster_size)?;
    Ok(out)
}
