//! Нативные бинарные форматы геометрии: `.gem` (меш) и `.gesk`
//! (скелет + клипы анимации). Этап 16, образец — Unigine `ms15`/`sk10`
//! (developer.unigine.com, «Mesh File Formats»): little-endian, полезная
//! нагрузка LZ4-блобами, таблица блоков с оффсетами (задел под стриминг).
//!
//! Отличия от Unigine осознанные: рантайм GE ест [`CpuMesh`] с
//! интерливнутой вершиной `[f32; 16]` (pos.xyz, normal.xyz, uv.xy,
//! tangent.xyzw — w знака битангента по MikkTSpace) и индексами `u32`;
//! полезная нагрузка сжата LZ4-блоками, вершинные атрибуты разложены по
//! блокам (VERT/NRM1/TANG).
//!
//! # Формат .gem
//! ```text
//! u32  magic "GEM1"
//! u32  version = 2 (v2: TANG [f32;4] со знаком битангента, LODV — вершины
//!              [f32;16]; v1: TANG [f32;3] без знака, LODV — [f32;15] со
//!              знаком +1, читается без миграции)
//! u32  flags — бит0 has_skin; бит1 QUANT_NRM (нормали октэдральные
//!              SNORM16 блоком NRM1, VERT = 20 Б); бит2 IDX8 / бит3 IDX16
//!              (ширина индексов; ни то ни другое — u32); бит4 HAS_BVH
//!              (блок TRIS); биты 5+ не определены — читатель отвергает
//! str  name                     — u32 длина + UTF-8 байты
//! u32  vertex_count
//! u32  index_count
//! f32  aabb_min[3], aabb_max[3] — запечены (compute_bounds на записи)
//! f32  sphere_center[3], sphere_radius
//! u64  skeleton_uid             — только при has_skin (v1: 0, резерв)
//! str  skeleton_path            — только при has_skin: путь к .gesk
//! u32  block_count
//! block table × block_count:
//!   u32 fourcc, u8 algo (0=raw, 1=lz4), u8[3] pad,
//!   u64 offset (от начала файла), u64 uncompressed, u64 compressed
//! payloads:
//!   VERT — [f32;8]×n (32 Б, legacy) или [f32;5]×n (pos+uv, 20 Б при
//!          QUANT_NRM)
//!   NRM1 — [i16;2]×n, октэдральный код нормали (только при QUANT_NRM)
//!   TANG — [f32;4]×n (v2, тангент + w знака битангента; опционален: файлы
//!          без него читаются, тангенты считаются на месте; v1 — [f32;3]×n,
//!          знак +1)
//!   IDXC — u8/u16/u32 × index_count, по флагам ширины
//!   SKNJ ([u32;4]×n) + SKNW ([f32;4]×n) — только при has_skin
//!   TRIS — запечённый треугольный BVH (формат в шапке tri_bvh.rs)
//!   MRPH — морф-таргеты: u32 count; дальше на каждый: str name,
//!          u32 sparse_len, (u32 вершина, f32 дельта[3]) × sparse_len
//!   SURF — поверхности (41a): u32 count; × (str name, u32 first_index,
//!          u32 index_count) — непрерывные диапазоны индексов, один glTF-
//!          примитив. Опционален: 0/1 поверхность — блок не пишется, читается
//!          как одна поверхность на весь буфер (старые файлы).
//!   LODS — таблица LOD-уровней 1..n (49a): u32 extra_count; × (u32
//!          vertex_count, u32 index_count, u32 surface_count, × (str name,
//!          u32 first_index, u32 index_count)). Геометрия уровня 0 — header
//!          + VERT/NRM1/TANG/IDXC. Опционален: отсутствие — меш
//!          одноуровневый (старые файлы).
//!   LODV — вершины уровней 1..n подряд: [f32;16]×Σvertex_count (v2) /
//!          [f32;15]×Σ (v1) / [f32;11]×Σ (legacy) — полная интерливнутая
//!          раскладка рантайма, без квантования (уровни маленькие, LZ4
//!          досжимает).
//!   LODI — индексы уровней 1..n подряд: u32×Σindex_count.
//!   COLS — коллизионные формы из source (П3, конвенция UE): u32 count;
//!          × (u8 kind: 0=box(center f32[3], half f32[3]) / 1=sphere(center
//!          f32[3], radius f32) / 2=hull(u32 n, f32[3]×n)). Опционален:
//!          отсутствие — меш без запечённых коллизий (физика тогда берёт
//!          грубейший LOD).
//! ```
//! Писатель (16e) всегда квантует нормали, выбирает минимальную ширину
//! индексов и запекает BVH; читатель понимает и legacy-раскладку (без
//! флагов — как файлы этапа 16a), и все варианты флагов.
//!
//! # Формат .gesk
//! ```text
//! u32 magic "GESK", u32 version = 1, u32 flags (v1: 0)
//! str name
//! u32 joint_count (≤ MAX_JOINTS)
//! u32 clip_count
//! joints × joint_count (inline): str name, i32 parent (−1 корень),
//!   f32 t[3], f32 r[4], f32 s[3]   — rest-поза
//! block table (как в .gem):
//!   IBND — f32[16]×joint_count, column-major (inverse bind matrices)
//!   CLIP × clip_count — str name, f32 duration, u32 channel_count,
//!     каналы: u16 joint, u8 target (0=T,1=R,2=S), u8 interp (0=Step,1=Linear),
//!             u32 count, f32 times[count], f32 values[count·3] или [count·4]
//!   EVNT (опционален, этап 31b) — u32 count, × (u32 clip_index, str name,
//!     f32 t, f32 t_end, str custom) — события клипов
//!   SECT (опционален, этап 51a) — u32 count, × (str name, u32 clip_index,
//!     f32 start, f32 end, u32 has_next, [u32 next_index]) — секции-монтажи,
//!     next — индекс в том же реестре секций
//! ```
//!
//! # Формат .gean
//! Отдельный ассет анимационных клипов (AN1, образец — Unity `.anim` /
//! UE5 AnimSequence): живёт рядом с `.gem`/`.gesk`, привязывается к
//! скелету ПО ИМЕНИ и при загрузке скинового меша догружается в его
//! [`SkinAsset`] (`merge_anim_clip_sets` в gem_convert) — первый авторитет
//! по именам клипов (совпадающее имя ЗАМЕНЯЕТ inline-клип `.gesk`), новые
//! имена дописываются. Так клипы авторятся/правятся файлом, не трогая
//! меш-ассеты.
//! ```text
//! u32 magic "GEAN", u32 version = 1, u32 flags (v1: FLAG_QUANT_CLIPS всегда)
//! str name           — имя набора (диагностика/браузер)
//! str skeleton_name  — имя скелета-цели; merge по совпадению (регистр и
//!                      концы пробелов не важны, оба пустые тоже совпадают)
//! u32 joint_count    — число джойнтов на экспорте (инфо; валидность каналов
//!                      решается на merge против реального скелета)
//! u32 clip_count
//! block table (как в .gem/.gesk):
//!   CLIP × clip_count — payload как в .gesk (joint-индексы ЛОКАЛЬНЫЕ,
//!                       сверяются с joint_count книги и скелетом на merge)
//!   EVNT / RMOT / SECT / TAGS / SYNG (только клип-члены) / CURV — как
//!   в .gesk, индексы клипов локальные книги. Блоков IBND/MODS/BSPC нет:
//!   скелет/модификаторы/бленд-спейсы остаются прерогативой .gesk.
//! ```
//!
//! Правила чтения: строгие magic/version/флаги; counts валидируются ДО
//! аллокаций (битый файл — `Err`, а не panic); незнакомые блоки
//! пропускаются (расширяемость внутри версии), обязательные отсутствуют
//! или дублируются — ошибка; размеры payload сверяются с counts.

use std::path::Path;

use glam::{Mat4, Quat, Vec3};
use lz4_flex::{compress, decompress};

use crate::anim::{
    AnimCurve, AnimEvent, Channel, ChannelTarget, ChannelValues, Clip, ClipSection, Interpolation,
    LocalTransform, Skeleton, MAX_JOINTS,
};
use crate::mesh::{compute_bounds, CpuMesh, MorphTargets};
use crate::tri_bvh::TriBvh;

const GEM_MAGIC: u32 = fourcc(b"GEM1");
const GESK_MAGIC: u32 = fourcc(b"GESK");
/// Отдельный ассет анимационных клипов (AN1, см. спеку в шапке).
const GEAN_MAGIC: u32 = fourcc(b"GEAN");
const FORMAT_VERSION: u32 = 2;
/// Последняя версия .gem без w у тангентов (TANG [f32;3], LODV [f32;15]):
/// читается как v2 со знаком битангента +1.
const FORMAT_VERSION_V1: u32 = 1;
const FLAG_HAS_SKIN: u32 = 1 << 0;
/// Нормали октэдральные SNORM16 (блок NRM1), VERT = 20 Б (этап 16e).
const FLAG_QUANT_NRM: u32 = 1 << 1;
/// Индексы u8 (этап 16e).
const FLAG_IDX8: u32 = 1 << 2;
/// Индексы u16 (этап 16e); ни IDX8 ни IDX16 — u32.
const FLAG_IDX16: u32 = 1 << 3;
/// Блок TRIS — запечённый треугольный BVH (этап 16f).
const FLAG_HAS_BVH: u32 = 1 << 4;
const FLAG_KNOWN: u32 = FLAG_HAS_SKIN | FLAG_QUANT_NRM | FLAG_IDX8 | FLAG_IDX16 | FLAG_HAS_BVH;

const BLOCK_VERT: u32 = fourcc(b"VERT");
const BLOCK_NRM: u32 = fourcc(b"NRM1");
/// Тангенты (SG18a, v2 — знак битангента): [f32;4]×n, опциональный блок —
/// файлы без него читаются, тангенты досчитываются `compute_tangents` на
/// месте. Файлы v1 несут [f32;3]×n (знак +1).
const BLOCK_TANG: u32 = fourcc(b"TANG");
const BLOCK_IDXC: u32 = fourcc(b"IDXC");
const BLOCK_SKNJ: u32 = fourcc(b"SKNJ");
const BLOCK_SKNW: u32 = fourcc(b"SKNW");
const BLOCK_IBND: u32 = fourcc(b"IBND");
const BLOCK_CLIP: u32 = fourcc(b"CLIP");
const BLOCK_TRIS: u32 = fourcc(b"TRIS");
const BLOCK_MRPH: u32 = fourcc(b"MRPH");
/// События клипов (этап 31b): u32 count, × (u32 clip_index, str name,
/// f32 t, f32 t_end, str custom). Опциональный блок; старые файлы без
/// него читаются как раньше.
const BLOCK_EVENT: u32 = fourcc(b"EVNT");
/// Root motion (этап 32c): u32 count, × u32 clip_index — клипы со флагом
/// `root_motion`. Опциональный блок; без него флаги ложные (старые файлы).
const BLOCK_ROOT: u32 = fourcc(b"RMOT");
/// Бленд-спейсы (этап 32d): u32 space_count, × (str name, u8 auto_speed,
/// u32 axis_count, × (str name, f32 min, f32 max), u32 sample_count,
/// × (u32 clip_index, f32 v0, f32 v1)). Опциональный блок.
const BLOCK_BSPC: u32 = fourcc(b"BSPC");
/// Компрессия клипов (этап 32e): ротации ключей — октэдральный SNORM16
/// (ось 2×i16 + половинный угол i16) вместо f32×4; транслейшн/скейл — f32.
/// Рантайм-.gesk квантует всегда; старые файлы (flags=0) читаются как
/// раньше.
const FLAG_QUANT_CLIPS: u32 = 1 << 5;
/// Поз-модификаторы (этапы 32a–32b): u32 count, далее по kind:
/// 0=aim/1=look — u32 n, u16 chain[n], f32 forward[3], f32 fade_in,
/// f32 fade_out, f32 max_rad_s;
/// 2=ik — u32 n, u16 chain[3], u8 has_pole, [f32 pole[3]], f32 fade_in,
/// f32 fade_out;
/// 3=feet_lock — u32 n, u16 chain[3], str contact_event, f32 floor_offset,
/// f32 fade_in, f32 fade_out.
/// Цели/пины — runtime, не сериализуются.
const BLOCK_MODS: u32 = fourcc(b"MODS");
/// Секции-монтажи (этап 51a): u32 count, × (str name, u32 clip_index,
/// f32 start, f32 end, u32 has_next, [u32 next_index]). Клип-локальные
/// секунды, next — индекс секции в том же реестре. Опциональный блок;
/// старые файлы без него читаются как раньше (секций нет).
const BLOCK_SECT: u32 = fourcc(b"SECT");
/// Теги клипов (этап 51b): u32 count, × (u32 clip_index, u32 tag_count,
/// str tag × tag_count). Список выровнен по клипам; сценарии играют клипы
/// по имени/тегу. Опциональный блок; старые файлы без него читаются как
/// раньше (тегов нет).
const BLOCK_TAGS: u32 = fourcc(b"TAGS");
/// Sync-группы (этап 51f): u32 count, × (u8 kind (0 клип, 1 спейс),
/// u32 index, str name). Члены группы не тикают своим временем — время =
/// групповая фаза часов мира × окно/длительность (см. anim::SyncGroups).
/// Опциональный блок; старые файлы без него читаются как раньше (групп нет).
const BLOCK_SYNC: u32 = fourcc(b"SYNG");
/// Кривые параметров клипов (этап 51g): u32 count, × (u32 clip_index,
/// u32 curve_count, × (str name, u32 key_count, × (f32 t, f32 v))).
/// Треки значений (вес хитбокса и т.п.) — джойнт-независимый буфер,
/// сэмплятся в шину anim_curves. Опциональный блок; старые файлы без
/// него читаются как раньше (кривых нет).
const BLOCK_CURV: u32 = fourcc(b"CURV");
/// Поверхности (этап 41a): u32 count, × (str name, u32 first_index,
/// u32 index_count). Опциональный блок: до одной поверхности не пишется —
/// старые файлы читаются как одноцелевые.
const BLOCK_SURF: u32 = fourcc(b"SURF");
/// LOD-таблица (49a): u32 extra_count; × (u32 vertex_count, u32
/// index_count, u32 surface_count, × (str name, u32 first_index,
/// u32 index_count)). Уровни 1..n; геометрия уровня 0 — header +
/// VERT/NRM1/TANG/IDXC. Опциональный блок: отсутствие — меш одноуровневый.
const BLOCK_LODS: u32 = fourcc(b"LODS");
/// Вершины LOD-уровней 1..n подряд (49a): [f32;16]×Σvertex_count (v2),
/// [f32;15]×Σ (v1) или [f32;11]×Σ (legacy) — полная интерливнутая раскладка
/// рантайма без квантования. Опциональный блок — обязателен при наличии
/// LODS.
const BLOCK_LODV: u32 = fourcc(b"LODV");
/// Индексы LOD-уровней 1..n подряд (49a): u32×Σindex_count. Опциональный
/// блок — обязателен при наличии LODS.
const BLOCK_LODI: u32 = fourcc(b"LODI");
/// Коллизионные формы из source (П3): u32 count, × (u8 kind + данные —
/// см. [`CollisionShape`]). Опциональный блок; без него меш не несёт
/// запечённых коллизий.
const BLOCK_COLS: u32 = fourcc(b"COLS");
/// Цвета вершин (П4 vertex paint): [f32;4]×n (RGBA, линейные). Опциональный
/// блок: писатель кладёт его, только если хоть одна вершина не белая —
/// бесцветные файлы (все старые) читаются белым без блока.
const BLOCK_COLV: u32 = fourcc(b"COLV");

/// Форма коллайдера, запечённая из source (П3): UCX_/UBX_/USP_-субмеши
/// glTF/.blend, пересчитанные в систему координат базового меша.
/// В .gem живёт блоком COLS, физика строит из неё compound-коллайдер.
#[derive(Clone, Debug, PartialEq)]
pub enum CollisionShape {
    /// Ось-выровненный бокс (UBX_): центр и полуразмеры в локале меша.
    Box { center: [f32; 3], half: [f32; 3] },
    /// Сфера (USP_).
    Sphere { center: [f32; 3], radius: f32 },
    /// Выпуклая оболочка (UCX_): точки прокси-геометрии; сам hull строит
    /// физика на Play (точек у авторского прокси — единицы-десятки).
    Hull(Vec<[f32; 3]>),
}

const ALGO_RAW: u8 = 0;
const ALGO_LZ4: u8 = 1;

const BLOCK_ENTRY_BYTES: u64 = 32; // fourcc + algo + pad + offset + 2 размера
const MAX_BLOCKS: u32 = 1024;
const MAX_NAME: usize = 64 * 1024;
/// Верхняя граница размера распакованного блока — защита от битого файла,
/// просящего гигабайты. Самый большой меш движка — на порядки меньше.
const MAX_BLOCK_BYTES: u64 = 1 << 31;

const fn fourcc(s: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*s)
}

/// fourcc → читаемые 4 байта для сообщений об ошибках.
fn fourcc_name(v: u32) -> String {
    String::from_utf8_lossy(&v.to_le_bytes()).into_owned()
}

/// `&[T]` → `&[u8]` для POD-срезов (f32/u32-массивы фиксированного размера),
/// тот же приём, что `bytemuck_view` в mesh.rs — без новых зависимостей.
fn pod_bytes<T>(data: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data)) }
}

// ---------------------------------------------------------------------------
// Запись
// ---------------------------------------------------------------------------

/// Скин-данные для записи `.gem`: выровненные с вершинами JOINTS/WEIGHTS
/// и ссылка на файл скелета (sibling `.gesk`).
pub struct GemSkinSource<'a> {
    pub joints: &'a [[u32; 4]],
    pub weights: &'a [[f32; 4]],
    /// v1: 0 (резерв под GUID-реестр первоклассных ассетов).
    pub skeleton_uid: u64,
    /// Путь к `.gesk`; резолвится относительно папки `.gem`-файла.
    pub skeleton_path: String,
}

/// Прочитанный `.gem`: геометрия + скин-части + морфы + запечённый BVH.
/// Скелет/клипы грузятся отдельно по `skeleton_path` ([`read_skeleton`]) —
/// так их можно шарить между мешами, как у Unigine `.skeleton`.
#[derive(Debug)]
pub struct GemMesh {
    pub name: String,
    pub cpu: CpuMesh,
    pub skin: Option<GemSkinParts>,
    /// Морф-таргеты (этап 16g), если в файле есть блок MRPH.
    pub morphs: Option<MorphTargets>,
    /// Запечённый треугольный BVH (этап 16f), если есть блок TRIS.
    pub bvh: Option<TriBvh>,
    /// Поверхности (этап 41a), если есть блок SURF; пусто = одна поверхность.
    pub surfaces: Vec<crate::mesh::MeshSurface>,
    /// LOD-уровни 1..n (49a), если есть блок LODS; уровень 0 — `cpu`.
    pub lods: Vec<GemLodParts>,
    /// Коллизионные формы (П3), если есть блок COLS; пусто — нет.
    pub cols: Vec<CollisionShape>,
}

/// Один LOD-уровень из блоков LODS/LODV/LODI (49a): геометрия уровня +
/// его поверхности (диапазоны локальны относительно буфера уровня).
#[derive(Debug)]
pub struct GemLodParts {
    pub vertices: Vec<[f32; 16]>,
    pub indices: Vec<u32>,
    pub surfaces: Vec<crate::mesh::MeshSurface>,
}

/// Исходник LOD-уровня для записи (49a): геометрия + поверхности уровня.
pub struct GemLodSource<'a> {
    pub cpu: &'a CpuMesh,
    pub surfaces: &'a [crate::mesh::MeshSurface],
}

/// Октэдральное кодирование единичной нормали в SNORM16×2 (этап 16e):
/// максимум угловой ошибки ~5·10⁻⁴ рад — ниже любого шейдингового порога.
/// Нулевая нормаль кодируется в +Y (валидное значение вместо NaN).
fn oct_encode(v: [f32; 3]) -> [i16; 2] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len < 1e-12 {
        return [0, i16::MAX];
    }
    let inv = 1.0 / len;
    let (mut x, mut y, z) = (v[0] * inv, v[1] * inv, v[2] * inv);
    let inv_l1 = 1.0 / (x.abs() + y.abs() + z.abs());
    x *= inv_l1;
    y *= inv_l1;
    if z < 0.0 {
        // Складываем нижнюю полусферу на боковые грани октэдра.
        let px = x;
        x = (1.0 - y.abs()) * sign(px);
        y = (1.0 - px.abs()) * sign(y);
    }
    [quant_snorm16(x), quant_snorm16(y)]
}

/// Обратное [`oct_encode`]: октэдральная пара → единичная нормаль.
fn oct_decode(q: [i16; 2]) -> [f32; 3] {
    let x = q[0] as f32 / 32767.0;
    let y = q[1] as f32 / 32767.0;
    let z = 1.0 - x.abs() - y.abs();
    let (nx, ny) = if z < 0.0 {
        let px = x;
        ((1.0 - y.abs()) * sign(px), (1.0 - px.abs()) * sign(y))
    } else {
        (x, y)
    };
    let len = (nx * nx + ny * ny + z * z).sqrt();
    if len < 1e-12 {
        [0.0, 1.0, 0.0]
    } else {
        [nx / len, ny / len, z / len]
    }
}

fn sign(f: f32) -> f32 {
    if f >= 0.0 {
        1.0
    } else {
        -1.0
    }
}

