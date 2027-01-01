//! Геометрия: идентификаторы-хэндлы, библиотека мешей и процедурные примитивы.
//!
//! Этап 7 (ассеты): [`MeshId`] — индекс в [`MeshLibrary`], а не закрытый
//! enum: процедурные меши (plane/cube/sphere/cylinder/cone/torus) занимают
//! слоты 0..6, меши из
//! glTF-файлов добавляются в библиотеку под номерами дальше (капа нет —
//! раскладка cull-буфера и слоты теней растут с библиотекой, см.
//! `resources::ensure_cull_capacity`).
//! Библиотека живёт в мире, в снапшот уходит Arc'ом — рендер-поток лениво
//! загружает GPU-буферы по мере появления.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use bevy_mikktspace::{generate_tangents, Geometry, TangentSpace};
use wgpu::{
    Buffer, BufferUsages, Device, VertexAttribute, VertexBufferLayout, VertexFormat, VertexStepMode,
};

use crate::anim::{Clip, Skeleton};
use crate::tri_bvh::TriBvh;

mod skin_lod;
pub use skin_lod::{SkinLodHistory, SKIN_LOD_COUNT};

/// Хэндл меша — индекс в [`MeshLibrary`]. Процедурные слоты стабильны:
/// 0 = plane (земля-шахматка; в прокси GI/PT — OBB-слэб эпсилон-толщины),
/// 1 = cube (юнит-куб),
/// 2 = sphere (юнит-сфера), 3..6 — cylinder/cone/torus (меню «Создать»),
/// 6 = blade (куст травы, расселение).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct MeshId(pub u32);

impl MeshId {
    pub const PLANE: MeshId = MeshId(0);
    pub const CUBE: MeshId = MeshId(1);
    pub const SPHERE: MeshId = MeshId(2);
    pub const CYLINDER: MeshId = MeshId(3);
    pub const CONE: MeshId = MeshId(4);
    pub const TORUS: MeshId = MeshId(5);
    /// Куст травы (расселение, Э1) — добавлен в конец, порядок слотов выше
    /// не менялся.
    pub const BLADE: MeshId = MeshId(6);
}

/// Геометрия в CPU-памяти, готовая к загрузке.
#[derive(Clone, Debug)]
pub struct CpuMesh {
    // pos.xyz, normal.xyz, uv.xy (этап 7b), tangent.xyzw (SG18a — вершинная
    // стадия шейдер-графа деформирует xyz; w — знак битангента по MikkTSpace,
    // битангент = w·cross(n, t); фрагментный TBN сохраняет знак),
    // color.xyzw (П4 vertex paint).
    pub vertices: Vec<[f32; 16]>,
    pub indices: Vec<u32>,
}

/// Поверхность меша (этап 41a, слоты материалов Unigine-style): непрерывный
/// диапазон индексного буфера — один glTF-примитив. Пустой список поверхностей
/// у ассета значит «весь меш — одна поверхность» (процедурные примитивы,
/// старые .gem без блока SURF).
#[derive(Clone, Debug, PartialEq)]
pub struct MeshSurface {
    pub name: String,
    pub first_index: u32,
    pub index_count: u32,
}

impl MeshSurface {
    /// Единственная поверхность на весь индексный буфер.
    pub fn single(index_count: u32) -> Option<MeshSurface> {
        (index_count > 0).then(|| MeshSurface {
            name: String::new(),
            first_index: 0,
            index_count,
        })
    }
}

/// Кап уровней детализации меша (49a): уровень 0 + до трёх дополнительных.
/// Применяется на импорте (лишние отбрасываются) и в раскладке indirect-
/// аргументов (49d).
pub const MAX_MESH_LODS: usize = 4;

/// Пороги переключения уровней по экранному радиусу сферы границ (49c):
/// уровень k активен, когда r_screen < порога[k] (r_screen = радиус сферы /
/// (дистанция · tan_half_fov) — доля высоты экрана, формула кластеров света).
/// Уровень 0 — всегда кандидат (порог ∞). Значения — дефолты для авторских
/// LOD без данных об ошибке упрощения (по сфере ЦЕЛИКОМ, листва грубее).
pub const LOD_SCREEN_THRESHOLDS: [f32; MAX_MESH_LODS] = [f32::INFINITY, 0.35, 0.15, 0.06];

/// Returning to a finer mesh requires 15% extra projected radius.
pub(crate) const LOD_HYSTERESIS: f32 = 1.15;

/// Один LOD-уровень меша (49a): полная геометрия в тех же единицах, что
/// [`CpuMesh`], + поверхности уровня (диапазоны уровня локальны). Уровень 0 —
/// само поле `cpu` ассета; в `MeshAsset::lods` лежат только уровни 1..n.
/// `name` — имя меша-источника уровня: у glTF-групп (49b) это имя
/// соответствующего субмеша («tree_LOD1»), у нативного `.gem` — имя header'а
/// (все уровни одного файла — уровни совпадают, различаются индексом).
#[derive(Clone, Debug)]
pub struct MeshLod {
    pub name: String,
    pub cpu: CpuMesh,
    pub surfaces: Vec<MeshSurface>,
}

/// Скин-данные меша (этап 13a): индексы/веса джойнтов по вершинам
/// (JOINTS_0/WEIGHTS_0, выровнены с vertices) + скелет и клипы glTF-файла.
/// Arc у скелета/клипов: клоны библиотеки (импорт, Arc::make_mut) не
/// копируют анимационные данные. Модификаторы (32a) — авторские цепочки
/// aim/look из sidecar, приходят блоком MODS в .gesk. Бленд-спейсы (32d) —
/// из sidecar `.bspace.yaml`, блок BSPC. Секции-монтажи (51a) — отрезки
/// клипов и их цепочки из sidecar, блок SECT. Теги клипов (51b) —
/// из sidecar `tags:`, блок TAGS.
#[derive(Clone, Debug)]
pub struct SkinAsset {
    pub joints: Vec<[u32; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub skeleton: Arc<Skeleton>,
    pub clips: Arc<Vec<Clip>>,
    pub modifiers: Vec<crate::pose_mod::PoseModifier>,
    pub blend_spaces: Vec<crate::blend_space::BlendSpace>,
    pub sections: Vec<crate::anim::ClipSection>,
    /// Теги клипов (51b): по записи — теги клипа того же индекса.
    /// Скрипты/панель играют клипы по имени или тегу — индексы не мигают,
    /// когда реимпорт добавляет клипы.
    pub clip_tags: Vec<Vec<String>>,
}

impl SkinAsset {
    /// Индекс клипа по имени (регистр не важен). Нет — None.
    pub fn clip_index_by_name(&self, name: &str) -> Option<usize> {
        let name = name.to_lowercase();
        self.clips
            .iter()
            .position(|c| c.name.to_lowercase() == name)
    }

    /// Индекс первого клипа с тегом (регистр не важен). Список
    /// [`SkinAsset::clip_tags`] выровнен по индексам клипов. Нет — None.
    pub fn clip_index_by_tag(&self, tag: &str) -> Option<usize> {
        let tag = tag.to_lowercase();
        self.clip_tags
            .iter()
            .position(|tags| tags.iter().any(|t| t.trim().to_lowercase() == tag))
    }

    /// Индекс бленд-спейса по имени (регистр не важен). Этап D: запись
    /// анимационной машины может ссылаться на спейс. Нет — None.
    pub fn space_index_by_name(&self, name: &str) -> Option<usize> {
        let name = name.to_lowercase();
        self.blend_spaces
            .iter()
            .position(|s| s.name.to_lowercase() == name)
    }
}

/// Sparse glTF position, normal and tangent deltas. Tangent handedness
/// is inherited from the base vertex (glTF morph tangents are VEC3).
#[derive(Clone, Debug, Default)]
pub struct MorphTargets {
    pub names: Vec<String>,
    /// По морфу: (индекс вершины, дельта позиции) — нулевые дельты
    /// отброшены при импорте.
    pub deltas: Vec<Vec<(u32, [f32; 3])>>,
    pub normal_deltas: Vec<Vec<(u32, [f32; 3])>>,
    pub tangent_deltas: Vec<Vec<(u32, [f32; 3])>>,
}

impl MorphTargets {
    /// base + Σ wᵢ·deltaᵢ. Веса короче списка морфов — нулевые; вершины
    /// вне диапазона (битые дельты) пропускаются.
    pub fn apply(&self, base: &CpuMesh, weights: &[f32]) -> CpuMesh {
        let mut out = base.clone();
        for (channel, offset) in [
            (&self.deltas, 0),
            (&self.normal_deltas, 3),
            (&self.tangent_deltas, 8),
        ] {
            for (deltas, &weight) in channel.iter().zip(weights) {
                if weight == 0.0 {
                    continue;
                }
                for &(vertex, delta) in deltas {
                    if let Some(v) = out.vertices.get_mut(vertex as usize) {
                        for i in 0..3 {
                            v[offset + i] += weight * delta[i];
                        }
                    }
                }
            }
        }
        out
    }
}

/// Полный результат загрузчика меша (этапы 16e–16g): геометрия + скин +
/// морфы + запечённый BVH (.gem несёт все четыре; glTF-пути — без BVH).
/// Поверхности (41a) — диапазоны примитивов; пустой список = одна поверхность.
#[derive(Debug)]
pub struct LoadedMesh {
    pub cpu: CpuMesh,
    pub skin: Option<SkinAsset>,
    pub morphs: Option<Arc<MorphTargets>>,
    pub bvh: Option<TriBvh>,
    pub surfaces: Vec<MeshSurface>,
    /// LOD-уровни 1..n (49a): пусто — меш одноуровневый.
    pub lods: Vec<MeshLod>,
    /// Коллизионные формы из source (П3, блок COLS .gem): пусто — физика
    /// строит коллайдер из геометрии грубейшего уровня.
    pub cols: Vec<crate::gem::CollisionShape>,
}

/// Один меш библиотеки: геометрия + предвычисленные границы.
#[derive(Clone)]
pub struct MeshAsset {
    /// Имя из сцены (для процедурных — "plane"/"cube"/"sphere", для файловых
    /// — полная ссылка "file:путь#имя").
    pub name: String,
    pub cpu: CpuMesh,
    /// Центр описывающей сферы в ЛОКАЛЬНЫХ координатах меша.
    pub bounds_center: [f32; 3],
    /// Радиус описывающей сферы (локальный).
    pub bounds_radius: f32,
    /// Локальный AABB: min, max — для OBB-прокси GI/трассировки.
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
    /// k-OBB прокси GI/PT (stage.rs build_gi_scene): [min xyz, max xyz] на
    /// коробку, жадный выбор поддеревьев TriBvh (tri_count/K_TRIS_PER_BOX+1,
    /// кап MAX_K_OBB). Пусто — прокси-пасс падает на единый aabb_min/max
    /// (процедурные меши без BVH, glTF-пути).
    pub obb_k: Vec<[f32; 6]>,
    /// Скин (этап 13a): None — статичный меш.
    pub skin: Option<SkinAsset>,
    /// Морф-таргеты (этап 16g): None — меш без морфов.
    pub morphs: Option<Arc<MorphTargets>>,
    /// Запечённый треугольный BVH (этап 16f): приходит из .gem; CPU-рейкаст.
    pub bvh: Option<TriBvh>,
    /// Поверхности (41a): диапазоны индексов — слоты материалов; пусто =
    /// весь меш одна поверхность.
    pub surfaces: Vec<MeshSurface>,
    /// LOD-уровни 1..n (49a): уровни 1 и дальше; уровень 0 — `cpu`. Пусто —
    /// меш одноуровневый (процедурные примитивы, старые .gem).
    pub lods: Vec<MeshLod>,
    /// Коллизионные формы из source (П3, блок COLS .gem). Пусто — Mesh-
    /// коллайдер строится из геометрии грубейшего уровня.
    pub cols: Vec<crate::gem::CollisionShape>,
    /// Поколение контента (этап 15c): глобально-уникальное значение на
    /// каждое новое содержимое — растёт при replace, а новая библиотека
    /// (другая сцена) получает значения, заранее не совпадающие с кэшем
    /// прошлой. Рендер сравнивает с `mesh_gens` на равенство и перезаливает
    /// GPU-буферы при несовпадении (реимпорт ассета на месте, MeshId
    /// стабилен).
    pub generation: u64,
}

/// GPU uploads are solely a function of vertex/index bytes, optional
/// skinned joint/weight bytes and LODs. Material assignments, asset name,
/// BVH, collision, morph deltas and animations do not change these buffers.
///
/// Keep the byte-exact comparison in addition to the hash: a collision must
/// never cause two unrelated mesh assets to share GPU geometry.
fn same_cpu_gpu_data(a: &CpuMesh, b: &CpuMesh) -> bool {
    a.indices == b.indices
        && a.vertices.len() == b.vertices.len()
        && a.vertices
            .iter()
            .zip(&b.vertices)
            .all(|(a, b)| a.iter().zip(b).all(|(a, b)| a.to_bits() == b.to_bits()))
}

fn hash_cpu_gpu_data(cpu: &CpuMesh, hasher: &mut impl Hasher) {
    cpu.vertices.len().hash(hasher);
    for vertex in &cpu.vertices {
        for component in vertex {
            component.to_bits().hash(hasher);
        }
    }
    cpu.indices.hash(hasher);
}

impl MeshAsset {
    /// Content key for GPU *vertex/index/edge/skin* buffers. Independent
    /// MeshIds with byte-identical mesh data can share one GPU upload.
    /// Skin/LOD build paths are distinct even when their LOD0 is identical.
    pub(crate) fn gpu_geometry_fingerprint(&self) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        hash_cpu_gpu_data(&self.cpu, &mut hasher);
        match &self.skin {
            Some(skin) => {
                1u8.hash(&mut hasher);
                skin.joints.hash(&mut hasher);
                skin.weights.len().hash(&mut hasher);
                for weights in &skin.weights {
                    for weight in weights {
                        weight.to_bits().hash(&mut hasher);
                    }
                }
            }
            None => {
                0u8.hash(&mut hasher);
                self.lods.len().hash(&mut hasher);
                for lod in &self.lods {
                    hash_cpu_gpu_data(&lod.cpu, &mut hasher);
                }
            }
        }
        hasher.finish()
    }

