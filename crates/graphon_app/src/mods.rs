//! Loose-моды в духе Bethesda/STALKER: `<exe>/mods/<id>/` с `mod.yaml`,
//! опциональным `project.gproj`, `uids.map` и `assets/`. Порядок загрузки —
//! `mods/load_order.yaml` (последний побеждает); файлы мода переопределяют
//! базовые по rel-пути, uid-карты домешиваются в реестр.
//!
//! Моды — только данные. DLL/нативный код не загружается; архивы (zip/pak)
//! не поддерживаются. Инициализация вызывается плеером до `World::new`;
//! редактор моды не монтирует (следующий этап).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

use crate::asset_ids::{AssetRegistry, UidMergeReport};
use crate::asset_mounts::{self, AssetMounts, ModMount, MountConflict};

pub const MODS_DIR: &str = "mods";
pub const LOAD_ORDER_FILE: &str = "load_order.yaml";
pub const MANIFEST_FILE: &str = "mod.yaml";
pub const UIDS_FILE: &str = "uids.map";

/// Метка активного мода для `.gesave`: id + версия. Нужна только для
/// диагностики при загрузке сейва (не блокирует загрузку).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct ModStamp {
    pub id: String,
    #[serde(default)]
    pub version: String,
}

/// `mod.yaml`.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct ModManifest {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    /// Информационно: версия игры, под которую сделан мод.
    #[serde(default)]
    pub game_version: Option<String>,
    /// rel от `assets/`; приоритетнее `start_scene` проекта мода.
    #[serde(default)]
    pub startup_scene: Option<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
}

#[derive(Deserialize, Default)]
struct LoadOrderFile {
    /// Зарезервировано под будущие миграции; сейчас не читается.
    #[serde(default)]
    #[allow(dead_code)]
    version: u32,
    #[serde(default)]
    mods: Vec<LoadOrderEntry>,
}

#[derive(Deserialize)]
struct LoadOrderEntry {
    id: String,
    #[serde(default = "default_true")]
    enabled: bool,
}

fn default_true() -> bool {
    true
}

/// Отчёт инициализации: что загружено/пропущено и конфликты путей.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModReport {
    pub loaded: Vec<String>,
    pub skipped: Vec<String>,
    pub warnings: Vec<String>,
    pub conflicts: Vec<MountConflict>,
}

impl ModReport {
    pub fn is_empty(&self) -> bool {
        self.loaded.is_empty()
            && self.skipped.is_empty()
            && self.warnings.is_empty()
            && self.conflicts.is_empty()
    }

    /// Пишет сводку в лог (консоль редактора/player.log). Конфликты
    /// ограничены 20 строками, чтобы total conversion не заливал лог.
    pub fn log(&self) {
        if self.is_empty() {
            return;
        }
        if !self.loaded.is_empty() {
            log::info!("моды: загружено [{}]", self.loaded.join(", "));
        }
        for s in &self.skipped {
            log::warn!("моды: пропущен {s}");
        }
        for w in &self.warnings {
            log::warn!("моды: {w}");
        }
        for c in self.conflicts.iter().take(20) {
            log::info!(
                "моды: «{}» переопределяет {} из «{}»",
                c.rel,
                c.winner,
                c.overridden
            );
        }
        if self.conflicts.len() > 20 {
            log::info!("моды: … ещё {} переопределений", self.conflicts.len() - 20);
        }
    }
}

#[derive(Clone, Debug)]
struct ActiveMod {
    manifest: ModManifest,
    assets: PathBuf,
    project: Option<PathBuf>,
    uid_fragment: AssetRegistry,
}

/// Активный набор модов и производные данные.
#[derive(Clone, Debug)]
pub struct ModRuntime {
    mods: Vec<ActiveMod>,
    mounts: AssetMounts,
    startup_scene: Option<String>,
    project_path: Option<PathBuf>,
    report: ModReport,
}

impl ModRuntime {
    pub fn stamps(&self) -> Vec<ModStamp> {
        self.mods
            .iter()
            .map(|m| ModStamp {
                id: m.manifest.id.clone(),
                version: m.manifest.version.clone(),
            })
            .collect()
    }

    pub fn startup_scene(&self) -> Option<&str> {
        self.startup_scene.as_deref()
    }

    pub fn project_path(&self) -> Option<&Path> {
        self.project_path.as_deref()
    }