fn quant_snorm16(f: f32) -> i16 {
    (f.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

/// Кватернион → 3×SNORM16 (32e): ось вращения ревизором [`oct_encode`]
/// (2×i16, переиспользование энкодера нормалей 16e) + половинный угол в
/// третьем i16 (θ/π через SNORM16; θ/2 ∈ [0, π/2] после snap полусферы).
/// Погрешность ~1e-4 рад (шаг угла (π/2)/2¹⁵) плюс ошибка оси как у
/// нормалей — на порядок ниже шага анимационных ключей. 6 байт на ключ
/// против 16 у f32×4.
fn quat_oct_encode(q: Quat) -> [i16; 3] {
    // q и −q — одно вращение: snap на полусферу w ≥ 0 (acos даёт θ/2 ∈ [0, π/2]).
    let q = if q.w < 0.0 { -q } else { q };
    let sin_half = (q.x * q.x + q.y * q.y + q.z * q.z).sqrt();
    let axis = if sin_half > 1e-9 {
        [q.x / sin_half, q.y / sin_half, q.z / sin_half]
    } else {
        [0.0, 0.0, 1.0] // θ ≈ 0: ось неважна — decode вернёт единичный
    };
    let oct = oct_encode(axis);
    let half = sin_half.atan2(q.w); // θ/2
    [
        oct[0],
        oct[1],
        quant_snorm16(half / std::f32::consts::FRAC_PI_2),
    ]
}

/// Обратное [`quat_oct_encode`].
fn quat_oct_decode(p: [i16; 3]) -> Quat {
    let axis = oct_decode([p[0], p[1]]);
    let half = (p[2] as f32 / 32767.0).clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2;
    let (s, c) = half.sin_cos();
    Quat::from_xyzw(axis[0] * s, axis[1] * s, axis[2] * s, c).normalize()
}

#[derive(Debug)]
pub struct GemSkinParts {
    pub joints: Vec<[u32; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub skeleton_uid: u64,
    pub skeleton_path: String,
}

struct BinWriter {
    out: Vec<u8>,
}

impl BinWriter {
    fn new() -> Self {
        BinWriter { out: Vec::new() }
    }

    fn bytes(&mut self, data: &[u8]) {
        self.out.extend_from_slice(data);
    }

    fn u8(&mut self, v: u8) {
        self.out.push(v);
    }

    fn u16(&mut self, v: u16) {
        self.bytes(&v.to_le_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }

    fn i32(&mut self, v: i32) {
        self.bytes(&v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }

    fn f32(&mut self, v: f32) {
        self.bytes(&v.to_le_bytes());
    }

    fn f32s(&mut self, v: &[f32]) {
        self.bytes(pod_bytes(v));
    }

    fn str(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.bytes(s.as_bytes());
    }

    fn pad3(&mut self) {
        self.bytes(&[0u8; 3]);
    }
}

/// Блок после выбора алгоритма: payload сжат, если LZ4 дал выигрыш.
struct PreparedBlock {
    fourcc: u32,
    algo: u8,
    uncompressed: u64,
    bytes: Vec<u8>,
}

fn prepare_block(fourcc: u32, payload: &[u8]) -> PreparedBlock {
    let packed = compress(payload);
    if packed.len() < payload.len() {
        PreparedBlock {
            fourcc,
            algo: ALGO_LZ4,
            uncompressed: payload.len() as u64,
            bytes: packed,
        }
    } else {
        PreparedBlock {
            fourcc,
            algo: ALGO_RAW,
            uncompressed: payload.len() as u64,
            bytes: payload.to_vec(),
        }
    }
}

/// Таблица блоков сразу после header'а, payloads подряд следом.
fn write_blocks(w: &mut BinWriter, blocks: &[PreparedBlock]) {
    let base = w.out.len() as u64 + BLOCK_ENTRY_BYTES * blocks.len() as u64;
    let mut cursor = base;
    for b in blocks {
        w.u32(b.fourcc);
        w.u8(b.algo);
        w.pad3();
        w.u64(cursor);
        w.u64(b.uncompressed);
        w.u64(b.bytes.len() as u64);
        cursor += b.bytes.len() as u64;
    }
    for b in blocks {
        w.bytes(&b.bytes);
    }
}

/// Payload блока MRPH: u32 count; на каждый морф: str name, u32 sparse_len,
/// (u32 вершина, f32 дельта[3]) × sparse_len.
fn morphs_payload(morphs: &MorphTargets) -> Result<Vec<u8>, String> {
    let mut w = BinWriter::new();
    w.u32(morphs.names.len() as u32);
    for (i, name) in morphs.names.iter().enumerate() {
        w.str(name);
        write_morph_channel(
            &mut w,
            morphs.deltas.get(i).map(Vec::as_slice).unwrap_or(&[]),
        );
    }
    // Append an optional extension; existing MRPH position-only files remain readable.
    if morphs.normal_deltas.iter().any(|d| !d.is_empty())
        || morphs.tangent_deltas.iter().any(|d| !d.is_empty())
    {
        w.u32(fourcc(b"NT01"));
        for i in 0..morphs.names.len() {
            write_morph_channel(
                &mut w,
                morphs
                    .normal_deltas
                    .get(i)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
            );
            write_morph_channel(
                &mut w,
                morphs
                    .tangent_deltas
                    .get(i)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
            );
        }
    }
    Ok(w.out)
}

fn write_morph_channel(w: &mut BinWriter, deltas: &[(u32, [f32; 3])]) {
    w.u32(deltas.len() as u32);
    for &(vi, d) in deltas {
        w.u32(vi);
        w.f32(d[0]);
        w.f32(d[1]);
        w.f32(d[2]);
    }
}

/// Payload блока SURF (41a): u32 count; × (str name, u32 first, u32 count).
fn surfaces_payload(surfaces: &[crate::mesh::MeshSurface]) -> Vec<u8> {
    let mut w = BinWriter::new();
    w.u32(surfaces.len() as u32);
    for s in surfaces {
        w.str(&s.name);
        w.u32(s.first_index);
        w.u32(s.index_count);
    }
    w.out
}

/// Payload блока COLS (П3): u32 count; × (u8 kind + данные формы).
fn cols_payload(cols: &[CollisionShape]) -> Result<Vec<u8>, String> {
    let mut w = BinWriter::new();
    w.u32(cols.len() as u32);
    for shape in cols {
        match shape {
            CollisionShape::Box { center, half } => {
                w.u8(0);
                w.f32s(center);
                w.f32s(half);
            }
            CollisionShape::Sphere { center, radius } => {
                w.u8(1);
                w.f32s(center);
                w.f32(*radius);
            }
            CollisionShape::Hull(points) => {
                w.u8(2);
                w.u32(points.len() as u32);
                for p in points {
                    w.f32s(p);
                }
            }
        }
    }
    Ok(w.out)
}

/// Разбор блока COLS: формы валидны (полуразмеры/радиус/точки положительны
/// и конечны, точек у hull — разумное число).
fn parse_cols(payload: &[u8]) -> Result<Vec<CollisionShape>, String> {
    let mut r = BinReader::new(payload);
    let count = r.u32()?;
    if count > MAX_BLOCKS {
        return Err(format!("gem: коллизионных форм {count} — слишком много"));
    }
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let kind = r.u8()?;
        let f3 =
            |r: &mut BinReader| -> Result<[f32; 3], String> { Ok([r.f32()?, r.f32()?, r.f32()?]) };
        let shape = match kind {
            0 => {
                let center = f3(&mut r)?;
                let half = f3(&mut r)?;
                if half.iter().any(|h| !h.is_finite() || *h <= 0.0) {
                    return Err("gem: COLS-бокс с неположительными полуразмерами".into());
                }
                CollisionShape::Box { center, half }
            }
            1 => {
                let center = f3(&mut r)?;
                let radius = r.f32()?;
                if !radius.is_finite() || radius <= 0.0 {
                    return Err("gem: COLS-сфера с неположительным радиусом".into());
                }
                CollisionShape::Sphere { center, radius }
            }
            2 => {
                let n = r.u32()? as usize;
                // Кап аллокации от размера payload: запись ≥ 12 Б на точку.
                let mut points = Vec::with_capacity(n.min(payload.len() / 12 + 1));
                for _ in 0..n {
                    points.push(f3(&mut r)?);
                }
                CollisionShape::Hull(points)
            }
            k => return Err(format!("gem: неизвестный вид COLS-формы {k}")),
        };
        out.push(shape);
    }
    Ok(out)
}

/// Payload блока LODS (49a): u32 extra_count; × (u32 vertex_count,
/// u32 index_count, u32 surface_count, × (str name, u32 first, u32 count)).
fn lods_table_payload(entries: &[LodTableEntry]) -> Vec<u8> {
    let mut w = BinWriter::new();
    w.u32(entries.len() as u32);
    for e in entries {
        w.u32(e.vertex_count);
        w.u32(e.index_count);
        w.u32(e.surfaces.len() as u32);
        for s in &e.surfaces {
            w.str(&s.name);
            w.u32(s.first_index);
            w.u32(s.index_count);
        }
    }
    w.out
}

struct LodTableEntry {
    vertex_count: u32,
    index_count: u32,
    surfaces: Vec<crate::mesh::MeshSurface>,
}

/// Валидация LOD-уровня перед записью (49a): уровень непустой, поверхности
/// подряд и в границах буфера уровня, индексы в границах вершин уровня.
fn validate_lod_level(k: usize, src: &GemLodSource) -> Result<(), String> {
    if src.cpu.vertices.is_empty() || src.cpu.indices.is_empty() {
        return Err(format!("gem: LOD-уровень {k} пустой"));
    }
    if k + 1 > crate::mesh::MAX_MESH_LODS {
        return Err(format!(
            "gem: LOD-уровней больше капа {} (уровень {k})",
            crate::mesh::MAX_MESH_LODS
        ));
    }
    let vertex_count = u32::try_from(src.cpu.vertices.len())
        .map_err(|_| format!("gem: LOD-уровень {k}: слишком много вершин"))?;
    let index_count = u32::try_from(src.cpu.indices.len())
        .map_err(|_| format!("gem: LOD-уровень {k}: слишком много индексов"))?;
    validate_surfaces(src.surfaces, index_count)?;
    if let Some(&max_idx) = src.cpu.indices.iter().max() {
        if max_idx >= vertex_count {
            return Err(format!(
                "gem: LOD-уровень {k} — индекс {max_idx} вне {} вершин",
                vertex_count
            ));
        }
    }
    Ok(())
}

/// Проверка поверхностей перед записью: диапазоны непустые, в границах
/// индексного буфера, строго подряд без наложений (порядок примитивов).
fn validate_surfaces(
    surfaces: &[crate::mesh::MeshSurface],
    index_count: u32,
) -> Result<(), String> {
    let mut cursor = 0u32;
    for (i, s) in surfaces.iter().enumerate() {
        if s.index_count == 0 {
            return Err(format!("gem: поверхность {i} «{}» пустая", s.name));
        }
        if s.first_index != cursor {
            return Err(format!(
                "gem: поверхность {i} начинается с {}, а ожидался {} (диапазоны должны идти подряд)",
                s.first_index, cursor
            ));
        }
        cursor = cursor
            .checked_add(s.index_count)
            .ok_or_else(|| "gem: переполнение диапазонов поверхностей".to_string())?;
        if cursor > index_count {
            return Err(format!(
                "gem: поверхность {i} «{}» вылезает за индексный буфер ({}/{})",
                s.name, cursor, index_count
            ));
        }
    }
    Ok(())
}

fn append_lod_blocks(blocks: &mut Vec<PreparedBlock>, lods: &[GemLodSource]) -> Result<(), String> {
    // LODS/LODV/LODI (49a): уровни 1..n. Валидация каждого уровня — до
    // сборки payloads, ошибки записи не оставляют битых файлов.
    if !lods.is_empty() {
        let mut entries = Vec::with_capacity(lods.len());
        for (k, l) in lods.iter().enumerate() {
            validate_lod_level(k + 1, l)?;
            entries.push(LodTableEntry {
                vertex_count: l.cpu.vertices.len() as u32,
                index_count: l.cpu.indices.len() as u32,
                surfaces: l.surfaces.to_vec(),
            });
        }
        let mut lodv: Vec<[f32; 16]> = Vec::new();
        let mut lodi: Vec<u32> = Vec::new();
        for l in lods {
            lodv.extend_from_slice(&l.cpu.vertices);
            lodi.extend_from_slice(&l.cpu.indices);
        }
        blocks.push(prepare_block(BLOCK_LODS, &lods_table_payload(&entries)));
        blocks.push(prepare_block(BLOCK_LODV, pod_bytes(&lodv)));
        blocks.push(prepare_block(BLOCK_LODI, pod_bytes(&lodi)));
    }
    Ok(())
}

/// Пишет `.gem` в байты (без LOD-уровней — обёртка [`write_mesh_bytes_full`]).
pub fn write_mesh_bytes(
    name: &str,
    cpu: &CpuMesh,
    surfaces: &[crate::mesh::MeshSurface],
    skin: Option<&GemSkinSource>,
    morphs: Option<&MorphTargets>,
) -> Result<Vec<u8>, String> {
    write_mesh_bytes_full(name, cpu, surfaces, &[], skin, morphs, &[])
}

/// Пишет `.gem` в байты. `skin = None` — статичный меш; `morphs` — морф-
/// таргеты (этап 16g); `surfaces` — поверхности (41a), блок пишется для
/// двух и больше, либо когда у единственной поверхности есть имя (якорь
/// sibling-.gmat у спавна); `lods` — LOD-уровни 1..n (49a), блоки LODS/LODV/LODI
/// пишутся только для непустого списка; `cols` — коллизионные формы (П3),
/// блок COLS — только для непустого списка. Писатель всегда: квантует нормали
/// (октэдр SNORM16), выбирает минимальную ширину индексов, запекает
/// треугольный BVH — читатель понимает и эту раскладку, и legacy без
/// флагов (16a).
pub fn write_mesh_bytes_full(
    name: &str,
    cpu: &CpuMesh,
    surfaces: &[crate::mesh::MeshSurface],
    lods: &[GemLodSource],
    skin: Option<&GemSkinSource>,
    morphs: Option<&MorphTargets>,
    cols: &[CollisionShape],
) -> Result<Vec<u8>, String> {
    if name.len() > MAX_NAME {
        return Err(format!("gem: имя меша слишком длинное ({} Б)", name.len()));
    }
    let index_count = u32::try_from(cpu.indices.len())
        .map_err(|_| format!("gem: слишком много индексов ({})", cpu.indices.len()))?;
    validate_surfaces(surfaces, index_count)?;
    let surfaces: Vec<crate::mesh::MeshSurface> = if surfaces.len() == 1
        && surfaces[0].first_index == 0
        && surfaces[0].index_count == index_count
        && surfaces[0].name.is_empty()
    {
        // Одна БЕЗЫМЯННАЯ поверхность на весь буфер = отсутствие блока
        // (старые файлы). Именованная (материал источника, speedtree)
        // пишется: имя — единственный якорь sibling-.gmat при спавне
        // (editor/spawn.rs, gem_sibling_gmats).
        Vec::new()
    } else {
        surfaces.to_vec()
    };
    let vertex_count = u32::try_from(cpu.vertices.len())
        .map_err(|_| format!("gem: слишком много вершин ({})", cpu.vertices.len()))?;
    if let Some(s) = skin {
        if s.joints.len() != cpu.vertices.len() || s.weights.len() != cpu.vertices.len() {
            return Err(format!(
                "gem: скин-данные не выровнены с вершинами ({}/{}/{})",
                s.joints.len(),
                s.weights.len(),
                cpu.vertices.len()
            ));
        }
    }
    if let Some(m) = morphs {
        for (mi, deltas) in m
            .deltas
            .iter()
            .enumerate()
            .chain(m.normal_deltas.iter().enumerate())
            .chain(m.tangent_deltas.iter().enumerate())
        {
            for &(vi, _) in deltas {
                if vi as usize >= cpu.vertices.len() {
                    return Err(format!(
                        "gem: морф {} — дельта вершины {} из {}",
                        m.names.get(mi).map(String::as_str).unwrap_or("?"),
                        vi,
                        cpu.vertices.len()
                    ));
                }
            }
        }
    }
    let (center, radius, aabb_min, aabb_max) = compute_bounds(cpu);

    let mut flags = FLAG_QUANT_NRM;
    let mut blocks = Vec::new();
    // VERT: pos+uv (20 Б/вершину); нормали — отдельным блоком NRM1.
    let packed: Vec<[f32; 5]> = cpu
        .vertices
        .iter()
        .map(|v| [v[0], v[1], v[2], v[6], v[7]])
        .collect();
    blocks.push(prepare_block(BLOCK_VERT, pod_bytes(&packed)));
    let nrms: Vec<[i16; 2]> = cpu
        .vertices
        .iter()
        .map(|v| oct_encode([v[3], v[4], v[5]]))
        .collect();
    blocks.push(prepare_block(BLOCK_NRM, pod_bytes(&nrms)));
    // TANG (SG18a, v2): тангент f32×3 + w знака битангента (квантование —
    // будущая версия).
    let tangs: Vec<[f32; 4]> = cpu
        .vertices
        .iter()
        .map(|v| [v[8], v[9], v[10], v[11]])
        .collect();
    blocks.push(prepare_block(BLOCK_TANG, pod_bytes(&tangs)));
    // IDXC: минимальная ширина по максимуму индекса.
    let max_idx = cpu.indices.iter().copied().max().unwrap_or(0);
    let idx_payload: Vec<u8> = if max_idx < 256 {
        flags |= FLAG_IDX8;
        cpu.indices.iter().map(|&i| i as u8).collect()
    } else if max_idx < 65536 {
        flags |= FLAG_IDX16;
        cpu.indices
            .iter()
            .flat_map(|&i| (i as u16).to_le_bytes())
            .collect()
    } else {
        cpu.indices.iter().flat_map(|&i| i.to_le_bytes()).collect()
    };
    blocks.push(prepare_block(BLOCK_IDXC, &idx_payload));
    if let Some(s) = skin {
        flags |= FLAG_HAS_SKIN;
        blocks.push(prepare_block(BLOCK_SKNJ, pod_bytes(s.joints)));
        blocks.push(prepare_block(BLOCK_SKNW, pod_bytes(s.weights)));
    }
    // TRIS: запечённый треугольный BVH (у меша без треугольников блока нет).
    if !cpu.indices.is_empty() {
        flags |= FLAG_HAS_BVH;
        blocks.push(prepare_block(BLOCK_TRIS, &TriBvh::build(cpu).write_bytes()));
    }
    if let Some(m) = morphs {
        if !m.names.is_empty() {
            blocks.push(prepare_block(BLOCK_MRPH, &morphs_payload(m)?));
        }
    }
    // SURF (41a): поверхности — блок только для двух и больше (одна на весь
    // буфер уже схлопнута в отсутствие блока выше).
    if !surfaces.is_empty() {
        blocks.push(prepare_block(BLOCK_SURF, &surfaces_payload(&surfaces)));
    }
    append_lod_blocks(&mut blocks, lods)?;
    // COLV (П4 vertex paint): цвета вершин — блок только если хоть одна
    // вершина не белая (бесцветные файлы бит-в-бит прежние).
    let has_paint = cpu
        .vertices
        .iter()
        .any(|v| v[12..16] != crate::mesh::VERTEX_COLOR_WHITE);
    if has_paint {
        let colors: Vec<[f32; 4]> = cpu
            .vertices
            .iter()
            .map(|v| [v[12], v[13], v[14], v[15]])
            .collect();
        blocks.push(prepare_block(BLOCK_COLV, pod_bytes(&colors)));
    }
    // COLS (П3): коллизионные формы — блок только для непустого списка.
    if !cols.is_empty() {
        blocks.push(prepare_block(BLOCK_COLS, &cols_payload(cols)?));
    }

    let mut w = BinWriter::new();
    w.u32(GEM_MAGIC);
    w.u32(FORMAT_VERSION);
    w.u32(flags);
    w.str(name);
    w.u32(vertex_count);
    w.u32(index_count);
    w.f32s(&aabb_min);
    w.f32s(&aabb_max);
    w.f32s(&center);
    w.f32(radius);
    if let Some(s) = skin {
        w.u64(s.skeleton_uid);
        w.str(&s.skeleton_path);
    }
    w.u32(blocks.len() as u32);
    write_blocks(&mut w, &blocks);
    Ok(w.out)
}

/// Пишет `.gem` на диск (без LOD-уровней — обёртка [`write_mesh_full`]).
pub fn write_mesh(
    path: &Path,
    name: &str,
    cpu: &CpuMesh,
    surfaces: &[crate::mesh::MeshSurface],
    skin: Option<&GemSkinSource>,
    morphs: Option<&MorphTargets>,
) -> Result<(), String> {
    write_mesh_full(path, name, cpu, surfaces, &[], skin, morphs, &[])
}

/// Пишет `.gem` на диск с LOD-уровнями 1..n (49a) и коллизиями (П3).
pub fn write_mesh_full(
    path: &Path,
    name: &str,
    cpu: &CpuMesh,
    surfaces: &[crate::mesh::MeshSurface],
    lods: &[GemLodSource],
    skin: Option<&GemSkinSource>,
    morphs: Option<&MorphTargets>,
    cols: &[CollisionShape],
) -> Result<(), String> {
    let bytes = write_mesh_bytes_full(name, cpu, surfaces, lods, skin, morphs, cols)?;
    std::fs::write(path, bytes)
        .map_err(|e| format!("gem: не удалось записать {}: {e}", path.display()))
}

fn target_code(t: ChannelTarget) -> u8 {
    match t {
        ChannelTarget::Translation => 0,
        ChannelTarget::Rotation => 1,
        ChannelTarget::Scale => 2,
        ChannelTarget::MorphWeights => 3,
    }
}

fn interp_code(i: Interpolation) -> u8 {
    match i {
        Interpolation::Step => 0,
        Interpolation::Linear => 1,
    }
}

fn clip_payload(clip: &Clip, quant: bool) -> Vec<u8> {
    let mut w = BinWriter::new();
    w.str(&clip.name);
    w.f32(clip.duration);
    w.u32(clip.channels.len() as u32);
    for ch in &clip.channels {
        w.u16(ch.joint);
        w.u8(target_code(ch.target));
        w.u8(interp_code(ch.interp));
        w.u32(ch.times.len() as u32);
        w.f32s(&ch.times);
        match &ch.values {
            ChannelValues::Vec3(v) => {
                for x in v {
                    w.f32s(&x.to_array());
                }
            }
            ChannelValues::Quat(q) if quant => {
                for x in q {
                    for v in quat_oct_encode(*x) {
                        w.u16(v as u16); // LE через u16 — байт-то же i16
                    }
                }
            }
            ChannelValues::Quat(q) => {
                for x in q {
                    w.f32s(&x.to_array());
                }
            }
            ChannelValues::Weights(ws) => {
                // Морф-веса (51d): на ключ — u32 floats + значения.
                for x in ws {
                    w.u32(x.len() as u32);
                    w.f32s(x);
                }
            }
        }
    }
    w.out
}

pub fn write_skeleton_bytes(skel: &Skeleton, clips: &[Clip]) -> Result<Vec<u8>, String> {
    write_skeleton_bytes_full(skel, clips, &[], &[], &[], &[])
}

/// Полный вариант: + поз-модификаторы (блок MODS, этап 32a), бленд-спейсы
/// (блок BSPC, этап 32d), секции-монтажи (блок SECT, этап 51a) и теги
/// клипов (блок TAGS, 51b). Ротации клипов квантуются всегда
/// (FLAG_QUANT_CLIPS, этап 32e).
pub fn write_skeleton_bytes_full(
    skel: &Skeleton,
    clips: &[Clip],
    mods: &[crate::pose_mod::PoseModifier],
    spaces: &[crate::blend_space::BlendSpace],
    sections: &[ClipSection],
    clip_tags: &[Vec<String>],
) -> Result<Vec<u8>, String> {
    write_skeleton_bytes_impl(skel, clips, mods, spaces, sections, clip_tags, true)
}

/// Без квантования ротаций (f32×4, flags=0) — метрика 32e и отладка:
/// файлы эквивалентны старому формату до этапа 31 включительно.
pub fn write_skeleton_bytes_raw(skel: &Skeleton, clips: &[Clip]) -> Result<Vec<u8>, String> {
    write_skeleton_bytes_impl(skel, clips, &[], &[], &[], &[], false)
}

fn write_skeleton_bytes_impl(
    skel: &Skeleton,
    clips: &[Clip],
    mods: &[crate::pose_mod::PoseModifier],
    spaces: &[crate::blend_space::BlendSpace],
    sections: &[ClipSection],
    clip_tags: &[Vec<String>],
    quant: bool,
) -> Result<Vec<u8>, String> {
    let n = skel.num_joints();
    if n > MAX_JOINTS {
        return Err(format!(
            "gem: скелет «{}» — {} джойнтов, кап {MAX_JOINTS}",
            skel.name, n
        ));
    }
    if skel.names.len() != n || skel.rest_local.len() != n || skel.inverse_binds.len() != n {
        return Err(format!(
            "gem: массивы скелета «{}» разной длины ({}/{}/{}/{})",
            skel.name,
            n,
            skel.names.len(),
            skel.rest_local.len(),
            skel.inverse_binds.len()
        ));
    }
    for clip in clips {
        if clip.name.len() > MAX_NAME {
            return Err("gem: имя клипа слишком длинное".into());
        }
        for ch in &clip.channels {
            if ch.joint as usize >= n {
                return Err(format!(
                    "gem: канал клипа «{}» ссылается на джойнт {} из {}",
                    clip.name, ch.joint, n
                ));
            }
        }
    }

    let mut ibnd = Vec::with_capacity(n * 64);
    for m in &skel.inverse_binds {
        ibnd.extend_from_slice(pod_bytes(&m.to_cols_array()));
    }
    let mut blocks = vec![prepare_block(BLOCK_IBND, &ibnd)];
    for clip in clips {
        let payload = clip_payload(clip, quant);
        blocks.push(prepare_block(BLOCK_CLIP, &payload));
    }
    // События всех клипов одним опциональным блоком (этап 31b).
    if clips.iter().any(|c| !c.events.is_empty()) {
        blocks.push(prepare_block(BLOCK_EVENT, &events_payload(clips)));
    }
    // Поз-модификаторы одним опциональным блоком (этап 32a).
    if !mods.is_empty() {
        blocks.push(prepare_block(BLOCK_MODS, &mods_payload(mods)));
    }
    // Root motion одним опциональным блоком (этап 32c): индексы клипов
    // со флагом.
    let root_clips: Vec<u32> = clips
        .iter()
        .enumerate()
        .filter(|(_, c)| c.root_motion)
        .map(|(i, _)| i as u32)
        .collect();
    if !root_clips.is_empty() {
        blocks.push(prepare_block(BLOCK_ROOT, &root_motion_payload(&root_clips)));
    }
    // Бленд-спейсы одним опциональным блоком (этап 32d).
    if !spaces.is_empty() {
        blocks.push(prepare_block(BLOCK_BSPC, &bspaces_payload(spaces)));
    }
    // Секции-монтажи одним опциональным блоком (этап 51a).
    if !sections.is_empty() {
        blocks.push(prepare_block(BLOCK_SECT, &sections_payload(sections)));
    }
    // Теги клипов одним опциональным блоком (этап 51b): группа на клип,
    // непустую по тегам.
    if clip_tags.iter().any(|t| !t.is_empty()) {
        blocks.push(prepare_block(BLOCK_TAGS, &tags_payload(clip_tags)));
    }
    // Sync-группы одним опциональным блоком (этап 51f): члены — клипы и
    // бленд-спейсы по индексам.
    let has_sync_groups = clips.iter().any(|c| c.sync_group.is_some())
        || spaces.iter().any(|s| s.sync_group.is_some());
    if has_sync_groups {
        blocks.push(prepare_block(
            BLOCK_SYNC,
            &sync_groups_payload(clips, spaces),
        ));
    }
    // Кривые параметров одним опциональным блоком (этап 51g): списки
    // треков значений по клипам.
    if clips.iter().any(|c| !c.curves.is_empty()) {
        blocks.push(prepare_block(BLOCK_CURV, &curves_payload(clips)));
    }

    let mut w = BinWriter::new();
    w.u32(GESK_MAGIC);
    w.u32(FORMAT_VERSION);
    w.u32(if quant { FLAG_QUANT_CLIPS } else { 0 });
    w.str(&skel.name);
    w.u32(n as u32);
    w.u32(clips.len() as u32);
    for i in 0..n {
        w.str(&skel.names[i]);
        w.i32(skel.parents[i]);
        let rest = &skel.rest_local[i];
        w.f32s(&rest.t.to_array());
        w.f32s(&rest.r.to_array());
        w.f32s(&rest.s.to_array());
    }
    w.u32(blocks.len() as u32);
    write_blocks(&mut w, &blocks);
    Ok(w.out)
}

/// Пишет `.gesk` на диск.
pub fn write_skeleton(path: &Path, skel: &Skeleton, clips: &[Clip]) -> Result<(), String> {
    write_skeleton_full(path, skel, clips, &[], &[], &[], &[])
}

/// Полный вариант на диск: + поз-модификаторы (этап 32a), бленд-спейсы
/// (этап 32d), секции-монтажи (этап 51a) и теги клипов (51b).
pub fn write_skeleton_full(
    path: &Path,
    skel: &Skeleton,
    clips: &[Clip],
    mods: &[crate::pose_mod::PoseModifier],
    spaces: &[crate::blend_space::BlendSpace],
    sections: &[ClipSection],
    clip_tags: &[Vec<String>],
) -> Result<(), String> {
    let bytes = write_skeleton_bytes_full(skel, clips, mods, spaces, sections, clip_tags)?;
    std::fs::write(path, bytes)
        .map_err(|e| format!("gem: не удалось записать {}: {e}", path.display()))
}

// ---------------------------------------------------------------------------
// .gean — отдельный ассет анимационных клипов (AN1)
// ---------------------------------------------------------------------------

/// Прочитанный `.gean` (AN1): набор клипов, привязанный к скелету по имени.
/// Merge в [`SkinAsset`]-клипник делает конвертер (`merge_anim_clip_sets`):
/// совпадающие имена заменяют inline-клипы, новые дописываются.
#[derive(Debug)]
pub struct AnimClipSet {
    /// Имя набора из header'а (для логов/браузера).
    pub name: String,
    /// Имя скелета-цели; сравнение — без регистра и концевых пробелов,
    /// оба пустые тоже совпадают.
    pub skeleton_name: String,
    /// Число джойнтов на момент экспорта (диагностика; каналы валидируются
    /// против реального скелета при merge).
    pub joint_count: u32,
    /// Клипы книги (совместились с CLIP-кодированием .gesk).
    pub clips: Vec<Clip>,
    /// Секции-монтажи (51a), клип/next — индексы книги.
    pub sections: Vec<ClipSection>,
    /// Теги (51b), выровнены по `clips`.
    pub clip_tags: Vec<Vec<String>>,
}

/// Пишет `.gean` в байты: клипы + события + root motion + секции + теги +
/// sync-группы (клип-члены) + кривые. Ротации квантуются всегда
/// (FLAG_QUANT_CLIPS). joint_count — число джойнтов целевого скелета:
/// каналы и секции валидируются против книги.
pub fn write_anim_clip_bytes(
    name: &str,
    skeleton_name: &str,
    joint_count: u32,
    clips: &[Clip],
    sections: &[ClipSection],
    clip_tags: &[Vec<String>],
) -> Result<Vec<u8>, String> {
    if name.len() > MAX_NAME {
        return Err("gean: имя набора слишком длинное".into());
    }
    if skeleton_name.len() > MAX_NAME {
        return Err("gean: имя скелета слишком длинное".into());
    }
    if clips.is_empty() {
        return Err("gean: клипов нет — ассет не пишется".into());
    }
    for clip in clips {
        if clip.name.len() > MAX_NAME {
            return Err("gean: имя клипа слишком длинное".into());
        }
        for ch in &clip.channels {
            if ch.joint as usize >= joint_count as usize {
                return Err(format!(
                    "gean: канал клипа «{}» ссылается на джойнт {} из {joint_count}",
                    clip.name, ch.joint
                ));
            }
        }
    }
    for s in sections {
        if s.clip >= clips.len() {
            return Err(format!(
                "gean: секция «{}» — клип {} из {}",
                s.name,
                s.clip,
                clips.len()
            ));
        }
        if s.next.is_some_and(|n| n >= sections.len()) {
            return Err(format!("gean: секция «{}» — некорректный next", s.name));
        }
    }
    if clip_tags.len() > clips.len() {
        return Err(format!(
            "gean: тегов {} на клипов {} — списки не выровнены",
            clip_tags.len(),
            clips.len()
        ));
    }

    let mut blocks = Vec::new();
    for clip in clips {
        blocks.push(prepare_block(BLOCK_CLIP, &clip_payload(clip, true)));
    }
    if clips.iter().any(|c| !c.events.is_empty()) {
        blocks.push(prepare_block(BLOCK_EVENT, &events_payload(clips)));
    }
    let root_clips: Vec<u32> = clips
        .iter()
        .enumerate()
        .filter(|(_, c)| c.root_motion)
        .map(|(i, _)| i as u32)
        .collect();
    if !root_clips.is_empty() {
        blocks.push(prepare_block(BLOCK_ROOT, &root_motion_payload(&root_clips)));
    }
    if !sections.is_empty() {
        blocks.push(prepare_block(BLOCK_SECT, &sections_payload(sections)));
    }
    if clip_tags.iter().any(|t| !t.is_empty()) {
        blocks.push(prepare_block(BLOCK_TAGS, &tags_payload(clip_tags)));
    }
    if clips.iter().any(|c| c.sync_group.is_some()) {
        blocks.push(prepare_block(BLOCK_SYNC, &sync_groups_payload(clips, &[])));
    }
    if clips.iter().any(|c| !c.curves.is_empty()) {
        blocks.push(prepare_block(BLOCK_CURV, &curves_payload(clips)));
    }

    let mut w = BinWriter::new();
    w.u32(GEAN_MAGIC);
    w.u32(FORMAT_VERSION);
    w.u32(FLAG_QUANT_CLIPS);
    w.str(name);
    w.str(skeleton_name);
    w.u32(joint_count);
    w.u32(clips.len() as u32);
    w.u32(blocks.len() as u32);
    write_blocks(&mut w, &blocks);
    Ok(w.out)
}

/// Пишет `.gean` на диск.
pub fn write_anim_clip(
    path: &Path,
    name: &str,
    skeleton_name: &str,
    joint_count: u32,
    clips: &[Clip],
    sections: &[ClipSection],
    clip_tags: &[Vec<String>],
) -> Result<(), String> {
    let bytes =
        write_anim_clip_bytes(name, skeleton_name, joint_count, clips, sections, clip_tags)?;
    std::fs::write(path, bytes)
        .map_err(|e| format!("gean: не удалось записать {}: {e}", path.display()))
}

// ---------------------------------------------------------------------------
// Чтение
// ---------------------------------------------------------------------------

struct BinReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        BinReader { data, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| format!("gem: переполнение адреса (pos {}, нужно {n} Б)", self.pos))?;
        if end > self.data.len() {
            return Err(format!(
                "gem: файл оборван (нужно {n} Б с offset {}, всего {})",
                self.pos,
                self.data.len()
            ));
        }
        let s = &self.data[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn f32(&mut self) -> Result<f32, String> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn str(&mut self) -> Result<String, String> {
        let len = self.u32()? as usize;
        if len > MAX_NAME {
            return Err(format!("gem: строка слишком длинная ({len} Б)"));
        }
        String::from_utf8(self.take(len)?.to_vec()).map_err(|_| "gem: строка не UTF-8".to_string())
    }

    fn f32_vec(&mut self, n: usize) -> Result<Vec<f32>, String> {
        let bytes = self.take(n.checked_mul(4).ok_or("gem: слишком много значений")?)?;
        Ok(bytes
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
            .collect())
    }
}

struct BlockEntry {
    fourcc: u32,
    algo: u8,
    offset: u64,
    uncompressed: u64,
    compressed: u64,
}

fn read_block_table(r: &mut BinReader, count: u32) -> Result<Vec<BlockEntry>, String> {
    if count > MAX_BLOCKS {
        return Err(format!("gem: слишком много блоков ({count})"));
    }
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let fourcc = r.u32()?;
        let algo = r.u8()?;
        r.take(3)?;
        let offset = r.u64()?;
        let uncompressed = r.u64()?;
        let compressed = r.u64()?;
        if algo != ALGO_RAW && algo != ALGO_LZ4 {
            return Err(format!(
                "gem: блок {} — неизвестный алгоритм {algo}",
                fourcc_name(fourcc)
            ));
        }
        out.push(BlockEntry {
            fourcc,
            algo,
            offset,
            uncompressed,
            compressed,
        });
    }
    Ok(out)
}

fn stored_block<'a>(data: &'a [u8], e: &BlockEntry) -> Result<&'a [u8], String> {
    let end = e
        .offset
        .checked_add(e.compressed)
        .ok_or_else(|| format!("gem: переполнение адресов блока {}", fourcc_name(e.fourcc)))?;
    if end > data.len() as u64 {
        return Err(format!(
            "gem: блок {} выходит за пределы файла",
            fourcc_name(e.fourcc)
        ));
    }
    if e.uncompressed > MAX_BLOCK_BYTES {
        return Err(format!(
            "gem: блок {} слишком велик ({} Б)",
            fourcc_name(e.fourcc),
            e.uncompressed
        ));
    }
    Ok(&data[e.offset as usize..end as usize])
}

/// Распаковывает payload блока с валидацией адресов и размеров.
fn block_bytes(data: &[u8], e: &BlockEntry) -> Result<Vec<u8>, String> {
    let raw = stored_block(data, e)?;
    match e.algo {
        ALGO_RAW => {
            if raw.len() as u64 != e.uncompressed {
                return Err(format!(
                    "gem: блок {} — размер {} Б, в таблице {}",
                    fourcc_name(e.fourcc),
                    raw.len(),
                    e.uncompressed
                ));
            }
            Ok(raw.to_vec())
        }
        _ => decompress(raw, e.uncompressed as usize)
            .map_err(|err| format!("gem: LZ4-ошибка в блоке {}: {err}", fourcc_name(e.fourcc))),
    }
}

/// Ровно один блок с таким fourcc, иначе ошибка.
fn unique_block<'t>(table: &'t [BlockEntry], fourcc: u32) -> Result<&'t BlockEntry, String> {
    let mut it = table.iter().filter(|e| e.fourcc == fourcc);
    let first = it
        .next()
        .ok_or_else(|| format!("gem: нет обязательного блока {}", fourcc_name(fourcc)))?;
    if it.next().is_some() {
        return Err(format!("gem: блок {} продублирован", fourcc_name(fourcc)));
    }
    Ok(first)
}