    /// Exact guard against hash collisions; intentionally ignores metadata
    /// that does not affect the buffers built by CpuMesh::build*.
    pub(crate) fn same_gpu_geometry(&self, other: &Self) -> bool {
        if !same_cpu_gpu_data(&self.cpu, &other.cpu) {
            return false;
        }
        match (&self.skin, &other.skin) {
            (Some(a), Some(b)) => {
                a.joints == b.joints
                    && a.weights.len() == b.weights.len()
                    && a.weights
                        .iter()
                        .zip(&b.weights)
                        .all(|(a, b)| a.iter().zip(b).all(|(a, b)| a.to_bits() == b.to_bits()))
            }
            (None, None) => {
                self.lods.len() == other.lods.len()
                    && self
                        .lods
                        .iter()
                        .zip(&other.lods)
                        .all(|(a, b)| same_cpu_gpu_data(&a.cpu, &b.cpu))
            }
            _ => false,
        }
    }

    /// Число индексов — статическая часть indirect-аргументов.
    pub fn index_count(&self) -> u32 {
        self.cpu.indices.len() as u32
    }

    /// k-OBB прокси из BVH: адаптивный k ([`MAX_K_OBB`], [`K_TRIS_PER_BOX`]).
    /// None bvh / пустое дерево → пусто: прокси-пасс падает на единый
    /// aabb_min/max. Пакует пары (min, max) в плоский [f32; 6].
    fn derive_obb_k(bvh: Option<&TriBvh>, tri_count: usize) -> Vec<[f32; 6]> {
        let Some(bvh) = bvh else { return Vec::new() };
        let k = (tri_count / K_TRIS_PER_BOX + 1).min(MAX_K_OBB);
        bvh.obb_k(k)
            .into_iter()
            .map(|(min, max)| [min[0], min[1], min[2], max[0], max[1], max[2]])
            .collect()
    }

    /// Число индексов уровня k (49d): 0 у отсутствующего уровня — слот
    /// indirect-аргумента пуст, пассы его пропускают.
    pub fn lod_index_count(&self, k: usize) -> u32 {
        self.lod_cpu(k).map(|c| c.indices.len() as u32).unwrap_or(0)
    }

    /// Абсолютный диапазон уровня k в объединённом индексном буфере (49e):
    /// first_index = сумма длин предыдущих уровней (зеркало конкатенации
    /// build_with_lods).
    pub fn lod_absolute_range(&self, k: usize) -> Option<(u32, u32)> {
        let count = self.lod_index_count(k);
        (count > 0).then(|| {
            let first: u32 = (0..k).map(|j| self.lod_index_count(j)).sum();
            (first, count)
        })
    }

    /// Абсолютный диапазон поверхности s уровня k (49e): база уровня +
    /// локальный диапазон поверхности.
    pub fn lod_absolute_surface_range(&self, k: usize, s: usize) -> Option<(u32, u32)> {
        let (local_first, count) = self.lod_surface_range(k, s)?;
        let base: u32 = (0..k).map(|j| self.lod_index_count(j)).sum();
        Some((base + local_first, count))
    }

    /// Число поверхностей (41a): пустой список = одна на весь меш.
    pub fn surface_count(&self) -> usize {
        if self.surfaces.is_empty() {
            1
        } else {
            self.surfaces.len()
        }
    }

    /// Диапазон (first_index, index_count) поверхности i; i сверх списка —
    /// None. Без списка поверхностей единственный диапазон — весь буфер.
    pub fn surface_range(&self, i: usize) -> Option<(u32, u32)> {
        match self.surfaces.get(i) {
            Some(s) => Some((s.first_index, s.index_count)),
            None if i == 0 => {
                MeshSurface::single(self.index_count()).map(|s| (s.first_index, s.index_count))
            }
            None => None,
        }
    }

    /// Поверхность LOD0, содержащая треугольник `tri` (номер тройки
    /// индексов). `tri` вне индексного буфера — None; пустой список
    /// поверхностей — 0 (весь меш — одна поверхность); хвост буфера, не
    /// покрытый диапазонами, — None.
    pub fn surface_of_triangle(&self, tri: u32) -> Option<usize> {
        let first = tri as usize * 3;
        if first.checked_add(3)? > self.cpu.indices.len() {
            return None;
        }
        if self.surfaces.is_empty() {
            return Some(0);
        }
        // Диапазоны упорядочены по first_index: кандидат — последний,
        // начинающийся не позже треугольника.
        let after = self
            .surfaces
            .partition_point(|s| s.first_index as usize <= first);
        let i = after.checked_sub(1)?;
        let s = &self.surfaces[i];
        (first + 3 <= s.first_index as usize + s.index_count as usize).then_some(i)
    }

    /// Число уровней детализации (49a): 1 + len(lods).
    pub fn lod_count(&self) -> usize {
        1 + self.lods.len()
    }

    /// Геометрия уровня k (49a); уровень 0 — основная (`cpu`). k сверх
    /// числа уровней — None.
    pub fn lod_cpu(&self, k: usize) -> Option<&CpuMesh> {
        match k {
            0 => Some(&self.cpu),
            k => self.lods.get(k - 1).map(|l| &l.cpu),
        }
    }

    /// Диапазон (first_index, index_count) поверхности s уровня k (49a):
    /// диапазоны уровня локальны относительно его собственного индексного
    /// буфера. Пустой список поверхностей уровня = одна поверхность на весь
    /// буфер уровня — та же конвенция, что у `surface_range`.
    pub fn lod_surface_range(&self, k: usize, s: usize) -> Option<(u32, u32)> {
        let cpu = self.lod_cpu(k)?;
        let surfaces = match k {
            0 => &self.surfaces,
            k => &self.lods[k - 1].surfaces,
        };
        match surfaces.get(s) {
            Some(s) => Some((s.first_index, s.index_count)),
            None if s == 0 => MeshSurface::single(cpu.index_count() as u32)
                .map(|x| (x.first_index, x.index_count)),
            None => None,
        }
    }
}

/// Библиотека мешей: упорядоченный список, [`MeshId`] = индекс.
/// Clone — для правки из редактора: мир держит Arc, при импорте
/// `Arc::make_mut` клонирует библиотеку, пока прошлый кадр жив на
/// рендер-потоке.
#[derive(Clone, Default)]
pub struct MeshLibrary {
    assets: Vec<MeshAsset>,
    skin_lods: HashMap<MeshId, Vec<MeshId>>,
    vacant: std::collections::BTreeSet<usize>,
    /// Алиасы имён (49b): ссылка `file:путь#base_LODk` → ассет группы
    /// `file:путь#base`. Содержимое одно, ключей много — id_of смотрит
    /// сюда, когда точного совпадения нет.
    aliases: std::collections::HashMap<String, MeshId>,
    /// Bounded COW journal of per-mesh GPU changes. A renderer can replay only
    /// changes since its last observed revision instead of scanning all meshes.
    gpu_change_log: Vec<(u64, MeshId)>,
}

impl MeshLibrary {
    const MAX_GPU_CHANGES: usize = 2048;

    fn mark_gpu_dirty(&mut self, id: MeshId) {
        if self.gpu_change_log.len() >= Self::MAX_GPU_CHANGES {
            self.gpu_change_log.drain(..Self::MAX_GPU_CHANGES / 2);
        }
        self.gpu_change_log
            .push((crate::next_asset_generation(), id));
    }

    pub(crate) fn gpu_change_sequence(&self) -> u64 {
        self.gpu_change_log.last().map_or(0, |event| event.0)
    }

    /// A missing revision means another scene or a truncated/divergent branch;
    /// the caller must perform a full registry synchronisation in that case.
    pub(crate) fn gpu_changes_since(&self, revision: u64) -> Option<&[(u64, MeshId)]> {
        let index = self
            .gpu_change_log
            .iter()
            .position(|(generation, _)| *generation == revision)?;
        Some(&self.gpu_change_log[index + 1..])
    }

    /// Семь процедурных мешей — слоты 0..7, имена совпадают со строками
    /// сцены. Порядок — часть формата: слоты 0..3 зашиты в константы
    /// [`MeshId`], новые добавляются в конец.
    pub fn procedural() -> Self {
        let mut lib = Self::default();
        lib.push("plane".into(), plane());
        lib.push("cube".into(), cube());
        lib.push("sphere".into(), sphere(32, 24));
        lib.push("cylinder".into(), cylinder(32));
        lib.push("cone".into(), cone(32));
        lib.push("torus".into(), torus(32, 16));
        // Куст травы — с LOD-уровнями (Э6): выбор по экранному радиусу
        // общим механизмом 49c, списки (меш, уровень) в cull — фиксированные
        // LOD-бакеты под draw_indirect.
        lib.push_full(
            "blade".into(),
            LoadedMesh {
                cpu: blade(),
                skin: None,
                morphs: None,
                bvh: None,
                surfaces: Vec::new(),
                lods: vec![
                    MeshLod {
                        name: "blade_LOD1".into(),
                        cpu: blade_lod1(),
                        surfaces: Vec::new(),
                    },
                    MeshLod {
                        name: "blade_LOD2".into(),
                        cpu: blade_lod2(),
                        surfaces: Vec::new(),
                    },
                ],
                cols: Vec::new(),
            },
        );
        lib
    }

