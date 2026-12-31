//! «Импорт как сцену» (этапы 18b/18c, аналог Import Scene Unigine):
//! иерархия glTF/GLB/.blend → префаб `.gesp` рядом с source. Ноды с мешами
//! становятся меш-нодами шаблона, ПУСТЫЕ узлы — нодами kind: group (этап 20;
//! прежде схлопывались), PBR первого примитива — материалом ноды, а
//! отличающиеся материалы остальных примитивов — оверрайдами поверхностей
//! (41b: мультисекционные меши импортируются целиком). Локали пишутся
//! 1:1 из glTF (этап 19: полный Эйлер YXZ).

use std::collections::BTreeMap;
use std::path::Path;

use crate::asset_ids::{self, MetaKind};
use crate::scene::{
    GesDocument, GesHeader, GesKind, GesMaterial, GesMesh, GesNode, GesRef, GesSettings,
    GesSurface, GesTransform, SceneData, GES_VERSION,
};

/// Итог импорта: путь .gesp (rel от корня ассетов) и статистика.
#[derive(Clone, Debug)]
pub struct PrefabImport {
    pub rel: String,
    pub mesh_nodes: usize,
    /// Пустых узлов glTF, ставших нодами kind: group (этап 20).
    pub groups: usize,
}

impl Default for GesNode {
    fn default() -> Self {
        // Все поля ноды serde-default, кроме name — пустая строка в YAML.
        // Литералы ниже строят ноду через ..Default::default(), чтобы не
        // перечислять payload-поля (формат .ges расширяется новыми типами).
        serde_yaml_ng::from_str("name: \"\"").expect("GesNode: все поля serde-default")
    }
}

/// Нейтральные настройки шаблона (спавном не используются — камера/свет
/// живут в сценах; значения как у house.gesp, чтобы файл был валидным .ges).
fn template_settings() -> GesSettings {
    GesSettings {
        legacy_fog_enabled: None,
        alife_authoring: None,
        ui_doc: None,
        sequence: None,
        sequences: Vec::new(),
        active_sequence: 0,
        active_take: 0,
        sequence_takes: Vec::new(),
        ui_lang: crate::scene::default_ui_lang(),
        compute_graphs: Vec::new(),
        compute_params: BTreeMap::new(),
        custom_params: Default::default(),
        camera: crate::scene::SceneCamera {
            orbit_radius: 9.5,
            height: 4.4,
            target: [0.0, 0.4, 0.0],
        },
        sun: crate::scene::SceneSun {
            dir: [0.5, 0.487, 0.716],
            color: [1.0, 0.94, 0.86],
            intensity: 8.0,
            size: crate::scene::DEFAULT_SUN_SIZE,
        },
        ambient: crate::scene::SceneAmbient {
            sky: [0.34, 0.46, 0.66],
            sky_gain: 0.12,
            ground: [0.32, 0.26, 0.2],
            ground_gain: 0.08,
        },
        audio: Default::default(),
        physics: Default::default(),
        fog: Default::default(),
        ssao: Default::default(),
        sao: Default::default(),
        occlusion: Default::default(),
        shadows: Default::default(),
        sky_mode: Default::default(),
        atmosphere: Default::default(),
        weather: Default::default(),
        time_of_day: Default::default(),
        cloud_thickness_map: None,
        sky_env: None,
        sky_graph: None,
        sky_intensity: 1.0,
        navmesh: None,
        fog_volumes: Vec::new(),
        probe_volume: None,
        probe_volume_rel: None,
        probe_bake: Default::default(),
        planar_material_bindings: Default::default(),
            probe_volumes: Vec::new(),
        reflection_probes: Vec::new(),
        exposure: 1.0,
        post_graphs: Vec::new(),
        advanced_post: Default::default(),
        post_effect_order: Default::default(),
        post_params: BTreeMap::new(),
    }
}

/// Импорт иерархии source (rel от корня ассетов) в `<stem>.gesp` рядом.
/// Повторный импорт ПЕРЕЗАПИСЫВАЕТ канонический файл; id нод детерминированы
/// по индексу ноды glTF — патчи инстансов переживают реимпорт.
pub fn import_as_prefab(rel: &str, reg: &asset_ids::AssetRegistry) -> Result<PrefabImport, String> {
    let source = Path::new(asset_ids::ASSETS_ROOT).join(rel);
    if !source.is_file() {
        return Err(format!("импорт сцены {rel}: файла нет"));
    }
    // .blend участвует той же сценой через runtime-GLB (конверсия в кэше).
    let gltf_source = if rel.to_ascii_lowercase().ends_with(".blend") {
        crate::blend::ensure_glb(&source)?
    } else {
        source.clone()
    };
    let path_str = gltf_source
        .to_str()
        .ok_or_else(|| format!("импорт сцены {rel}: путь не UTF-8"))?;
    let document = gltf::Gltf::open(path_str)
        .map(|g| g.document)
        .map_err(|e| format!("импорт сцены {rel}: {e}"))?;
    let scene = document
        .default_scene()
        .or_else(|| document.scenes().next())
        .ok_or_else(|| format!("импорт сцены {rel}: в файле нет сцен"))?;

    let uid = reg.uid_of(rel).unwrap_or(0);
    // Материалы источника (BL3): PBR-факторы + базовые текстуры (embedded
    // PNG извлекаются в assets/textures/<stem>/) — один проход на файл.
    let stem = source
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "mesh".to_string());
    let materials = crate::gltf::mesh_materials(&gltf_source, &stem);
    // Extract-режим (как UE Interchange): материалы источника → отдельные
    // .gmat рядом с мешем; существующие файлы не
    // перезаписываются — правки материала переживают реимпорт. Ремап из
    // существующего .gesp: назначенные .gmat переносятся в новый файл по
    // имени исходного материала, а не затираются свежими inline-факторами.
    let remap = material_remap_of(&source.with_extension("gesp"));
    let material_assets =
        if asset_ids::material_mode_of(&source) == asset_ids::MaterialMode::Extract {
            material_assets_of(
                source
                    .parent()
                    .unwrap_or_else(|| Path::new(asset_ids::ASSETS_ROOT)),
                &materials,
            )
        } else {
            BTreeMap::new()
        };
    // Извлечение текстур (mesh_materials) пишет файлы ПОСЛЕ скана, которым
    // Caller построил реестр, — перечитываем, чтобы валидация при сохранении
    // нашла их uid: иначе текстурные ссылки деградируют до путь-фолбэка
    // с uid: 0 и переименование текстуры в браузере рвёт префаб.
    let mut reg_fresh = reg.clone();
    reg_fresh.rescan(Path::new(asset_ids::ASSETS_ROOT));
    let mut b = Builder {
        mesh_names: document
            .meshes()
            .enumerate()
            .map(|(i, m)| m.name().map_or_else(|| format!("mesh_{i}"), str::to_string))
            .collect(),
        source_rel: rel.replace('\\', "/"),
        uid,
        mesh_nodes: 0,
        groups: 0,
        materials: 0,
        source_materials: materials,
        material_assets,
        remap,
        lod_groups: Default::default(),
        lod_member_of: Default::default(),
    };
    let visual_names: Vec<String> = b
        .mesh_names
        .iter()
        .filter(|n| crate::gltf::collision_prefix_of(n).is_none())
        .cloned()
        .collect();
    let (lod_groups, lod_member_of) = crate::gem_convert::lod_group_maps(&visual_names);
    b.lod_groups = lod_groups;
    b.lod_member_of = lod_member_of;
    let mut roots = Vec::new();
    for node in scene.nodes() {
        b.visit(&node, &mut roots);
    }
    if roots.is_empty() {
        return Err(format!("импорт сцены {rel}: в сцене нет нод с мешами"));
    }

    let name = source
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "сцена".to_string());
    let doc = GesDocument {
        scatter_fields: vec![],
        instance_files: vec![],
        scene: GesHeader {
            prefab_packed: false,
            version: GES_VERSION,
            name: name.clone(),
        },
        settings: template_settings(),
        nodes: roots,
    };
    // Круг через SceneData: валидация формата + канонический писатель.
    let parsed =
        SceneData::from_ges(doc, &reg_fresh).map_err(|e| format!("импорт сцены {rel}: {e}"))?;
    let gesp = source.with_extension("gesp");
    parsed
        .save_ges(gesp.to_str().unwrap_or_default(), Some(&reg_fresh))
        .map_err(|e| format!("импорт сцены {rel}: {e}"))?;
    if asset_ids::ensure_uid(&gesp, MetaKind::Prefab).is_none() {
        log::warn!("импорт сцены {rel}: .meta префаба не записан");
    }
    let gesp_rel = match source
        .with_extension("gesp")
        .strip_prefix(asset_ids::ASSETS_ROOT)
    {
        Ok(p) => p.to_string_lossy().replace('\\', "/"),
        Err(_) => format!("{name}.gesp"),
    };
    log::info!(
        "импорт сцены: {rel} → {gesp_rel} (меш-нод {}, пустышек {})",
        b.mesh_nodes,
        b.groups
    );
    Ok(PrefabImport {
        rel: gesp_rel,
        mesh_nodes: b.mesh_nodes,
        groups: b.groups,
    })
}