fn expect_len(fourcc: u32, got: usize, expected: u64) -> Result<(), String> {
    if got as u64 != expected {
        return Err(format!(
            "gem: блок {} — {} Б, ожидалось {expected}",
            fourcc_name(fourcc),
            got
        ));
    }
    Ok(())
}

fn read_magic_and_version(
    r: &mut BinReader,
    expected: u32,
    what: &str,
    supported: &[u32],
) -> Result<u32, String> {
    let magic = r.u32()?;
    if magic != expected {
        return Err(format!("{what}: плохая магия {:?}", fourcc_name(magic)));
    }
    let version = r.u32()?;
    if !supported.contains(&version) {
        return Err(format!("{what}: неподдерживаемая версия {version}"));
    }
    Ok(version)
}

struct MeshHeader {
    gem_version: u32,
    flags: u32,
    name: String,
    vertex_count: usize,
    index_count: usize,
    skeleton: Option<(u64, String)>,
}

fn read_mesh_header(r: &mut BinReader) -> Result<MeshHeader, String> {
    let gem_version =
        read_magic_and_version(r, GEM_MAGIC, "gem", &[FORMAT_VERSION_V1, FORMAT_VERSION])?;
    let flags = r.u32()?;
    if flags & !FLAG_KNOWN != 0 {
        return Err(format!("gem: неизвестные флаги {flags:#x}"));
    }
    if flags & FLAG_IDX8 != 0 && flags & FLAG_IDX16 != 0 {
        return Err("gem: флаги IDX8 и IDX16 взаимоисключающие".to_string());
    }
    let has_skin = flags & FLAG_HAS_SKIN != 0;
    let name = r.str()?;
    let vertex_count = r.u32()? as usize;
    let index_count = r.u32()? as usize;
    let _aabb_min = r.f32_vec(3)?;
    let _aabb_max = r.f32_vec(3)?;
    let _sphere_center = r.f32_vec(3)?;
    let _sphere_radius = r.f32()?;
    let skeleton = if has_skin {
        let uid = r.u64()?;
        let path = r.str()?;
        Some((uid, path))
    } else {
        None
    };

    Ok(MeshHeader {
        gem_version,
        flags,
        name,
        vertex_count,
        index_count,
        skeleton,
    })
}

/// Заменяет дополнительные уровни уже прочитанного GEM. Сохраняет байты
/// остальных блоков, включая неквантованные нормали и авторские тангенты LOD0.
pub fn replace_mesh_lods(data: &[u8], lods: &[GemLodSource]) -> Result<Vec<u8>, String> {
    let mut r = BinReader::new(data);
    read_mesh_header(&mut r)?;
    let mut w = BinWriter::new();
    w.bytes(&data[..r.pos]);
    let count = r.u32()?;
    let table = read_block_table(&mut r, count)?;
    let mut blocks = Vec::new();
    for entry in table {
        if matches!(entry.fourcc, BLOCK_LODS | BLOCK_LODV | BLOCK_LODI) {
            continue;
        }
        blocks.push(PreparedBlock {
            fourcc: entry.fourcc,
            algo: entry.algo,
            uncompressed: entry.uncompressed,
            bytes: stored_block(data, &entry)?.to_vec(),
        });
    }
    append_lod_blocks(&mut blocks, lods)?;
    if blocks.len() > MAX_BLOCKS as usize {
        return Err("gem: превышен лимит блоков".into());
    }
    w.u32(blocks.len() as u32);
    write_blocks(&mut w, &blocks);
    Ok(w.out)
}