    /// A unique renderer MeshId for one independently deforming entity.
    /// CPU metadata is cloned at creation, never during the frame; GPU
    /// vertex/index upload is still deduplicated by ensure_meshes() using
    /// the identical topology/content fingerprint (Global Mesh Atlas).
    /// The bridge replaces ONLY the fork's vertex stream on the GPU.
    pub fn fork_for_deformation(
        &mut self,
        source: MeshId,
        object_id: u64,
    ) -> Result<MeshId, &'static str> {
        if object_id == 0 {
            return Err("deformable object ID must be nonzero");
        }
        let original = self
            .assets
            .get(source.0 as usize)
            .ok_or("source mesh is not registered")?;
        if !original.lods.is_empty() {
            return Err("deformable mesh forking requires one topology LOD");
        }
        let name = format!("{}#deformable_entity_{object_id}", original.name);
        if self.assets.iter().any(|asset| asset.name == name) {
            return Err("deformable mesh alias already exists for entity");
        }
        let mut duplicate = original.clone();
        duplicate.name = name;
        duplicate.generation = crate::next_asset_generation();
        self.assets.push(duplicate);
        let id = MeshId(self.assets.len() as u32 - 1);
        self.mark_gpu_dirty(id);
        Ok(id)
    }

    /// Добавляет меш, вычисляя границы из геометрии. Возвращает хэндл.
    pub fn push(&mut self, name: String, cpu: CpuMesh) -> MeshId {
        let (center, radius, aabb_min, aabb_max) = compute_bounds(&cpu);
        let asset = MeshAsset {
            name,
            cpu,
            bounds_center: center,
            bounds_radius: radius,
            aabb_min,
            aabb_max,
            obb_k: Vec::new(),
            skin: None,
            morphs: None,
            bvh: None,
            surfaces: Vec::new(),
            lods: Vec::new(),
            cols: Vec::new(),
            generation: crate::next_asset_generation(),
        };
        let id = if let Some(index) = self.vacant.pop_first() {
            self.assets[index] = asset;
            MeshId(index as u32)
        } else {
            self.assets.push(asset);
            MeshId(self.assets.len() as u32 - 1)
        };
        self.mark_gpu_dirty(id);
        id
    }

    /// Замена контента на месте (этап 15c, реимпорт ассета): MeshId и имя
    /// стабильны — инстансы/аниматоры/префабы не ремапятся, рендер
    /// перезаливает буферы по выросшему поколению. false — id вне библиотеки.
    /// Морфы/BVH сбрасываются — полная версия ниже.
    pub fn replace(&mut self, id: MeshId, cpu: CpuMesh, skin: Option<SkinAsset>) -> bool {
        self.replace_full(
            id,
            cpu,
            skin,
            None,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        )
    }

    /// Полная замена (этап 16g): реимпорт несёт морфы и BVH из .gem;
    /// поверхности (41a) — тоже (пустой список = одна поверхность);
    /// LOD-уровни (49a) и коллизии (П3) — тоже.
    pub fn replace_full(
        &mut self,
        id: MeshId,
        cpu: CpuMesh,
        skin: Option<SkinAsset>,
        morphs: Option<Arc<MorphTargets>>,
        bvh: Option<TriBvh>,
        surfaces: Vec<MeshSurface>,
        lods: Vec<MeshLod>,
        cols: Vec<crate::gem::CollisionShape>,
    ) -> bool {
        let Some(asset) = self.assets.get_mut(id.0 as usize) else {
            return false;
        };
        let (center, radius, aabb_min, aabb_max) = compute_bounds(&cpu);
        asset.cpu = cpu;
        asset.skin = skin;
        asset.morphs = morphs;
        asset.bvh = bvh;
        asset.surfaces = surfaces;
        asset.lods = lods;
        asset.cols = cols;
        asset.bounds_center = center;
        asset.bounds_radius = radius;
        asset.aabb_min = aabb_min;
        asset.aabb_max = aabb_max;
        let tri_count = asset.cpu.indices.len() / 3;
        asset.obb_k = MeshAsset::derive_obb_k(asset.bvh.as_ref(), tri_count);
        asset.generation = crate::next_asset_generation();
        self.refresh_skin_lods(id);
        self.mark_gpu_dirty(id);
        true
    }

    /// Покраска вершин на месте (П5b, кисть): пары (индекс вершины, цвет)
    /// пишутся в каналы цвета `[12..16]`, потом поколение растёт — рендер
    /// перезаливает буферы. false — id вне библиотеки; индексы вне диапазона
    /// вершин списка молча пропускаются (undo-история может ссылаться на
    /// реимпортированный меш), неувяленные записи применяются.
    /// Геометрия/UV/нормали не трогаются. Обёртка [`paint_levels`], П5d,
    /// для уровня 0 (уровень 0 — само `cpu` ассета).
    pub fn paint_colors(&mut self, id: MeshId, paints: &[(u32, [f32; 4])]) -> bool {
        let mut levels = BTreeMap::new();
        levels.insert(0_usize, paints);
        self.paint_levels(id, &levels)
    }

    /// Покраска вершин по уровням LOD (П5d, кисть): ключ — индекс уровня
    /// (0 = `cpu` ассета, 1.. = `lods[k-1]`), значение — пары (индекс вершины
    /// в этом уровне, цвет). Все уровни применяются за один вызов и под
    /// ОДНО поколение (один перезалив GPU-буферов на мазок), false — id вне
    /// библиотеки. Индексы вне диапазона своего уровня молча пропускаются
    /// (undo-история может ссылаться на реимпортированный меш). Геометрия/
    /// UV/нормали не трогаются.
    pub fn paint_levels(
        &mut self,
        id: MeshId,
        levels: &BTreeMap<usize, &[(u32, [f32; 4])]>,
    ) -> bool {
        let Some(asset) = self.assets.get_mut(id.0 as usize) else {
            return false;
        };
        for (level, paints) in levels {
            if *level == 0 {
                for (v, color) in *paints {
                    if let Some(vertex) = asset.cpu.vertices.get_mut(*v as usize) {
                        vertex[12..16].copy_from_slice(color);
                    }
                }
                continue;
            }
            let Some(lod) = asset.lods.get_mut(level - 1) else {
                continue; // уровень отброшен мутатором/reimport'ом — не красим
            };
            for (v, color) in *paints {
                if let Some(vertex) = lod.cpu.vertices.get_mut(*v as usize) {
                    vertex[12..16].copy_from_slice(color);
                }
            }
        }
        asset.generation = crate::next_asset_generation();
        self.mark_gpu_dirty(id);
        true
    }

    /// Добавляет скин-меш: геометрия + JOINTS/WEIGHTS + скелет/клипы.
    pub fn push_skinned(&mut self, name: String, cpu: CpuMesh, skin: SkinAsset) -> MeshId {
        let id = self.push(name, cpu);
        if let Some(asset) = self.assets.get_mut(id.0 as usize) {
            asset.skin = Some(skin);
        }
        id
    }

    /// Полное добавление (этапы 16e–16g): скин + морфы + запечённый BVH.
    pub fn push_full(&mut self, name: String, loaded: LoadedMesh) -> MeshId {
        let id = self.push(name, loaded.cpu);
        if let Some(asset) = self.assets.get_mut(id.0 as usize) {
            asset.skin = loaded.skin;
            asset.morphs = loaded.morphs;
            asset.bvh = loaded.bvh;
            asset.surfaces = loaded.surfaces;
            asset.lods = loaded.lods;
            asset.cols = loaded.cols;
            // k-OBB прокси выводится и здесь: push_full — ЕДИНСТВЕННЫЙ
            // вход загрузки сцены/дропа (load.rs), без derive прокси
            // молча падал на единый AABB (один куб в debug-вью gi_proxy).
            let tri_count = asset.cpu.indices.len() / 3;
            asset.obb_k = MeshAsset::derive_obb_k(asset.bvh.as_ref(), tri_count);
        }
        self.refresh_skin_lods(id);
        id
    }

    /// Число мешей со скином (панель «Анимация», мир).
    pub fn skin_of(&self, id: MeshId) -> Option<&SkinAsset> {
        self.asset(id).skin.as_ref()
    }

    /// Мутабельные клипы скин-ассета (панель «Анимация» правит события,
    /// этап 31d); Arc::make_mut — клоны библиотеки не расходятся. None —
    /// у меша нет скина.
    pub fn skin_clips_mut(&mut self, id: MeshId) -> Option<&mut Vec<Clip>> {
        let asset = self.assets.get_mut(id.0 as usize)?;
        let skin = asset.skin.as_mut()?;
        Some(std::sync::Arc::make_mut(&mut skin.clips))
    }

    /// Добавляет клип в скин-ассет (редактор анимации, этап 53): теги
    /// кладутся параллельно в `clip_tags`. Индекс нового клипа.
    pub fn skin_push_clip(&mut self, id: MeshId, clip: Clip, tags: Vec<String>) -> Option<usize> {
        let asset = self.assets.get_mut(id.0 as usize)?;
        let skin = asset.skin.as_mut()?;
        let clips = std::sync::Arc::make_mut(&mut skin.clips);
        clips.push(clip);
        skin.clip_tags.push(tags);
        Some(clips.len() - 1)
    }

    /// Снимает последний клип скин-ассета вместе с его тегами (редактор
    /// анимации, этап 53). Удаление из середины запрещено — индексы
    /// секций/спейсов/контроллеров съедут.
    pub fn skin_pop_clip(&mut self, id: MeshId) -> Option<Clip> {
        let asset = self.assets.get_mut(id.0 as usize)?;
        let skin = asset.skin.as_mut()?;
        if skin.clips.is_empty() {
            return None;
        }
        skin.clip_tags.pop();
        std::sync::Arc::make_mut(&mut skin.clips).pop()
    }

    pub fn len(&self) -> usize {
        self.assets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.assets.is_empty()
    }

    pub fn asset(&self, id: MeshId) -> &MeshAsset {
        self.assets
            .get(id.0 as usize)
            .unwrap_or_else(|| panic!("mesh {id:?} вне библиотеки ({} мешей)", self.assets.len()))
    }

    /// Тихий вариант `asset`: None вместо паники (рейкасты мира ходят по
    /// всем инстансам — битый/удалённый хэндл не должен ронять кадр).
    pub fn try_asset(&self, id: MeshId) -> Option<&MeshAsset> {
        if self.vacant.contains(&(id.0 as usize)) {
            return None;
        }
        self.assets.get(id.0 as usize)
    }

    /// Имя по хэндлу (для сохранения сцены и панелей).
    pub fn name_of(&self, id: MeshId) -> &str {
        &self.asset(id).name
    }

    /// Хэндл по имени сцены (алиасы 49b смотрятся, если точного совпадения нет).
    pub fn id_of(&self, name: &str) -> Option<MeshId> {
        self.assets
            .iter()
            .enumerate()
            .find(|(i, a)| !self.vacant.contains(i) && a.name == name)
            .map(|(i, _)| MeshId(i as u32))
            .or_else(|| self.aliases.get(name).copied())
    }

    /// Алиас имени (49b): `file:путь#base_LODk` → хэндл группового ассета
    /// `file:путь#base`. Повторная регистрация перезаписывает.
    pub fn add_alias(&mut self, alias: String, id: MeshId) {
        self.aliases.insert(alias, id);
    }

    /// Retire only slots proved unreachable by the owning World. Stable
    /// IDs of all retained meshes are preserved. Interior holes use a tiny
    /// procedural placeholder until the next push reuses the slot.
    pub fn retire_unused(
        &mut self,
        live: &std::collections::BTreeSet<u32>,
        protected: &std::collections::BTreeSet<String>,
    ) -> usize {
        let Some(fallback) = self.assets.get(MeshId::CUBE.0 as usize).cloned() else {
            return 0;
        };
        let mut count = 0;
        let live_lods: HashSet<_> = self
            .skin_lods
            .iter()
            .filter(|(base, _)| live.contains(&base.0) || protected.contains(self.name_of(**base)))
            .flat_map(|(_, levels)| levels.iter().copied())
            .collect();
        for i in 7..self.assets.len() {
            if self.vacant.contains(&i)
                || live.contains(&(i as u32))
                || live_lods.contains(&MeshId(i as u32))
                || protected.contains(&self.assets[i].name)
            {
                continue;
            }
            let mut placeholder = fallback.clone();
            placeholder.name = format!("@retired/{i}");
            placeholder.generation = crate::next_asset_generation();
            self.assets[i] = placeholder;
            self.vacant.insert(i);
            self.mark_gpu_dirty(MeshId(i as u32));
            count += 1;
        }
        self.aliases
            .retain(|_, id| !self.vacant.contains(&(id.0 as usize)));
        self.skin_lods
            .retain(|id, _| !self.vacant.contains(&(id.0 as usize)));
        while self.assets.len() > 7 && self.vacant.remove(&(self.assets.len() - 1)) {
            self.assets.pop();
        }
        count
    }

    /// Слияние чужой библиотеки (мультисцена, аддитивная загрузка): ассеты,
    /// отсутствующие у self по имени, клонируются в конец; возвращает
    /// таблицу old_id → new_id (для ремапа ссылок инстансов). Алиасы other
    /// переносятся, если такого имени у self нет.
    pub fn merge_from(&mut self, other: &MeshLibrary) -> Vec<MeshId> {
        let mut remap = vec![MeshId(0); other.assets.len()];
        for (i, asset) in other.assets.iter().enumerate() {
            if other.vacant.contains(&i) {
                continue;
            }
            remap[i] = self.id_of(&asset.name).unwrap_or_else(|| {
                self.push_full(
                    asset.name.clone(),
                    LoadedMesh {
                        cpu: asset.cpu.clone(),
                        skin: asset.skin.clone(),
                        morphs: asset.morphs.clone(),
                        bvh: asset.bvh.clone(),
                        surfaces: asset.surfaces.clone(),
                        lods: asset.lods.clone(),
                        cols: asset.cols.clone(),
                    },
                )
            });
        }
        for (alias, id) in &other.aliases {
            if self.id_of(alias).is_none() {
                if let Some(&new) = remap.get(id.0 as usize) {
                    self.aliases.insert(alias.clone(), new);
                }
            }
        }
        remap
    }
}

/// k-OBB прокси (stage.rs build_gi_scene): максимум коробок на меш и
/// треугольников на одну коробку. Число коробок — адаптивное:
/// k = clamp(tri_count / K_TRIS_PER_BOX + 1, 1, MAX_K_OBB): мелкие меши
/// остаются с единым AABB, крупные дробятся до капа.
pub const MAX_K_OBB: usize = 8;
pub const K_TRIS_PER_BOX: usize = 256;

/// Границы из геометрии: центр/радиус описывающей сферы + AABB.
/// Радиус — от ЦЕНТРА AABB до самой дальней вершины (сфера вокруг центра,
/// не вокруг origin — куллинг честный для мешей со смещённым origin).
/// pub (этап 16): писатель .gem запекает те же bounds в header файла.
pub fn compute_bounds(cpu: &CpuMesh) -> ([f32; 3], f32, [f32; 3], [f32; 3]) {
    let mut aabb_min = [f32::MAX; 3];
    let mut aabb_max = [f32::MIN; 3];
    for v in &cpu.vertices {
        for a in 0..3 {
            aabb_min[a] = aabb_min[a].min(v[a]);
            aabb_max[a] = aabb_max[a].max(v[a]);
        }
    }
    let center = std::array::from_fn(|a| (aabb_min[a] + aabb_max[a]) * 0.5);
    let radius = cpu
        .vertices
        .iter()
        .map(|v| {
            let d = [v[0] - center[0], v[1] - center[1], v[2] - center[2]];
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
        })
        .fold(0.0f32, f32::max)
        .max(1e-4);
    (center, radius, aabb_min, aabb_max)
}

