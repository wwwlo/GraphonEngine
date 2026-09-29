//! Нативные бинарные форматы геометрии: `.gem` (меш) и `.gesk`
//! (скелет + клипы анимации). Этап 16, образец — Unigine `ms15`/`sk10`
//! (developer.unigine.com, «Mesh File Formats»): little-endian, полезная
//! нагрузка LZ4-блобами, таблица блоков с оффсетами (задел под стриминг).
//!
//! Отличия от Unigine осознанные: рантайм GE ест [`CpuMesh`] с
//! интерливнутой вершиной `[f32; 8]` (pos.xyz, normal.xyz, uv.xy) и
//! индексами `u32`, поэтому v1 хранит РОВНО этот layout — загрузка это
//! LZ4-декомпрессия и побайтовая заливка в GPU-буфер без конверсии.
//! Квантование нормалей, переменная ширина индексов и прочие варианты —
//! будущие версии (поля version/flags на это заложены).
//!
//! # Формат .gem
//! ```text
//! u32  magic "GEM1"
//! u32  version = 1
//! u32  flags (бит0 = has_skin)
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
//! payloads: VERT ([f32;8]×vertex_count), IDXC (u32×index_count),
//!           SKNJ ([u32;4]×n) + SKNW ([f32;4]×n) — при has_skin
//! ```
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
    Channel, ChannelTarget, ChannelValues, Clip, Interpolation, LocalTransform, Skeleton, MAX_JOINTS,
};
use crate::mesh::{compute_bounds, CpuMesh};

const GEM_MAGIC: u32 = fourcc(b"GEM1");
const GESK_MAGIC: u32 = fourcc(b"GESK");
const FORMAT_VERSION: u32 = 1;
const FLAG_HAS_SKIN: u32 = 1 << 0;

const BLOCK_VERT: u32 = fourcc(b"VERT");
const BLOCK_IDXC: u32 = fourcc(b"IDXC");
const BLOCK_SKNJ: u32 = fourcc(b"SKNJ");
const BLOCK_SKNW: u32 = fourcc(b"SKNW");
const BLOCK_IBND: u32 = fourcc(b"IBND");
const BLOCK_CLIP: u32 = fourcc(b"CLIP");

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

/// Прочитанный `.gem`: геометрия + скин-части. Скелет/клипы грузятся
/// отдельно по `skeleton_path` ([`read_skeleton`]) — так их можно шарить
/// между мешами, как у Unigine `.skeleton`.
#[derive(Debug)]
pub struct GemMesh {
    pub name: String,
    pub cpu: CpuMesh,
    pub skin: Option<GemSkinParts>,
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
        PreparedBlock { fourcc, algo: ALGO_LZ4, uncompressed: payload.len() as u64, bytes: packed }
    } else {
        PreparedBlock { fourcc, algo: ALGO_RAW, uncompressed: payload.len() as u64, bytes: payload.to_vec() }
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

/// Пишет `.gem` в байты. `skin = None` — статичный меш.
pub fn write_mesh_bytes(
    name: &str,
    cpu: &CpuMesh,
    skin: Option<&GemSkinSource>,
) -> Result<Vec<u8>, String> {
    if name.len() > MAX_NAME {
        return Err(format!("gem: имя меша слишком длинное ({} Б)", name.len()));
    }
    let vertex_count = u32::try_from(cpu.vertices.len())
        .map_err(|_| format!("gem: слишком много вершин ({})", cpu.vertices.len()))?;
    let index_count = u32::try_from(cpu.indices.len())
        .map_err(|_| format!("gem: слишком много индексов ({})", cpu.indices.len()))?;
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
    let (center, radius, aabb_min, aabb_max) = compute_bounds(cpu);

    let mut blocks = vec![
        prepare_block(BLOCK_VERT, pod_bytes(&cpu.vertices)),
        prepare_block(BLOCK_IDXC, pod_bytes(&cpu.indices)),
    ];
    if let Some(s) = skin {
        blocks.push(prepare_block(BLOCK_SKNJ, pod_bytes(s.joints)));
        blocks.push(prepare_block(BLOCK_SKNW, pod_bytes(s.weights)));
    }

    let mut w = BinWriter::new();
    w.u32(GEM_MAGIC);
    w.u32(FORMAT_VERSION);
    w.u32(if skin.is_some() { FLAG_HAS_SKIN } else { 0 });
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

/// Пишет `.gem` на диск.
pub fn write_mesh(
    path: &Path,
    name: &str,
    cpu: &CpuMesh,
    skin: Option<&GemSkinSource>,
) -> Result<(), String> {
    let bytes = write_mesh_bytes(name, cpu, skin)?;
    std::fs::write(path, bytes)
        .map_err(|e| format!("gem: не удалось записать {}: {e}", path.display()))
}

fn target_code(t: ChannelTarget) -> u8 {
    match t {
        ChannelTarget::Translation => 0,
        ChannelTarget::Rotation => 1,
        ChannelTarget::Scale => 2,
    }
}

fn interp_code(i: Interpolation) -> u8 {
    match i {
        Interpolation::Step => 0,
        Interpolation::Linear => 1,
    }
}

fn clip_payload(clip: &Clip) -> Vec<u8> {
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
            ChannelValues::Quat(q) => {
                for x in q {
                    w.f32s(&x.to_array());
                }
            }
        }
    }
    w.out
}

