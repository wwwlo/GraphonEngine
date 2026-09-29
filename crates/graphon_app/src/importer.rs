//! «Импорт как сцену» (этапы 18b/18c, аналог Import Scene Unigine):
//! иерархия glTF/GLB/.blend → префаб `.gesp` рядом с source. Ноды с мешами
//! становятся меш-нодами шаблона (вложенность = иерархия), PBR-факторы
//! материалов первого примитива — материалом ноды.
//!
//! Осознанные границы (модель трансформа редактора — pos + rot_y + scale):
//! пустые узлы-группы glTF в шаблон не попадают — их трансформы композилются
//! в потомков (мировые раскладки сохраняются); поворот сводится к yaw —
//! наклоны (pitch/roll) и зеркаления не представимы и предупреждают.

use std::path::Path;

use glam::{Mat4, Vec3};

use crate::asset_ids::{self, MetaKind};
use crate::scene::{GesDocument, GesHeader, GesKind, GesMaterial, GesMesh, GesNode, GesRef,
    GesSettings, GesTransform, GES_VERSION, SceneData};

/// Итог импорта: путь .gesp (rel от корня ассетов) и статистика.
#[derive(Clone, Debug)]
pub struct PrefabImport {
    pub rel: String,
    pub mesh_nodes: usize,
    /// Пустых узлов glTF, чьи трансформы вкомпозированы в потомков.
    pub collapsed: usize,
    /// Нод с непредставимым поворотом (сведён к yaw).
    pub approximated: usize,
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
        camera: crate::scene::SceneCamera {
            orbit_radius: 9.5,
            height: 4.4,
            target: [0.0, 0.4, 0.0],
        },
        sun: crate::scene::SceneSun {
            dir: [0.5, 0.487, 0.716],
            color: [1.0, 0.94, 0.86],
            intensity: 8.0,
        },
        ambient: crate::scene::SceneAmbient {
            sky: [0.34, 0.46, 0.66],
            sky_gain: 0.12,
            ground: [0.32, 0.26, 0.2],
            ground_gain: 0.08,
        },
        audio: Default::default(),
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
    let path_str = gltf_source.to_str()
        .ok_or_else(|| format!("импорт сцены {rel}: путь не UTF-8"))?;
    let document = gltf::Gltf::open(path_str)
        .map(|g| g.document)
        .map_err(|e| format!("импорт сцены {rel}: {e}"))?;
    let scene = document
        .default_scene()
        .or_else(|| document.scenes().next())
        .ok_or_else(|| format!("импорт сцены {rel}: в файле нет сцен"))?;

    let uid = reg.uid_of(rel).unwrap_or(0);
    let mut b = Builder {
        mesh_names: document
            .meshes()
            .enumerate()
            .map(|(i, m)| m.name().map_or_else(|| format!("mesh_{i}"), str::to_string))
            .collect(),
        source_rel: rel.replace('\\', "/"),
        uid,
        mesh_nodes: 0,
        collapsed: 0,
        approximated: 0,
        materials: 0,
        warned_multi: false,
    };
    let mut roots = Vec::new();
    for node in scene.nodes() {
        b.visit(&node, Mat4::IDENTITY, Mat4::IDENTITY, None, &mut roots);
    }
    if roots.is_empty() {
        return Err(format!("импорт сцены {rel}: в сцене нет нод с мешами"));
    }

    let name = source
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "сцена".to_string());
    let doc = GesDocument {
        scene: GesHeader { version: GES_VERSION, name: name.clone() },
        settings: template_settings(),
        nodes: roots,
    };
    // Круг через SceneData: валидация формата + канонический писатель.
    let parsed = SceneData::from_ges(doc, reg)
        .map_err(|e| format!("импорт сцены {rel}: {e}"))?;
    let gesp = source.with_extension("gesp");
    parsed
        .save_ges(gesp.to_str().unwrap_or_default(), Some(reg))
        .map_err(|e| format!("импорт сцены {rel}: {e}"))?;
    if asset_ids::ensure_uid(&gesp, MetaKind::Prefab).is_none() {
        log::warn!("импорт сцены {rel}: .meta префаба не записан");
    }
    let gesp_rel = match source.with_extension("gesp").strip_prefix(asset_ids::ASSETS_ROOT) {
        Ok(p) => p.to_string_lossy().replace('\\', "/"),
        Err(_) => format!("{name}.gesp"),
    };
    if b.approximated > 0 {
        log::warn!(
            "импорт сцены {rel}: {approx} нод(ы) с наклоном/зеркалом сведены к повороту вокруг Y",
            approx = b.approximated
        );
    }
    log::info!(
        "импорт сцены: {rel} → {gesp_rel} (меш-нод {}, пустых схлопнуто {})",
        b.mesh_nodes,
        b.collapsed
    );
    Ok(PrefabImport {
        rel: gesp_rel,
        mesh_nodes: b.mesh_nodes,
        collapsed: b.collapsed,
        approximated: b.approximated,
    })
}

