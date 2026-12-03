//! Монтирование loose-модов поверх базового дерева `assets/` (аналог
//! Bethesda/STALKER): мод — папка `<exe>/mods/<id>/assets`, файлы с тем же
//! rel-путём переопределяют базу, последний мод в порядке загрузки побеждает.
//!
//! Слой намеренно не трогает формат ассетов и `.meta`: он лишь отвечает,
//! какой физический файл читать по rel-пути. Реестр uid объединяется
//! отдельно (`AssetRegistry::merge_uids`), чтобы ссылки по uid продолжали
//! работать при override с новым uid.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

/// Один смонтированный мод. `root` — уже каталог `assets` мода.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModMount {
    pub id: String,
    pub root: PathBuf,
}

/// Переопределение rel-пути: `winner` — мод, `overridden` — база или
/// предыдущий мод.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountConflict {
    pub rel: String,
    pub winner: String,
    pub overridden: String,
}

/// Отчёт сборки таблицы: сколько файлов смонтировано, конфликты и
/// предупреждения (пустой/отсутствующий корень мода и т.п.).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MountReport {
    pub files: usize,
    pub conflicts: Vec<MountConflict>,
    pub warnings: Vec<String>,
}

/// Таблица монтирования. Строится один раз на процесс, дальше только
/// читается; `winners` содержит только файлы модов, база — fallback.
#[derive(Clone, Debug)]
pub struct AssetMounts {
    base: PathBuf,
    mods: Vec<ModMount>,
    winners: HashMap<String, PathBuf>,
}

impl AssetMounts {
    /// Построить таблицу. `base` — корень базовых ассетов (в плеере
    /// `<exe>/data/assets`), `mods` — в порядке загрузки, последний
    /// побеждает. Отсутствующий корень мода пропускается с предупреждением.
    pub fn build(base: &Path, mods: &[ModMount]) -> (Self, MountReport) {
        let base = absolute(base);
        let mut winners: HashMap<String, PathBuf> = HashMap::new();
        let mut report = MountReport::default();
        for mount in mods {
            let root = absolute(&mount.root);
            if !root.is_dir() {
                report.warnings.push(format!(
                    "мод «{}»: нет каталога {}",
                    mount.id,
                    root.display()
                ));
                continue;
            }
            walk_files(&root, &root, &mut |rel, path| {
                if let Some(prev) = winners.insert(rel.clone(), path.to_path_buf()) {
                    report.conflicts.push(MountConflict {
                        rel: rel.clone(),
                        winner: mount.id.clone(),
                        overridden: mod_of_path(&prev, mods).unwrap_or_else(|| "base".into()),
                    });
                } else if base.join(&rel).is_file() {
                    report.conflicts.push(MountConflict {
                        rel: rel.clone(),
                        winner: mount.id.clone(),
                        overridden: "base".into(),
                    });
                }
                report.files += 1;
            });
        }
        (
            Self {
                base,
                mods: mods.to_vec(),
                winners,
            },
            report,
        )
    }

    /// Корень базовых ассетов (абсолютный).
    pub fn base(&self) -> &Path {
        &self.base
    }

    /// Смонтированные моды в порядке загрузки.
    pub fn mods(&self) -> &[ModMount] {
        &self.mods
    }

    /// Найти существующий файл: победитель мода, затем база, затем путь
    /// как задан (CWD/абсолютный — для тестов и явных путей).
    pub fn resolve(&self, path: &str) -> Option<PathBuf> {
        let p = Path::new(path);
        if p.is_absolute() {
            return p.is_file().then(|| p.to_path_buf());
        }
        if let Some(rel) = normalize_rel(path) {
            if let Some(winner) = self.winners.get(&rel) {
                return Some(winner.clone());
            }
            let base = self.base.join(&rel);
            if base.is_file() {
                return Some(base);
            }
        }
        // Путь вне дерева ассетов (например, тестовая фикстура от CWD):
        // сохраняем прежнее поведение resolve_asset_path.
        p.is_file().then(|| p.to_path_buf())
    }

    /// Разрешить rel в путь без проверки существования: победитель мода,
    /// иначе `<base>/<rel>`. None — путь абсолютный или небезопасный.
    pub fn resolve_rel(&self, rel: &str) -> Option<PathBuf> {
        let rel = normalize_rel(rel)?;
        Some(
            self.winners
                .get(&rel)
                .cloned()
                .unwrap_or_else(|| self.base.join(rel)),
        )
    }

    /// Есть ли rel среди файлов модов (для диагностики).
    pub fn is_mod_file(&self, rel: &str) -> bool {
        normalize_rel(rel).is_some_and(|r| self.winners.contains_key(&r))
    }
}

