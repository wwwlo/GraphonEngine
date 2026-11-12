//! Импортёр SpeedTree raw XML: «Export Mesh → Raw XML» из SpeedTree Modeler
//! (корневой тег `<SpeedTreeRaw>`) → первоклассные `.gem` + `.gmat` + `.gtex`.
//! Лицензия IDV нужна только на сам Modeler: формат самодостаточен (геометрия,
//! UV, тангенты/бинормали, вершинные цвета, LOD-дерево, материалы с картами),
//! рантайм-SDK не требуется.
//!
//! Координаты SpeedTree — Y-up праворукая, но в **футах** (raw-экспорт не
//! несёт единиц; фут — родная единица SpeedTree: тот же масштаб у референс-
//! силуэта роста в вьюпорте Modeler). Позиции конвертируем ×0.3048 в метры;
//! направления (нормали/тангенты) и UV — без изменений. Blender-маппинг
//! (x,z,−y) НЕ применяется.
//!
//! Ветер (секция `<Wind>` + веса `WindBranch/WindLeaf/WindAnchor` по вершинам)
//! в v1 не конвертируется — парсер их пропускает. Этап ветра: новый блок `.gem`
//! с весами + bump CONV_GEM_VERSION + граф ветра (см. grass_wind.gsg).
//!
//! Модель интеграции — как у `.blend`: `.xml`-источник скрыт из браузера,
//! виден его нативный экспорт `.gem`; импорт срабатывает на дроп/диалог
//! и на событии вотчера (реимпорт).

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use graphon_render::gem::{self, GemLodSource};
use graphon_render::mesh::{compute_tangents, CpuMesh, MeshSurface, VERTEX_COLOR_WHITE};
use quick_xml::events::Event;
use quick_xml::Reader;

use crate::asset_ids::{self, MetaKind};
use crate::graphon_material::GraphonMaterial;
use crate::scene::GesRef;
use crate::texture_import::{self, TexPreset, TextureSettings};

/// Итоги импорта — для лога/тоста вызывающей стороны.
#[derive(Debug)]
pub struct ImportStats {
    /// Путь `.gem` относительно корня ассетов (для ключей библиотеки `file:`).
    pub gem_rel: String,
    pub lods: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub textures: Vec<String>,
    pub materials: Vec<String>,
}

// ─── Промежуточное представление ────────────────────────────────────────────

/// Raw XML хранит позиции в футах (единицы в файле не объявлены; фут —
/// родная единица SpeedTree), движок работает в метрах.
const FEET_TO_METERS: f32 = 0.3048;

#[derive(Debug)]
struct RawMaterial {
    id: u64,
    name: String,
    maps: Vec<(u32, String)>, // Index → файл (0=color, 1=normal, 2=extra, 3=subsurface)
}

/// Один блок `<Triangles Material=…>` = одна поверхность (draw call).
#[derive(Debug)]
struct RawTris {
    material: u64,
    point_indices: Vec<u32>,
    vertex_indices: Vec<u32>,
}

/// Меш-объект (наследник узла `LODk` или корневой): точки + вершины + треугольники.
#[derive(Debug)]
struct RawMesh {
    order: usize,
    points: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    tangents: Vec<[f32; 3]>,
    binormals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    colors: Vec<[f32; 4]>,
    tris: Vec<RawTris>,
}

#[derive(Debug)]
struct RawLod {
    meshes: Vec<RawMesh>,
}

// ─── Парсер ─────────────────────────────────────────────────────────────────

fn f32s(s: &str) -> Result<Vec<f32>, String> {
    s.split_whitespace()
        .map(|t| {
            t.parse::<f32>()
                .map_err(|_| format!("speedtree: не число в списке: {t:?}"))
        })
        .collect()
}

fn u32s(s: &str) -> Result<Vec<u32>, String> {
    s.split_whitespace()
        .map(|t| {
            t.parse::<u32>()
                .map_err(|_| format!("speedtree: не индекс в списке: {t:?}"))
        })
        .collect()
}

fn attr_u64(e: &quick_xml::events::BytesStart, key: &[u8]) -> Option<u64> {
    e.attributes()
        .flatten()
        .find(|a| a.key.as_ref() == key)
        .and_then(|a| String::from_utf8_lossy(&a.value).parse().ok())
}

fn attr_string(e: &quick_xml::events::BytesStart, key: &[u8]) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.as_ref() == key)
        .map(|a| String::from_utf8_lossy(&a.value).into_owned())
}

