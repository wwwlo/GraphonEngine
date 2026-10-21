//! Sidecar-покраска вершин (П5a): пользовательские цвета `[f32;4]` (RGBA,
//! линейные), которые конвертер .gem накладывает ПОВЕРХ COLOR_0 из source —
//! сборка = glTF + покраска. Реимпорт source по хэшу покраску не теряет:
//! sidecar — ПОЛЬЗОВАТЕЛЬСКИЕ данные, не derived-кэш. Правка sidecar
//! устаревает runtime-конверсию: отпечаток sidecar хранится в .meta
//! (см. `RuntimeInfo.paint`).
//!
//! # Формат файла `<source>.paint`
//!
//! ```text
//! u32  magic "PNT1"
//! u32  version = 1
//! u32  flags — v1: 0 (биты 5+ зарезервированы, незнакомые = ошибка)
//! u32  mesh_count
//! × (str mesh_name,                      — меш source (ключ ссылки #имя)
//!    u32 level_count,                    — уровни 0..n, LOD0 первым
//!    × u32 vertex_count,                 — по числу вершин уровня
//!    × уровень: u8 algo (0=raw, 1=lz4), u8[3] pad, u32 payload_len, payload
//!      ([f32;4]×vertex_count тем же байтовым видом, что COLV .gem))
//! ```
//!
//! Валидация как у .gem: magic/version/флаги строго, counts против размеров
//! файла (битый файл — `Option::None`, не panic), кап размера блока. Имена
//! мешей и уровни, которых в source нет, никуда не деваются — кисть (П5c)
//! пишет полную историю покраски, конвертер берёт только свои уровни.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use lz4_flex::{compress, decompress};

use crate::hash::fnv1a;

const PAINT_MAGIC: u32 = fourcc(b"PNT1");
const PAINT_VERSION: u32 = 1;
const PAINT_KNOWN_FLAGS: u32 = 0;
const ALGO_RAW: u8 = 0;
const ALGO_LZ4: u8 = 1;

/// Реальное число мешей в source на порядки меньше; верхняя граница — от
/// битого файла, читающего мусорные counts.
const MAX_MESHES: u32 = 256;
/// Кап уровней — как MAX_MESH_LODS (49a): приёмного кода больше не бывает.
const MAX_LEVELS: u32 = 4;
/// Верхняя граница блока цветов (байт) — как MAX_BLOCK_BYTES .gem.
const MAX_LEVEL_BYTES: u64 = 1 << 31;
const COLOR_ENTRY_BYTES: u64 = 16;

const fn fourcc(s: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*s)
}

fn fourcc_name(v: u32) -> String {
    String::from_utf8_lossy(&v.to_le_bytes()).into_owned()
}

/// `&[T]` → `&[u8]` для POD-срезов (`[f32; 4]`-массивы), тот же приём, что
/// `pod_bytes` в gem.rs.
fn pod_bytes<T>(data: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data)) }
}

/// Покраска source: имя меша → цвета по уровням (уровень 0 = LOD0).
/// BTreeMap держит каноничный порядок имён — файл не флапает в git.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaintSet {
    meshes: BTreeMap<String, Vec<Vec<[f32; 4]>>>,
}

impl PaintSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.meshes.is_empty()
    }

    /// Цвета уровней меша (уровень 0 — LOD0); None — меш не красился.
    pub fn levels_of(&self, mesh_name: &str) -> Option<&Vec<Vec<[f32; 4]>>> {
        self.meshes.get(mesh_name)
    }

    /// Записать уровни покраски меша (замена целиком).
    pub fn set_levels(&mut self, mesh_name: &str, levels: Vec<Vec<[f32; 4]>>) {
        self.meshes.insert(mesh_name.to_string(), levels);
    }

    /// Записать ОДИН уровень меша (П5c, кисть пишет полную историю своего
    /// уровня). Прочие уровни сохраняются — конвертер берёт только свои,
    /// чужие уровни не должны пропадать под мазком уровня 0. level == длине
    /// списка — добавить в конец; дальше — false (уровни хранятся подряд,
    /// дыры недопустимы).
    pub fn set_level(&mut self, mesh_name: &str, level: usize, colors: Vec<[f32; 4]>) -> bool {
        let levels = self.meshes.entry(mesh_name.to_string()).or_default();
        match level {
            l if l == levels.len() => {
                levels.push(colors);
                true
            }
            l if l < levels.len() => {
                levels[l] = colors;
                true
            }
            _ => false,
        }
    }
}

