//! Загрузка glTF-мешей (этап 7, ассеты): позиции + нормали + индексы →
//! [`CpuMesh`]. Минимум для статичной геометрии — UV и текстуры следующая
//! ступень ассет-пайплайна. Крейт `gltf` читает документ и бинарные буферы
//! (.bin и data:-URI), конверсия в формат движка — здесь.
//!
//! Отсутствующие нормали генерируются плоскими (по треугольникам, вершины
//! дублируются) — flat-shading, честный фолбэк для нетекстурированных моделей.

use graphon_render::mesh::CpuMesh;

/// Декодирование PNG в RGBA8 (текстуры материалов, этап 7b). Кодеков —
/// минимум: PNG покрывает ассеты движка, JPG/базовые URI — позже.
pub fn load_png_rgba(path: &str) -> Result<(Vec<u8>, u32, u32), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("текстура {path}: {e}"))?;
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
    let mut reader = decoder.read_info().map_err(|e| format!("текстура {path}: {e}"))?;
    let mut buf = vec![0; reader.output_buffer_size().expect("размер буфера PNG")];
    let info = reader.next_frame(&mut buf).map_err(|e| format!("текстура {path}: {e}"))?;
    let (w, h) = (info.width, info.height);
    let bytes = &buf[..info.buffer_size()];
    match info.color_type {
        png::ColorType::Rgba if info.bit_depth == png::BitDepth::Eight => {
            Ok((bytes.to_vec(), w, h))
        }
        _ => Err(format!(
            "текстура {path}: нужен RGBA8, получен {:?}/{:?}",
            info.color_type, info.bit_depth
        )),
    }
}

