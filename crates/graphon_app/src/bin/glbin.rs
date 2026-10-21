//! Генератор glTF-ассетов (этап 7): пишет октаэдр-«кристалл» — плоские
//! нормали, юнит-размер (радиус описывающей сферы ≈ 1). Запись минимальная:
//! один меш, один примитив, буфер отдельным .bin (без base64). Запускать
//! из корня репозитория; аргумент — имя выходного файла без расширения.
//!
//! Это живой пример формата для будущих ассетов: assets/meshes/crystal.gltf.

use std::io::Write;

struct Vertex {
    pos: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
}

/// Октаэдр радиуса 1: 6 вершин-вершин осей, 8 граней, плоское затенение.
fn octahedron() -> (Vec<Vertex>, Vec<u32>) {
    let axis: [[f32; 3]; 6] = [
        [1.0, 0.0, 0.0],
        [-1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, -1.0, 0.0],
        [0.0, 0.0, 1.0],
        [0.0, 0.0, -1.0],
    ];
    // Грани: две пирамиды (верх/низ) по 4 треугольника, winding CCW снаружи.
    let faces: [[usize; 3]; 8] = [
        [0, 4, 2],
        [2, 4, 1],
        [1, 4, 3],
        [3, 4, 0],
        [2, 5, 0],
        [1, 5, 2],
        [3, 5, 1],
        [0, 5, 3],
    ];
    let mut vertices: Vec<Vertex> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    // UV треугольной грани: сетка текстуры натягивается на каждую грань.
    let face_uv: [[f32; 2]; 3] = [[0.0, 0.0], [1.0, 0.0], [0.5, 1.0]];
    for f in &faces {
        let (a, b, c) = (axis[f[0]], axis[f[1]], axis[f[2]]);
        let e1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let e2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let n = [
            e1[1] * e2[2] - e1[2] * e2[1],
            e1[2] * e2[0] - e1[0] * e2[2],
            e1[0] * e2[1] - e1[1] * e2[0],
        ];
        let len: f32 = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        let n = [n[0] / len, n[1] / len, n[2] / len];
        let base = vertices.len() as u32;
        for (p, uv) in [a, b, c].iter().zip(face_uv) {
            vertices.push(Vertex {
                pos: *p,
                normal: n,
                uv,
            });
        }
        indices.extend_from_slice(&[base, base + 1, base + 2]);
    }
    (vertices, indices)
}

fn le_f32(v: f32) -> [u8; 4] {
    v.to_bits().to_le_bytes()
}

