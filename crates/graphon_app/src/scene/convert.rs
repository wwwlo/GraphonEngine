//! Конверсия ges↔scene: резолв ссылок по реестру, to_ges/from_ges,
//! walk_nodes (дерево нод → плоские коллекции), YAML-хелперы значений.
//!
//! (этап R5: механический вынос из scene.rs без изменения логики)

use super::*;
use std::collections::HashMap;

/// Путь ассета из GesRef: uid выигрывает у пути (реестр), суффикс
/// «#имя» меш-ссылки переносится на актуальный путь.
pub(crate) fn resolve_ref(reg: &AssetRegistry, r: &GesRef) -> String {
    let mut discarded = Vec::new();
    resolve_ref_into(reg, r, &mut discarded)
}

/// То же с накоплением предупреждений: загрузка сцены собирает их для
/// сводки редактора (resolve_ref вне загрузки просто логирует).
pub(crate) fn resolve_ref_into(
    reg: &AssetRegistry,
    r: &GesRef,
    warnings: &mut Vec<String>,
) -> String {
    if r.uid != 0 {
        match reg.path_of(r.uid) {
            Some(rel) => {
                return match r.path.split_once('#') {
                    Some((_, name)) => format!("{rel}#{name}"),
                    None => rel.to_string(),
                };
            }
            None => {
                let message = format!(
                    "ассет uid {} не найден в реестре — путь-фолбэк «{}»",
                    r.uid, r.path
                );
                log::warn!("{message}");
                warnings.push(message);
            }
        }
    }
    r.path.clone()
}

/// Ключ меша в библиотеке из GesRef: "procedural:X" → "X" (голые
/// "plane"/"cube"/"sphere" из рук — тоже процедурные), иначе
/// "file:путь[#имя]".
pub(crate) fn mesh_key(reg: &AssetRegistry, r: &GesRef) -> String {
    let mut discarded = Vec::new();
    mesh_key_into(reg, r, &mut discarded)
}

/// То же с накоплением предупреждений (uid-фолбэки — в сводку загрузки).
pub(crate) fn mesh_key_into(reg: &AssetRegistry, r: &GesRef, warnings: &mut Vec<String>) -> String {
    let path = resolve_ref_into(reg, r, warnings);
    let procedural = path.strip_prefix("procedural:").unwrap_or(&path);
    match procedural {
        "plane" | "cube" | "sphere" => procedural.to_string(),
        _ => format!("file:{path}"),
    }
}

/// GesRef из ключа меша в библиотеке: "plane" → "procedural:plane",
/// "file:meshes/x.glb#Body" → путь "meshes/x.glb#Body" + uid из реестра.
pub(crate) fn mesh_ref(key: &str, reg: Option<&AssetRegistry>) -> GesRef {
    match key {
        "plane" | "cube" | "sphere" => GesRef {
            uid: 0,
            path: format!("procedural:{key}"),
        },
        _ => {
            let body = key.strip_prefix("file:").unwrap_or(key);
            let rel = body.split('#').next().unwrap_or(body);
            let uid = reg.and_then(|r| r.uid_of(rel)).unwrap_or(0);
            GesRef {
                uid,
                path: body.to_string(),
            }
        }
    }
}

/// Ключ ассета в библиотеке из GesRef: текстуры/звук живут под префиксом
/// "assets/" (procedural:* и уже полные пути — как есть).
pub(crate) fn asset_key(reg: &AssetRegistry, r: &GesRef) -> String {
    let mut discarded = Vec::new();
    asset_key_into(reg, r, &mut discarded)
}

/// То же с накоплением предупреждений (uid-фолбэки — в сводку загрузки).
pub(crate) fn asset_key_into(
    reg: &AssetRegistry,
    r: &GesRef,
    warnings: &mut Vec<String>,
) -> String {
    let path = resolve_ref_into(reg, r, warnings);
    if path.starts_with("procedural:") || path.starts_with("assets/") {
        path
    } else {
        format!("assets/{path}")
    }
}

/// Keep the originally authored UID *and* fallback path if the asset is missing
/// or a different graph occupies that path. Never execute an unrelated .geb.
pub(crate) fn missing_behavior_ref(key: &str) -> Option<GesRef> {
    let (uid,path) = key.strip_prefix("@missing-geb:")?.split_once(':')?;
    Some(GesRef {uid:u64::from_str_radix(uid,16).ok()?,path:path.to_owned()})
}
fn behavior_asset_key_into(reg: &AssetRegistry, r: &GesRef, warnings:&mut Vec<String>)->String {
    if r.uid != 0 && reg.path_of(r.uid).is_none() {
        let disk=crate::gltf::resolve_asset_path(&r.path);
        if r.path.is_empty() || crate::asset_ids::read_meta(&disk).is_none_or(|m| m.uid!=r.uid) {
            warnings.push(format!("Behavior Graph uid {} недоступен: {}",r.uid,r.path));
            return format!("@missing-geb:{:016x}:{}",r.uid,r.path)
        }
    }
    asset_key_into(reg,r,warnings)
}
fn behavior_asset_ref(key:&str, reg:Option<&AssetRegistry>)->GesRef {
    missing_behavior_ref(key).unwrap_or_else(||asset_ref(key,reg))
}

/// GesRef из ключа текстуры/звука: путь в файле — относительно assets/.
pub(crate) fn asset_ref(key: &str, reg: Option<&AssetRegistry>) -> GesRef {
    let rel = key.strip_prefix("assets/").unwrap_or(key);
    let uid = reg.and_then(|r| r.uid_of(rel)).unwrap_or(0);
    GesRef {
        uid,
        path: rel.to_string(),
    }
}

/// Stamp path-only references when possible; never replace an unresolved authored UID
/// with an unrelated asset which happens to occupy its old path.
fn camera_post_refs(
    entries: &[CameraPostEntry],
    assets: Option<&AssetRegistry>,
) -> Vec<CameraPostEntry> {
    let mut entries = entries.to_vec();
    for entry in &mut entries {
        let reference = &mut entry.graph;
        let rel = reference
            .path
            .strip_prefix("assets/")
            .unwrap_or(&reference.path);
        if reference.uid == 0 {
            reference.uid = assets.and_then(|r| r.uid_of(rel)).unwrap_or(0);
        }
        reference.path = assets
            .and_then(|r| r.path_of(reference.uid))
            .unwrap_or(rel)
            .to_owned();
    }
    entries
}

pub(crate) fn deformable_to_ges(
    value: Option<&crate::deformable_assets::SceneDeformableComponents>,
    assets: Option<&AssetRegistry>,
) -> Option<crate::deformable_assets::SceneDeformableComponents> {
    let mut value = value?.clone();
    let mut stamp = |reference: &mut GesRef| {
        let path = assets
            .and_then(|r| r.path_of(reference.uid))
            .unwrap_or(&reference.path)
            .to_string();
        let generated = asset_ref(&path, assets);
        reference.path = generated.path;
        if generated.uid != 0 {
            reference.uid = generated.uid;
        }
    };
    if let Some(asset) = value.asset.as_mut() {
        stamp(asset);
    }
    if let Some(material) = value.material_asset.as_mut() {
        stamp(material);
    }
    for collider in &mut value.colliders {
        stamp(&mut collider.sdf);
    }
    Some(value)
}

fn deformable_from_ges(
    value: &crate::deformable_assets::SceneDeformableComponents,
    assets: &AssetRegistry,
    warnings: &mut Vec<String>,
) -> crate::deformable_assets::SceneDeformableComponents {
    let mut value = value.clone();
    let mut resolve = |reference: &mut GesRef| {
        let resolved = resolve_ref_into(assets, reference, warnings);
        reference.path = resolved
            .strip_prefix("assets/")
            .unwrap_or(&resolved)
            .to_string();
        if let Some(uid) = assets.uid_of(&reference.path) {
            reference.uid = uid;
        }
    };
    if let Some(asset) = value.asset.as_mut() {
        resolve(asset);
    }
    if let Some(material) = value.material_asset.as_mut() {
        resolve(material);
    }
    for collider in &mut value.colliders {
        resolve(&mut collider.sdf);
    }
    value
}

/// GesCustomParams → layout мира (42a): неузнанный kind — warn, параметр
/// пропускается (шейдер его не прочтёт).
pub(crate) fn custom_params_of(
    g: &GesCustomParams,
) -> (crate::world::CustomParamsLayout, Vec<String>) {
    use crate::world::{CustomParam, CustomParamsLayout, ParamKind};
    let mut warnings = Vec::new();
    let conv = |list: &Vec<GesCustomParam>, warnings: &mut Vec<String>| -> Vec<CustomParam> {
        list.iter()
            .filter_map(|p| match ParamKind::from_str(&p.kind) {
                Some(kind) => Some(CustomParam {
                    name: p.name.clone(),
                    kind,
                    default: p.default as f32,
                }),
                None => {
                    warnings.push(format!(
                        "кастомный параметр «{}»: тип «{}» — f32/i32/u32",
                        p.name, p.kind
                    ));
                    None
                }
            })
            .collect()
    };
    let mut layout = CustomParamsLayout::default();
    layout.surface = conv(&g.surface, &mut warnings);
    layout.material = conv(&g.material, &mut warnings);
    layout.global = conv(&g.global, &mut warnings);
    (layout, warnings)
}

/// Layout мира → GesCustomParams (авторинг, Ctrl+S).
pub(crate) fn ges_custom_params_of(l: &crate::world::CustomParamsLayout) -> GesCustomParams {
    let conv = |list: &Vec<crate::world::CustomParam>| -> Vec<GesCustomParam> {
        list.iter()
            .map(|p| GesCustomParam {
                name: p.name.clone(),
                kind: p.kind.as_str().to_string(),
                default: p.default as f64,
            })
            .collect()
    };
    GesCustomParams {
        surface: conv(&l.surface),
        material: conv(&l.material),
        global: conv(&l.global),
    }
}

pub(crate) fn ges_material(m: &SceneMaterial, reg: Option<&AssetRegistry>) -> GesMaterial {
    GesMaterial {
        albedo: m.albedo,
        roughness: m.roughness,
        metalness: m.metalness,
        emissive: m.emissive,
        checker: m.checker,
        transmission: m.transmission,
        sss_gain: m.sss_gain,
        ior: m.ior,
        glass_depth: m.glass_depth,
        cull: m.cull,
        texture: m.texture.as_ref().map(|t| asset_ref(t, reg)),
        texture_normal: m.texture_normal.as_ref().map(|t| asset_ref(t, reg)),
        texture_mr: m.texture_mr.as_ref().map(|t| asset_ref(t, reg)),
        texture_emissive: m.texture_emissive.as_ref().map(|t| asset_ref(t, reg)),
        texture_height: m.texture_height.as_ref().map(|t| asset_ref(t, reg)),
        tess: m.tess,
        shader: m.shader.as_ref().map(|t| asset_ref(t, reg)),
        material: m.material.as_ref().map(|t| asset_ref(t, reg)),
        alpha_cutoff: m.alpha_cutoff,
        forward: m.forward,
        alpha_hashed: m.alpha_hashed,
        fade_distance: m.fade_distance,
        sg_params: m.sg_params.clone(),
        custom_params: m.params.clone(),
    }
}

pub(crate) fn scene_material(g: &GesMaterial, reg: &AssetRegistry) -> SceneMaterial {
    SceneMaterial {
        albedo: g.albedo,
        roughness: g.roughness,
        metalness: g.metalness,
        emissive: g.emissive,
        checker: g.checker,
        transmission: g.transmission,
        sss_gain: g.sss_gain,
        ior: g.ior,
        glass_depth: g.glass_depth,
        cull: g.cull,
        texture: g.texture.as_ref().map(|t| asset_key(reg, t)),
        texture_normal: g.texture_normal.as_ref().map(|t| asset_key(reg, t)),
        texture_mr: g.texture_mr.as_ref().map(|t| asset_key(reg, t)),
        texture_emissive: g.texture_emissive.as_ref().map(|t| asset_key(reg, t)),
        texture_height: g.texture_height.as_ref().map(|t| asset_key(reg, t)),
        tess: g.tess,
        shader: g.shader.as_ref().map(|t| asset_key(reg, t)),
        material: g.material.as_ref().map(|t| asset_key(reg, t)),
        alpha_cutoff: g.alpha_cutoff,
        forward: g.forward,
        alpha_hashed: g.alpha_hashed,
        fade_distance: g.fade_distance,
        sg_params: g.sg_params.clone(),
        params: g.custom_params.clone(),
    }
}

/// Хост расселения: авторский вид → файловый (меш-ключ → GesRef,
/// SceneMaterial → GesMaterial; числа копируются). Легаси-ключи файла не
/// пишутся — всегда None (skip), меши едут только в `variants`.
pub(crate) fn ges_scatter_host(
    h: &crate::scene::SceneScatterHost,
    reg: Option<&AssetRegistry>,
) -> crate::scene::GesScatterHost {
    crate::scene::GesScatterHost {
        types: h
            .types
            .iter()
            .map(|t| crate::scene::GesScatterType {
                mesh: None,
                material: None,
                variants: t
                    .variants
                    .iter()
                    .map(|v| crate::scene::GesScatterVariant {
                        mesh: v.mesh.as_ref().map(|k| mesh_ref(k, reg)),
                        material: v.material.as_ref().map(|m| ges_material(m, reg)),
                    })
                    .collect(),
                variant_weights: t.variant_weights.clone(),
                density: t.density,
                spacing: t.spacing,
                slope_max_deg: t.slope_max_deg,
                slope_min_deg: t.slope_min_deg,
                scale_min: t.scale_min,
                scale_max: t.scale_max,
                rot_init: t.rot_init,
                rot_range: t.rot_range,
                align_to_normal: t.align_to_normal,
                brush_center_scale: t.brush_center_scale,
                brush_edge_scale: t.brush_edge_scale,
                brush_scale_exp: t.brush_scale_exp,
                rand_scale_offset: t.rand_scale_offset,
                noise_texture: t.noise_texture.clone(),
                noise_min: t.noise_min,
                noise_max: t.noise_max,
                noise_tile: t.noise_tile,
                z_offset_min: t.z_offset_min,
                z_offset_max: t.z_offset_max,
            })
            .collect(),
        layers: h.layers.clone(),
    }
}