/// Читает `.gem` из байтов: и текущую раскладку (квантованные нормали,
/// переменная ширина индексов, TRIS/MRPH), и legacy этапа 16a.
pub fn read_mesh_bytes(data: &[u8]) -> Result<GemMesh, String> {
    let mut r = BinReader::new(data);
    let MeshHeader {
        gem_version,
        flags,
        name,
        vertex_count,
        index_count,
        skeleton,
    } = read_mesh_header(&mut r)?;
    let quant_nrm = flags & FLAG_QUANT_NRM != 0;
    let has_bvh = flags & FLAG_HAS_BVH != 0;
    let block_count = r.u32()?;
    let table = read_block_table(&mut r, block_count)?;

    // --- Геометрия: VERT (32 Б legacy / 20 Б с квантованными нормалями).
    let vert_entry = unique_block(&table, BLOCK_VERT)?;
    let vert_bytes = block_bytes(data, vert_entry)?;
    let expect_vert = vertex_count as u64 * if quant_nrm { 20 } else { 32 };
    expect_len(BLOCK_VERT, vert_bytes.len(), expect_vert)?;
    let read_f32 = |b: &[u8]| f32::from_le_bytes(b.try_into().unwrap());
    let mut vertices: Vec<[f32; 16]> = Vec::with_capacity(vertex_count);
    if quant_nrm {
        let nrm = block_bytes(data, unique_block(&table, BLOCK_NRM)?)?;
        expect_len(BLOCK_NRM, nrm.len(), vertex_count as u64 * 4)?;
        for (chunk, nq) in vert_bytes.chunks_exact(20).zip(nrm.chunks_exact(4)) {
            let n = oct_decode([
                i16::from_le_bytes(nq[0..2].try_into().unwrap()),
                i16::from_le_bytes(nq[2..4].try_into().unwrap()),
            ]);
            vertices.push([
                read_f32(&chunk[0..4]),
                read_f32(&chunk[4..8]),
                read_f32(&chunk[8..12]),
                n[0],
                n[1],
                n[2],
                read_f32(&chunk[12..16]),
                read_f32(&chunk[16..20]),
                0.0,
                0.0,
                0.0,
                1.0, // w тангент-знака по умолчанию (нет зеркала)
                crate::mesh::VERTEX_COLOR_WHITE[0],
                crate::mesh::VERTEX_COLOR_WHITE[1],
                crate::mesh::VERTEX_COLOR_WHITE[2],
                crate::mesh::VERTEX_COLOR_WHITE[3],
            ]);
        }
    } else {
        // Legacy-раскладка: NRM1 без флага — битый файл.
        if table.iter().any(|e| e.fourcc == BLOCK_NRM) {
            return Err("gem: блок NRM1 без флага QUANT_NRM".to_string());
        }
        for chunk in vert_bytes.chunks_exact(32) {
            vertices.push([
                read_f32(&chunk[0..4]),
                read_f32(&chunk[4..8]),
                read_f32(&chunk[8..12]),
                read_f32(&chunk[12..16]),
                read_f32(&chunk[16..20]),
                read_f32(&chunk[20..24]),
                read_f32(&chunk[24..28]),
                read_f32(&chunk[28..32]),
                0.0,
                0.0,
                0.0,
                1.0, // w тангент-знака по умолчанию (нет зеркала)
                crate::mesh::VERTEX_COLOR_WHITE[0],
                crate::mesh::VERTEX_COLOR_WHITE[1],
                crate::mesh::VERTEX_COLOR_WHITE[2],
                crate::mesh::VERTEX_COLOR_WHITE[3],
            ]);
        }
    }
    // --- Тангенты (SG18a): блок TANG читается сразу; при его отсутствии
    // (файлы до SG18a) тангенты досчитываются после сборки индексов.
    // Страйк зависит от версии файла: v2 — [f32;4] (со знаком битангента),
    // v1 — [f32;3] (знак +1, оставлен дефолт из VERT).
    let tang_block = match table.iter().filter(|e| e.fourcc == BLOCK_TANG).count() {
        0 => None,
        1 => Some(block_bytes(data, unique_block(&table, BLOCK_TANG)?)?),
        n => return Err(format!("gem: блоков TANG {n} — допустим один")),
    };
    if let Some(tang) = &tang_block {
        let stride = if gem_version == FORMAT_VERSION_V1 {
            12
        } else {
            16
        };
        expect_len(BLOCK_TANG, tang.len(), vertex_count as u64 * stride as u64)?;
        for (v, c) in vertices.iter_mut().zip(tang.chunks_exact(stride)) {
            v[8] = read_f32(&c[0..4]);
            v[9] = read_f32(&c[4..8]);
            v[10] = read_f32(&c[8..12]);
            if stride == 16 {
                v[11] = read_f32(&c[12..16]);
            }
        }
    }

    // --- Цвета вершин (П4 vertex paint): опциональный блок, ровно один;
    // без него — белый (старые файлы, бесцветные меши).
    match table.iter().filter(|e| e.fourcc == BLOCK_COLV).count() {
        0 => {}
        1 => {
            let colv = block_bytes(data, unique_block(&table, BLOCK_COLV)?)?;
            expect_len(BLOCK_COLV, colv.len(), vertex_count as u64 * 16)?;
            for (v, c) in vertices.iter_mut().zip(colv.chunks_exact(16)) {
                v[12] = read_f32(&c[0..4]);
                v[13] = read_f32(&c[4..8]);
                v[14] = read_f32(&c[8..12]);
                v[15] = read_f32(&c[12..16]);
            }
        }
        n => return Err(format!("gem: блоков COLV {n} — допустим один")),
    }

    // --- Индексы: ширина по флагам (u8/u16/u32), в рантайме — u32.
    let idx_width: usize = if flags & FLAG_IDX8 != 0 {
        1
    } else if flags & FLAG_IDX16 != 0 {
        2
    } else {
        4
    };
    let idx = block_bytes(data, unique_block(&table, BLOCK_IDXC)?)?;
    expect_len(BLOCK_IDXC, idx.len(), index_count as u64 * idx_width as u64)?;
    let indices: Vec<u32> = match idx_width {
        1 => idx.iter().map(|&b| b as u32).collect(),
        2 => idx
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes(c.try_into().unwrap()) as u32)
            .collect(),
        _ => idx
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect(),
    };
    // Файл без TANG (этапы до SG18a): тангенты считаются на месте по
    // собранной геометрии — на загрузке одноразово, бюджет копеечный.
    if tang_block.is_none() {
        crate::mesh::compute_tangents(&mut vertices, &indices);
    }

    // --- Скин.
    let skin = if let Some((uid, path)) = skeleton {
        let sknj = block_bytes(data, unique_block(&table, BLOCK_SKNJ)?)?;
        expect_len(BLOCK_SKNJ, sknj.len(), vertex_count as u64 * 16)?;
        let joints: Vec<[u32; 4]> = sknj
            .chunks_exact(16)
            .map(|c| {
                let mut j = [0u32; 4];
                for (i, b) in c.chunks_exact(4).enumerate() {
                    j[i] = u32::from_le_bytes(b.try_into().unwrap());
                }
                j
            })
            .collect();
        let sknw = block_bytes(data, unique_block(&table, BLOCK_SKNW)?)?;
        expect_len(BLOCK_SKNW, sknw.len(), vertex_count as u64 * 16)?;
        let weights: Vec<[f32; 4]> = sknw
            .chunks_exact(16)
            .map(|c| {
                let mut w = [0f32; 4];
                for (i, b) in c.chunks_exact(4).enumerate() {
                    w[i] = f32::from_le_bytes(b.try_into().unwrap());
                }
                w
            })
            .collect();
        Some(GemSkinParts {
            joints,
            weights,
            skeleton_uid: uid,
            skeleton_path: path,
        })
    } else {
        None
    };

    // --- Запечённый BVH (этап 16f): флаг ↔ блок обязаны совпадать.
    let tris_present = table.iter().any(|e| e.fourcc == BLOCK_TRIS);
    let bvh = if has_bvh {
        let payload = block_bytes(data, unique_block(&table, BLOCK_TRIS)?)?;
        Some(TriBvh::read_bytes(&payload)?)
    } else {
        if tris_present {
            return Err("gem: блок TRIS без флага HAS_BVH".to_string());
        }
        None
    };

    // --- Морф-таргеты (этап 16g): опциональный блок, ровно один.
    let morphs = match table.iter().filter(|e| e.fourcc == BLOCK_MRPH).count() {
        0 => None,
        1 => {
            let payload = block_bytes(data, unique_block(&table, BLOCK_MRPH)?)?;
            Some(parse_morphs(&payload)?)
        }
        n => return Err(format!("gem: блоков MRPH {n} — допустим один")),
    };

    // --- Поверхности (этап 41a): опциональный блок, ровно один; без него —
    // одна поверхность на весь буфер (старые файлы, процедурные примитивы).
    let surfaces = match table.iter().filter(|e| e.fourcc == BLOCK_SURF).count() {
        0 => Vec::new(),
        1 => {
            let payload = block_bytes(data, unique_block(&table, BLOCK_SURF)?)?;
            parse_surfaces(&payload, index_count as u32)?
        }
        n => return Err(format!("gem: блоков SURF {n} — допустим один")),
    };

    // --- LOD-уровни (49a): опциональный блок LODS + обязательные при нём
    // LODV/LODI; без LODS — меш одноуровневый (старые файлы).
    let lods = match table.iter().filter(|e| e.fourcc == BLOCK_LODS).count() {
        0 => Vec::new(),
        1 => {
            let table_payload = block_bytes(data, unique_block(&table, BLOCK_LODS)?)?;
            let entries = parse_lods_table(&table_payload)?;
            let lodv = block_bytes(data, unique_block(&table, BLOCK_LODV)?)?;
            let lodi = block_bytes(data, unique_block(&table, BLOCK_LODI)?)?;
            build_lod_parts(&entries, &lodv, &lodi)?
        }
        n => return Err(format!("gem: блоков LODS {n} — допустим один")),
    };

    // --- Коллизии (П3): опциональный блок, ровно один; без него — меш без
    // запечённых коллизий (старые файлы, файлы без UCX_-прокси).
    let cols = match table.iter().filter(|e| e.fourcc == BLOCK_COLS).count() {
        0 => Vec::new(),
        1 => {
            let payload = block_bytes(data, unique_block(&table, BLOCK_COLS)?)?;
            parse_cols(&payload)?
        }
        n => return Err(format!("gem: блоков COLS {n} — допустим один")),
    };

    Ok(GemMesh {
        name,
        cpu: CpuMesh { vertices, indices },
        skin,
        morphs,
        bvh,
        surfaces,
        lods,
        cols,
    })
}

/// Разбор блока LODS (49a): уровни непустые (кап MAX_MESH_LODS), поверхности
/// каждого уровня непустые, подряд и в границах индексного буфера уровня.
fn parse_lods_table(payload: &[u8]) -> Result<Vec<LodTableEntry>, String> {
    let mut r = BinReader::new(payload);
    let count = r.u32()?;
    if count == 0 {
        return Err("gem: блок LODS без уровней".to_string());
    }
    if count as usize + 1 > crate::mesh::MAX_MESH_LODS {
        return Err(format!(
            "gem: LOD-уровней {} — больше капа {}",
            count + 1,
            crate::mesh::MAX_MESH_LODS
        ));
    }
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let vertex_count = r.u32()?;
        let index_count = r.u32()?;
        if vertex_count == 0 || index_count == 0 {
            return Err("gem: LOD-уровень пустой".to_string());
        }
        let surface_count = r.u32()?;
        if surface_count > MAX_BLOCKS {
            return Err(format!(
                "gem: поверхностей LOD-уровня {surface_count} — слишком много"
            ));
        }
        let mut surfaces = Vec::with_capacity(surface_count as usize);
        let mut cursor = 0u32;
        for i in 0..surface_count {
            let name = r.str()?;
            let first = r.u32()?;
            let len = r.u32()?;
            if len == 0 {
                return Err(format!("gem: поверхность {i} LOD-уровня «{name}» пустая"));
            }
            if first != cursor {
                return Err(format!(
                    "gem: поверхность {i} LOD-уровня начинается с {first}, а ожидался {cursor} (диапазоны должны идти подряд)"
                ));
            }
            cursor = cursor.checked_add(len).ok_or_else(|| {
                "gem: переполнение диапазонов поверхностей LOD-уровня".to_string()
            })?;
            if cursor > index_count {
                return Err(format!(
                    "gem: поверхность {i} LOD-уровня «{name}» вылезает за индексный буфер уровня ({cursor}/{index_count})"
                ));
            }
            surfaces.push(crate::mesh::MeshSurface {
                name,
                first_index: first,
                index_count: len,
            });
        }
        out.push(LodTableEntry {
            vertex_count,
            index_count,
            surfaces,
        });
    }
    Ok(out)
}

/// Разрезает payload'ы LODV/LODI на уровни по таблице (49a): смещения
/// накапливаются, размеры блоков сверяются с суммой таблицы, индексы
/// уровня — в границах вершин своего уровня.
fn build_lod_parts(
    entries: &[LodTableEntry],
    lodv: &[u8],
    lodi: &[u8],
) -> Result<Vec<GemLodParts>, String> {
    // Страйк раскладки рантайма: [f32;16] (v2, 64 Б), [f32;15] (v1, 60 Б,
    // w знака +1) или legacy [f32;11] (44 Б, этапы 49a–49g) — размеры
    // взаимно однозначны, недостающее добирается дефолтами.
    const V2_STRIDE: usize = std::mem::size_of::<[f32; 16]>();
    const V1_STRIDE: usize = std::mem::size_of::<[f32; 15]>();
    const LEGACY_STRIDE: usize = std::mem::size_of::<[f32; 11]>();
    let total_vertices: u64 = entries.iter().map(|e| e.vertex_count as u64).sum();
    let total_indices: u64 = entries.iter().map(|e| e.index_count as u64).sum();
    let stride = if lodv.len() as u64 == total_vertices * V2_STRIDE as u64 {
        V2_STRIDE
    } else if lodv.len() as u64 == total_vertices * V1_STRIDE as u64 {
        V1_STRIDE
    } else if lodv.len() as u64 == total_vertices * LEGACY_STRIDE as u64 {
        LEGACY_STRIDE
    } else {
        return Err(format!(
            "gem: блок LODV — {} Б, ожидалось {} (раскладка 64), {} (v1, 60) или {} (legacy 44)",
            lodv.len(),
            total_vertices * V2_STRIDE as u64,
            total_vertices * V1_STRIDE as u64,
            total_vertices * LEGACY_STRIDE as u64
        ));
    };
    expect_len(BLOCK_LODI, lodi.len(), total_indices * 4)?;
    let read_f32 = |b: &[u8]| f32::from_le_bytes(b.try_into().unwrap());
    let mut out = Vec::with_capacity(entries.len());
    let (mut v_cursor, mut i_cursor) = (0usize, 0usize);
    for (k, e) in entries.iter().enumerate() {
        let v_end = v_cursor + e.vertex_count as usize;
        let i_end = i_cursor + e.index_count as usize;
        let mut vertices = Vec::with_capacity(e.vertex_count as usize);
        for chunk in lodv[v_cursor * stride..v_end * stride].chunks_exact(stride) {
            let mut v = [0.0f32; 16];
            for (o, slot) in v.iter_mut().enumerate().take(stride / 4) {
                *slot = read_f32(&chunk[o * 4..o * 4 + 4]);
            }
            if stride != V2_STRIDE {
                // v1/legacy не несут w знака и/или цвета — дефолты.
                v[11] = 1.0;
                v[12..16].copy_from_slice(&crate::mesh::VERTEX_COLOR_WHITE);
            }
            vertices.push(v);
        }
        let indices: Vec<u32> = lodi[i_cursor * 4..i_end * 4]
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        if let Some(&max_idx) = indices.iter().max() {
            if max_idx >= e.vertex_count {
                return Err(format!(
                    "gem: LOD-уровень {k} — индекс {max_idx} вне {} вершин",
                    e.vertex_count
                ));
            }
        }
        out.push(GemLodParts {
            vertices,
            indices,
            surfaces: e.surfaces.clone(),
        });
        v_cursor = v_end;
        i_cursor = i_end;
    }
    Ok(out)
}

/// Разбор блока SURF: диапазоны непустые, в границах буфера, строго подряд.
fn parse_surfaces(
    payload: &[u8],
    index_count: u32,
) -> Result<Vec<crate::mesh::MeshSurface>, String> {
    let mut r = BinReader::new(payload);
    let count = r.u32()?;
    if count == 0 {
        return Err("gem: блок SURF без поверхностей".to_string());
    }
    if count > MAX_BLOCKS {
        return Err(format!("gem: поверхностей {count} — слишком много"));
    }
    let mut out = Vec::with_capacity(count as usize);
    let mut cursor = 0u32;
    for i in 0..count {
        let name = r.str()?;
        let first = r.u32()?;
        let len = r.u32()?;
        if len == 0 {
            return Err(format!("gem: поверхность {i} «{name}» пустая"));
        }
        if first != cursor {
            return Err(format!(
                "gem: поверхность {i} начинается с {first}, а ожидался {cursor} (диапазоны должны идти подряд)"
            ));
        }
        cursor = cursor
            .checked_add(len)
            .ok_or_else(|| "gem: переполнение диапазонов поверхностей".to_string())?;
        if cursor > index_count {
            return Err(format!(
                "gem: поверхность {i} «{name}» вылезает за индексный буфер ({cursor}/{index_count})"
            ));
        }
        out.push(crate::mesh::MeshSurface {
            name,
            first_index: first,
            index_count: len,
        });
    }
    Ok(out)
}

/// Разбор блока MRPH: разреженные дельты позиций.
fn parse_morphs(payload: &[u8]) -> Result<MorphTargets, String> {
    let mut r = BinReader::new(payload);
    let count = r.u32()?;
    if count > 4096 {
        return Err(format!("gem: морфов {count} — слишком много"));
    }
    let mut names = Vec::with_capacity(count as usize);
    let mut deltas = Vec::with_capacity(count as usize);
    for _ in 0..count {
        names.push(r.str()?);
        let n = r.u32()? as usize;
        // Кап аллокации от размера payload: запись ≥ 8 Б на дельту.
        let mut d = Vec::with_capacity(n.min(payload.len() / 8 + 1));
        for _ in 0..n {
            let vi = r.u32()?;
            let dv = [r.f32()?, r.f32()?, r.f32()?];
            d.push((vi, dv));
        }
        deltas.push(d);
    }
    let mut normal_deltas = Vec::new();
    let mut tangent_deltas = Vec::new();
    if r.pos < payload.len() {
        if r.u32()? != fourcc(b"NT01") {
            return Err("gem: unknown MRPH extension".into());
        }
        for _ in 0..count {
            normal_deltas.push(read_morph_channel(&mut r)?);
            tangent_deltas.push(read_morph_channel(&mut r)?);
        }
        if r.pos != payload.len() {
            return Err("gem: trailing MRPH data".into());
        }
    }
    Ok(MorphTargets {
        names,
        deltas,
        normal_deltas,
        tangent_deltas,
    })
}

fn read_morph_channel(r: &mut BinReader<'_>) -> Result<Vec<(u32, [f32; 3])>, String> {
    let count = r.u32()? as usize;
    if count > (r.data.len() - r.pos) / 16 {
        return Err("gem: truncated morph channel".into());
    }
    (0..count)
        .map(|_| Ok((r.u32()?, [r.f32()?, r.f32()?, r.f32()?])))
        .collect()
}

/// Читает `.gem` с диска.
pub fn read_mesh(path: &Path) -> Result<GemMesh, String> {
    let data = std::fs::read(path)
        .map_err(|e| format!("gem: не удалось прочитать {}: {e}", path.display()))?;
    read_mesh_bytes(&data).map_err(|e| format!("{}: {e}", path.display()))
}

/// Имя меша из header'а .gem без чтения геометрии (П5c, sidecar-покраска:
/// у нативного .gem имя ключа ссылки `file:путь` не содержит имя меша —
/// ключ sidecar берётся из header'а). Читает только фрагмент header'а:
/// магия/версия/флаги/строка имени, блоки не трогаются. Валидация как у
/// read_mesh_bytes: чужая магия, версия, незнакомые флаги — ошибка.
pub fn read_mesh_name(path: &Path) -> Result<String, String> {
    use std::io::Read;

    let bad = |what: &str| format!("gem: {}: {what}", path.display());
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("gem: {}: {e}", path.display()))?;
    let mut head = [0u8; 12];
    file.read_exact(&mut head)
        .map_err(|_| bad("обрыв header'а"))?;
    let magic = u32::from_le_bytes(head[0..4].try_into().unwrap());
    if magic != GEM_MAGIC {
        return Err(format!(
            "{}: плохая магия {:?}",
            path.display(),
            fourcc_name(magic)
        ));
    }
    let version = u32::from_le_bytes(head[4..8].try_into().unwrap());
    if version != FORMAT_VERSION {
        return Err(format!(
            "{}: неподдерживаемая версия {version}",
            path.display()
        ));
    }
    let flags = u32::from_le_bytes(head[8..12].try_into().unwrap());
    if flags & !FLAG_KNOWN != 0 {
        return Err(format!("{}: неизвестные флаги {flags:#x}", path.display()));
    }
    let mut len = [0u8; 4];
    file.read_exact(&mut len)
        .map_err(|_| bad("обрыв длины имени"))?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_NAME {
        return Err(format!(
            "{}: строка слишком длинная ({len} Б)",
            path.display()
        ));
    }
    let mut raw = vec![0u8; len];
    file.read_exact(&mut raw).map_err(|_| bad("обрыв имени"))?;
    String::from_utf8(raw).map_err(|_| bad("строка не UTF-8"))
}

fn target_of(code: u8) -> Result<ChannelTarget, String> {
    match code {
        0 => Ok(ChannelTarget::Translation),
        1 => Ok(ChannelTarget::Rotation),
        2 => Ok(ChannelTarget::Scale),
        3 => Ok(ChannelTarget::MorphWeights),
        _ => Err(format!("gem: канал клипа — неизвестная цель {code}")),
    }
}

fn interp_of(code: u8) -> Result<Interpolation, String> {
    match code {
        0 => Ok(Interpolation::Step),
        1 => Ok(Interpolation::Linear),
        _ => Err(format!(
            "gem: канал клипа — неизвестная интерполяция {code}"
        )),
    }
}

fn parse_clip(payload: &[u8], joint_count: u32, quant: bool) -> Result<Clip, String> {
    let mut r = BinReader::new(payload);
    let name = r.str()?;
    let duration = r.f32()?;
    let channel_count = r.u32()?;
    if channel_count > joint_count * 3 {
        return Err(format!(
            "gem: клип «{name}» — {} каналов на {} джойнтов",
            channel_count, joint_count
        ));
    }
    let mut channels = Vec::with_capacity(channel_count as usize);
    for _ in 0..channel_count {
        let joint = r.u16()?;
        let target = target_of(r.u8()?)?;
        let interp = interp_of(r.u8()?)?;
        let count = r.u32()? as usize;
        if joint as u32 >= joint_count {
            return Err(format!(
                "gem: клип «{name}» — канал джойнта {joint} из {joint_count}"
            ));
        }
        let times = r.f32_vec(count)?;
        let values = match target {
            ChannelTarget::Rotation if quant => {
                // Октэдральная ось + половинный угол (32e): 6 байт на ключ.
                let mut q = Vec::with_capacity(count);
                for _ in 0..count {
                    q.push(quat_oct_decode([
                        r.u16()? as i16,
                        r.u16()? as i16,
                        r.u16()? as i16,
                    ]));
                }
                ChannelValues::Quat(q)
            }
            ChannelTarget::Rotation => {
                let flat = r.f32_vec(count * 4)?;
                ChannelValues::Quat(
                    flat.chunks_exact(4)
                        .map(|c| Quat::from_array(c.try_into().unwrap()))
                        .collect(),
                )
            }
            ChannelTarget::MorphWeights => {
                // Морф-веса (51d): на ключ — u32 floats + значения,
                // выровненные по списку морфов меша.
                let mut ws = Vec::with_capacity(count);
                for _ in 0..count {
                    let n = r.u32()? as usize;
                    ws.push(r.f32_vec(n)?);
                }
                ChannelValues::Weights(ws)
            }
            _ => {
                let flat = r.f32_vec(count * 3)?;
                ChannelValues::Vec3(
                    flat.chunks_exact(3)
                        .map(|c| Vec3::from_array(c.try_into().unwrap()))
                        .collect(),
                )
            }
        };
        channels.push(Channel {
            joint,
            target,
            interp,
            times,
            values,
        });
    }
    Ok(Clip {
        name,
        duration,
        channels,
        events: Vec::new(),
        root_motion: false,
        curves: Vec::new(),
        sync_group: None,
    })
}