fn le_u32(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

fn main() {
    let stem = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "assets/meshes/crystal".to_string());
    let (vertices, indices) = octahedron();

    // Буфер: [позиции f32×3][нормали f32×3][UV f32×2][индексы u32].
    let positions_off = 0u32;
    let positions_len = (vertices.len() * 12) as u32;
    let normals_off = positions_len;
    let normals_len = (vertices.len() * 12) as u32;
    let uvs_off = normals_off + normals_len;
    let uvs_len = (vertices.len() * 8) as u32;
    let indices_off = uvs_off + uvs_len;
    let indices_len = (indices.len() * 4) as u32;
    let bin_len = indices_off + indices_len;

    let mut bin = Vec::with_capacity(bin_len as usize);
    for v in &vertices {
        bin.extend_from_slice(&le_f32(v.pos[0]));
        bin.extend_from_slice(&le_f32(v.pos[1]));
        bin.extend_from_slice(&le_f32(v.pos[2]));
    }
    for v in &vertices {
        bin.extend_from_slice(&le_f32(v.normal[0]));
        bin.extend_from_slice(&le_f32(v.normal[1]));
        bin.extend_from_slice(&le_f32(v.normal[2]));
    }
    for v in &vertices {
        bin.extend_from_slice(&le_f32(v.uv[0]));
        bin.extend_from_slice(&le_f32(v.uv[1]));
    }
    for i in &indices {
        bin.extend_from_slice(&le_u32(*i));
    }

    // min/max позиций — обязательны для accessor POSITION.
    let mut min = [f32::MAX; 3];
    let mut max = [f32::MIN; 3];
    for v in &vertices {
        for a in 0..3 {
            min[a] = min[a].min(v.pos[a]);
            max[a] = max[a].max(v.pos[a]);
        }
    }
    // URI буфера резолвится ОТНОСИТЕЛЬНО каталога .gltf — только имя файла.
    let bin_name = std::path::Path::new(&stem)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "mesh.bin".into());
    let json = format!(
        r#"{{
  "asset": {{ "version": "2.0", "generator": "graphon glbin" }},
  "scene": 0,
  "scenes": [{{ "nodes": [0] }}],
  "nodes": [{{ "mesh": 0, "name": "Crystal" }}],
  "meshes": [{{ "name": "Crystal", "primitives": [{{ "attributes": {{ "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 }}, "indices": 3, "mode": 4 }}] }}],
  "buffers": [{{ "uri": "{bin_name}.bin", "byteLength": {bin_len} }}],
  "bufferViews": [
    {{ "buffer": 0, "byteOffset": {positions_off}, "byteLength": {positions_len}, "target": 34962 }},
    {{ "buffer": 0, "byteOffset": {normals_off}, "byteLength": {normals_len}, "target": 34962 }},
    {{ "buffer": 0, "byteOffset": {uvs_off}, "byteLength": {uvs_len}, "target": 34962 }},
    {{ "buffer": 0, "byteOffset": {indices_off}, "byteLength": {indices_len}, "target": 34963 }}
  ],
  "accessors": [
    {{ "bufferView": 0, "componentType": 5126, "count": {vcount}, "type": "VEC3", "min": [{min0:.4}, {min1:.4}, {min2:.4}], "max": [{max0:.4}, {max1:.4}, {max2:.4}] }},
    {{ "bufferView": 1, "componentType": 5126, "count": {vcount}, "type": "VEC3" }},
    {{ "bufferView": 2, "componentType": 5126, "count": {vcount}, "type": "VEC2" }},
    {{ "bufferView": 3, "componentType": 5125, "count": {icount}, "type": "SCALAR" }}
  ]
}}
"#,
        vcount = vertices.len(),
        icount = indices.len(),
        min0 = min[0],
        min1 = min[1],
        min2 = min[2],
        max0 = max[0],
        max1 = max[1],
        max2 = max[2],
    );

    if let Some(dir) = std::path::Path::new(&stem).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(format!("{stem}.gltf"), json).expect("запись gltf");
    std::fs::File::create(format!("{stem}.bin"))
        .and_then(|mut f| f.write_all(&bin))
        .expect("запись bin");
    println!(
        "кристалл записан: {stem}.gltf + .bin ({} вершин, {} индексов, буфер {bin_len} Б)",
        vertices.len(),
        indices.len()
    );

    // Тестовая альбедо-текстура: янтарно-белая сетка 8×8, 512² RGBA8.
    // Путь фиксированный (assets/textures/grid.png) — сцена ссылается на него.
    let (tw, th) = (512u32, 512u32);
    let cell = tw / 8;
    let mut tex = Vec::with_capacity((tw * th * 4) as usize);
    for y in 0..th {
        for x in 0..tw {
            let k = ((x / cell) + (y / cell)) % 2;
            // sRGB-байты: текстурный слой sRGB-формата, сэмпл — линейный.
            let px = if k == 0 {
                [230, 184, 115, 255]
            } else {
                [250, 245, 235, 255]
            };
            tex.extend_from_slice(&px);
        }
    }
    let tex_path = "assets/textures/grid.png";
    let _ = std::fs::create_dir_all(std::path::Path::new(tex_path).parent().unwrap());
    let file = std::fs::File::create(tex_path).expect("создать текстуру");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), tw, th);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .expect("png header")
        .write_image_data(&tex)
        .expect("png данные");
    println!("текстура записана: {tex_path} ({tw}×{th})");
}