/// Путь sidecar-покраски: полное имя source + `.paint`
/// (`hero.glb` → `hero.glb.paint`, `hero.gem` → `hero.gem.paint`).
pub fn paint_sidecar_path(source: &Path) -> PathBuf {
    let mut s = source.as_os_str().to_owned();
    s.push(".paint");
    PathBuf::from(s)
}

/// Имя source-файла у sidecar `x.paint` (`hero.gem.paint` → `hero.gem`);
/// None — это не sidecar покраски.
pub fn source_file_name_of(file_name: &str) -> Option<&str> {
    file_name
        .strip_suffix(".paint")
        .filter(|stem| !stem.is_empty())
}

/// Отпечаток содержимого sidecar (fnv1a байт); None — sidecar нет или
/// не читается. Сверяется с записанным в .meta для свежести конверсии.
pub fn paint_fingerprint(source: &Path) -> Option<u64> {
    let bytes = std::fs::read(paint_sidecar_path(source)).ok()?;
    Some(fnv1a(&bytes))
}

/// Читает sidecar source: None — файла нет (тихий путь конверсии без
/// покраски); битый файл — warn и None (покраска не роняет конверсию).
pub fn read_paint_sidecar(source: &Path) -> Option<PaintSet> {
    let path = paint_sidecar_path(source);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(_) => return None, // файла нет — тихий случай
    };
    match parse_paint_bytes(&bytes, &path) {
        Ok(set) => Some(set),
        Err(e) => {
            log::warn!("paint: {} — sidecar не прочитан: {e}", path.display());
            None
        }
    }
}

fn parse_paint_bytes(bytes: &[u8], path: &Path) -> Result<PaintSet, String> {
    let mut r = Reader { data: bytes, at: 0 };
    let bad = |what: &str| format!("paint: {what}");
    let magic = r.u32().map_err(|e| bad(&e))?;
    if magic != PAINT_MAGIC {
        return Err(format!(
            "paint: магия {} вместо {}",
            fourcc_name(magic),
            fourcc_name(PAINT_MAGIC)
        ));
    }
    let version = r.u32().map_err(|e| bad(&e))?;
    if version != PAINT_VERSION {
        return Err(format!("paint: версия {version}"));
    }
    let flags = r.u32().map_err(|e| bad(&e))?;
    if flags & !PAINT_KNOWN_FLAGS != 0 {
        return Err(format!("paint: неизвестные флаги {flags:#x}"));
    }
    let mesh_count = r.u32().map_err(|e| bad(&e))?;
    if mesh_count > MAX_MESHES {
        return Err(format!("paint: мешей {mesh_count} больше {MAX_MESHES}"));
    }
    let mut set = PaintSet::new();
    for _ in 0..mesh_count {
        let name = r.string().map_err(|e| bad(&e))?;
        let level_count = r.u32().map_err(|e| bad(&e))?;
        if level_count == 0 || level_count > MAX_LEVELS {
            return Err(format!(
                "paint: {level_count} уровней — вне 1..={MAX_LEVELS}"
            ));
        }
        let mut counts: Vec<usize> = Vec::with_capacity(level_count as usize);
        for _ in 0..level_count {
            let count = r.u32().map_err(|e| bad(&e))?;
            let byte_len = count as u64 * COLOR_ENTRY_BYTES;
            if byte_len > MAX_LEVEL_BYTES {
                return Err(format!("paint: блок уровня {byte_len} Б больше капа"));
            }
            counts.push(count as usize);
        }
        let mut levels = Vec::with_capacity(level_count as usize);
        for (level, &count) in counts.iter().enumerate() {
            levels.push(read_level(&mut r, count).map_err(|e| {
                format!(
                    "paint: {} меш «{name}» уровень {level}: {e}",
                    path.display()
                )
            })?);
        }
        set.set_levels(&name, levels);
    }
    Ok(set)
}