/// Пишет `.gesk` (скелет + клипы) в байты.
pub fn write_skeleton_bytes(skel: &Skeleton, clips: &[Clip]) -> Result<Vec<u8>, String> {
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
        let payload = clip_payload(clip);
        blocks.push(prepare_block(BLOCK_CLIP, &payload));
    }

    let mut w = BinWriter::new();
    w.u32(GESK_MAGIC);
    w.u32(FORMAT_VERSION);
    w.u32(0);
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
    let bytes = write_skeleton_bytes(skel, clips)?;
    std::fs::write(path, bytes)
        .map_err(|e| format!("gem: не удалось записать {}: {e}", path.display()))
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
        String::from_utf8(self.take(len)?.to_vec())
            .map_err(|_| "gem: строка не UTF-8".to_string())
    }

    fn f32_vec(&mut self, n: usize) -> Result<Vec<f32>, String> {
        let bytes = self
            .take(n.checked_mul(4).ok_or("gem: слишком много значений")?)?;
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
            return Err(format!("gem: блок {} — неизвестный алгоритм {algo}", fourcc_name(fourcc)));
        }
        out.push(BlockEntry { fourcc, algo, offset, uncompressed, compressed });
    }
    Ok(out)
}

/// Распаковывает payload блока с валидацией адресов и размеров.
fn block_bytes(data: &[u8], e: &BlockEntry) -> Result<Vec<u8>, String> {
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
    let raw = &data[e.offset as usize..end as usize];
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
        _ => decompress(raw, e.uncompressed as usize).map_err(|err| {
            format!("gem: LZ4-ошибка в блоке {}: {err}", fourcc_name(e.fourcc))
        }),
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

fn read_magic_and_version(r: &mut BinReader, expected: u32, what: &str) -> Result<(), String> {
    let magic = r.u32()?;
    if magic != expected {
        return Err(format!("{what}: плохая магия {:?}", fourcc_name(magic)));
    }
    let version = r.u32()?;
    if version != FORMAT_VERSION {
        return Err(format!("{what}: неподдерживаемая версия {version}"));
    }
    Ok(())
}

/// Читает `.gem` из байтов.
pub fn read_mesh_bytes(data: &[u8]) -> Result<GemMesh, String> {
    let mut r = BinReader::new(data);
    read_magic_and_version(&mut r, GEM_MAGIC, "gem")?;
    let flags = r.u32()?;
    if flags & !FLAG_HAS_SKIN != 0 {
        return Err(format!("gem: неизвестные флаги {flags:#x}"));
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

    let block_count = r.u32()?;
    let table = read_block_table(&mut r, block_count)?;

    let vert = block_bytes(data, unique_block(&table, BLOCK_VERT)?)?;
    expect_len(BLOCK_VERT, vert.len(), vertex_count as u64 * 32)?;
    let vertices: Vec<[f32; 8]> = vert
        .chunks_exact(32)
        .map(|c| {
            let mut v = [0f32; 8];
            for (i, b) in c.chunks_exact(4).enumerate() {
                v[i] = f32::from_le_bytes(b.try_into().unwrap());
            }
            v
        })
        .collect();

    let idx = block_bytes(data, unique_block(&table, BLOCK_IDXC)?)?;
    expect_len(BLOCK_IDXC, idx.len(), index_count as u64 * 4)?;
    let indices: Vec<u32> = idx
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect();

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
        Some(GemSkinParts { joints, weights, skeleton_uid: uid, skeleton_path: path })
    } else {
        None
    };

    Ok(GemMesh { name, cpu: CpuMesh { vertices, indices }, skin })
}

/// Читает `.gem` с диска.
pub fn read_mesh(path: &Path) -> Result<GemMesh, String> {
    let data =
        std::fs::read(path).map_err(|e| format!("gem: не удалось прочитать {}: {e}", path.display()))?;
    read_mesh_bytes(&data).map_err(|e| format!("{}: {e}", path.display()))
}

fn target_of(code: u8) -> Result<ChannelTarget, String> {
    match code {
        0 => Ok(ChannelTarget::Translation),
        1 => Ok(ChannelTarget::Rotation),
        2 => Ok(ChannelTarget::Scale),
        _ => Err(format!("gem: канал клипа — неизвестная цель {code}")),
    }
}

fn interp_of(code: u8) -> Result<Interpolation, String> {
    match code {
        0 => Ok(Interpolation::Step),
        1 => Ok(Interpolation::Linear),
        _ => Err(format!("gem: канал клипа — неизвестная интерполяция {code}")),
    }
}

fn parse_clip(payload: &[u8], joint_count: u32) -> Result<Clip, String> {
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
            ChannelTarget::Rotation => {
                let flat = r.f32_vec(count * 4)?;
                ChannelValues::Quat(
                    flat.chunks_exact(4).map(|c| Quat::from_array(c.try_into().unwrap())).collect(),
                )
            }
            _ => {
                let flat = r.f32_vec(count * 3)?;
                ChannelValues::Vec3(
                    flat.chunks_exact(3).map(|c| Vec3::from_array(c.try_into().unwrap())).collect(),
                )
            }
        };
        channels.push(Channel { joint, target, interp, times, values });
    }
    Ok(Clip { name, duration, channels })
}