/// Разбирает payload блока MODS: поз-модификаторы (этапы 32a–32b).
fn parse_mods(
    payload: &[u8],
    joint_count: u32,
) -> Result<Vec<crate::pose_mod::PoseModifier>, String> {
    use crate::pose_mod::{AimModifier, FeetLockModifier, PoseModifier, TwoBoneIkModifier};
    let mut r = BinReader::new(payload);
    let count = r.u32()?;
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let kind = r.u8()?;
        let n = r.u32()? as usize;
        let mut chain = Vec::with_capacity(n);
        for _ in 0..n {
            let j = r.u16()?;
            if j as u32 >= joint_count {
                return Err(format!("gem: модификатор — джойнт {j} из {joint_count}"));
            }
            chain.push(j);
        }
        let m = match kind {
            0 | 1 => {
                let f = r.f32_vec(3)?;
                let mut m = AimModifier::new(chain, Vec3::from_array(f.try_into().unwrap()));
                m.fade_in_speed = r.f32()?;
                m.fade_out_speed = r.f32()?;
                m.max_radians_per_sec = r.f32()?;
                if kind == 0 {
                    PoseModifier::Aim(m)
                } else {
                    PoseModifier::Look(m)
                }
            }
            2 => {
                let mut m = TwoBoneIkModifier::new(chain);
                if r.u8()? != 0 {
                    m.pole_world = Some(Vec3::from_array(r.f32_vec(3)?.try_into().unwrap()));
                }
                m.fade_in_speed = r.f32()?;
                m.fade_out_speed = r.f32()?;
                PoseModifier::TwoBoneIk(m)
            }
            3 => {
                let mut m = FeetLockModifier::new(chain, r.str()?);
                m.floor_offset = r.f32()?;
                m.fade_in_speed = r.f32()?;
                m.fade_out_speed = r.f32()?;
                PoseModifier::FeetLock(m)
            }
            _ => return Err(format!("gem: модификатор — неизвестный тип {kind}")),
        };
        out.push(m);
    }
    Ok(out)
}

/// Payload блока MODS (писатель, этапы 32a–32b).
fn mods_payload(mods: &[crate::pose_mod::PoseModifier]) -> Vec<u8> {
    use crate::pose_mod::PoseModifier;
    let mut w = BinWriter::new();
    w.u32(mods.len() as u32);
    for m in mods {
        match m {
            PoseModifier::Aim(a) => write_aim_mods(&mut w, 0, a),
            PoseModifier::Look(a) => write_aim_mods(&mut w, 1, a),
            PoseModifier::TwoBoneIk(k) => {
                w.u8(2);
                write_chain(&mut w, &k.chain);
                w.u8(u8::from(k.pole_world.is_some()));
                if let Some(p) = k.pole_world {
                    w.f32s(&p.to_array());
                }
                w.f32(k.fade_in_speed);
                w.f32(k.fade_out_speed);
            }
            PoseModifier::FeetLock(f) => {
                w.u8(3);
                write_chain(&mut w, &f.chain);
                w.str(&f.contact_event);
                w.f32(f.floor_offset);
                w.f32(f.fade_in_speed);
                w.f32(f.fade_out_speed);
            }
        }
    }
    w.out
}

fn write_aim_mods(w: &mut BinWriter, kind: u8, aim: &crate::pose_mod::AimModifier) {
    w.u8(kind);
    write_chain(w, &aim.chain);
    w.f32s(&aim.forward.to_array());
    w.f32(aim.fade_in_speed);
    w.f32(aim.fade_out_speed);
    w.f32(aim.max_radians_per_sec);
}

fn write_chain(w: &mut BinWriter, chain: &[u16]) {
    w.u32(chain.len() as u32);
    for &j in chain {
        w.u16(j);
    }
}

/// Payload блока RMOT (писатель, 32c): индексы клипов со флагом root_motion.
fn root_motion_payload(indices: &[u32]) -> Vec<u8> {
    let mut w = BinWriter::new();
    w.u32(indices.len() as u32);
    for &i in indices {
        w.u32(i);
    }
    w.out
}

/// Разбирает payload блока RMOT: индексы клипов (с проверкой границ).
fn parse_root_motion(payload: &[u8], clip_count: u32) -> Result<Vec<u32>, String> {
    let mut r = BinReader::new(payload);
    let count = r.u32()?;
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let idx = r.u32()?;
        if idx >= clip_count {
            return Err(format!("gem: root motion — клип {idx} из {clip_count}"));
        }
        out.push(idx);
    }
    Ok(out)
}

/// Payload блока BSPC (писатель, 32d): бленд-спейсы, клипы по индексам.
fn bspaces_payload(spaces: &[crate::blend_space::BlendSpace]) -> Vec<u8> {
    use crate::blend_space::{BlendAxis, BlendSample};
    let mut w = BinWriter::new();
    w.u32(spaces.len() as u32);
    for s in spaces {
        w.str(&s.name);
        w.u8(u8::from(s.auto_speed));
        w.u32(s.axes.len() as u32);
        for BlendAxis { name, min, max } in &s.axes {
            w.str(name);
            w.f32(*min);
            w.f32(*max);
        }
        w.u32(s.samples.len() as u32);
        for BlendSample { clip, values } in &s.samples {
            w.u32(*clip as u32);
            w.f32(values[0]);
            w.f32(values[1]);
        }
    }
    w.out
}

/// Разбирает payload блока BSPC (32d).
fn parse_bspaces(
    payload: &[u8],
    clip_count: u32,
) -> Result<Vec<crate::blend_space::BlendSpace>, String> {
    use crate::blend_space::{BlendAxis, BlendSample, BlendSpace};
    let mut r = BinReader::new(payload);
    let count = r.u32()?;
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let name = r.str()?;
        let auto_speed = r.u8()? != 0;
        let axis_count = r.u32()? as usize;
        if axis_count == 0 || axis_count > 2 {
            return Err(format!("gem: спейс «{name}» — {axis_count} осей (1..2)"));
        }
        let mut axes = Vec::with_capacity(axis_count);
        for _ in 0..axis_count {
            axes.push(BlendAxis {
                name: r.str()?,
                min: r.f32()?,
                max: r.f32()?,
            });
        }
        let sample_count = r.u32()? as usize;
        let mut samples = Vec::with_capacity(sample_count);
        for _ in 0..sample_count {
            let clip = r.u32()?;
            if clip >= clip_count {
                return Err(format!("gem: спейс «{name}» — клип {clip} из {clip_count}"));
            }
            samples.push(BlendSample {
                clip: clip as usize,
                values: [r.f32()?, r.f32()?],
            });
        }
        out.push(BlendSpace {
            name,
            axes,
            samples,
            auto_speed,
            sync_group: None,
        });
    }
    Ok(out)
}

/// Payload блока SECT (писатель, 51a): секции-монтажи, клипы/next по
/// индексам (next — индекс секции того же реестра).
fn sections_payload(sections: &[ClipSection]) -> Vec<u8> {
    let mut w = BinWriter::new();
    w.u32(sections.len() as u32);
    for s in sections {
        w.str(&s.name);
        w.u32(s.clip as u32);
        w.f32(s.start);
        w.f32(s.end);
        w.u32(u32::from(s.next.is_some()));
        if let Some(i) = s.next {
            w.u32(i as u32);
        }
    }
    w.out
}

/// Разбирает payload блока SECT (51a).
fn parse_sections(payload: &[u8], clip_count: u32) -> Result<Vec<ClipSection>, String> {
    let mut r = BinReader::new(payload);
    let count = r.u32()? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let name = r.str()?;
        let clip = r.u32()?;
        if clip >= clip_count {
            return Err(format!(
                "gem: секция «{name}» — клип {clip} из {clip_count}"
            ));
        }
        let start = r.f32()?;
        let end = r.f32()?;
        if !start.is_finite() || !end.is_finite() || end < start {
            return Err(format!(
                "gem: секция «{name}» — окно [{start}..{end}] (конец раньше начала)"
            ));
        }
        let has_next = r.u32()? != 0;
        let mut next = None;
        if has_next {
            let ni = r.u32()? as usize;
            if ni >= count {
                return Err(format!(
                    "gem: секция «{name}» — next {ni} из {count} секций"
                ));
            }
            next = Some(ni);
        }
        out.push(ClipSection {
            name,
            clip: clip as usize,
            start,
            end,
            next,
        });
    }
    Ok(out)
}

/// Разбирает payload блока EVNT: пары (индекс клипа, событие).
fn parse_events(payload: &[u8], clip_count: u32) -> Result<Vec<(u32, AnimEvent)>, String> {
    let mut r = BinReader::new(payload);
    let count = r.u32()?;
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let clip_index = r.u32()?;
        if clip_index >= clip_count {
            return Err(format!(
                "gem: событие ссылается на клип {clip_index} из {clip_count}"
            ));
        }
        let name = r.str()?;
        let t = r.f32()?;
        let t_end = r.f32()?;
        let custom = r.str()?;
        out.push((
            clip_index,
            AnimEvent {
                name,
                t,
                t_end,
                custom,
            },
        ));
    }
    Ok(out)
}

/// Payload блока TAGS (51b): на клип — список тегов (клип-индекс внутри).
fn tags_payload(clip_tags: &[Vec<String>]) -> Vec<u8> {
    let count = clip_tags.iter().filter(|t| !t.is_empty()).count();
    let mut w = BinWriter::new();
    w.u32(count as u32);
    for (clip_index, tags) in clip_tags.iter().enumerate() {
        if tags.is_empty() {
            continue;
        }
        w.u32(clip_index as u32);
        w.u32(tags.len() as u32);
        for tag in tags {
            w.str(tag);
        }
    }
    w.out
}

/// Разбирает payload блока TAGS (51b): вектор, выровненный по клипам.
fn parse_tags(payload: &[u8], clip_count: u32) -> Result<Vec<Vec<String>>, String> {
    let mut r = BinReader::new(payload);
    let count = r.u32()? as usize;
    let mut out = vec![Vec::new(); clip_count as usize];
    for _ in 0..count {
        let clip_index = r.u32()? as usize;
        if clip_index >= clip_count as usize {
            return Err(format!("gem: теги клипа {clip_index} из {clip_count}"));
        }
        let tag_count = r.u32()? as usize;
        for _ in 0..tag_count {
            let tag = r.str()?;
            if tag.trim().is_empty() {
                return Err(format!(
                    "gem: тег клипа {clip_index} пустой (номер {}/{})",
                    out[clip_index].len() + 1,
                    tag_count
                ));
            }
            out[clip_index].push(tag);
        }
    }
    Ok(out)
}

/// Payload блока EVNT (писатель): события всех клипов одним блоком.
fn events_payload(clips: &[Clip]) -> Vec<u8> {
    let total: usize = clips.iter().map(|c| c.events.len()).sum();
    let mut w = BinWriter::new();
    w.u32(total as u32);
    for (clip_index, clip) in clips.iter().enumerate() {
        for ev in &clip.events {
            w.u32(clip_index as u32);
            w.str(&ev.name);
            w.f32(ev.t);
            // Окно нормализуется: конец не раньше начала.
            w.f32(ev.t_end.max(ev.t));
            w.str(&ev.custom);
        }
    }
    w.out
}

/// Payload блока SYNG (писатель, 51f): члены sync-групп — kind 0 клип /
/// 1 спейс, индекс в списке ассета, имя группы.
fn sync_groups_payload(clips: &[Clip], spaces: &[crate::blend_space::BlendSpace]) -> Vec<u8> {
    let count = clips.iter().filter(|c| c.sync_group.is_some()).count()
        + spaces.iter().filter(|s| s.sync_group.is_some()).count();
    let mut w = BinWriter::new();
    w.u32(count as u32);
    for (i, c) in clips.iter().enumerate() {
        if let Some(g) = &c.sync_group {
            w.u8(0);
            w.u32(i as u32);
            w.str(g);
        }
    }
    for (i, s) in spaces.iter().enumerate() {
        if let Some(g) = &s.sync_group {
            w.u8(1);
            w.u32(i as u32);
            w.str(g);
        }
    }
    w.out
}

/// Разбирает payload блока SYNG (51f): (kind, индекс, имя группы), границы
/// индексов проверяются против числа клипов и числа известного на момент
/// чтения спейсов.
fn parse_sync_groups(
    payload: &[u8],
    clip_count: u32,
    space_count: u32,
) -> Result<Vec<(u8, u32, String)>, String> {
    let mut r = BinReader::new(payload);
    let count = r.u32()?;
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let kind = r.u8()?;
        let index = r.u32()?;
        match kind {
            0 if index < clip_count => {}
            0 => return Err(format!("gem: sync-группа — клип {index} из {clip_count}")),
            1 if index < space_count => {}
            1 => return Err(format!("gem: sync-группа — спейс {index} из {space_count}")),
            _ => return Err(format!("gem: sync-группа — тип {kind}")),
        }
        out.push((kind, index, r.str()?));
    }
    Ok(out)
}

/// Payload блока CURV (писатель, 51g): списки кривых по клипам —
/// (индекс клипа, × (имя кривой, ключи (t, v))).
fn curves_payload(clips: &[Clip]) -> Vec<u8> {
    let mut w = BinWriter::new();
    let count = clips.iter().filter(|c| !c.curves.is_empty()).count();
    w.u32(count as u32);
    for (i, clip) in clips.iter().enumerate() {
        if clip.curves.is_empty() {
            continue;
        }
        w.u32(i as u32);
        w.u32(clip.curves.len() as u32);
        for curve in &clip.curves {
            w.str(&curve.name);
            w.u32(curve.times.len() as u32);
            for k in 0..curve.times.len() {
                w.f32(curve.times[k]);
                w.f32(curve.values[k]);
            }
        }
    }
    w.out
}

/// Разбирает payload блока CURV (51g): (индекс клипа, список кривых),
/// границы индексов проверяются против числа клипов.
fn parse_curves(payload: &[u8], clip_count: u32) -> Result<Vec<(u32, Vec<AnimCurve>)>, String> {
    let mut r = BinReader::new(payload);
    let count = r.u32()?;
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let index = r.u32()?;
        if index >= clip_count {
            return Err(format!("gem: кривая — клип {index} из {clip_count}"));
        }
        let curves_len = r.u32()?;
        let mut curves = Vec::with_capacity(curves_len as usize);
        for _ in 0..curves_len {
            let name = r.str()?;
            let keys = r.u32()?;
            let mut times = Vec::with_capacity(keys as usize);
            let mut values = Vec::with_capacity(keys as usize);
            for _ in 0..keys {
                times.push(r.f32()?);
                values.push(r.f32()?);
            }
            curves.push(AnimCurve {
                name,
                times,
                values,
            });
        }
        out.push((index, curves));
    }
    Ok(out)
}

/// Читает `.gesk` из байтов: скелет + клипы (без модификаторов).
pub fn read_skeleton_bytes(data: &[u8]) -> Result<(Skeleton, Vec<Clip>), String> {
    let (skeleton, clips, _, _, _, _) = read_skeleton_bytes_full(data)?;
    Ok((skeleton, clips))
}

/// Полный вариант: + поз-модификаторы (блок MODS, этап 32a), бленд-спейсы
/// (блок BSPC, этап 32d), секции-монтажи (блок SECT, этап 51a) и теги
/// клипов (блок TAGS, этап 51b).
pub fn read_skeleton_bytes_full(
    data: &[u8],
) -> Result<
    (
        Skeleton,
        Vec<Clip>,
        Vec<crate::pose_mod::PoseModifier>,
        Vec<crate::blend_space::BlendSpace>,
        Vec<ClipSection>,
        Vec<Vec<String>>,
    ),
    String,
> {
    let mut r = BinReader::new(data);
    read_magic_and_version(&mut r, GESK_MAGIC, "gesk", &[FORMAT_VERSION])?;
    let flags = r.u32()?;
    if flags & !FLAG_QUANT_CLIPS != 0 {
        return Err(format!("gesk: неизвестные флаги {flags:#x}"));
    }
    let quant_clips = flags & FLAG_QUANT_CLIPS != 0;
    let name = r.str()?;
    let joint_count = r.u32()?;
    if joint_count as usize > MAX_JOINTS {
        return Err(format!("gesk: {joint_count} джойнтов, кап {MAX_JOINTS}"));
    }
    let clip_count = r.u32()?;

    let mut names = Vec::with_capacity(joint_count as usize);
    let mut parents = Vec::with_capacity(joint_count as usize);
    let mut rest_local = Vec::with_capacity(joint_count as usize);
    for _ in 0..joint_count {
        names.push(r.str()?);
        let parent = r.i32()?;
        if parent < -1 || (parent >= 0 && parent as u32 >= joint_count) {
            return Err(format!(
                "gesk: джойнт «{}» — некорректный родитель {parent}",
                names.last().map(String::as_str).unwrap_or("?")
            ));
        }
        parents.push(parent);
        let t = r.f32_vec(3)?;
        let rq = r.f32_vec(4)?;
        let s = r.f32_vec(3)?;
        rest_local.push(LocalTransform {
            t: Vec3::from_array(t.try_into().unwrap()),
            r: Quat::from_array(rq.try_into().unwrap()),
            s: Vec3::from_array(s.try_into().unwrap()),
        });
    }

    let block_count = r.u32()?;
    let table = read_block_table(&mut r, block_count)?;

    let ibnd = block_bytes(data, unique_block(&table, BLOCK_IBND)?)?;
    expect_len(BLOCK_IBND, ibnd.len(), joint_count as u64 * 64)?;
    let inverse_binds: Vec<Mat4> = ibnd
        .chunks_exact(64)
        .map(|c| {
            let mut a = [0f32; 16];
            for (i, b) in c.chunks_exact(4).enumerate() {
                a[i] = f32::from_le_bytes(b.try_into().unwrap());
            }
            Mat4::from_cols_array(&a)
        })
        .collect();

    let clip_entries: Vec<&BlockEntry> = table.iter().filter(|e| e.fourcc == BLOCK_CLIP).collect();
    if clip_entries.len() != clip_count as usize {
        return Err(format!(
            "gesk: в таблице {} клипов, в заголовке {clip_count}",
            clip_entries.len()
        ));
    }
    let mut clips = Vec::with_capacity(clip_entries.len());
    for e in clip_entries {
        clips.push(parse_clip(
            &block_bytes(data, e)?,
            joint_count,
            quant_clips,
        )?);
    }
    // Поз-модификаторы (32a): опциональный блок.
    let mut modifiers = Vec::new();
    for e in table.iter().filter(|e| e.fourcc == BLOCK_MODS) {
        modifiers.extend(parse_mods(&block_bytes(data, e)?, joint_count)?);
    }
    // Бленд-спейсы (32d): опциональный блок — до клип-потока, чтобы
    // sync-группы могли ссылаться на индексы спейсов (общий хвост с .gean).
    let mut blend_spaces = Vec::new();
    for e in table.iter().filter(|e| e.fourcc == BLOCK_BSPC) {
        blend_spaces.extend(parse_bspaces(&block_bytes(data, e)?, clip_count)?);
    }
    // Клип-блоки (общий хвост с .gean): EVNT/RMOT/SECT/TAGS/SYNG/CURV.
    let (clips, sections, clip_tags) = clip_stream_blocks(data, &table, clips, &mut blend_spaces)?;

    Ok((
        Skeleton {
            name,
            parents,
            names,
            rest_local,
            inverse_binds,
        },
        clips,
        modifiers,
        blend_spaces,
        sections,
        clip_tags,
    ))
}

/// Читает `.gesk` с диска.
pub fn read_skeleton(path: &Path) -> Result<(Skeleton, Vec<Clip>), String> {
    let (skeleton, clips, _, _, _, _) = read_skeleton_full(path)?;
    Ok((skeleton, clips))
}

/// Полный вариант с диска: + поз-модификаторы (этап 32a), бленд-спейсы
/// (этап 32d), секции-монтажи (этап 51a) и теги клипов (блок TAGS, 51b).
pub fn read_skeleton_full(
    path: &Path,
) -> Result<
    (
        Skeleton,
        Vec<Clip>,
        Vec<crate::pose_mod::PoseModifier>,
        Vec<crate::blend_space::BlendSpace>,
        Vec<ClipSection>,
        Vec<Vec<String>>,
    ),
    String,
> {
    let data = std::fs::read(path)
        .map_err(|e| format!("gem: не удалось прочитать {}: {e}", path.display()))?;
    read_skeleton_bytes_full(&data).map_err(|e| format!("{}: {e}", path.display()))
}

/// Общий хвост клип-книг `.gesk`/`.gean` по таблице блоков: события
/// (EVNT), root motion (RMOT), секции-монтажи (SECT), теги (TAGS),
/// sync-группы (SYNG: клип-члены правятся в клипах, спейс-члены — в
/// `spaces`), кривые параметров (CURV). `clips` — уже разобранные
/// CLIP-блоки; возвращает секции и теги книги (выровнены по клипам).
fn clip_stream_blocks(
    data: &[u8],
    table: &[BlockEntry],
    mut clips: Vec<Clip>,
    spaces: &mut [crate::blend_space::BlendSpace],
) -> Result<(Vec<Clip>, Vec<ClipSection>, Vec<Vec<String>>), String> {
    let clip_count = clips.len() as u32;
    let space_count = spaces.len() as u32;
    // События (31b): опциональный блок, прикрепляется к клипам по индексу.
    // Может встретиться один раз (наш писатель) — но читаем все.
    for e in table.iter().filter(|e| e.fourcc == BLOCK_EVENT) {
        for (clip_index, ev) in parse_events(&block_bytes(data, e)?, clip_count)? {
            clips[clip_index as usize].events.push(ev);
        }
    }
    // Root motion (32c): опциональный блок — флаги на клипы по индексу.
    for e in table.iter().filter(|e| e.fourcc == BLOCK_ROOT) {
        for idx in parse_root_motion(&block_bytes(data, e)?, clip_count)? {
            clips[idx as usize].root_motion = true;
        }
    }
    // Секции-монтажи (51a): опциональный блок.
    let mut sections = Vec::new();
    for e in table.iter().filter(|e| e.fourcc == BLOCK_SECT) {
        sections.extend(parse_sections(&block_bytes(data, e)?, clip_count)?);
    }
    // Теги клипов (51b): опциональный блок — список выравнивается по
    // клипам; старые файлы без блока пустые.
    let mut clip_tags = vec![Vec::new(); clips.len()];
    for e in table.iter().filter(|e| e.fourcc == BLOCK_TAGS) {
        clip_tags = parse_tags(&block_bytes(data, e)?, clip_count)?;
    }
    // Sync-группы (51f): опциональный блок — имена групп клипам и спейсам
    // по индексам; старые файлы без блока групп не несут.
    for e in table.iter().filter(|e| e.fourcc == BLOCK_SYNC) {
        let entries = parse_sync_groups(&block_bytes(data, e)?, clip_count, space_count)?;
        for (kind, index, group) in entries {
            match kind {
                0 => clips[index as usize].sync_group = Some(group),
                _ => spaces[index as usize].sync_group = Some(group),
            }
        }
    }
    // Кривые параметров (51g): опциональный блок — списки треков значений
    // клипам по индексам; старые файлы без блока кривых не несут.
    for e in table.iter().filter(|e| e.fourcc == BLOCK_CURV) {
        for (index, curves) in parse_curves(&block_bytes(data, e)?, clip_count)? {
            clips[index as usize].curves = curves;
        }
    }
    Ok((clips, sections, clip_tags))
}