    pub fn report(&self) -> &ModReport {
        &self.report
    }

    pub fn mounts(&self) -> &AssetMounts {
        &self.mounts
    }

    pub fn is_empty(&self) -> bool {
        self.mods.is_empty()
    }

    pub fn loaded_ids(&self) -> Vec<&str> {
        self.mods.iter().map(|m| m.manifest.id.as_str()).collect()
    }

    pub fn merge_uids_into(&self, reg: &mut AssetRegistry) -> UidMergeReport {
        let mut total = UidMergeReport::default();
        for m in &self.mods {
            let r = reg.merge_from(&m.uid_fragment, &m.manifest.id);
            total.added += r.added;
            total.rel_overrides += r.rel_overrides;
            total.uid_conflicts += r.uid_conflicts;
        }
        total
    }
}

static RUNTIME: RwLock<Option<Arc<ModRuntime>>> = RwLock::new(None);

fn read_runtime() -> std::sync::RwLockReadGuard<'static, Option<Arc<ModRuntime>>> {
    RUNTIME.read().unwrap_or_else(|e| e.into_inner())
}

pub fn active() -> Option<Arc<ModRuntime>> {
    read_runtime().clone()
}

pub fn stamps() -> Vec<ModStamp> {
    active().map(|r| r.stamps()).unwrap_or_default()
}

pub fn startup_scene() -> Option<String> {
    active().and_then(|r| r.startup_scene().map(str::to_string))
}

pub fn project_path() -> Option<PathBuf> {
    active().and_then(|r| r.project_path().map(Path::to_path_buf))
}

/// Домешать uid-карты активных модов в базовый реестр. Возвращает сводку.
pub fn merge_uids_into(reg: &mut AssetRegistry) -> UidMergeReport {
    active().map(|r| r.merge_uids_into(reg)).unwrap_or_default()
}

/// Инициализация плеера: `<exe>/data/assets` + `<exe>/mods` (или
/// `GRAPHON_MODS`). Без папки модов mounts не активируются — обычный путь
/// базы.
pub fn init_player(exe_dir: &Path) -> ModReport {
    let mods_dir = std::env::var("GRAPHON_MODS")
        .ok()
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| exe_dir.join(MODS_DIR));
    let base = exe_dir.join("data").join(crate::asset_ids::ASSETS_ROOT);
    init_smoke(&base, &mods_dir)
}

/// Установить моды с явными base/mods (смоук-бины, тесты).
pub fn init_smoke(base_assets: &Path, mods_dir: &Path) -> ModReport {
    let (runtime, report) = build_runtime(base_assets, mods_dir);
    if runtime.is_empty() {
        asset_mounts::reset();
        *RUNTIME.write().unwrap_or_else(|e| e.into_inner()) = None;
    } else {
        asset_mounts::install(runtime.mounts.clone());
        *RUNTIME.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(runtime));
    }
    report
}

/// Построить набор модов без установки глобального состояния (тесты,
/// диагностика). Таблица монтирования уже внутри [`ModRuntime`].
pub fn build_runtime(base_assets: &Path, mods_dir: &Path) -> (ModRuntime, ModReport) {
    let mut report = ModReport::default();
    let entries = read_load_order(mods_dir, &mut report).unwrap_or_default();

    let mut mods: Vec<ActiveMod> = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries {
        if !entry.enabled {
            continue;
        }
        if !seen.insert(entry.id.clone()) {
            report.warnings.push(format!(
                "id «{}» встречается в load_order дважды — пропуск",
                entry.id
            ));
            continue;
        }
        let dir = mods_dir.join(&entry.id);
        if !dir.is_dir() {
            report
                .skipped
                .push(format!("{}: нет папки {}", entry.id, dir.display()));
            continue;
        }
        if let Some(manifest) = load_manifest(&dir, &entry.id, &mut report) {
            mods.push(manifest);
        }
    }

    // Зависимости: мод с отсутствующей/пропущенной зависимостью не грузим.
    // Повторяем, пока набор не стабилизируется (A→B→C, C битый).
    loop {
        let ids: HashSet<String> = mods.iter().map(|m| m.manifest.id.clone()).collect();
        let before = mods.len();
        let mut skipped_deps = Vec::new();
        mods.retain(|m| {
            let missing: Vec<&str> = m
                .manifest
                .dependencies
                .iter()
                .filter(|d| !ids.contains(d.as_str()))
                .map(String::as_str)
                .collect();
            if missing.is_empty() {
                true
            } else {
                skipped_deps.push(format!(
                    "{}: нет зависимостей [{}]",
                    m.manifest.id,
                    missing.join(", ")
                ));
                false
            }
        });
        report.skipped.extend(skipped_deps);
        if mods.len() == before {
            break;
        }
    }

    let mod_mounts: Vec<ModMount> = mods
        .iter()
        .filter(|m| m.assets.is_dir())
        .map(|m| ModMount {
            id: m.manifest.id.clone(),
            root: m.assets.clone(),
        })
        .collect();
    let (mounts, mount_report) = AssetMounts::build(base_assets, &mod_mounts);
    report.conflicts = mount_report.conflicts;
    report.warnings.extend(mount_report.warnings);

    let mut startup_scene = None;
    let mut project_path = None;
    for m in &mods {
        if let Some(s) = &m.manifest.startup_scene {
            startup_scene = Some(s.clone());
        }
        if let Some(p) = &m.project {
            project_path = Some(p.clone());
        }
        report.loaded.push(m.manifest.id.clone());
    }

    let runtime = ModRuntime {
        mods,
        mounts,
        startup_scene,
        project_path,
        report: report.clone(),
    };
    (runtime, report)
}