impl CpuMesh {
    pub fn build(&self, device: &Device, label: &str) -> GpuMesh {
        use wgpu::util::DeviceExt;
        GpuMesh {
            vertex_buffer: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck_view(&self.vertices),
                // STORAGE: источник читает compute-тесселяция (cs_tessellate);
                // у мешей без тесселяции лишний usage безвреден.
                usage: BufferUsages::VERTEX | BufferUsages::STORAGE,
            }),
            index_buffer: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck_view(&self.indices),
                usage: BufferUsages::INDEX | BufferUsages::STORAGE,
            }),
            index_count: self.indices.len() as u32,
            // Prove the maximum fixed-function fetch once per upload, never per camera/frame.
            bounded_vertex_bytes: self
                .indices
                .iter()
                .copied()
                .max()
                .filter(|&idx| (idx as usize) < self.vertices.len())
                .map(|idx| (u64::from(idx) + 1) * size_of::<[f32; 16]>() as u64),
            edge_buffer: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(&format!("{label} edges")),
                contents: bytemuck_view(&edge_indices(&self.indices)),
                usage: BufferUsages::INDEX,
            }),
            skin_buffer: None,
            lod_ranges: Vec::new(),
        }
    }

    /// Сборка GPU-меша с LOD-уровнями (49d): вершины и индексы уровней
    /// конкатенируются, индексы уровня k ребейзятся на его вершинную базу —
    /// дро не нуждается в baseVertex. Диапазоны уровней (абсолютный
    /// first_index в объединённом буфере) — в `GpuMesh::lod_ranges`.
    /// Edge-буфер (wireframe) — только уровень 0: отладочный пасс рисует
    /// LOD0-слоты; диапазоны уровней в edge-пространстве не совпадают с
    /// индексным.
    pub fn build_with_lods(
        lod0: &CpuMesh,
        lods: &[MeshLod],
        device: &Device,
        label: &str,
    ) -> GpuMesh {
        use wgpu::util::DeviceExt;
        let mut vertices = Vec::with_capacity(
            lod0.vertices.len() + lods.iter().map(|l| l.cpu.vertices.len()).sum::<usize>(),
        );
        let mut indices = Vec::with_capacity(
            lod0.indices.len() + lods.iter().map(|l| l.cpu.indices.len()).sum::<usize>(),
        );
        vertices.extend_from_slice(&lod0.vertices);
        indices.extend_from_slice(&lod0.indices);
        let mut ranges = Vec::with_capacity(1 + lods.len());
        ranges.push((0u32, lod0.indices.len() as u32));
        for l in lods {
            let base = vertices.len() as u32;
            let first = indices.len() as u32;
            indices.extend(l.cpu.indices.iter().map(|&i| i + base));
            vertices.extend_from_slice(&l.cpu.vertices);
            ranges.push((first, indices.len() as u32 - first));
        }
        let combined = CpuMesh { vertices, indices };
        let mut gpu = combined.build(device, label);
        // Edge-буфер — уровень 0: индексы рёбер из LOD0-диапазона.
        gpu.edge_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&format!("{label} edges")),
            contents: bytemuck_view(&edge_indices(&lod0.indices)),
            usage: BufferUsages::INDEX,
        });
        gpu.lod_ranges = ranges;
        gpu
    }

    /// Скин-вариант: вторая vertex-запись (JOINTS u32x4 | WEIGHTS f32x4,
    /// stride 32, locations 4/5 — loc3 занят тангентом, SG18a) для
    /// skinned-пайплайнов (этап 13c).
    pub fn build_skinned(&self, skin: &SkinAsset, device: &Device, label: &str) -> GpuMesh {
        debug_assert_eq!(
            skin.joints.len(),
            self.vertices.len(),
            "скин-данные по вершинам"
        );
        use wgpu::util::DeviceExt;
        let mut packed: Vec<[u32; 8]> = Vec::with_capacity(skin.joints.len() * 2);
        for (j, w) in skin.joints.iter().zip(&skin.weights) {
            packed.push([
                j[0],
                j[1],
                j[2],
                j[3],
                w[0].to_bits(),
                w[1].to_bits(),
                w[2].to_bits(),
                w[3].to_bits(),
            ]);
        }
        let mut gpu = self.build(device, label);
        gpu.skin_buffer = Some(
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(&format!("{label} skin")),
                contents: bytemuck_view(&packed),
                usage: BufferUsages::VERTEX,
            }),
        );
        gpu
    }

    pub fn index_count(&self) -> usize {
        self.indices.len()
    }
}

/// &[T] → &[u8] без новых зависимостей (все поля — plain f32/u32).
fn bytemuck_view<T>(data: &[T]) -> &[u8] {
    // Безопасно: типы — repr(transparent) над POD-массивами фиксированного размера.
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data)) }
}

pub struct GpuMesh {
    /// Proven upper byte bound of every vertex referenced by the uploaded immutable index data.
    /// GPU-written topology carries no such claim. Some passes may submit a clipped triangle
    /// that fetches real vertices; use indirect draws unless this bound is known.
    pub(crate) bounded_vertex_bytes: Option<u64>,
    pub vertex_buffer: Buffer,
    pub index_buffer: Buffer,
    pub index_count: u32,
    /// Уникальные рёбра для wireframe (этап 34d): пары индексов, паддинг
    /// нулями до длины index_buffer — indirect-args ссылаются на
    /// треугольный indexCount, лишние пары (0,0) дают вырожденные линии.
    /// У многоуровневых мешей (49d) — рёбра уровня 0 (wireframe рисует
    /// LOD0-слоты; edge-пространство уровней не совпадает с индексным).
    pub edge_buffer: Buffer,
    /// Вторая vertex-запись со скин-данными (skinned-пайплайны, этап 13c).
    pub skin_buffer: Option<Buffer>,
    /// Диапазоны LOD-уровней (49d): (абсолютный first_index, index_count)
    /// в объединённом индексном буфере; пусто — один уровень.
    pub lod_ranges: Vec<(u32, u32)>,
}

impl GpuMesh {
    /// Число индексов уровня 0 (49d): у одноуровневых = index_count; у
    /// многоуровневых — длина LOD0-диапазона (бакеты WHOLE_MESH, wireframe
    /// и outline рисуют уровень 0, а не весь объединённый буфер).
    pub fn lod0_index_count(&self) -> u32 {
        self.lod_ranges
            .first()
            .map(|r| r.1)
            .unwrap_or(self.index_count)
    }
}

/// Уникальные рёбра треугольного списка (пары индексов LineList, ключ
/// (min,max) гасит дубли из смежных треугольников), паддинг до длины
/// треугольного буфера — см. [`GpuMesh::edge_buffer`].
fn edge_indices(indices: &[u32]) -> Vec<u32> {
    let mut seen = HashSet::with_capacity(indices.len());
    let mut out = Vec::with_capacity(indices.len());
    for tri in indices.chunks_exact(3) {
        for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            let key = (a.min(b), a.max(b));
            if seen.insert(key) {
                out.push(key.0);
                out.push(key.1);
            }
        }
    }
    out.resize(indices.len(), 0);
    out
}

/// Vertex-буферный лейаут: pos (loc0), normal (loc1), uv (loc2, этап 7b),
/// tangent (loc3, SG18a + w знака битангента), color (loc6, П4 vertex paint;
/// 4/5 — скин) — stride 64. Цвет всегда в вершине (+16 Б): shortcut —
/// отдельный буфер только для крашеных мешей, если память вершин станет
/// заметной.
pub fn vertex_layout() -> VertexBufferLayout<'static> {
    VertexBufferLayout {
        array_stride: 64,
        step_mode: VertexStepMode::Vertex,
        attributes: &[
            VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: VertexFormat::Float32x3,
            },
            VertexAttribute {
                offset: 12,
                shader_location: 1,
                format: VertexFormat::Float32x3,
            },
            VertexAttribute {
                offset: 24,
                shader_location: 2,
                format: VertexFormat::Float32x2,
            },
            VertexAttribute {
                offset: 32,
                shader_location: 3,
                format: VertexFormat::Float32x4,
            },
            VertexAttribute {
                offset: 48,
                shader_location: 6,
                format: VertexFormat::Float32x4,
            },
        ],
    }
}

/// Вторая vertex-запись скин-меша: JOINTS (loc4, u32x4) + WEIGHTS (loc5,
/// f32x4) одним буфером, stride 32. Локации 4/5 — loc3 занят тангентом
/// главного буфера (SG18a).
pub fn skin_layout() -> VertexBufferLayout<'static> {
    VertexBufferLayout {
        array_stride: 32,
        step_mode: VertexStepMode::Vertex,
        attributes: &[
            VertexAttribute {
                offset: 0,
                shader_location: 4,
                format: VertexFormat::Uint32x4,
            },
            VertexAttribute {
                offset: 16,
                shader_location: 5,
                format: VertexFormat::Float32x4,
            },
        ],
    }
}

/// Любой перпендикуляр к нормали (детерминированный) — фолбэк тангентов
/// для вырожденной геометрии, где MikkTSpace не дал кандидата.
fn perpendicular_to(n: [f32; 3]) -> [f32; 3] {
    let up = if n[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let c = [
        n[1] * up[2] - n[2] * up[1],
        n[2] * up[0] - n[0] * up[2],
        n[0] * up[1] - n[1] * up[0],
    ];
    let cl = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt().max(1e-9);
    [c[0] / cl, c[1] / cl, c[2] / cl]
}

/// Тангенты по MikkTSpace (`bevy_mikktspace`) — тому же алгоритму, против
/// которого пекут Blender/Substance: пространство усредняется по группам
/// вершин с одинаковыми pos/normal/uv с угловыми весами, w — знак
/// битангента из ориентации UV (зеркальные острова дают w = −1, шейдер
/// выводит битангент как w·cross(n, t)). Записывает tangent.xyzw в
/// компоненты [8..12]; вызывать после сборки pos/normal/uv и индексов.
/// Пост-проход: ортонормализация к нормали + фолбэк [`perpendicular_to`]
/// для вырожденных/не покрытых гранями вершин. Здесь w хранится в локальном пространстве;
/// отрицательный детерминант модели учитывается вершинным шейдером.
pub fn compute_tangents(vertices: &mut [[f32; 16]], indices: &[u32]) {
    /// Адаптер вершин/индексов под граневый трейт Geometry.
    struct Mikkt<'a> {
        vertices: &'a [[f32; 16]],
        indices: &'a [u32],
        /// tangent_encoded ([x, y, z, ±1]) по индексу вершины; [0,0,0,0] —
        /// слот ещё не получил значение (None из алгоритма или изолированная
        /// вершина) → фолбэк пост-прохода.
        out: Vec<[f32; 4]>,
    }

    impl Mikkt<'_> {
        fn corner(&self, face: usize, vert: usize) -> Option<&[f32; 16]> {
            let i = *self.indices.get(face * 3 + vert)? as usize;
            self.vertices.get(i)
        }
    }

    impl Geometry for Mikkt<'_> {
        fn num_faces(&self) -> usize {
            self.indices.len() / 3
        }
        fn num_vertices_of_face(&self, _face: usize) -> usize {
            3
        }
        fn position(&self, face: usize, vert: usize) -> [f32; 3] {
            self.corner(face, vert)
                .map(|v| [v[0], v[1], v[2]])
                .unwrap_or([0.0; 3])
        }
        fn normal(&self, face: usize, vert: usize) -> [f32; 3] {
            self.corner(face, vert)
                .map(|v| [v[3], v[4], v[5]])
                .unwrap_or([0.0; 3])
        }
        fn tex_coord(&self, face: usize, vert: usize) -> [f32; 2] {
            self.corner(face, vert)
                .map(|v| [v[6], v[7]])
                .unwrap_or([0.0; 2])
        }
        fn set_tangent(&mut self, ts: Option<TangentSpace>, face: usize, vert: usize) {
            let Some(slot) = self
                .indices
                .get(face * 3 + vert)
                .and_then(|&i| self.out.get_mut(i as usize))
            else {
                return;
            };
            if let Some(ts) = ts {
                *slot = ts.tangent_encoded();
            }
        }
    }

    let mut mikkt = Mikkt {
        vertices,
        indices,
        out: vec![[0.0; 4]; vertices.len()],
    };
    // Ошибка недостижима (enum ошибок пуст) — фолбэк не нужен.
    let _ = generate_tangents(&mut mikkt);
    let out = mikkt.out;

    for (v, enc) in vertices.iter_mut().zip(&out) {
        let n = [v[3], v[4], v[5]];
        // Ортонормализация: убрать нормальную составляющую.
        let dot = n[0] * enc[0] + n[1] * enc[1] + n[2] * enc[2];
        let mut t = [
            enc[0] - n[0] * dot,
            enc[1] - n[1] * dot,
            enc[2] - n[2] * dot,
        ];
        let len = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
        if len.is_finite() && len > 1e-9 {
            t = [t[0] / len, t[1] / len, t[2] / len];
            v[8] = t[0];
            v[9] = t[1];
            v[10] = t[2];
            v[11] = if enc[3] < 0.0 { -1.0 } else { 1.0 };
        } else {
            // Вырожденный/пустой слот — любой перпендикуляр, w = +1.
            let t = perpendicular_to(n);
            v[8] = t[0];
            v[9] = t[1];
            v[10] = t[2];
            v[11] = 1.0;
        }
    }
}

/// Сглаживание нормалей импорта: нормали вершины с совпадающей позицией
/// (bitwise) усредняются по всем таким вершинам. Запечённый по-граневой
/// Порог сглаживания импорта: нормали двух вершин одной позиции сливаются,
/// только если угол между ними меньше ~60° (dot > 0.5). Пологие складки
/// ткани сглаживаются, острые рёбра (разбивка вершин автора, углы 90°)
/// сохраняют нормали граней.
const SMOOTH_LINK_COS: f32 = 0.5;

