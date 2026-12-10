use crate::material::NeoHookeanMaterial;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    path::Path,
};

pub const TETRAHEDRAL_ASSET_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TetrahedralMeshAsset {
    pub version: u32,
    pub positions: Vec<[f32; 3]>,
    pub tetrahedra: Vec<[u32; 4]>,
    #[serde(default)]
    pub materials: Vec<NeoHookeanMaterial>,
    #[serde(default)]
    pub material_ids: Vec<u32>,
}

impl TetrahedralMeshAsset {
    pub fn new(positions: Vec<[f32; 3]>, tetrahedra: Vec<[u32; 4]>) -> Result<Self, String> {
        let asset = Self {
            version: TETRAHEDRAL_ASSET_VERSION,
            positions,
            tetrahedra,
            materials: Vec::new(),
            material_ids: Vec::new(),
        };
        asset.validate()?;
        Ok(asset)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.version != TETRAHEDRAL_ASSET_VERSION {
            return Err(format!(
                "unsupported tetrahedral asset version {}",
                self.version
            ));
        }
        if self.positions.len() < 4 || self.positions.len() > u32::MAX as usize {
            return Err("invalid tetrahedral vertex count".into());
        }
        if self.positions.iter().flatten().any(|v| !v.is_finite()) {
            return Err("non-finite tetrahedral vertex".into());
        }
        if self.tetrahedra.is_empty() {
            return Err("tetrahedral asset contains no tetrahedra".into());
        }
        let mut unique = std::collections::BTreeSet::new();
        for (index, tet) in self.tetrahedra.iter().copied().enumerate() {
            if tet.iter().any(|v| *v as usize >= self.positions.len()) {
                return Err(format!("tetrahedron {index} references an invalid vertex"));
            }
            if (0..4).any(|i| tet[..i].contains(&tet[i])) {
                return Err(format!("tetrahedron {index} repeats a vertex"));
            }
            let mut key = tet;
            key.sort_unstable();
            if !unique.insert(key) {
                return Err(format!("duplicate tetrahedron at index {index}"));
            }
            let p = tet.map(|v| self.positions[v as usize]);
            if signed_tet_volume(p).abs() <= 1.0e-12 {
                return Err(format!("degenerate tetrahedron at index {index}"));
            }
        }
        for material in &self.materials {
            material.validate().map_err(str::to_owned)?;
        }
        if !self.material_ids.is_empty() {
            if self.material_ids.len() != self.tetrahedra.len() {
                return Err("tet material id count mismatch".into());
            }
            if self.materials.is_empty() {
                return Err("tet material ids require a material table".into());
            }
            if self
                .material_ids
                .iter()
                .any(|id| *id as usize >= self.materials.len())
            {
                return Err("tet material id is out of range".into());
            }
        }
        Ok(())
    }

    pub fn per_tet_materials(
        &self,
        default_material: NeoHookeanMaterial,
    ) -> Result<Option<Vec<NeoHookeanMaterial>>, String> {
        self.validate()?;
        default_material.validate().map_err(str::to_owned)?;
        if self.material_ids.is_empty() {
            return Ok(None);
        }
        Ok(Some(
            self.material_ids
                .iter()
                .map(|&id| self.materials[id as usize])
                .collect(),
        ))
    }
}

pub fn load_tetrahedral_asset(path: &Path) -> Result<TetrahedralMeshAsset, String> {
    let extension = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let asset = match extension.as_str() {
        "gtet" | "json" => serde_json::from_slice::<TetrahedralMeshAsset>(
            &fs::read(path).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?,
        "node" => load_tetgen(path, &path.with_extension("ele"))?,
        "ele" => load_tetgen(&path.with_extension("node"), path)?,
        _ => {
            return Err(
                "unsupported tetrahedral format; expected .gtet, .node or .ele".into(),
            )
        }
    };
    asset.validate()?;
    Ok(asset)
}

pub fn save_tetrahedral_asset(path: &Path, asset: &TetrahedralMeshAsset) -> Result<(), String> {
    asset.validate()?;
    let bytes = serde_json::to_vec_pretty(asset).map_err(|error| error.to_string())?;
    fs::write(path, bytes).map_err(|error| error.to_string())
}

fn meaningful_lines(text: &str) -> Vec<Vec<String>> {
    text.lines()
        .filter_map(|line| line.split('#').next())
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| line.split_whitespace().map(str::to_owned).collect())
        .collect()
}