/// Хост расселения: файловый вид → авторский. Битые ссылки на меш —
/// предупреждение и ключ-заглушка (как у нод): багованный слой не роняет
/// сцену, кисть его пересидирует. Легаси-одномешные типы (старше variants)
/// нормализуются в один вариант.
pub(crate) fn scene_scatter_host(
    h: &crate::scene::GesScatterHost,
    reg: &AssetRegistry,
    warnings: &mut Vec<String>,
) -> crate::scene::SceneScatterHost {
    crate::scene::SceneScatterHost {
        types: h
            .types
            .iter()
            .map(|t| {
                let variants = if t.variants.is_empty() {
                    vec![crate::scene::SceneScatterVariant {
                        mesh: t.mesh.as_ref().map(|r| mesh_key_into(reg, r, warnings)),
                        material: t.material.as_ref().map(|m| scene_material(m, reg)),
                    }]
                } else {
                    t.variants
                        .iter()
                        .map(|v| crate::scene::SceneScatterVariant {
                            mesh: v.mesh.as_ref().map(|r| mesh_key_into(reg, r, warnings)),
                            material: v.material.as_ref().map(|m| scene_material(m, reg)),
                        })
                        .collect()
                };
                crate::scene::SceneScatterType {
                    variants,
                    variant_weights: t.variant_weights.clone(),
                    density: t.density,
                    spacing: t.spacing,
                    slope_max_deg: t.slope_max_deg,
                    slope_min_deg: t.slope_min_deg,
                    scale_min: t.scale_min,
                    scale_max: t.scale_max,
                    rot_init: t.rot_init,
                    rot_range: t.rot_range,
                    align_to_normal: t.align_to_normal,
                    brush_center_scale: t.brush_center_scale,
                    brush_edge_scale: t.brush_edge_scale,
                    brush_scale_exp: t.brush_scale_exp,
                    rand_scale_offset: t.rand_scale_offset,
                    noise_texture: t.noise_texture.clone(),
                    noise_min: t.noise_min,
                    noise_max: t.noise_max,
                    noise_tile: t.noise_tile,
                    z_offset_min: t.z_offset_min,
                    z_offset_max: t.z_offset_max,
                }
            })
            .collect(),
        layers: h.layers.clone(),
    }
}

/// Ссылка на меш: "plane" | "cube" | "sphere" | "cylinder" | "cone" |
/// "torus" — процедурные, либо "file:путь#имя" — меш из файла: glTF/GLB
/// или .blend (этап 7c, Blender конвертирует при загрузке; "#имя"
/// опционально — берётся первый меш файла). Полная строка служит ключом
/// в библиотеке. Разбор ссылки в хэндл — [`resolve_mesh`].
pub(crate) fn resolve_mesh(library: &MeshLibrary, mesh: &str) -> MeshId {
    match mesh {
        "plane" => MeshId::PLANE,
        "cube" => MeshId::CUBE,
        "sphere" => MeshId::SPHERE,
        "cylinder" => MeshId::CYLINDER,
        "cone" => MeshId::CONE,
        "torus" => MeshId::TORUS,
        _ => library.id_of(mesh).unwrap_or_else(|| {
            log::warn!("меш «{mesh}» не найден в библиотеке — куб-заглушка");
            MeshId::CUBE
        }),
    }
}

/// TRS-разбор матрицы мира: (позиция, эйлеров поворот YXZ в радианах,
/// масштаб). Порядок YXZ — канонический для движка: композиция в [`trs`]
/// (world.rs) строит ровно Ry·Rx·Rz, поэтому разбор точен для любых
/// трансформ, собранных из файла. -0.0 нормализуется.
///
/// Вырожденная матрица (нулевая ось масштаба, NaN из чужого пути) даёт от
/// glam NaN-поворот — поля инспектора «залипают» в мусоре, объект исчезает,
/// сброс не спасает (мусор едет обратно в apply). Страховка: поворот в ноль,
/// масштаб — длины колонок со знаком det; позиция не конечная — ноль.
pub fn decompose_trs(m: Mat4) -> (glam::Vec3, glam::Vec3, glam::Vec3) {
    use glam::EulerRot;
    let (scale, rot, pos) = m.to_scale_rotation_translation();
    // glam возвращает углы В ПОРЯДКЕ ИМЕНИ варианта: YXZ → (y, x, z).
    let (ey, ex, ez) = rot.to_euler(EulerRot::YXZ);
    let scale = if scale.is_finite() && scale.cmpne(glam::Vec3::ZERO).all() {
        scale
    } else {
        let det = m
            .x_axis
            .truncate()
            .dot(m.y_axis.truncate().cross(m.z_axis.truncate()));
        let len = |c: glam::Vec4, sign: f32| c.truncate().length() * sign;
        log::error!("decompose_trs: вырожденная матрица {m:?} — поля обнулены до конечных");
        glam::vec3(
            len(m.x_axis, det.signum()),
            m.y_axis.truncate().length(),
            m.z_axis.truncate().length(),
        )
    };
    let rot_e = if ex.is_finite() && ey.is_finite() && ez.is_finite() {
        vec3(ex, ey, ez)
    } else {
        glam::Vec3::ZERO
    };
    let pos = pos.is_finite().then_some(pos).unwrap_or_default();
    (
        vec3(trim_zero(pos.x), trim_zero(pos.y), trim_zero(pos.z)),
        vec3(trim_zero(rot_e.x), trim_zero(rot_e.y), trim_zero(rot_e.z)),
        vec3(trim_zero(scale.x), trim_zero(scale.y), trim_zero(scale.z)),
    )
}

// ─── SceneData: демо, валидация, файл ────────────────────────────────────

impl SceneData {
    /// Ограничения на огни/декали/частицы; GPU-пул мешей растёт при загрузке.
    /// Меши и текстуры капа не имеют — раскладка рендера растёт с
    /// библиотеками (ensure_cull_capacity / ensure_textures).
    pub fn validate(&self) -> Result<(), String> {
        if self.lights.len() > MAX_POINT_LIGHTS {
            return Err(format!(
                "огней {} — кап рендера {MAX_POINT_LIGHTS}",
                self.lights.len()
            ));
        }
        if self.decals.len() > MAX_DECALS {
            return Err(format!(
                "декалей {} — кап рендера {MAX_DECALS}",
                self.decals.len()
            ));
        }
        if self.particles.len() > MAX_PARTICLE_SYSTEMS {
            return Err(format!(
                "партикл-систем {} — кап рендера {MAX_PARTICLE_SYSTEMS}",
                self.particles.len()
            ));
        }
        self.warn_references();
        Ok(())
    }

    /// Битые ссылки (id родителя/хозяина не существует) — НЕ ошибки:
    /// мир деградирует мягко (объект станет корнем, эмиттер — бездомным).
    /// Здесь — ранний сигнал автору сцены. Циклов в parent не бывает:
    /// в файле иерархия — вложенность, из дерева цикл не читается.
    pub(crate) fn warn_references(&self) {
        let mut ids: HashSet<u64> = self.objects.iter().map(|o| o.id).collect();
        ids.extend(self.groups.iter().map(|g| g.id));
        // v2: родителем может быть сущность ЛЮБОГО типа — их id тоже валидны.
        ids.extend(self.cameras.iter().map(|c| c.id));
        ids.extend(self.lights.iter().map(|l| l.id));
        ids.extend(self.decals.iter().map(|d| d.id));
        ids.extend(self.audio.iter().map(|a| a.id));
        ids.extend(self.particles.iter().map(|p| p.id));
        ids.extend(self.post_volumes.iter().map(|v| v.id));
        ids.extend(self.fog_volumes.iter().map(|v| v.id));
        ids.extend(self.reflection_probes.iter().map(|v| v.id));
        for o in &self.objects {
            if let Some(p) = o.parent {
                if !ids.contains(&p) {
                    log::warn!(
                        "сцена: «{}» — родитель id {p} не найден, объект станет корнем",
                        o.name
                    );
                }
            }
        }
        for g in &self.groups {
            if let Some(p) = g.parent {
                if !ids.contains(&p) {
                    log::warn!(
                        "сцена: пустышка «{}» — родитель id {p} не найден, станет корнем",
                        g.name
                    );
                }
            }
        }
        for e in &self.audio {
            if let Some(a) = e.parent {
                if !ids.contains(&a) {
                    log::warn!(
                        "сцена: эмиттер «{}» — родитель id {a} не найден, играет в своей позиции",
                        e.name
                    );
                }
            }
        }
        for p in &self.particles {
            if let Some(a) = p.parent {
                if !ids.contains(&a) {
                    log::warn!(
                        "сцена: частицы «{}» — родитель id {a} не найден, работают в своей позиции",
                        p.name
                    );
                }
            }
        }
    }

    /// Красивый YAML (авторский формат, diff-friendly).
    pub fn to_ges_string(&self, assets: Option<&AssetRegistry>) -> Result<String, String> {
        serde_yaml_ng::to_string(&self.to_ges(assets)).map_err(|e| format!("сериализация GES: {e}"))
    }

    /// Разбор YAML + валидация капов.
    pub fn from_ges_str(src: &str, assets: &AssetRegistry) -> Result<Self, String> {
        let doc: GesDocument =
            serde_yaml_ng::from_str(src).map_err(|e| format!("разбор GES: {e}"))?;
        Self::from_ges(doc, assets)
    }

    /// То же с внешним набором занятых id (мультисцена, аддитивная
    /// загрузка): коллизии с уже загруженными сценами перегенерируются
    /// вместе с data-level ссылками (джойнты, entity-параметры скриптов).
    pub fn from_ges_str_with_used(
        src: &str,
        assets: &AssetRegistry,
        used: &mut HashSet<u64>,
    ) -> Result<Self, String> {
        let doc: GesDocument =
            serde_yaml_ng::from_str(src).map_err(|e| format!("разбор GES: {e}"))?;
        Self::from_ges_with_used(doc, assets, used)
    }