fn read_level(r: &mut Reader, count: usize) -> Result<Vec<[f32; 4]>, String> {
    let algo = r
        .u8()
        .map_err(|_| "paint: обрыв заголовка уровня".to_string())?;
    r.skip(3)
        .map_err(|_| "paint: обрыв pad уровня".to_string())?;
    let payload_len = r
        .u32()
        .map_err(|_| "paint: обрыв длины уровня".to_string())? as usize;
    let payload = r
        .take(payload_len)
        .map_err(|_| "paint: обрыв payload уровня".to_string())?;
    let unpacked = match algo {
        ALGO_RAW => payload.to_vec(),
        ALGO_LZ4 => decompress(payload, count * COLOR_ENTRY_BYTES as usize)
            .map_err(|e| format!("paint: LZ4 уровня ({payload_len} Б): {e}"))?,
        _ => return Err(format!("paint: алгоритм {algo}")),
    };
    if unpacked.len() as u64 != count as u64 * COLOR_ENTRY_BYTES {
        return Err(format!(
            "paint: {} байт вместо {}×16",
            unpacked.len(),
            count
        ));
    }
    Ok(unpacked
        .chunks_exact(COLOR_ENTRY_BYTES as usize)
        .map(|b| {
            let f = |s: &[u8]| f32::from_le_bytes([s[0], s[1], s[2], s[3]]);
            [f(&b[0..4]), f(&b[4..8]), f(&b[8..12]), f(&b[12..16])]
        })
        .collect())
}

/// Пишет sidecar на диск (кисть П5c, тесты). Ошибка — контекстом пути.
pub fn write_paint_sidecar(path: &Path, set: &PaintSet) -> Result<(), String> {
    let bytes = write_paint_bytes(set)?;
    std::fs::write(path, bytes)
        .map_err(|e| format!("paint: не удалось записать {}: {e}", path.display()))
}

fn write_paint_bytes(set: &PaintSet) -> Result<Vec<u8>, String> {
    if set.meshes.len() > MAX_MESHES as usize {
        return Err(format!(
            "paint: мешей {} больше {MAX_MESHES}",
            set.meshes.len()
        ));
    }
    let mut w = Writer::new();
    w.u32(PAINT_MAGIC);
    w.u32(PAINT_VERSION);
    w.u32(PAINT_KNOWN_FLAGS);
    w.u32(set.meshes.len() as u32);
    for (name, levels) in &set.meshes {
        if levels.is_empty() || levels.len() > MAX_LEVELS as usize {
            return Err(format!(
                "paint: у меша «{name}» {} уровней — вне 1..={MAX_LEVELS}",
                levels.len()
            ));
        }
        w.string(name);
        w.u32(levels.len() as u32);
        for level in levels {
            w.u32(level.len() as u32);
        }
        for level in levels {
            write_level(&mut w, level);
        }
    }
    Ok(w.out)
}

fn write_level(w: &mut Writer, colors: &[[f32; 4]]) {
    let payload = pod_bytes(colors);
    let packed = compress(payload);
    if packed.len() < payload.len() {
        w.u8(ALGO_LZ4);
        w.pad3();
        w.u32(packed.len() as u32);
        w.bytes(&packed);
    } else {
        w.u8(ALGO_RAW);
        w.pad3();
        w.u32(payload.len() as u32);
        w.bytes(payload);
    }
}

/// Наложить цвета одного уровня на вершины (каналы цвета [11..15],
/// [`crate::mesh::VERTEX_COLOR_WHITE`] как фон source). false — длины
/// разошлись (sidecar от другой геометрии) — вызывающий пишет warn.
pub fn apply_paint_level(colors: &[[f32; 4]], vertices: &mut [[f32; 15]]) -> bool {
    if colors.len() != vertices.len() {
        return false;
    }
    for (c, v) in colors.iter().zip(vertices.iter_mut()) {
        v[11..15].copy_from_slice(c);
    }
    true
}

// ---------------------------------------------------------------------------
// Мини-ридер/райтер little-endian (зеркало BinWriter в gem.rs)
// ---------------------------------------------------------------------------