struct Builder {
    mesh_names: Vec<String>,
    source_rel: String,
    uid: u64,
    mesh_nodes: usize,
    groups: usize,
    materials: usize,
    /// LOD-группы (49b) визуальных мешей файла: группы по имени LOD0 и
    /// член → LOD0 (gem_convert::lod_group_maps). Члены при импорте
    /// схлопываются в объект LOD0 со ссылкой `#base` — иначе каждый член
    /// стал бы объектом, зафиксированным на своём уровне, и все уровни
    /// легли бы на вьюпорт одновременно.
    lod_groups: std::collections::HashMap<String, (String, Vec<(u32, String)>)>,
    lod_member_of: std::collections::HashMap<String, String>,
    /// Материалы источника (BL3): факторы + извлечённые текстуры по индексу
    /// меша glTF.
    source_materials: Vec<crate::gltf::MeshMaterialInfo>,
    /// Свежесозданные/найденные .gmat extract-режима: имя материала → реф.
    material_assets: BTreeMap<String, GesRef>,
    /// Назначения .gmat из существующего .gesp (реимпорт): имя исходного
    /// материала → старый GesMaterial; переносятся ссылка и params.
    remap: BTreeMap<String, GesMaterial>,
}

impl Builder {
    /// DFS по нодам glTF. Локаль ноды пишется 1:1 из glTF-TRS, родитель
    /// сохраняется вместе с ней — схлопывания больше нет.
    fn visit(&mut self, node: &gltf::Node, out: &mut Vec<GesNode>) {
        let (t, r, s) = node.transform().decomposed();
        // Кватернион → канонический Эйлер YXZ движка (этап 19).
        let (ey, ex, ez) = glam::Quat::from_array(r).to_euler(glam::EulerRot::YXZ);
        let transform = GesTransform {
            pos: [
                crate::scene::trim_zero(t[0]),
                crate::scene::trim_zero(t[1]),
                crate::scene::trim_zero(t[2]),
            ],
            rot_x: crate::scene::trim_zero(ex),
            rot_y: crate::scene::trim_zero(ey),
            rot_z: crate::scene::trim_zero(ez),
            scale: [
                crate::scene::trim_zero(s[0]),
                crate::scene::trim_zero(s[1]),
                crate::scene::trim_zero(s[2]),
            ],
        };
        let index = node.index();

        // Коллизионные прокси (П3, UCX_/UBX_/USP_) в префаб не попадают:
        // это данные коллизий конвертера, не визуальные объекты; нода
        // остаётся носителем детей.
        let proxy = node
            .mesh()
            .and_then(|m| m.name())
            .and_then(crate::gltf::collision_prefix_of)
            .is_some();
        match node.mesh().filter(|_| !proxy) {
            Some(mesh) => {
                let mesh_name = self
                    .mesh_names
                    .get(mesh.index())
                    .cloned()
                    .unwrap_or_else(|| format!("mesh_{}", mesh.index()));
                // Член LOD-группы 1..n (в т.ч. за капом перенумерации):
                // отдельного объекта нет — уровни несёт ассет `#base`,
                // выбор уровня делает рендер (авто/пин). Дети члена
                // переносятся к родителю.
                if self.lod_member_of.contains_key(&mesh_name) {
                    for child in node.children() {
                        self.visit(&child, out);
                    }
                    return;
                }
                self.mesh_nodes += 1;
                // Материал (BL3): из материалов источника (факторы + текстуры),
                // фолбэк — факторы документа без извлечения текстур. Ключ
                // ремапа ноды — имя меша (см. material_remap_of).
                let from_source = self
                    .source_materials
                    .iter()
                    .find(|mi| mi.mesh_index == mesh.index())
                    .filter(|mi| mi.has_material)
                    .and_then(|mi| mi.surfaces.first().map(|first| (mi, first)));
                let (material, transparent, has_material, surfaces) = match from_source {
                    Some((mi, first)) => {
                        let mut material = ges_material_of_surface(first);
                        apply_material_asset(
                            &mut material,
                            &first.name,
                            &mesh_name,
                            &self.material_assets,
                            &self.remap,
                        );
                        (
                            material,
                            mi.transparent,
                            true,
                            ges_surfaces_of(mi, &self.material_assets, &self.remap),
                        )
                    }
                    None => {
                        let (material, transparent, has_material) = ges_material_of(&mesh);
                        (material, transparent, has_material, Vec::new())
                    }
                };
                if has_material {
                    self.materials += 1;
                }
                let name = node
                    .name()
                    .filter(|n| !n.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| mesh_name.clone());
                // Группа LOD (49b): объект LOD0 ссылается на `#base` (один
                // ассет со всеми уровнями), имя объекта — без LOD-суффикса.
                let (source_path, name) = match self.lod_groups.get(&mesh_name) {
                    Some((base, _levels)) => {
                        let name = node
                            .name()
                            .filter(|n| !n.is_empty())
                            .map(str::to_string)
                            .map(|n| {
                                crate::world::parse_lod_suffix(&n)
                                    .map(|(b, _)| b)
                                    .unwrap_or(n)
                            })
                            .unwrap_or_else(|| base.clone());
                        (format!("{}#{base}", self.source_rel), name)
                    }
                    None => (format!("{}#{}", self.source_rel, mesh_name), name),
                };
                let id = node_id(index);
                let nav_source = crate::gltf::walk_source_of(&mesh_name)
                    || node.name().is_some_and(crate::gltf::walk_source_of);
                let ges = GesNode {
                    id,
                    name,
                    kind: GesKind::Mesh,
                    transform,
                    nav_source,
                    mesh: Some(GesMesh {
                        component_metadata: Default::default(),
                        gameplay: Default::default(),
                        sound_surfaces: Default::default(),
                        footsteps: None,
                        interactable: None,
                        refl_probes: String::new(),
                        refl_probe_anchor: None,
                        grass: None,
                        scatter: None,
                        source: GesRef {
                            uid: self.uid,
                            path: source_path,
                        },
                        transparent,
                        cast_shadows: true,
                        material,
                        surfaces,
                        lod_override: None,
                    }),
                    children: Vec::new(),
                    ..Default::default()
                };
                out.push(ges);
                let slot = out.last_mut().expect("нода только что добавлена");
                for child in node.children() {
                    self.visit(&child, &mut slot.children);
                }
            }
            None => {
                // Пустой узел (этап 20): нода kind: group — носитель детей.
                self.groups += 1;
                let id = node_id(index);
                let name = node
                    .name()
                    .filter(|n| !n.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("Группа {}", self.groups));
                let ges = GesNode {
                    nav_source: false,
                    id,
                    name,
                    kind: GesKind::Group,
                    transform,
                    children: Vec::new(),
                    ..Default::default()
                };
                out.push(ges);
                let slot = out.last_mut().expect("нода только что добавлена");
                for child in node.children() {
                    self.visit(&child, &mut slot.children);
                }
            }
        }
    }
}

/// Текстура (ключ библиотеки + uid .meta) → uid-ссылка файла.
fn ges_ref_of(tex: Option<&(String, u64)>) -> Option<GesRef> {
    tex.map(|(key, uid)| GesRef {
        uid: *uid,
        path: key.clone(),
    })
}

/// Материалы источника → ассеты .gmat (extract-режим): для каждого
/// материала glTF `<dir>/<имя>.gmat` (dir — рядом с мешем-источником, как
/// UE Interchange) с PBR-факторами и текстурными ссылками источника.
/// Существующий файл НЕ перезаписывается (как извлечение текстур) — ручные
/// правки .gmat переживают реимпорт; новому файлу заводится .meta.
/// Возвращает имя материала → реф. Чистая функция над файлами —
/// используется и спавном прямой ссылки.
pub(crate) fn material_assets_of(
    dir: &Path,
    mats: &[crate::gltf::MeshMaterialInfo],
) -> BTreeMap<String, GesRef> {
    let mut out = BTreeMap::new();
    for s in mats.iter().flat_map(|mi| mi.surfaces.iter()) {
        if !s.has_material {
            continue;
        }
        let file_name = crate::gem_convert::sanitize_file_part(&s.name);
        let file = dir.join(format!("{file_name}.gmat"));
        if !file.is_file() {
            let gm = crate::graphon_material::GraphonMaterial {
                albedo: s.albedo,
                roughness: s.roughness,
                metalness: s.metalness,
                emissive: s.emissive,
                transparent: s.transparent,
                alpha_cutoff: s.alpha_cutoff,
                texture: ges_ref_of(s.texture.as_ref()),
                texture_normal: ges_ref_of(s.texture_normal.as_ref()),
                texture_mr: ges_ref_of(s.texture_mr.as_ref()),
                texture_emissive: ges_ref_of(s.texture_emissive.as_ref()),
                ..crate::graphon_material::GraphonMaterial::new(&s.name)
            };
            match gm.to_gmat_string() {
                Ok(body) => {
                    if std::fs::create_dir_all(&dir)
                        .and_then(|_| std::fs::write(&file, body))
                        .is_err()
                    {
                        log::warn!("материал «{}»: .gmat не записан", s.name);
                        continue;
                    }
                }
                Err(e) => {
                    log::warn!("материал «{}»: сериализация .gmat: {e}", s.name);
                    continue;
                }
            }
        }
        let Some(uid) = asset_ids::ensure_uid(&file, MetaKind::Material) else {
            log::warn!("материал «{}»: .meta не записан", s.name);
            continue;
        };
        let rel = file
            .strip_prefix(asset_ids::ASSETS_ROOT)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        out.entry(s.name.clone()).or_insert_with(|| GesRef {
            uid,
            path: format!("{}/{rel}", asset_ids::ASSETS_ROOT),
        });
    }
    out
}