    /// Загрузка из файла (ошибка уже содержит путь). Путь проходит через
    /// таблицу монтирования: мод может переопределить сцену/префаб по
    /// rel-пути, не меняя uid-ссылки.
    pub fn load(path: &str, assets: &AssetRegistry) -> Result<Self, String> {
        let disk = crate::asset_mounts::resolve_asset(path)
            .unwrap_or_else(|| std::path::PathBuf::from(path));
        let doc = gei::read_document(&disk)?;
        if disk.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gesp")) {
            Self::validate_prefab_document_ids(&doc)?;
        }
        Self::from_ges(doc, assets).map_err(|e| format!("{}: {e}", disk.display()))
    }

    /// Prefab patches address author-assigned IDs: scene-style ID repair
    /// would silently bind a patch to the wrong node or break it on reload.
    pub(crate) fn validate_prefab_document_ids(doc: &GesDocument) -> Result<(), String> {
        let mut ids = HashSet::new();
        let mut pending: Vec<_> = doc.nodes.iter()
            .chain(doc.scatter_fields.iter().map(|field| &field.owner))
            .collect();
        while let Some(node) = pending.pop() {
            if node.id == 0 || !ids.insert(node.id) {
                return Err(format!("префаб: нулевой или повторяющийся ID {} у «{}»", node.id, node.name));
            }
            if !node.children.is_empty()
                && !matches!(node.kind, GesKind::Mesh | GesKind::Group | GesKind::ReflectionPlane)
            {
                return Err(format!("префаб: нода {} типа {:?} не может иметь детей", node.id, node.kind));
            }
            pending.extend(&node.children);
        }
        Ok(())
    }

    /// То же с внешним набором занятых id (см. [`SceneData::from_ges_str_with_used`]).
    pub fn load_with_used(
        path: &str,
        assets: &AssetRegistry,
        used: &mut HashSet<u64>,
    ) -> Result<Self, String> {
        let disk = crate::asset_mounts::resolve_asset(path)
            .unwrap_or_else(|| std::path::PathBuf::from(path));
        let doc = gei::read_document(&disk)?;
        Self::from_ges_with_used(doc, assets, used).map_err(|e| format!("{}: {e}", disk.display()))
    }

    /// Запись в файл (родительский каталог создаётся).
    pub fn save_ges(&self, path: &str, assets: Option<&AssetRegistry>) -> Result<(), String> {
        gei::write_document(Path::new(path), self.to_ges(assets))
    }

    /// Дерево .ges из плоской сцены: объекты — вложенностью по parent-id,
    /// свет/декали — корневые ноды, эмиттеры — корневые либо дети своих
    /// хозяев (attach). Порядок корней: объекты, свет, декали, звук.
    pub fn to_ges(&self, assets: Option<&AssetRegistry>) -> GesDocument {
        let mut nodes: Vec<GesNode> = Vec::new();
        // Корни: объекты и пустышки — без родителя, родитель не найден или
        // сам на себе (руками собранная сцена могла что угодно; циклы
        // разрежутся выпадением непосещённых в корни ниже).
        let mut by_id: HashSet<u64> = self.objects.iter().map(|o| o.id).collect();
        by_id.extend(self.groups.iter().map(|g| g.id));
        let is_root = |parent: Option<u64>, id: u64| match parent {
            None => true,
            Some(p) => !by_id.contains(&p) || p == id,
        };
        let mut emitted = vec![false; self.objects.len()];
        let mut emitted_g = vec![false; self.groups.len()];
        let mut stack: HashSet<u64> = HashSet::new();
        for (i, o) in self.objects.iter().enumerate() {
            if is_root(o.parent, o.id) {
                nodes.push(tree_node(
                    self,
                    assets,
                    SceneNodeRef::Object(i),
                    &mut emitted,
                    &mut emitted_g,
                    &mut stack,
                ));
            }
        }
        for (j, g) in self.groups.iter().enumerate() {
            if is_root(g.parent, g.id) {
                nodes.push(tree_node(
                    self,
                    assets,
                    SceneNodeRef::Group(j),
                    &mut emitted,
                    &mut emitted_g,
                    &mut stack,
                ));
            }
        }
        for i in 0..self.objects.len() {
            if !emitted[i] {
                nodes.push(tree_node(
                    self,
                    assets,
                    SceneNodeRef::Object(i),
                    &mut emitted,
                    &mut emitted_g,
                    &mut stack,
                ));
            }
        }
        for j in 0..self.groups.len() {
            if !emitted_g[j] {
                nodes.push(tree_node(
                    self,
                    assets,
                    SceneNodeRef::Group(j),
                    &mut emitted,
                    &mut emitted_g,
                    &mut stack,
                ));
            }
        }
        // Камеры (этап 21 → 35a): корневые ноды kind: camera; с родителем —
        // вкладываются в меш-ноду/пустышку (иерархия камер — лист). Ненайденный
        // родитель — корень с warn (поза уже локальная: у корней local = мир).
        for c in &self.cameras {
            let node = GesNode {
                nav_source: false,
                deformable: deformable_to_ges(self.deformables.get(&c.id), assets),
                id: c.id,
                name: c.name.clone(),
                kind: GesKind::Camera,
                transform: GesTransform {
                    pos: trim_zero3(c.pos),
                    rot_x: trim_zero(c.rot_x),
                    rot_y: trim_zero(c.rot_y),
                    rot_z: trim_zero(c.rot_z),
                    scale: [1.0; 3],
                },
                physics: None,
                ragdoll: false,
                script_params: c.script_params.clone(),
                behavior_graph: c
                    .behavior_graph
                    .iter()
                    .map(|t| asset_ref(t, assets))
                    .collect(),
                enabled: true,
                tags: c.tags.clone(),
                animation: None,
                animation_nla: None,
                animation_machine: None,
                skeleton: None,
                layer: 0,
                mesh: None,
                light: None,
                decal: None,
                audio: None,
                particles: None,
                camera: Some(GesCamera {
                    fov: c.fov,
                    near: c.near,
                    far: c.far,
                    fly: c.fly,
                    active: c.active,
                    speed: c.speed,
                    sensitivity: c.sensitivity,
                    projection: c.projection,
                    post_stack: camera_post_refs(&c.post_stack, assets),
                    ortho_size: c.ortho_size,
                }),
                post_volume: None,
                fog_volume: None,
                reflection_probe: None,
                instance: None,
                children: Vec::new(),

                canvas: c.canvas.as_ref().map(|k| crate::scene::GesCanvas {
                    doc: asset_ref(&k.doc, assets),
                    order: k.order,
                    bindings: k.bindings.clone(),
                    view_model: k.view_model.clone(),
                    item_templates: k.item_templates.clone(),
                }),
                spline: None,
                reflection_plane: None,
            };
            let mut node = Some(node);
            if let Some(pid) = c.parent.filter(|p| *p != c.id) {
                match find_attach_host_mut(&mut nodes, pid) {
                    Some(host) => host.children.push(node.take().expect("node ещё не вложен")),
                    None => log::warn!(
                        "сцена: камера «{}» — родитель id {pid} не найден, нода уйдёт в корень",
                        c.name
                    ),
                }
            }
            if let Some(node) = node {
                nodes.push(node);
            }
        }
        // Пост-вольюмы (локальный пост): корневые ноды kind: post_volume,
        // с родителем — вкладываются в меш-ноду/пустышку (лист иерархии,
        // как камеры выше). Масштаб ноды = полные размеры бокса.
        for v in &self.post_volumes {
            let mut node = GesNode::bare(
                v.id,
                &v.name,
                GesKind::PostVolume,
                GesTransform {
                    pos: trim_zero3(v.pos),
                    rot_x: trim_zero(v.rot_x),
                    rot_y: trim_zero(v.rot_y),
                    rot_z: trim_zero(v.rot_z),
                    scale: trim_zero3(v.scale),
                },
            );
            node.tags = v.tags.clone();
            node.post_volume = Some(GesPostVolume {
                shape: v.shape,
                profile: {
                    let mut p = v.profile.clone();
                    p.resources.resolve_refs(assets);
                    p
                },
                unbound: v.unbound,
                priority: trim_zero(v.priority),
                blend_radius: trim_zero(v.blend_radius),
                blend_weight: trim_zero(v.blend_weight),
                settings: v.settings.clone(),
            });
            let mut node = Some(node);
            if let Some(pid) = v.parent.filter(|p| *p != v.id) {
                match find_attach_host_mut(&mut nodes, pid) {
                    Some(host) => host.children.push(node.take().expect("node ещё не вложен")),
                    None => log::warn!(
                        "сцена: пост-вольюм «{}» — родитель id {pid} не найден, нода уйдёт в корень",
                        v.name
                    ),
                }
            }
            if let Some(node) = node {
                nodes.push(node);
            }
        }
        // Туманные объёмы (локальные сферы тумана): корневые ноды
        // kind: fog_volume, с родителем — вкладываются в меш-ноду/пустышку
        // (лист иерархии, как пост-вольюмы выше). Центр — pos ноды, радиус —
        // поле раздела fog_volume (масштаб не используется).
        for v in &self.fog_volumes {
            let mut node = GesNode::bare(
                v.id,
                &v.name,
                GesKind::FogVolume,
                GesTransform {
                    pos: trim_zero3(v.pos),
                    rot_x: trim_zero(v.rot_x),
                    rot_y: trim_zero(v.rot_y),
                    rot_z: trim_zero(v.rot_z),
                    scale: trim_zero3(v.scale),
                },
            );
            node.tags = v.tags.clone();
            node.fog_volume = Some(GesFogVolume {
                medium: v.medium.clone(),
                radius: trim_zero(v.radius),
                shape: v.shape.clone(),
                box_half_extents: v.box_half_extents,
                tint: v.tint,
                density: trim_zero(v.density),
                shader: v.shader.clone(),
                texture: v.texture.clone(),
                atlas: v.atlas,
                steps: v.steps,
                shadow_steps: v.shadow_steps,
                shadow_distance: v.shadow_distance,
            });
            let mut node = Some(node);
            if let Some(pid) = v.parent.filter(|p| *p != v.id) {
                match find_attach_host_mut(&mut nodes, pid) {
                    Some(host) => host.children.push(node.take().expect("node ещё не вложен")),
                    None => log::warn!(
                        "сцена: туманный объём «{}» — родитель id {pid} не найден, нода уйдёт в корень",
                        v.name
                    ),
                }
            }
            if let Some(node) = node {
                nodes.push(node);
            }
        }
        // Reflection-пробы (Unity-style): корневые ноды
        // kind: reflection_probe, с родителем — вкладываются в меш-ноду/
        // пустышку (лист иерархии, как туманные объёмы выше). Центр сферы
        // влияния — pos ноды, параметры — раздел reflection_probe.
        for v in &self.reflection_probes {
            let mut node = GesNode::bare(
                v.id,
                &v.name,
                GesKind::ReflectionProbe,
                GesTransform {
                    pos: trim_zero3(v.pos),
                    rot_x: trim_zero(v.rot_x),
                    rot_y: trim_zero(v.rot_y),
                    rot_z: trim_zero(v.rot_z),
                    scale: [1.0; 3],
                },
            );
            node.tags = v.tags.clone();
            node.reflection_probe = Some(GesReflectionProbe {
                radius: v.radius,
                blend_distance: v.blend_distance,
                intensity: v.intensity,
                shape: v.shape.clone(),
                box_half_extents: v.box_half_extents,
                box_offset: v.box_offset,
                box_projection: v.box_projection,
                importance: v.importance,
                mode: v.mode.clone(),
                baked_rel: v.baked_rel.clone(),
            });
            let mut node = Some(node);
            if let Some(pid) = v.parent.filter(|p| *p != v.id) {
                match find_attach_host_mut(&mut nodes, pid) {
                    Some(host) => host.children.push(node.take().expect("node ещё не вложен")),
                    None => log::warn!(
                        "сцена: проба отражений «{}» — родитель id {pid} не найден, нода уйдёт в корень",
                        v.name
                    ),
                }
            }
            if let Some(node) = node {
                nodes.push(node);
            }
        }
        // Свет и декали (этап 39): с родителем — вложены в меш-ноду/
        // пустышку (иерархия — лист), без — корень. pos/rot — локальные.
        for l in &self.lights {
            let mut node = GesNode::bare(
                l.id,
                &l.name,
                GesKind::Light,
                GesTransform {
                    pos: trim_zero3(l.pos),
                    ..Default::default()
                },
            );
            node.tags = l.tags.clone();
            node.light = Some(GesLight {
                color: l.color,
                intensity: l.intensity,
                radius: l.radius,
                cast_shadows: l.cast_shadows,
                spot: l.spot.map(|s| GesSpot {
                    yaw: trim_zero(s.yaw),
                    pitch: trim_zero(s.pitch),
                    angle: trim_zero(s.angle),
                    soft: trim_zero(s.soft),
                }),
            });
            let mut node = Some(node);
            if let Some(pid) = l.parent {
                match find_attach_host_mut(&mut nodes, pid) {
                    Some(host) => host.children.push(node.take().expect("node ещё не вложен")),
                    None => log::warn!(
                        "сцена: свет «{}» — родитель id {pid} не найден, нода уйдёт в корень",
                        l.name
                    ),
                }
            }
            if let Some(node) = node {
                nodes.push(node);
            }
        }
        for d in &self.decals {
            let mut node = GesNode::bare(
                d.id,
                &format!("Декаль {}", d.id),
                GesKind::Decal,
                GesTransform {
                    pos: trim_zero3(d.center),
                    rot_x: trim_zero(d.rot[0]),
                    rot_y: trim_zero(d.rot[1]),
                    rot_z: trim_zero(d.rot[2]),
                    ..Default::default()
                },
            );
            node.tags = d.tags.clone();
            node.decal = Some(GesDecal {
                diameter: d.diameter,
                color: d.color,
                alpha: d.alpha,
                roughness: d.roughness,
                material: d.material.clone(),
            });
            let mut node = Some(node);
            if let Some(pid) = d.parent {
                match find_attach_host_mut(&mut nodes, pid) {
                    Some(host) => host.children.push(node.take().expect("node ещё не вложен")),
                    None => log::warn!(
                        "сцена: декаль {} — родитель id {pid} не найден, нода уйдёт в корень",
                        d.id
                    ),
                }
            }
            if let Some(node) = node {
                nodes.push(node);
            }
        }
        // Эмиттеры: с родителем — ребёнок меш-ноды/пустышки, без — корень.
        for e in &self.audio {
            let mut node = GesNode::bare(
                e.id,
                &e.name,
                GesKind::Audio,
                GesTransform {
                    pos: trim_zero3(e.pos),
                    ..Default::default()
                },
            );
            node.tags = e.tags.clone();
            node.audio = Some(GesAudio {
                source: e.source,
                buffer: asset_ref(&e.buffer, assets),
                bus: e.bus.clone(),
                gain: e.gain,
                pitch: e.pitch,
                looping: e.looping,
                reference_distance: e.reference_distance,
                max_distance: e.max_distance,
                send_reverb: e.send_reverb,
                send_echo: e.send_echo,
                occlusion: e.occlusion,
            });
            let mut node = Some(node);
            if let Some(pid) = e.parent {
                match find_attach_host_mut(&mut nodes, pid) {
                    Some(host) => host.children.push(node.take().expect("node ещё не вложен")),
                    None => log::warn!(
                        "сцена: эмиттер «{}» — родитель id {pid} не найден, нода уйдёт в корень",
                        e.name
                    ),
                }
            }
            if let Some(node) = node {
                nodes.push(node);
            }
        }
        // Частицы (этап 17; 39: parent): с родителем нода вкладывается
        // в меш/пустышку, без — корень.
        for pn in &self.particles {
            let node = GesNode {
                nav_source: false,
                deformable: deformable_to_ges(self.deformables.get(&pn.id), assets),
                id: pn.id,
                name: pn.name.clone(),
                kind: GesKind::Particles,
                transform: GesTransform {
                    pos: trim_zero3(pn.pos),
                    ..Default::default()
                },
                mesh: None,
                light: None,
                decal: None,
                audio: None,
                particles: Some(GesParticles {
                    params: pn.params.clone(),
                    texture: pn.params.texture.as_ref().map(|t| asset_ref(t, assets)),
                    normal_texture: pn
                        .params
                        .normal_texture
                        .as_ref()
                        .map(|t| asset_ref(t, assets)),
                    flow_texture: pn
                        .params
                        .flow_texture
                        .as_ref()
                        .map(|t| asset_ref(t, assets)),
                    distortion_texture: pn
                        .params
                        .distortion_texture
                        .as_ref()
                        .map(|t| asset_ref(t, assets)),
                    material: pn
                        .params
                        .material
                        .as_ref()
                        .filter(|m| !m.is_empty())
                        .map(|m| asset_ref(m, assets)),
                }),
                instance: None,
                camera: None,
                fog_volume: None,
                reflection_probe: None,
                post_volume: None,
                physics: None,
                ragdoll: false,
                script_params: std::collections::BTreeMap::new(),
                behavior_graph: Vec::new(),
                enabled: true,
                tags: pn.tags.clone(),
                animation: None,
                animation_nla: None,
                animation_machine: None,
                skeleton: None,
                layer: 0,
                children: Vec::new(),

                canvas: None,
                spline: None,
                reflection_plane: None,
            };
            let mut node = Some(node);
            if let Some(pid) = pn.parent {
                match find_attach_host_mut(&mut nodes, pid) {
                    Some(host) => host.children.push(node.take().expect("node ещё не вложен")),
                    None => log::warn!(
                        "сцена: частицы «{}» — родитель id {pid} не найден, нода уйдёт в корень",
                        pn.name
                    ),
                }
            }
            if let Some(node) = node {
                nodes.push(node);
            }
        }
        // Инстансы префабов (14b): свёрнутые ноды с источником и патчами.
        for inst in &self.instances {
            let mut node = GesNode::bare(inst.id, &inst.name, GesKind::Instance, inst.transform);
            node.instance = Some(GesInstance {
                source: inst.source.clone(),
                patches: inst.patches.clone(),
            });
            nodes.push(node);
        }

        // Явный порядок корней и детей (v2): стабильная сортировка по
        // child_order — id без записи остаются в порядке сборки.
        apply_hierarchy_order(&mut nodes, &self.child_order);

        // Последовательности сцены (Э9): та же нормализация, что у чтения
        // и мира (легаси `sequence` → список, кламп активного). Активный
        // ref пишется в `sequence` (совместимость старых движков), список —
        // только при >1.
        let mut sequence = self.sequence.clone();
        let mut sequences = self.sequences.clone();
        let mut active_sequence = self.active_sequence as usize;
        let mut sequence_takes = self.sequence_takes.clone();
        let mut active_take = self.active_take;
        crate::scene::normalize_sequence_refs(
            &mut sequence,
            &mut sequences,
            &mut active_sequence,
            &mut sequence_takes,
            &mut active_take,
        );
        let active_sequence_ref = sequence;
        let has_sequence = !sequences.is_empty();
        let sequences_out = if sequences.len() > 1 {
            sequences
        } else {
            Vec::new()
        };
        let sequence_takes_out = if has_sequence && sequence_takes.iter().any(|t| *t > 0) {
            sequence_takes
        } else {
            Vec::new()
        };
        GesDocument {
            scatter_fields: gei::encode_fields(&self.scatter_fields, assets),
            instance_files: Vec::new(),
            scene: GesHeader {
                prefab_packed: self.prefab_packed,
                version: GES_VERSION,
                name: self.name.clone(),
            },
            settings: GesSettings {
                alife_authoring: self.alife_authoring.clone(),
                custom_params: self.custom_params.clone(),
                camera: self.camera,
                sun: self.sun,
                ambient: self.ambient,
                audio: self.audio_settings.clone(),
                physics: self.physics.clone(),
                fog: self.fog.clone(),
                legacy_fog_enabled: None,
                ssao: self.ssao,
                sao: self.sao,
                occlusion: self.occlusion,
                shadows: self.shadows,
                sky_mode: self.sky_mode,
                atmosphere: self.atmosphere,
                weather: self.weather,
                time_of_day: self.time_of_day.clone(),
                cloud_thickness_map: self.cloud_thickness_map.clone().map(|mut asset| {
                    if let Some(reg) = assets {
                        asset.refresh_asset_identity(reg);
                    }
                    asset
                }),
                sky_env: self.sky_env_rel.clone(),
                sky_graph: self.sky_graph_rel.clone(),
                sky_intensity: self.sky_env_intensity,
                navmesh: self.navmesh_rel.clone(),
                ui_doc: self.ui_doc.clone(),
                sequence: active_sequence_ref,
                sequences: sequences_out,
                active_sequence: active_sequence as u32,
                active_take: if has_sequence { active_take } else { 0 },
                sequence_takes: sequence_takes_out,
                ui_lang: self.ui_lang.clone(),
                probe_volume: None,
                probe_volume_rel: None,
                probe_bake: Default::default(),
                planar_material_bindings: self.planar_material_bindings.clone(),
                probe_volumes: self.probe_volumes.clone(),
                // Легаси-список не пишется: пробы живут нодами
                // kind: reflection_probe (ветка to_ges выше).
                reflection_probes: Vec::new(),
                exposure: self.exposure,
                advanced_post: self.advanced_post.resolve_refs(assets),
                post_effect_order: self.post_effect_order,
                post_graphs: self
                    .post_graphs
                    .iter()
                    .map(|k| asset_ref(k, assets))
                    .collect(),
                post_params: self
                    .post_params
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.strip_prefix("assets/").unwrap_or(k).to_string(),
                            v.clone(),
                        )
                    })
                    .collect(),
                compute_graphs: self
                    .compute_graphs
                    .iter()
                    .map(|k| asset_ref(k, assets))
                    .collect(),
                compute_params: self
                    .compute_params
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.strip_prefix("assets/").unwrap_or(k).to_string(),
                            v.clone(),
                        )
                    })
                    .collect(),
                // Легаси-список не пишется: туманные объёмы живут нодами
                // kind: fog_volume (ветка to_ges выше).
                fog_volumes: Vec::new(),
            },
            nodes,
        }
    }

    /// Плоская сцена из дерева .ges: вложенность читается в parent-id
    /// объектов; трансформы света/декалей/эмиттеров композилются с
    /// предками (позиция = мировая); эмиттер-ребёнок меш-ноды получает
    /// attach = id родителя. Дубли и нули id перегенерируются.
    pub fn from_ges(doc: GesDocument, assets: &AssetRegistry) -> Result<Self, String> {
        let mut used: HashSet<u64> = HashSet::new();
        Self::from_ges_with_used(doc, assets, &mut used)
    }

    /// Плоская сцена из дерева .ges с внешним набором занятых id
    /// (аддитивная загрузка): дубли перегенерируются, data-level ссылки
    /// (джойнты, entity-параметры скриптов) следуют за новыми id.
    pub fn from_ges_with_used(
        doc: GesDocument,
        assets: &AssetRegistry,
        used: &mut HashSet<u64>,
    ) -> Result<Self, String> {
        if !doc.instance_files.is_empty() {
            return Err("сцене требуются внешние .gei: используйте загрузку по пути".into());
        }
        if !doc.settings.time_of_day.is_valid() {
            return Err("некорректные настройки времени суток сцены".into());
        }
        let version_warn = if doc.scene.version != GES_VERSION {
            let message = format!(
                "сцена «{}»: версия {} (ожидалась {GES_VERSION}) — читаю как текущую",
                doc.scene.name, doc.scene.version
            );
            log::warn!("{message}");
            Some(message)
        } else {
            None
        };
        let mut out = Self {
            name: doc.scene.name.clone(),
            scatter_fields: Vec::new(),
            prefab_packed: doc.scene.prefab_packed,
            alife_authoring: doc.settings.alife_authoring.clone(),
            camera: doc.settings.camera,
            custom_params: doc.settings.custom_params,
            objects: Vec::new(),
            deformables: BTreeMap::new(),
            lights: Vec::new(),
            sun: doc.settings.sun,
            ambient: doc.settings.ambient,
            decals: Vec::new(),
            audio: Vec::new(),
            audio_settings: doc.settings.audio,
            particles: Vec::new(),
            groups: Vec::new(),
            cameras: Vec::new(),
            post_volumes: Vec::new(),
            instances: Vec::new(),
            physics: doc.settings.physics,
            fog: {
                let mut fog = doc.settings.fog;
                fog.global_enabled = fog.global_enabled.or(doc.settings.legacy_fog_enabled);
                fog
            },
            ssao: doc.settings.ssao,
            sao: doc.settings.sao,
            occlusion: doc.settings.occlusion,
            shadows: doc.settings.shadows.validated(),
            sky_mode: doc.settings.sky_mode,
            atmosphere: doc.settings.atmosphere.validated(),
            weather: doc.settings.weather,
            time_of_day: doc.settings.time_of_day,
            cloud_thickness_map: doc.settings.cloud_thickness_map.clone().map(|mut asset| {
                asset.refresh_asset_identity(assets);
                asset
            }),
            sky_env_rel: doc.settings.sky_env.clone(),
            sky_graph_rel: doc.settings.sky_graph.clone(),
            sky_env_intensity: doc.settings.sky_intensity,
            ui_doc: doc.settings.ui_doc.clone(),
            // Э9: список последовательностей; легаси `sequence` мигрирует
            // в список одной записью, `sequence`-зеркало выставит
            // normalize_sequences ниже.
            sequence: doc.settings.sequence.clone(),
            sequences: doc.settings.sequences.clone(),
            active_sequence: doc.settings.active_sequence,
            active_take: doc.settings.active_take,
            sequence_takes: doc.settings.sequence_takes.clone(),
            ui_lang: doc.settings.ui_lang.clone(),
            navmesh_rel: doc.settings.navmesh.clone(),
            // Мультивольюмы (этап 2) + миграция легаси-полей этапа 1:
            // единственный объём старого .ges становится первой записью.
            planar_material_bindings: doc.settings.planar_material_bindings.clone(),
            probe_volumes: {
                let mut volumes = doc.settings.probe_volumes.clone();
                if volumes.is_empty() {
                    if let Some(volume) = doc.settings.probe_volume {
                        volumes.push(crate::scene::SceneProbeVolumeEntry {
                            name: "Объём".to_string(),
                            volume,
                            bake: doc.settings.probe_bake,
                            rel: doc.settings.probe_volume_rel.clone(),
                            density: 1.0,
                            density_boxes: Vec::new(),
                        });
                    }
                }
                volumes
            },
            // Легаси-формат (до переезда в ноды kind: reflection_probe):
            // каждая запись settings.reflection_probes становится корневой
            // нодой. Ноды из файла walk_nodes допишет следом.
            reflection_probes: doc
                .settings
                .reflection_probes
                .iter()
                .map(|v| SceneReflectionProbeNode {
                    id: new_scene_id(),
                    name: "Проба отражений".to_string(),
                    tags: Vec::new(),
                    parent: None,
                    pos: v.pos,
                    rot_x: 0.0,
                    rot_y: 0.0,
                    rot_z: 0.0,
                    radius: v.radius,
                    blend_distance: v.blend_distance,
                    intensity: v.intensity,
                    shape: default_probe_shape(),
                    box_half_extents: default_probe_box_extents(),
                    box_offset: [0.0; 3],
                    box_projection: false,
                    importance: 0,
                    mode: default_probe_mode(),
                    baked_rel: None,
                })
                .collect(),
            // Легаси-формат (до переезда в ноды kind: fog_volume): каждая
            // запись settings.fog_volumes становится корневой нодой.
            fog_volumes: doc
                .settings
                .fog_volumes
                .iter()
                .map(|v| SceneFogVolume {
                    scale: [1.0; 3],
                    medium: Default::default(),
                    id: new_scene_id(),
                    name: "Туманный объём".to_string(),
                    tags: Vec::new(),
                    parent: None,
                    pos: v.center,
                    rot_x: 0.0,
                    rot_y: 0.0,
                    rot_z: 0.0,
                    radius: v.radius,
                    shape: default_volume_shape(),
                    box_half_extents: default_volume_box_extents(),
                    tint: v.tint,
                    density: v.density,
                    shader: None,
                    texture: None,
                    atlas: default_volume_atlas(),
                    steps: default_volume_steps(),
                    shadow_steps: 0,
                    shadow_distance: default_volume_shadow_distance(),
                })
                .collect(),
            exposure: doc.settings.exposure,
            child_order: HierarchyOrder::default(),
            // uid-фолбэки пост-графов — тоже в сводку загрузки (заполнение
            // после литерала: out.warnings ещё не существует).
            post_graphs: Vec::new(),
            advanced_post: doc.settings.advanced_post.resolve_refs(Some(assets)),
            post_effect_order: doc.settings.post_effect_order,
            post_params: doc
                .settings
                .post_params
                .iter()
                .map(|(k, v)| {
                    (
                        asset_key(
                            assets,
                            &GesRef {
                                uid: 0,
                                path: k.clone(),
                            },
                        ),
                        v.clone(),
                    )
                })
                .collect(),
            compute_graphs: Vec::new(),
            compute_params: doc
                .settings
                .compute_params
                .iter()
                .map(|(k, v)| {
                    (
                        asset_key(
                            assets,
                            &GesRef {
                                uid: 0,
                                path: k.clone(),
                            },
                        ),
                        v.clone(),
                    )
                })
                .collect(),
            warnings: version_warn.into_iter().collect(),
        };
        if let Some(message) = out.fog.migration_warning() {
            log::warn!("{message}");
            out.warnings.push(message);
        }
        out.normalize_sequences();
        out.post_graphs = doc
            .settings
            .post_graphs
            .iter()
            .map(|r| asset_key_into(assets, r, &mut out.warnings))
            .collect();
        out.compute_graphs = doc
            .settings
            .compute_graphs
            .iter()
            .map(|r| asset_key_into(assets, r, &mut out.warnings))
            .collect();
        let mut remap: HashMap<u64, u64> = HashMap::new();
        walk_nodes(
            &doc.nodes,
            Mat4::IDENTITY,
            None,
            None,
            used,
            &mut remap,
            &mut out,
            assets,
        );
        if !remap.is_empty() {
            for plane in out.planar_material_bindings.values_mut() {
                if let Some(new_id) = remap.get(plane) { *plane = *new_id; }
            }
            // Data-level ссылки не проходят через walk_nodes — чиним их
            // по карте перегенераций (parent/attach идут по дереву и уже
            // согласованы; сирот без записи в карте не трогаем).
            for object in &mut out.objects {
                object.gameplay = remap_gameplay_entities(&object.gameplay, &remap);
            }
            for components in out.deformables.values_mut() {
                for attachment in &mut components.attachments {
                    if let Some(&reassigned) = remap.get(&attachment.target_entity) {
                        attachment.target_entity = reassigned;
                    }
                }
            }
            for j in &mut out.physics.joints {
                if let Some(r) = remap.get(&j.a) {
                    j.a = *r;
                }
                if let Some(r) = remap.get(&j.b) {
                    j.b = *r;
                }
            }
            for map in out
                .objects
                .iter_mut()
                .map(|o| &mut o.script_params)
                .chain(out.groups.iter_mut().map(|g| &mut g.script_params))
                .chain(out.cameras.iter_mut().map(|c| &mut c.script_params))
                .chain(out.lights.iter_mut().map(|l| &mut l.script_params))
            {
                for v in map.values_mut() {
                    if let crate::behavior_graph::BgValue::Entity(id) = v {
                        if let Some(&r) = remap.get(id) {
                            *id = r;
                        }
                    }
                }
            }
        }
        // Явный порядок детей (v2) — из вложенности файла, с ремапом
        // перегенерированных id (child_order у out уже Default).
        out.child_order = hierarchy_order_of_nodes(&doc.nodes, &remap);
        let mut scatter_seeds = HashSet::new();
        for field in doc.scatter_fields {
            if field.seed_id == 0
                || !scatter_seeds.insert(field.seed_id)
                || field.owner.kind != GesKind::Mesh
                || field.owner.mesh.is_none()
                || !field.owner.children.is_empty()
                || field.owner.deformable.is_some()
                || !field.basis.iter().all(|n| n.is_finite())
            {
                return Err("неверное описание поля расселения".into());
            }
            // Consume a separate scene-owned ID; do not remap any real entity's references.
            walk_nodes(
                std::slice::from_ref(&field.owner),
                Mat4::IDENTITY,
                None,
                None,
                used,
                &mut HashMap::new(),
                &mut out,
                assets,
            );
            let owner = out.objects.pop().ok_or("поле расселения без описания")?;
            out.scatter_fields.push(SceneScatterField {
                owner,
                basis: field.basis,
                seed_id: field.seed_id,
            });
        }
        out.validate()?;
        Ok(out)
    }
}