struct Writer {
    out: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Writer { out: Vec::new() }
    }

    fn bytes(&mut self, data: &[u8]) {
        self.out.extend_from_slice(data);
    }

    fn u8(&mut self, v: u8) {
        self.out.push(v);
    }

    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }

    fn string(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.bytes(s.as_bytes());
    }

    fn pad3(&mut self) {
        self.bytes(&[0u8; 3]);
    }
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .at
            .checked_add(len)
            .ok_or_else(|| "paint: длина разошлась".to_string())?;
        if end > self.data.len() {
            return Err(format!(
                "paint: обрыв файла ({} из {len} байт)",
                self.data.len() - self.at
            ));
        }
        let chunk = &self.data[self.at..end];
        self.at = end;
        Ok(chunk)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn string(&mut self) -> Result<String, String> {
        let len = self.u32()? as usize;
        if len > 64 * 1024 {
            return Err(format!("paint: имя {len} Б больше 64 КБ"));
        }
        let raw = self.take(len)?;
        String::from_utf8(raw.to_vec()).map_err(|_| "paint: имя не UTF-8".to_string())
    }

    fn skip(&mut self, len: usize) -> Result<(), String> {
        self.take(len).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{with_color, CpuMesh, VERTEX_COLOR_WHITE};
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let p =
                std::env::temp_dir().join(format!("graphon_paint_{}_{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn quad() -> CpuMesh {
        let indices = vec![0u32, 1, 2, 0, 2, 3];
        let vertices: Vec<[f32; 15]> = indices
            .iter()
            .copied()
            .max()
            .map(|n| {
                (0..=n)
                    .map(|i| {
                        with_color(
                            [i as f32, 0.5, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                            VERTEX_COLOR_WHITE,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        CpuMesh { vertices, indices }
    }

    /// Sidecar round-trip бит-в-бит: имена/уровни/цвета неизменны; LZ4
    /// выбирается только при выигрыше (большой одинаковый уровень — lz4,
    /// малый — raw). Писатель каноничен: перезапись тем же набором
    /// даёт тот же файл.
    #[test]
    fn sidecar_round_trip() {
        let t = TempDir::new("round");
        let path = t.0.join("hero.gem.paint");
        let mut set = PaintSet::new();
        set.set_levels(
            "Покрашенный",
            vec![vec![[0.2, 0.4, 0.6, 1.0], [1.0, 0.0, 0.0, 0.5]]],
        );
        set.set_levels(
            "Выжимается",
            vec![
                vec![VERTEX_COLOR_WHITE; 2048],
                vec![[0.0, 0.0, 1.0, 1.0]; 16],
            ],
        );
        write_paint_sidecar(&path, &set).expect("пишется");

        let read = read_paint_sidecar(&t.0.join("hero.gem")).expect("читается");
        assert_eq!(read, set, "round-trip бит-в-бит");

        let first = std::fs::read(&path).unwrap();
        write_paint_sidecar(&path, &set).unwrap();
        assert_eq!(first, std::fs::read(&path).unwrap(), "писатель каноничный");
    }

    /// Чтение sidecar по source — путь `<source>.paint` рядом; файл нет —
    /// тихий None.
    #[test]
    fn sidecar_path_and_miss() {
        assert_eq!(
            paint_sidecar_path(Path::new("meshes/hero.glb")).to_str(),
            Some("meshes/hero.glb.paint")
        );
        assert_eq!(
            paint_sidecar_path(Path::new("meshes/hero.gem")).to_str(),
            Some("meshes/hero.gem.paint"),
            "план: имя.gem.paint рядом с .gem"
        );

        let t = TempDir::new("miss");
        let source = t.0.join("hero.gem");
        assert!(read_paint_sidecar(&source).is_none(), "файла нет — None");
        assert!(
            paint_fingerprint(&source).is_none(),
            "хэша файла нет — None"
        );
    }

    /// Битый sidecar — None (не паника): короткий файл, чужая магия,
    /// неизвестные флаги, мусорные counts, битый LZ4.
    #[test]
    fn broken_sidecar_is_none() {
        let t = TempDir::new("broken");
        let cases: [(&str, Vec<u8>); 5] = [
            ("короткий", b"PNT".to_vec()),
            ("чужая магия", vec![0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]),
            (
                "флаги",
                [
                    b"PNT1" as &[u8],
                    &1u32.to_le_bytes(),
                    &0x80u32.to_le_bytes(),
                ]
                .concat(),
            ),
            // Мешей больше капа (MAX+1).
            (
                "counts",
                [
                    b"PNT1" as &[u8],
                    &1u32.to_le_bytes(),
                    &0u32.to_le_bytes(),
                    &(MAX_MESHES + 1).to_le_bytes(),
                ]
                .concat(),
            ),
            // Уровней 0 — вне 1..=4.
            (
                "уровней нет",
                [
                    b"PNT1" as &[u8],
                    &1u32.to_le_bytes(),
                    &0u32.to_le_bytes(),
                    &1u32.to_le_bytes(),
                    &1u32.to_le_bytes(), // имя len
                    b"m" as &[u8],       // имя
                    &0u32.to_le_bytes(), // уровней нет
                ]
                .concat(),
            ),
        ];
        for (tag, bytes) in cases {
            let source = t.0.join(format!("{tag}.glb"));
            std::fs::write(paint_sidecar_path(&source), &bytes).unwrap();
            assert!(
                read_paint_sidecar(&source).is_none(),
                "case {tag}: битый sidecar должен быть None"
            );
        }
    }

    /// set_level (П5c): замена уровня на месте, добавление в конец, чужие
    /// уровни не трогаются; за пределами подряд — false.
    #[test]
    fn set_level_replaces_and_preserves() {
        let mut set = PaintSet::new();
        assert!(
            set.set_level("hero", 0, vec![[1.0, 0.0, 0.0, 1.0]; 2]),
            "первый уровень"
        );
        let lod1 = vec![[0.0, 1.0, 0.0, 1.0]; 4];
        assert!(set.set_level("hero", 1, lod1.clone()), "второй уровень");

        // Замена уровня 0 — уровень 1 цел.
        let new0 = vec![[0.0, 0.0, 1.0, 1.0]; 2];
        assert!(set.set_level("hero", 0, new0.clone()));
        let levels = set.levels_of("hero").unwrap();
        assert_eq!(levels.len(), 2);
        assert_eq!(levels[0], new0);
        assert_eq!(levels[1], lod1);

        // Дыра (уровень 3 при двух) — false, ничего не пишется.
        assert!(!set.set_level("hero", 3, vec![]));
        assert_eq!(set.levels_of("hero").unwrap().len(), 2);

        // Новый меш через set_level тоже ложится (entry-or-default).
        assert!(set.set_level("второй", 0, vec![[1.0, 1.0, 0.0, 1.0]]));
        assert_eq!(set.levels_of("второй").unwrap().len(), 1);
    }

    /// Наложение: длины совпали — цвета в [11..15], геометрия не тронута;
    /// разошлись — false и вершины не меняются.
    #[test]
    fn apply_paint_level_checks_lengths() {
        let mut cpu = quad();
        let colors = vec![[0.1, 0.2, 0.3, 0.4], [0.5, 0.6, 0.7, 0.8]];
        assert!(
            !apply_paint_level(&colors, &mut cpu.vertices),
            "2 цвета на 4 вершины"
        );
        for v in &cpu.vertices {
            assert_eq!(&v[11..15], &VERTEX_COLOR_WHITE, "вершины не тронуты");
        }

        let mut colors = vec![[0.1f32, 0.2, 0.3, 0.4]; cpu.vertices.len()];
        colors[2][1] = 0.9;
        assert!(apply_paint_level(&colors, &mut cpu.vertices));
        for (c, v) in colors.iter().zip(&cpu.vertices) {
            assert_eq!(&v[11..15], c);
        }
    }

    /// Отпечаток: содержимое различает файлы (правка sidecar устаревает
    /// конверсию), удаление даёт None.
    #[test]
    fn fingerprint_follows_content() {
        let t = TempDir::new("fp");
        let source = t.0.join("hero.gem");
        let sidecar = paint_sidecar_path(&source);

        let mut set = PaintSet::new();
        set.set_levels("hero", vec![vec![[1.0, 0.0, 0.0, 1.0]; 3]]);
        write_paint_sidecar(&sidecar, &set).unwrap();
        let has = paint_fingerprint(&source).expect("файл есть");

        std::fs::write(&sidecar, b"not a valid sidecar").unwrap();
        let second = paint_fingerprint(&source).expect("файл есть");
        assert_ne!(has, second, "правка sidecar различима");

        std::fs::remove_file(&sidecar).unwrap();
        assert!(paint_fingerprint(&source).is_none());
    }

    /// Имя source у sidecar: точный суффикс, пустота не засчитывается.
    #[test]
    fn source_file_name_parse() {
        assert_eq!(source_file_name_of("hero.gem.paint"), Some("hero.gem"));
        assert_eq!(source_file_name_of("hero.glb.paint"), Some("hero.glb"));
        assert_eq!(source_file_name_of(".paint"), None, "пустое имя source");
        assert_eq!(source_file_name_of("hero.gem"), None);
        assert_eq!(source_file_name_of("paint"), None);
    }
}