/// Секции объекта: Points (позиции), Vertices (атрибуты), Triangles (кроны).
/// Списки идут группами по компонентам (X,Y,Z / NormalX..Z / TexcoordU,V /
/// VertexColorR..A) — компоненты складываем во временные буферы, в конец
/// группы (последний компонент) склеиваем в векторы.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    None,
    Points,
    Vertices,
    Triangles,
}

struct ObjBuilder {
    id: u64,
    parent: Option<u64>,
    name: String,
    points: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    tangents: Vec<[f32; 3]>,
    binormals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    colors: Vec<[f32; 4]>,
    tris: Vec<RawTris>,
    section: Section,
    tmp_a: Vec<f32>,
    tmp_b: Vec<f32>,
    tmp_c: Vec<f32>,
    tmp_d: Vec<f32>,
}

impl ObjBuilder {
    fn new(e: &quick_xml::events::BytesStart) -> Self {
        Self {
            id: attr_u64(e, b"ID").unwrap_or(0),
            parent: attr_u64(e, b"ParentID"),
            name: attr_string(e, b"Name").unwrap_or_default(),
            points: Vec::new(),
            normals: Vec::new(),
            tangents: Vec::new(),
            binormals: Vec::new(),
            uvs: Vec::new(),
            colors: Vec::new(),
            tris: Vec::new(),
            section: Section::None,
            tmp_a: Vec::new(),
            tmp_b: Vec::new(),
            tmp_c: Vec::new(),
            tmp_d: Vec::new(),
        }
    }

    fn is_geometry(&self) -> bool {
        !self.tris.is_empty() || !self.points.is_empty()
    }

    fn clear_tmps(&mut self) {
        self.tmp_a.clear();
        self.tmp_b.clear();
        self.tmp_c.clear();
        self.tmp_d.clear();
    }
}