/// Ссылка на ноду дерева сцены (объект или пустышка) для сборки .ges.
pub(crate) enum SceneNodeRef {
    Object(usize),
    Group(usize),
}

/// Явный порядок детей (v2) из дерева файла: roots — верхний уровень,
/// by_parent — порядок children каждой ноды; ремап перегенерированных id
/// применяется к ключам и значениям (порядок остаётся за окончательными id).
/// Записи делаются ТОЛЬКО там, где порядок файла отличается от канонического
/// порядка сборки to_ges (объекты → пустышки → камеры → пост → туман → свет
/// → декали → звук → частицы): канонический порядок восстанавливается
/// фолбэком, поэтому сцены без явной перестановки дают пустую запись —
/// round-trip SceneData остаётся тождественным.
pub(crate) fn hierarchy_order_of_nodes(
    nodes: &[GesNode],
    remap: &HashMap<u64, u64>,
) -> HierarchyOrder {
    fn remapped(map: &HashMap<u64, u64>, id: u64) -> u64 {
        map.get(&id).copied().unwrap_or(id)
    }
    fn rank(kind: &GesKind) -> usize {
        match kind {
            GesKind::Mesh => 0,
            GesKind::Group | GesKind::ReflectionPlane => 1,
            GesKind::Camera => 2,
            GesKind::PostVolume => 3,
            GesKind::FogVolume => 4,
            GesKind::ReflectionProbe => 10,
            GesKind::Light => 5,
            GesKind::Decal => 6,
            GesKind::Audio => 7,
            GesKind::Particles => 8,
            GesKind::Instance => 9,
        }
    }
    fn walk(
        parent: Option<u64>,
        list: &[GesNode],
        order: &mut HierarchyOrder,
        remap: &HashMap<u64, u64>,
    ) {
        let ids: Vec<u64> = list.iter().map(|n| remapped(remap, n.id)).collect();
        let mut canonical: Vec<(usize, u64)> = list
            .iter()
            .map(|n| (rank(&n.kind), remapped(remap, n.id)))
            .collect();
        canonical.sort_by_key(|(r, _)| *r);
        let canon_ids: Vec<u64> = canonical.into_iter().map(|(_, id)| id).collect();
        if canon_ids != ids {
            match parent {
                Some(p) => {
                    order.by_parent.insert(p, ids.clone());
                }
                None => {
                    order.roots = ids.clone();
                }
            }
        }
        for n in list {
            if !n.children.is_empty() {
                walk(Some(remapped(remap, n.id)), &n.children, order, remap);
            }
        }
    }
    let mut order = HierarchyOrder::default();
    walk(None, nodes, &mut order, remap);
    order
}

/// Наложить явный порядок (v2) на собранное дерево: корни и дети каждой
/// ноды сортируются стабильно по рангу в порядке — id без записи остаются
/// в порядке сборки.
pub(crate) fn apply_hierarchy_order(nodes: &mut Vec<GesNode>, order: &HierarchyOrder) {
    if order.roots.len() > 1 {
        nodes.sort_by_key(|n| HierarchyOrder::rank_of(&order.roots, n.id));
    }
    for n in nodes.iter_mut() {
        if let Some(ord) = order.by_parent.get(&n.id) {
            if ord.len() > 1 && n.children.len() > 1 {
                n.children
                    .sort_by_key(|c| HierarchyOrder::rank_of(ord, c.id));
            }
        }
        apply_hierarchy_order(&mut n.children, order);
    }
}