/// Ремап назначений .gmat из существующего .gesp (реимпорт): ключ →
/// GesMaterial со ссылкой. Ключ материала НОДЫ — имя меша glTF (суффикс
/// «#имя» ссылки source; переживает круг конвертации сцены), ключ
/// поверхности — её авторское имя (оно же имя материала glTF). Переносятся
/// только материалы со ссылкой `material`; inline-правки факторов НЕ
/// переносятся — источник правды для факторов свежий glTF, ручные правки
/// живут в .gmat.
fn material_remap_of(gesp: &Path) -> BTreeMap<String, GesMaterial> {
    let mut out = BTreeMap::new();
    let Ok(text) = std::fs::read_to_string(gesp) else {
        return out;
    };
    let Ok(doc) = serde_yaml_ng::from_str::<GesDocument>(&text) else {
        return out;
    };
    fn visit(nodes: &[GesNode], out: &mut BTreeMap<String, GesMaterial>) {
        for n in nodes {
            if let Some(mesh) = &n.mesh {
                if mesh.material.material.is_some() {
                    let mesh_name = mesh
                        .source
                        .path
                        .rsplit('#')
                        .next()
                        .filter(|s| !s.is_empty());
                    if let Some(key) = mesh_name {
                        out.entry(key.to_string())
                            .or_insert_with(|| mesh.material.clone());
                    }
                }
                for s in &mesh.surfaces {
                    if s.material.material.is_none() || s.name.is_empty() {
                        continue;
                    }
                    out.entry(s.name.clone())
                        .or_insert_with(|| s.material.clone());
                }
            }
            visit(&n.children, out);
        }
    }
    visit(&doc.nodes, &mut out);
    out
}

/// Назначить .gmat материалу импорта: приоритет — назначение из старого
/// .gesp (`remap`, ручная правка переживает реимпорт), иначе свежесозданный
/// ассет extract-режима. `asset_key` — имя материала glTF (ключ
/// material_assets), `remap_key` — ключ старого .gesp (имя меша у ноды,
/// имя материала у поверхности). Переносятся ссылка, sg/custom params и
/// alpha_cutoff; inline-факторы всегда свежие из источника.
fn apply_material_asset(
    m: &mut GesMaterial,
    asset_key: &str,
    remap_key: &str,
    material_assets: &BTreeMap<String, GesRef>,
    remap: &BTreeMap<String, GesMaterial>,
) {
    if let Some(old) = remap.get(remap_key) {
        m.material = old.material.clone();
        m.sg_params = old.sg_params.clone();
        m.custom_params = old.custom_params.clone();
        m.alpha_cutoff = old.alpha_cutoff;
    } else if let Some(r) = material_assets.get(asset_key) {
        m.material = Some(r.clone());
    }
}

/// Материал из PBR-примитива glTF: факторы + все карты (44b).
fn ges_material_of_surface(s: &crate::gltf::SurfaceMaterialInfo) -> GesMaterial {
    GesMaterial {
        albedo: s.albedo,
        roughness: s.roughness,
        metalness: s.metalness,
        emissive: s.emissive,
        alpha_cutoff: s.alpha_cutoff,
        texture: ges_ref_of(s.texture.as_ref()),
        texture_normal: ges_ref_of(s.texture_normal.as_ref()),
        texture_mr: ges_ref_of(s.texture_mr.as_ref()),
        texture_emissive: ges_ref_of(s.texture_emissive.as_ref()),
        ..Default::default()
    }
}

/// Одинаковы ли материалы двух примитивов (факторы + ссылки карт):
/// совпадающие с первым не пишутся оверрайдами поверхностей.
fn surface_material_same(
    a: &crate::gltf::SurfaceMaterialInfo,
    b: &crate::gltf::SurfaceMaterialInfo,
) -> bool {
    a.albedo == b.albedo
        && a.roughness == b.roughness
        && a.metalness == b.metalness
        && a.emissive == b.emissive
        && a.alpha_cutoff == b.alpha_cutoff
        && a.transparent == b.transparent
        && a.texture == b.texture
        && a.texture_normal == b.texture_normal
        && a.texture_mr == b.texture_mr
        && a.texture_emissive == b.texture_emissive
}

/// Секционные материалы импорта (41b): примитивы glTF → оверрайды
/// поверхностей .gesp. Первый примитив уже записан материалом ноды —
/// пишутся только отличающиеся от него; пустой список сохраняет быстрый
/// путь отрисовки одним материалом. Синтетические имена (surface_N) в
/// файл не пишутся — только авторские из glTF.
fn ges_surfaces_of(
    mi: &crate::gltf::MeshMaterialInfo,
    material_assets: &BTreeMap<String, GesRef>,
    remap: &BTreeMap<String, GesMaterial>,
) -> Vec<GesSurface> {
    let Some(first) = mi.surfaces.first() else {
        return Vec::new();
    };
    if mi.surfaces.len() == 1 {
        return Vec::new();
    }
    mi.surfaces
        .iter()
        .enumerate()
        .filter(|(_, s)| !surface_material_same(first, s))
        .map(|(index, s)| {
            let mut material = ges_material_of_surface(s);
            apply_material_asset(&mut material, &s.name, &s.name, material_assets, remap);
            GesSurface {
                index: index as u32,
                name: if s.name.starts_with("surface_") {
                    String::new()
                } else {
                    s.name.clone()
                },
                material,
                transparent: s.transparent,
                params: Default::default(),
            }
        })
        .collect()
}

/// Детерминированный id ноды шаблона по индексу ноды glTF: стабильные id —
/// основа патчей инстансов (структура файла не меняется — id не меняются).
fn node_id(node_index: usize) -> u64 {
    let h = asset_ids::fnv1a(format!("gltf-node:{node_index}").as_bytes());
    if h == 0 {
        1
    } else {
        h
    }
}