fn read_load_order(mods_dir: &Path, report: &mut ModReport) -> Option<Vec<LoadOrderEntry>> {
    if !mods_dir.is_dir() {
        return Some(Vec::new());
    }
    let path = mods_dir.join(LOAD_ORDER_FILE);
    if path.is_file() {
        match std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|s| serde_yaml_ng::from_str::<LoadOrderFile>(&s).map_err(|e| e.to_string()))
        {
            Ok(f) => {
                warn_unlisted(mods_dir, &f.mods, report);
                return Some(f.mods);
            }
            Err(e) => {
                report
                    .warnings
                    .push(format!("{}: {e} — авто-порядок", path.display()));
            }
        }
    }
    Some(discover(mods_dir, report))
}

fn discover(mods_dir: &Path, report: &mut ModReport) -> Vec<LoadOrderEntry> {
    let mut ids = Vec::new();
    let Ok(read) = std::fs::read_dir(mods_dir) else {
        return Vec::new();
    };
    for e in read.flatten() {
        if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let Some(name) = e.file_name().into_string().ok() else {
            continue;
        };
        if name.starts_with('.') || !valid_id(&name) {
            continue;
        }
        if e.path().join(MANIFEST_FILE).is_file() {
            ids.push(name);
        }
    }
    ids.sort();
    if !ids.is_empty() {
        report.warnings.push(format!(
            "{}: нет — моды включены по алфавиту: {}",
            LOAD_ORDER_FILE,
            ids.join(", ")
        ));
    }
    ids.into_iter()
        .map(|id| LoadOrderEntry { id, enabled: true })
        .collect()
}

fn warn_unlisted(mods_dir: &Path, entries: &[LoadOrderEntry], report: &mut ModReport) {
    let listed: HashSet<&str> = entries.iter().map(|e| e.id.as_str()).collect();
    let Ok(read) = std::fs::read_dir(mods_dir) else {
        return;
    };
    for e in read.flatten() {
        if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let Some(name) = e.file_name().into_string().ok() else {
            continue;
        };
        if name.starts_with('.') || !valid_id(&name) {
            continue;
        }
        if e.path().join(MANIFEST_FILE).is_file() && !listed.contains(name.as_str()) {
            report
                .warnings
                .push(format!("{name}: нет в {LOAD_ORDER_FILE} — не загружается"));
        }
    }
}

