//! Реестр идентификаторов ассетов (этап 14a) — аналог Godot: у каждого
//! файла ассета есть стабильный 64-битный uid; сцены ссылаются на ассеты
//! парой «uid + путь». Источник истины — sidecar-файл `<файл>.meta`
//! (YAML: uid + тип) рядом с ассетом, в git он попадает вместе с ассетом.
//! Переименование/перемещение файла не ломает ссылки: uid переживает,
//! устаревший путь в сцене — лишь фолбэк с предупреждением.
//!
//! [`AssetRegistry`] — rebuildable-кэш в памяти: скан дерева assets/ на
//! старте и после импорта (аналог guids.db Unigine, только без бинарного
//! файла — дерево маленькое; бинарный кэш появится, когда скан станет
//! заметным).
//!
//! uid — splitmix64 от наносекунд времени, счётчика и pid: сцене таких id
//! нужно немного, коллизии на практике невозможны (загрузчик сцены всё
//! равно ребиндит дубли).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Корень ассетов на диске (единая точка с Content Browser).
pub const ASSETS_ROOT: &str = "assets";

/// Тип ассета в .meta (диагностика и будущие фильтры; резолв не смотрит).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum MetaKind {
    Mesh,
    Texture,
    Scene,
    Prefab,
    Sound,
}

/// Тип ассета по расширению имени (None — не ассет, .meta не заводим).
/// Служебные .meta сами мимо этой функции: расширение «meta».
pub fn meta_kind_of(file_name: &str) -> Option<MetaKind> {
    let ext = Path::new(file_name)
        .extension()?
        .to_str()?
        .to_ascii_lowercase();
    match ext.as_str() {
        "gltf" | "glb" | "blend" => Some(MetaKind::Mesh),
        "png" => Some(MetaKind::Texture),
        "ges" => Some(MetaKind::Scene),
        "gesp" => Some(MetaKind::Prefab),
        "wav" => Some(MetaKind::Sound),
        _ => None,
    }
}

/// Путь sidecar-файла: `meshes/x.glb` → `meshes/x.glb.meta`.
pub fn meta_path_of(file: &Path) -> PathBuf {
    let mut s = file.as_os_str().to_owned();
    s.push(".meta");
    PathBuf::from(s)
}

/// Содержимое .meta. Незнакомые поля при разборе пропускаются — формат
/// расширяем вперёд.
#[derive(Serialize, Deserialize)]
struct MetaFile {
    uid: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<MetaKind>,
}