pub(super) fn scatter_owner_node(
    o: &SceneObject,
    assets: Option<&AssetRegistry>,
    children: Vec<GesNode>,
    deformable: Option<&crate::deformable_assets::SceneDeformableComponents>,
) -> GesNode {
    GesNode {
        id: o.id,
        name: o.name.clone(),
        kind: GesKind::Mesh,
        transform: GesTransform {
            pos: trim_zero3(o.pos),
            rot_x: trim_zero(o.rot_x),
            rot_y: trim_zero(o.rot_y),
            rot_z: trim_zero(o.rot_z),
            scale: trim_zero3(o.scale),
        },
        instance: None,
        physics: o.physics,
        nav_source: o.nav_source,
        deformable: deformable_to_ges(deformable, assets),
        ragdoll: o.ragdoll,
        script_params: o.script_params.clone(),
        behavior_graph: o
            .behavior_graph
            .iter()
            .map(|t| behavior_asset_ref(t, assets))
            .collect(),
        canvas: o.canvas.as_ref().map(|c| crate::scene::GesCanvas {
            doc: asset_ref(&c.doc, assets),
            order: c.order,
            bindings: c.bindings.clone(),
            view_model: c.view_model.clone(),
            item_templates: c.item_templates.clone(),
        }),
        spline: None,
        reflection_plane: None,
        enabled: o.enabled,
        animation: o.animation.clone(),
        animation_nla: o.animation_nla.clone(),
        animation_machine: o.animation_machine.clone(),
        skeleton: o.skeleton.clone(),
        mesh: Some(GesMesh {
            component_metadata: o.component_metadata.clone(),
            gameplay: o.gameplay.clone(),
            source: mesh_ref(&o.mesh, assets),
            transparent: o.transparent,
            cast_shadows: o.cast_shadows,
            material: ges_material(&o.material, assets),
            surfaces: o
                .surfaces
                .iter()
                .map(|s| GesSurface {
                    index: s.index,
                    name: s.name.clone(),
                    material: ges_material(&s.material, assets),
                    transparent: false,
                    params: s.params.clone(),
                })
                .collect(),
            lod_override: o.lod_override,
            refl_probes: o.refl_probes.clone(),
            refl_probe_anchor: o.refl_probe_anchor,
            grass: o.grass.clone(),
            scatter: o.scatter.as_ref().map(|h| ges_scatter_host(h, assets)),
            sound_surfaces: o.sound_surfaces.clone(),
            footsteps: o.footsteps.clone(),
            interactable: o.interactable.clone(),
        }),
        light: None,
        decal: None,
        audio: None,
        particles: None,
        camera: None,
        fog_volume: None,
        reflection_probe: None,
        post_volume: None,
        tags: o.tags.clone(),
        layer: o.layer,
        children,
    }
}

/// Рекурсивная нода дерева (to_ges): дети — объекты И пустышки с
/// parent = id (вложенность = иерархия).
pub(crate) fn tree_node(
    scene: &SceneData,
    assets: Option<&AssetRegistry>,
    r: SceneNodeRef,
    emitted: &mut [bool],
    emitted_g: &mut [bool],
    stack: &mut HashSet<u64>,
) -> GesNode {
    match r {
        SceneNodeRef::Object(i) => {
            let o = &scene.objects[i];
            emitted[i] = true;
            stack.insert(o.id);
            let mut children = Vec::new();
            for (j, c) in scene.objects.iter().enumerate() {
                if c.parent == Some(o.id) && !stack.contains(&c.id) {
                    children.push(tree_node(
                        scene,
                        assets,
                        SceneNodeRef::Object(j),
                        emitted,
                        emitted_g,
                        stack,
                    ));
                }
            }
            for (j, g) in scene.groups.iter().enumerate() {
                if g.parent == Some(o.id) && !stack.contains(&g.id) {
                    children.push(tree_node(
                        scene,
                        assets,
                        SceneNodeRef::Group(j),
                        emitted,
                        emitted_g,
                        stack,
                    ));
                }
            }
            stack.remove(&o.id);
            scatter_owner_node(o, assets, children, scene.deformables.get(&o.id))
        }
        SceneNodeRef::Group(j) => {
            let g = &scene.groups[j];
            emitted_g[j] = true;
            stack.insert(g.id);
            let mut children = Vec::new();
            for (k, c) in scene.objects.iter().enumerate() {
                if c.parent == Some(g.id) && !stack.contains(&c.id) {
                    children.push(tree_node(
                        scene,
                        assets,
                        SceneNodeRef::Object(k),
                        emitted,
                        emitted_g,
                        stack,
                    ));
                }
            }
            for (k, gg) in scene.groups.iter().enumerate() {
                if gg.parent == Some(g.id) && !stack.contains(&gg.id) {
                    children.push(tree_node(
                        scene,
                        assets,
                        SceneNodeRef::Group(k),
                        emitted,
                        emitted_g,
                        stack,
                    ));
                }
            }
            stack.remove(&g.id);
            GesNode {
                nav_source: false,
                deformable: deformable_to_ges(scene.deformables.get(&g.id), assets),
                id: g.id,
                name: g.name.clone(),
                kind: if g.reflection_plane.is_some() { GesKind::ReflectionPlane } else { GesKind::Group },
                transform: GesTransform {
                    pos: trim_zero3(g.pos),
                    rot_x: trim_zero(g.rot_x),
                    rot_y: trim_zero(g.rot_y),
                    rot_z: trim_zero(g.rot_z),
                    scale: trim_zero3(g.scale),
                },
                instance: None,
                mesh: None,
                light: None,
                decal: None,
                audio: None,
                particles: None,
                camera: None,
                fog_volume: None,
                reflection_probe: None,
                post_volume: None,
                physics: None,
                ragdoll: false,
                script_params: g.script_params.clone(),
                behavior_graph: g
                    .behavior_graph
                    .iter()
                    .map(|path| asset_ref(path, assets))
                    .collect(),
                enabled: true,
                tags: g.tags.clone(),
                animation: None,
                animation_nla: None,
                animation_machine: None,
                skeleton: None,
                layer: 0,
                children,

                canvas: g.canvas.as_ref().map(|c| crate::scene::GesCanvas {
                    doc: asset_ref(&c.doc, assets),
                    order: c.order,
                    bindings: c.bindings.clone(),
                    view_model: c.view_model.clone(),
                    item_templates: c.item_templates.clone(),
                }),
                spline: g.spline.clone(),
                reflection_plane: g.reflection_plane.clone(),
            }
        }
    }
}

/// Поиск меш-ноды по id (для attach эмиттера при записи).
/// Хост attach (эмиттер звука/частицы) по id: меш ИЛИ пустышка (этап 20).
pub(crate) fn find_attach_host_mut(nodes: &mut [GesNode], id: u64) -> Option<&mut GesNode> {
    for n in nodes {
        if matches!(n.kind, GesKind::Mesh | GesKind::Group | GesKind::ReflectionPlane) && n.id == id {
            return Some(n);
        }
        if let Some(found) = find_attach_host_mut(&mut n.children, id) {
            return Some(found);
        }
    }
    None
}

/// Идентификатор ноды: 0 («не задан») и дубли перегенерируются.
/// Перегенерация дубля записывается в `remap` (old → new) — вызывающий
/// чинит по ней data-level ссылки (джойнты, entity-параметры скриптов),
/// которые в обход дерева не узнают о новом id (мультисцена, аддитив).
pub(crate) fn take_node_id(
    raw: u64,
    used: &mut HashSet<u64>,
    warnings: &mut Vec<String>,
    remap: &mut HashMap<u64, u64>,
) -> u64 {
    if raw == 0 {
        return crate::asset_ids::new_uid();
    }
    if !used.insert(raw) {
        let fresh = crate::asset_ids::new_uid();
        let message = format!("сцена: дублирующийся id {raw} — нода получает {fresh}");
        log::warn!("{message}");
        warnings.push(message);
        remap.insert(raw, fresh);
        return fresh;
    }
    raw
}

/// Поиск меш-ноды по id (для attach эмиттера при записи).
/// Хост attach (эмиттер звука/частицы) по id: меш ИЛИ пустышка (этап 20).

/// Идентификатор ноды: 0 («не задан») и дубли перегенерируются.
/// Перегенерация дубля записывается в `remap` (old → new) — вызывающий
/// чинит по ней data-level ссылки (джойнты, entity-параметры скриптов),
/// которые в обход дерева не узнают о новом id (мультисцена, аддитив).