/// Разобрать SpeedTree raw XML. Ошибка с понятным текстом на чужом XML.
pub fn parse_raw_xml(data: &[u8]) -> Result<(Vec<RawMaterial>, Vec<RawLod>), String> {
    let mut reader = Reader::from_reader(data);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut materials: Vec<RawMaterial> = Vec::new();
    let mut cur_mat: Option<RawMaterial> = None;
    let mut objects: Vec<ObjBuilder> = Vec::new();
    let mut containers: HashMap<u64, String> = HashMap::new(); // id → имя узла без геометрии
    let mut obj: Option<ObjBuilder> = None;
    let mut text = String::new();
    let mut wind_depth = 0usize; // содержимое <Wind> пропускаем (этап ветра)
    let mut seen_root = false;

    loop {
        match reader
            .read_event_into(&mut buf)
            .map_err(|e| format!("speedtree: XML: {e}"))?
        {
            Event::Start(e) => {
                let name = e.name().as_ref().to_vec();
                if !seen_root {
                    if name != b"SpeedTreeRaw" {
                        return Err(
                            "speedtree: корневой тег не <SpeedTreeRaw> — не raw-экспорт SpeedTree"
                                .into(),
                        );
                    }
                    seen_root = true;
                }
                match name.as_slice() {
                    b"Material" => {
                        cur_mat = Some(RawMaterial {
                            id: attr_u64(&e, b"ID").unwrap_or(0),
                            name: attr_string(&e, b"Name").unwrap_or_default(),
                            maps: Vec::new(),
                        });
                    }
                    b"Object" => obj = Some(ObjBuilder::new(&e)),
                    b"Points" => {
                        if let Some(o) = obj.as_mut() {
                            o.section = Section::Points;
                        }
                    }
                    b"Vertices" => {
                        if let Some(o) = obj.as_mut() {
                            o.section = Section::Vertices;
                        }
                    }
                    b"Triangles" => {
                        if let Some(o) = obj.as_mut() {
                            o.section = Section::Triangles;
                            o.tris.push(RawTris {
                                material: attr_u64(&e, b"Material").unwrap_or(0),
                                point_indices: Vec::new(),
                                vertex_indices: Vec::new(),
                            });
                        }
                    }
                    b"Wind" => wind_depth = 1,
                    _ => {
                        if wind_depth > 0 {
                            wind_depth += 1;
                        } else {
                            text.clear();
                        }
                    }
                }
            }
            Event::Empty(e) => {
                if !seen_root {
                    return Err(
                        "speedtree: корневой тег не <SpeedTreeRaw> — не raw-экспорт SpeedTree"
                            .into(),
                    );
                }
                match e.name().as_ref() {
                    b"Map" => {
                        if let Some(m) = cur_mat.as_mut() {
                            if let (Some(i), Some(f)) =
                                (attr_u64(&e, b"Index"), attr_string(&e, b"File"))
                            {
                                m.maps.push((i as u32, f));
                            }
                        }
                    }
                    b"Object" => {
                        // Контейнер без тела (узел LODk): запоминаем имя для
                        // резолва родителя меш-объектов.
                        let id = attr_u64(&e, b"ID").unwrap_or(0);
                        let n = attr_string(&e, b"Name").unwrap_or_default();
                        containers.insert(id, n);
                    }
                    _ => {}
                }
            }
            Event::Text(e) => {
                if wind_depth == 0 && obj.is_some() {
                    text.push_str(&String::from_utf8_lossy(e.as_ref()));
                }
            }
            Event::End(e) => {
                let name = e.name().as_ref().to_vec();
                if wind_depth > 0 {
                    wind_depth -= 1;
                } else {
                    match name.as_slice() {
                        b"Material" => {
                            if let Some(m) = cur_mat.take() {
                                materials.push(m);
                            }
                        }
                        b"Object" => {
                            if let Some(o) = obj.take() {
                                if o.is_geometry() {
                                    objects.push(o);
                                } else {
                                    containers.insert(o.id, o.name.clone());
                                }
                            }
                        }
                        b"X" | b"Y" | b"Z" | b"NormalX" | b"NormalY" | b"NormalZ" | b"TangentX"
                        | b"TangentY" | b"TangentZ" | b"BinormalX" | b"BinormalY"
                        | b"BinormalZ" | b"TexcoordU" | b"TexcoordV" | b"VertexColorR"
                        | b"VertexColorG" | b"VertexColorB" | b"VertexColorA" | b"PointIndices"
                        | b"VertexIndices" => {
                            if let Some(o) = obj.as_mut() {
                                flush_list(o, &name, &text)?;
                            }
                            text.clear();
                        }
                        _ => text.clear(),
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    if !seen_root {
        return Err("speedtree: пустой файл — не raw-экспорт SpeedTree".into());
    }
    Ok((materials, assemble_lods(objects, &containers)?))
}

/// Список чисел из накопленного текста — во временные буферы текущей группы;
/// последний компонент группы склеивает векторы.
fn flush_list(o: &mut ObjBuilder, tag: &[u8], text: &str) -> Result<(), String> {
    match (o.section, tag) {
        (Section::Points, b"X") => o.tmp_a = f32s(text)?,
        (Section::Points, b"Y") => o.tmp_b = f32s(text)?,
        (Section::Points, b"Z") => {
            o.tmp_c = f32s(text)?;
            // Футы → метры: масштабируем позиции на сборке (нормали/UV не трогаем).
            o.points = trios(&o.tmp_a, &o.tmp_b, &o.tmp_c, "точек")?
                .into_iter()
                .map(|[x, y, z]| [x * FEET_TO_METERS, y * FEET_TO_METERS, z * FEET_TO_METERS])
                .collect();
            o.clear_tmps();
        }
        (Section::Vertices, b"NormalX") => o.tmp_a = f32s(text)?,
        (Section::Vertices, b"NormalY") => o.tmp_b = f32s(text)?,
        (Section::Vertices, b"NormalZ") => {
            o.tmp_c = f32s(text)?;
            o.normals = trios(&o.tmp_a, &o.tmp_b, &o.tmp_c, "нормалей")?;
            o.clear_tmps();
        }
        (Section::Vertices, b"TangentX") => o.tmp_a = f32s(text)?,
        (Section::Vertices, b"TangentY") => o.tmp_b = f32s(text)?,
        (Section::Vertices, b"TangentZ") => {
            o.tmp_c = f32s(text)?;
            o.tangents = trios(&o.tmp_a, &o.tmp_b, &o.tmp_c, "тангентов")?;
            o.clear_tmps();
        }
        (Section::Vertices, b"BinormalX") => o.tmp_a = f32s(text)?,
        (Section::Vertices, b"BinormalY") => o.tmp_b = f32s(text)?,
        (Section::Vertices, b"BinormalZ") => {
            o.tmp_c = f32s(text)?;
            o.binormals = trios(&o.tmp_a, &o.tmp_b, &o.tmp_c, "бинормалей")?;
            o.clear_tmps();
        }
        (Section::Vertices, b"TexcoordU") => o.tmp_a = f32s(text)?,
        (Section::Vertices, b"TexcoordV") => {
            o.tmp_b = f32s(text)?;
            o.uvs = o
                .tmp_a
                .iter()
                .zip(&o.tmp_b)
                .map(|(&u, &v)| [u, v])
                .collect();
            o.clear_tmps();
        }
        (Section::Vertices, b"VertexColorR") => o.tmp_a = f32s(text)?,
        (Section::Vertices, b"VertexColorG") => o.tmp_b = f32s(text)?,
        (Section::Vertices, b"VertexColorB") => o.tmp_c = f32s(text)?,
        (Section::Vertices, b"VertexColorA") => {
            o.tmp_d = f32s(text)?;
            o.colors = o
                .tmp_a
                .iter()
                .zip(&o.tmp_b)
                .zip(&o.tmp_c)
                .zip(&o.tmp_d)
                .map(|(((&r, &g), &b), &a)| [r, g, b, a])
                .collect();
            o.clear_tmps();
        }
        (Section::Triangles, b"PointIndices") => {
            if let Some(t) = o.tris.last_mut() {
                t.point_indices = u32s(text)?;
            }
        }
        (Section::Triangles, b"VertexIndices") => {
            if let Some(t) = o.tris.last_mut() {
                t.vertex_indices = u32s(text)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn trios(xs: &[f32], ys: &[f32], zs: &[f32], what: &str) -> Result<Vec<[f32; 3]>, String> {
    if xs.len() != ys.len() || ys.len() != zs.len() {
        return Err(format!(
            "speedtree: рассинхрон списка {what}: {}/{}/{}",
            xs.len(),
            ys.len(),
            zs.len()
        ));
    }
    Ok(xs
        .iter()
        .zip(ys)
        .zip(zs)
        .map(|((&x, &y), &z)| [x, y, z])
        .collect())
}

/// Индекс LOD из имени `LOD<k>` (своего или контейнера-родителя).
fn lod_index_of(name: &str, parent: Option<&str>) -> Option<u32> {
    for n in [name, parent.unwrap_or("")] {
        if let Some(k) = n.strip_prefix("LOD") {
            if let Ok(i) = k.parse::<u32>() {
                return Some(i);
            }
        }
    }
    None
}

fn assemble_lods(
    objects: Vec<ObjBuilder>,
    containers: &HashMap<u64, String>,
) -> Result<Vec<RawLod>, String> {
    let mut buckets: BTreeMap<u32, Vec<RawMesh>> = BTreeMap::new();
    for (order, o) in objects.into_iter().enumerate() {
        let parent_name = o
            .parent
            .and_then(|p| containers.get(&p))
            .map(String::as_str);
        let idx = lod_index_of(&o.name, parent_name).unwrap_or(0);
        buckets.entry(idx).or_default().push(RawMesh {
            order,
            points: o.points,
            normals: o.normals,
            tangents: o.tangents,
            binormals: o.binormals,
            uvs: o.uvs,
            colors: o.colors,
            tris: o.tris,
        });
    }
    let mut lods = Vec::new();
    let mut expected = 0u32;
    for (idx, meshes) in buckets {
        if idx != expected {
            return Err(format!(
                "speedtree: пропущен LOD{expected} (в файле LOD{idx})"
            ));
        }
        expected += 1;
        lods.push(RawLod { meshes });
    }
    if lods.is_empty() {
        return Err("speedtree: в файле нет геометрии".into());
    }
    Ok(lods)
}

// ─── Конверсия геометрии ────────────────────────────────────────────────────

/// Вершина `[f32;16]` из авторских атрибутов: позиция — из точки,
/// тангент с w-знаком бинормали (конвенция MikkTSpace, как в шейдере GE:
/// `bitangent = w·cross(n,t)`; у SpeedTree `b = t×n`, поэтому у согласованных
/// данных w = −1 — знак всё равно берём из скалярного произведения).
fn make_vertex(mesh: &RawMesh, vi: usize, pi: usize) -> [f32; 16] {
    let pos = mesh.points.get(pi).copied().unwrap_or([0.0; 3]);
    let nrm = mesh.normals.get(vi).copied().unwrap_or([0.0, 1.0, 0.0]);
    let uv = mesh.uvs.get(vi).copied().unwrap_or([0.0; 2]);
    let color = mesh.colors.get(vi).copied().unwrap_or(VERTEX_COLOR_WHITE);
    let mut t = [1.0, 0.0, 0.0, 1.0];
    if let (Some(tan), Some(bn)) = (mesh.tangents.get(vi), mesh.binormals.get(vi)) {
        let ct = [
            nrm[1] * tan[2] - nrm[2] * tan[1],
            nrm[2] * tan[0] - nrm[0] * tan[2],
            nrm[0] * tan[1] - nrm[1] * tan[0],
        ];
        let d = ct[0] * bn[0] + ct[1] * bn[1] + ct[2] * bn[2];
        t = [tan[0], tan[1], tan[2], if d < 0.0 { -1.0 } else { 1.0 }];
    }
    [
        pos[0], pos[1], pos[2], nrm[0], nrm[1], nrm[2], uv[0], uv[1], t[0], t[1], t[2], t[3],
        color[0], color[1], color[2], color[3],
    ]
}

fn attr_len(mesh: &RawMesh) -> Result<usize, String> {
    let lists: [(&str, usize); 4] = [
        ("нормалей", mesh.normals.len()),
        ("тангентов", mesh.tangents.len()),
        ("бинормалей", mesh.binormals.len()),
        ("UV", mesh.uvs.len()),
    ];
    let n = lists.iter().map(|(_, l)| *l).max().unwrap_or(0);
    for (what, len) in lists {
        if len != 0 && len != n {
            return Err(format!(
                "speedtree: меш {}: {what} {len}, остальных {n}",
                mesh.order
            ));
        }
    }
    if !mesh.colors.is_empty() && mesh.colors.len() != n {
        return Err(format!(
            "speedtree: меш {}: цветов {}, атрибутов {n}",
            mesh.order,
            mesh.colors.len()
        ));
    }
    Ok(n)
}

/// Собрать вершины/индексы/поверхности одного меш-объекта. Вершина ссылается
/// на точку косвенно (пары `VertexIndices`/`PointIndices` крона); пары
/// (вершина, точка) дедуплицируются — сплитовые вершины с общей позицией, но
/// разными UV остаются раздельными. Границы поверхностей — по блокам
/// `<Triangles>` (каждый блок = один материал/draw call).
fn mesh_to_cpu(
    mesh: &RawMesh,
    mat_names: &HashMap<u64, String>,
) -> Result<(Vec<[f32; 16]>, Vec<u32>, Vec<MeshSurface>), String> {
    attr_len(mesh)?;
    let mut remap: HashMap<(u32, u32), u32> = HashMap::new();
    let mut vertices: Vec<[f32; 16]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut surfaces: Vec<MeshSurface> = Vec::new();
    for t in &mesh.tris {
        if t.point_indices.len() != t.vertex_indices.len() {
            return Err(format!(
                "speedtree: меш {}: PointIndices {} ≠ VertexIndices {}",
                mesh.order,
                t.point_indices.len(),
                t.vertex_indices.len()
            ));
        }
        let first = indices.len() as u32;
        for (&vi, &pi) in t.vertex_indices.iter().zip(&t.point_indices) {
            let idx = *remap.entry((vi, pi)).or_insert_with(|| {
                vertices.push(make_vertex(mesh, vi as usize, pi as usize));
                (vertices.len() - 1) as u32
            });
            indices.push(idx);
        }
        surfaces.push(MeshSurface {
            name: mat_names
                .get(&t.material)
                .cloned()
                .unwrap_or_else(|| "default".into()),
            first_index: first,
            index_count: indices.len() as u32 - first,
        });
    }
    // Тангентов нет — считаем MikkTSpace (тот же алгоритм, что в GLB-пути).
    if mesh.tangents.is_empty() {
        compute_tangents(&mut vertices, &indices);
    }
    Ok((vertices, indices, surfaces))
}

/// LOD-бакет → `CpuMesh` + поверхности (меши уровня склеиваются: вершины
/// конкатенируются, индексы/границы поверхностей сдвигаются).
fn lod_to_cpu(
    lod: &RawLod,
    mat_names: &HashMap<u64, String>,
) -> Result<(CpuMesh, Vec<MeshSurface>), String> {
    let mut vertices: Vec<[f32; 16]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut surfaces: Vec<MeshSurface> = Vec::new();
    for mesh in &lod.meshes {
        let (mut mv, mi, ms) = mesh_to_cpu(mesh, mat_names)?;
        let base_v = vertices.len() as u32;
        let base_i = indices.len() as u32;
        vertices.append(&mut mv);
        indices.extend(mi.iter().map(|i| i + base_v));
        surfaces.extend(ms.into_iter().map(|mut s| {
            s.first_index += base_i;
            s
        }));
    }
    Ok((CpuMesh { vertices, indices }, surfaces))
}

// ─── Импорт: файлы на диск ──────────────────────────────────────────────────

/// Импортировать SpeedTree raw XML `xml_path` (внутри корня ассетов): пишет
/// `<stem>.gem` рядом (LOD0 в шапке, уровни блоками), текстуры →
/// `assets/textures/<stem>/`, материалы → рядом с мешем.
/// Существующие текстуры/`.gmat` не перезаписываются (ручные правки
/// переживают реимпорт); `.gem` — derived, переписывается всегда.
pub fn import_speedtree_source(xml_path: &Path) -> Result<ImportStats, String> {
    let data = std::fs::read(xml_path)
        .map_err(|e| format!("speedtree: чтение {}: {e}", xml_path.display()))?;
    let (materials, lods) = parse_raw_xml(&data)?;
    let stem = xml_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "speedtree".into());
    let stem = crate::gem_convert::sanitize_file_part(&stem);

    // Текстуры: Map Index → пресет. Постфиксы SpeedTree (`_Color` и т.п.)
    // postfix_preset не знает — настройки пишем в .meta явно (только если
    // их ещё нет: правки из панели импорта переживают реимпорт).
    let preset_of = |i: u32| -> TexPreset {
        match i {
            1 => TexPreset::Normal,
            2 => TexPreset::Shading,
            3 => TexPreset::Mask,
            _ => TexPreset::Albedo,
        }
    };
    let tex_dir_rel = format!("{}/textures/{stem}", asset_ids::ASSETS_ROOT);
    let tex_dir = Path::new(&tex_dir_rel);
    let mut tex_refs: HashMap<u64, HashMap<u32, GesRef>> = HashMap::new(); // материал → index → ref
    let mut textures: Vec<String> = Vec::new();
    for mat in &materials {
        for (index, file) in &mat.maps {
            let src = xml_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(file);
            let Some(file_name) = Path::new(file)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
            else {
                continue;
            };
            let dest = tex_dir.join(&file_name);
            if !dest.is_file() {
                if !src.is_file() {
                    log::warn!(
                        "speedtree: «{}»: текстура {} не найдена — слот пропущен",
                        mat.name,
                        src.display()
                    );
                    continue;
                }
                if let Err(e) =
                    std::fs::create_dir_all(tex_dir).and_then(|_| std::fs::copy(&src, &dest))
                {
                    log::warn!("speedtree: «{}»: копия {file_name}: {e}", mat.name);
                    continue;
                }
            }
            let Some(uid) = asset_ids::ensure_uid(&dest, MetaKind::Texture) else {
                log::warn!("speedtree: «{}»: .meta {file_name} не записан", mat.name);
                continue;
            };
            if asset_ids::read_meta(&dest).and_then(|m| m.tex).is_none() {
                let settings = TextureSettings {
                    preset: preset_of(*index).as_str().into(),
                    ..Default::default()
                };
                asset_ids::set_tex_settings(&dest, &settings);
            }
            if let Err(e) = texture_import::ensure_gtex(&dest) {
                log::warn!("speedtree: «{}»: .gtex {file_name}: {e}", mat.name);
            }
            let rel = format!("{tex_dir_rel}/{file_name}");
            tex_refs.entry(mat.id).or_default().insert(
                *index,
                GesRef {
                    uid,
                    path: rel.clone(),
                },
            );
            textures.push(rel);
        }
    }

    // Материалы: .gmat с албедо+нормалью и срезом альфы для вырезки листвы.
    // Пишем рядом с .gem (как extract glTF-импорта) — материал виден рядом
    // с мешем в браузере; существующие файлы не перезаписываются.
    let mat_dir = xml_path.parent().unwrap_or_else(|| Path::new("."));
    let mut mat_names: HashMap<u64, String> = HashMap::new();
    let mut mat_list: Vec<String> = Vec::new();
    for mat in &materials {
        let file_name = crate::gem_convert::sanitize_file_part(&mat.name);
        let file = mat_dir.join(format!("{file_name}.gmat"));
        if !file.is_file() {
            let ref_of = |idx: u32| tex_refs.get(&mat.id).and_then(|m| m.get(&idx)).cloned();
            let gm = GraphonMaterial {
                texture: ref_of(0),
                texture_normal: ref_of(1),
                alpha_cutoff: 0.5,
                ..GraphonMaterial::new(&mat.name)
            };
            match gm.to_gmat_string() {
                Ok(body) => {
                    if let Err(e) =
                        std::fs::create_dir_all(mat_dir).and_then(|_| std::fs::write(&file, body))
                    {
                        log::warn!("speedtree: «{}»: .gmat не записан: {e}", mat.name);
                        continue;
                    }
                }
                Err(e) => {
                    log::warn!("speedtree: «{}»: сериализация .gmat: {e}", mat.name);
                    continue;
                }
            }
        }
        if asset_ids::ensure_uid(&file, MetaKind::Material).is_none() {
            log::warn!("speedtree: «{}»: .meta .gmat не записан", mat.name);
            continue;
        }
        mat_names.insert(mat.id, mat.name.clone());
        mat_list.push(mat.name.clone());
    }

    // Меш: один .gem со всеми LOD-уровнями (LOD0 — шапка, 1..n — блоками).
    let parts: Vec<(CpuMesh, Vec<MeshSurface>)> = lods
        .iter()
        .map(|l| lod_to_cpu(l, &mat_names))
        .collect::<Result<_, _>>()?;
    let gem_path = xml_path.with_extension("gem");
    let lod_sources: Vec<GemLodSource> = parts[1..]
        .iter()
        .map(|(cpu, s)| GemLodSource { cpu, surfaces: s })
        .collect();
    gem::write_mesh_full(
        &gem_path,
        &stem,
        &parts[0].0,
        &parts[0].1,
        &lod_sources,
        None,
        None,
        &[],
    )?;
    let Some(uid) = asset_ids::ensure_uid(&gem_path, MetaKind::Mesh) else {
        return Err("speedtree: .meta .gem не записан".into());
    };
    let gem_rel = gem_path
        .strip_prefix(asset_ids::ASSETS_ROOT)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| gem_path.to_string_lossy().into_owned());
    log::info!(
        "speedtree: {gem_rel}: LOD {}, {} вершин, {} треугольников, материалы [{}], текстуры [{}]",
        parts.len(),
        parts[0].0.vertices.len(),
        parts[0].0.indices.len() / 3,
        mat_list.join(", "),
        textures.join(", "),
    );
    let _ = uid;

    Ok(ImportStats {
        gem_rel,
        lods: parts.len(),
        vertices: parts[0].0.vertices.len(),
        triangles: parts[0].0.indices.len() / 3,
        textures,
        materials: mat_list,
    })
}

// ─── Тесты ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use graphon_render::mesh::MeshSurface as Surf;

    /// Компактный raw-XML с 2 LOD-ами и одним материалом. LOD1 намеренно
    /// содержит 4 вершины на 2 точки (сплит по UV) — проверяет дедупликацию
    /// пар (вершина, точка). Тангент/бинормаль согласованы как у SpeedTree
    /// (b = t×n), поэтому w ожидается −1.
    const FIXTURE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<SpeedTreeRaw VersionMajor="10" VersionMinor="0">
  <Materials Count="1">
    <Material ID="7" Name="Leaf_Mat" TwoSided="1">
      <Map Index="0" File="leaf_color.png" />
      <Map Index="1" File="leaf_normal.png" />
    </Material>
  </Materials>
  <Wind Version="7"><Options Preset="Palm" /></Wind>
  <Objects Count="4">
    <Object ID="1" Name="LOD0" />
    <Object ID="2" ParentID="1" Name="Leaves">
      <Points Count="3"><X>0 1 0</X><Y>0 0 1</Y><Z>0 0 0</Z></Points>
      <Vertices Count="3">
        <NormalX>0 0 0</NormalX><NormalY>1 1 1</NormalY><NormalZ>0 0 0</NormalZ>
        <TangentX>0 0 0</TangentX><TangentY>0 0 0</TangentY><TangentZ>1 1 1</TangentZ>
        <BinormalX>-1 -1 -1</BinormalX><BinormalY>0 0 0</BinormalY><BinormalZ>0 0 0</BinormalZ>
        <TexcoordU>0 1 0.5</TexcoordU><TexcoordV>0 0 1</TexcoordV>
        <VertexColorR>1 1 1</VertexColorR><VertexColorG>1 1 1</VertexColorG>
        <VertexColorB>1 1 1</VertexColorB><VertexColorA>1 0.5 1</VertexColorA>
      </Vertices>
      <Triangles Material="7" Count="1"><PointIndices>0 1 2</PointIndices><VertexIndices>0 1 2</VertexIndices></Triangles>
    </Object>
    <Object ID="3" Name="LOD1" />
    <Object ID="4" ParentID="3" Name="Leaves">
      <Points Count="2"><X>0 1</X><Y>0 0</Y><Z>0 0</Z></Points>
      <Vertices Count="4">
        <NormalX>0 0 0 0</NormalX><NormalY>1 1 1 1</NormalY><NormalZ>0 0 0 0</NormalZ>
        <TexcoordU>0 1 0 1</TexcoordU><TexcoordV>0 0 1 1</TexcoordV>
      </Vertices>
      <Triangles Material="7" Count="2"><PointIndices>0 1 0 0 1 0</PointIndices><VertexIndices>0 1 2 2 3 0</VertexIndices></Triangles>
    </Object>
  </Objects>
</SpeedTreeRaw>"#;

    #[test]
    fn parse_counts_and_lods() {
        let (mats, lods) = parse_raw_xml(FIXTURE.as_bytes()).unwrap();
        assert_eq!(mats.len(), 1);
        assert_eq!(mats[0].name, "Leaf_Mat");
        assert_eq!(
            mats[0].maps,
            vec![(0, "leaf_color.png".into()), (1, "leaf_normal.png".into())]
        );
        assert_eq!(lods.len(), 2);
        assert_eq!(lods[0].meshes[0].points.len(), 3);
        assert_eq!(lods[1].meshes[0].uvs.len(), 4);
    }

    #[test]
    fn foreign_xml_errors() {
        let err = parse_raw_xml(b"<notSpeedTree/>").unwrap_err();
        assert!(err.contains("SpeedTreeRaw"), "{err}");
        let err = parse_raw_xml(b"").unwrap_err();
        assert!(err.contains("пустой"), "{err}");
    }

    #[test]
    fn vertex_build_w_sign_and_split() {
        let (_, lods) = parse_raw_xml(FIXTURE.as_bytes()).unwrap();
        let names: HashMap<u64, String> = [(7, "Leaf_Mat".to_string())].into_iter().collect();
        let (cpu0, surf0) = lod_to_cpu(&lods[0], &names).unwrap();
        assert_eq!(cpu0.vertices.len(), 3);
        assert_eq!(cpu0.indices, vec![0, 1, 2]);
        // Позиции: футы → метры (1 фут = 0.3048), Y-up: вершина 1 — на +X.
        assert_eq!(cpu0.vertices[1][0..3], [FEET_TO_METERS, 0.0, 0.0]);
        // n=+Y, t=+Z (b=t×n=−X, конвенция SpeedTree); cross(n,t)=+X;
        // dot(+X,b)=−1 → w=−1 (знак бинормали из скалярного произведения).
        assert_eq!(cpu0.vertices[0][11], -1.0);
        // Альфа вершины 1 — 0.5 (авторский цвет прошёл в [12..16]).
        assert_eq!(cpu0.vertices[1][15], 0.5);
        assert_eq!(surf0.len(), 1);
        assert_eq!(surf0[0].name, "Leaf_Mat");
        assert_eq!(surf0[0].index_count, 3);

        // LOD1: 4 вершины, 2 точки — сплит по UV сохраняет 4 вершины.
        let (cpu1, surf1) = lod_to_cpu(&lods[1], &names).unwrap();
        assert_eq!(cpu1.vertices.len(), 4);
        assert_eq!(cpu1.indices.len(), 6);
        assert_eq!(cpu1.vertices[0][6..8], [0.0, 0.0]);
        assert_eq!(cpu1.vertices[2][6..8], [0.0, 1.0]);
        // Позиции: вершина 0 и 2 — точка 0, вершина 1 и 3 — точка 1 (в метрах).
        assert_eq!(cpu1.vertices[2][0..3], cpu1.vertices[0][0..3]);
        assert_eq!(cpu1.vertices[3][0..3], [FEET_TO_METERS, 0.0, 0.0]);
        assert_eq!(surf1[0].index_count, 6);
    }

    #[test]
    fn gem_round_trip_with_lods() {
        let (_, lods) = parse_raw_xml(FIXTURE.as_bytes()).unwrap();
        let names: HashMap<u64, String> = [(7, "Leaf_Mat".to_string())].into_iter().collect();
        let parts: Vec<(CpuMesh, Vec<Surf>)> = lods
            .iter()
            .map(|l| lod_to_cpu(l, &names))
            .collect::<Result<_, _>>()
            .unwrap();
        let lod_sources: Vec<GemLodSource> = parts[1..]
            .iter()
            .map(|(c, s)| GemLodSource {
                cpu: c,
                surfaces: s,
            })
            .collect();
        let bytes = gem::write_mesh_bytes_full(
            "tuf",
            &parts[0].0,
            &parts[0].1,
            &lod_sources,
            None,
            None,
            &[],
        )
        .unwrap();
        let back = gem::read_mesh_bytes(&bytes).unwrap();
        assert_eq!(back.name, "tuf");
        assert_eq!(back.cpu.vertices.len(), 3);
        assert_eq!(back.cpu.indices, vec![0, 1, 2]);
        // Позиции (метры, футы×0.3048) и UV — бит-в-бит (VERT хранит f32 как есть).
        assert_eq!(back.cpu.vertices[1][0..3], [FEET_TO_METERS, 0.0, 0.0]);
        assert_eq!(back.cpu.vertices[1][6..8], [1.0, 0.0]);
        // COLV: альфа 0.5 доехала, блок не опустел.
        assert_eq!(back.cpu.vertices[1][15], 0.5);
        // Один LOD-уровень с 4 вершинами.
        assert_eq!(back.lods.len(), 1);
        assert_eq!(back.lods[0].vertices.len(), 4);
        assert_eq!(back.lods[0].indices.len(), 6);
    }
}