/// Новый uid: splitmix64-финализатор над (время ^ счётчик ^ pid).
pub fn new_uid() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let seed = t
        ^ n.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(32)
        ^ ((std::process::id() as u64) << 32);
    let z = (seed ^ (seed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    let z = z ^ (z >> 31);
    if z == 0 { 1 } else { z }
}

/// Чтение uid из .meta (None — файла нет или он битый).
fn read_uid(file: &Path) -> Option<u64> {
    let text = fs::read_to_string(meta_path_of(file)).ok()?;
    let meta: MetaFile = serde_yaml_ng::from_str(&text).ok()?;
    (meta.uid != 0).then_some(meta.uid)
}

/// Гарантировать .meta для файла: прочитать существующий или сгенерировать
/// и записать новый. None — файл исчез/запись не удалась (не фатально:
/// ассет живёт по пути, uid просто не выдаётся).
pub fn ensure_uid(file: &Path, kind: MetaKind) -> Option<u64> {
    if let Some(uid) = read_uid(file) {
        return Some(uid);
    }
    let uid = new_uid();
    let body = serde_yaml_ng::to_string(&MetaFile { uid, kind: Some(kind) }).ok()?;
    fs::write(meta_path_of(file), body).ok()?;
    Some(uid)
}

/// Реестр uid ↔ путь (относительно корня ассетов, с «/»).
#[derive(Default, Clone, Debug)]
pub struct AssetRegistry {
    by_uid: HashMap<u64, String>,
    by_path: HashMap<String, u64>,
}

impl AssetRegistry {
    /// Пустой реестр (тесты): резолв по uid не срабатывает, работает
    /// фолбэк на путь.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Скан дерева корня: .meta читаются, недостающие — генерируются
    /// (backfill старых ассетов, как .uid-файлы Godot). Корня нет — пусто.
    pub fn scan(root: &Path) -> Self {
        let mut reg = Self::default();
        reg.rescan(root);
        reg
    }

    /// Свежий скан с записью недостающих .meta (после импорта/переименований).
    pub fn rescan(&mut self, root: &Path) {
        self.by_uid.clear();
        self.by_path.clear();
        if !root.is_dir() {
            return;
        }
        self.walk(root, root);
    }

    fn walk(&mut self, root: &Path, dir: &Path) {
        let Ok(read) = fs::read_dir(dir) else { return };
        for e in read.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let path = e.path();
            if ft.is_dir() {
                self.walk(root, &path);
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some(kind) = meta_kind_of(name) else { continue };
            let Some(uid) = ensure_uid(&path, kind) else { continue };
            let rel = match path.strip_prefix(root) {
                Ok(p) => p.to_string_lossy().replace('\\', "/"),
                Err(_) => continue,
            };
            self.by_uid.insert(uid, rel.clone());
            self.by_path.insert(rel, uid);
        }
    }

    /// Путь ассета по uid (None — не найден).
    pub fn path_of(&self, uid: u64) -> Option<&str> {
        self.by_uid.get(&uid).map(String::as_str)
    }

    /// uid ассета по пути относительно корня (None — не найден).
    pub fn uid_of(&self, rel: &str) -> Option<u64> {
        self.by_path.get(rel).copied()
    }

    pub fn len(&self) -> usize {
        self.by_uid.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_uid.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("graphon_ids_{}_{tag}", std::process::id()));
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

    /// ensure_uid выдаёт стабильный uid: повторный вызов читает тот же
    /// .meta, а не генерирует новый.
    #[test]
    fn ensure_uid_is_stable() {
        let t = TempDir::new("stable");
        let file = t.0.join("crate.glb");
        std::fs::write(&file, b"x").unwrap();
        let a = ensure_uid(&file, MetaKind::Mesh).expect("uid выдан");
        let b = ensure_uid(&file, MetaKind::Mesh).expect("uid прочитан");
        assert_eq!(a, b, "второй вызов читает тот же uid");
        assert_ne!(a, 0);
        assert!(meta_path_of(&file).is_file(), ".meta записан рядом");
    }

    /// Битый .meta не роняет ensure_uid — генерируется новый.
    #[test]
    fn broken_meta_is_regenerated() {
        let t = TempDir::new("broken");
        let file = t.0.join("crate.png");
        std::fs::write(&file, b"x").unwrap();
        std::fs::write(meta_path_of(&file), "{ не yaml").unwrap();
        let uid = ensure_uid(&file, MetaKind::Texture).expect("uid после битого meta");
        assert_ne!(uid, 0);
        assert_eq!(ensure_uid(&file, MetaKind::Texture), Some(uid));
    }

    /// Скан собирает карту uid→путь с «/»-разделителями и отдаёт обе
    /// стороны (path_of/uid_of).
    #[test]
    fn scan_maps_uids_to_root_relative_paths() {
        let t = TempDir::new("scan");
        std::fs::create_dir_all(t.0.join("meshes")).unwrap();
        let glb = t.0.join("meshes/crate.glb");
        let png = t.0.join("crate.png");
        std::fs::write(&glb, b"x").unwrap();
        std::fs::write(&png, b"x").unwrap();

        let reg = AssetRegistry::scan(&t.0);
        assert_eq!(reg.len(), 2, "два ассета, .meta не считается");
        let glb_uid = reg.uid_of("meshes/crate.glb").expect("glb в реестре");
        assert_eq!(reg.path_of(glb_uid), Some("meshes/crate.glb"));
        assert_ne!(reg.uid_of("crate.png"), Some(glb_uid), "у ассетов свои uid");

        // Второй скан стабилен: те же uid (читаются из записанных .meta).
        let reg2 = AssetRegistry::scan(&t.0);
        assert_eq!(reg2.uid_of("meshes/crate.glb"), Some(glb_uid));
    }

    /// new_uid: тысяча вызовов — тысяча разных значений, нуля не бывает.
    #[test]
    fn new_uid_never_repeats_or_zero() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1000 {
            let uid = new_uid();
            assert_ne!(uid, 0);
            assert!(seen.insert(uid), "дубль uid в быстрой последовательности");
        }
    }

    /// Не-ассетные расширения мимо meta_kind_of (включая сами .meta).
    #[test]
    fn meta_kind_by_extension() {
        assert_eq!(meta_kind_of("x.glb"), Some(MetaKind::Mesh));
        assert_eq!(meta_kind_of("X.BLEND"), Some(MetaKind::Mesh));
        assert_eq!(meta_kind_of("scene.ges"), Some(MetaKind::Scene));
        assert_eq!(meta_kind_of("box.gesp"), Some(MetaKind::Prefab));
        assert_eq!(meta_kind_of("x.png"), Some(MetaKind::Texture));
        assert_eq!(meta_kind_of("x.wav"), Some(MetaKind::Sound));
        assert_eq!(meta_kind_of("x.glb.meta"), None, "sidecar не ассет");
        assert_eq!(meta_kind_of("x.bin"), None);
    }
}