struct Builder {
    mesh_names: Vec<String>,
    source_rel: String,
    uid: u64,
    mesh_nodes: usize,
    collapsed: usize,
    approximated: usize,
    materials: usize,
    warned_multi: bool,
}

impl Builder {
    /// DFS по нодам glTF. `parent_world` — композиция трансформ над нодой
    /// (включая схлопнутые предки), `kept_world` — мир ближайшего СОХРАНЁННОГО
    /// предка (относительно него пишется локаль), `parent_id` — id ноды
    /// шаблона-родителя (None — корень шаблона).
    fn visit(
        &mut self,
        node: &gltf::Node,
        parent_world: Mat4,
        kept_world: Mat4,
        parent_id: Option<u64>,
        out: &mut Vec<GesNode>,
    ) {
        let (t, r, s) = node.transform().decomposed();
        let local = Mat4::from_scale_rotation_translation(
            Vec3::from_array(s),
            glam::Quat::from_array(r),
            Vec3::from_array(t),
        );
        let world = parent_world * local;
        let index = node.index();

        match node.mesh() {
            Some(mesh) => {
                let rel_mat = kept_world.inverse() * world;
                let (transform, pure) = decompose_transform(&rel_mat);
                if !pure {
                    self.approximated += 1;
                }
                self.mesh_nodes += 1;
                let (material, transparent, has_material) = ges_material_of(&mesh);
                if has_material {
                    self.materials += 1;
                    self.warn_multi_material(&mesh);
                }
                let mesh_name = self
                    .mesh_names
                    .get(mesh.index())
                    .cloned()
                    .unwrap_or_else(|| format!("mesh_{}", mesh.index()));
                let name = node
                    .name()
                    .filter(|n| !n.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| mesh_name.clone());
                let id = node_id(index);
                let ges = GesNode {
                    id,
                    name,
                    kind: GesKind::Mesh,
                    transform,
                    mesh: Some(GesMesh {
                        source: GesRef {
                            uid: self.uid,
                            path: format!("{}#{mesh_name}", self.source_rel),
                        },
                        transparent,
                        material,
                    }),
                    children: Vec::new(),
                    ..Default::default()
                };
                out.push(ges);
                let slot = out.last_mut().expect("нода только что добавлена");
                for child in node.children() {
                    self.visit(&child, world, world, Some(id), &mut slot.children);
                }
            }
            None => {
                // Пустой узел: в шаблоне не представим — трансформ остаётся
                // в parent_world для потомков, они поднимаются к kept-предку.
                let children: Vec<gltf::Node> = node.children().collect();
                if !children.is_empty() {
                    self.collapsed += 1;
                }
                for child in children {
                    self.visit(&child, world, kept_world, parent_id, out);
                }
            }
        }
    }

    /// Меш с несколькими примитивами: у движка один материал на ноду —
    /// берётся первый, отличающиеся материалы остальных предупреждают раз.
    fn warn_multi_material(&mut self, mesh: &gltf::Mesh) {
        if self.warned_multi {
            return;
        }
        let mut first: Option<Option<usize>> = None;
        for prim in mesh.primitives() {
            let idx = prim.material().index();
            match &first {
                None => first = Some(idx),
                Some(f) if *f == idx => {}
                Some(_) => {
                    log::warn!(
                        "импорт сцены: меш «{}» — несколько материалов, взят первый",
                        mesh.name().unwrap_or("mesh_?")
                    );
                    self.warned_multi = true;
                    return;
                }
            }
        }
    }
}

