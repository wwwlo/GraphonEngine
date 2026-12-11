use graphon_deform::soft_body::{
    generate_tetrahedral_asset, save_tetrahedral_asset, TetrahedralizeOptions, TriangleSurfaceMesh,
};
use std::{env, fs, path::PathBuf};

fn main() {
    if let Err(error) = run() {
        eprintln!("softbody_tetrahedralize: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 2 {
        return Err(
            "usage: softbody_tetrahedralize <input.obj> <output.gtet> [--interior x y z]".into(),
        );
    }
    let input = PathBuf::from(&args[0]);
    let output = PathBuf::from(&args[1]);
    let mut options = TetrahedralizeOptions::default();
    if args.len() > 2 {
        if args.len() != 6 || args[2] != "--interior" {
            return Err(
                "usage: softbody_tetrahedralize <input.obj> <output.gtet> [--interior x y z]"
                    .into(),
            );
        }
        let mut point = [0.0f32; 3];
        for axis in 0..3 {
            point[axis] = args[axis + 3]
                .parse::<f32>()
                .map_err(|_| "invalid --interior coordinate".to_owned())?;
        }
        options.interior_point = Some(point);
    }

    let surface = load_obj_surface(&input)?;
    let source_vertices = surface.positions.len();
    let source_triangles = surface.triangles.len();
    let asset = generate_tetrahedral_asset(&surface, options)?;
    save_tetrahedral_asset(&output, &asset)?;
    println!(
        "generated {} tetrahedra from {} vertices / {} triangles -> {}",
        asset.tetrahedra.len(),
        source_vertices,
        source_triangles,
        output.display()
    );
    Ok(())
}

fn load_obj_surface(path: &PathBuf) -> Result<TriangleSurfaceMesh, String> {
    let text = fs::read_to_string(path).map_err(|error| error.to_string())?;
    let mut positions = Vec::new();
    let mut triangles = Vec::new();
    for (line_number, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split_whitespace();
        match fields.next().unwrap_or_default() {
            "v" => {
                let mut p = [0.0f32; 3];
                for axis in 0..3 {
                    p[axis] = fields
                        .next()
                        .ok_or_else(|| format!("OBJ line {}: truncated vertex", line_number + 1))?
                        .parse::<f32>()
                        .map_err(|_| format!("OBJ line {}: invalid vertex", line_number + 1))?;
                }
                if p.iter().any(|v| !v.is_finite()) {
                    return Err(format!("OBJ line {}: non-finite vertex", line_number + 1));
                }
                positions.push(p);
            }
            "f" => {
                let refs: Result<Vec<u32>, String> = fields
                    .map(|token| parse_obj_index(token, positions.len(), line_number + 1))
                    .collect();
                let refs = refs?;
                if refs.len() < 3 {
                    return Err(format!(
                        "OBJ line {}: face has fewer than 3 vertices",
                        line_number + 1
                    ));
                }
                for i in 1..refs.len() - 1 {
                    triangles.push([refs[0], refs[i], refs[i + 1]]);
                }
            }
            _ => {}
        }
    }
    if positions.is_empty() || triangles.is_empty() {
        return Err("OBJ contains no usable vertices/faces".into());
    }
    Ok(TriangleSurfaceMesh {
        positions,
        triangles,
    })
}

fn parse_obj_index(token: &str, vertex_count: usize, line: usize) -> Result<u32, String> {
    let raw = token
        .split('/')
        .next()
        .ok_or_else(|| format!("OBJ line {line}: invalid face reference"))?
        .parse::<i64>()
        .map_err(|_| format!("OBJ line {line}: invalid face reference"))?;
    if raw == 0 {
        return Err(format!("OBJ line {line}: vertex indices are 1-based"));
    }
    let index = if raw > 0 {
        raw - 1
    } else {
        vertex_count as i64 + raw
    };
    if index < 0 || index as usize >= vertex_count {
        return Err(format!("OBJ line {line}: vertex index is out of range"));
    }
    Ok(index as u32)
}