// ---------------------------------------------------------------------------
// .gean — чтение (AN1)
// ---------------------------------------------------------------------------

/// Читает `.gean` из байтов (AN1): набор клипов целевого скелета.
pub fn read_anim_clip_bytes(data: &[u8]) -> Result<AnimClipSet, String> {
    let mut r = BinReader::new(data);
    read_magic_and_version(&mut r, GEAN_MAGIC, "gean", &[FORMAT_VERSION])?;
    let flags = r.u32()?;
    if flags & !FLAG_QUANT_CLIPS != 0 {
        return Err(format!("gean: неизвестные флаги {flags:#x}"));
    }
    let quant_clips = flags & FLAG_QUANT_CLIPS != 0;
    let name = r.str()?;
    let skeleton_name = r.str()?;
    let joint_count = r.u32()?;
    if joint_count as usize > MAX_JOINTS {
        return Err(format!("gean: {joint_count} джойнтов, кап {MAX_JOINTS}"));
    }
    let clip_count = r.u32()?;

    let block_count = r.u32()?;
    let table = read_block_table(&mut r, block_count)?;

    let clip_entries: Vec<&BlockEntry> = table.iter().filter(|e| e.fourcc == BLOCK_CLIP).collect();
    if clip_entries.len() != clip_count as usize {
        return Err(format!(
            "gean: в таблице {} клипов, в заголовке {clip_count}",
            clip_entries.len()
        ));
    }
    let mut clips = Vec::with_capacity(clip_entries.len());
    for e in clip_entries {
        clips.push(parse_clip(
            &block_bytes(data, e)?,
            joint_count,
            quant_clips,
        )?);
    }
    // Спейс-членов в .gean нет — пустой список, SYNG несёт только клипы.
    let (clips, sections, clip_tags) = clip_stream_blocks(data, &table, clips, &mut [])?;
    Ok(AnimClipSet {
        name,
        skeleton_name,
        joint_count,
        clips,
        sections,
        clip_tags,
    })
}