/// Нормализовать путь к rel-виду: прямые слэши, без `assets/`, без
/// абсолютных путей и `..`. None — путь нельзя монтировать.
pub fn normalize_rel(path: &str) -> Option<String> {
    let s = path.replace('\\', "/");
    let s = s.strip_prefix("./").unwrap_or(&s);
    let s = s.strip_prefix("assets/").unwrap_or(s);
    if s.is_empty() || s.starts_with('/') {
        return None;
    }
    // Windows drive letter и UNC уже отсечены absolute-проверкой выше, но
    // `C:foo` не absolute для Path — отсекаем отдельно.
    if s.as_bytes().get(1) == Some(&b':') {
        return None;
    }
    let mut parts = Vec::new();
    for part in s.split('/') {
        match part {
            "" | "." => continue,
            ".." => return None,
            _ => parts.push(part),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

static MOUNTS: RwLock<Option<Arc<AssetMounts>>> = RwLock::new(None);

fn lock() -> std::sync::RwLockReadGuard<'static, Option<Arc<AssetMounts>>> {
    MOUNTS.read().unwrap_or_else(|e| e.into_inner())
}

/// Установить готовую таблицу на процесс.
pub fn install(table: AssetMounts) {
    *MOUNTS.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(table));
}

/// Построить и установить таблицу (удобно для смоуков).
pub fn init(base: &Path, mods: &[ModMount]) -> MountReport {
    let (table, report) = AssetMounts::build(base, mods);
    install(table);
    report
}

/// Активная таблица или None (редактор без модов, старые тесты).
pub fn active() -> Option<Arc<AssetMounts>> {
    lock().clone()
}

pub fn is_active() -> bool {
    lock().is_some()
}

/// Сбросить таблицу (плеер без модов, тесты).
pub fn reset() {
    *MOUNTS.write().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Существующий файл по пути: победитель мода, база, затем путь как задан.
pub fn resolve_asset(path: &str) -> Option<PathBuf> {
    active()?.resolve(path)
}

/// rel → путь без проверки существования (победитель мода или база).
pub fn resolve_rel(rel: &str) -> Option<PathBuf> {
    active()?.resolve_rel(rel)
}

fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

fn walk_files(root: &Path, dir: &Path, f: &mut impl FnMut(String, &Path)) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        let path = entry.path();
        if ft.is_dir() {
            walk_files(root, &path, f);
        } else if ft.is_file() {
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let rel = rel.to_string_lossy().replace('\\', "/");
            if !rel.is_empty() {
                f(rel, &path);
            }
        }
    }
}

fn mod_of_path(path: &Path, mods: &[ModMount]) -> Option<String> {
    mods.iter()
        .find(|m| path.starts_with(absolute(&m.root)))
        .map(|m| m.id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let p =
                std::env::temp_dir().join(format!("graphon_mounts_{}_{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }

        fn file(&self, rel: &str, body: &str) -> PathBuf {
            let p = self.0.join(rel);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&p, body).unwrap();
            p
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn normalize_rel_strips_prefix_and_rejects_unsafe() {
        assert_eq!(
            normalize_rel("assets/meshes/x.gem").as_deref(),
            Some("meshes/x.gem")
        );
        assert_eq!(
            normalize_rel("meshes\\x.gem").as_deref(),
            Some("meshes/x.gem")
        );
        assert_eq!(
            normalize_rel("./meshes//x.gem").as_deref(),
            Some("meshes/x.gem")
        );
        assert_eq!(normalize_rel("../x.gem"), None);
        assert_eq!(normalize_rel("/abs/x.gem"), None);
        assert_eq!(normalize_rel("C:/abs/x.gem"), None);
        assert_eq!(normalize_rel(""), None);
    }

    #[test]
    fn last_mod_wins_and_base_falls_back() {
        let t = TempDir::new("priority");
        t.file("base/scenes/demo.ges", "base");
        t.file("base/scenes/base_only.ges", "base-only");
        t.file("a/assets/scenes/demo.ges", "mod-a");
        t.file("a/assets/scenes/new.ges", "new");
        t.file("b/assets/scenes/demo.ges", "mod-b");
        let mods = vec![
            ModMount {
                id: "a".into(),
                root: t.0.join("a/assets"),
            },
            ModMount {
                id: "b".into(),
                root: t.0.join("b/assets"),
            },
        ];
        let (mounts, report) = AssetMounts::build(&t.0.join("base"), &mods);
        assert_eq!(
            mounts.resolve("assets/scenes/demo.ges"),
            Some(t.0.join("b/assets/scenes/demo.ges"))
        );
        assert_eq!(
            mounts.resolve("scenes/base_only.ges"),
            Some(t.0.join("base/scenes/base_only.ges"))
        );
        assert_eq!(
            mounts.resolve("scenes/new.ges"),
            Some(t.0.join("a/assets/scenes/new.ges"))
        );
        assert_eq!(mounts.resolve("scenes/missing.ges"), None);
        assert!(report
            .conflicts
            .iter()
            .any(|c| c.rel == "scenes/demo.ges" && c.winner == "b" && c.overridden == "a"));
        assert!(report
            .conflicts
            .iter()
            .any(|c| c.rel == "scenes/demo.ges" && c.winner == "a" && c.overridden == "base"));
    }

    #[test]
    fn missing_mod_root_is_warned_not_fatal() {
        let t = TempDir::new("missing");
        t.file("base/x.ges", "x");
        let mods = vec![ModMount {
            id: "gone".into(),
            root: t.0.join("gone/assets"),
        }];
        let (mounts, report) = AssetMounts::build(&t.0.join("base"), &mods);
        assert_eq!(mounts.resolve("x.ges"), Some(t.0.join("base/x.ges")));
        assert_eq!(report.warnings.len(), 1);
        assert!(report.warnings[0].contains("gone"));
    }

    #[test]
    fn absolute_path_is_not_remounted() {
        let t = TempDir::new("abs");
        let p = t.file("outside.ges", "x");
        let mods = Vec::new();
        let (mounts, _) = AssetMounts::build(&t.0.join("base"), &mods);
        assert_eq!(mounts.resolve(p.to_str().unwrap()), Some(p));
    }
}