/// Обход дерева .ges: композиция трансформ предков, раскладка по типам.
/// `parent_obj` — id родительской ноды (для SceneObject.parent),
/// `parent_to` — id меш-предка/пустышки (39: родители света/декали/
/// эмиттеров/частиц).
pub(crate) fn walk_nodes(
    nodes: &[GesNode],
    parent_world: Mat4,
    parent_obj: Option<u64>,
    // Родитель для детей-листьев (39: свет/декаль/эмиттер/частицы,
    // бывший attach_to) — id меш-ноды/пустышки; у детей листьев None.
    parent_to: Option<u64>,
    used: &mut HashSet<u64>,
    remap: &mut HashMap<u64, u64>,
    out: &mut SceneData,
    reg: &AssetRegistry,
) {
    for n in nodes {
        let id = take_node_id(n.id, used, &mut out.warnings, remap);
        if let Some(components) = &n.deformable {
            let components = deformable_from_ges(components, reg, &mut out.warnings);
            if let Err(error) = components.validate() {
                out.warnings.push(format!("deformable node {id}: {error}"));
            }
            // Preserve even invalid authored data; Play validates again.
            out.deformables.insert(id, components);
        }
        let t = &n.transform;
        let local = trs(
            vec3(t.pos[0], t.pos[1], t.pos[2]),
            vec3(t.rot_x, t.rot_y, t.rot_z),
            vec3(t.scale[0], t.scale[1], t.scale[2]),
        );
        let world = parent_world * local;
        let name = if n.name.is_empty() {
            "Нода".to_string()
        } else {
            n.name.clone()
        };
        // Видимость (24c) хранят только меш-ноды (объекты мира); у прочих
        // видов false из файла не выживает — предупредить автора.
        if !n.enabled && !matches!(n.kind, GesKind::Mesh | GesKind::ReflectionPlane) {
            let message =
                format!("сцена: enabled: false у не-меш ноды «{name}» не поддержан — нода видима");
            log::warn!("{message}");
            out.warnings.push(message);
        }
        match n.kind {
            GesKind::Instance => {
                // Инстанс свёрнут: содержимое живёт в .gesp, здесь —
                // источник, трансформ корня и патчи. Дети в файле не
                // ожидаются (структура — в шаблоне и патчах).
                let inst = match &n.instance {
                    Some(i) => i.clone(),
                    None => {
                        let message =
                            format!("сцена: инстанс «{name}» без раздела instance — пропущен");
                        log::warn!("{message}");
                        out.warnings.push(message);
                        return;
                    }
                };
                if !n.children.is_empty() {
                    let message = format!(
                        "сцена: инстанс «{name}» — {} детей в файле игнорируются (структура живёт в шаблоне и патчах)",
                        n.children.len()
                    );
                    log::warn!("{message}");
                    out.warnings.push(message);
                }
                out.instances.push(SceneInstance {
                    id,
                    name,
                    transform: *t,
                    source: inst.source,
                    patches: inst.patches,
                });
            }
            GesKind::Group | GesKind::ReflectionPlane => {
                // Пустышка (этап 20): transform-only носитель детей. Дети
                // наследуют parent И получают право attach к пустышке.
                out.groups.push(SceneGroup {
                    id,
                    name,
                    tags: n.tags.clone(),
                    pos: t.pos,
                    rot_x: t.rot_x,
                    rot_y: t.rot_y,
                    rot_z: t.rot_z,
                    scale: t.scale,
                    parent: parent_obj.filter(|p| *p != id),
                    behavior_graph: n
                        .behavior_graph
                        .iter()
                        .map(|t| asset_key_into(reg, t, &mut out.warnings))
                        .collect(),
                    script_params: n.script_params.clone(),
                    canvas: n.canvas.as_ref().map(|c| crate::scene::SceneCanvas {
                        doc: asset_key_into(reg, &c.doc, &mut out.warnings),
                        order: c.order,
                        bindings: c.bindings.clone(),
                        view_model: c.view_model.clone(),
                        item_templates: c.item_templates.clone(),
                    }),
                    spline: n.spline.clone(),
                    reflection_plane: matches!(n.kind, GesKind::ReflectionPlane)
                        .then(|| {
                            let mut plane = n.reflection_plane.clone().unwrap_or_default();
                            plane.enabled &= n.enabled;
                            plane
                        }),
                });
                walk_nodes(
                    &n.children,
                    world,
                    Some(id),
                    Some(id),
                    used,
                    remap,
                    out,
                    reg,
                );
            }
            GesKind::Mesh => {
                let mesh = match &n.mesh {
                    Some(m) => m.clone(),
                    None => {
                        let message =
                            format!("сцена: меш-нода «{name}» без раздела mesh — процедурный куб");
                        log::warn!("{message}");
                        out.warnings.push(message);
                        GesMesh::default()
                    }
                };
                out.objects.push(SceneObject {
                    component_metadata: mesh.component_metadata.clone(),
                    gameplay: mesh.gameplay.clone(),
                    id,
                    name,
                    mesh: mesh_key_into(reg, &mesh.source, &mut out.warnings),
                    pos: t.pos,
                    rot_x: t.rot_x,
                    rot_y: t.rot_y,
                    rot_z: t.rot_z,
                    scale: t.scale,
                    material: scene_material(&mesh.material, reg),
                    surfaces: mesh
                        .surfaces
                        .iter()
                        .map(|s| SceneSurface {
                            index: s.index,
                            name: s.name.clone(),
                            material: scene_material(&s.material, reg),
                            params: s.params.clone(),
                        })
                        .collect(),
                    transparent: mesh.transparent,
                    cast_shadows: mesh.cast_shadows,
                    lod_override: mesh.lod_override,
                    refl_probes: mesh.refl_probes.clone(),
                    refl_probe_anchor: mesh.refl_probe_anchor,
                    grass: mesh.grass.clone(),
                    scatter: mesh
                        .scatter
                        .as_ref()
                        .map(|h| scene_scatter_host(h, reg, &mut out.warnings)),
                    sound_surfaces: mesh.sound_surfaces.clone(),
                    footsteps: mesh.footsteps.clone(),
                    interactable: mesh.interactable.clone(),
                    physics: n.physics,
                    nav_source: n.nav_source,
                    ragdoll: n.ragdoll,
                    script_params: n.script_params.clone(),
                    behavior_graph: n
                        .behavior_graph
                        .iter()
                        .map(|t| behavior_asset_key_into(reg, t, &mut out.warnings))
                        .collect(),
                    canvas: n.canvas.as_ref().map(|c| crate::scene::SceneCanvas {
                        doc: asset_key_into(reg, &c.doc, &mut out.warnings),
                        order: c.order,
                        bindings: c.bindings.clone(),
                        view_model: c.view_model.clone(),
                        item_templates: c.item_templates.clone(),
                    }),
                    enabled: n.enabled,
                    animation: n.animation.clone(),
                    animation_nla: n.animation_nla.clone(),
                    animation_machine: n.animation_machine.clone(),
                    skeleton: n.skeleton.clone(),
                    parent: parent_obj.filter(|p| *p != id),
                    tags: n.tags.clone(),
                    layer: n.layer,
                });
                walk_nodes(
                    &n.children,
                    world,
                    Some(id),
                    Some(id),
                    used,
                    remap,
                    out,
                    reg,
                );
            }
            GesKind::Light => {
                let l = n.light.clone().unwrap_or_else(|| {
                    let message = format!("сцена: свет-нода «{name}» без раздела light — дефолты");
                    log::warn!("{message}");
                    out.warnings.push(message);
                    GesLight::default()
                });
                // 39: с родителем — ЛОКАЛЬНАЯ поза (мир докомпонирует
                // иерархия мира), без — мировая запекается как раньше.
                let p = if parent_to.is_some() {
                    vec3(t.pos[0], t.pos[1], t.pos[2])
                } else {
                    world.w_axis.truncate()
                };
                out.lights.push(SceneLight {
                    id,
                    name,
                    tags: n.tags.clone(),
                    parent: parent_to,
                    pos: [trim_zero(p.x), trim_zero(p.y), trim_zero(p.z)],
                    color: l.color,
                    intensity: l.intensity,
                    radius: l.radius,
                    spot: l.spot.map(|s| SceneSpot {
                        yaw: s.yaw,
                        pitch: s.pitch,
                        angle: s.angle,
                        soft: s.soft,
                    }),
                    cast_shadows: l.cast_shadows,
                    behavior_graph: n
                        .behavior_graph
                        .iter()
                        .map(|t| asset_key_into(reg, t, &mut out.warnings))
                        .collect(),
                    script_params: n.script_params.clone(),
                });
                walk_nodes(&n.children, world, Some(id), None, used, remap, out, reg);
            }
            GesKind::Decal => {
                let d = n.decal.clone().unwrap_or_else(|| {
                    let message = format!("сцена: декаль «{name}» без раздела decal — дефолты");
                    log::warn!("{message}");
                    out.warnings.push(message);
                    GesDecal::default()
                });
                // 39: локальный центр + поворот пятна (больше не теряется);
                // без родителя — мировая точка.
                let p = if parent_to.is_some() {
                    vec3(t.pos[0], t.pos[1], t.pos[2])
                } else {
                    world.w_axis.truncate()
                };
                out.decals.push(SceneDecal {
                    id,
                    tags: n.tags.clone(),
                    parent: parent_to,
                    center: [trim_zero(p.x), trim_zero(p.y), trim_zero(p.z)],
                    rot: [t.rot_x, t.rot_y, t.rot_z],
                    diameter: d.diameter,
                    color: d.color,
                    alpha: d.alpha,
                    roughness: d.roughness,
                    material: d.material.clone(),
                });
                walk_nodes(&n.children, world, Some(id), None, used, remap, out, reg);
            }
            GesKind::Audio => {
                let a = n.audio.clone().unwrap_or_else(|| {
                    let message = format!("сцена: эмиттер «{name}» без раздела audio — дефолты");
                    log::warn!("{message}");
                    out.warnings.push(message);
                    GesAudio::default()
                });
                let p = if parent_to.is_some() {
                    // Эмиттер прицеплен к мешу: храним ЛОКАЛЬНЫЙ offset —
                    // запекать нельзя (round-trip прыгуна бы «плавал»).
                    vec3(t.pos[0], t.pos[1], t.pos[2])
                } else {
                    world.w_axis.truncate()
                };
                out.audio.push(SceneAudioEmitter {
                    source: a.source,
                    id,
                    name,
                    tags: n.tags.clone(),
                    buffer: if a.buffer.uid == 0 && a.buffer.path.is_empty() {
                        String::new()
                    } else {
                        asset_key_into(reg, &a.buffer, &mut out.warnings)
                    },
                    bus: a.bus.clone(),
                    // Родитель — только меш/пустышка-предок (39).
                    parent: parent_to,
                    pos: [trim_zero(p.x), trim_zero(p.y), trim_zero(p.z)],
                    gain: a.gain,
                    pitch: a.pitch,
                    looping: a.looping,
                    reference_distance: a.reference_distance,
                    max_distance: a.max_distance,
                    send_reverb: a.send_reverb,
                    send_echo: a.send_echo,
                    occlusion: a.occlusion,
                });
                walk_nodes(&n.children, world, Some(id), None, used, remap, out, reg);
            }
            GesKind::Particles => {
                let g = n.particles.clone().unwrap_or_else(|| {
                    let message =
                        format!("сцена: частицы «{name}» без раздела particles — дефолты");
                    log::warn!("{message}");
                    out.warnings.push(message);
                    GesParticles::default()
                });
                let mut params = g.params;
                params.clamp();
                params.texture = g
                    .texture
                    .as_ref()
                    .map(|t| asset_key_into(reg, t, &mut out.warnings));
                params.normal_texture = g
                    .normal_texture
                    .as_ref()
                    .map(|t| asset_key_into(reg, t, &mut out.warnings));
                params.flow_texture = g
                    .flow_texture
                    .as_ref()
                    .map(|t| asset_key_into(reg, t, &mut out.warnings));
                params.distortion_texture = g
                    .distortion_texture
                    .as_ref()
                    .map(|t| asset_key_into(reg, t, &mut out.warnings));
                params.material = g
                    .material
                    .as_ref()
                    .filter(|m| m.uid != 0 || !m.path.is_empty())
                    .map(|m| asset_key_into(reg, m, &mut out.warnings));
                let p = if parent_to.is_some() {
                    // Локальный offset родителя (см. Audio).
                    vec3(t.pos[0], t.pos[1], t.pos[2])
                } else {
                    world.w_axis.truncate()
                };
                out.particles.push(SceneParticles {
                    id,
                    name,
                    tags: n.tags.clone(),
                    parent: parent_to,
                    pos: [trim_zero(p.x), trim_zero(p.y), trim_zero(p.z)],
                    params,
                });
                walk_nodes(&n.children, world, Some(id), None, used, remap, out, reg);
            }
            GesKind::PostVolume => {
                // Пост-вольюм (локальный пост): поза и масштаб бокса —
                // сырой локальный TRS ноды (round-trip бит-в-бит, как у
                // камер). Вложенность — parent-id (лист иерархии).
                let g = n.post_volume.clone().unwrap_or_else(|| {
                    let message =
                        format!("сцена: пост-вольюм «{name}» без раздела post_volume — дефолты");
                    log::warn!("{message}");
                    out.warnings.push(message);
                    GesPostVolume::default()
                });
                out.post_volumes.push(ScenePostVolume {
                    shape: g.shape,
                    profile: {
                        let mut p = g.profile;
                        p.resources.resolve_refs(Some(reg));
                        p
                    },
                    id,
                    name,
                    tags: n.tags.clone(),
                    parent: parent_obj.filter(|p| *p != id),
                    pos: t.pos,
                    rot_x: t.rot_x,
                    rot_y: t.rot_y,
                    rot_z: t.rot_z,
                    scale: t.scale,
                    unbound: g.unbound,
                    priority: g.priority,
                    blend_radius: g.blend_radius,
                    blend_weight: g.blend_weight,
                    settings: g.settings,
                });
                walk_nodes(&n.children, world, Some(id), None, used, remap, out, reg);
            }
            GesKind::FogVolume => {
                // Туманный объём (локальная сфера): поза — сырой локальный
                // TRS ноды (round-trip бит-в-бит, как у пост-вольюмов выше);
                // радиус/цвет/плотность — раздел fog_volume. Вложенность —
                // parent-id (лист иерархии).
                let g = n.fog_volume.clone().unwrap_or_else(|| {
                    let message =
                        format!("сцена: туманный объём «{name}» без раздела fog_volume — дефолты");
                    log::warn!("{message}");
                    out.warnings.push(message);
                    GesFogVolume {
                        medium: Default::default(),
                        radius: default_fog_volume_radius(),
                        shape: default_volume_shape(),
                        box_half_extents: default_volume_box_extents(),
                        tint: default_fog_volume_tint(),
                        density: default_fog_volume_density(),
                        shader: None,
                        texture: None,
                        atlas: default_volume_atlas(),
                        steps: default_volume_steps(),
                        shadow_steps: 0,
                        shadow_distance: default_volume_shadow_distance(),
                    }
                });
                out.fog_volumes.push(SceneFogVolume {
                    scale: if g.medium.mode == FogMediumMode::Legacy {
                        [1.0; 3]
                    } else {
                        t.scale
                    },
                    medium: g.medium,
                    id,
                    name,
                    tags: n.tags.clone(),
                    parent: parent_obj.filter(|p| *p != id),
                    pos: t.pos,
                    rot_x: t.rot_x,
                    rot_y: t.rot_y,
                    rot_z: t.rot_z,
                    radius: g.radius,
                    shape: g.shape,
                    box_half_extents: g.box_half_extents,
                    tint: g.tint,
                    density: g.density,
                    shader: g.shader,
                    texture: g.texture,
                    atlas: g.atlas,
                    steps: g.steps,
                    shadow_steps: g.shadow_steps,
                    shadow_distance: g.shadow_distance,
                });
                walk_nodes(&n.children, world, Some(id), None, used, remap, out, reg);
            }
            GesKind::ReflectionProbe => {
                // Reflection-проба (Unity-style): поза — сырой локальный
                // TRS ноды (round-trip бит-в-бит, как у туманных объёмов
                // выше); радиус/кромка/интенсивность — раздел
                // reflection_probe. Вложенность — parent-id (лист).
                let g = n.reflection_probe.clone().unwrap_or_else(|| {
                    let message = format!(
                        "сцена: проба отражений «{name}» без раздела reflection_probe — дефолты"
                    );
                    log::warn!("{message}");
                    out.warnings.push(message);
                    GesReflectionProbe::default()
                });
                out.reflection_probes.push(SceneReflectionProbeNode {
                    id,
                    name,
                    tags: n.tags.clone(),
                    parent: parent_obj.filter(|p| *p != id),
                    pos: t.pos,
                    rot_x: t.rot_x,
                    rot_y: t.rot_y,
                    rot_z: t.rot_z,
                    radius: g.radius,
                    blend_distance: g.blend_distance,
                    intensity: g.intensity,
                    shape: g.shape,
                    box_half_extents: g.box_half_extents,
                    box_offset: g.box_offset,
                    box_projection: g.box_projection,
                    importance: g.importance,
                    mode: g.mode,
                    baked_rel: g.baked_rel,
                });
                walk_nodes(&n.children, world, Some(id), None, used, remap, out, reg);
            }
            GesKind::Camera => {
                // Камера (этап 21 → 35a): поза — сырой локальный TRS ноды
                // (как у объектов — без прохода через decompose, чтобы
                // round-trip был бит-в-бит). Вложенность — parent-id
                // (камера — лист иерархии, родитель — меш/пустышка).
                // Поведение Play — в payload.
                let g = n.camera.clone().unwrap_or_else(|| {
                    let message = format!("сцена: камера «{name}» без раздела camera — дефолты");
                    log::warn!("{message}");
                    out.warnings.push(message);
                    GesCamera::default()
                });
                let limit = graphon_render::resources::MAX_POST_STACK_ENTRIES;
                if g.post_stack.len() > limit {
                    out.warnings.push(format!(
                        "Камера «{name}»: сохранены все {} пост-эффектов, используются первые {limit}",
                        g.post_stack.len()
                    ));
                }
                out.cameras.push(SceneCameraNode {
                    id,
                    name,
                    tags: n.tags.clone(),
                    parent: parent_obj.filter(|p| *p != id),
                    pos: t.pos,
                    rot_x: t.rot_x,
                    rot_y: t.rot_y,
                    rot_z: t.rot_z,
                    fov: g.fov,
                    near: g.near,
                    far: g.far,
                    fly: g.fly,
                    speed: g.speed,
                    sensitivity: g.sensitivity,
                    projection: g.projection,
                    post_stack: camera_post_refs(&g.post_stack, Some(reg)),
                    ortho_size: g.ortho_size,
                    active: g.active,
                    behavior_graph: n
                        .behavior_graph
                        .iter()
                        .map(|t| asset_key_into(reg, t, &mut out.warnings))
                        .collect(),
                    script_params: n.script_params.clone(),
                    canvas: n.canvas.as_ref().map(|c| crate::scene::SceneCanvas {
                        doc: asset_key_into(reg, &c.doc, &mut out.warnings),
                        order: c.order,
                        bindings: c.bindings.clone(),
                        view_model: c.view_model.clone(),
                        item_templates: c.item_templates.clone(),
                    }),
                });
                walk_nodes(&n.children, world, Some(id), None, used, remap, out, reg);
            }
        }
    }
}

// ─── Патчи инстансов (14b): применение и дифф, авторское пространство ────

use serde_yaml_ng::Value;

pub(crate) fn v_f32(x: f32) -> Value {
    Value::Number(x.into())
}

pub(crate) fn v_bool(b: bool) -> Value {
    Value::Bool(b)
}

pub(crate) fn v_string(s: &str) -> Value {
    Value::String(s.to_string())
}

pub(crate) fn v_f3(a: [f32; 3]) -> Value {
    Value::Sequence(a.iter().map(|&x| v_f32(x)).collect())
}

pub(crate) fn as_f32(v: &Value) -> Option<f32> {
    v.as_f64().map(|x| x as f32)
}

/// Целое u8 (49g): уровень LOD-оверврайда.
fn as_u8(v: &Value) -> Option<u8> {
    v.as_i64().and_then(|x| u8::try_from(x).ok())
}

pub(crate) fn as_f3(v: &Value) -> Option<[f32; 3]> {
    let s = v.as_sequence()?;
    if s.len() != 3 {
        return None;
    }
    Some([as_f32(&s[0])?, as_f32(&s[1])?, as_f32(&s[2])?])
}