fn parse_usize(token: Option<&String>, what: &str) -> Result<usize, String> {
    token
        .ok_or_else(|| format!("missing {what}"))?
        .parse::<usize>()
        .map_err(|_| format!("invalid {what}"))
}

fn load_tetgen(node_path: &Path, ele_path: &Path) -> Result<TetrahedralMeshAsset, String> {
    let node_text = fs::read_to_string(node_path).map_err(|error| error.to_string())?;
    let ele_text = fs::read_to_string(ele_path).map_err(|error| error.to_string())?;
    let node_lines = meaningful_lines(&node_text);
    let ele_lines = meaningful_lines(&ele_text);
    let node_header = node_lines
        .first()
        .ok_or_else(|| "empty TetGen .node file".to_owned())?;
    let node_count = parse_usize(node_header.first(), "TetGen node count")?;
    let dimension = parse_usize(node_header.get(1), "TetGen node dimension")?;
    if dimension != 3 {
        return Err("TetGen node dimension must be 3".into());
    }
    if node_lines.len() < node_count + 1 {
        return Err("TetGen .node file is truncated".into());
    }

    let mut positions = Vec::with_capacity(node_count);
    let mut node_map = BTreeMap::<i64, u32>::new();
    for (row, fields) in node_lines.iter().skip(1).take(node_count).enumerate() {
        if fields.len() < 4 {
            return Err(format!("TetGen node row {row} is truncated"));
        }
        let source_id = fields[0]
            .parse::<i64>()
            .map_err(|_| format!("invalid TetGen node id on row {row}"))?;
        if node_map.contains_key(&source_id) {
            return Err(format!("duplicate TetGen node id {source_id}"));
        }
        let mut position = [0.0f32; 3];
        for axis in 0..3 {
            position[axis] = fields[axis + 1]
                .parse::<f32>()
                .map_err(|_| format!("invalid TetGen coordinate on row {row}"))?;
        }
        if position.iter().any(|v| !v.is_finite()) {
            return Err(format!("non-finite TetGen coordinate on row {row}"));
        }
        node_map.insert(source_id, positions.len() as u32);
        positions.push(position);
    }

    let ele_header = ele_lines
        .first()
        .ok_or_else(|| "empty TetGen .ele file".to_owned())?;
    let tet_count = parse_usize(ele_header.first(), "TetGen element count")?;
    let nodes_per_tet = parse_usize(ele_header.get(1), "TetGen nodes per element")?;
    if nodes_per_tet != 4 {
        return Err("TetGen elements must contain exactly four nodes".into());
    }
    if ele_lines.len() < tet_count + 1 {
        return Err("TetGen .ele file is truncated".into());
    }

    let mut tetrahedra = Vec::with_capacity(tet_count);
    for (row, fields) in ele_lines.iter().skip(1).take(tet_count).enumerate() {
        if fields.len() < 5 {
            return Err(format!("TetGen element row {row} is truncated"));
        }
        let mut tet = [0u32; 4];
        for corner in 0..4 {
            let source_id = fields[corner + 1]
                .parse::<i64>()
                .map_err(|_| format!("invalid TetGen node reference on row {row}"))?;
            tet[corner] = *node_map.get(&source_id).ok_or_else(|| {
                format!("TetGen element row {row} references missing node {source_id}")
            })?;
        }
        tetrahedra.push(tet);
    }

    TetrahedralMeshAsset::new(positions, tetrahedra)
}