/// Детерминированный id ноды шаблона по индексу ноды glTF: стабильные id —
/// основа патчей инстансов (структура файла не меняется — id не меняются).
fn node_id(node_index: usize) -> u64 {
    let h = asset_ids::fnv1a(format!("gltf-node:{node_index}").as_bytes());
    if h == 0 { 1 } else { h }
}

/// TRS-матрица → (GesTransform, поворот чисто вокруг Y). Масштаб — длины
/// осей (зеркаление даёт отрицательный детерминант → impure); поворот —
/// yaw ортонормированной матрицы.
fn decompose_transform(m: &Mat4) -> (GesTransform, bool) {
    let pos = [
        crate::scene::z(m.w_axis.x),
        crate::scene::z(m.w_axis.y),
        crate::scene::z(m.w_axis.z),
    ];
    let sx = m.x_axis.truncate().length();
    let sy = m.y_axis.truncate().length();
    let sz = m.z_axis.truncate().length();
    let det = m
        .x_axis
        .truncate()
        .dot(m.y_axis.truncate().cross(m.z_axis.truncate()));
    let (x, y, z) = (
        m.x_axis.truncate() / sx.max(1e-9),
        m.y_axis.truncate() / sy.max(1e-9),
        m.z_axis.truncate() / sz.max(1e-9),
    );
    // yaw из z-оси (z = (s, 0, c), как в world::trs) — atan2(z.x, z.z);
    // чистота — сравнением всех осей с реконструкцией RotY.
    let yaw = z.x.atan2(z.z);
    let (s_, c_) = yaw.sin_cos();
    let eps = 1.0 - 1e-4;
    let pure = det > 0.0
        && x.dot(Vec3::new(c_, 0.0, -s_)) > eps
        && y.dot(Vec3::Y) > eps
        && z.dot(Vec3::new(s_, 0.0, c_)) > eps;
    let scale = [
        crate::scene::z(sx),
        crate::scene::z(sy),
        crate::scene::z(sz),
    ];
    (
        GesTransform {
            pos,
            rot_y: if pure { crate::scene::z(yaw) } else { 0.0 },
            scale,
        },
        pure,
    )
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
    let material = GesMaterial {
        albedo: [base[0], base[1], base[2]],
        roughness: pbr.roughness_factor(),
        metalness: pbr.metallic_factor(),
        // Движковый emissive — скаляр: берём максимум каналов (сила свечения).
        emissive: mat.emissive_factor().into_iter().fold(0.0f32, f32::max),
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
    "alphaMode": "MASK"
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
        static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::env::current_dir().unwrap();
        std::env::set_current_dir(root).unwrap();
        let out = f();
        std::env::set_current_dir(old).unwrap();
        out
    }

    #[test]
    fn hierarchy_materials_and_collapse() {
        let t = TempAssets::new("hier", "hier.gltf", HIER_GLT.as_bytes());
        with_cwd(&t.0, || {
            let reg = AssetRegistry::scan(Path::new("assets"));
            let info = import_as_prefab("meshes/hier.gltf", &reg).expect("импорт");
            assert_eq!(info.rel, "meshes/hier.gesp");
            assert_eq!(info.mesh_nodes, 2, "два меш-узла");
            assert_eq!(info.collapsed, 2, "корень и середина схлопнуты");
            assert_eq!(info.approximated, 0, "поворот чисто вокруг Y");

            // Файл читается движком: структура и материалы на месте.
            let doc_src =
                std::fs::read_to_string(t.0.join("assets/meshes/hier.gesp")).unwrap();
            let scene =
                SceneData::from_ges_str(&doc_src, &reg).expect("шаблон читается SceneData");
            assert_eq!(scene.objects.len(), 2);
            let red = scene.objects.iter().find(|o| o.name == "Красный").expect("нода");
            // Локаль относительно схлопнутых предков: мир = R_y(90°)·T(10)·
            // T(1,2,3)·S(2) — перенос повёрнут предком: (3, 2, −11).
            assert!((red.pos[0] - 3.0).abs() < 1e-4, "{:?}", red.pos);
            assert!((red.pos[2] + 11.0).abs() < 1e-4, "{:?}", red.pos);
            assert!((red.scale[0] - 2.0).abs() < 1e-4, "{:?}", red.scale);
            assert!((red.scale[1] - 2.0).abs() < 1e-4, "{:?}", red.scale);
            assert!((red.rot_y - std::f32::consts::FRAC_PI_2).abs() < 1e-4, "{}", red.rot_y);
            assert!(red.transparent, "alphaMode MASK → прозрачность");
            assert!((red.material.albedo[0] - 0.8).abs() < 1e-5);
            assert!((red.material.metalness - 0.25).abs() < 1e-5);
            assert!((red.material.roughness - 0.75).abs() < 1e-5);
            assert_eq!(red.mesh, "file:meshes/hier.gltf#Tri");

            // Вторая меш-нода: примитив без материала — дефолт движка
            // (metalness 0, а не glTF-дефолт 1.0), имя и ссылка от своего
            // меша.
            let gray = scene.objects.iter().find(|o| o.name == "Серый").expect("нода 2");
            assert_eq!(gray.material.metalness, 0.0, "без материала — дефолт движка");
            assert_eq!(gray.material.albedo, [1.0, 1.0, 1.0]);
            assert!(!gray.transparent);
            assert_eq!(gray.mesh, "file:meshes/hier.gltf#Bare");

            // uid ссылок подставлен из реестра; .meta префаба виден после
            // перескана (в UI его делает rescan_assets после импорта).
            assert!(reg.uid_of("meshes/hier.gltf").is_some(), "source в реестре");
            let reg2 = AssetRegistry::scan(Path::new("assets"));
            assert!(reg2.uid_of("meshes/hier.gesp").is_some(), "gesp получил .meta/uid");

            // Повторный импорт: перезапись без дублей файлов.
            let before: Vec<_> = std::fs::read_dir(t.0.join("assets/meshes")).unwrap().collect();
            import_as_prefab("meshes/hier.gltf", &reg).expect("реимпорт");
            let after: Vec<_> = std::fs::read_dir(t.0.join("assets/meshes")).unwrap().collect();
            assert_eq!(before.len(), after.len(), "реимпорт не плодит файлов");
        });
    }

    /// Наклон вокруг X не представим: сводится к yaw с предупреждением.
    #[test]
    fn tilted_rotation_is_approximated() {
        // quaternion: 90° вокруг X
        let body = HIER_GLT.replace(
            "\"rotation\": [0.0, 0.70710678, 0.0, 0.70710678]",
            "\"rotation\": [0.70710678, 0.0, 0.0, 0.70710678]",
        );
        let t = TempAssets::new("tilt", "tilt.gltf", body.as_bytes());
        with_cwd(&t.0, || {
            let reg = AssetRegistry::scan(Path::new("assets"));
            let info = import_as_prefab("meshes/tilt.gltf", &reg).expect("импорт");
            assert_eq!(info.approximated, 2, "обе меш-ноды с наклонным предком");
            let doc_src =
                std::fs::read_to_string(t.0.join("assets/meshes/tilt.gesp")).unwrap();
            let scene = SceneData::from_ges_str(&doc_src, &reg).expect("читается");
            for o in &scene.objects {
                assert_eq!(o.rot_y, 0.0, "импровизированный yaw не пишется");
            }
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

    /// Репо-смоук (18b/18c): crystal.gltf → meshes/crystal.gesp рядом с
    /// source (артефакт смоук-сцены import_smoke.ges), шаблон читается
    /// SceneData и ссылается на меш через обычный диспетчер. CWD-лочка —
    /// с остальными CWD-тестами.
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
            let info = import_as_prefab("meshes/crystal.gltf", &reg).expect("импорт");
            assert_eq!(info.rel, "meshes/crystal.gesp");
            assert_eq!(info.mesh_nodes, 1);
            assert_eq!(info.collapsed, 0, "у crystal единственный узел с мешом");

            let src = std::fs::read_to_string("assets/meshes/crystal.gesp").unwrap();
            let scene = SceneData::from_ges_str(&src, &reg).expect("шаблон читается");
            assert_eq!(scene.objects.len(), 1);
            assert_eq!(scene.objects[0].mesh, "file:meshes/crystal.gltf#Crystal");
        });
    }
}