/// PBR-факторы материала первого примитива (этап 18c) → материал ноды.
/// Текстуры материалов glTF не читаются (слой в библиотеке текстур —
/// отдельный шаг), base color ALPHA учитывается во флаге прозрачности.
fn ges_material_of(mesh: &gltf::Mesh) -> (GesMaterial, bool, bool) {
    let Some(prim) = mesh.primitives().next() else {
        return (GesMaterial::default(), false, false);
    };
    let mat = prim.material();
    if mat.index().is_none() {
        // Примитив без материала — дефолт движка (metalness 0, roughness 1),
        // а не glTF-дефолт metalness 1.0 (всё металлом не красим).
        return (GesMaterial::default(), false, false);
    }
    let pbr = mat.pbr_metallic_roughness();
    let base = pbr.base_color_factor();
    // Порог среза альфы (листва): glTF alphaCutoff; MASK/BLEND без явного
    // значения — дефолт спецификации 0.5.
    let alpha_cutoff = match mat.alpha_mode() {
        gltf::material::AlphaMode::Opaque => mat.alpha_cutoff().unwrap_or(0.0),
        _ => mat.alpha_cutoff().unwrap_or(0.5),
    };
    let material = GesMaterial {
        albedo: [base[0], base[1], base[2]],
        roughness: pbr.roughness_factor(),
        metalness: pbr.metallic_factor(),
        // Движковый emissive — скаляр: берём максимум каналов (сила свечения).
        emissive: mat.emissive_factor().into_iter().fold(0.0f32, f32::max),
        alpha_cutoff,
        ..Default::default()
    };
    let transparent = !matches!(mat.alpha_mode(), gltf::material::AlphaMode::Opaque);
    (material, transparent, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_ids::AssetRegistry;
    use std::path::PathBuf;

    /// glTF-фикстура в памяти: пустой корень с поворотом вокруг Y, пустая
    /// середина, два меш-потомка (материалы: один с PBR-факторами, один
    /// без материала вовсе). Структура: root(empty, rotY 90°) → mid(empty,
    /// +10 по X) → [Красный (mesh 0), Серый (mesh 1)]. Буферы — data-URI.
    const HIER_GLT: &str = r#"{
  "asset": {"version": "2.0"},
  "scene": 0,
  "scenes": [{"nodes": [0]}],
  "nodes": [
    {"name": "Корень", "rotation": [0.0, 0.70710678, 0.0, 0.70710678], "children": [1]},
    {"name": "Пустой", "translation": [10.0, 0.0, 0.0], "children": [2, 3]},
    {"name": "Красный", "mesh": 0, "translation": [1.0, 2.0, 3.0], "scale": [2.0, 2.0, 2.0]},
    {"name": "Серый", "mesh": 1}
  ],
  "meshes": [
    {"name": "Tri", "primitives": [{"attributes": {"POSITION": 0}, "material": 0}]},
    {"name": "Bare", "primitives": [{"attributes": {"POSITION": 0}}]}
  ],
  "materials": [{
    "pbrMetallicRoughness": {
      "baseColorFactor": [0.8, 0.2, 0.1, 1.0],
      "metallicFactor": 0.25,
      "roughnessFactor": 0.75
    },
    "alphaMode": "MASK",
    "alphaCutoff": 0.3
  }],
  "buffers": [{"uri": "data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAAAAAAIA/", "byteLength": 36}],
  "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": 36, "target": 34962}],
  "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 0, 1]}]
}"#;

    /// Временный корень ассетов с source-файлом.
    struct TempAssets(PathBuf);

    impl TempAssets {
        fn new(tag: &str, file_name: &str, body: &[u8]) -> Self {
            let root = std::env::temp_dir().join(format!("ge_import_{tag}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            // Источник живёт под корнем ассетов: ASSETS_ROOT относительный.
            std::fs::create_dir_all(root.join("assets").join("meshes")).unwrap();
            let path = root.join("assets").join("meshes").join(file_name);
            std::fs::write(path, body).unwrap();
            Self(root)
        }
    }

    impl Drop for TempAssets {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Запуск в поддельном CWD (ASSETS_ROOT относительный). Глобальный
    /// мьютекс: тесты с подменой CWD не могут идти параллельно — CWD у
    /// процесса один.
    fn with_cwd<T>(root: &Path, f: impl FnOnce() -> T) -> T {
        // Замок ОБЩИЙ с content_browser/shader_graph_panel: локальный
        // статик сериализовал бы только importer-тесты, а CWD у процесса
        // один — параллельный cwd-тест соседа читал бы чужую песочницу.
        let _guard = crate::content_browser::sg22i_material_files::CWD_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Возврат CWD через Drop: паника теста не должна оставлять процесс
        // в удалённой песочнице (ломает параллельные CWD-тесты).
        struct Restore(PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = std::env::set_current_dir(&self.0);
            }
        }
        let _restore = Restore(std::env::current_dir().unwrap());
        std::env::set_current_dir(root).unwrap();
        f()
    }

    #[test]
    fn walk_suffix_marks_node_and_mesh_in_prefab() {
        let body = HIER_GLT
            .replace("Красный", "Terrain_walk")
            .replace("Bare", "Floor_WALK");
        let t = TempAssets::new("walk", "walk.gltf", body.as_bytes());
        with_cwd(&t.0, || {
            let reg = AssetRegistry::scan(Path::new("assets"));
            import_as_prefab("meshes/walk.gltf", &reg).expect("импорт");
            let text = std::fs::read_to_string(t.0.join("assets/meshes/walk.gesp")).unwrap();
            assert_eq!(text.matches("nav_source: true").count(), 2, "{text}");
            let scene = SceneData::from_ges_str(&text, &reg).expect("prefab читается");
            assert_eq!(scene.objects.len(), 2);
            assert!(scene.objects.iter().all(|o| o.nav_source));
            assert!(scene.objects.iter().all(|o| o.physics.is_none()));
        });
    }

    #[test]
    fn hierarchy_materials_and_collapse() {
        let t = TempAssets::new("hier", "hier.gltf", HIER_GLT.as_bytes());
        with_cwd(&t.0, || {
            let reg = AssetRegistry::scan(Path::new("assets"));
            let info = import_as_prefab("meshes/hier.gltf", &reg).expect("импорт");
            assert_eq!(info.rel, "meshes/hier.gesp");
            assert_eq!(info.mesh_nodes, 2, "два меш-узла");
            assert_eq!(info.groups, 2, "оба пустых узла стали group-нодами");

            // Файл читается движком: структура и материалы на месте.
            let doc_src = std::fs::read_to_string(t.0.join("assets/meshes/hier.gesp")).unwrap();
            assert!(!doc_src.contains("nav_source:"), "false не сериализуется");
            let scene = SceneData::from_ges_str(&doc_src, &reg).expect("шаблон читается SceneData");
            assert_eq!(scene.objects.len(), 2);
            // Пустышки: корень с поворотом 90° вокруг Y, середина с +10 по X.
            assert_eq!(scene.groups.len(), 2);
            let root = scene
                .groups
                .iter()
                .find(|g| g.name == "Корень")
                .expect("группа");
            assert!(
                (root.rot_y - std::f32::consts::FRAC_PI_2).abs() < 1e-4,
                "{}",
                root.rot_y
            );
            let mid = scene
                .groups
                .iter()
                .find(|g| g.name == "Пустой")
                .expect("группа");
            assert_eq!(mid.parent, Some(root.id), "вложенность = иерархия");
            assert!((mid.pos[0] - 10.0).abs() < 1e-5);
            let red = scene
                .objects
                .iter()
                .find(|o| o.name == "Красный")
                .expect("нода");
            // Локали пишутся 1:1 (композицию сделает иерархия при спавне).
            assert_eq!(red.pos, [1.0, 2.0, 3.0]);
            assert!((red.scale[0] - 2.0).abs() < 1e-5);
            // MASK — cutout в GBuffer (не forward-стекло), cutoff из glTF.
            assert!(!red.transparent, "alphaMode MASK → cutout, не BLEND");
            assert!(
                (red.material.alpha_cutoff - 0.3).abs() < 1e-5,
                "alphaCutoff документа → порог материала: {}",
                red.material.alpha_cutoff
            );
            assert!((red.material.albedo[0] - 0.8).abs() < 1e-5);
            assert!((red.material.metalness - 0.25).abs() < 1e-5);
            assert!((red.material.roughness - 0.75).abs() < 1e-5);
            assert_eq!(red.mesh, "file:meshes/hier.gltf#Tri");

            // Вторая меш-нода: примитив без материала — дефолт движка
            // (metalness 0, а не glTF-дефолт 1.0), имя и ссылка от своего
            // меша.
            let gray = scene
                .objects
                .iter()
                .find(|o| o.name == "Серый")
                .expect("нода 2");
            assert_eq!(
                gray.material.metalness, 0.0,
                "без материала — дефолт движка"
            );
            assert_eq!(gray.material.albedo, [1.0, 1.0, 1.0]);
            assert!(!gray.transparent);
            assert_eq!(gray.mesh, "file:meshes/hier.gltf#Bare");

            // uid ссылок подставлен из реестра; .meta префаба виден после
            // перескана (в UI его делает rescan_assets после импорта).
            assert!(reg.uid_of("meshes/hier.gltf").is_some(), "source в реестре");
            let reg2 = AssetRegistry::scan(Path::new("assets"));
            assert!(
                reg2.uid_of("meshes/hier.gesp").is_some(),
                "gesp получил .meta/uid"
            );

            // Повторный импорт: перезапись без дублей файлов.
            let before: Vec<_> = std::fs::read_dir(t.0.join("assets/meshes"))
                .unwrap()
                .collect();
            import_as_prefab("meshes/hier.gltf", &reg).expect("реимпорт");
            let after: Vec<_> = std::fs::read_dir(t.0.join("assets/meshes"))
                .unwrap()
                .collect();
            assert_eq!(before.len(), after.len(), "реимпорт не плодит файлов");
        });
    }

    /// Наклон вокруг X (этап 19): эйлеров поворот переживает импорт —
    /// мировая матрица каждой ноды восстанавливается из авторских полей.
    #[test]
    fn tilted_rotation_survives_import() {
        // quaternion: 90° вокруг X
        let body = HIER_GLT.replace(
            "\"rotation\": [0.0, 0.70710678, 0.0, 0.70710678]",
            "\"rotation\": [0.70710678, 0.0, 0.0, 0.70710678]",
        );
        let t = TempAssets::new("tilt", "tilt.gltf", body.as_bytes());
        with_cwd(&t.0, || {
            let reg = AssetRegistry::scan(Path::new("assets"));
            import_as_prefab("meshes/tilt.gltf", &reg).expect("импорт");
            let doc_src = std::fs::read_to_string(t.0.join("assets/meshes/tilt.gesp")).unwrap();
            let scene = SceneData::from_ges_str(&doc_src, &reg).expect("читается");
            // Наклон корня (Rx 90°) живёт в group-ноде: эйлер X = ±π/2.
            let root = scene
                .groups
                .iter()
                .find(|g| g.name == "Корень")
                .expect("группа");
            assert!(
                ((root.rot_x.abs() - std::f32::consts::FRAC_PI_2).abs() < 1e-4),
                "rot_x {}",
                root.rot_x
            );
            // Локали меш-нод — чистый glTF-TRS без композиции.
            let red = scene
                .objects
                .iter()
                .find(|o| o.name == "Красный")
                .expect("нода");
            assert_eq!(red.pos, [1.0, 2.0, 3.0]);
            assert_eq!(red.rot_x, 0.0);
            let gray = scene
                .objects
                .iter()
                .find(|o| o.name == "Серый")
                .expect("нода");
            assert_eq!(gray.pos, [0.0, 0.0, 0.0]);
        });
    }

    /// Отсутствующий файл — внятная ошибка.
    #[test]
    fn missing_source_is_error() {
        let t = TempAssets::new("miss", "keep.gltf", HIER_GLT.as_bytes());
        with_cwd(&t.0, || {
            let reg = AssetRegistry::scan(Path::new("assets"));
            let err = import_as_prefab("meshes/нет.gltf", &reg).unwrap_err();
            assert!(err.contains("файла нет"), "{err}");
        });
    }

    /// BL3: базовая текстура материала (embedded PNG) извлекается в
    /// assets/textures/<stem>/, материал ноды получает GesRef {uid, путь};
    /// безымянная текстура — texture_<index>.png. PNG настоящий (1×1) —
    /// gltf::import декодирует изображения при чтении, фейк валит импорт.
    #[test]
    fn material_texture_extracted_to_asset() {
        // HIER_GLT + baseColorTexture на материале: второй буфер —
        // настоящий 1×1 PNG, data-URI.
        let body = HIER_GLT
            .replace(
                r#""buffers": [{"uri": "data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAAAAAAIA/", "byteLength": 36}],"#,
                r#""buffers": [
      {"uri": "data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAAAAAAIA/", "byteLength": 36},
      {"uri": "data:application/octet-stream;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==", "byteLength": 70}
    ],"#,
            )
            .replace(
                r#""bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": 36, "target": 34962}],"#,
                r#""bufferViews": [
      {"buffer": 0, "byteOffset": 0, "byteLength": 36, "target": 34962},
      {"buffer": 1, "byteOffset": 0, "byteLength": 70}
    ],
    "samplers": [{}],
    "textures": [{"sampler": 0, "source": 0}],
    "images": [{"bufferView": 1, "mimeType": "image/png"}],"#,
            )
            .replace(
                r#""baseColorFactor": [0.8, 0.2, 0.1, 1.0],"#,
                r#""baseColorFactor": [0.8, 0.2, 0.1, 1.0], "baseColorTexture": {"index": 0},"#,
            );
        let t = TempAssets::new("tex", "textured.gltf", body.as_bytes());
        with_cwd(&t.0, || {
            let _mats =
                crate::gltf::mesh_materials(Path::new("assets/meshes/textured.gltf"), "tex");
            let reg = AssetRegistry::scan(Path::new("assets"));
            import_as_prefab("meshes/textured.gltf", &reg).expect("импорт");
            let png = t.0.join("assets/textures/textured/texture_0.png");
            assert!(png.is_file(), "извлечённый PNG: {}", png.display());
            // Извлечённый PNG появился уже ПОСЛЕ скана reg — импорт обязан
            // перечитать реестр сам: в файле настоящий uid, а не путь-фолбэк
            // (uid: 0 рвётся при переименовании текстуры в браузере).
            let reg = AssetRegistry::scan(Path::new("assets"));
            let uid = reg
                .uid_of("textures/textured/texture_0.png")
                .expect("uid PNG");
            let doc_src = std::fs::read_to_string(t.0.join("assets/meshes/textured.gesp")).unwrap();
            assert!(
                doc_src.contains(&format!("uid: {uid}")),
                "uid текстуры записан в префаб"
            );
            let scene = SceneData::from_ges_str(&doc_src, &reg).expect("шаблон читается");
            let red = scene
                .objects
                .iter()
                .find(|o| o.name == "Красный")
                .expect("нода");
            assert_eq!(
                red.material.texture.as_deref(),
                Some("assets/textures/textured/texture_0.png"),
                "текстура в материале ноды"
            );
        });
    }

    /// JPEG-текстуры (импорт): встроенное изображение image/jpeg
    /// декодируется и извлекается в кэш как PNG — кэш текстур движка
    /// PNG-only, извлечённый файл читается load_png_rgba.
    #[test]
    fn jpeg_texture_extracted_as_png() {
        // 2×2 красный JPEG — те же replace'ы, что у PNG-теста выше,
        // буфер изображения — data-URI (286 байт).
        let body = HIER_GLT
            .replace(
                r#""buffers": [{"uri": "data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAAAAAAIA/", "byteLength": 36}],"#,
                r#""buffers": [
      {"uri": "data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAAAAAAIA/", "byteLength": 36},
      {"uri": "data:image/jpeg;base64,/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAMCAgMCAgMDAwMEAwMEBQgFBQQEBQoHBwYIDAoMDAsKCwsNDhIQDQ4RDgsLEBYQERMUFRUVDA8XGBYUGBIUFRT/2wBDAQMEBAUEBQkFBQkUDQsNFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBT/wAARCAACAAIDAREAAhEBAxEB/8QAFAABAAAAAAAAAAAAAAAAAAAACP/EABQQAQAAAAAAAAAAAAAAAAAAAAD/xAAVAQEBAAAAAAAAAAAAAAAAAAAHCf/EABQRAQAAAAAAAAAAAAAAAAAAAAD/2gAMAwEAAhEDEQA/ADoDFU3/2Q==", "byteLength": 286}
    ],"#,
            )
            .replace(
                r#""bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": 36, "target": 34962}],"#,
                r#""bufferViews": [
      {"buffer": 0, "byteOffset": 0, "byteLength": 36, "target": 34962},
      {"buffer": 1, "byteOffset": 0, "byteLength": 286}
    ],
    "samplers": [{}],
    "textures": [{"sampler": 0, "source": 0}],
    "images": [{"bufferView": 1, "mimeType": "image/jpeg"}],"#,
            )
            .replace(
                r#""baseColorFactor": [0.8, 0.2, 0.1, 1.0],"#,
                r#""baseColorFactor": [0.8, 0.2, 0.1, 1.0], "baseColorTexture": {"index": 0},"#,
            );
        let t = TempAssets::new("jpeg", "jpeg_textured.gltf", body.as_bytes());
        with_cwd(&t.0, || {
            let mats =
                crate::gltf::mesh_materials(Path::new("assets/meshes/jpeg_textured.gltf"), "jpeg");
            let png = t.0.join("assets/textures/jpeg/texture_0.png");
            let (rgba, w, h) =
                crate::gltf::load_png_rgba(png.to_str().unwrap()).expect("извлечённый PNG");
            assert_eq!((w, h), (2, 2), "размеры JPEG пережили перекодирование");
            // Красный без выцветания: R максимум, G/B около нуля.
            assert!(
                rgba[0] > 200 && rgba[1] < 80 && rgba[2] < 80,
                "цвет {:?}",
                &rgba[..4]
            );
            assert_eq!(
                mats[0].texture.as_ref().map(|(k, _)| k.as_str()),
                Some("assets/textures/jpeg/texture_0.png"),
                "ключ текстуры в материале"
            );
        });
    }

    /// Мультисекционный меш (41b): материалы ОБОИХ примитивов попадают в
    /// .gesp — первый материалом ноды, второй оверрайдом поверхности.
    /// Фикстура — репозиторный two_prims.gltf (два примитива с разными
    /// материалами), читается только.
    #[test]
    fn multi_material_imports_all_surfaces() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("assets/meshes");
        let body = std::fs::read(repo.join("two_prims.gltf")).expect("фикстура репо");
        let t = TempAssets::new("two", "two_prims.gltf", &body);
        std::fs::copy(
            repo.join("two_prims.bin"),
            t.0.join("assets/meshes/two_prims.bin"),
        )
        .expect("bin фикстуры");
        with_cwd(&t.0, || {
            let reg = AssetRegistry::scan(Path::new("assets"));
            import_as_prefab("meshes/two_prims.gltf", &reg).expect("импорт");
            let doc_src =
                std::fs::read_to_string(t.0.join("assets/meshes/two_prims.gesp")).unwrap();
            let scene = SceneData::from_ges_str(&doc_src, &reg).expect("шаблон читается");
            let node = scene
                .objects
                .iter()
                .find(|o| o.name == "TwoPrims")
                .expect("меш-нода");
            assert_eq!(node.surfaces.len(), 1, "второй материал — оверрайдом");
            let s = &node.surfaces[0];
            assert_eq!(s.index, 1, "оверрайд второй поверхности");
            assert_eq!(s.name, "Синий", "авторское имя материала glTF");
            assert!(
                (s.material.albedo[2] - 0.8).abs() < 1e-5,
                "синий albedo {:?}",
                s.material.albedo
            );
            assert!((s.material.metalness - 0.5).abs() < 1e-5);
            // Материал ноды — первый примитив (красный), fast-path не тронут.
            assert!(
                (node.material.albedo[0] - 0.8).abs() < 1e-5
                    && (node.material.albedo[2] - 0.1).abs() < 1e-5,
                "красный на ноде {:?}",
                node.material.albedo
            );
        });
    }

    /// Все меш-ноды дерева (включая вложенные) — проверки материалов
    /// импорта смотрят на них, а не только на корни.
    fn mesh_nodes<'a>(nodes: &'a [GesNode], out: &mut Vec<&'a GesMesh>) {
        for n in nodes {
            if let Some(m) = n.mesh.as_ref() {
                out.push(m);
            }
            mesh_nodes(&n.children, out);
        }
    }

    /// Extract-режим (дефолт, как UE Interchange): материал источника
    /// становится отдельным .gmat рядом с мешем, .gesp
    /// ссылается на него (material + source_name). Повторный импорт не
    /// перезаписывает существующий .gmat (правки переживают), назначение
    /// чужого .gmat поверх шаблона переносится реимпортом по source_name.
    /// Inline-режим («material_mode: inline») — прежнее поведение, без .gmat.
    #[test]
    fn material_extract_and_remap_survive_reimport() {
        // Именованный материал — .gmat зовётся по авторскому имени.
        let body = HIER_GLT.replace(r#""materials": [{"#, r#""materials": [{"name": "Краска", "#);
        let t = TempAssets::new("gmat", "painted.gltf", body.as_bytes());
        with_cwd(&t.0, || {
            let reg = AssetRegistry::scan(Path::new("assets"));
            import_as_prefab("meshes/painted.gltf", &reg).expect("импорт");
            let gmat = t.0.join("assets/meshes/Краска.gmat");
            assert!(gmat.is_file(), "ассет материала: {}", gmat.display());
            let gm = crate::graphon_material::GraphonMaterial::from_gmat_str(
                &std::fs::read_to_string(&gmat).unwrap(),
            )
            .unwrap();
            assert_eq!(gm.name, "Краска");
            assert!((gm.albedo[0] - 0.8).abs() < 1e-5, "PBR-факторы из glTF");
            assert!((gm.roughness - 0.75).abs() < 1e-5);
            assert!((gm.alpha_cutoff - 0.3).abs() < 1e-5, "alphaCutoff доехал");

            // .gesp: ссылка на .gmat + source_name у материала ноды.
            let gesp = t.0.join("assets/meshes/painted.gesp");
            let doc: GesDocument =
                serde_yaml_ng::from_str(&std::fs::read_to_string(&gesp).unwrap()).unwrap();
            // Ноды могут быть вложены (Корень → Пустой → Красный) — обход в
            // глубину, как у material_remap_of.
            let mut meshes = Vec::new();
            mesh_nodes(&doc.nodes, &mut meshes);
            let node = meshes
                .iter()
                .find(|m| m.material.material.is_some())
                .expect("материал ноды получил .gmat");
            let r = node.material.material.as_ref().unwrap();
            assert_eq!(r.path, "meshes/Краска.gmat");
            assert_ne!(r.uid, 0, "uid .meta подставлен");
            // Inline-факторы остаются фолбэком при потере ассета.
            assert!((node.material.albedo[0] - 0.8).abs() < 1e-5);

            // Правка .gmat переживает реимпорт: маркер остаётся, ссылка цела.
            let edited = std::fs::read_to_string(&gmat)
                .unwrap()
                .replace("roughness: 0.75", "roughness: 0.1 # правка пользователя");
            std::fs::write(&gmat, edited).unwrap();
            import_as_prefab("meshes/painted.gltf", &reg).expect("реимпорт");
            let after = std::fs::read_to_string(&gmat).unwrap();
            assert!(
                after.contains("правка пользователя"),
                ".gmat не перезаписан реимпортом"
            );
            let doc: GesDocument =
                serde_yaml_ng::from_str(&std::fs::read_to_string(&gesp).unwrap()).unwrap();
            let mut meshes = Vec::new();
            mesh_nodes(&doc.nodes, &mut meshes);
            assert!(
                meshes.iter().any(|m| m.material.material.is_some()),
                "ссылка .gmat пережила реимпорт"
            );

            // Назначение СВОЕГО .gmat материалу ноды шаблона: реимпорт
            // переносит его по ключу ремапа (имя меша), не затирая inline.
            let mine = crate::graphon_material::GraphonMaterial::new("Мой материал");
            std::fs::create_dir_all(t.0.join("assets/materials")).unwrap();
            std::fs::write(
                t.0.join("assets/materials/mine.gmat"),
                mine.to_gmat_string().unwrap(),
            )
            .unwrap();
            let mine_uid =
                asset_ids::ensure_uid(&t.0.join("assets/materials/mine.gmat"), MetaKind::Material)
                    .unwrap();
            let mut doc: GesDocument =
                serde_yaml_ng::from_str(&std::fs::read_to_string(&gesp).unwrap()).unwrap();
            fn assign_mine(nodes: &mut [GesNode], mine_uid: u64) {
                for n in nodes {
                    if let Some(m) = n.mesh.as_mut() {
                        if m.material.material.is_some() {
                            m.material.material = Some(GesRef {
                                uid: mine_uid,
                                path: "materials/mine.gmat".into(),
                            });
                        }
                    }
                    assign_mine(&mut n.children, mine_uid);
                }
            }
            assign_mine(&mut doc.nodes, mine_uid);
            std::fs::write(&gesp, serde_yaml_ng::to_string(&doc).unwrap()).unwrap();
            import_as_prefab("meshes/painted.gltf", &reg).expect("реимпорт с ремапом");
            let doc: GesDocument =
                serde_yaml_ng::from_str(&std::fs::read_to_string(&gesp).unwrap()).unwrap();
            let mut meshes = Vec::new();
            mesh_nodes(&doc.nodes, &mut meshes);
            let m = meshes
                .iter()
                .find(|m| m.material.material.is_some())
                .expect("назначение не потерялось");
            assert_eq!(
                m.material.material.as_ref().unwrap().path,
                "materials/mine.gmat",
                "ремап имя→ассет: назначение пользователя выиграло у автосозданного"
            );
        });
    }

    /// Inline-режим («material_mode: inline» в .meta): прежнее поведение —
    /// .gmat не создаются, материал ноды без ссылки.
    #[test]
    fn material_inline_mode_skips_gmat() {
        let body = HIER_GLT.replace(r#""materials": [{"#, r#""materials": [{"name": "Краска", "#);
        let t = TempAssets::new("inline", "inline_mat.gltf", body.as_bytes());
        with_cwd(&t.0, || {
            let src = Path::new("assets/meshes/inline_mat.gltf");
            assert!(asset_ids::set_material_mode(
                src,
                asset_ids::MaterialMode::Inline
            ));
            let reg = AssetRegistry::scan(Path::new("assets"));
            import_as_prefab("meshes/inline_mat.gltf", &reg).expect("импорт");
            assert!(
                !t.0.join("assets/materials/inline_mat").exists(),
                ".gmat не создаются"
            );
            let doc: GesDocument = serde_yaml_ng::from_str(
                &std::fs::read_to_string(t.0.join("assets/meshes/inline_mat.gesp")).unwrap(),
            )
            .unwrap();
            let mut meshes = Vec::new();
            mesh_nodes(&doc.nodes, &mut meshes);
            assert!(
                meshes.iter().all(|m| m.material.material.is_none()),
                "без ссылок .gmat"
            );
        });
    }

    /// Спавн прямой ссылки при extract: поверхность и объектный слот связаны
    /// с .gmat (uid ≠ 0), второй спавн берёт тот же ассет.
    #[test]
    fn spawn_links_material_asset() {
        let body = HIER_GLT.replace(r#""materials": [{"#, r#""materials": [{"name": "Краска", "#);
        let t = TempAssets::new("spawn", "spawnable.gltf", body.as_bytes());
        with_cwd(&t.0, || {
            let mut world = crate::world::World::new();
            let mut session = crate::editor::test_session();
            let spawned = world.instances.len();
            session.spawn_mesh_at(
                &mut world,
                (100.0, 100.0),
                (200, 200),
                "file:meshes/spawnable.gltf#Tri",
            );
            assert_eq!(world.instances.len(), spawned + 1, "добавлен один объект");
            let uid = world.instances.last().unwrap().instance.material_asset;
            assert_ne!(uid, 0, "объектный слот связан с .gmat");
            assert_eq!(
                world.instances.last().unwrap().instance.surface_mats[&0].material_asset,
                uid,
                "поверхность 0 на том же ассете"
            );
            assert!(
                Path::new("assets/meshes/Краска.gmat").is_file(),
                ".gmat создан лениво при спавне рядом с мешем"
            );
            session.spawn_mesh_at(
                &mut world,
                (100.0, 100.0),
                (200, 200),
                "file:meshes/spawnable.gltf#Tri",
            );
            assert_eq!(
                world.instances.last().unwrap().instance.material_asset,
                uid,
                "второй спавн — тот же ассет"
            );
        });
    }

    /// Новые круговые/закрытые примитивы получают отдельный односторонний
    /// DefaultClosed.gmat; открытый plane сохраняет двусторонний Default.gmat.
    /// Ассеты создаются лениво, повторный спавн переиспользует UID.
    #[test]
    fn primitive_spawn_links_default_material() {
        use graphon_render::shader_graph::SgCull;
        // Свой тег песочницы: тег «spawn» занят соседним тестом — TempAssets
        // при создании вытирает общий корень (гонка параллельных тестов).
        let t = TempAssets::new("spawn_def", "spawnable.gltf", HIER_GLT.as_bytes());
        with_cwd(&t.0, || {
            let mut world = crate::world::World::new();
            let mut session = crate::editor::test_session();
            let closed = "assets/materials/DefaultClosed.gmat";
            let open = "assets/materials/Default.gmat";
            let read = |path| {
                let body = std::fs::read_to_string(path).unwrap();
                crate::graphon_material::GraphonMaterial::from_gmat_str(&body).unwrap()
            };
            assert!(!Path::new(closed).exists() && !Path::new(open).exists());

            session.spawn_mesh_at(&mut world, (100.0, 100.0), (200, 200), "cube");
            assert_eq!(world.instances.len(), 1, "добавлен один объект");
            let inst = world.instances.last().unwrap();
            let uid = inst.instance.material_asset;
            assert_ne!(uid, 0, "объектный слот связан с DefaultClosed.gmat");
            let sm = &inst.instance.surface_mats[&0];
            assert_eq!(sm.material_asset, uid, "поверхность 0 на том же ассете");
            assert!(
                sm.material.checker,
                "inline-фолбэк помечен шахматкой (метка untextured)"
            );
            assert_eq!(sm.material.cull, SgCull::Back);
            assert!(
                Path::new(closed).is_file(),
                ".gmat создан лениво при спавне"
            );
            assert!(!Path::new(open).exists(), "открытый дефолт пока не нужен");
            assert_eq!(read(closed).cull, SgCull::Back);
            assert_eq!(
                world.material_asset_uid_of(closed),
                Some(uid),
                "мир прогрузил ассет (инспектор покажет имя)"
            );
            assert_eq!(
                world.resolve_material_asset(uid).unwrap().cull,
                SgCull::Back
            );
            let initial_closed_bytes = std::fs::read(closed).unwrap();

            session.spawn_mesh_at(&mut world, (100.0, 100.0), (200, 200), "sphere");
            assert_eq!(world.instances.len(), 2);
            let sphere = &world.instances.last().unwrap().instance;
            assert_eq!(
                sphere.material_asset, uid,
                "второй закрытый спавн — тот же ассет"
            );
            assert_eq!(sphere.surface_mats[&0].material_asset, uid);
            assert_eq!(sphere.surface_mats[&0].material.cull, SgCull::Back);

            session.spawn_mesh_at(&mut world, (100.0, 100.0), (200, 200), "plane");
            assert_eq!(world.instances.len(), 3);
            let plane = &world.instances.last().unwrap().instance;
            let open_uid = plane.material_asset;
            assert_ne!(open_uid, 0);
            assert_ne!(
                open_uid, uid,
                "открытый меш получает отдельный двусторонний ассет"
            );
            assert_eq!(plane.surface_mats[&0].material_asset, open_uid);
            assert_eq!(plane.surface_mats[&0].material.cull, SgCull::Off);
            assert!(plane.surface_mats[&0].material.checker);
            assert!(Path::new(open).is_file());
            assert_eq!(world.material_asset_uid_of(open), Some(open_uid));
            assert_eq!(read(open).cull, SgCull::Off);
            assert_eq!(
                world.resolve_material_asset(open_uid).unwrap().cull,
                SgCull::Off
            );
            assert_eq!(std::fs::read(closed).unwrap(), initial_closed_bytes);
            assert_eq!(world.material_asset_uid_of(closed), Some(uid));
        });
    }

    /// Репо-смоук (18b/18c): crystal.gltf → meshes/crystal.gesp рядом с
    /// source (артефакт смоук-сцены import_smoke.ges), шаблон читается
    /// SceneData и ссылается на меш через обычный диспетчер. CWD-лочка —
    /// с остальными CWD-тестами.
    ///
    /// Файл в репо коммитится: когда он есть — только чтение и проверка,
    /// иначе каждый cargo test перезаписывал бы ассет (плывущий mtime →
    /// скан реестра перезаписывает .meta → вечный git-дифф). Импорт —
    /// только для первого создания.
    #[test]
    fn crystal_import_as_prefab_repo_smoke() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .to_path_buf();
        if !repo.join("assets/meshes/crystal.gltf").is_file() {
            return;
        }
        with_cwd(&repo, || {
            let reg = AssetRegistry::scan(Path::new("assets"));
            let gesp = repo.join("assets/meshes/crystal.gesp");
            if !gesp.is_file() {
                let info = import_as_prefab("meshes/crystal.gltf", &reg).expect("импорт");
                assert_eq!(info.rel, "meshes/crystal.gesp");
                assert_eq!(info.mesh_nodes, 1);
                assert_eq!(info.groups, 0, "у crystal единственный узел с мешом");
            }

            let src = std::fs::read_to_string(&gesp).unwrap();
            let scene = SceneData::from_ges_str(&src, &reg).expect("шаблон читается");
            assert_eq!(scene.objects.len(), 1);
            assert_eq!(scene.objects[0].mesh, "file:meshes/crystal.gltf#Crystal");
        });
    }
    /// SG14b: «Импорт как граф» — .wgsl кодогена → соседний .gsg с .meta;
    /// вотчер перегенерирует только уже импортированные (чужие .wgsl
    /// графов не плодят).
    #[test]
    fn wgsl_import_creates_sibling_gsg() {
        // Эталонный WGSL — генерация из минимального графа (SG14a).
        let g = graphon_render::shader_graph::ShaderGraph::new_surface("тест");
        let (tpl, _) = graphon_render::shader_graph::template_for(
            graphon_render::shader_graph::SgKind::Surface,
        )
        .unwrap();
        let src = graphon_render::shader_graph::fragment_source(tpl, Some(&g)).unwrap();

        let root = std::env::temp_dir().join(format!("ge_import_wgsl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets").join("shader_graphs")).unwrap();
        std::fs::write(
            root.join("assets").join("shader_graphs").join("gen.wgsl"),
            &src,
        )
        .unwrap();
        struct T(PathBuf);
        impl Drop for T {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let t = T(root);
        with_cwd(&t.0, || {
            let gsg_rel = import_wgsl_as_graph("shader_graphs/gen.wgsl").expect("импорт");
            assert_eq!(gsg_rel, "shader_graphs/gen.gsg");
            let text = std::fs::read_to_string(Path::new("assets").join(&gsg_rel)).unwrap();
            let back = graphon_render::shader_graph::ShaderGraph::from_gsg_str(&text)
                .expect("канонический .gsg");
            assert_eq!(back.kind, graphon_render::shader_graph::SgKind::Surface);
            assert!(
                Path::new("assets/shader_graphs/gen.gsg.meta").is_file(),
                ".meta записан"
            );
            // Вотчер: смена .wgsl — перегенерация (SG24c: барьер свежести
            // требует, чтобы источник был новее .gsg, — переписываем его).
            std::fs::write(
                Path::new("assets").join("shader_graphs").join("gen.wgsl"),
                &src,
            )
            .unwrap();
            assert!(regen_wgsl_graph_if_exists("shader_graphs/gen.wgsl").is_some());
            // SG24c/фикс: повторный импорт БЕЗ смены источника не затирает
            // .gsg (он мог правиться в панели после прошлого импорта) —
            // существующий граф открывается как есть, байт в байт.
            let before = std::fs::read(Path::new("assets").join(&gsg_rel)).unwrap();
            let again = import_wgsl_as_graph("shader_graphs/gen.wgsl")
                .expect("свежий .gsg открывается, а не отказывает");
            assert_eq!(again, gsg_rel);
            let after = std::fs::read(Path::new("assets").join(&gsg_rel)).unwrap();
            assert_eq!(before, after, "повторный импорт не переписал .gsg");
            // Неимпортированный — графов не плодит.
            std::fs::write(
                Path::new("assets").join("shader_graphs").join("raw.wgsl"),
                &src,
            )
            .unwrap();
            assert!(regen_wgsl_graph_if_exists("shader_graphs/raw.wgsl").is_none());
            assert!(!Path::new("assets/shader_graphs/raw.gsg").exists());
        });
    }

    /// SG20f: рукописный .wgsl (движковый light-пасс) — ни шаблон кодогена,
    /// ни контракт SG16 → универсальный импорт в свободный граф: .gsg
    /// (kind=free), .gsf функций в библиотеку, вызовы привязаны к ней
    /// (не плейсхолдеры fn:), вотчер перегенерирует соседний .gsg.
    #[test]
    fn wgsl_import_free_fallback_light() {
        let src = include_str!("../../../shaders/light.wgsl");
        let root = std::env::temp_dir().join(format!("ge_import_free_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets").join("shader_graphs")).unwrap();
        std::fs::write(
            root.join("assets").join("shader_graphs").join("light.wgsl"),
            src,
        )
        .unwrap();
        struct T(PathBuf);
        impl Drop for T {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let t = T(root);
        with_cwd(&t.0, || {
            let gsg_rel = import_wgsl_as_graph("shader_graphs/light.wgsl").expect("импорт");
            assert_eq!(gsg_rel, "shader_graphs/light.gsg");
            let text = std::fs::read_to_string(Path::new("assets").join(&gsg_rel)).unwrap();
            let back = graphon_render::shader_graph::ShaderGraph::from_gsg_str(&text)
                .expect("канонический .gsg");
            assert_eq!(back.kind, graphon_render::shader_graph::SgKind::Free);
            // Пользовательские fn -> .gsf: с 2026-11-11 шейдинг вынесен в
            // shading.wgsl (общий с forward-пассом) — у оболочки light.wgsl
            // своих функций нет; механика .gsf покрыта тестами импортёра
            // SG20f на других источниках.
            // Каталог functions/ создаётся только при наличии функций —
            // у оболочки их нет, каталога может не быть.
            let _gsf_count = std::fs::read_dir("assets/shader_graphs/functions")
                .map(|d| {
                    d.flatten()
                        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("gsf"))
                        .count()
                })
                .unwrap_or(0);
            // Граф непуст: тело fs_deferred_light (декод gbuffer + вызовы
            // шейдинга) пережило импорт. Специфика нод покрыта тестами
            // SG20f в graphon_render (шейдинг с 2026-11-11 — во внешнем
            // shading.wgsl, импорт #import не раскрывает).
            assert!(!back.nodes.is_empty(), "граф пуст");
            // Вотчер: правка .wgsl перегенерирует соседний .gsg (SG24c:
            // барьер свежести — источник обязан стать новее .gsg).
            std::fs::write(
                Path::new("assets").join("shader_graphs").join("light.wgsl"),
                src,
            )
            .unwrap();
            assert!(regen_wgsl_graph_if_exists("shader_graphs/light.wgsl").is_some());
        });
    }

    /// glTF-фикстура LOD-группы: Tree_LOD0/LOD1 (группа 49b), рядом
    /// обычный меш «Куст»; пустышки: «Сова» — ребёнок LOD0, «Гнездо» —
    /// ребёнок LOD1. Буфер — общий data-URI из HIER_GLT.
    const LOD_GLT: &str = r#"{
  "asset": {"version": "2.0"},
  "scene": 0,
  "scenes": [{"nodes": [0, 1, 2]}],
  "nodes": [
    {"name": "Tree_LOD0", "mesh": 0, "translation": [5.0, 0.0, 0.0], "children": [3]},
    {"name": "Tree_LOD1", "mesh": 1, "children": [4]},
    {"name": "Куст", "mesh": 2},
    {"name": "Сова"},
    {"name": "Гнездо"}
  ],
  "meshes": [
    {"name": "Tree_LOD0", "primitives": [{"attributes": {"POSITION": 0}}]},
    {"name": "Tree_LOD1", "primitives": [{"attributes": {"POSITION": 0}}]},
    {"name": "Bush", "primitives": [{"attributes": {"POSITION": 0}}]}
  ],
  "buffers": [{"uri": "data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAAAAAAIA/", "byteLength": 36}],
  "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": 36, "target": 34962}],
  "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 0, 1]}]
}"#;

    /// LOD-группа (49b) при импорте схлопывается в ОДИН объект: члены
    /// 1..n отдельных объектов не создают (иначе каждый, зафиксированный
    /// пином ссылки на свой уровень, рисовал бы его — все уровни разом);
    /// объект LOD0 ссылается на `#base` (рендер сам выбирает уровень),
    /// имя объекта — без LOD-суффикса; дети пропущенного члена переносятся
    /// к родителю. Обычные меши и пустышки не тронуты.
    #[test]
    fn lod_group_collapses_to_single_object() {
        let t = TempAssets::new("lod", "lod.gltf", LOD_GLT.as_bytes());
        with_cwd(&t.0, || {
            let reg = AssetRegistry::scan(Path::new("assets"));
            let info = import_as_prefab("meshes/lod.gltf", &reg).expect("импорт");
            assert_eq!(info.mesh_nodes, 2, "объект группы (LOD0) + Куст");

            let doc_src = std::fs::read_to_string(t.0.join("assets/meshes/lod.gesp")).unwrap();
            let scene = SceneData::from_ges_str(&doc_src, &reg).expect("читается");
            assert_eq!(scene.objects.len(), 2);
            let tree = scene
                .objects
                .iter()
                .find(|o| o.name == "Tree")
                .expect("один объект группы");
            assert_eq!(
                tree.mesh, "file:meshes/lod.gltf#Tree",
                "ссылка на base группы"
            );
            assert_eq!(tree.pos, [5.0, 0.0, 0.0], "трансформ от ноды LOD0");
            assert!(
                scene.objects.iter().all(|o| o.name != "Tree_LOD1"),
                "член группы объектом не стал"
            );
            let bush = scene
                .objects
                .iter()
                .find(|o| o.name == "Куст")
                .expect("обычный меш на месте");
            assert_eq!(bush.mesh, "file:meshes/lod.gltf#Bush");
            // Дети: «Сова» у объекта Tree, «Гнездо» (ребёнок пропущенного
            // члена) перенесена к корню.
            let groups = &scene.groups;
            let sova = groups.iter().find(|g| g.name == "Сова").expect("пустышка");
            assert_eq!(sova.parent, Some(tree.id));
            let gnezdo = groups
                .iter()
                .find(|g| g.name == "Гнездо")
                .expect("перенесена");
            assert_eq!(gnezdo.parent, None, "ребёнок члена — к родителю члена");
        });
    }
}

