//! Ассет-база данных (этап 15a) — ядро ассет-системы в духе Unigine:
//! у каждого ассета есть запись с отпечатком содержимого (хэш/размер/mtime
//! в `.meta`, см. [`crate::asset_ids`]); скан сверяет файлы с записями и
//! собирает список «изменившихся со прошлого раза» (stale) — по нему
//! стартовая проверка и вотчер знают, что реимпортировать. Реестр uid
//! ([`crate::asset_ids::AssetRegistry`]) остаётся отдельным — он про
//! идентичность ссылок, база — про свежесть контента.

use std::collections::HashMap;
use std::path::Path;

use crate::asset_ids::{asset_scan_metadata, refresh_meta, ImportSettings, MetaKind, RUNTIMES_DIR};

/// Запись об ассете: идентичность (uid, путь, тип) + отпечаток контента.
#[derive(Clone, Debug)]
pub struct AssetEntry {
    pub uid: u64,
    /// Путь относительно корня ассетов, с «/».
    pub rel: String,
    pub kind: MetaKind,
    pub hash: u64,
    pub size: u64,
    /// Секунды mtime на момент последней сверки.
    pub mtime: u64,
    pub settings: Option<ImportSettings>,
    /// Хэш source на момент последней конверсии (только .blend).
    pub runtime_hash: Option<u64>,
}

/// База ассетов: записи по uid и по пути + изменившиеся со прошлого скана.
/// Rebuildable (как реестр): источник истины — сами `.meta`-файлы.
#[derive(Default, Clone, Debug)]
pub struct AssetDatabase {
    pub by_uid: HashMap<u64, AssetEntry>,
    pub by_rel: HashMap<String, u64>,
    /// uid ассетов, чьё содержимое изменилось относительно записанного
    /// хэша (внешняя правка на диске). Заполняется сканом и `refresh_one`.
    pub stale: Vec<u64>,
}

impl AssetDatabase {
    /// Скан дерева корня: обновляет `.meta` (backfill отпечатков), строит
    /// записи и список stale. Корня нет — пустая база.
    pub fn scan(root: &Path) -> Self {
        let mut db = Self::default();
        if root.is_dir() {
            db.walk(root, root);
        }
        db
    }