fn load_manifest(dir: &Path, folder_id: &str, report: &mut ModReport) -> Option<ActiveMod> {
    let path = dir.join(MANIFEST_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            report.skipped.push(format!("{folder_id}: {e}"));
            return None;
        }
    };
    let mut manifest: ModManifest = match serde_yaml_ng::from_str(&text) {
        Ok(m) => m,
        Err(e) => {
            report
                .skipped
                .push(format!("{folder_id}: {}: {e}", path.display()));
            return None;
        }
    };
    if manifest.id.is_empty() {
        manifest.id = folder_id.to_string();
    }
    if manifest.id != folder_id {
        report.skipped.push(format!(
            "{folder_id}: id «{}» не совпадает с папкой",
            manifest.id
        ));
        return None;
    }
    if !valid_id(&manifest.id) {
        report
            .skipped
            .push(format!("{}: недопустимый id", manifest.id));
        return None;
    }
    if manifest.name.is_empty() {
        manifest.name = manifest.id.clone();
    }
    if manifest.version.is_empty() {
        manifest.version = "0".into();
    }
    if let Some(s) = &manifest.startup_scene {
        if asset_mounts::normalize_rel(s).is_none() {
            report.warnings.push(format!(
                "{}: небезопасный startup_scene «{s}» — игнорируется",
                manifest.id
            ));
            manifest.startup_scene = None;
        }
    }

    let assets = dir.join("assets");
    let uid_fragment = load_uid_fragment(dir, &assets, &manifest.id, report);
    let project = dir
        .join("project.gproj")
        .is_file()
        .then(|| dir.join("project.gproj"));

    Some(ActiveMod {
        manifest,
        assets,
        project,
        uid_fragment,
    })
}