#[derive(Clone, Debug, PartialEq)]
pub struct TriangleSurfaceMesh {
    pub positions: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TetrahedralizeOptions {
    /// Optional point in the kernel of the closed surface. If omitted, the
    /// signed-volume centroid is used.
    pub interior_point: Option<[f32; 3]>,
    /// Geometric tolerance used for the kernel half-space test.
    pub epsilon: f64,
}

impl Default for TetrahedralizeOptions {
    fn default() -> Self {
        Self {
            interior_point: None,
            epsilon: 1.0e-8,
        }
    }
}

/// Generates a conforming fan tetrahedralization from a suitable closed surface.
///
/// This is a GraphonEngine import-time tool, not solver code. It intentionally
/// rejects surfaces for which the chosen interior point is outside the kernel;
/// such meshes need a full constrained Delaunay tetrahedralizer instead of a
/// potentially overlapping fan.
pub fn generate_tetrahedral_asset(
    surface: &TriangleSurfaceMesh,
    options: TetrahedralizeOptions,
) -> Result<TetrahedralMeshAsset, String> {
    if !options.epsilon.is_finite() || options.epsilon <= 0.0 {
        return Err("tetrahedralizer epsilon must be finite and positive".into());
    }
    if surface.positions.len() < 4 || surface.positions.len() > u32::MAX as usize {
        return Err("invalid surface vertex count".into());
    }
    if surface.positions.iter().flatten().any(|v| !v.is_finite()) {
        return Err("surface contains non-finite vertices".into());
    }
    if surface.triangles.len() < 4 {
        return Err("surface is not closed manifold: requires at least four triangles".into());
    }

    let mut triangles = surface.triangles.clone();
    let mut edge_uses: BTreeMap<(u32, u32), Vec<(usize, bool)>> = BTreeMap::new();
    let mut face_edges = Vec::with_capacity(triangles.len());
    for (face_index, triangle) in triangles.iter().copied().enumerate() {
        if triangle.iter().any(|v| *v as usize >= surface.positions.len()) {
            return Err(format!("surface triangle {face_index} references an invalid vertex"));
        }
        if triangle[0] == triangle[1]
            || triangle[1] == triangle[2]
            || triangle[2] == triangle[0]
        {
            return Err(format!("surface triangle {face_index} repeats a vertex"));
        }
        let p = triangle.map(|index| surface.positions[index as usize]);
        let normal = cross(sub(p[1], p[0]), sub(p[2], p[0]));
        if dot(normal, normal) <= options.epsilon * options.epsilon {
            return Err(format!("surface triangle {face_index} is degenerate"));
        }
        let directed = [
            (triangle[0], triangle[1]),
            (triangle[1], triangle[2]),
            (triangle[2], triangle[0]),
        ];
        let edges = directed.map(|(a, b)| {
            let key = (a.min(b), a.max(b));
            let forward = a < b;
            edge_uses
                .entry(key)
                .or_default()
                .push((face_index, forward));
            (key, forward)
        });
        face_edges.push(edges);
    }

    for (edge, uses) in &edge_uses {
        if uses.len() != 2 {
            return Err(format!(
                "surface is not closed manifold: edge {:?} is used {} times",
                edge,
                uses.len()
            ));
        }
    }

    let mut flips = vec![None; triangles.len()];
    for seed in 0..triangles.len() {
        if flips[seed].is_some() {
            continue;
        }
        flips[seed] = Some(false);
        let mut queue = VecDeque::new();
        queue.push_back(seed);
        while let Some(face) = queue.pop_front() {
            let face_flip = flips[face].expect("visited face");
            for &(edge, direction) in &face_edges[face] {
                for &(other, other_direction) in &edge_uses[&edge] {
                    if other == face {
                        continue;
                    }
                    let expected = face_flip ^ (direction == other_direction);
                    match flips[other] {
                        Some(existing) if existing != expected => {
                            return Err("surface is not consistently orientable".into())
                        }
                        Some(_) => {}
                        None => {
                            flips[other] = Some(expected);
                            queue.push_back(other);
                        }
                    }
                }
            }
        }
    }

    for (triangle, flip) in triangles.iter_mut().zip(flips) {
        if flip.unwrap_or(false) {
            triangle.swap(1, 2);
        }
    }
    let signed_volume = surface_signed_volume(&surface.positions, &triangles);
    if signed_volume.abs() <= options.epsilon {
        return Err("surface encloses zero volume".into());
    }
    if signed_volume < 0.0 {
        for triangle in &mut triangles {
            triangle.swap(1, 2);
        }
    }

    let interior = if let Some(point) = options.interior_point {
        if point.iter().any(|v| !v.is_finite()) {
            return Err("interior point is non-finite".into());
        }
        point
    } else {
        surface_volume_centroid(&surface.positions, &triangles)?
    };

    for (face_index, triangle) in triangles.iter().copied().enumerate() {
        let [a, b, c] = triangle.map(|index| surface.positions[index as usize]);
        let normal = cross(sub(b, a), sub(c, a));
        let side = dot(normal, sub(interior, a));
        let tolerance = options.epsilon * dot(normal, normal).sqrt().max(1.0);
        if side > tolerance {
            return Err(format!(
                "surface is not star-shaped around the selected interior point; face {face_index} is outside the kernel"
            ));
        }
    }

    let center_index = surface.positions.len() as u32;
    let mut positions = surface.positions.clone();
    positions.push(interior);
    let mut tetrahedra = Vec::with_capacity(triangles.len());
    for triangle in triangles {
        let mut tet = [center_index, triangle[0], triangle[1], triangle[2]];
        let p = tet.map(|index| positions[index as usize]);
        if signed_tet_volume(p) < 0.0 {
            tet.swap(2, 3);
        }
        tetrahedra.push(tet);
    }

    TetrahedralMeshAsset::new(positions, tetrahedra)
}

fn surface_signed_volume(positions: &[[f32; 3]], triangles: &[[u32; 3]]) -> f64 {
    triangles
        .iter()
        .map(|triangle| {
            let [a, b, c] = (*triangle).map(|index| positions[index as usize]);
            dot(to64(a), cross(to64(b), to64(c))) / 6.0
        })
        .sum()
}

fn surface_volume_centroid(
    positions: &[[f32; 3]],
    triangles: &[[u32; 3]],
) -> Result<[f32; 3], String> {
    let mut volume = 0.0f64;
    let mut centroid = [0.0f64; 3];
    for triangle in triangles {
        let [a, b, c] = (*triangle).map(|index| positions[index as usize]);
        let v = dot(to64(a), cross(to64(b), to64(c))) / 6.0;
        volume += v;
        for axis in 0..3 {
            centroid[axis] += v
                * (f64::from(a[axis]) + f64::from(b[axis]) + f64::from(c[axis]))
                / 4.0;
        }
    }
    if !volume.is_finite() || volume.abs() <= 1.0e-14 {
        return Err("cannot compute interior point from zero surface volume".into());
    }
    let result = centroid.map(|value| (value / volume) as f32);
    if result.iter().any(|value| !value.is_finite()) {
        return Err("computed interior point is non-finite".into());
    }
    Ok(result)
}

fn signed_tet_volume(p: [[f32; 3]; 4]) -> f64 {
    dot(sub(p[1], p[0]), cross(sub(p[2], p[0]), sub(p[3], p[0]))) / 6.0
}

fn to64(v: [f32; 3]) -> [f64; 3] {
    [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f64; 3] {
    [
        f64::from(a[0]) - f64::from(b[0]),
        f64::from(a[1]) - f64::from(b[1]),
        f64::from(a[2]) - f64::from(b[2]),
    ]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