/// Загрузка по сценовой ссылке "file:путь#имя". Возвращает (имя для
/// библиотеки — полная ссылка, геометрия): round-trip сохранения сцены
/// стабильный, имя в библиотеке = ключ в RON.
pub fn load_gltf_ref(r#ref: &str) -> Result<(String, CpuMesh), String> {
    let rest = r#ref.strip_prefix("file:").ok_or_else(|| format!("«{}»: не file-ссылка", r#ref))?;
    let (path, name) = match rest.split_once('#') {
        Some((p, n)) => (p, Some(n)),
        None => (rest, None),
    };
    let cpu = load_gltf_mesh(path, name)?;
    Ok((r#ref.to_string(), cpu))
}

/// Загрузка меша из glTF-файла. `name = None` — первый меш файла.
pub fn load_gltf_mesh(path: &str, name: Option<&str>) -> Result<CpuMesh, String> {
    let (document, buffers, _images) = gltf::import(path).map_err(|e| format!("glTF {path}: {e}"))?;
    let meshes: Vec<_> = document.meshes().collect();
    let mesh = match name {
        Some(n) => meshes
            .iter()
            .find(|m| m.name() == Some(n))
            .ok_or_else(|| format!("glTF {path}: меш «{n}» не найден"))?,
        None => meshes.first().ok_or_else(|| format!("glTF {path}: мешей нет"))?,
    };

    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut has_normals = true;
    for primitive in mesh.primitives() {
        let reader = primitive.reader(|buffer| buffers.get(buffer.index()).map(|d| d.0.as_slice()));
        let base = positions.len() as u32;
        let prim_positions: Vec<[f32; 3]> = reader
            .read_positions()
            .ok_or_else(|| format!("glTF {path}: примитив без позиций"))?
            .collect();
        positions.extend(prim_positions.iter().copied());
        match reader.read_normals() {
            Some(n) => normals.extend(n),
            None => {
                has_normals = false;
                normals.extend(std::iter::repeat([0.0, 1.0, 0.0]).take(prim_positions.len()));
            }
        }
        // UV: TEXCOORD_0; отсутствие — (0,0) (текстура стянется в точку).
        match reader.read_tex_coords(0) {
            Some(t) => uvs.extend(t.into_f32()),
            None => uvs.extend(std::iter::repeat([0.0, 0.0]).take(prim_positions.len())),
        }
        match reader.read_indices() {
            Some(idx) => indices.extend(idx.into_u32().map(|i| i + base)),
            None => indices.extend(base..base + prim_positions.len() as u32),
        }
    }
    if positions.is_empty() || indices.is_empty() {
        return Err(format!("glTF {path}: пустая геометрия"));
    }

    let mut cpu = CpuMesh {
        vertices: positions
            .iter()
            .zip(&normals)
            .zip(&uvs)
            .map(|((p, n), t)| [p[0], p[1], p[2], n[0], n[1], n[2], t[0], t[1]])
            .collect(),
        indices,
    };
    if !has_normals {
        cpu = flat_shade(&cpu);
    }
    Ok(cpu)
}

/// Плоские нормали: вершины дублируются по треугольникам, нормаль = нормаль
/// грани. Используется, когда в файле нормалей нет. UV переносятся с
/// исходных вершин.
fn flat_shade(cpu: &CpuMesh) -> CpuMesh {
    let mut vertices = Vec::with_capacity(cpu.indices.len());
    let mut indices = Vec::with_capacity(cpu.indices.len());
    for tri in cpu.indices.chunks_exact(3) {
        let a = cpu.vertices[tri[0] as usize];
        let b = cpu.vertices[tri[1] as usize];
        let c = cpu.vertices[tri[2] as usize];
        let e1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let e2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let mut n = [
            e1[1] * e2[2] - e1[2] * e2[1],
            e1[2] * e2[0] - e1[0] * e2[2],
            e1[0] * e2[1] - e1[1] * e2[0],
        ];
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-9);
        n = [n[0] / len, n[1] / len, n[2] / len];
        let base = vertices.len() as u32;
        for v in [a, b, c] {
            vertices.push([v[0], v[1], v[2], n[0], n[1], n[2], v[6], v[7]]);
        }
        indices.extend_from_slice(&[base, base + 1, base + 2]);
    }
    CpuMesh { vertices, indices }
}

#[cfg(test)]
mod tests {
    use super::*;
    use graphon_render::mesh::MeshLibrary;
    use std::path::Path;

    /// Путь до ассета от корня репозитория (CWD тестов = crates/graphon_app).
    fn repo_path(rel: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join(rel)
    }

    /// Тестовый ассет (генерируется бином glbin): октаэдр с плоскими
    /// нормалями — 24 вершины / 8 граней / 24 индекса, bounds вокруг центра.
    #[test]
    fn crystal_gltf_loads() {
        let path = repo_path("assets/meshes/crystal.gltf");
        let cpu = load_gltf_mesh(
            path.to_str().unwrap(),
            Some("Crystal"),
        )
        .expect("кристалл грузится");
        assert_eq!(cpu.indices.len(), 24, "8 граней × 3");
        assert_eq!(cpu.vertices.len(), 24, "плоское затенение дублирует вершины");
        assert!(cpu
            .vertices
            .iter()
            .all(|v| v.iter().all(|c| c.is_finite())));
        // Нормали единичные.
        for v in &cpu.vertices {
            let len = (v[3] * v[3] + v[4] * v[4] + v[5] * v[5]).sqrt();
            assert!((len - 1.0).abs() < 1e-4, "нормаль {len}");
        }
        // Границы библиотеки считаются от геометрии (radius ≈ полудиагональ).
        let mut lib = MeshLibrary::procedural();
        let id = lib.push("crystal".into(), cpu);
        let asset = lib.asset(id);
        assert!(asset.bounds_radius > 0.9 && asset.bounds_radius < 1.1, "{}", asset.bounds_radius);
        // Явное имя опционально: без "#имя" берётся первый меш файла.
        let cpu_first = load_gltf_mesh(path.to_str().unwrap(), None).expect("первый меш");
        assert_eq!(cpu_first.indices.len(), 24);
    }
}