/// «Импорт как граф» (SG14a/b): .wgsl, порождённый кодогеном шейдер-графов,
/// → соседний .gsg (тот же stem). Чистая функция над файлами — мир не трогается.
/// `only_existing` — режим вотчера: перегенерировать только если .gsg уже есть.
pub fn import_wgsl_as_graph(rel: &str) -> Result<String, String> {
    let source = Path::new(asset_ids::ASSETS_ROOT).join(rel);
    if !source.is_file() {
        return Err(format!("импорт графа {rel}: файла нет"));
    }
    let text = std::fs::read_to_string(&source).map_err(|e| format!("импорт графа {rel}: {e}"))?;
    // SG19c: сперва кодоген-вывод (round-trip), при NotTemplate — рукописный
    // шейдер по контракту SG16; не сошёлся и он — универсальный импорт
    // (SG20f): произвольный .wgsl → свободный граф (kind=free).
    // Причина отказа SG16 не глотается (SG23a): уходит в итоговую ошибку —
    // иначе пользователь видит только вердикт универсального импорта.
    let (mut graph, fn_graphs) =
        match graphon_render::shader_graph_import::wgsl_to_graph_full(&text) {
            Ok(r) => r,
            Err(e)
                if matches!(
                    e,
                    graphon_render::shader_graph_import::SgImportError::NotTemplate
                ) =>
            {
                let stem = source
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("импорт");
                match graphon_render::shader_graph_import::handwritten_to_graph(&text, stem) {
                    Ok(r) => r,
                    Err(sg16) => {
                        match graphon_render::shader_graph_universal::wgsl_to_free_graph(
                            &text, stem,
                        ) {
                            Ok(r) => r,
                            Err(universal) => {
                                return Err(format!(
                                    "импорт графа {rel}: {universal}; контракт SG16: {sg16}"
                                ));
                            }
                        }
                    }
                }
            }
            Err(e) => return Err(format!("импорт графа {rel}: {e}")),
        };
    // Функции (SG19): каждое тело — .gsf в shader_graphs/functions/;
    // существующая библиотека ищется по имени графа, отсутствующая
    // создаётся. Пины вызовов переписываются на реальные (uid, путь).
    let fn_paths = linkup_functions(&fn_graphs)?;
    for node in &mut graph.nodes {
        if let graphon_render::shader_graph::SgNodeKind::FunctionCall {
            name, uid, path, ..
        } = &mut node.kind
        {
            let placeholder = format!("fn:{name}");
            if path == &placeholder {
                if let Some((u, p)) = fn_paths.get(name.as_str()) {
                    *uid = *u;
                    *path = p.clone();
                }
            }
        }
    }
    let canonical = graph
        .to_gsg_string()
        .map_err(|e| format!("импорт графа {rel}: {e}"))?;
    let gsg = source.with_extension("gsg");
    // SG24c/фикс: .gsg свежее источника — после прошлого импорта правили
    // граф (панель/руками). Затирать нельзя, но и отказывать в открытии
    // неверно: двойной клик по .wgsl просто открывает существующий граф.
    // Перегенерация происходит, когда источник НОВЕЕ (правка .wgsl —
    // вотчер, либо запись ниже).
    if gsg.is_file() {
        let gsg_newer = match (std::fs::metadata(&gsg), std::fs::metadata(&source)) {
            (Ok(g), Ok(w)) => match (g.modified(), w.modified()) {
                (Ok(gm), Ok(wm)) => gm > wm,
                _ => false,
            },
            _ => false,
        };
        if gsg_newer {
            let gsg_rel = gsg
                .strip_prefix(asset_ids::ASSETS_ROOT)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| rel.replace(".wgsl", ".gsg"));
            log::info!("импорт графа {rel}: .gsg свежее источника — открыт существующий граф");
            return Ok(gsg_rel);
        }
    }
    std::fs::write(&gsg, canonical).map_err(|e| format!("импорт графа {rel}: {e}"))?;
    if asset_ids::ensure_uid(&gsg, MetaKind::ShaderGraph).is_none() {
        log::warn!("импорт графа {rel}: .meta не записан");
    }
    let gsg_rel = gsg
        .strip_prefix(asset_ids::ASSETS_ROOT)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| rel.replace(".wgsl", ".gsg"));
    Ok(gsg_rel)
}