/// Сглаживание нормалей импорта: нормали вершин с совпадающей позицией
/// (bitwise) усредняются ПО КЛАСТЕРАМ — внутри группы позиции экземпляры
/// связываются в кластеры, пока угол между нормалями < ~60°
/// ([`SMOOTH_LINK_COS`]). Запечённый по-граневой шейдинг пологих складок
/// (фасеты на ткани) становится гладким; острые рёбра и встречные слои
/// двусторонней ткани (dot < 0) в один кластер не попадают — знак слоя и
/// острые углы сохраняются. UV-швы не сливаются: топология, индексы и UV не
/// меняются, только компоненты [3..6]. После вызова тангенты нужно
/// пересчитать ([`compute_tangents`]) — они ортонормализованы к прежним
/// нормалям.
pub fn smooth_normals(vertices: &mut [[f32; 16]]) {
    let mut groups: HashMap<[u32; 3], Vec<usize>> = HashMap::new();
    for (i, v) in vertices.iter().enumerate() {
        let key = [v[0].to_bits(), v[1].to_bits(), v[2].to_bits()];
        groups.entry(key).or_default().push(i);
    }
    for idxs in groups.into_values() {
        if idxs.len() < 2 {
            continue;
        }
        // Кластеризация: BFS от каждого непосещённого экземпляра; кластер —
        // все нормали в пределах порога от ЗАТРАВОЧНОЙ (сравнение с фикси-
        // рованной нормалью, не с плывущим средним — порядок не важен).
        let normals: Vec<[f32; 3]> = idxs
            .iter()
            .map(|&i| [vertices[i][3], vertices[i][4], vertices[i][5]])
            .collect();
        let mut cluster_of = vec![usize::MAX; idxs.len()];
        let mut clusters: Vec<[f32; 3]> = Vec::new();
        for start in 0..idxs.len() {
            if cluster_of[start] != usize::MAX {
                continue;
            }
            let id = clusters.len();
            let seed = normals[start];
            let mut acc = seed;
            cluster_of[start] = id;
            let mut queue = vec![start];
            while let Some(_i) = queue.pop() {
                for (j, n) in normals.iter().enumerate() {
                    if cluster_of[j] != usize::MAX {
                        continue;
                    }
                    if n[0] * seed[0] + n[1] * seed[1] + n[2] * seed[2] > SMOOTH_LINK_COS {
                        cluster_of[j] = id;
                        acc = [acc[0] + n[0], acc[1] + n[1], acc[2] + n[2]];
                        queue.push(j);
                    }
                }
            }
            clusters.push(acc);
        }
        for (slot, &ci) in cluster_of.iter().enumerate() {
            let avg = clusters[ci];
            let len = (avg[0] * avg[0] + avg[1] * avg[1] + avg[2] * avg[2]).sqrt();
            if len < 1e-9 {
                continue;
            }
            let v = &mut vertices[idxs[slot]];
            v[3] = avg[0] / len;
            v[4] = avg[1] / len;
            v[5] = avg[2] / len;
        }
    }
}

/// Цвет вершины «по умолчанию» (П4 vertex paint): умножение на белый —
/// no-op, генераторы/старые файлы без COLOR_0 выглядят как раньше.
pub const VERTEX_COLOR_WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

/// Вершина без цвета ([f32;11]: pos3, nrm3, uv2, tangent.xyz-плейсхолдер) +
/// цвет → [f32;16]. W тангент-плейсхолдера = +1 (без зеркала) — расчётный
/// путь (compute_tangents) перезаписывает тангент целиком, включая w.
pub fn with_color(v: [f32; 11], c: [f32; 4]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    out[..11].copy_from_slice(&v);
    out[11] = 1.0;
    out[12..].copy_from_slice(&c);
    out
}

/// Геометрия с белым цветом у всех вершин (генераторы примитивов).
fn cpu_white(vertices: Vec<[f32; 11]>, indices: Vec<u32>) -> CpuMesh {
    CpuMesh {
        vertices: vertices
            .into_iter()
            .map(|v| with_color(v, VERTEX_COLOR_WHITE))
            .collect(),
        indices,
    }
}

