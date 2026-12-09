// Based on tinyNeDO mesh.js, Copyright 2026 wrong-nebula, Apache-2.0.
// Modified: Rust validation, optional exact seam welding, degenerate filtering,
// and a UV-oriented warp/weft fiber basis for Stage 11 cloth anisotropy.
use super::*;

struct EdgeInfo {
    edge: [u32; 2],
    incidents: Vec<(u32, f64)>,
}

pub fn build_cloth(
    raw: &[[f32; 3]],
    triangles: &[[u32; 3]],
    pins: &[bool],
    opts: MeshOptions,
) -> Result<PreparedMesh, &'static str> {
    build_cloth_with_uvs(raw, triangles, pins, None, opts)
}

pub fn build_cloth_with_uvs(
    raw: &[[f32; 3]],
    triangles: &[[u32; 3]],
    pins: &[bool],
    uvs: Option<&[[f32; 2]]>,
    opts: MeshOptions,
) -> Result<PreparedMesh, &'static str> {
    if let Some(uvs) = uvs {
        if uvs.len() != raw.len() || uvs.iter().flatten().any(|v| !v.is_finite()) {
            return Err("invalid cloth UV data");
        }
    }
    let (pos, mut out) = input(raw, pins, opts)?;
    let mut adj = vec![BTreeSet::new(); pos.len()];
    let mut mass = vec![0f32; pos.len()];
    let mut edge_index = BTreeMap::new();
    let mut edges: Vec<EdgeInfo> = Vec::new();
    let mut unique = BTreeSet::new();
    let mut length_sum = 0.0;

    for &source_tri in triangles {
        let tri = remap(source_tri, &out.render_to_physics)?;
        let [i, j, k] = tri.map(|v| v as usize);
        let a = delta(pos[j], pos[i]);
        let b = delta(pos[k], pos[i]);
        let l = norm(a);
        let u = a.map(|x| x * if l > 1e-9 { 1.0 / l } else { 0.0 });
        let proj = dot(b, u);
        let perpendicular = std::array::from_fn(|axis| b[axis] - proj * u[axis]);
        let h = norm(perpendicular);
        let mut key = tri;
        key.sort_unstable();
        if repeated(tri) || l <= 1e-8 || h <= 1e-8 || !unique.insert(key) {
            out.dropped_elements += 1;
            continue;
        }
        let v = perpendicular.map(|x| x / h);
        let area = 0.5 * l * h;
        out.faces.push([tri[0], tri[1], tri[2], 0]);
        out.face_area.push(area as f32);
        out.face_dm_inv
            .push([(1.0 / l) as f32, 0.0, (-proj / (l * h)) as f32, (1.0 / h) as f32]);
        out.face_fiber
            .push(fiber_basis(source_tri, uvs, a, b, u, v));
        for vertex in [i, j, k] {
            mass[vertex] = (mass[vertex] as f64 + opts.density * area / 3.0) as f32;
        }
        for (u_index, v_index, opposite) in [
            (tri[0], tri[1], tri[2]),
            (tri[1], tri[2], tri[0]),
            (tri[2], tri[0], tri[1]),
        ] {
            adj[u_index as usize].insert(v_index);
            adj[v_index as usize].insert(u_index);
            let key = [u_index.min(v_index), u_index.max(v_index)];
            let index = *edge_index.entry(key).or_insert_with(|| {
                length_sum += norm(delta(pos[key[1] as usize], pos[key[0] as usize]));
                edges.push(EdgeInfo {
                    edge: key,
                    incidents: Vec::new(),
                });
                edges.len() - 1
            });
            edges[index].incidents.push((opposite, area));
            if edges[index].incidents.len() > 2 {
                return Err("nonmanifold cloth edge");
            }
        }
    }
    if out.faces.is_empty() {
        return Err("no valid triangles");
    }

    let average_mass =
        (mass.iter().map(|&value| value as f64).sum::<f64>() / pos.len() as f64).max(1e-4);
    for (position, mass) in out.positions.iter_mut().zip(mass) {
        position[3] = (mass as f64).max(average_mass * 0.2) as f32;
    }

    for edge in edges {
        out.edges.push(edge.edge);
        if let [(a, aa), (b, ba)] = edge.incidents.as_slice() {
            let d = delta(
                pos[edge.edge[1] as usize],
                pos[edge.edge[0] as usize],
            );
            out.hinges.push([*a, *b, edge.edge[0], edge.edge[1]]);
            out.hinge_weight
                .push((opts.bending * 3.0 * dot(d, d) / (aa + ba).max(1e-8)) as f32);
        }
    }

    let average_edge = length_sum / out.edges.len() as f64;
    out.avg_edge = Some(average_edge);
    out.rest_excl_r2 = (average_edge * 2.35).powi(2);
    finish(&mut out, adj, opts.cluster_size)?;
    Ok(out)
}

fn fiber_basis(
    tri: [u32; 3],
    uvs: Option<&[[f32; 2]]>,
    a: [f64; 3],
    b: [f64; 3],
    basis_u: [f64; 3],
    basis_v: [f64; 3],
) -> [f32; 4] {
    let Some(uvs) = uvs else {
        return [1.0, 0.0, 0.0, 1.0];
    };
    let uv0 = uvs[tri[0] as usize];
    let uv1 = uvs[tri[1] as usize];
    let uv2 = uvs[tri[2] as usize];
    let du1 = f64::from(uv1[0] - uv0[0]);
    let dv1 = f64::from(uv1[1] - uv0[1]);
    let du2 = f64::from(uv2[0] - uv0[0]);
    let dv2 = f64::from(uv2[1] - uv0[1]);
    let det = du1 * dv2 - du2 * dv1;
    if !det.is_finite() || det.abs() <= 1.0e-12 {
        return [1.0, 0.0, 0.0, 1.0];
    }

    let sign = det.signum();
    let tangent = std::array::from_fn(|axis| sign * (a[axis] * dv2 - b[axis] * dv1));
    let bitangent =
        std::array::from_fn(|axis| sign * (-a[axis] * du2 + b[axis] * du1));
    let tangent_length = norm(tangent);
    let bitangent_length = norm(bitangent);
    if tangent_length <= 1.0e-12 || bitangent_length <= 1.0e-12 {
        return [1.0, 0.0, 0.0, 1.0];
    }
    let tangent = tangent.map(|x| x / tangent_length);
    let bitangent = bitangent.map(|x| x / bitangent_length);
    let mut warp = [dot(tangent, basis_u), dot(tangent, basis_v)];
    let mut weft = [dot(bitangent, basis_u), dot(bitangent, basis_v)];
    normalize2(&mut warp);
    normalize2(&mut weft);
    [
        warp[0] as f32,
        warp[1] as f32,
        weft[0] as f32,
        weft[1] as f32,
    ]
}

fn normalize2(value: &mut [f64; 2]) {
    let length = (value[0] * value[0] + value[1] * value[1]).sqrt();
    if length > 1.0e-12 {
        value[0] /= length;
        value[1] /= length;
    }
}