/// Читает `.gean` с диска (AN1).
pub fn read_anim_clip(path: &Path) -> Result<AnimClipSet, String> {
    let data = std::fs::read(path)
        .map_err(|e| format!("gean: не удалось прочитать {}: {e}", path.display()))?;
    read_anim_clip_bytes(&data).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{cube, plane};

    /// plane + cube — статичный тестовый меш с непустыми bounds.
    fn test_mesh() -> CpuMesh {
        let mut m = plane();
        let cube = cube();
        let base = m.vertices.len() as u32;
        m.vertices.extend(cube.vertices);
        m.indices.extend(cube.indices.iter().map(|i| i + base));
        m
    }

    fn assert_indices_bit_exact(a: &[u32], b: &[u32]) {
        assert_eq!(a, b);
    }

    /// Vertex paint (П4): COLV-блок проходит round-trip бит-в-бит;
    /// бесцветный меш блока не получает (файл меньше).
    #[test]
    fn colv_round_trip_and_white_omitted() {
        let mut cpu = test_mesh();
        cpu.vertices[0][12..16].copy_from_slice(&[1.0, 0.0, 0.0, 1.0]);
        let painted = write_mesh_bytes("p", &cpu, &[], None, None).expect("пишется");
        for v in cpu.vertices.iter_mut() {
            v[12..16].copy_from_slice(&crate::mesh::VERTEX_COLOR_WHITE);
        }
        let bare = write_mesh_bytes("b", &cpu, &[], None, None).expect("пишется");
        assert!(
            painted.len() > bare.len(),
            "краска = блок COLV: {} vs {}",
            painted.len(),
            bare.len()
        );

        let read = read_mesh_bytes(&painted).expect("читается");
        assert_eq!(&read.cpu.vertices[0][12..16], &[1.0, 0.0, 0.0, 1.0]);
        let white = crate::mesh::VERTEX_COLOR_WHITE;
        assert!(
            read.cpu.vertices[1..].iter().all(|v| v[12..16] == white),
            "остальные вершины белые"
        );
        // Геометрия не тронута краской (цвета уже сверены выше).
        for (v, w) in read.cpu.vertices.iter().zip(&cpu.vertices) {
            assert_eq!(&v[..11], &w[..11], "геометрия бит-в-бит");
            assert_eq!(v[11].to_bits(), w[11].to_bits(), "w тангент-знака");
        }
    }

    /// Коллизии (П3): формы проходят .gem round-trip бит-в-бит; пустой
    /// список — блока нет, читается как пустой.
    #[test]
    fn cols_round_trip() {
        let cpu = test_mesh();
        let cols = vec![
            CollisionShape::Box {
                center: [0.0, 1.0, 2.0],
                half: [0.5, 0.5, 0.5],
            },
            CollisionShape::Sphere {
                center: [1.0, 2.0, 3.0],
                radius: 0.75,
            },
            CollisionShape::Hull(vec![
                [0.0; 3],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
            ]),
        ];
        let bytes =
            write_mesh_bytes_full("cols", &cpu, &[], &[], None, None, &cols).expect("пишется");
        let read = read_mesh_bytes(&bytes).expect("читается");
        assert_eq!(read.cols, cols, "формы бит-в-бит");

        // Без коллизий — пусто (старые файлы).
        let bare = write_mesh_bytes("bare", &cpu, &[], None, None).expect("пишется");
        assert!(read_mesh_bytes(&bare).expect("читается").cols.is_empty());
    }

    /// Позиции/UV/тангенты (xyz+w)/цвет бит-в-бит, нормали — в допуске
    /// октэдрального SNORM16 (этап 16e: писатель всегда квантует).
    fn assert_vertices_round_trip(a: &[[f32; 16]], b: &[[f32; 16]]) {
        assert_eq!(a.len(), b.len());
        for (v, w) in a.iter().zip(b) {
            for i in [0, 1, 2, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15] {
                assert_eq!(
                    v[i].to_bits(),
                    w[i].to_bits(),
                    "pos/uv/tan/color {v:?} vs {w:?}"
                );
            }
            let dot = v[3] * w[3] + v[4] * w[4] + v[5] * w[5];
            assert!(dot > 1.0 - 1e-5, "нормаль {v:?} vs {w:?}, dot={dot}");
        }
    }

    /// Модификаторы всех четырёх видов проходят .gesk (этапы 32a–32b).
    #[test]
    fn skeleton_mods_round_trip() {
        use crate::pose_mod::{AimModifier, FeetLockModifier, PoseModifier, TwoBoneIkModifier};
        let skel = Skeleton {
            name: "sk".into(),
            parents: vec![-1, 0, 1, 2],
            names: vec!["a".into(), "b".into(), "c".into(), "d".into()],
            rest_local: vec![LocalTransform::default(); 4],
            inverse_binds: vec![Mat4::IDENTITY; 4],
        };
        let mut aim = AimModifier::new(vec![0, 1], Vec3::NEG_Z);
        aim.max_radians_per_sec = 3.5;
        let mut ik = TwoBoneIkModifier::new(vec![0, 1, 2]);
        ik.pole_world = Some(Vec3::new(0.0, 1.0, 0.0));
        let mut feet = FeetLockModifier::new(vec![1, 2, 3], "шаг".into());
        feet.floor_offset = 0.07;
        let run = Clip {
            name: "run".into(),
            duration: 1.0,
            channels: vec![],
            events: vec![],
            root_motion: true,
            curves: Vec::new(),
            sync_group: None,
        };
        let mods = vec![
            PoseModifier::Aim(aim),
            PoseModifier::Look(AimModifier::new(vec![2, 3], Vec3::X)),
            PoseModifier::TwoBoneIk(ik),
            PoseModifier::FeetLock(feet),
        ];
        let bytes = write_skeleton_bytes_full(&skel, &[run], &mods, &[], &[], &[]).unwrap();
        let (skel2, clips2, mods2, spaces2, sections2, _tags2) =
            read_skeleton_bytes_full(&bytes).unwrap();
        assert_eq!(skel2.num_joints(), 4);
        // Флаг root_motion переживает .gesk (блок RMOT, 32c).
        assert_eq!(clips2.len(), 1);
        assert!(clips2[0].root_motion);
        assert!(spaces2.is_empty());
        assert!(sections2.is_empty());
        assert_eq!(mods2.len(), 4);
        assert_eq!(mods2[0].chain(), &[0u16, 1][..]);
        let PoseModifier::Aim(a) = &mods2[0] else {
            panic!("не aim")
        };
        assert_eq!(a.forward, Vec3::NEG_Z);
        assert!((a.max_radians_per_sec - 3.5).abs() < 1e-6);
        let PoseModifier::Look(l) = &mods2[1] else {
            panic!("не look")
        };
        assert_eq!(l.forward, Vec3::X);
        let PoseModifier::TwoBoneIk(k) = &mods2[2] else {
            panic!("не ik")
        };
        assert_eq!(k.chain, vec![0, 1, 2]);
        assert_eq!(k.pole_world, Some(Vec3::new(0.0, 1.0, 0.0)));
        let PoseModifier::FeetLock(f) = &mods2[3] else {
            panic!("не feet_lock")
        };
        assert_eq!(f.contact_event, "шаг");
        assert!((f.floor_offset - 0.07).abs() < 1e-6);
    }

    /// Бленд-спейс проходит .gesk бит-в-бит (блок BSPC, этап 32d).
    #[test]
    fn skeleton_bspaces_round_trip() {
        use crate::blend_space::{BlendAxis, BlendSample, BlendSpace};
        let space = BlendSpace {
            name: "loco".into(),
            auto_speed: true,
            axes: vec![BlendAxis {
                name: "Speed".into(),
                min: 0.0,
                max: 600.0,
            }],
            samples: vec![
                BlendSample {
                    clip: 0,
                    values: [0.0, 0.0],
                },
                BlendSample {
                    clip: 1,
                    values: [400.0, -5.5],
                },
            ],
            sync_group: None,
        };
        let bytes =
            write_skeleton_bytes_full(&test_skeleton(), &test_clips(), &[], &[space], &[], &[])
                .unwrap();
        let (skel2, clips2, _, spaces2, _, _tag_empty) = read_skeleton_bytes_full(&bytes).unwrap();
        assert_eq!(skel2.num_joints(), 4);
        assert_eq!(clips2.len(), 2);
        assert_eq!(spaces2.len(), 1);
        let s = &spaces2[0];
        assert_eq!(s.name, "loco");
        assert!(s.auto_speed);
        assert_eq!(s.axes.len(), 1);
        assert_eq!(s.axes[0].name, "Speed");
        assert!((s.axes[0].max - 600.0).abs() < 1e-6);
        assert_eq!(s.samples.len(), 2);
        assert_eq!(s.samples[0].clip, 0);
        assert_eq!(s.samples[1].clip, 1);
        assert!((s.samples[1].values[0] - 400.0).abs() < 1e-6);
        assert!((s.samples[1].values[1] + 5.5).abs() < 1e-6);
    }

    /// Секции-монтажи проходят .gesk бит-в-бит (блок SECT, этап 51a);
    /// пустой реестр — блока нет.
    #[test]
    fn skeleton_sections_round_trip() {
        let sections = vec![
            ClipSection {
                name: "вход".into(),
                clip: 0,
                start: 0.5,
                end: 1.5,
                next: Some(1),
            },
            ClipSection {
                name: "удар".into(),
                clip: 1,
                start: 2.0,
                end: 3.0,
                next: None,
            },
        ];
        let bytes =
            write_skeleton_bytes_full(&test_skeleton(), &test_clips(), &[], &[], &sections, &[])
                .unwrap();
        let (skel2, clips2, _, _, sect2, _) = read_skeleton_bytes_full(&bytes).unwrap();
        assert_eq!(skel2.num_joints(), 4);
        assert_eq!(clips2.len(), 2);
        assert_eq!(sect2, sections);
        // Пустой реестр — файл без блока SECT читается с пустым списком.
        let bytes =
            write_skeleton_bytes_full(&test_skeleton(), &test_clips(), &[], &[], &[], &[]).unwrap();
        let (_, _, _, _, sect_empty, _) = read_skeleton_bytes_full(&bytes).unwrap();
        assert!(sect_empty.is_empty());
        // Битые payload-ы — ошибки чтения, а не паники.
        let bad_clip = write_skeleton_bytes_full(
            &test_skeleton(),
            &test_clips(),
            &[],
            &[],
            &[ClipSection {
                name: "плохой".into(),
                clip: 9,
                start: 0.0,
                end: 1.0,
                next: None,
            }],
            &[],
        )
        .unwrap();
        assert!(read_skeleton_bytes_full(&bad_clip).is_err());
        let bad_next = write_skeleton_bytes_full(
            &test_skeleton(),
            &test_clips(),
            &[],
            &[],
            &[ClipSection {
                name: "плохой".into(),
                clip: 0,
                start: 0.0,
                end: 1.0,
                next: Some(5),
            }],
            &[],
        )
        .unwrap();
        assert!(read_skeleton_bytes_full(&bad_next).is_err());
        let bad_window = write_skeleton_bytes_full(
            &test_skeleton(),
            &test_clips(),
            &[],
            &[],
            &[ClipSection {
                name: "плохой".into(),
                clip: 0,
                start: 2.0,
                end: 1.0,
                next: None,
            }],
            &[],
        )
        .unwrap();
        assert!(read_skeleton_bytes_full(&bad_window).is_err());
    }

    /// Теги клипов проходят .gesk бит-в-бит (блок TAGS, этап 51b); пустые
    /// списки — выровненный по клипам вектор без блока.
    #[test]
    fn skeleton_tags_round_trip() {
        let clips_tagged = vec![
            vec!["run".to_string(), "rifle".into()],
            vec!["покой".into()],
        ];
        let bytes = write_skeleton_bytes_full(
            &test_skeleton(),
            &test_clips(),
            &[],
            &[],
            &[],
            &clips_tagged,
        )
        .unwrap();
        let (skel2, clips2, _, _, sect2, tags2) = read_skeleton_bytes_full(&bytes).unwrap();
        assert_eq!(skel2.num_joints(), 4);
        assert_eq!(clips2.len(), 2);
        assert!(sect2.is_empty());
        assert_eq!(tags2, clips_tagged, "полный круг по клипам");
        // Пустой реестр — файл без блока TAGS читается с пустым списком.
        let bytes =
            write_skeleton_bytes_full(&test_skeleton(), &test_clips(), &[], &[], &[], &[]).unwrap();
        let (_, _, _, _, _, bare) = read_skeleton_bytes_full(&bytes).unwrap();
        assert!(bare.iter().all(|t| t.is_empty()));
        // Битый payload — ошибка чтения: группа с индексом клипа вне списка.
        let bad_clip = write_skeleton_bytes_full(
            &test_skeleton(),
            &test_clips(),
            &[],
            &[],
            &[],
            &[
                Vec::new(),
                Vec::new(),
                vec!["нет".into(), "такого".into(), "клипа".into()],
            ],
        )
        .unwrap();
        assert!(read_skeleton_bytes_full(&bad_clip).is_err());
    }

    /// Sync-группы проходят .gesk бит-в-бит (блок SYNG, этап 51f): клипы и
    /// бленд-спейсы по индексам; пустой реестр — блока нет; битый индекс —
    /// ошибка чтения.
    #[test]
    fn skeleton_sync_groups_round_trip() {
        use crate::blend_space::{BlendAxis, BlendSample, BlendSpace};
        let space = BlendSpace {
            name: "lift".into(),
            auto_speed: false,
            axes: vec![BlendAxis {
                name: "h".into(),
                min: 0.0,
                max: 1.0,
            }],
            samples: vec![BlendSample {
                clip: 0,
                values: [0.0, 0.0],
            }],
            sync_group: Some("подъём".into()),
        };
        let mut clips = test_clips();
        clips[0].sync_group = Some("локомоция".into());
        let bytes =
            write_skeleton_bytes_full(&test_skeleton(), &clips, &[], &[space], &[], &[]).unwrap();
        let (skel2, clips2, _, spaces2, _, _) = read_skeleton_bytes_full(&bytes).unwrap();
        assert_eq!(skel2.num_joints(), 4);
        assert_eq!(clips2.len(), 2);
        assert_eq!(clips2[0].sync_group.as_deref(), Some("локомоция"));
        assert_eq!(clips2[1].sync_group, None, "член без группы не тронут");
        assert_eq!(spaces2.len(), 1);
        assert_eq!(spaces2[0].sync_group.as_deref(), Some("подъём"));
        // Пустой реестр — файл без блока SYNG читается без групп.
        let bytes =
            write_skeleton_bytes_full(&test_skeleton(), &test_clips(), &[], &[], &[], &[]).unwrap();
        let (_, clips_bare, _, spaces_bare, _, _) = read_skeleton_bytes_full(&bytes).unwrap();
        assert!(clips_bare.iter().all(|c| c.sync_group.is_none()));
        assert!(spaces_bare.iter().all(|s| s.sync_group.is_none()));
        // Битый payload — ошибка чтения: индекс клипа вне списка.
        let mut bad = BinWriter::new();
        bad.u32(1);
        bad.u8(0);
        bad.u32(9);
        bad.str("нет такого");
        assert!(parse_sync_groups(&bad.out, 2, 0).is_err());
        assert!(parse_sync_groups(&bad.out, 2, 1).is_err());
        // Тип 2 не существует.
        let mut bad_kind = BinWriter::new();
        bad_kind.u32(1);
        bad_kind.u8(2);
        bad_kind.u32(0);
        bad_kind.str("g");
        assert!(parse_sync_groups(&bad_kind.out, 2, 1).is_err());
    }

    /// Кривые параметров проходят .gesk бит-в-бит (блок CURV, этап 51g);
    /// пустой реестр — блока нет; битый индекс — ошибка чтения.
    #[test]
    fn skeleton_curves_round_trip() {
        let mut clips = test_clips();
        clips[0].curves.push(AnimCurve {
            name: "хитбокс".into(),
            times: vec![0.0, 0.5, 1.0],
            values: vec![0.0, 1.0, 0.0],
        });
        let bytes =
            write_skeleton_bytes_full(&test_skeleton(), &clips, &[], &[], &[], &[]).unwrap();
        let (skel2, clips2, _, _, _, _) = read_skeleton_bytes_full(&bytes).unwrap();
        assert_eq!(skel2.num_joints(), 4);
        assert_eq!(clips2.len(), 2);
        assert_eq!(clips2[0].curves.len(), 1);
        let c = &clips2[0].curves[0];
        assert_eq!(c.name, "хитбокс");
        assert_eq!(c.times, vec![0.0, 0.5, 1.0]);
        assert_eq!(c.values, vec![0.0, 1.0, 0.0]);
        assert!(clips2[1].curves.is_empty(), "клип без кривых не тронут");
        // Пустой реестр — файл без блока CURV читается кривыми пустыми.
        let bytes =
            write_skeleton_bytes_full(&test_skeleton(), &test_clips(), &[], &[], &[], &[]).unwrap();
        let (_, bare, _, _, _, _) = read_skeleton_bytes_full(&bytes).unwrap();
        assert!(bare.iter().all(|c| c.curves.is_empty()));
        // Битый payload — ошибка чтения: индекс клипа вне списка.
        let mut bad = BinWriter::new();
        bad.u32(1);
        bad.u32(9);
        bad.u32(1);
        bad.str("нет такого");
        bad.u32(1);
        bad.f32(0.0);
        bad.f32(1.0);
        assert!(parse_curves(&bad.out, 2).is_err());
    }

    #[test]
    fn mesh_round_trip() {
        let cpu = test_mesh();
        let bytes = write_mesh_bytes("тест-меш", &cpu, &[], None, None).unwrap();
        let read = read_mesh_bytes(&bytes).unwrap();
        assert_eq!(read.name, "тест-меш");
        assert!(read.skin.is_none());
        assert!(read.morphs.is_none());
        assert!(read.bvh.is_some(), "писатель запекает BVH");
        assert!(read.lods.is_empty(), "файл без LODS — одноуровневый (49a)");
        assert_vertices_round_trip(&read.cpu.vertices, &cpu.vertices);
        assert_indices_bit_exact(&read.cpu.indices, &cpu.indices);
        // Рейкаст по прочитанному BVH бьёт в грань куба (как в tri_bvh).
        let hit = read
            .bvh
            .as_ref()
            .unwrap()
            .raycast(&read.cpu, glam::Vec3::new(5.0, 0.0, 0.0), glam::Vec3::NEG_X)
            .unwrap();
        assert!((hit.t - 4.5).abs() < 1e-4);
    }

    /// Этап 41a: SURF-блок — две поверхности, диапазоны и имена бит-в-бит.
    #[test]
    fn surfaces_round_trip() {
        let cpu = test_mesh();
        let half = (cpu.indices.len() / 2) as u32;
        assert_eq!(
            half * 2,
            cpu.indices.len() as u32,
            "индексы кратны треугольникам"
        );
        let surfaces = vec![
            crate::mesh::MeshSurface {
                name: "стена".into(),
                first_index: 0,
                index_count: half,
            },
            crate::mesh::MeshSurface {
                name: "пол".into(),
                first_index: half,
                index_count: half,
            },
        ];
        let bytes = write_mesh_bytes("тест-меш", &cpu, &surfaces, None, None).unwrap();
        let read = read_mesh_bytes(&bytes).unwrap();
        assert_eq!(read.surfaces, surfaces, "имена и диапазоны поверхностей");

        // LZ4-блок читается из записи с bvх и сжатием — тот же файл.
        let single = crate::mesh::MeshSurface::single(cpu.indices.len() as u32).unwrap();
        assert_eq!(
            read_mesh_bytes(&write_mesh_bytes("m", &cpu, &[single], None, None).unwrap())
                .unwrap()
                .surfaces
                .len(),
            0,
            "одна поверхность на весь буфер схлопывается в отсутствие блока"
        );
        // Именованная одиночная поверхность пишется: имя — якорь
        // sibling-.gmat у спавна .gem (speedtree-импорт, editor/spawn.rs).
        let named = crate::mesh::MeshSurface {
            name: "Grass_export_Mat".into(),
            first_index: 0,
            index_count: cpu.indices.len() as u32,
        };
        assert_eq!(
            read_mesh_bytes(&write_mesh_bytes("m", &cpu, &[named.clone()], None, None).unwrap())
                .unwrap()
                .surfaces,
            vec![named],
            "именованная одиночная поверхность переживает раунд-трип"
        );
    }

    /// Диапазоны поверхностей валидируются на записи: наложение/дыра/выход
    /// за буфер — Err, а не битый файл.
    #[test]
    fn surfaces_are_validated_on_write() {
        let cpu = test_mesh();
        let n = cpu.indices.len() as u32;
        let overlap = vec![
            crate::mesh::MeshSurface {
                name: "a".into(),
                first_index: 0,
                index_count: n,
            },
            crate::mesh::MeshSurface {
                name: "b".into(),
                first_index: n / 2,
                index_count: n / 2,
            },
        ];
        assert!(
            write_mesh_bytes("m", &cpu, &overlap, None, None).is_err(),
            "наложение"
        );
        let gap = vec![
            crate::mesh::MeshSurface {
                name: "a".into(),
                first_index: 0,
                index_count: 3,
            },
            crate::mesh::MeshSurface {
                name: "b".into(),
                first_index: 9,
                index_count: 3,
            },
        ];
        assert!(
            write_mesh_bytes("m", &cpu, &gap, None, None).is_err(),
            "дыра между диапазонами"
        );
        let over = vec![crate::mesh::MeshSurface {
            name: "a".into(),
            first_index: 0,
            index_count: n + 3,
        }];
        assert!(
            write_mesh_bytes("m", &cpu, &over, None, None).is_err(),
            "выход за буфер"
        );
        let empty = vec![crate::mesh::MeshSurface {
            name: "a".into(),
            first_index: 0,
            index_count: 0,
        }];
        assert!(
            write_mesh_bytes("m", &cpu, &empty, None, None).is_err(),
            "пустая поверхность"
        );
    }

    #[test]
    fn replace_mesh_lods_keeps_base_data_and_validates_geometry() {
        let cpu = test_mesh();
        let base = write_mesh_bytes("base", &cpu, &[], None, None).unwrap();
        let mut lod = plane();
        let with_lod = replace_mesh_lods(
            &base,
            &[GemLodSource {
                cpu: &lod,
                surfaces: &[],
            }],
        )
        .unwrap();
        let decoded = read_mesh_bytes(&with_lod).unwrap();
        assert_eq!(decoded.lods[0].vertices, lod.vertices);
        assert_eq!(replace_mesh_lods(&with_lod, &[]).unwrap(), base);
        lod.indices[0] = u32::MAX;
        assert!(replace_mesh_lods(
            &base,
            &[GemLodSource {
                cpu: &lod,
                surfaces: &[]
            }]
        )
        .is_err());
        assert!(replace_mesh_lods(&base[..base.len() - 1], &[]).is_err());
    }

    /// 49a: LOD-уровни 1..n проходят .gem бит-в-бит (LODV — полная
    /// интерливнутая раскладка без квантования), поверхности уровней —
    /// поимённо и по диапазонам; уровень 0 не задет.
    #[test]
    fn lods_round_trip() {
        let cpu = test_mesh();
        let lod1_cpu = plane();
        let n = lod1_cpu.indices.len() as u32;
        assert_eq!(n % 2, 0, "индексы плоскости кратны двум треугольникам");
        let lod_surfaces = vec![
            crate::mesh::MeshSurface {
                name: "а".into(),
                first_index: 0,
                index_count: n / 2,
            },
            crate::mesh::MeshSurface {
                name: "б".into(),
                first_index: n / 2,
                index_count: n / 2,
            },
        ];
        let lods = [GemLodSource {
            cpu: &lod1_cpu,
            surfaces: &lod_surfaces,
        }];
        let bytes = write_mesh_bytes_full("тест-lod", &cpu, &[], &lods, None, None, &[]).unwrap();
        let read = read_mesh_bytes(&bytes).unwrap();
        assert_eq!(read.lods.len(), 1, "один дополнительный уровень");
        let l = &read.lods[0];
        assert_indices_bit_exact(&l.indices, &lod1_cpu.indices);
        assert_vertices_round_trip(&l.vertices, &lod1_cpu.vertices);
        assert_eq!(l.surfaces, lod_surfaces, "поверхности уровня");
        assert_vertices_round_trip(&read.cpu.vertices, &cpu.vertices);
        assert_indices_bit_exact(&read.cpu.indices, &cpu.indices);
    }

    /// 49a: валидация LOD-уровней на записи: пустой уровень, число уровней
    /// сверх капа, индекс вне вершин уровня — Err, а не битый файл.
    #[test]
    fn lods_are_validated_on_write() {
        let cpu = test_mesh();
        let p = plane();
        let empty = CpuMesh {
            vertices: Vec::new(),
            indices: Vec::new(),
        };
        let bad = [GemLodSource {
            cpu: &empty,
            surfaces: &[],
        }];
        assert!(
            write_mesh_bytes_full("m", &cpu, &[], &bad, None, None, &[]).is_err(),
            "пустой уровень"
        );

        let ok = [GemLodSource {
            cpu: &p,
            surfaces: &[],
        }];
        assert!(
            write_mesh_bytes_full("m", &cpu, &[], &ok, None, None, &[]).is_ok(),
            "один уровень валиден"
        );
        let too_many: Vec<GemLodSource> = (0..crate::mesh::MAX_MESH_LODS)
            .map(|_| GemLodSource {
                cpu: &p,
                surfaces: &[],
            })
            .collect();
        assert!(
            write_mesh_bytes_full("m", &cpu, &[], &too_many, None, None, &[]).is_err(),
            "уровней больше капа {}",
            crate::mesh::MAX_MESH_LODS
        );

        let bad_idx = CpuMesh {
            vertices: p.vertices.clone(),
            indices: vec![u32::MAX - 1, 1, 2],
        };
        let bad2 = [GemLodSource {
            cpu: &bad_idx,
            surfaces: &[],
        }];
        assert!(
            write_mesh_bytes_full("m", &cpu, &[], &bad2, None, None, &[]).is_err(),
            "индекс вне вершин уровня"
        );
    }

    #[test]
    fn skinned_mesh_round_trip_bit_exact() {
        let cpu = test_mesh();
        let n = cpu.vertices.len();
        let joints: Vec<[u32; 4]> = (0..n).map(|i| [i as u32 % 7, 1, 2, 3]).collect();
        let weights: Vec<[f32; 4]> = (0..n)
            .map(|i| [0.5, 0.25, 0.125, i as f32 / 4096.0])
            .collect();
        let skin = GemSkinSource {
            joints: &joints,
            weights: &weights,
            skeleton_uid: 77,
            skeleton_path: "fox.gesk".into(),
        };
        let bytes = write_mesh_bytes("fox1", &cpu, &[], Some(&skin), None).unwrap();
        let read = read_mesh_bytes(&bytes).unwrap();
        assert_eq!(read.name, "fox1");
        let parts = read.skin.expect("скин прочитан");
        assert_eq!(parts.skeleton_uid, 77);
        assert_eq!(parts.skeleton_path, "fox.gesk");
        assert_eq!(parts.joints, joints);
        for (w, orig) in parts.weights.iter().zip(&weights) {
            for i in 0..4 {
                assert_eq!(w[i].to_bits(), orig[i].to_bits());
            }
        }
        assert_vertices_round_trip(&read.cpu.vertices, &cpu.vertices);
    }

    /// Файл v1 без блока TANG (этапы до SG18a): читатель досчитывает
    /// тангенты по геометрии — ортонормальные, без NaN, знак +1.
    #[test]
    fn mesh_without_tang_block_gets_computed_tangents() {
        let cpu = cube();
        let (center, radius, aabb_min, aabb_max) = compute_bounds(&cpu);
        let packed: Vec<[f32; 5]> = cpu
            .vertices
            .iter()
            .map(|v| [v[0], v[1], v[2], v[6], v[7]])
            .collect();
        let nrms: Vec<[i16; 2]> = cpu
            .vertices
            .iter()
            .map(|v| oct_encode([v[3], v[4], v[5]]))
            .collect();
        let idx8: Vec<u8> = cpu.indices.iter().map(|&i| i as u8).collect();
        // Тот же состав, что у write_mesh_bytes, но без TANG и в версии v1.
        let blocks = vec![
            prepare_block(BLOCK_VERT, pod_bytes(&packed)),
            prepare_block(BLOCK_NRM, pod_bytes(&nrms)),
            prepare_block(BLOCK_IDXC, &idx8),
        ];
        let mut w = BinWriter::new();
        w.u32(GEM_MAGIC);
        w.u32(FORMAT_VERSION_V1);
        w.u32(FLAG_QUANT_NRM | FLAG_IDX8);
        w.str("no-tang");
        w.u32(cpu.vertices.len() as u32);
        w.u32(cpu.indices.len() as u32);
        w.f32s(&aabb_min);
        w.f32s(&aabb_max);
        w.f32s(&center);
        w.f32(radius);
        w.u32(blocks.len() as u32);
        write_blocks(&mut w, &blocks);
        let read = read_mesh_bytes(&w.out).unwrap();
        assert_indices_bit_exact(&read.cpu.indices, &cpu.indices);
        for v in &read.cpu.vertices {
            assert!(v[8..11].iter().all(|c| c.is_finite()), "тангент конечен");
            let len = (v[8] * v[8] + v[9] * v[9] + v[10] * v[10]).sqrt();
            assert!((len - 1.0).abs() < 1e-4, "тангент единичный: {len}");
            assert!((v[11] - 1.0).abs() < 1e-6, "v1 без TANG — знак +1");
        }
    }

    /// Файл v1 с блоком TANG [f32;3]: xyz читаются бит-в-бит, знак
    /// битангента читатель не знает и ставит +1.
    #[test]
    fn v1_tang_block_reads_without_handedness() {
        let cpu = cube();
        let tang3: Vec<[f32; 3]> = cpu.vertices.iter().map(|v| [v[8], v[9], v[10]]).collect();
        let packed: Vec<[f32; 5]> = cpu
            .vertices
            .iter()
            .map(|v| [v[0], v[1], v[2], v[6], v[7]])
            .collect();
        let nrms: Vec<[i16; 2]> = cpu
            .vertices
            .iter()
            .map(|v| oct_encode([v[3], v[4], v[5]]))
            .collect();
        let (center, radius, aabb_min, aabb_max) = compute_bounds(&cpu);
        let blocks = vec![
            prepare_block(BLOCK_VERT, pod_bytes(&packed)),
            prepare_block(BLOCK_NRM, pod_bytes(&nrms)),
            prepare_block(BLOCK_TANG, pod_bytes(&tang3)),
            prepare_block(BLOCK_IDXC, pod_bytes(&cpu.indices)),
        ];
        let mut w = BinWriter::new();
        w.u32(GEM_MAGIC);
        w.u32(FORMAT_VERSION_V1);
        w.u32(FLAG_QUANT_NRM);
        w.str("v1-tang");
        w.u32(cpu.vertices.len() as u32);
        w.u32(cpu.indices.len() as u32);
        w.f32s(&aabb_min);
        w.f32s(&aabb_max);
        w.f32s(&center);
        w.f32(radius);
        w.u32(blocks.len() as u32);
        write_blocks(&mut w, &blocks);
        let read = read_mesh_bytes(&w.out).unwrap();
        for (v, orig) in read.cpu.vertices.iter().zip(&cpu.vertices) {
            for i in 8..11 {
                assert_eq!(v[i].to_bits(), orig[i].to_bits(), "tan3 бит-в-бит");
            }
            assert!((v[11] - 1.0).abs() < 1e-6, "v1: знак +1");
        }
    }

    /// Раунд-трип v2: знак битангента (w) выживает. Процедурная плоскость
    /// левосторонняя в UV (v вдоль +Z при нормали +Y) — все её тангенты с
    /// w = −1, идеальная канарейка для TANG [f32;4].
    #[test]
    fn v2_round_trip_preserves_handedness() {
        let cpu = crate::mesh::plane();
        assert!(
            cpu.vertices.iter().all(|v| v[11] < 0.0),
            "плоскость левосторонняя: w = −1 у всех вершин"
        );
        let bytes = write_mesh_bytes("pl", &cpu, &[], None, None).unwrap();
        let read = read_mesh_bytes(&bytes).unwrap();
        assert_vertices_round_trip(&read.cpu.vertices, &cpu.vertices);
    }

    /// Квантованные нормали: обратное октэдральное декодирование даёт
    /// единичные нормали с ничтожной угловой ошибкой (этап 16e).
    #[test]
    fn oct_quantization_error_is_negligible() {
        for k in 0..720 {
            let phi = k as f32 * std::f32::consts::PI / 180.0;
            let theta = k as f32 * 0.017;
            let v = [
                phi.sin() * theta.cos(),
                theta.sin(),
                phi.cos() * theta.cos(),
            ];
            let d = oct_decode(oct_encode(v));
            let dot = v[0] * d[0] + v[1] * d[1] + v[2] * d[2];
            assert!(dot > 1.0 - 1e-5, "v {v:?} → {d:?}, dot={dot}");
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            assert!((len - 1.0).abs() < 1e-5, "длина {len}");
        }
        // Нулевая нормаль не даёт NaN — валидное значение.
        let d = oct_decode(oct_encode([0.0, 0.0, 0.0]));
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        assert!((len - 1.0).abs() < 1e-5);
    }

    /// Переменная ширина индексов (этап 16e): <256 вершин — u8,
    /// <65536 — u16, больше — u32; читатель разворачивает в u32.
    #[test]
    fn idx_width_is_picked_by_max_index() {
        let peek = |indices: &[u32]| {
            let vertices: Vec<[f32; 16]> = (0..=indices.iter().copied().max().unwrap_or(0)
                as usize)
                .map(|i| {
                    crate::mesh::with_color(
                        [i as f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                        crate::mesh::VERTEX_COLOR_WHITE,
                    )
                })
                .collect();
            let cpu = CpuMesh {
                vertices,
                indices: indices.to_vec(),
            };
            let bytes = write_mesh_bytes("m", &cpu, &[], None, None).unwrap();
            let read = read_mesh_bytes(&bytes).unwrap();
            assert_indices_bit_exact(&read.cpu.indices, &cpu.indices);
            bytes
        };
        // 4 индекса (макс 3) → u8: VERT(20·4)+NRM(4·4)+IDXC(4·1)+TRIS+хедер.
        let small = peek(&[0, 1, 2, 0, 2, 3]);
        // Тот же меш в legacy-раскладке занимал бы 32·4+16·4+6·4 —
        // квантованный файл с u8-индексами заметно меньше.
        let small_legacy_equiv = 4 * 32 + 4 * 16 + 6 * 4 + 128;
        assert!(
            small.len() < small_legacy_equiv,
            "{} vs {small_legacy_equiv}",
            small.len()
        );

        // Меш на 300 вершин (макс индекс 299) → u16.
        let mut indices = Vec::new();
        for i in 0..100u32 {
            indices.extend([i * 3, i * 3 + 1, i * 3 + 2]);
        }
        peek(&indices);

        // Меш на 70k вершин (макс индекс 69999) → u32.
        let mut big_indices = vec![0u32, 1, 2];
        big_indices.push(69999);
        big_indices.extend([0, 2, 69999]);
        let big = peek(&big_indices);
        assert!(big.len() > 69999 * 20 / 1000, "файл не пустой");

        // Прямая проверка ширины: читаем таблицу блоков из файла.
        let widths = |indices: &[u32]| -> u64 {
            let vertices: Vec<[f32; 16]> = (0..=indices.iter().copied().max().unwrap_or(0)
                as usize)
                .map(|i| {
                    crate::mesh::with_color(
                        [i as f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                        crate::mesh::VERTEX_COLOR_WHITE,
                    )
                })
                .collect();
            let cpu = CpuMesh {
                vertices,
                indices: indices.to_vec(),
            };
            let bytes = write_mesh_bytes("m", &cpu, &[], None, None).unwrap();
            let mut r = BinReader::new(&bytes);
            read_magic_and_version(&mut r, GEM_MAGIC, "gem", &[FORMAT_VERSION]).unwrap();
            let flags = r.u32().unwrap();
            if flags & FLAG_IDX8 != 0 {
                1
            } else if flags & FLAG_IDX16 != 0 {
                2
            } else {
                4
            }
        };
        assert_eq!(widths(&[0, 1, 2]), 1, "мелкий меш — u8");
        assert_eq!(widths(&big_indices), 4, "70k вершин — u32");
    }

    /// Блок TRIS: BVH читается из файла и рейкастит (этап 16f); у меша
    /// без треугольников блока и флага нет.
    #[test]
    fn bvh_block_round_trip() {
        let empty = CpuMesh {
            vertices: vec![],
            indices: vec![],
        };
        let bytes = write_mesh_bytes("empty", &empty, &[], None, None).unwrap();
        let read = read_mesh_bytes(&bytes).unwrap();
        assert!(read.bvh.is_none(), "пустой меш — без BVH");

        let cpu = test_mesh();
        let bytes = write_mesh_bytes("m", &cpu, &[], None, None).unwrap();
        let read = read_mesh_bytes(&bytes).unwrap();
        let bvh = read.bvh.expect("BVH запечён");
        let hit = bvh
            .raycast(&read.cpu, glam::Vec3::new(0.1, 3.0, 0.2), glam::Vec3::NEG_Y)
            .expect("хит");
        // Точка внутри footprint'а куба — верхняя грань куба (y=0.5).
        assert!((hit.t - 2.5).abs() < 1e-4, "t={}", hit.t);
    }

    /// Морф-таргеты (этап 16g): round-trip разреженных дельт и применение.
    #[test]
    fn morphs_round_trip_and_apply() {
        let cpu = test_mesh();
        let morphs = MorphTargets {
            names: vec!["спайк".into(), "спад".into()],
            deltas: vec![
                vec![(0, [0.0, 1.0, 0.0]), (2, [0.5, 0.0, 0.0])],
                vec![(0, [0.0, -2.0, 0.0])],
            ],
            normal_deltas: vec![vec![(0, [0.25, 0.0, 0.0])], vec![]],
            tangent_deltas: vec![vec![(0, [0.0, 0.5, 0.0])], vec![]],
        };
        let bytes = write_mesh_bytes("m", &cpu, &[], None, Some(&morphs)).unwrap();
        let read = read_mesh_bytes(&bytes).unwrap();
        let m = read.morphs.expect("морфы прочитаны");
        assert_eq!(m.names, morphs.names);
        assert_eq!(m.deltas, morphs.deltas);
        assert_eq!(m.normal_deltas, morphs.normal_deltas);
        assert_eq!(m.tangent_deltas, morphs.tangent_deltas);

        // Применение: вес 1 первого морфа поднимает вершину 0.
        let spiked = m.apply(&cpu, &[1.0, 0.0]);
        assert!((spiked.vertices[0][1] - (cpu.vertices[0][1] + 1.0)).abs() < 1e-6);
        assert!((spiked.vertices[0][3] - (cpu.vertices[0][3] + 0.25)).abs() < 1e-3);
        assert!((spiked.vertices[0][9] - (cpu.vertices[0][9] + 0.5)).abs() < 1e-3);
        assert_eq!(spiked.vertices[0][11], cpu.vertices[0][11]);
        // Веса короче списка — остальные нулевые; вершина 2 сдвинута.
        let both = m.apply(&cpu, &[0.5]);
        assert!((both.vertices[2][0] - (cpu.vertices[2][0] + 0.25)).abs() < 1e-6);
        assert!((both.vertices[0][1] - (cpu.vertices[0][1] + 0.5)).abs() < 1e-6);
    }

    /// Дельта морфа вне диапазона вершин отвергается на записи.
    #[test]
    fn morph_out_of_range_is_rejected() {
        let cpu = test_mesh();
        let morphs = MorphTargets {
            names: vec!["битый".into()],
            deltas: vec![vec![(999_999, [0.0, 1.0, 0.0])]],
            ..Default::default()
        };
        let err = write_mesh_bytes("m", &cpu, &[], None, Some(&morphs)).unwrap_err();
        assert!(err.contains("999999"), "{err}");
    }

    #[test]
    fn misaligned_skin_is_rejected() {
        let cpu = test_mesh();
        let joints = vec![[0u32; 4]; cpu.vertices.len() - 1];
        let weights = vec![[1.0f32; 4]; cpu.vertices.len()];
        let err = write_mesh_bytes(
            "m",
            &cpu,
            &[],
            Some(&GemSkinSource {
                joints: &joints,
                weights: &weights,
                skeleton_uid: 0,
                skeleton_path: "s.gesk".into(),
            }),
            None,
        )
        .unwrap_err();
        assert!(err.contains("не выровнены"), "{err}");
    }

    /// Большой однородный меш обязан сжаться: квантование нормалей, узкие
    /// индексы и LZ4 вместе дают файл вдвое меньше legacy-раскладки.
    #[test]
    fn big_mesh_lz4_blocks_shrink_file() {
        let vertices: Vec<[f32; 16]> = (0..8192)
            .map(|i| {
                crate::mesh::with_color(
                    [i as f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                    crate::mesh::VERTEX_COLOR_WHITE,
                )
            })
            .collect();
        let indices: Vec<u32> = (0..16384).map(|i| i % 8192).collect();
        let cpu = CpuMesh { vertices, indices };
        let bytes = write_mesh_bytes("big", &cpu, &[], None, None).unwrap();
        // Legacy: 32 Б/вершину + 4 Б/индекс; сейчас: 20+4 Б/вершину + 2 Б/индекс.
        let raw_size = 8192 * 32 + 16384 * 4 + 128;
        assert!(
            bytes.len() * 2 < raw_size,
            "файл {} Б не вдвое меньше сырых {raw_size} Б",
            bytes.len()
        );
        let read = read_mesh_bytes(&bytes).unwrap();
        assert_vertices_round_trip(&read.cpu.vertices, &cpu.vertices);
    }

    fn test_skeleton() -> Skeleton {
        Skeleton {
            name: "лис".into(),
            parents: vec![-1, 0, 0, 2],
            names: vec!["Root".into(), "Spine".into(), "Head".into(), "Ear".into()],
            rest_local: vec![
                LocalTransform {
                    t: Vec3::new(0.1, 2.0, -3.0),
                    r: Quat::from_rotation_y(0.3),
                    s: Vec3::new(1.0, 2.0, 0.5),
                },
                LocalTransform {
                    t: Vec3::new(1.0, 0.0, 0.0),
                    r: Quat::from_rotation_z(1.1),
                    s: Vec3::ONE,
                },
                LocalTransform::default(),
                LocalTransform {
                    t: Vec3::new(0.0, 0.5, 0.0),
                    r: Quat::from_rotation_x(-0.7),
                    s: Vec3::ONE,
                },
            ],
            inverse_binds: vec![
                Mat4::from_rotation_translation(
                    Quat::from_rotation_y(0.3),
                    Vec3::new(0.1, 2.0, -3.0),
                ),
                Mat4::IDENTITY,
                Mat4::from_scale(Vec3::splat(1.5)),
                Mat4::from_translation(Vec3::new(5.0, -5.0, 5.0)),
            ],
        }
    }

    fn test_clips() -> Vec<Clip> {
        vec![
            Clip {
                name: "walk".into(),
                root_motion: false,
                curves: Vec::new(),
                sync_group: None,
                duration: 1.5,
                events: vec![AnimEvent {
                    name: "шаг".into(),
                    t: 0.25,
                    t_end: 0.4,
                    custom: "footstep.wav".into(),
                }],
                channels: vec![
                    Channel {
                        joint: 0,
                        target: ChannelTarget::Translation,
                        interp: Interpolation::Linear,
                        times: vec![0.0, 0.5, 1.5],
                        values: ChannelValues::Vec3(vec![
                            Vec3::new(0.0, 0.1, 0.0),
                            Vec3::new(0.0, 0.2, 0.0),
                            Vec3::new(1.0, 0.1, 2.0),
                        ]),
                    },
                    Channel {
                        joint: 2,
                        target: ChannelTarget::Rotation,
                        interp: Interpolation::Step,
                        times: vec![0.0, 1.0],
                        values: ChannelValues::Quat(vec![
                            Quat::from_rotation_x(0.2),
                            Quat::from_rotation_z(-0.9),
                        ]),
                    },
                    Channel {
                        joint: 3,
                        target: ChannelTarget::Scale,
                        interp: Interpolation::Linear,
                        times: vec![0.0, 0.75],
                        values: ChannelValues::Vec3(vec![Vec3::ONE, Vec3::splat(2.0)]),
                    },
                    Channel {
                        // Морф-веса (51d): ключ — список весов всех морфов.
                        joint: 0,
                        target: ChannelTarget::MorphWeights,
                        interp: Interpolation::Linear,
                        times: vec![0.0, 0.5],
                        values: ChannelValues::Weights(vec![
                            vec![0.0, 0.25, -0.5],
                            vec![1.0, 0.5, 3.0],
                        ]),
                    },
                ],
            },
            Clip {
                name: "run".into(),
                duration: 3.25,
                channels: vec![],
                events: Vec::new(),
                root_motion: false,
                curves: Vec::new(),
                sync_group: None,
            },
        ]
    }

    /// Клипы переживают .gesk: скелет/события/Vec3 бит-в-бит, ротации — в
    /// допуске октэдрального SNORM16 (32e).
    #[test]
    fn skeleton_and_clips_round_trip_bit_exact() {
        let skel = test_skeleton();
        let clips = test_clips();
        let bytes = write_skeleton_bytes(&skel, &clips).unwrap();
        let (read_skel, read_clips) = read_skeleton_bytes(&bytes).unwrap();
        assert_eq!(read_skel.name, "лис");
        assert_eq!(read_skel.parents, skel.parents);
        assert_eq!(read_skel.names, skel.names);
        for (r, o) in read_skel.rest_local.iter().zip(&skel.rest_local) {
            for (a, b) in r.t.to_array().iter().zip(o.t.to_array()) {
                assert_eq!(a.to_bits(), b.to_bits());
            }
            for (a, b) in r.r.to_array().iter().zip(o.r.to_array()) {
                assert_eq!(a.to_bits(), b.to_bits());
            }
            for (a, b) in r.s.to_array().iter().zip(o.s.to_array()) {
                assert_eq!(a.to_bits(), b.to_bits());
            }
        }
        for (r, o) in read_skel.inverse_binds.iter().zip(&skel.inverse_binds) {
            for (a, b) in r.to_cols_array().iter().zip(o.to_cols_array()) {
                assert_eq!(a.to_bits(), b.to_bits());
            }
        }
        assert_eq!(read_clips.len(), clips.len());
        for (rc, oc) in read_clips.iter().zip(&clips) {
            assert_eq!(rc.name, oc.name);
            assert_eq!(rc.duration.to_bits(), oc.duration.to_bits());
            assert_eq!(rc.events, oc.events, "события клипа бит-в-бит");
            assert_eq!(rc.channels.len(), oc.channels.len());
            for (a, b) in rc.channels.iter().zip(&oc.channels) {
                assert_eq!(a.joint, b.joint);
                assert_eq!(a.target, b.target);
                assert_eq!(a.interp, b.interp);
                assert_eq!(a.times.len(), b.times.len());
                for (t1, t2) in a.times.iter().zip(&b.times) {
                    assert_eq!(t1.to_bits(), t2.to_bits());
                }
                match (&a.values, &b.values) {
                    (ChannelValues::Vec3(x), ChannelValues::Vec3(y)) => {
                        for (v1, v2) in x.iter().zip(y) {
                            for i in 0..3 {
                                assert_eq!(v1.to_array()[i].to_bits(), v2.to_array()[i].to_bits());
                            }
                        }
                    }
                    (ChannelValues::Quat(x), ChannelValues::Quat(y)) => {
                        // Ротации квантованы (32e): допускаем ~1e-3 рад
                        // между оригиналом и прочитанным.
                        for (v1, v2) in x.iter().zip(y) {
                            let ang = 2.0 * v1.dot(*v2).clamp(-1.0, 1.0).abs().acos();
                            assert!(ang < 1.5e-3, "кватернионы разошлись на {ang} рад");
                        }
                    }
                    (ChannelValues::Weights(x), ChannelValues::Weights(y)) => {
                        // Морф-веса (51d) идут фактическими битами f32.
                        for (k1, k2) in x.iter().zip(y) {
                            assert_eq!(k1.len(), k2.len());
                            for (w1, w2) in k1.iter().zip(k2) {
                                assert_eq!(w1.to_bits(), w2.to_bits());
                            }
                        }
                    }
                    _ => panic!("тип значений канала не совпал"),
                }
            }
        }
    }

    /// Октэдральный кодек кватернионов (32e): ошибка < 1.5e-3 рад на
    /// разрежённой сетке осей/углов; вырожденные случаи (θ=0, θ=π) точны
    /// по смыслу.
    #[test]
    fn quat_oct_codec_error_under_milliradian() {
        let mut max_err = 0.0f32;
        for ai in 0..7 {
            for aj in 0..7 {
                for ak in 0..7 {
                    let axis = Quat::from_xyzw(
                        ai as f32 / 3.0 - 1.0,
                        aj as f32 / 3.0 - 1.0,
                        ak as f32 / 3.0 - 1.0,
                        0.0,
                    );
                    let axis = if axis.length_squared() < 1e-4 {
                        continue;
                    } else {
                        axis.normalize()
                    };
                    for k in 0..8 {
                        let half = k as f32 / 8.0 * std::f32::consts::FRAC_PI_2;
                        let q = Quat::from_axis_angle(
                            glam::Vec3::new(axis.x, axis.y, axis.z),
                            2.0 * half,
                        );
                        let d = quat_oct_decode(quat_oct_encode(q));
                        let err = 2.0 * q.dot(d).clamp(-1.0, 1.0).abs().acos();
                        max_err = max_err.max(err);
                    }
                }
            }
        }
        assert!(max_err < 1.5e-3, "максимальная ошибка {max_err} рад");
        // θ = 0 — единичный кватернион независимо от оси.
        let d = quat_oct_decode(quat_oct_encode(Quat::IDENTITY));
        assert!(d.angle_between(Quat::IDENTITY) < 1e-4);
        // −q кодируется так же (полусфера w ≥ 0).
        assert_eq!(
            quat_oct_encode(Quat::from_rotation_y(1.0)),
            quat_oct_encode(-Quat::from_rotation_y(1.0))
        );
    }

    /// Флаги .gesk: квантованный файл читается, неизвестные биты — ошибка.
    #[test]
    fn gesk_flags_quant_known_unknown() {
        let bytes = write_skeleton_bytes(&test_skeleton(), &test_clips()).unwrap();
        let (_, clips, _, _, _, _) = read_skeleton_bytes_full(&bytes).unwrap();
        assert_eq!(clips.len(), 2);
        // Неизвестный бит (не FLAG_QUANT_CLIPS) — отказ.
        let mut bad = bytes.clone();
        bad[8] |= 0x40; // бит 6 при little-endian u32 flags (offset 8)
        assert!(read_skeleton_bytes_full(&bad).is_err());
    }

    /// Raw-писатель (32e): старый формат — флаги 0, ротации f32 бит-в-бит.
    #[test]
    fn gesk_raw_writer_keeps_f32() {
        let clips = test_clips();
        let bytes = write_skeleton_bytes_raw(&test_skeleton(), &clips).unwrap();
        // flags = 0 (смещение 8).
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 0);
        let (_, read_clips, _, _, _, _) = read_skeleton_bytes_full(&bytes).unwrap();
        for (rc, oc) in read_clips.iter().zip(&clips) {
            for (a, b) in rc.channels.iter().zip(&oc.channels) {
                match (&a.values, &b.values) {
                    (ChannelValues::Quat(x), ChannelValues::Quat(y)) => {
                        for (v1, v2) in x.iter().zip(y) {
                            assert_eq!(v1.w.to_bits(), v2.w.to_bits());
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Событие с битым индексом клипа — ошибка чтения, а не паника.
    #[test]
    fn events_invalid_clip_index_rejected() {
        let mut w = BinWriter::new();
        w.u32(1);
        w.u32(99);
        w.str("x");
        w.f32(0.0);
        w.f32(0.0);
        w.str("");
        let err = parse_events(&w.out, 2).unwrap_err();
        assert!(err.contains("клип 99"), "{err}");
    }

    /// Файл без блока EVNT (старые .gesk) читается — события пустые.
    #[test]
    fn skeleton_without_events_reads() {
        let skel = test_skeleton();
        let mut clips = test_clips();
        clips[0].events.clear();
        let bytes = write_skeleton_bytes(&skel, &clips).unwrap();
        let (_, read_clips) = read_skeleton_bytes(&bytes).unwrap();
        assert!(read_clips.iter().all(|c| c.events.is_empty()));
    }

    #[test]
    fn joint_overflow_is_rejected_on_write() {
        let skel = Skeleton {
            name: "гигант".into(),
            parents: (0..MAX_JOINTS as i32 + 1).map(|i| i - 1).collect(),
            names: (0..MAX_JOINTS + 1).map(|i| format!("j{i}")).collect(),
            rest_local: vec![LocalTransform::default(); MAX_JOINTS + 1],
            inverse_binds: vec![Mat4::IDENTITY; MAX_JOINTS + 1],
        };
        let err = write_skeleton_bytes(&skel, &[]).unwrap_err();
        assert!(err.contains("кап"), "{err}");
    }

    #[test]
    fn clip_channel_out_of_range_is_rejected() {
        let skel = test_skeleton();
        let clips = vec![Clip {
            name: "битый".into(),
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
            duration: 1.0,
            events: Vec::new(),
            channels: vec![Channel {
                joint: 9,
                target: ChannelTarget::Translation,
                interp: Interpolation::Linear,
                times: vec![0.0],
                values: ChannelValues::Vec3(vec![Vec3::ZERO]),
            }],
        }];
        let err = write_skeleton_bytes(&skel, &clips).unwrap_err();
        assert!(err.contains("джойнт 9"), "{err}");
    }

    #[test]
    fn wrong_magic_is_error() {
        let mut bytes = write_mesh_bytes("m", &test_mesh(), &[], None, None).unwrap();
        bytes[0..4].copy_from_slice(b"NOPE");
        let err = read_mesh_bytes(&bytes).unwrap_err();
        assert!(err.contains("магия"), "{err}");
        let err = read_skeleton_bytes(&bytes).unwrap_err();
        assert!(err.contains("магия"), "{err}");
    }

    #[test]
    fn unknown_version_is_error() {
        let mut bytes = write_mesh_bytes("m", &test_mesh(), &[], None, None).unwrap();
        // v1 и v2 принимаются — неизвестна только версия выше текущей.
        bytes[4..8].copy_from_slice(&3u32.to_le_bytes());
        let err = read_mesh_bytes(&bytes).unwrap_err();
        assert!(err.contains("версия 3"), "{err}");
    }

    #[test]
    fn truncated_file_is_error() {
        let bytes = write_mesh_bytes("m", &test_mesh(), &[], None, None).unwrap();
        let cut = &bytes[..bytes.len() / 2];
        assert!(read_mesh_bytes(cut).is_err(), "обрыв обязан ловиться");
        let skel = write_skeleton_bytes(&test_skeleton(), &test_clips()).unwrap();
        assert!(read_skeleton_bytes(&skel[..skel.len() / 2]).is_err());
    }

    /// Незнакомый блок в таблице пропускается (расширяемость внутри версии).
    #[test]
    fn unknown_block_is_skipped() {
        let cpu = test_mesh();
        // Legacy VERT: [f32;8] (pos+normal+uv), флаги 0.
        let legacy: Vec<[f32; 8]> = cpu
            .vertices
            .iter()
            .map(|v| [v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7]])
            .collect();
        let blocks = vec![
            prepare_block(BLOCK_VERT, pod_bytes(&legacy)),
            prepare_block(fourcc(b"XTND"), b"some future payload bytes"),
            prepare_block(BLOCK_IDXC, pod_bytes(&cpu.indices)),
        ];
        let mut w = BinWriter::new();
        w.u32(GEM_MAGIC);
        w.u32(FORMAT_VERSION);
        w.u32(0);
        w.str("m");
        w.u32(cpu.vertices.len() as u32);
        w.u32(cpu.indices.len() as u32);
        for _ in 0..10 {
            w.f32(0.0);
        }
        w.u32(blocks.len() as u32);
        write_blocks(&mut w, &blocks);
        let read = read_mesh_bytes(&w.out).unwrap();
        assert_vertices_round_trip(&read.cpu.vertices, &cpu.vertices);
        assert_indices_bit_exact(&read.cpu.indices, &cpu.indices);
    }

    /// Отсутствие обязательного блока — ошибка, а не паника.
    #[test]
    fn missing_required_block_is_error() {
        let cpu = test_mesh();
        let legacy: Vec<[f32; 8]> = cpu
            .vertices
            .iter()
            .map(|v| [v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7]])
            .collect();
        let blocks = vec![prepare_block(BLOCK_VERT, pod_bytes(&legacy))];
        let mut w = BinWriter::new();
        w.u32(GEM_MAGIC);
        w.u32(FORMAT_VERSION);
        w.u32(0);
        w.str("m");
        w.u32(cpu.vertices.len() as u32);
        w.u32(cpu.indices.len() as u32);
        for _ in 0..10 {
            w.f32(0.0);
        }
        w.u32(blocks.len() as u32);
        write_blocks(&mut w, &blocks);
        let err = read_mesh_bytes(&w.out).unwrap_err();
        assert!(err.contains("IDXC"), "{err}");
    }

    /// Гигантские counts из битого файла не приводят к гигантским аллокациям:
    /// сверка размеров payload отсекает их до Vec::with_capacity.
    #[test]
    fn absurd_counts_are_rejected() {
        let mut bytes = write_mesh_bytes("m", &test_mesh(), &[], None, None).unwrap();
        // vertex_count в header: magic+version+flags (12) + str (4+1).
        let vc_off = 4 + 4 + 4 + 4 + 1;
        let start = u32::from_le_bytes(bytes[vc_off..vc_off + 4].try_into().unwrap());
        assert_eq!(
            start as usize,
            test_mesh().vertices.len(),
            "смещение header'а"
        );
        bytes[vc_off..vc_off + 4].copy_from_slice(&(100_000_000u32).to_le_bytes());
        assert!(read_mesh_bytes(&bytes).is_err());
    }

    /// Дисковые обёртки: запись/чтение пары файлов .gem + .gesk.
    #[test]
    fn disk_round_trip_pair() {
        let dir = std::env::temp_dir().join(format!("ge_gem_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cpu = test_mesh();
        write_mesh(&dir.join("m.gem"), "m", &cpu, &[], None, None).unwrap();
        write_skeleton(&dir.join("m.gesk"), &test_skeleton(), &test_clips()).unwrap();
        let mesh = read_mesh(&dir.join("m.gem")).unwrap();
        assert_eq!(mesh.name, "m");
        let (skel, clips) = read_skeleton(&dir.join("m.gesk")).unwrap();
        assert_eq!(skel.name, "лис");
        assert_eq!(clips.len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// .gean (AN1): round-trip клипов с событиями/секциями/тегами/sync/
    /// кривыми; next-цепочка секций и локальные индексы сохраняются.
    #[test]
    fn anim_clip_set_round_trip() {
        let mut clips = test_clips();
        clips[1].root_motion = true;
        clips[1].sync_group = Some("ноги".into());
        clips[0].curves.push(AnimCurve {
            name: "хитбокс".into(),
            times: vec![0.0, 1.0],
            values: vec![0.0, 1.0],
        });
        let sections = vec![
            ClipSection {
                name: "удар".into(),
                clip: 1,
                start: 0.25,
                end: 1.0,
                next: Some(1),
            },
            ClipSection {
                name: "хвост".into(),
                clip: 0,
                start: 0.0,
                end: 0.5,
                next: None,
            },
        ];
        let tags = vec![vec!["attack".into()], Vec::new()];
        let bytes =
            write_anim_clip_bytes("набор", "лис", 4, &clips, &sections, &tags).expect("пишется");
        let set = read_anim_clip_bytes(&bytes).expect("читается");
        assert_eq!(set.name, "набор");
        assert_eq!(set.skeleton_name, "лис");
        assert_eq!(set.joint_count, 4);
        assert_eq!(set.sections, sections);
        assert_eq!(set.clip_tags, tags);
        assert_eq!(set.clips.len(), 2);
        assert!(set.clips[1].root_motion, "root motion из RMOT");
        assert_eq!(set.clips[1].sync_group.as_deref(), Some("ноги"));
        assert_eq!(set.clips[0].curves[0].name, "хитбокс");
        // Клип-каналы проходят так же, как в .gesk (обе книги — CLIP-код).
        let gesk = write_skeleton_bytes(&test_skeleton(), &clips).unwrap();
        let from_gesk = read_skeleton_bytes(&gesk).unwrap().1;
        assert_eq!(
            from_gesk.iter().map(|c| c.name.clone()).collect::<Vec<_>>(),
            set.clips.iter().map(|c| c.name.clone()).collect::<Vec<_>>()
        );
    }

    /// .gean отклоняет невалидную книгу: канал за пределами скелета, секция
    /// вне клипов, теги длиннее клипов, пустой список, чужая магия.
    #[test]
    fn anim_clip_set_rejects_invalid() {
        let clips = test_clips();
        // Канал в джойнт 4 из 4 — отказ.
        let mut bad = clips.clone();
        bad[0].channels[0].joint = 4;
        assert!(write_anim_clip_bytes("m", "лис", 4, &bad, &[], &[]).is_err());
        // Секция в клип 2 из 2 — отказ.
        let sections = vec![ClipSection {
            name: "s".into(),
            clip: 2,
            start: 0.0,
            end: 1.0,
            next: None,
        }];
        assert!(write_anim_clip_bytes("m", "лис", 4, &clips, &sections, &[]).is_err());
        // Теги длиннее списка клипов — отказ.
        let long_tags: Vec<Vec<String>> = vec![Vec::new(); 3];
        assert!(write_anim_clip_bytes("m", "лис", 4, &clips, &[], &long_tags).is_err());
        // Пустой набор смысла не несёт.
        assert!(write_anim_clip_bytes("m", "лис", 4, &[], &[], &[]).is_err());

        // Читатель: чужая магия — отказ; хвост joint_count за капом — отказ.
        let bytes = write_anim_clip_bytes("m", "лис", 4, &clips, &[], &[]).unwrap();
        let mut junk = bytes.clone();
        junk[0..4].copy_from_slice(b"GEXX");
        assert!(read_anim_clip_bytes(&junk).is_err());
        // header: magic+version+flags + str name + str skeleton_name.
        let joint_count_off = 4 + 4 + 4 + (4 + "m".len()) + (4 + "лис".len());
        let mut late = bytes.clone();
        late[joint_count_off..joint_count_off + 4].copy_from_slice(&(9_999u32).to_le_bytes());
        assert!(read_anim_clip_bytes(&late).is_err(), "joint_count кап");
    }

    /// Дисковый round-trip `.gean` рядом с `.gem`/`.gesk`.
    #[test]
    fn anim_clip_disk_round_trip() {
        let dir = std::env::temp_dir().join(format!("ge_gean_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hero.gean");
        write_anim_clip(
            &path,
            "hero",
            "лис",
            4,
            &test_clips(),
            &[],
            &[vec!["attack".into()], Vec::new()],
        )
        .unwrap();
        let set = read_anim_clip(&path).unwrap();
        assert_eq!(set.name, "hero");
        assert_eq!(set.skeleton_name, "лис");
        assert_eq!(set.clips.len(), 2);
        assert_eq!(set.clip_tags[0], vec!["attack".to_string()]);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// read_mesh_name (П5c): имя из header'а без чтения геометрии
    /// (кириллица и скин-флаг), битые файлы — ошибки.
    #[test]
    fn mesh_name_from_header() {
        let dir = std::env::temp_dir().join(format!("ge_gem_name_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hero.gem");
        write_mesh(&path, "Каток_01", &test_mesh(), &[], None, None).unwrap();
        assert_eq!(read_mesh_name(&path).unwrap(), "Каток_01", "имя header'а");

        // Битый: обрыв header'а, чужая магия.
        std::fs::write(&path, b"GE").unwrap();
        assert!(read_mesh_name(&path).is_err(), "обрыв header'а");
        let mut junk = b"XXXX".to_vec();
        junk.extend(std::iter::repeat_n(0u8, 8));
        junk.extend(1u32.to_le_bytes());
        junk.extend(b"m");
        std::fs::write(&path, &junk).unwrap();
        let err = read_mesh_name(&path).unwrap_err();
        assert!(err.contains("плохая магия"), "{err}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
