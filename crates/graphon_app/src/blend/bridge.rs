//! Headless half of scripts/graphon_blender.py. The editor owns the GEM codec.
//! All levels travel in GEM order. Never write to the source here.
use graphon_render::gem::{self, GemLodSource, GemMesh, GemSkinSource};
use graphon_render::mesh::{compute_tangents, CpuMesh, MeshSurface, MorphTargets};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;

type Delta = (u32, [f32; 3]);

#[derive(Serialize, Deserialize)]
struct Shape {
    name: String,
    positions: Vec<Delta>,
    normals: Vec<Delta>,
    tangents: Vec<Delta>,
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Bone {
    name: String,
    parent: i32,
    bind: [f32; 16],
}

// One JSON line, then for each level its vertices (16 floats) and indices
// (u32), then joints and weights (4 u32 and 4 f32) if a skinned LOD0 was sent.
#[derive(Serialize, Deserialize)]
struct Level {
    vertices: usize,
    indices: usize,
    surfaces: Vec<(String, u32)>,
}

#[derive(Serialize, Deserialize)]
struct Header {
    name: String,
    // On the return trip null keeps unedited geometry from the original.
    levels: Vec<Option<Level>>,
    skeleton: Option<String>,
    bones: Vec<Bone>,
    shapes: Vec<Shape>,
}

fn append_level(
    payload: &mut Vec<u8>,
    vertices: Vec<[f32; 16]>,
    indices: Vec<u32>,
    surfaces: Vec<MeshSurface>,
) -> Level {
    let level = Level {
        vertices: vertices.len(),
        indices: indices.len(),
        surfaces: surfaces
            .into_iter()
            .map(|s| (s.name, s.index_count))
            .collect(),
    };
    payload.extend(vertices.into_iter().flatten().flat_map(f32::to_le_bytes));
    payload.extend(indices.into_iter().flat_map(u32::to_le_bytes));
    level
}

fn bones(path: &Path, mesh: &GemMesh) -> Result<Vec<Bone>, String> {
    let Some(skin) = &mesh.skin else {
        return Ok(Vec::new());
    };
    let file = path.with_file_name(&skin.skeleton_path);
    let (rig, _) = gem::read_skeleton(&file)?;
    let mut result = Vec::new();
    for i in 0..rig.num_joints() {
        let bind = rig.inverse_binds[i].inverse();
        if !bind.is_finite() {
            return Err(format!("Некорректная bind-матрица кости {}", rig.names[i]));
        }
        result.push(Bone {
            name: rig.names[i].clone(),
            parent: rig.parents[i],
            bind: bind.to_cols_array(),
        });
    }
    if result.is_empty() {
        return Err("Скелет без костей".into());
    }
    Ok(result)
}

fn decode(path: &Path) -> Result<Vec<u8>, String> {
    let mesh = gem::read_mesh(path)?;
    let bones = bones(path, &mesh)?;
    let mut shapes = Vec::new();
    if let Some(m) = mesh.morphs {
        for (i, name) in m.names.into_iter().enumerate() {
            shapes.push(Shape {
                name,
                positions: m.deltas.get(i).cloned().unwrap_or_default(),
                normals: m.normal_deltas.get(i).cloned().unwrap_or_default(),
                tangents: m.tangent_deltas.get(i).cloned().unwrap_or_default(),
            });
        }
    }
    let mut payload = Vec::new();
    let mut levels = vec![Some(append_level(
        &mut payload,
        mesh.cpu.vertices,
        mesh.cpu.indices,
        mesh.surfaces,
    ))];
    for lod in mesh.lods {
        levels.push(Some(append_level(
            &mut payload,
            lod.vertices,
            lod.indices,
            lod.surfaces,
        )));
    }
    let header = Header {
        name: mesh.name,
        levels,
        skeleton: mesh.skin.as_ref().map(|s| s.skeleton_path.clone()),
        bones,
        shapes,
    };
    let mut bytes = gltf::json::serialize::to_vec(&header).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    bytes.append(&mut payload);
    if let Some(skin) = mesh.skin {
        bytes.extend(skin.joints.into_iter().flatten().flat_map(u32::to_le_bytes));
        bytes.extend(
            skin.weights
                .into_iter()
                .flatten()
                .flat_map(f32::to_le_bytes),
        );
    }
    Ok(bytes)
}

fn rows<const N: usize>(data: &mut &[u8], count: usize) -> Result<Vec<[u32; N]>, String> {
    let size = count.checked_mul(N * 4).ok_or("Слишком большой меш")?;
    let (bytes, tail) = data.split_at_checked(size).ok_or("Обменный файл обрезан")?;
    *data = tail;
    Ok(bytes
        .chunks_exact(N * 4)
        .map(|row| {
            std::array::from_fn(|i| u32::from_le_bytes(row[i * 4..i * 4 + 4].try_into().unwrap()))
        })
        .collect())
}

fn floats<const N: usize>(data: &mut &[u8], count: usize) -> Result<Vec<[f32; N]>, String> {
    rows::<N>(data, count)?
        .into_iter()
        .map(|row| {
            let values = row.map(f32::from_bits);
            if values.iter().all(|v| v.is_finite()) {
                Ok(values)
            } else {
                Err("В данных меша есть NaN или бесконечность".into())
            }
        })
        .collect()
}

fn read_level(level: Level, data: &mut &[u8]) -> Result<(CpuMesh, Vec<MeshSurface>), String> {
    if level.vertices == 0 || level.indices == 0 || !level.indices.is_multiple_of(3) {
        return Err("Нужен меш с треугольниками".into());
    }
    let mut cpu = CpuMesh {
        vertices: floats(data, level.vertices)?,
        indices: rows::<1>(data, level.indices)?
            .into_iter()
            .flatten()
            .collect(),
    };
    if cpu.indices.iter().any(|&i| i as usize >= level.vertices) {
        return Err("Индекс за границами меша".into());
    }
    let mut surfaces = Vec::new();
    let mut first_index: u32 = 0;
    for (name, index_count) in level.surfaces {
        if !index_count.is_multiple_of(3) {
            return Err("Поверхность разрывает треугольник".into());
        }
        surfaces.push(MeshSurface {
            name,
            first_index,
            index_count,
        });
        first_index = first_index
            .checked_add(index_count)
            .ok_or("Слишком много индексов")?;
    }
    if !surfaces.is_empty() && first_index as usize != level.indices {
        return Err("Диапазоны поверхностей не покрывают меш".into());
    }
    compute_tangents(&mut cpu.vertices, &cpu.indices);
    Ok((cpu, surfaces))
}

fn encode(path: &Path, data: &[u8]) -> Result<Vec<u8>, String> {
    let original = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mesh = gem::read_mesh_bytes(&original)?;
    let end = data
        .iter()
        .position(|&b| b == b'\n')
        .ok_or("Нет заголовка")?;
    let header: Header =
        gltf::json::deserialize::from_slice(&data[..end]).map_err(|e| e.to_string())?;
    let mut data = &data[end + 1..];
    if mesh.name != header.name || bones(path, &mesh)? != header.bones {
        return Err("Имя меша или скелет изменились. Откройте ассет заново".into());
    }
    if header.levels.len() != mesh.lods.len() + 1 {
        return Err("Число уровней LOD изменилось. Восстановите исходные уровни".into());
    }
    let keep_base = header.levels[0].is_none();
    let mut incoming = header.levels.into_iter();
    let (cpu, surfaces) = match incoming.next().flatten() {
        Some(base) => read_level(base, &mut data).map_err(|e| format!("LOD0: {e}"))?,
        None => (mesh.cpu, mesh.surfaces),
    };
    let mut levels = Vec::new();
    for (i, (level, old)) in incoming.zip(mesh.lods).enumerate() {
        let geometry = match level {
            Some(level) => {
                read_level(level, &mut data).map_err(|e| format!("LOD{}: {e}", i + 1))?
            }
            None => (
                CpuMesh {
                    vertices: old.vertices,
                    indices: old.indices,
                },
                old.surfaces,
            ),
        };
        levels.push(geometry);
    }
    let lods: Vec<_> = levels
        .iter()
        .map(|(cpu, surfaces)| GemLodSource { cpu, surfaces })
        .collect();
    if keep_base {
        if !data.is_empty() {
            return Err("Лишние данные в обменном файле".into());
        }
        let bytes = gem::replace_mesh_lods(&original, &lods)?;
        gem::read_mesh_bytes(&bytes)?;
        return Ok(bytes);
    }
    let mut morphs = MorphTargets::default();
    for shape in header.shapes {
        if shape
            .positions
            .iter()
            .chain(&shape.normals)
            .chain(&shape.tangents)
            .any(|(_, v)| !v.iter().all(|x| x.is_finite()))
        {
            return Err("Некорректная дельта морфа".into());
        }
        morphs.names.push(shape.name);
        morphs.deltas.push(shape.positions);
        morphs.normal_deltas.push(shape.normals);
        morphs.tangent_deltas.push(shape.tangents);
    }
    let (joints, weights);
    let skin = if let Some(original) = mesh.skin {
        joints = rows::<4>(&mut data, cpu.vertices.len())?;
        weights = floats::<4>(&mut data, cpu.vertices.len())?;
        if joints
            .iter()
            .flatten()
            .any(|&j| j as usize >= header.bones.len())
            || weights
                .iter()
                .any(|w| w.iter().any(|v| *v < 0.) || (w.iter().sum::<f32>() - 1.).abs() > 0.001)
        {
            return Err("Некорректные индексы костей или веса".into());
        }
        Some(GemSkinSource {
            joints: &joints,
            weights: &weights,
            skeleton_uid: original.skeleton_uid,
            skeleton_path: original.skeleton_path,
        })
    } else {
        None
    };
    if !data.is_empty() {
        return Err("Лишние данные в обменном файле".into());
    }
    let bytes = gem::write_mesh_bytes_full(
        &mesh.name,
        &cpu,
        &surfaces,
        &lods,
        skin.as_ref(),
        (!morphs.names.is_empty()).then_some(&morphs),
        &mesh.cols,
    )?;
    gem::read_mesh_bytes(&bytes)?;
    Ok(bytes)
}

fn validate_gltf(path: &Path) -> Result<(), String> {
    let src = crate::gltf::open_gltf_source(path)?;
    let label = path.to_string_lossy();
    if src.document.meshes().len() == 0 {
        return Err("В экспортированном файле нет мешей".into());
    }
    for mesh in src.document.meshes() {
        let name = mesh
            .name()
            .map_or_else(|| format!("mesh_{}", mesh.index()), String::from);
        let skinned = src.document.nodes().any(|node| {
            node.skin().is_some() && node.mesh().is_some_and(|m| m.index() == mesh.index())
        });
        if skinned {
            crate::gltf::extract_skin_from(&src, &label, Some(&name))?;
        } else {
            crate::gltf::extract_mesh_from(&src, &label, Some(&name))?;
        }
    }
    Ok(())
}

/// Called before opening the window or redirecting stderr to the editor console.
pub fn run(action: &str, source: &Path, dir: &Path) -> Result<(), String> {
    let exchange = dir.join("mesh.bin");
    let (output, bytes) = match action {
        "validate" => return validate_gltf(source),
        "decode" => (exchange, decode(source)?),
        "encode" => (
            dir.join("result.gem"),
            encode(source, &std::fs::read(exchange).map_err(|e| e.to_string())?)?,
        ),
        _ => return Err("Неизвестная команда Blender".into()),
    };
    std::fs::File::create_new(output)
        .and_then(|mut file| file.write_all(&bytes))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn blender_four_lods_preserve_order_surfaces_and_collision() {
        let dir = std::env::temp_dir().join(format!("ge_blender_lods_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Куб.gem");
        let cube = graphon_render::mesh::cube();
        let surfaces = [MeshSurface {
            name: "Металл".into(),
            first_index: 0,
            index_count: cube.indices.len() as u32,
        }];
        let lods: Vec<_> = (1..4)
            .map(|_| GemLodSource {
                cpu: &cube,
                surfaces: &surfaces,
            })
            .collect();
        let cols = [gem::CollisionShape::Sphere {
            center: [0.; 3],
            radius: 1.,
        }];
        gem::write_mesh_full(&path, "Куб", &cube, &surfaces, &lods, None, None, &cols).unwrap();

        let data = decode(&path).unwrap();
        let end = data.iter().position(|&b| b == b'\n').unwrap();
        let mut h: Header = gltf::json::deserialize::from_slice(&data[..end]).unwrap();
        assert_eq!(h.levels.len(), 4);
        let stride = cube.vertices.len() * 64 + cube.indices.len() * 4;
        let mut changed = data[end + 1..].to_vec();
        for (i, chunk) in changed.chunks_exact_mut(stride).enumerate() {
            chunk[..4].copy_from_slice(&(10.0 + i as f32).to_le_bytes());
        }
        let packet = |h: &Header, body: &[u8]| {
            let mut out = gltf::json::serialize::to_vec(h).unwrap();
            out.push(b'\n');
            out.extend_from_slice(body);
            out
        };
        let edited = gem::read_mesh_bytes(&encode(&path, &packet(&h, &changed)).unwrap()).unwrap();
        assert_eq!(edited.cpu.vertices[0][0], 10.0);
        assert_eq!(edited.cols, cols);
        assert_eq!(edited.lods.len(), 3);
        for (i, lod) in edited.lods.iter().enumerate() {
            assert_eq!(lod.vertices[0][0], 11.0 + i as f32);
            assert_eq!(lod.surfaces, surfaces);
            assert_eq!(lod.indices, cube.indices);
        }
        // Only LOD2 was edited. Other levels must survive without re-tangenting.
        h.levels[0] = None;
        h.levels[1] = None;
        h.levels[3] = None;
        let body = &mut changed[2 * stride..3 * stride];
        let edited = gem::read_mesh_bytes(&encode(&path, &packet(&h, body)).unwrap()).unwrap();
        assert_eq!(edited.lods[0].vertices, cube.vertices);
        assert_eq!(edited.lods[1].vertices[0][0], 12.0);
        assert_eq!(edited.lods[2].vertices, cube.vertices);
        body[stride - 4..].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(encode(&path, &packet(&h, body))
            .unwrap_err()
            .contains("LOD2"));
        h.levels.pop();
        assert!(encode(&path, &packet(&h, body))
            .unwrap_err()
            .contains("Число уровней"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn blender_exchange_preserves_skin_surfaces_and_morphs() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/meshes");
        let dir = std::env::temp_dir().join(format!("ge_blender_exchange_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for file in ["fox.glb", "morph_quad.gltf", "two_prims.gltf"] {
            let source = root.join(file);
            validate_gltf(&source).unwrap();
            let items = crate::gem_convert::export_source_gems(&source, &dir.join(file)).unwrap();
            let path = &items[0].path;
            let original = fs::read(path).unwrap();
            let before = gem::read_mesh(path).unwrap();
            let mut data = decode(path).unwrap();
            let offset = data.iter().position(|&b| b == b'\n').unwrap() + 1;
            // An edit to a secondary LOD must not rewrite skin, morphs or base vertices.
            let mut header: Header =
                gltf::json::deserialize::from_slice(&data[..offset - 1]).unwrap();
            let mut lod = graphon_render::mesh::cube();
            let multi = gem::replace_mesh_lods(
                &original,
                &[GemLodSource {
                    cpu: &lod,
                    surfaces: &[],
                }],
            )
            .unwrap();
            fs::write(path, multi).unwrap();
            lod.vertices[0][0] = 9.0;
            let mut body = Vec::new();
            let level = append_level(&mut body, lod.vertices, lod.indices, vec![]);
            header.levels = vec![None, Some(level)];
            let mut packet = gltf::json::serialize::to_vec(&header).unwrap();
            packet.push(b'\n');
            packet.extend(body);
            let edited = encode(path, &packet).unwrap();
            assert_eq!(
                gem::read_mesh_bytes(&edited).unwrap().lods[0].vertices[0][0],
                9.
            );
            assert_eq!(gem::replace_mesh_lods(&edited, &[]).unwrap(), original);
            fs::write(path, &original).unwrap();
            data[offset..offset + 4].copy_from_slice(&12.5_f32.to_le_bytes());
            let bytes = encode(path, &data).unwrap();
            let after = gem::read_mesh_bytes(&bytes).unwrap();
            assert_eq!(after.name, before.name);
            assert_eq!(after.cpu.vertices[0][0], 12.5);
            assert_eq!(after.surfaces, before.surfaces);
            assert_eq!(after.cpu.indices, before.cpu.indices);
            assert!(after.bvh.is_some());
            if file == "fox.glb" {
                let skin = after.skin.unwrap();
                let old = before.skin.unwrap();
                assert_eq!(skin.skeleton_path, old.skeleton_path);
                assert_eq!(skin.weights, old.weights);
                assert_eq!(skin.joints, old.joints);
                data.truncate(data.len() - 16);
                data.extend([0u8; 16]);
                assert!(encode(path, &data).is_err());
            } else if file == "morph_quad.gltf" {
                assert_eq!(before.morphs.unwrap().deltas, after.morphs.unwrap().deltas);
            } else {
                assert_eq!(after.surfaces.len(), 2);
            }
            assert!(encode(path, &data[..data.len() - 1]).is_err());
            data[offset..offset + 4].copy_from_slice(&f32::NAN.to_le_bytes());
            assert!(encode(path, &data).is_err());
            assert_eq!(fs::read(path).unwrap(), original);
            let uid = crate::asset_ids::ensure_uid(path, crate::asset_ids::MetaKind::Mesh).unwrap();
            let rel = path.to_string_lossy().replace('\\', "/");
            let key = format!("file:{rel}");
            let mut world = crate::world::World::new();
            crate::world::ensure_file_mesh(std::sync::Arc::make_mut(&mut world.meshes), &key);
            let id = world.meshes.id_of(&key).unwrap();
            fs::write(path, bytes).unwrap();
            world.reimport_asset_in(&dir, &rel).unwrap();
            assert_eq!(world.meshes.id_of(&key), Some(id));
            assert_eq!(world.meshes.asset(id).cpu.vertices[0][0], 12.5);
            assert_eq!(crate::asset_ids::read_meta(path).unwrap().uid, uid);
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