    fn walk(&mut self, root: &Path, dir: &Path) {
        if !asset_scan_metadata(dir).is_some_and(|meta| meta.is_dir()) {
            return;
        }
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        for e in read.flatten() {
            let Some(name) = e.file_name().into_string().ok() else {
                continue;
            };
            let path = e.path();
            let Some(meta) = asset_scan_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                if name == RUNTIMES_DIR {
                    continue;
                }
                self.walk(root, &path);
                continue;
            }
            let Some(kind) = crate::asset_ids::meta_kind_of(&name) else {
                continue;
            };
            let Some(refreshed) = refresh_meta(&path, kind) else {
                continue;
            };
            let rel = match path.strip_prefix(root) {
                Ok(p) => p.to_string_lossy().replace('\\', "/"),
                Err(_) => continue,
            };
            let uid = refreshed.record.uid;
            if refreshed.hash_changed && !self.stale.contains(&uid) {
                self.stale.push(uid);
            }
            let record = refreshed.record;
            self.by_uid.insert(
                uid,
                AssetEntry {
                    uid,
                    rel: rel.clone(),
                    kind: record.kind.unwrap_or(kind),
                    hash: record.hash.unwrap_or(0),
                    size: record.size.unwrap_or(0),
                    mtime: record.mtime.unwrap_or(0),
                    settings: record.settings,
                    runtime_hash: record.runtime_hash,
                },
            );
            self.by_rel.insert(rel, uid);
        }
    }

    /// Запись по пути относительно корня.
    pub fn entry_of_rel(&self, rel: &str) -> Option<&AssetEntry> {
        self.by_uid.get(self.by_rel.get(rel)?)
    }

    /// Обновление одной записи (вотчер: файл изменился). Возвращает
    /// `hash_changed` — контент отличается от записанного. Ассет не
    /// классифицируется или не читается — None (запись не тронута).
    pub fn refresh_one(&mut self, root: &Path, rel: &str) -> Option<bool> {
        let path = root.join(rel);
        let kind = crate::asset_ids::meta_kind_of(
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default(),
        )?;
        let refreshed = refresh_meta(&path, kind)?;
        let record = refreshed.record;
        let uid = record.uid;
        self.stale.retain(|&u| u != uid);
        if refreshed.hash_changed {
            self.stale.push(uid);
        }
        self.by_uid.insert(
            uid,
            AssetEntry {
                uid,
                rel: rel.to_string(),
                kind: record.kind.unwrap_or(kind),
                hash: record.hash.unwrap_or(0),
                size: record.size.unwrap_or(0),
                mtime: record.mtime.unwrap_or(0),
                settings: record.settings,
                runtime_hash: record.runtime_hash,
            },
        );
        self.by_rel.insert(rel.to_string(), uid);
        Some(refreshed.hash_changed)
    }

    /// Удаление записи (вотчер: файл удалён).
    pub fn remove_rel(&mut self, rel: &str) {
        if let Some(uid) = self.by_rel.remove(rel) {
            self.by_uid.remove(&uid);
            self.stale.retain(|&u| u != uid);
        }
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
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("graphon_db_{}_{tag}", std::process::id()));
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

    /// Скан индексирует дерево и ловит внешнюю правку вторым сканом:
    /// первый скан (индексирование) stale не ставит.
    #[test]
    fn scan_indexes_then_detects_change() {
        let t = TempDir::new("stale");
        std::fs::create_dir_all(t.0.join("meshes")).unwrap();
        let glb = t.0.join("meshes/crate.glb");
        std::fs::write(&glb, b"v1").unwrap();

        let db = AssetDatabase::scan(&t.0);
        assert_eq!(db.len(), 1);
        assert!(db.stale.is_empty(), "первое индексирование — не правка");
        let uid = db.by_rel["meshes/crate.glb"];
        let entry = db.entry_of_rel("meshes/crate.glb").expect("запись");
        assert_eq!(entry.hash, crate::asset_ids::fnv1a(b"v1"));
        assert_eq!(entry.kind, MetaKind::Mesh);

        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&glb, b"v2").unwrap();
        let db2 = AssetDatabase::scan(&t.0);
        assert_eq!(db2.stale, vec![uid], "правка поймана сканом");
        assert_eq!(
            db2.entry_of_rel("meshes/crate.glb").unwrap().hash,
            crate::asset_ids::fnv1a(b"v2")
        );
    }

    /// refresh_one обновляет одну запись и ведёт список stale точечно;
    /// remove_rel чистит обе карты.
    #[test]
    fn refresh_one_and_remove() {
        let t = TempDir::new("one");
        let a = t.0.join("a.png");
        let b = t.0.join("b.png");
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        let mut db = AssetDatabase::scan(&t.0);
        assert_eq!(db.len(), 2);

        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&a, b"a2").unwrap();
        let changed = db.refresh_one(&t.0, "a.png").expect("refresh");
        assert!(changed);
        let uid_a = db.by_rel["a.png"];
        assert_eq!(db.stale, vec![uid_a], "только правленый в stale");

        db.remove_rel("b.png");
        assert_eq!(db.len(), 1);
        assert!(db.entry_of_rel("b.png").is_none());
    }

    /// refresh_one неизвестного/неклассифицируемого пути — None.
    #[test]
    fn refresh_one_unknown_is_none() {
        let t = TempDir::new("unknown");
        std::fs::write(t.0.join("notes.txt"), b"x").unwrap();
        let mut db = AssetDatabase::scan(&t.0);
        assert_eq!(db.len(), 0);
        assert_eq!(db.refresh_one(&t.0, "notes.txt"), None);
        assert_eq!(db.refresh_one(&t.0, "нет.png"), None);
    }
}

#[cfg(test)]
mod probe_tests {
    use super::*;

    /// Диагноз «комбобокс неба пуст»: скан реального репо-ассета индексирует
    /// .exr в by_rel (классификация + .meta-бэкфилл работают).
    #[test]
    fn scan_indexes_repo_exr() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let db = AssetDatabase::scan(&root);
        let hits: Vec<&String> = db
            .by_rel
            .keys()
            .filter(|r| {
                let l = r.to_ascii_lowercase();
                l.ends_with(".exr") || l.ends_with(".hdr")
            })
            .collect();
        assert!(
            hits.iter().any(|r| r.ends_with("blau_river_4k.exr")),
            "скан не индексировал blau_river_4k.exr; HDRI-файлы в базе: {hits:?}"
        );
    }
}