/// Библиотека функций (SG19): «сначала ищи — потом создавай». Каждое тело
/// из импортируемого кода ищется в `shader_graphs/functions/*.gsf` по имени
/// графа (совпадение имени = та же функция); не нашлось — создаётся
/// `<имя>.gsf` (+.meta). Возвращает имя → (uid, rel-путь).
fn linkup_functions(
    fn_graphs: &[graphon_render::ShaderGraph],
) -> Result<std::collections::BTreeMap<String, (u64, String)>, String> {
    use graphon_render::shader_graph::SgKind;
    let root = Path::new(asset_ids::ASSETS_ROOT);
    let dir = root.join("shader_graphs/functions");
    // Индекс существующей библиотеки: имя графа → (uid, rel).
    let mut library: std::collections::BTreeMap<String, (u64, String)> =
        std::collections::BTreeMap::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("gsf") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            let Ok(g) = graphon_render::ShaderGraph::from_gsg_str(&text) else {
                continue;
            };
            if g.kind != SgKind::Function {
                continue;
            }
            let uid = asset_ids::ensure_uid(&p, MetaKind::ShaderFunction).unwrap_or(0);
            let rel = p
                .strip_prefix(root)
                .map(|x| x.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            library.insert(g.name.clone(), (uid, rel));
        }
    }
    let mut out = std::collections::BTreeMap::new();
    for g in fn_graphs {
        if let Some(hit) = library.get(&g.name) {
            out.insert(g.name.clone(), hit.clone());
            continue;
        }
        // Свободное имя файла (коллизия файла без совпадения имени графа).
        let mut file_rel = format!("shader_graphs/functions/{}.gsf", g.name);
        let mut path = root.join(&file_rel);
        let mut i = 1;
        while path.exists() {
            file_rel = format!("shader_graphs/functions/{}_{}.gsf", g.name, i);
            path = root.join(&file_rel);
            i += 1;
        }
        let canonical = g
            .to_gsg_string()
            .map_err(|e| format!("функция «{}»: {e}", g.name))?;
        std::fs::create_dir_all(root.join("shader_graphs/functions"))
            .map_err(|e| format!("папка функций: {e}"))?;
        std::fs::write(&path, canonical).map_err(|e| format!("запись {}: {e}", file_rel))?;
        let uid = asset_ids::ensure_uid(&path, MetaKind::ShaderFunction)
            .ok_or_else(|| format!("{}: .meta не записан", file_rel))?;
        log::info!("создана функция {file_rel} (uid {uid})");
        let hit = (uid, file_rel.clone());
        library.insert(g.name.clone(), hit.clone());
        out.insert(g.name.clone(), hit);
    }
    Ok(out)
}

/// Вотчер (SG14b): правка .wgsl перегенерирует соседний .gsg — но только
/// если импорт уже делался (иначе чужие .wgsl в assets/ не плодят графы).
pub fn regen_wgsl_graph_if_exists(rel: &str) -> Option<String> {
    let gsg = Path::new(asset_ids::ASSETS_ROOT)
        .join(rel)
        .with_extension("gsg");
    if gsg.is_file() {
        import_wgsl_as_graph(rel).ok()
    } else {
        None
    }
}