/// Читает `.gesk` из байтов: скелет + клипы.
pub fn read_skeleton_bytes(data: &[u8]) -> Result<(Skeleton, Vec<Clip>), String> {
    let mut r = BinReader::new(data);
    read_magic_and_version(&mut r, GESK_MAGIC, "gesk")?;
    let flags = r.u32()?;
    if flags != 0 {
        return Err(format!("gesk: неизвестные флаги {flags:#x}"));
    }
    let name = r.str()?;
    let joint_count = r.u32()?;
    if joint_count as usize > MAX_JOINTS {
        return Err(format!(
            "gesk: {joint_count} джойнтов, кап {MAX_JOINTS}"
        ));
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

    let clip_entries: Vec<&BlockEntry> =
        table.iter().filter(|e| e.fourcc == BLOCK_CLIP).collect();
    if clip_entries.len() != clip_count as usize {
        return Err(format!(
            "gesk: в таблице {} клипов, в заголовке {clip_count}",
            clip_entries.len()
        ));
    }
    let mut clips = Vec::with_capacity(clip_entries.len());
    for e in clip_entries {
        clips.push(parse_clip(&block_bytes(data, e)?, joint_count)?);
    }

    Ok((Skeleton { name, parents, names, rest_local, inverse_binds }, clips))
}

/// Читает `.gesk` с диска.
pub fn read_skeleton(path: &Path) -> Result<(Skeleton, Vec<Clip>), String> {
    let data = std::fs::read(path)
        .map_err(|e| format!("gem: не удалось прочитать {}: {e}", path.display()))?;
    read_skeleton_bytes(&data).map_err(|e| format!("{}: {e}", path.display()))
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

    fn assert_vertices_bit_exact(a: &[[f32; 8]], b: &[[f32; 8]]) {
        assert_eq!(a.len(), b.len());
        for (v, w) in a.iter().zip(b) {
            for i in 0..8 {
                assert_eq!(v[i].to_bits(), w[i].to_bits(), "вершина {v:?} vs {w:?}");
            }
        }
    }

    fn assert_indices_bit_exact(a: &[u32], b: &[u32]) {
        assert_eq!(a, b);
    }

    #[test]
    fn mesh_round_trip_bit_exact() {
        let cpu = test_mesh();
        let bytes = write_mesh_bytes("тест-меш", &cpu, None).unwrap();
        let read = read_mesh_bytes(&bytes).unwrap();
        assert_eq!(read.name, "тест-меш");
        assert!(read.skin.is_none());
        assert_vertices_bit_exact(&read.cpu.vertices, &cpu.vertices);
        assert_indices_bit_exact(&read.cpu.indices, &cpu.indices);
    }

    #[test]
    fn skinned_mesh_round_trip_bit_exact() {
        let cpu = test_mesh();
        let n = cpu.vertices.len();
        let joints: Vec<[u32; 4]> = (0..n).map(|i| [i as u32 % 7, 1, 2, 3]).collect();
        let weights: Vec<[f32; 4]> =
            (0..n).map(|i| [0.5, 0.25, 0.125, i as f32 / 4096.0]).collect();
        let skin = GemSkinSource {
            joints: &joints,
            weights: &weights,
            skeleton_uid: 77,
            skeleton_path: "fox.gesk".into(),
        };
        let bytes = write_mesh_bytes("fox1", &cpu, Some(&skin)).unwrap();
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
        assert_vertices_bit_exact(&read.cpu.vertices, &cpu.vertices);
    }

    #[test]
    fn misaligned_skin_is_rejected() {
        let cpu = test_mesh();
        let joints = vec![[0u32; 4]; cpu.vertices.len() - 1];
        let weights = vec![[1.0f32; 4]; cpu.vertices.len()];
        let err = write_mesh_bytes(
            "m",
            &cpu,
            Some(&GemSkinSource {
                joints: &joints,
                weights: &weights,
                skeleton_uid: 0,
                skeleton_path: "s.gesk".into(),
            }),
        )
        .unwrap_err();
        assert!(err.contains("не выровнены"), "{err}");
    }

    /// Большой однородный меш обязан сжаться: LZ4-блоки реально используются.
    #[test]
    fn big_mesh_lz4_blocks_shrink_file() {
        let vertices: Vec<[f32; 8]> = (0..8192).map(|i| [i as f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]).collect();
        let indices: Vec<u32> = (0..16384).map(|i| i % 8192).collect();
        let cpu = CpuMesh { vertices, indices };
        let bytes = write_mesh_bytes("big", &cpu, None).unwrap();
        let raw_size = 8192 * 32 + 16384 * 4 + 128;
        assert!(bytes.len() < raw_size, "файл {} Б не меньше сырых {raw_size} Б", bytes.len());
        let read = read_mesh_bytes(&bytes).unwrap();
        assert_vertices_bit_exact(&read.cpu.vertices, &cpu.vertices);
    }

    fn test_skeleton() -> Skeleton {
        Skeleton {
            name: "лис".into(),
            parents: vec![-1, 0, 0, 2],
            names: vec!["Root".into(), "Spine".into(), "Head".into(), "Ear".into()],
            rest_local: vec![
                LocalTransform { t: Vec3::new(0.1, 2.0, -3.0), r: Quat::from_rotation_y(0.3), s: Vec3::new(1.0, 2.0, 0.5) },
                LocalTransform { t: Vec3::new(1.0, 0.0, 0.0), r: Quat::from_rotation_z(1.1), s: Vec3::ONE },
                LocalTransform::default(),
                LocalTransform { t: Vec3::new(0.0, 0.5, 0.0), r: Quat::from_rotation_x(-0.7), s: Vec3::ONE },
            ],
            inverse_binds: vec![
                Mat4::from_rotation_translation(Quat::from_rotation_y(0.3), Vec3::new(0.1, 2.0, -3.0)),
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
                duration: 1.5,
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
                ],
            },
            Clip { name: "run".into(), duration: 3.25, channels: vec![] },
        ]
    }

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
                        for (v1, v2) in x.iter().zip(y) {
                            for i in 0..4 {
                                assert_eq!(v1.to_array()[i].to_bits(), v2.to_array()[i].to_bits());
                            }
                        }
                    }
                    _ => panic!("тип значений канала не совпал"),
                }
            }
        }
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
            duration: 1.0,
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
        let mut bytes = write_mesh_bytes("m", &test_mesh(), None).unwrap();
        bytes[0..4].copy_from_slice(b"NOPE");
        let err = read_mesh_bytes(&bytes).unwrap_err();
        assert!(err.contains("магия"), "{err}");
        let err = read_skeleton_bytes(&bytes).unwrap_err();
        assert!(err.contains("магия"), "{err}");
    }

    #[test]
    fn unknown_version_is_error() {
        let mut bytes = write_mesh_bytes("m", &test_mesh(), None).unwrap();
        bytes[4..8].copy_from_slice(&2u32.to_le_bytes());
        let err = read_mesh_bytes(&bytes).unwrap_err();
        assert!(err.contains("версия 2"), "{err}");
    }

    #[test]
    fn truncated_file_is_error() {
        let bytes = write_mesh_bytes("m", &test_mesh(), None).unwrap();
        let cut = &bytes[..bytes.len() / 2];
        assert!(read_mesh_bytes(cut).is_err(), "обрыв обязан ловиться");
        let skel = write_skeleton_bytes(&test_skeleton(), &test_clips()).unwrap();
        assert!(read_skeleton_bytes(&skel[..skel.len() / 2]).is_err());
    }

    /// Незнакомый блок в таблице пропускается (расширяемость внутри версии).
    #[test]
    fn unknown_block_is_skipped() {
        let cpu = test_mesh();
        let blocks = vec![
            prepare_block(BLOCK_VERT, pod_bytes(&cpu.vertices)),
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
        assert_vertices_bit_exact(&read.cpu.vertices, &cpu.vertices);
        assert_indices_bit_exact(&read.cpu.indices, &cpu.indices);
    }

    /// Отсутствие обязательного блока — ошибка, а не паника.
    #[test]
    fn missing_required_block_is_error() {
        let cpu = test_mesh();
        let blocks = vec![prepare_block(BLOCK_VERT, pod_bytes(&cpu.vertices))];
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
        let mut bytes = write_mesh_bytes("m", &test_mesh(), None).unwrap();
        // vertex_count в header: magic+version+flags (12) + str (4+1).
        let vc_off = 4 + 4 + 4 + 4 + 1;
        let start = u32::from_le_bytes(bytes[vc_off..vc_off + 4].try_into().unwrap());
        assert_eq!(start as usize, test_mesh().vertices.len(), "смещение header'а");
        bytes[vc_off..vc_off + 4].copy_from_slice(&(100_000_000u32).to_le_bytes());
        assert!(read_mesh_bytes(&bytes).is_err());
    }

    /// Дисковые обёртки: запись/чтение пары файлов .gem + .gesk.
    #[test]
    fn disk_round_trip_pair() {
        let dir = std::env::temp_dir().join(format!("ge_gem_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cpu = test_mesh();
        write_mesh(&dir.join("m.gem"), "m", &cpu, None).unwrap();
        write_skeleton(&dir.join("m.gesk"), &test_skeleton(), &test_clips()).unwrap();
        let mesh = read_mesh(&dir.join("m.gem")).unwrap();
        assert_eq!(mesh.name, "m");
        let (skel, clips) = read_skeleton(&dir.join("m.gesk")).unwrap();
        assert_eq!(skel.name, "лис");
        assert_eq!(clips.len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }
}