/// Квад 1×1 в плоскости XZ с нормалью +Y (масштабируется модель-матрицей).
pub fn plane() -> CpuMesh {
    let mut cpu = cpu_white(
        vec![
            [-0.5, 0.0, -0.5, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            [0.5, 0.0, -0.5, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0],
            [0.5, 0.0, 0.5, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 0.0, 0.0],
            [-0.5, 0.0, 0.5, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0],
        ],
        // CCW со стороны нормали (+Y): front_facing в fs_gbuffer считает
        // лицевой стороной обмотку — она обязана совпадать с атрибутом
        // нормали (куллинга нет, но двусторонний флип нормали смотрит ff).
        vec![0, 2, 1, 0, 3, 2],
    );
    compute_tangents(&mut cpu.vertices, &cpu.indices);
    cpu
}

/// Единичный куб (ребро 1) с плоскими нормалями.
pub fn cube() -> CpuMesh {
    let positions: [[f32; 3]; 8] = [
        [-0.5, -0.5, -0.5],
        [0.5, -0.5, -0.5],
        [0.5, 0.5, -0.5],
        [-0.5, 0.5, -0.5],
        [-0.5, -0.5, 0.5],
        [0.5, -0.5, 0.5],
        [0.5, 0.5, 0.5],
        [-0.5, 0.5, 0.5],
    ];
    // (вершины грани, нормаль)
    let faces: [([usize; 4], [f32; 3]); 6] = [
        ([1, 0, 3, 2], [0.0, 0.0, -1.0]), // -Z
        ([4, 5, 6, 7], [0.0, 0.0, 1.0]),  // +Z
        ([0, 4, 7, 3], [-1.0, 0.0, 0.0]), // -X
        ([5, 1, 2, 6], [1.0, 0.0, 0.0]),  // +X
        ([3, 7, 6, 2], [0.0, 1.0, 0.0]),  // +Y
        ([0, 1, 5, 4], [0.0, -1.0, 0.0]), // -Y
    ];

    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    // UV грани: каждый квад разворачивается в 0..1 — текстуры кубов без
    // атласа натягиваются на грань целиком.
    let face_uv: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    for (quad, normal) in faces {
        let base = vertices.len() as u32;
        for (i, &vi) in quad.iter().enumerate() {
            let p = positions[vi];
            vertices.push([
                p[0],
                p[1],
                p[2],
                normal[0],
                normal[1],
                normal[2],
                face_uv[i][0],
                face_uv[i][1],
                0.0,
                0.0,
                0.0,
            ]);
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    let mut cpu = cpu_white(vertices, indices);
    compute_tangents(&mut cpu.vertices, &cpu.indices);
    cpu
}

/// UV-сфера радиуса 1 (сегменты × кольца), сглаженные нормали.
pub fn sphere(segments: u32, rings: u32) -> CpuMesh {
    let segments = segments.max(3);
    let rings = rings.max(2);
    let mut vertices = Vec::new();
    for r in 0..=rings {
        let phi = std::f32::consts::PI * r as f32 / rings as f32;
        let (sin_p, cos_p) = phi.sin_cos();
        for s in 0..=segments {
            let theta = std::f32::consts::TAU * s as f32 / segments as f32;
            let (sin_t, cos_t) = theta.sin_cos();
            let n = [sin_p * cos_t, cos_p, sin_p * sin_t];
            vertices.push([
                n[0],
                n[1],
                n[2],
                n[0],
                n[1],
                n[2],
                s as f32 / segments as f32,
                r as f32 / rings as f32,
                0.0,
                0.0,
                0.0,
            ]);
        }
    }
    let mut indices = Vec::new();
    for r in 0..rings {
        for s in 0..segments {
            let a = r * (segments + 1) + s;
            let b = a + segments + 1;
            indices.extend_from_slice(&[a, a + 1, b, a + 1, b + 1, b]);
        }
    }
    let mut cpu = cpu_white(vertices, indices);
    compute_tangents(&mut cpu.vertices, &cpu.indices);
    cpu
}

/// Цилиндр: диаметр 1, высота 1, центр в середине высоты. Бок — гладкие
/// нормали, крышки — отдельные вершины (нормаль ±Y). Раскладка рядов/колонок
/// и порядок индексов — как у [`sphere`] (ряд «сверху вниз», θ с x=cos/z=sin),
/// поэтому ориентация граней совпадает с проверенным примитивом.
pub fn cylinder(segments: u32) -> CpuMesh {
    let segments = segments.max(3);
    let mut vertices = Vec::new();
    // Бок: ряд 0 — верхнее кольцо (v=0), ряд 1 — нижнее (v=1).
    for y in [0.5, -0.5] {
        for s in 0..=segments {
            let theta = std::f32::consts::TAU * s as f32 / segments as f32;
            let (sin_t, cos_t) = theta.sin_cos();
            let n = [cos_t, 0.0, sin_t];
            vertices.push([
                0.5 * n[0],
                y,
                0.5 * n[2],
                n[0],
                n[1],
                n[2],
                s as f32 / segments as f32,
                1.0 - (y + 0.5),
                0.0,
                0.0,
                0.0,
            ]);
        }
    }
    let side = (segments + 1) as u32;
    let mut indices = Vec::new();
    for s in 0..segments {
        let a = s;
        let b = a + side;
        indices.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
    }
    // Крышки: веер из центра, uv полярные. Направление обхода — как у
    // граней ±Y куба.
    for (y, normal, cw) in [
        (0.5, [0.0, 1.0, 0.0], true),
        (-0.5, [0.0, -1.0, 0.0], false),
    ] {
        let center = vertices.len() as u32;
        vertices.push([
            0.0, y, 0.0, normal[0], normal[1], normal[2], 0.5, 0.5, 0.0, 0.0, 0.0,
        ]);
        for s in 0..=segments {
            let theta = std::f32::consts::TAU * s as f32 / segments as f32;
            let (sin_t, cos_t) = theta.sin_cos();
            let p = [0.5 * cos_t, y, 0.5 * sin_t];
            vertices.push([
                p[0],
                p[1],
                p[2],
                normal[0],
                normal[1],
                normal[2],
                0.5 + p[0],
                0.5 + p[2],
                0.0,
                0.0,
                0.0,
            ]);
        }
        let ring = center + 1;
        for s in 0..segments {
            let (a, b) = if cw {
                (ring + s + 1, ring + s)
            } else {
                (ring + s, ring + s + 1)
            };
            indices.extend_from_slice(&[center, a, b]);
        }
    }
    let mut cpu = cpu_white(vertices, indices);
    compute_tangents(&mut cpu.vertices, &cpu.indices);
    cpu
}

/// Конус: диаметр основания 1, высота 1, вершина сверху (y=+0.5). Бок —
/// гладкие нормали (нормаль наклонной поверхности, не радиальная), низ —
/// плоская крышка. Бок построен как вырожденная сетка sphere (ряд 0 —
/// кольцо вершин, совпадающих с вершиной конуса, — те же нулевые
/// треугольники, что у полюсов сферы).
pub fn cone(segments: u32) -> CpuMesh {
    let segments = segments.max(3);
    let apex = [0.0f32, 0.5, 0.0];
    // Нормаль боковой поверхности: n = normalize((h·cosθ, r, h·sinθ)),
    // h = 1, r = 0.5.
    let slant = (1.25f32).sqrt();
    let mut vertices = Vec::new();
    for s in 0..=segments {
        let theta = std::f32::consts::TAU * s as f32 / segments as f32;
        let (sin_t, cos_t) = theta.sin_cos();
        let n = [cos_t / slant, 0.5 / slant, sin_t / slant];
        vertices.push([
            apex[0],
            apex[1],
            apex[2],
            n[0],
            n[1],
            n[2],
            s as f32 / segments as f32,
            0.0,
            0.0,
            0.0,
            0.0,
        ]);
    }
    for s in 0..=segments {
        let theta = std::f32::consts::TAU * s as f32 / segments as f32;
        let (sin_t, cos_t) = theta.sin_cos();
        let n = [cos_t / slant, 0.5 / slant, sin_t / slant];
        vertices.push([
            0.5 * cos_t,
            -0.5,
            0.5 * sin_t,
            n[0],
            n[1],
            n[2],
            s as f32 / segments as f32,
            1.0,
            0.0,
            0.0,
            0.0,
        ]);
    }
    let side = (segments + 1) as u32;
    let mut indices = Vec::new();
    for s in 0..segments {
        let a = s;
        let b = a + side;
        indices.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
    }
    // Нижняя крышка.
    let center = vertices.len() as u32;
    vertices.push([0.0, -0.5, 0.0, 0.0, -1.0, 0.0, 0.5, 0.5, 0.0, 0.0, 0.0]);
    for s in 0..=segments {
        let theta = std::f32::consts::TAU * s as f32 / segments as f32;
        let (sin_t, cos_t) = theta.sin_cos();
        let p = [0.5 * cos_t, -0.5, 0.5 * sin_t];
        vertices.push([
            p[0],
            p[1],
            p[2],
            0.0,
            -1.0,
            0.0,
            0.5 + p[0],
            0.5 + p[2],
            0.0,
            0.0,
            0.0,
        ]);
    }
    let ring = center + 1;
    for s in 0..segments {
        indices.extend_from_slice(&[center, ring + s, ring + s + 1]);
    }
    let mut cpu = cpu_white(vertices, indices);
    compute_tangents(&mut cpu.vertices, &cpu.indices);
    cpu
}

/// Тор, лежащий в XZ: внешний диаметр 1 (R=0.3, трубка r=0.2), стоит на
/// земле при y=0.2. Ряды идут по трубке от верхнего кольца наружу-вниз —
/// та же раскладка «сверху вниз», что у [`sphere`].
pub fn torus(segments: u32, rings: u32) -> CpuMesh {
    let segments = segments.max(3);
    let rings = rings.max(3);
    const R: f32 = 0.3;
    const TUBE: f32 = 0.2;
    let mut vertices = Vec::new();
    for i in 0..=rings {
        // φ от π/2 (верх трубки) вниз: снаружи → низ → внутри → наверх.
        let phi = std::f32::consts::FRAC_PI_2 - std::f32::consts::TAU * i as f32 / rings as f32;
        let (sin_p, cos_p) = phi.sin_cos();
        for s in 0..=segments {
            let theta = std::f32::consts::TAU * s as f32 / segments as f32;
            let (sin_t, cos_t) = theta.sin_cos();
            let n = [cos_p * cos_t, sin_p, cos_p * sin_t];
            let rho = R + TUBE * cos_p;
            vertices.push([
                rho * cos_t,
                TUBE * sin_p,
                rho * sin_t,
                n[0],
                n[1],
                n[2],
                s as f32 / segments as f32,
                i as f32 / rings as f32,
                0.0,
                0.0,
                0.0,
            ]);
        }
    }
    let mut indices = Vec::new();
    for i in 0..rings {
        for s in 0..segments {
            let a = i * (segments + 1) + s;
            let b = a + segments + 1;
            indices.extend_from_slice(&[a, a + 1, b, a + 1, b + 1, b]);
        }
    }
    let mut cpu = cpu_white(vertices, indices);
    compute_tangents(&mut cpu.vertices, &cpu.indices);
    cpu
}

/// Куст травы (расселение, Э1): пять твёрдых клиньев-лезвий вокруг центра.
/// Высота ~0.35, радиус ~0.12; uv.y — доля высоты (0 у корня, 1 у кончика) —
/// вес вершинного ветра в shader-графе. Раскладка фиксированная (без RNG) —
// детерминизм для тестов; разнообразие даёт случайный поворот/масштаб
// инстанса при расстановке. LOD (Э6): уровень 1 — три клина через один
// ([0,2,4] — круг покрыт равномерно), уровень 2 — два ([1,3]); экстенты
// общие — выбор уровня идёт общим механизмом 49c по экранному радиусу.
pub fn blade() -> CpuMesh {
    blade_tuft(&[0, 1, 2, 3, 4])
}

/// Куст, уровень 1 (Э6): три клина из пяти.
pub fn blade_lod1() -> CpuMesh {
    blade_tuft(&[0, 2, 4])
}

/// Куст, уровень 2 (Э6): два клина — дальняя дистанция/грубый бакет.
pub fn blade_lod2() -> CpuMesh {
    blade_tuft(&[1, 3])
}

/// Геометрия куста из выбранных клиньев таблицы BLADES.
fn blade_tuft(take: &[usize]) -> CpuMesh {
    /// (угол корня, смещение корня от центра, высота клина, полуширина у
    /// корня, уклон кончика): 5 клиньев, по часовой через ~72°.
    const BLADES: [(f32, f32, f32, f32, f32); 5] = [
        (0.0, 0.02, 0.36, 0.020, 0.30),
        (2.1, 0.05, 0.30, 0.017, 0.36),
        (4.2, 0.03, 0.34, 0.019, 0.27),
        (1.05, 0.06, 0.27, 0.015, 0.40),
        (3.15, 0.04, 0.32, 0.018, 0.33),
    ];
    let mut vertices = Vec::with_capacity(take.len() * 5);
    let mut indices = Vec::with_capacity(take.len() * 9);
    for &bi in take {
        let &(angle, root_r, height, half_w, lean) = &BLADES[bi];
        let (sin_a, cos_a) = angle.sin_cos();
        // Клин лежит в вертикальной плоскости направления; нормаль —
        // горизонтальный перпендикуляр (двусторонность даёт SgCull::None,
        // ff-флип в fs_gbuffer развернёт при взгляде сзади).
        let dir = [cos_a, 0.0, sin_a];
        let n = [-sin_a, 0.0, cos_a];
        let root = [cos_a * root_r, 0.0, sin_a * root_r];
        // Уклон: кончик смещается вдоль направления (фактор 0.3 как в AMD).
        let tip_off = lean * height;
        let base = vertices.len() as u32;
        let vert = |p: [f32; 3], v: f32, side: f32| {
            [
                p[0], p[1], p[2], n[0], n[1], n[2], side, // u: 0/1 поперёк клина
                v,    // v: доля высоты — вес ветра
                0.0, 0.0, 0.0,
            ]
        };
        // Корень/середина — двойные вершины (лево/право), кончик — одна.
        let mid = [
            root[0] + dir[0] * tip_off * 0.4,
            height * 0.55,
            root[2] + dir[2] * tip_off * 0.4,
        ];
        let tip = [
            root[0] + dir[0] * tip_off,
            height,
            root[2] + dir[2] * tip_off,
        ];
        vertices.push(vert(
            [root[0] - dir[2] * half_w, 0.0, root[2] + dir[0] * half_w],
            0.0,
            0.0,
        ));
        vertices.push(vert(
            [root[0] + dir[2] * half_w, 0.0, root[2] - dir[0] * half_w],
            0.0,
            1.0,
        ));
        let mid_w = half_w * 0.55;
        vertices.push(vert(
            [mid[0] - dir[2] * mid_w, mid[1], mid[2] + dir[0] * mid_w],
            0.55,
            0.0,
        ));
        vertices.push(vert(
            [mid[0] + dir[2] * mid_w, mid[1], mid[2] - dir[0] * mid_w],
            0.55,
            1.0,
        ));
        vertices.push(vert(tip, 1.0, 0.5));
        indices.extend_from_slice(&[
            base,
            base + 1,
            base + 2,
            base + 1,
            base + 3,
            base + 2,
            base + 2,
            base + 3,
            base + 4,
        ]);
    }
    let mut cpu = cpu_white(vertices, indices);
    compute_tangents(&mut cpu.vertices, &cpu.indices);
    cpu
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Сглаживание нормалей импорта с сохранением острых рёбер: треугольники
    /// ABC (нормаль +Z) и ACD (+X) сходятся под 90° — общие позиции A, C
    /// сохраняют нормали граней (ребро острое); ABE — пологая складка 45° от
    /// ABC — общие позиции A, B усредняются. Встречный слой (двусторонняя
    /// ткань) не подмешивается: знак слоя сохраняется. После пересчёта
    /// тангенты перпендикулярны нормалям.
    #[test]
    fn smooth_normals_averages_by_position() {
        use std::f32::consts::FRAC_1_SQRT_2;
        let face1 = [0.0f32, 0.0, 1.0]; // tri ABC в плоскости XY
        let face2 = [1.0f32, 0.0, 0.0]; // tri ACD — 90° к ABC (острое ребро)
        let face3 = [0.0f32, -FRAC_1_SQRT_2, FRAC_1_SQRT_2]; // tri ABE — 45° к ABC
        let mk = |p: [f32; 3], n: [f32; 3], uv: [f32; 2]| {
            with_color(
                [
                    p[0], p[1], p[2], n[0], n[1], n[2], uv[0], uv[1], 0.0, 0.0, 0.0,
                ],
                VERTEX_COLOR_WHITE,
            )
        };
        let a = [0.0, 0.0, 0.0];
        let b = [1.0, 0.0, 0.0];
        let c = [0.0, 1.0, 0.0];
        let d = [0.0, 0.0, 1.0];
        let e = [0.0f32, FRAC_1_SQRT_2, FRAC_1_SQRT_2];
        let front = vec![
            mk(a, face1, [0.0, 0.0]), // 0: A (ABC)
            mk(b, face1, [1.0, 0.0]), // 1: B (ABC, общая с ABE)
            mk(c, face1, [0.0, 1.0]), // 2: C (ABC)
            mk(a, face2, [0.0, 0.0]), // 3: A (ACD)
            mk(c, face2, [1.0, 0.0]), // 4: C (ACD)
            mk(d, face2, [0.0, 1.0]), // 5: D
            mk(a, face3, [0.0, 0.0]), // 6: A (ABE)
            mk(b, face3, [1.0, 0.0]), // 7: B (ABE)
            mk(e, face3, [0.0, 1.0]), // 8: E
        ];
        // Второй слой ткани: те же позиции, встречные нормали.
        let back: Vec<[f32; 16]> = front
            .iter()
            .map(|v| {
                let mut w = *v;
                w[3] = -w[3];
                w[4] = -w[4];
                w[5] = -w[5];
                w
            })
            .collect();
        let mut vertices = [front, back].concat();
        let indices: Vec<u32> = (0..18u32).collect();
        smooth_normals(&mut vertices);

        // Складка 45°: A и B на tri ABC/ABE получают среднее face1+face3.
        let fold = {
            let s = [
                face1[0] + face3[0],
                face1[1] + face3[1],
                face1[2] + face3[2],
            ];
            let l = (s[0] * s[0] + s[1] * s[1] + s[2] * s[2]).sqrt();
            [s[0] / l, s[1] / l, s[2] / l]
        };
        for i in [0usize, 6, 1, 7] {
            let n = [vertices[i][3], vertices[i][4], vertices[i][5]];
            assert!(
                (n[0] - fold[0]).abs() < 1e-4
                    && (n[1] - fold[1]).abs() < 1e-4
                    && (n[2] - fold[2]).abs() < 1e-4,
                "складка: вершина {i} = {fold:?}, а не {n:?}"
            );
        }
        // Острое ребро 90°: A, C, D на tri ACD сохраняют нормаль грани.
        for i in [3usize, 4, 5] {
            let n = [vertices[i][3], vertices[i][4], vertices[i][5]];
            assert!(
                (n[0] - face2[0]).abs() < 1e-4
                    && (n[1] - face2[1]).abs() < 1e-4
                    && (n[2] - face2[2]).abs() < 1e-4,
                "острое ребро: вершина {i} = {face2:?}, а не {n:?}"
            );
        }
        // C на tri ABC — не в складке (в ACD 90°, в ABE не участвует) — face1.
        let n = [vertices[2][3], vertices[2][4], vertices[2][5]];
        assert!(
            (n[0] - face1[0]).abs() < 1e-4 && (n[2] - face1[2]).abs() < 1e-4,
            "C (ABC): {face1:?}, а не {n:?}"
        );
        // Задний слой: ориентация сохранена (складка зеркальна, ребро остро).
        for i in [0usize, 6] {
            let n = [vertices[i + 9][3], vertices[i + 9][4], vertices[i + 9][5]];
            assert!(
                (n[0] + fold[0]).abs() < 1e-4 && (n[2] + fold[2]).abs() < 1e-4,
                "задний слой {i}: знак сохранён, а не {n:?}"
            );
        }
        let n = [vertices[12][3], vertices[12][4], vertices[12][5]];
        assert!(
            (n[0] + face2[0]).abs() < 1e-4 && (n[2] + face2[2]).abs() < 1e-4,
            "задний слой ACD острый: {n:?}"
        );

        compute_tangents(&mut vertices, &indices);
        for i in [0usize, 3, 12] {
            let (n, t) = (
                [vertices[i][3], vertices[i][4], vertices[i][5]],
                [vertices[i][8], vertices[i][9], vertices[i][10]],
            );
            let dot = n[0] * t[0] + n[1] * t[1] + n[2] * t[2];
            assert!(dot.abs() < 1e-4, "тангент {i} ⊥ нормали");
        }
    }

    /// Процедурная библиотека: 7 мешей (Э1 добавил blade), стабильные
    /// слоты, геометрия корректна.
    #[test]
    fn procedural_library_is_well_formed() {
        let lib = MeshLibrary::procedural();
        assert_eq!(lib.len(), 7);
        assert_eq!(lib.id_of("plane"), Some(MeshId::PLANE));
        assert_eq!(lib.id_of("cube"), Some(MeshId::CUBE));
        assert_eq!(lib.id_of("sphere"), Some(MeshId::SPHERE));
        assert_eq!(lib.id_of("cylinder"), Some(MeshId::CYLINDER));
        assert_eq!(lib.id_of("cone"), Some(MeshId::CONE));
        assert_eq!(lib.id_of("torus"), Some(MeshId::TORUS));
        assert_eq!(lib.id_of("blade"), Some(MeshId::BLADE));
        assert_eq!(lib.name_of(MeshId::CUBE), "cube");

        for i in 0..lib.len() {
            let asset = lib.asset(MeshId(i as u32));
            let m = &asset.cpu;
            assert_eq!(m.indices.len() % 3, 0, "{}: треугольники", asset.name);
            assert!(m.index_count() >= 6);
            assert!(
                m.indices.iter().all(|i| (*i as usize) < m.vertices.len()),
                "{}: индексы в границах",
                asset.name
            );
            assert!(
                m.vertices.iter().all(|v| v.iter().all(|c| c.is_finite())),
                "{}: без NaN",
                asset.name
            );
            // Границы согласованы: радиус конечен и положителен.
            assert!(asset.bounds_radius.is_finite() && asset.bounds_radius > 0.0);
        }
        // Юнит-сфера: радиус ≈ 1, центр ≈ 0.
        let s = lib.asset(MeshId::SPHERE);
        assert!((s.bounds_radius - 1.0).abs() < 1e-3);
        // Юнит-куб: полудиагональ √3/2, центр в нуле.
        let c = lib.asset(MeshId::CUBE);
        assert!((c.bounds_radius - (0.75f32).sqrt()).abs() < 1e-3);
        for a in 0..3 {
            assert!(c.bounds_center[a].abs() < 1e-6);
        }
        // Цилиндр/конус: r=0.5, h=1 — полудиагональ √0.5, центр в нуле.
        for id in [MeshId::CYLINDER, MeshId::CONE] {
            let a = lib.asset(id);
            assert!(
                (a.bounds_radius - (0.5f32).sqrt()).abs() < 1e-3,
                "{}: радиус √0.5, а не {}",
                a.name,
                a.bounds_radius
            );
            for axis in 0..3 {
                assert!(
                    a.bounds_center[axis].abs() < 1e-6,
                    "{}: центр в нуле",
                    a.name
                );
            }
        }
        // Тор: внешний радиус R+r = 0.5, центр в нуле.
        let t = lib.asset(MeshId::TORUS);
        assert!(
            (t.bounds_radius - 0.5).abs() < 1e-3,
            "тор: внешний радиус 0.5"
        );
        assert!(
            (t.aabb_max[1] - 0.2).abs() < 1e-4,
            "тор: высота трубки ±0.2"
        );
    }

    /// push возвращает последовательные хэндлы; id_of находит по имени.
    /// Первый свободный слот — 7 (Э1 занял 6 кустом травы blade).
    #[test]
    fn push_extends_library() {
        let mut lib = MeshLibrary::procedural();
        let id = lib.push("тест".into(), cube());
        assert_eq!(id, MeshId(7));
        assert_eq!(lib.len(), 8);
        assert_eq!(lib.id_of("тест"), Some(id));
        assert_eq!(lib.id_of("нет"), None);
    }

    /// push_full (загрузка сцены/дроп): k-OBB прокси выводится из BVH —
    /// регрессия «один куб в debug-вью gi_proxy», т.к. load.rs идёт сюда,
    /// а не в replace_full. Без BVH — пусто (fallback на единый AABB).
    #[test]
    fn gpu_geometry_interns_identical_meshes_but_not_edited_copies() {
        let mut library = MeshLibrary::procedural();
        let tree_a = library.push("file:forest/first.gem#tree".into(), cube());
        let tree_b = library.push("file:forest/second.gem#tree".into(), cube());
        let a = library.asset(tree_a);
        let b = library.asset(tree_b);
        assert!(a.same_gpu_geometry(b));
        assert_eq!(a.gpu_geometry_fingerprint(), b.gpu_geometry_fingerprint());
        assert_ne!(a.generation, b.generation, "distinct asset handles");

        // Vertex paint is per-asset: editing the second source must not
        // change the first source or keep it in the same GPU intern group.
        let original = library.asset(tree_a).cpu.vertices[0][12];
        assert!(library.paint_colors(tree_b, &[(0, [0.2, 0.3, 0.4, 1.0])]));
        assert_eq!(library.asset(tree_a).cpu.vertices[0][12], original);
        assert!(!library
            .asset(tree_a)
            .same_gpu_geometry(library.asset(tree_b)));
        assert_ne!(
            library.asset(tree_a).gpu_geometry_fingerprint(),
            library.asset(tree_b).gpu_geometry_fingerprint(),
        );
    }

    #[test]
    fn gpu_geometry_interning_respects_lod_and_vertex_layout() {
        let mut library = MeshLibrary::procedural();
        let plain = library.push("plain_tree".into(), cube());
        let multi = library.push_full(
            "lod_tree".into(),
            LoadedMesh {
                cpu: cube(),
                skin: None,
                morphs: None,
                bvh: None,
                surfaces: Vec::new(),
                lods: vec![MeshLod {
                    name: "low".into(),
                    cpu: plane(),
                    surfaces: Vec::new(),
                }],
                cols: Vec::new(),
            },
        );
        assert!(!library.asset(plain).same_gpu_geometry(library.asset(multi)));
        assert_ne!(
            library.asset(plain).gpu_geometry_fingerprint(),
            library.asset(multi).gpu_geometry_fingerprint()
        );
    }

    #[test]
    fn push_full_derives_obb_k_from_bvh() {
        let cpu = sphere(16, 16);
        let bvh = crate::tri_bvh::TriBvh::build(&cpu);
        let loaded = LoadedMesh {
            cpu,
            skin: None,
            morphs: None,
            bvh: Some(bvh),
            surfaces: Vec::new(),
            lods: Vec::new(),
            cols: Vec::new(),
        };
        let mut lib = MeshLibrary::procedural();
        let id = lib.push_full("file:t.glb#s".into(), loaded);
        assert_eq!(
            lib.asset(id).obb_k.len(),
            3,
            "k = tri_count/K_TRIS_PER_BOX + 1 = 3 коробки"
        );

        let bare = LoadedMesh {
            cpu: cube(),
            skin: None,
            morphs: None,
            bvh: None,
            surfaces: Vec::new(),
            lods: Vec::new(),
            cols: Vec::new(),
        };
        let id2 = lib.push_full("file:t.glb#bare".into(), bare);
        assert!(
            lib.asset(id2).obb_k.is_empty(),
            "без BVH — fallback на единый AABB прокси"
        );
    }

    /// replace (этап 15c): MeshId и имя стабильны, контент и границы
    /// обновляются, поколение растёт (рендер перезаливает буферы).
    #[test]
    fn replace_keeps_id_and_bumps_generation() {
        let mut lib = MeshLibrary::procedural();
        let id = lib.push("файл:x.glb#Куб".into(), cube());
        let gen0 = lib.asset(id).generation;

        // Квадрат в XY, вытянутый по X: границы пересчитываются.
        let mut flat = CpuMesh {
            vertices: Vec::new(),
            indices: vec![0, 1, 2, 2, 1, 3],
        };
        for (x, y) in [(0.0, 0.0), (10.0, 0.0), (0.0, 1.0), (10.0, 1.0)] {
            flat.vertices.push(with_color(
                [x, y, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                VERTEX_COLOR_WHITE,
            ));
        }
        assert!(lib.replace(id, flat, None), "замена состоялась");
        assert_eq!(lib.name_of(id), "файл:x.glb#Куб", "имя не тронуто");
        assert!(lib.asset(id).generation > gen0, "поколение выросло");
        // Радиус — от центра AABB (5, 0.5) до дальнего угла (0, 0): √25.25.
        assert!(
            (lib.asset(id).bounds_radius - (25.25f32).sqrt()).abs() < 1e-4,
            "границы пересчитаны"
        );
        assert!((lib.asset(id).aabb_max[0] - 10.0).abs() < 1e-5);
        // Вне библиотеки — false, ничего не ломает.
        assert!(!lib.replace(MeshId(999), cube(), None));
    }

    /// paint_colors (П5b, кисть): цвет в каналы [12..16], поколение растёт
    /// (рендер перезаливает буферы), индексы вне вершин пропускаются
    /// молча, вне библиотеки — false.
    #[test]
    fn paint_colors_writes_and_bumps_generation() {
        let mut lib = MeshLibrary::procedural();
        let id = MeshId::CUBE;
        let gen0 = lib.asset(id).generation;
        let v = lib.asset(id).cpu.vertices.len();

        let red = [1.0, 0.2, 0.1, 1.0];
        assert!(lib.paint_colors(id, &[(0, red), (v as u32 + 7, red)]));
        assert_eq!(
            &lib.asset(id).cpu.vertices[0][12..16],
            &red,
            "цвет записан на месте"
        );
        // Пропущенный индекс не нарушил соседей: остальное — белый фон.
        assert_eq!(lib.asset(id).cpu.vertices[1][12..16], VERTEX_COLOR_WHITE);
        assert!(lib.asset(id).generation > gen0, "поколение выросло");
        // Вне библиотеки — false.
        assert!(!lib.paint_colors(MeshId(999), &[(0, red)]));
    }

    #[test]
    fn sphere_normals_are_unit() {
        let m = sphere(16, 12);
        for v in &m.vertices {
            let len = (v[3] * v[3] + v[4] * v[4] + v[5] * v[5]).sqrt();
            assert!((len - 1.0).abs() < 1e-5, "нормаль не единичная: {len}");
            // позиция совпадает с нормалью (единичная сфера)
            assert!((v[0] - v[3]).abs() < 1e-6);
        }
    }

    /// Куст травы (расселение, Э1): 5 клиньев × (2 двойные + 1 кончик) =
    /// 25 вершин, 15 треугольников; uv.y — доля высоты 0..1 (вес ветра),
    /// нормали единичные горизонтальные, тангенты посчитаны, границы
    /// покрывают высоту самого высокого клина. Слот — сразу после torus.
    #[test]
    fn blade_tuft_layout_is_deterministic() {
        let m = blade();
        assert_eq!(m.vertices.len(), 25, "5 клиньев по 5 вершин");
        assert_eq!(m.indices.len(), 15 * 3, "5 клиньев по 3 треугольника");
        for v in &m.vertices {
            let len = (v[3] * v[3] + v[4] * v[4] + v[5] * v[5]).sqrt();
            assert!((len - 1.0).abs() < 1e-5, "нормаль не единичная: {len}");
            assert!(v[4].abs() < 1e-6, "нормаль куста горизонтальная");
            assert!((0.0..=1.0).contains(&v[7]), "uv.y — доля высоты: {}", v[7]);
            assert!(v[12].abs() > 0.5, "w тангента — знак ±1");
            if v[7].abs() < 1e-6 {
                assert!(v[1].abs() < 1e-6, "корни (uv.y=0) на y=0");
            }
        }
        let lib = MeshLibrary::procedural();
        assert_eq!(lib.id_of("blade"), Some(MeshId::BLADE));
        let a = lib.asset(MeshId::BLADE);
        assert!(
            a.bounds_radius > 0.1 && a.bounds_radius < 1.0,
            "радиус куста"
        );
        assert!(a.aabb_max[1] > 0.3, "высота куста ~0.36");
        assert_eq!(lib.len(), 7, "семь процедурных слотов");
        // LOD (Э6): два уровня, геометрия меньше, экстенты общие.
        assert_eq!(a.lod_count(), 3, "LOD0 + два уровня");
        assert_eq!(
            a.lods[0].cpu.vertices.len(),
            15,
            "LOD1: 3 клина по 5 вершин"
        );
        assert_eq!(
            a.lods[0].cpu.indices.len(),
            9 * 3,
            "LOD1: 3 клина по 3 треуг."
        );
        assert_eq!(a.lods[1].cpu.vertices.len(), 10, "LOD2: 2 клина");
        assert_eq!(
            a.lods[1].cpu.indices.len(),
            6 * 3,
            "LOD2: 2 клина по 3 треуг."
        );
        assert_eq!(a.lods[0].name, "blade_LOD1");
    }

    /// Нормали новых примитивов (меню «Создать») единичные; у цилиндра —
    /// крышки строго ±Y, бок радиальный.
    #[test]
    fn cylinder_cone_torus_normals_are_unit() {
        for (name, m) in [
            ("cylinder", cylinder(16)),
            ("cone", cone(16)),
            ("torus", torus(16, 12)),
        ] {
            for (i, v) in m.vertices.iter().enumerate() {
                let len = (v[3] * v[3] + v[4] * v[4] + v[5] * v[5]).sqrt();
                assert!(
                    (len - 1.0).abs() < 1e-5,
                    "{name}[{i}]: нормаль не единичная: {len}"
                );
            }
        }
        // Цилиндр: y-составляющая боковых нормалей нулевая, у крышек — ±1.
        for v in &cylinder(16).vertices {
            let cap = v[4].abs() > 0.5;
            assert!(
                (v[4].abs() - if cap { 1.0 } else { 0.0 }).abs() < 1e-6,
                "цилиндр: у вершины либо бок (ny=0), либо крышка (ny=±1)"
            );
        }
        // Конус: боковые нормали наклонены вверх одинаково (ny = 0.5/√1.25).
        let cone_ny = 0.5 / 1.25f32.sqrt();
        for v in &cone(16).vertices {
            if v[4] > -0.5 {
                assert!(
                    (v[4] - cone_ny).abs() < 1e-5,
                    "конус: наклон боковой нормали"
                );
            }
        }
    }

    /// Тангенты процедурных мешей (SG18a, MikkTSpace): единичные,
    /// перпендикулярны нормалям, w = ±1; у плоскости — вдоль UV-оси U (+X).
    #[test]
    fn procedural_tangents_are_orthonormal() {
        for (name, m) in [
            ("plane", plane()),
            ("cube", cube()),
            ("sphere", sphere(16, 12)),
            ("cylinder", cylinder(16)),
            ("cone", cone(16)),
            ("torus", torus(16, 12)),
        ] {
            for (i, v) in m.vertices.iter().enumerate() {
                let len = (v[8] * v[8] + v[9] * v[9] + v[10] * v[10]).sqrt();
                assert!(
                    (len - 1.0).abs() < 1e-4,
                    "{name}[{i}]: тангент не единичный: {len}"
                );
                let dot = v[3] * v[8] + v[4] * v[9] + v[5] * v[10];
                assert!(dot.abs() < 1e-4, "{name}[{i}]: тангент не ⟂ нормали: {dot}");
                assert!(
                    (v[11].abs() - 1.0).abs() < 1e-6,
                    "{name}[{i}]: w тангент-знака не ±1: {}",
                    v[11]
                );
            }
        }
        // Плоскость: UV растут по +X/+Z ⇒ тангент = +X.
        for v in &plane().vertices {
            assert!((v[8] - 1.0).abs() < 1e-5, "тангент плоскости вдоль +X");
        }
    }

    /// Знак битангента (w) MikkTSpace: ориентация UV относительно обмотки.
    /// Плоскость с V вдоль +Z при нормали +Y левосторонняя (cross(n, t) = −Z,
    /// а v растёт в +Z) → w = −1; зеркалированная по U — правосторонняя → +1.
    #[test]
    fn mikktspace_handedness_matches_uv_orientation() {
        // Квад 1×1, нормаль +Y, uv: u = -x (зеркало), v = +z.
        let quad = |u_flip: bool| {
            let mut cpu = cpu_white(
                vec![
                    [
                        -0.5,
                        0.0,
                        -0.5,
                        0.0,
                        1.0,
                        0.0,
                        if u_flip { 1.0 } else { 0.0 },
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                    ],
                    [
                        0.5,
                        0.0,
                        -0.5,
                        0.0,
                        1.0,
                        0.0,
                        if u_flip { 0.0 } else { 1.0 },
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                    ],
                    [
                        0.5,
                        0.0,
                        0.5,
                        0.0,
                        1.0,
                        0.0,
                        if u_flip { 0.0 } else { 1.0 },
                        1.0,
                        0.0,
                        0.0,
                        0.0,
                    ],
                    [
                        -0.5,
                        0.0,
                        0.5,
                        0.0,
                        1.0,
                        0.0,
                        if u_flip { 1.0 } else { 0.0 },
                        1.0,
                        0.0,
                        0.0,
                        0.0,
                    ],
                ],
                vec![0, 2, 1, 0, 3, 2],
            );
            compute_tangents(&mut cpu.vertices, &cpu.indices);
            cpu
        };
        let plain = quad(false);
        for v in &plain.vertices {
            assert!((v[8] - 1.0).abs() < 1e-5, "тангент вдоль +X");
            assert!(v[11] < 0.0, "левосторонний UV (v вдоль +Z) → w = −1");
        }
        let mirrored = quad(true);
        for v in &mirrored.vertices {
            assert!((v[8] + 1.0).abs() < 1e-5, "зеркало по U: тангент вдоль −X");
            assert!(v[11] > 0.0, "правосторонний UV → w = +1");
        }
    }

    /// Вырожденные UV (все вершины в одной точке) не дают NaN: фолбэк —
    /// перпендикуляр от нормали.
    #[test]
    fn degenerate_uv_falls_back_to_normal_perpendicular() {
        let mut cpu = CpuMesh {
            vertices: vec![
                [
                    0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.5, 0.5, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0,
                ],
                [
                    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.5, 0.5, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0,
                ],
                [
                    0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.5, 0.5, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0,
                ],
            ],
            indices: vec![0, 1, 2],
        };
        compute_tangents(&mut cpu.vertices, &cpu.indices);
        for v in &cpu.vertices {
            assert!(v[8..11].iter().all(|c| c.is_finite()), "тангент конечен");
            let len = (v[8] * v[8] + v[9] * v[9] + v[10] * v[10]).sqrt();
            assert!((len - 1.0).abs() < 1e-5, "фолбэк-тангент единичный");
            assert!(
                (v[3] * v[8] + v[4] * v[9] + v[5] * v[10]).abs() < 1e-5,
                "фолбэк-тангент ⟂ нормали"
            );
            assert!((v[11] - 1.0).abs() < 1e-6, "фолбэк w = +1");
        }
    }

    /// 49a: хелперы уровней ассета — lod_cpu/lod_surface_range с конвенцией
    /// «пустой список поверхностей = одна поверхность на буфер уровня».
    #[test]
    fn asset_lod_helpers() {
        let base = CpuMesh {
            vertices: vec![[0.0; 16]; 4],
            indices: vec![0, 1, 2, 2, 1, 3],
        };
        let lod1 = CpuMesh {
            vertices: vec![[0.0; 16]; 3],
            indices: vec![0, 1, 2, 2, 1, 0],
        };
        let lod2 = CpuMesh {
            vertices: vec![[0.0; 16]; 3],
            indices: vec![0, 1, 2],
        };
        let mut asset = MeshAsset {
            name: "тест".into(),
            cpu: base,
            bounds_center: [0.0; 3],
            bounds_radius: 1.0,
            aabb_min: [0.0; 3],
            aabb_max: [0.0; 3],
            obb_k: Vec::new(),
            skin: None,
            morphs: None,
            bvh: None,
            surfaces: vec![MeshSurface {
                name: "а".into(),
                first_index: 0,
                index_count: 3,
            }],
            lods: vec![
                MeshLod {
                    name: "тест_LOD1".into(),
                    cpu: lod1,
                    surfaces: vec![
                        MeshSurface {
                            name: "а".into(),
                            first_index: 0,
                            index_count: 3,
                        },
                        MeshSurface {
                            name: "б".into(),
                            first_index: 3,
                            index_count: 3,
                        },
                    ],
                },
                MeshLod {
                    name: "тест_LOD2".into(),
                    cpu: lod2,
                    surfaces: Vec::new(),
                },
            ],
            cols: Vec::new(),
            generation: 0,
        };
        assert_eq!(asset.lod_count(), 3);
        assert_eq!(asset.lod_cpu(0).unwrap().indices.len(), 6);
        assert_eq!(asset.lod_cpu(1).unwrap().indices.len(), 6);
        assert_eq!(asset.lod_cpu(2).unwrap().indices.len(), 3);
        assert!(asset.lod_cpu(3).is_none(), "уровня 3 нет");
        // Уровень 0: одна поверхность из списка.
        assert_eq!(asset.lod_surface_range(0, 0), Some((0, 3)));
        assert_eq!(asset.lod_surface_range(0, 1), None);
        // Уровень 1: две поверхности, локальные диапазоны.
        assert_eq!(asset.lod_surface_range(1, 0), Some((0, 3)));
        assert_eq!(asset.lod_surface_range(1, 1), Some((3, 3)));
        assert_eq!(asset.lod_surface_range(1, 2), None);
        // Уровень 2: пустой список поверхностей = одна на весь буфер.
        assert_eq!(asset.lod_surface_range(2, 0), Some((0, 3)));
        assert_eq!(asset.lod_surface_range(2, 1), None);
        let _ = &mut asset; // мутабельность не ломает хелперы
    }

    /// surface_of_triangle: LOD0-диапазоны через partition_point; пустой
    /// список поверхностей = 0 для валидного треугольника; хвост буфера и
    /// невалидный номер — None.
    #[test]
    fn asset_surface_of_triangle() {
        let asset = |indices: Vec<u32>, surfaces: Vec<MeshSurface>| MeshAsset {
            name: "тест".into(),
            cpu: CpuMesh {
                vertices: vec![[0.0; 16]; 8],
                indices,
            },
            bounds_center: [0.0; 3],
            bounds_radius: 1.0,
            aabb_min: [0.0; 3],
            aabb_max: [0.0; 3],
            obb_k: Vec::new(),
            skin: None,
            morphs: None,
            bvh: None,
            surfaces,
            lods: Vec::new(),
            cols: Vec::new(),
            generation: 0,
        };
        let surf = |name: &str, first_index: u32, index_count: u32| MeshSurface {
            name: name.into(),
            first_index,
            index_count,
        };
        let indices = vec![0, 1, 2, 2, 1, 3, 3, 1, 4];

        // Две поверхности, покрывающие буфер целиком.
        let full = asset(indices.clone(), vec![surf("а", 0, 6), surf("б", 6, 3)]);
        assert_eq!(full.surface_of_triangle(0), Some(0));
        assert_eq!(full.surface_of_triangle(1), Some(0));
        assert_eq!(full.surface_of_triangle(2), Some(1));
        assert_eq!(full.surface_of_triangle(3), None, "за концом буфера");

        // Пустой список — весь меш одна поверхность.
        let empty = asset(indices.clone(), Vec::new());
        assert_eq!(empty.surface_of_triangle(0), Some(0));
        assert_eq!(empty.surface_of_triangle(2), Some(0));
        assert_eq!(empty.surface_of_triangle(3), None);

        // Непокрытый хвост буфера — None.
        let tail = asset(indices.clone(), vec![surf("а", 0, 6)]);
        assert_eq!(tail.surface_of_triangle(1), Some(0));
        assert_eq!(tail.surface_of_triangle(2), None, "хвост не покрыт");

        // Разрыв в начале: треугольник до первой поверхности не принадлежит
        // ни одной.
        let gap = asset(indices.clone(), vec![surf("б", 3, 6)]);
        assert_eq!(gap.surface_of_triangle(0), None);
        assert_eq!(gap.surface_of_triangle(1), Some(0));
        assert_eq!(gap.surface_of_triangle(2), Some(0));

        // Неполная тройка индексов в конце буфера — невалидный треугольник.
        let truncated = asset(vec![0, 1, 2, 2, 1, 3, 3, 1], Vec::new());
        assert_eq!(truncated.surface_of_triangle(1), Some(0));
        assert_eq!(truncated.surface_of_triangle(2), None);
    }

    /// П5d: покраска всех уровней одним вызовом — каждая вершина своего
    /// уровня, соседние не тронуты, одно поколение на мазок, чужой уровень
    /// и индекс за концом уровня молча пропускаются.
    #[test]
    fn paint_levels_paints_each_lod() {
        use std::collections::BTreeMap;
        // Вершина [f32; 16] с цветом в каналах [12..16].
        let vertex = |color: [f32; 4]| {
            let mut v = [0.0f32; 16];
            v[12..16].copy_from_slice(&color);
            v
        };
        let mut lib = MeshLibrary::default();
        let base = CpuMesh {
            vertices: vec![vertex(VERTEX_COLOR_WHITE); 4],
            indices: vec![0, 1, 2, 2, 1, 3],
        };
        let lod1 = CpuMesh {
            vertices: vec![vertex(VERTEX_COLOR_WHITE); 3],
            indices: vec![0, 1, 2],
        };
        let id = lib.push_full(
            "multi".into(),
            LoadedMesh {
                cpu: base,
                skin: None,
                morphs: None,
                bvh: None,
                surfaces: Vec::new(),
                lods: vec![MeshLod {
                    name: "multi_LOD1".into(),
                    cpu: lod1,
                    surfaces: Vec::new(),
                }],
                cols: Vec::new(),
            },
        );
        let red = [1.0, 0.0, 0.0, 1.0];
        let green = [0.0, 1.0, 0.0, 1.0];
        let mut levels: BTreeMap<usize, &[(u32, [f32; 4])]> = BTreeMap::new();
        let lvl0: Vec<(u32, [f32; 4])> = vec![(0, red), (999, green), (100, red)];
        let lvl1: Vec<(u32, [f32; 4])> = vec![(2, red)];
        levels.insert(0, lvl0.as_slice());
        levels.insert(1, lvl1.as_slice());
        levels.insert(5, lvl1.as_slice()); // уровня 5 нет — пропускается
        assert!(lib.paint_levels(id, &levels));

        let white = vertex(VERTEX_COLOR_WHITE);
        let asset = lib.asset(id);
        assert_eq!(asset.cpu.vertices[0], vertex(red), "уровень 0 покрашен");
        assert_eq!(asset.cpu.vertices[1], white, "сосед уровня 0 не тронут");
        assert_eq!(asset.cpu.vertices[3], white, "индекс 999 за концом — skip");
        assert_eq!(
            asset.lods[0].cpu.vertices[2],
            vertex(red),
            "уровень 1 покрашен"
        );
        assert_eq!(
            asset.lods[0].cpu.vertices[0], white,
            "сосед уровня 1 не тронут"
        );
        let generation = asset.generation;
        // Повторный вызов без краски — поколение всё равно растёт (одно на
        // вызов, не на каждый уровень).
        assert!(lib.paint_levels(id, &BTreeMap::new()));
        assert_ne!(lib.asset(id).generation, generation);
    }
}

#[cfg(test)]
mod alife_residency_tests {
    use super::*;
    #[test]
    fn retired_slots_are_reused_without_renumbering_survivors() {
        let mut lib = MeshLibrary::procedural();
        let a = lib.push("stream/a".into(), cube());
        let b = lib.push("stream/b".into(), cube());
        let c = lib.push("stream/c".into(), cube());
        lib.add_alias("stream/alias".into(), a);
        let live = std::collections::BTreeSet::from([b.0]);
        assert_eq!(lib.retire_unused(&live, &Default::default()), 2);
        assert!(lib.id_of("stream/a").is_none());
        assert!(lib.id_of("stream/alias").is_none());
        assert_eq!(lib.id_of("stream/b"), Some(b));
        assert!(lib.try_asset(c).is_none());
        let next = lib.push("stream/d".into(), cube());
        assert_eq!(next, a);
        assert_eq!(lib.id_of("stream/b"), Some(b));
    }
}