pub(crate) fn as_string(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

impl SceneData {
    /// Применить патчи по порядку файла (set по чужой/удалённой ноде — warn).
    pub fn apply_patches(&mut self, patches: &[GesPatch], reg: &AssetRegistry) {
        for p in patches {
            self.apply_patch(p, reg);
        }
    }

    pub fn apply_patch(&mut self, patch: &GesPatch, reg: &AssetRegistry) {
        match patch {
            GesPatch::Set { node, prop, value } => {
                self.set_entity_value(*node, prop, value, reg);
            }
            GesPatch::Add { node, child } => self.add_child_node(*node, child, reg),
            GesPatch::Remove { node } => self.remove_node(*node),
        }
    }

    /// Set: адресат ищется по id во всех типах; prop — точечный путь.
    pub(crate) fn set_entity_value(
        &mut self,
        id: u64,
        prop: &str,
        value: &Value,
        reg: &AssetRegistry,
    ) {
        let _ = self.set_entity_value_checked(id, prop, value, reg);
    }

    /// None means unknown node/property or invalid payload; equal values still succeed.
    pub(crate) fn set_entity_value_checked(
        &mut self,
        id: u64,
        prop: &str,
        value: &Value,
        reg: &AssetRegistry,
    ) -> Option<()> {
        if let Some(g) = self.groups.iter_mut().find(|g| g.id == id) {
            match prop {
                "tags" => {
                    let tags = value.as_sequence()?.iter().map(as_string).collect::<Option<Vec<_>>>()?;
                    g.tags = tags;
                }
                "name" => {
                    let s = as_string(value)?;
                    g.name = s
                }
                "transform.pos" => {
                    let v = as_f3(value)?;
                    g.pos = v
                }
                "transform.rot_x" => {
                    let v = as_f32(value)?;
                    g.rot_x = v
                }
                "transform.rot_y" => {
                    let v = as_f32(value)?;
                    g.rot_y = v
                }
                "transform.rot_z" => {
                    let v = as_f32(value)?;
                    g.rot_z = v
                }
                "transform.scale" => {
                    let v = as_f3(value)?;
                    g.scale = v
                }
                "reflection_plane" => {
                    match serde_yaml_ng::from_value::<Option<SceneReflectionPlane>>(value.clone()) {
                        Ok(plane) => g.reflection_plane = plane,
                        Err(err) => { log::warn!("некорректный патч reflection_plane: {err}"); return None; }
                    }
                }
                "spline" => {
                    if value.is_null() {
                        g.spline = None;
                    } else {
                        match serde_yaml_ng::from_value::<SceneSpline>(value.clone()) {
                            Ok(v) => g.spline = Some(v),
                            Err(e) => { log::warn!("патч spline: {e}"); return None; }
                        }
                    }
                }
                _ => { log::warn!("патч: неизвестное свойство пустышки «{prop}» (id {id})"); return None; }
            }
            return Some(());
        }
        if let Some(o) = self.objects.iter_mut().find(|o| o.id == id) {
            match prop {
                "tags" => {
                    let tags = value.as_sequence()?.iter().map(as_string).collect::<Option<Vec<_>>>()?;
                    o.tags = tags;
                }
                "name" => {
                    let s = as_string(value)?;
                    o.name = s
                }
                "transform.pos" => {
                    let v = as_f3(value)?;
                    o.pos = v
                }
                "transform.rot_x" => {
                    let v = as_f32(value)?;
                    o.rot_x = v
                }
                "transform.rot_y" => {
                    let v = as_f32(value)?;
                    o.rot_y = v
                }
                "transform.rot_z" => {
                    let v = as_f32(value)?;
                    o.rot_z = v
                }
                "transform.scale" => {
                    let v = as_f3(value)?;
                    o.scale = v
                }
                "mesh.source" => {
                    let s = as_string(value)?;
                    o.mesh = mesh_key(reg, &GesRef { uid: 0, path: s });
                }
                "transparent" => {
                    let v = value.as_bool()?;
                    o.transparent = v
                }
                "cast_shadows" => {
                    let v = value.as_bool()?;
                    o.cast_shadows = v
                }
                p if p.starts_with("component/") => { o.set_component_property(p, value)?; }
                "sound_surfaces" => {
                    match serde_yaml_ng::from_value::<SurfaceBindings>(value.clone()) {
                        Ok(v) => o.sound_surfaces = v,
                        Err(e) => { log::warn!("патч sound_surfaces: {e}"); return None; }
                    }
                }
                "footsteps" => {
                    match serde_yaml_ng::from_value::<Option<FootstepRig>>(value.clone()) {
                        Ok(v) => o.footsteps = v,
                        Err(e) => { log::warn!("патч footsteps: {e}"); return None; }
                    }
                }
                "interactable" => {
                    match serde_yaml_ng::from_value::<Option<Interactable>>(value.clone()) {
                        Ok(v) => o.interactable = v,
                        Err(e) => { log::warn!("патч interactable: {e}"); return None; }
                    }
                }
                "gameplay.overrides" => {
                    match serde_yaml_ng::from_value::<super::patch::GameplayOverrides>(
                        value.clone(),
                    ) {
                        Ok(edits) => edits.apply(&mut o.gameplay),
                        Err(e) => { log::warn!("патч gameplay.overrides: {e}"); return None; }
                    }
                }
                "gameplay" => {
                    match serde_yaml_ng::from_value::<GameplayComponents>(value.clone()) {
                        Ok(v) => o.gameplay = v,
                        Err(e) => { log::warn!("патч gameplay: {e}"); return None; }
                    }
                }
                // LOD (49g): 0..3 фиксация, Null — сброс оверрайда
                // (пин из суффикса ссылки, иначе авто).
                "mesh.lod_override" => {
                    o.lod_override = match value {
                        Value::Null => None,
                        v => Some(as_u8(v)?),
                    };
                }
                "enabled" => {
                    let v = value.as_bool()?;
                    o.enabled = v
                }
                // Слой (ПР2): индекс в слоях проекта.
                "layer" => {
                    let v = as_u8(value)?;
                    o.layer = v
                }
                "material.albedo" => {
                    let v = as_f3(value)?;
                    o.material.albedo = v
                }
                "material.roughness" => {
                    let v = as_f32(value)?;
                    o.material.roughness = v
                }
                "material.metalness" => {
                    let v = as_f32(value)?;
                    o.material.metalness = v
                }
                "material.emissive" => {
                    let v = as_f32(value)?;
                    o.material.emissive = v
                }
                "material.checker" => {
                    let v = value.as_bool()?;
                    o.material.checker = v
                }
                "material.transmission" => {
                    let v = as_f32(value)?;
                    o.material.transmission = v
                }
                "material.sss_gain" => {
                    let v = as_f32(value)?;
                    o.material.sss_gain = v
                }
                "material.ior" => {
                    let v = as_f32(value)?;
                    o.material.ior = v
                }
                "material.cull" => {
                    o.material.cull = serde_yaml_ng::from_value(value.clone()).ok()?;
                }
                p if p.starts_with("material.surface_cull.") => {
                    let index = p
                        .strip_prefix("material.surface_cull.")
                        .and_then(|s| s.parse::<u32>().ok());
                    let mode = serde_yaml_ng::from_value::<graphon_render::shader_graph::SgCull>(
                        value.clone(),
                    );
                    let (index, cull) = (index?, mode.ok()?);
                    {
                        if let Some(surface) = o.surfaces.iter_mut().find(|s| s.index == index) {
                            if surface.material.material.is_none()
                                && surface.material.shader.is_none()
                            {
                                surface.material.cull = cull;
                            } else { return None; }
                        } else if o.material.material.is_none() && o.material.shader.is_none() {
                            // A template with no explicit slot inherits its base
                            // material. Create the minimal override from that base.
                            let mut material = o.material.clone();
                            material.cull = cull;
                            o.surfaces.push(SceneSurface {
                                index,
                                name: String::new(),
                                material,
                                params: Default::default(),
                            });
                        } else { return None; }
                    }
                }
                "material.glass_depth" => {
                    let v = value.as_bool()?;
                    o.material.glass_depth = v;
                }
                "material.texture" => {
                    o.material.texture = match value {
                        Value::Null => None,
                        v => Some(asset_key(reg, &GesRef { uid: 0, path: as_string(v)? })),
                    };
                }
                // Оверрайд параметра графа (SG9): число/4-массив/строка;
                // Null снимает оверрайд (возвращает дефолт ассета).
                p if p.starts_with("material.params.") => {
                    let name = p.strip_prefix("material.params.").filter(|s| !s.is_empty())?.to_string();
                    if value.is_null() {
                        o.material.sg_params.remove(&name);
                    } else {
                        match serde_yaml_ng::from_value::<SgParamValue>(value.clone()) {
                            Ok(v) => {
                                o.material.sg_params.insert(name, v);
                            }
                            Err(e) => { log::warn!("патч material.params.{name}: {e}"); return None; }
                        }
                    }
                }
                // Физика — атомарный блоб (как particles.params); Null снимает.
                "physics" => {
                    if value.is_null() {
                        o.physics = None;
                    } else {
                        match serde_yaml_ng::from_value::<GesPhysics>(value.clone()) {
                            Ok(p) => o.physics = Some(p),
                            Err(e) => { log::warn!("патч physics: {e}"); return None; }
                        }
                    }
                }
                // Расселение травы (Э1) — атомарный блоб (как physics);
                // Null снимает поле.
                "grass" => {
                    if value.is_null() {
                        o.grass = None;
                    } else {
                        match serde_yaml_ng::from_value::<GesGrassField>(value.clone()) {
                            Ok(g) => o.grass = Some(g),
                            Err(e) => { log::warn!("патч grass: {e}"); return None; }
                        }
                    }
                }
                // Хост расселения (Э7) — атомарный блоб; Null снимает хост.
                // Файловый вид конвертится в авторский (меш-ключи, материалы).
                "scatter" => {
                    if value.is_null() {
                        o.scatter = None;
                    } else {
                        match serde_yaml_ng::from_value::<GesScatterHost>(value.clone()) {
                            Ok(h) => {
                                let mut warnings = Vec::new();
                                o.scatter = Some(scene_scatter_host(&h, reg, &mut warnings));
                                for w in warnings {
                                    log::warn!("патч scatter: {w}");
                                }
                            }
                            Err(e) => { log::warn!("патч scatter: {e}"); return None; }
                        }
                    }
                }
                // Визуальный скрипт (23b): путь .geb; Null снимает. uid
                // дорисует asset_ref при записи файла.
                "behavior_graph" => {
                    o.behavior_graph = if value.is_null() {
                        Vec::new()
                    } else {
                        match serde_yaml_ng::from_value::<String>(value.clone()) {
                            Ok(p) => vec![p],
                            Err(e) => {
                                log::warn!("патч behavior_graph: {e}");
                                return None;
                            }
                        }
                    };
                }
                // Оверрайд переменных скрипта (34d): мапа имя→значение;
                // Null снимает оверрайд целиком.
                "script_params" => {
                    if value.is_null() {
                        o.script_params.clear();
                    } else {
                        match serde_yaml_ng::from_value::<
                            std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
                        >(value.clone())
                        {
                            Ok(p) => o.script_params = p,
                            Err(e) => { log::warn!("патч script_params: {e}"); return None; }
                        }
                    }
                }
                _ => { log::warn!("патч: неизвестное свойство объекта «{prop}» (id {id})"); return None; }
            }
            return Some(());
        }
        if let Some(l) = self.lights.iter_mut().find(|l| l.id == id) {
            match prop {
                "tags" => {
                    let tags = value.as_sequence()?.iter().map(as_string).collect::<Option<Vec<_>>>()?;
                    l.tags = tags;
                }
                "name" => {
                    let s = as_string(value)?;
                    l.name = s
                }
                "transform.pos" => {
                    let v = as_f3(value)?;
                    l.pos = v
                }
                "light.color" => {
                    let v = as_f3(value)?;
                    l.color = v
                }
                "light.intensity" => {
                    let v = as_f32(value)?;
                    l.intensity = v
                }
                "light.radius" => {
                    let v = as_f32(value)?;
                    l.radius = v
                }
                "light.cast_shadows" => {
                    let v = value.as_bool()?;
                    l.cast_shadows = v
                }
                "light.spot" => {
                    // Весь прожектор одним свойством: map {yaw,pitch,angle,soft}
                    // → Some, null → None (прожектор снят инстансом префаба).
                    if value.is_null() {
                        l.spot = None;
                    } else {
                        match serde_yaml_ng::from_value::<SceneSpot>(value.clone()) {
                            Ok(s) => l.spot = Some(s),
                            Err(e) => { log::warn!("патч light.spot: {e}"); return None; }
                        }
                    }
                }
                _ => { log::warn!("патч: неизвестное свойство света «{prop}» (id {id})"); return None; }
            }
            return Some(());
        }
        if let Some(d) = self.decals.iter_mut().find(|d| d.id == id) {
            match prop {
                "tags" => {
                    let tags = value.as_sequence()?.iter().map(as_string).collect::<Option<Vec<_>>>()?;
                    d.tags = tags;
                }
                "transform.pos" => {
                    let v = as_f3(value)?;
                    d.center = v
                }
                "decal.diameter" => {
                    let v = as_f32(value)?;
                    d.diameter = v
                }
                "decal.color" => {
                    let v = as_f3(value)?;
                    d.color = v
                }
                "decal.alpha" => {
                    let v = as_f32(value)?;
                    d.alpha = v
                }
                "decal.roughness" => {
                    let v = as_f32(value)?;
                    d.roughness = v
                }
                _ => { log::warn!("патч: неизвестное свойство декали «{prop}» (id {id})"); return None; }
            }
            return Some(());
        }
        if let Some(a) = self.audio.iter_mut().find(|a| a.id == id) {
            match prop {
                "tags" => {
                    let tags = value.as_sequence()?.iter().map(as_string).collect::<Option<Vec<_>>>()?;
                    a.tags = tags;
                }
                "name" => {
                    let s = as_string(value)?;
                    a.name = s
                }
                "transform.pos" => {
                    let v = as_f3(value)?;
                    a.pos = v
                }
                "audio.buffer" => {
                    let s = as_string(value)?;
                    a.buffer = if s.is_empty() { String::new() } else {
                        asset_key(reg, &GesRef { uid: 0, path: s })
                    };
                }
                "audio.bus" => a.bus = as_string(value)?,
                "audio.source.enabled" => a.source.enabled = value.as_bool()?,
                "audio.source.play_on_awake" => a.source.play_on_awake = value.as_bool()?,
                "audio.source.spatial" => a.source.spatial = value.as_bool()?,
                "audio.source.editor_autoplay" => a.source.editor_autoplay = value.as_bool()?,
                "audio.source.spatialize_stereo" => a.source.spatialize_stereo = value.as_bool()?,
                "audio.gain" => {
                    let v = as_f32(value)?;
                    a.gain = v
                }
                "audio.pitch" => {
                    let v = as_f32(value)?;
                    a.pitch = v
                }
                "audio.looping" => {
                    let v = value.as_bool()?;
                    a.looping = v
                }
                "audio.reference_distance" => {
                    let v = as_f32(value)?;
                    a.reference_distance = v
                }
                "audio.max_distance" => {
                    let v = as_f32(value)?;
                    a.max_distance = v
                }
                "audio.send_reverb" => {
                    let v = as_f32(value)?;
                    a.send_reverb = v
                }
                "audio.send_echo" => {
                    let v = as_f32(value)?;
                    a.send_echo = v
                }
                "audio.occlusion" => {
                    let v = as_f32(value)?;
                    a.occlusion = v
                }
                _ => { log::warn!("патч: неизвестное свойство эмиттера «{prop}» (id {id})"); return None; }
            }
            return Some(());
        }
        if let Some(pn) = self.particles.iter_mut().find(|p| p.id == id) {
            match prop {
                "tags" => {
                    let tags = value.as_sequence()?.iter().map(as_string).collect::<Option<Vec<_>>>()?;
                    pn.tags = tags;
                }
                "name" => {
                    let s = as_string(value)?;
                    pn.name = s
                }
                "transform.pos" => {
                    let v = as_f3(value)?;
                    pn.pos = v
                }
                // Параметры — атомарный блоб: YAML-мапа разбирается целиком
                // в ParticleParams (кривые/градиенты — вложенные структуры,
                // по-полевой дифф не окупается).
                "particles.params" => {
                    match serde_yaml_ng::from_value::<ParticleParams>(value.clone()) {
                        Ok(mut np) => {
                            np.clamp();
                            // Текстурные и material-ключи serde(skip) в атомарный
                            // params не входят — патч параметров не снимает ссылки.
                            np.texture = pn.params.texture.clone();
                            np.normal_texture = pn.params.normal_texture.clone();
                            np.flow_texture = pn.params.flow_texture.clone();
                            np.distortion_texture = pn.params.distortion_texture.clone();
                            np.material = pn.params.material.clone();
                            pn.params = np;
                        }
                        Err(e) => { log::warn!("патч particles.params: {e}"); return None; }
                    }
                }
                "particles.texture" => {
                    pn.params.texture = match value {
                        Value::Null => None,
                        v => Some(asset_key(reg, &GesRef { uid: 0, path: as_string(v)? })),
                    };
                }
                "particles.normal_texture" => {
                    pn.params.normal_texture = match value {
                        Value::Null => None,
                        v => Some(asset_key(reg, &GesRef { uid: 0, path: as_string(v)? })),
                    };
                }
                "particles.flow_texture" => {
                    pn.params.flow_texture = match value {
                        Value::Null => None,
                        v => Some(asset_key(reg, &GesRef { uid: 0, path: as_string(v)? })),
                    };
                }
                "particles.distortion_texture" => {
                    pn.params.distortion_texture = match value {
                        Value::Null => None,
                        v => Some(asset_key(reg, &GesRef { uid: 0, path: as_string(v)? })),
                    };
                }
                "particles.material" => {
                    pn.params.material = match value {
                        Value::Null => None,
                        v => Some(as_string(v)?)
                            .filter(|s| !s.is_empty())
                            .map(|s| asset_key(reg, &GesRef { uid: 0, path: s })),
                    };
                }
                _ => { log::warn!("патч: неизвестное свойство частиц «{prop}» (id {id})"); return None; }
            }
            return Some(());
        }
        if let Some(c) = self.cameras.iter_mut().find(|c| c.id == id) {
            match prop {
                "name" => {
                    let s = as_string(value)?;
                    c.name = s
                }
                "transform.pos" => {
                    let v = as_f3(value)?;
                    c.pos = v
                }
                "transform.rot_x" => {
                    let v = as_f32(value)?;
                    c.rot_x = v
                }
                "transform.rot_y" => {
                    let v = as_f32(value)?;
                    c.rot_y = v
                }
                "transform.rot_z" => {
                    let v = as_f32(value)?;
                    c.rot_z = v
                }
                "camera.fov" => {
                    let v = as_f32(value)?;
                    c.fov = v.max(1.0)
                }
                "camera.near" => {
                    let v = as_f32(value)?;
                    c.near = v.max(0.01)
                }
                "camera.far" => {
                    let v = as_f32(value)?;
                    c.far = v.max(c.near + 0.1)
                }
                "camera.fly" => {
                    let v = value.as_bool()?;
                    c.fly = v
                }
                "camera.speed" => {
                    let v = as_f32(value)?;
                    c.speed = v.max(0.0)
                }
                "camera.sensitivity" => {
                    let v = as_f32(value)?;
                    c.sensitivity = v.max(0.0)
                }
                _ => { log::warn!("патч: неизвестное свойство камеры «{prop}» (id {id})"); return None; }
            }
            return Some(());
        }
        log::warn!("патч set: нода id {id} не найдена (удалена другим патчем?)");
        None
    }

    /// Add: нода (с потомками) конвертируется тем же walk_nodes и
    /// дописывается в плоскую структуру; parent/attach ссылаются на id
    /// родителя в пространстве шаблона.
    pub(crate) fn add_child_node(&mut self, parent_id: u64, child: &GesNode, reg: &AssetRegistry) {
        if let Err(message) = self.validate_added_ids(child) {
            log::warn!("{message}");
            self.warnings.push(message);
            return;
        }
        self.add_validated_child_node(parent_id, child, reg);
    }

    /// Nonzero, immutable IDs are required for later patches and references.
    /// Never auto-renumber a colliding descendant and leave partially added nodes.
    fn validate_added_ids(&self, child: &GesNode) -> Result<(), String> {
        let mut occupied: HashSet<_> = self.prefab_template_ids()
            .chain(self.cameras.iter().map(|n| n.id))
            .chain(self.post_volumes.iter().map(|n| n.id))
            .chain(self.instances.iter().map(|n| n.id))
            .chain(self.fog_volumes.iter().map(|n| n.id))
            .chain(self.reflection_probes.iter().map(|n| n.id))
            .chain(self.scatter_fields.iter().map(|n| n.owner.id))
            .collect();
        let mut pending = vec![child];
        while let Some(node) = pending.pop() {
            if node.id == 0 || !occupied.insert(node.id) {
                return Err(format!("патч Add «{}»: нулевой или повторяющийся ID {}", child.name, node.id));
            }
            pending.extend(&node.children);
        }
        Ok(())
    }

    pub(crate) fn prefab_template_ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.objects.iter().map(|n| n.id)
            .chain(self.groups.iter().map(|n| n.id))
            .chain(self.lights.iter().map(|n| n.id))
            .chain(self.decals.iter().map(|n| n.id))
            .chain(self.audio.iter().map(|n| n.id))
            .chain(self.particles.iter().map(|n| n.id))
    }

    fn validate_prefab_add_structure(&self, parent: u64, child: &GesNode) -> Result<(), String> {
        let container = |kind| matches!(kind, GesKind::Mesh | GesKind::Group | GesKind::ReflectionPlane);
        if !self.node_kind(parent).is_some_and(container) {
            return Err(format!("патч Add «{}»: нет подходящего родителя с ID {parent}", child.name));
        }
        let mut pending = vec![child];
        while let Some(node) = pending.pop() {
            if !container(node.kind) {
                if !matches!(node.kind, GesKind::Light | GesKind::Audio | GesKind::Particles | GesKind::Decal) {
                    return Err(format!("патч Add: тип {:?} ноды {} не поддерживается префабом", node.kind, node.id));
                }
                if !node.children.is_empty() {
                    return Err(format!("патч Add: нода {} не может иметь детей", node.id));
                }
            }
            pending.extend(&node.children);
        }
        Ok(())
    }

    /// A failed spawn remains a recoverable unresolved record, not a partial
    /// instance whose next Apply could erase the author's conflicting patch.
    pub(crate) fn apply_spawn_patches(&mut self, patches: &[GesPatch], reg: &AssetRegistry) -> Result<(), String> {
        for patch in patches {
            if let GesPatch::Add { node, child } = patch {
                self.validate_prefab_add_structure(*node, child)?;
                self.validate_added_ids(child)?;
                self.add_validated_child_node(*node, child, reg);
            } else if let GesPatch::Set { node, prop, value } = patch {
                if prop.starts_with("component/graph_") {
                    self.set_entity_value_checked(*node,prop,value,reg)
                        .ok_or_else(|| format!("Конфликт стабильной привязки графа: узел {node}, {prop}"))?;
                } else {self.apply_patch(patch, reg);}
            } else {
                self.apply_patch(patch, reg);
            }
        }
        self.validate_prefab_template_parents()
    }

    /// The flattened scene also needs checking: templates can originate from
    /// code or be changed by patches rather than a checked .gesp tree.
    /// Only meshes and groups (including reflection planes) can own children.
    fn validate_prefab_template_parents(&self) -> Result<(), String> {
        let hosts: HashSet<_> = self.objects.iter().map(|n| n.id)
            .chain(self.groups.iter().map(|n| n.id))
            .collect();
        let links = self.objects.iter().map(|n| (n.id, n.parent))
            .chain(self.groups.iter().map(|n| (n.id, n.parent)))
            .chain(self.lights.iter().map(|n| (n.id, n.parent)))
            .chain(self.decals.iter().map(|n| (n.id, n.parent)))
            .chain(self.audio.iter().map(|n| (n.id, n.parent)))
            .chain(self.particles.iter().map(|n| (n.id, n.parent)));
        for (id, parent) in links {
            if let Some(parent) = parent {
                if parent == id || !hosts.contains(&parent) {
                    return Err(format!("префаб: нода {id} имеет недопустимого родителя {parent}"));
                }
            }
        }
        Ok(())
    }

    fn add_validated_child_node(&mut self, parent_id: u64, child: &GesNode, reg: &AssetRegistry) {
        let parent_kind = self.node_kind(parent_id);
        if parent_kind.is_none() {
            log::warn!(
                "патч add: нода id {parent_id} не найдена — нода «{}» пропущена",
                child.name
            );
            return;
        }
        let parent_to =
            matches!(parent_kind, Some(GesKind::Mesh | GesKind::Group | GesKind::ReflectionPlane)).then_some(parent_id);
        let mut added = Self {
            scatter_fields: Vec::new(),
            prefab_packed: false,
            alife_authoring: None,
            deformables: Default::default(),
            child_order: Default::default(),
            name: String::new(),
            camera: SceneCamera {
                orbit_radius: 0.0,
                height: 0.0,
                target: [0.0; 3],
            },
            custom_params: Default::default(),
            objects: Vec::new(),
            lights: Vec::new(),
            sun: SceneSun {
                dir: [0.0; 3],
                color: [0.0; 3],
                intensity: 0.0,
                size: 0.0,
            },
            ambient: SceneAmbient {
                sky: [0.0; 3],
                sky_gain: 0.0,
                ground: [0.0; 3],
                ground_gain: 0.0,
            },
            decals: Vec::new(),
            audio: Vec::new(),
            audio_settings: SceneAudioSettings::default(),
            particles: Vec::new(),
            groups: Vec::new(),
            cameras: Vec::new(),
            post_volumes: Vec::new(),
            instances: Vec::new(),
            physics: ScenePhysicsSettings::default(),
            fog: SceneFogSettings::default(),
            ssao: SsaoSettings::default(),
            sao: SaoSettings::default(),
            occlusion: OcclusionSettings::default(),
            shadows: ShadowSettings::default(),
            sky_mode: crate::world::SkyMode::default(),
            atmosphere: Default::default(),
            weather: Default::default(),
            time_of_day: Default::default(),
            cloud_thickness_map: None,
            sky_env_rel: None,
            navmesh_rel: None,
            ui_doc: None,
            sequence: None,
            sequences: Vec::new(),
            active_sequence: 0,
            active_take: 0,
            sequence_takes: Vec::new(),
            ui_lang: crate::scene::default_ui_lang(),
            planar_material_bindings: Default::default(),
            probe_volumes: Vec::new(),
            reflection_probes: Vec::new(),
            sky_graph_rel: None,
            sky_env_intensity: 1.0,
            fog_volumes: Vec::new(),
            exposure: 1.0,
            post_graphs: Vec::new(),
            advanced_post: Default::default(),
            post_effect_order: Default::default(),
            post_params: BTreeMap::new(),
            compute_graphs: Vec::new(),
            compute_params: BTreeMap::new(),
            warnings: Vec::new(),
        };
        let mut used = HashSet::new();
        let mut remap = HashMap::new();
        walk_nodes(
            std::slice::from_ref(child),
            Mat4::IDENTITY,
            Some(parent_id),
            parent_to,
            &mut used,
            &mut remap,
            &mut added,
            reg,
        );
        self.warnings.extend(added.warnings);
        self.deformables.extend(added.deformables);
        self.objects.extend(added.objects);
        self.groups.extend(added.groups);
        self.cameras.extend(added.cameras);
        self.lights.extend(added.lights);
        self.decals.extend(added.decals);
        self.audio.extend(added.audio);
        self.particles.extend(added.particles);
    }

    /// Remove: нода + потомки (для объектов — каскад по parent;
    /// эмиттеры и частицы, прицепленные к удаляемым мешам, тоже уходят).
    pub(crate) fn remove_node(&mut self, id: u64) {
        let was_structural =
            self.objects.iter().any(|o| o.id == id) || self.groups.iter().any(|g| g.id == id);
        if !was_structural
            && !self.lights.iter().any(|l| l.id == id)
            && !self.decals.iter().any(|d| d.id == id)
            && !self.audio.iter().any(|a| a.id == id)
            && !self.particles.iter().any(|p| p.id == id)
            && !self.cameras.iter().any(|c| c.id == id)
        {
            log::warn!("патч remove: нода id {id} не найдена");
            return;
        }
        // Каскад: собрать id всех потомков (объекты и пустышки).
        let mut doomed: HashSet<u64> = HashSet::from([id]);
        loop {
            let mut grew = false;
            for o in &self.objects {
                if let Some(p) = o.parent {
                    if doomed.contains(&p) && doomed.insert(o.id) {
                        grew = true;
                    }
                }
            }
            for g in &self.groups {
                if let Some(p) = g.parent {
                    if doomed.contains(&p) && doomed.insert(g.id) {
                        grew = true;
                    }
                }
            }
            if !grew {
                break;
            }
        }
        // 39: каскад — все листовые виды с родителем в doomed.
        let attached: Vec<u64> = self
            .audio
            .iter()
            .filter(|a| a.parent.is_some_and(|h| doomed.contains(&h)))
            .map(|a| a.id)
            .collect();
        doomed.extend(attached);
        let attached_particles: Vec<u64> = self
            .particles
            .iter()
            .filter(|p| p.parent.is_some_and(|h| doomed.contains(&h)))
            .map(|p| p.id)
            .collect();
        doomed.extend(attached_particles);
        let attached_lights: Vec<u64> = self
            .lights
            .iter()
            .filter(|l| l.parent.is_some_and(|h| doomed.contains(&h)))
            .map(|l| l.id)
            .collect();
        doomed.extend(attached_lights);
        let attached_decals: Vec<u64> = self
            .decals
            .iter()
            .filter(|d| d.parent.is_some_and(|h| doomed.contains(&h)))
            .map(|d| d.id)
            .collect();
        doomed.extend(attached_decals);
        self.objects.retain(|o| !doomed.contains(&o.id));
        self.groups.retain(|g| !doomed.contains(&g.id));
        self.lights.retain(|l| !doomed.contains(&l.id));
        self.decals.retain(|d| !doomed.contains(&d.id));
        self.audio.retain(|a| !doomed.contains(&a.id));
        self.particles.retain(|p| !doomed.contains(&p.id));
        // Камеры (этап 21): детей не имеют — каскад их не трогает, но
        // удаляемая камера уходит как обычная нода.
        self.cameras.retain(|c| !doomed.contains(&c.id));
        self.post_volumes.retain(|v| !doomed.contains(&v.id));
    }

    /// Тип ноды по id (объекты/свет/декали/эмиттеры/частицы/камеры/вольюмы).
    pub(crate) fn node_kind(&self, id: u64) -> Option<GesKind> {
        if self.objects.iter().any(|o| o.id == id) {
            return Some(GesKind::Mesh);
        }
        if let Some(g) = self.groups.iter().find(|g| g.id == id) {
            return Some(if g.reflection_plane.is_some() { GesKind::ReflectionPlane } else { GesKind::Group });
        }
        if self.cameras.iter().any(|c| c.id == id) {
            return Some(GesKind::Camera);
        }
        if self.post_volumes.iter().any(|v| v.id == id) {
            return Some(GesKind::PostVolume);
        }
        if self.lights.iter().any(|l| l.id == id) {
            return Some(GesKind::Light);
        }
        if self.decals.iter().any(|d| d.id == id) {
            return Some(GesKind::Decal);
        }
        if self.audio.iter().any(|a| a.id == id) {
            return Some(GesKind::Audio);
        }
        if self.particles.iter().any(|p| p.id == id) {
            return Some(GesKind::Particles);
        }
        None
    }
}