fn load_uid_fragment(dir: &Path, assets: &Path, id: &str, report: &mut ModReport) -> AssetRegistry {
    let map = dir.join(UIDS_FILE);
    if map.is_file() {
        match std::fs::read_to_string(&map)
            .map_err(|e| e.to_string())
            .and_then(|s| AssetRegistry::from_uids(&s))
        {
            Ok(reg) => return reg,
            Err(e) => report
                .warnings
                .push(format!("{id}: {}: {e} — скан .meta", map.display())),
        }
    }
    if !assets.is_dir() {
        return AssetRegistry::empty();
    }
    report.warnings.push(format!(
        "{id}: нет {UIDS_FILE} — uid из .meta (для runtime-only мода нужен uids.map)"
    ));
    AssetRegistry::scan(assets)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("graphon_mods_{}_{tag}", std::process::id()));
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

        fn manifest(&self, id: &str, extra: &str) {
            self.file(
                &format!("{id}/{MANIFEST_FILE}"),
                &format!("id: {id}\n{extra}"),
            );
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn uids(rows: &[(u64, &str)]) -> String {
        let mut s = String::from("entries:\n");
        for (uid, rel) in rows {
            s.push_str(&format!("  - rel: {rel}\n    uid: {uid}\n"));
        }
        s
    }

    #[test]
    fn load_order_last_wins_and_stamps_are_ordered() {
        let t = TempDir::new("order");
        t.file("base/scenes/demo_mod_test.ges", "base");
        t.manifest("a", "version: '1'\nstartup_scene: scenes/a_mod_test.ges\n");
        t.manifest("b", "version: '2'\nstartup_scene: scenes/b_mod_test.ges\n");
        t.file("a/assets/scenes/demo_mod_test.ges", "a");
        t.file("b/assets/scenes/demo_mod_test.ges", "b");
        t.file("a/uids.map", &uids(&[(1, "scenes/demo_mod_test.ges")]));
        t.file("b/uids.map", &uids(&[(2, "scenes/demo_mod_test.ges")]));
        t.file(
            "load_order.yaml",
            "version: 1\nmods:\n  - id: a\n  - id: b\n",
        );
        let (runtime, report) = build_runtime(&t.0.join("base"), &t.0);
        assert_eq!(report.loaded, vec!["a", "b"]);
        assert_eq!(runtime.startup_scene(), Some("scenes/b_mod_test.ges"));
        assert_eq!(
            runtime
                .mounts()
                .resolve("scenes/demo_mod_test.ges")
                .unwrap(),
            t.0.join("b/assets/scenes/demo_mod_test.ges")
        );
        assert_eq!(
            runtime.stamps(),
            vec![
                ModStamp {
                    id: "a".into(),
                    version: "1".into()
                },
                ModStamp {
                    id: "b".into(),
                    version: "2".into()
                }
            ]
        );
        assert!(report.conflicts.iter().any(|c| c.winner == "b"));
    }

    #[test]
    fn uid_merge_keeps_base_and_adds_mod_uid() {
        let t = TempDir::new("uids");
        t.file("base/scenes/demo_mod_test.ges", "base");
        t.manifest("m", "");
        t.file("m/assets/scenes/demo_mod_test.ges", "mod");
        t.file("m/uids.map", &uids(&[(10, "scenes/demo_mod_test.ges")]));
        t.file("load_order.yaml", "mods:\n  - id: m\n");
        let (runtime, _) = build_runtime(&t.0.join("base"), &t.0);
        let mut reg = AssetRegistry::from_uids(&uids(&[(1, "scenes/demo_mod_test.ges")])).unwrap();
        let r = runtime.merge_uids_into(&mut reg);
        assert_eq!(r.added, 1);
        assert_eq!(r.rel_overrides, 1);
        assert_eq!(reg.path_of(1), Some("scenes/demo_mod_test.ges"));
        assert_eq!(reg.path_of(10), Some("scenes/demo_mod_test.ges"));
        assert_eq!(reg.uid_of("scenes/demo_mod_test.ges"), Some(1));
    }

    #[test]
    fn missing_dependency_skips_mod() {
        let t = TempDir::new("deps");
        t.file("base/x_mod_test.ges", "x");
        t.manifest("a", "dependencies: [missing]\n");
        t.file("load_order.yaml", "mods:\n  - id: a\n");
        let (runtime, report) = build_runtime(&t.0.join("base"), &t.0);
        assert!(runtime.is_empty());
        assert!(report.skipped.iter().any(|s| s.contains("missing")));
    }

    #[test]
    fn project_override_is_last_loaded() {
        let t = TempDir::new("project");
        t.file("base/x_mod_test.ges", "x");
        t.manifest("a", "");
        t.manifest("b", "");
        t.file("a/project.gproj", "project: {}\n");
        t.file("b/project.gproj", "project: {}\n");
        t.file("load_order.yaml", "mods:\n  - id: a\n  - id: b\n");
        let (runtime, _) = build_runtime(&t.0.join("base"), &t.0);
        assert_eq!(
            runtime.project_path(),
            Some(t.0.join("b/project.gproj").as_path())
        );
    }

    #[test]
    fn no_mods_dir_leaves_base_only() {
        let t = TempDir::new("none");
        t.file("base/x_mod_test.ges", "x");
        let (runtime, report) = build_runtime(&t.0.join("base"), &t.0.join("nope"));
        assert!(runtime.is_empty());
        assert!(report.loaded.is_empty());
        assert_eq!(
            runtime.mounts().resolve("x_mod_test.ges").unwrap(),
            t.0.join("base/x_mod_test.ges")
        );
    }

    #[test]
    fn scene_loads_from_mod_mount_with_merged_uid() {
        let t = TempDir::new("scene");
        let mut base = crate::scene::SceneData::empty();
        base.name = "base".into();
        t.file(
            "base/scenes/__mod_overlay.ges",
            &base.to_ges_string(None).unwrap(),
        );
        let mut modded = crate::scene::SceneData::empty();
        modded.name = "mod".into();
        t.manifest("m", "");
        t.file(
            "m/assets/scenes/__mod_overlay.ges",
            &modded.to_ges_string(None).unwrap(),
        );
        t.file("m/uids.map", &uids(&[(10, "scenes/__mod_overlay.ges")]));
        t.file("load_order.yaml", "mods:\n  - id: m\n");
        let (runtime, _) = build_runtime(&t.0.join("base"), &t.0);
        let mut reg = AssetRegistry::from_uids(&uids(&[(1, "scenes/__mod_overlay.ges")])).unwrap();
        runtime.merge_uids_into(&mut reg);
        let path = runtime
            .mounts()
            .resolve("scenes/__mod_overlay.ges")
            .unwrap();
        let scene = crate::scene::SceneData::load(path.to_str().unwrap(), &reg).unwrap();
        assert_eq!(scene.name, "mod");
        assert_eq!(reg.path_of(1), Some("scenes/__mod_overlay.ges"));
        assert_eq!(reg.path_of(10), Some("scenes/__mod_overlay.ges"));
    }

    #[test]
    fn invalid_manifest_is_skipped_not_fatal() {
        let t = TempDir::new("bad");
        t.file("base/x_mod_test.ges", "x");
        t.file("a/mod.yaml", "id: wrong\n");
        t.file("load_order.yaml", "mods:\n  - id: a\n");
        let (runtime, report) = build_runtime(&t.0.join("base"), &t.0);
        assert!(runtime.is_empty());
        assert!(report.skipped.iter().any(|s| s.contains("не совпадает")));
    }
}
