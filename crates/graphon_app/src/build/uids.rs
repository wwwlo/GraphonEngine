//! uids.map (Б6): реестр uid плеера одним файлом вместо .meta-сайдкаров.
//! Сборщик читает .meta каждого файла манифеста (в репозитории они есть)
//! и пишет `data/uids.map`; в билд .meta больше не копируются — плеер
//! строит [`AssetRegistry`] из карты и ничего не пишет на диск
//! (read-only установка). Формат:
//!
//! ```yaml
//! entries:
//!   - rel: meshes/hero.glb
//!     uid: 12839945678901
//! ```

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::asset_ids;
use crate::build::collect::BuildPlan;

/// Путь source без суффикса .meta (для sidecar-записей манифеста).
fn strip_meta(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_suffix(".meta") {
        Some(x) => PathBuf::from(x),
        None => p.to_path_buf(),
    }
}

/// Строки карты (rel, uid) по манифесту, отсортированы по rel, без дублей.
/// Runtime-формы (.runtimes) строк не получают — как и скан редактора.
pub fn rows(plan: &BuildPlan) -> Vec<(String, u64)> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for e in &plan.entries {
        let asset_rel = e.dst.strip_suffix(".meta").unwrap_or(&e.dst).to_string();
        let asset_src = if e.dst.ends_with(".meta") {
            strip_meta(&e.src)
        } else {
            e.src.clone()
        };
        let Some(m) = asset_ids::read_meta(&asset_src) else {
            continue; // нет .meta — как и раньше, uid неизвестен
        };
        if seen.insert(asset_rel.clone()) {
            out.push((asset_rel, m.uid));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Записать `data/uids.map`. Возвращает число строк.
pub fn write(out_dir: &Path, plan: &BuildPlan) -> Result<usize, String> {
    let rows = rows(plan);
    let mut text = String::from("entries:\n");
    for (rel, uid) in &rows {
        // Имена файлов без «:» (запрет Windows) и без ведущих пробелов —
        // плоский YAML-скаляр безопасен; пустые rel не бывают.
        text.push_str(&format!("  - rel: {rel}\n    uid: {uid}\n"));
    }
    std::fs::create_dir_all(out_dir.join("data")).map_err(|e| format!("data: создать: {e}"))?;
    std::fs::write(out_dir.join("data/uids.map"), text)
        .map_err(|e| format!("uids.map: запись: {e}"))?;
    Ok(rows.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_from_manifest_and_write() {
        let t = crate::build::collect::tests::golden_tree("uids");
        let mut p = crate::project::ProjectSettings {
            name: "Golden".into(),
            ..Default::default()
        };
        p.scenes.push(crate::scene::GesRef {
            uid: 0,
            path: "scenes/main.ges".into(),
        });
        let plan = crate::build::collect::collect(&p, &t.assets()).expect("collect");
        let r = rows(&plan);
        // Сцена и текстура-источник есть, runtime-.gtex (без .meta) — нет.
        assert!(r.iter().any(|(rel, _)| rel == "scenes/main.ges"), "{r:?}");
        assert!(r.iter().all(|(rel, _)| !rel.contains(".runtimes")), "{r:?}");
        // uid совпадает с тем, что выдал бы .meta.
        for (rel, uid) in &r {
            let src = t.assets().join(rel);
            assert_eq!(asset_ids::read_meta(&src).expect("meta").uid, *uid, "{rel}");
        }
        let out = t.root.join("out");
        let n = write(&out, &plan).expect("write");
        assert_eq!(n, r.len());
        let reg = asset_ids::AssetRegistry::from_uids(
            &std::fs::read_to_string(out.join("data/uids.map")).unwrap(),
        )
        .expect("парсинг");
        assert_eq!(reg.len(), r.len());
        for (rel, uid) in &r {
            assert_eq!(reg.uid_of(rel), Some(*uid), "{rel}");
            assert_eq!(reg.path_of(*uid), Some(rel.as_str()), "{rel}");
        }
    }
}
