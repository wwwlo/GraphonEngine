//! Дельта-патчи (Б6): build manifest v2 с пофайловыми хэшами и
//! авто-патч поверх предыдущей сборки. Когда `build_manifest.yaml` в
//! папке сборки — манифест v2 (с `files:`), package после записи новой
//! сборки кладёт рядом `patch_<дата>/` с только изменившимися/новыми
//! файлами и списком удалённых. Применение — распаковать поверх
//! установки: старые файлы заменяются, удалённые остаются (список в
//! patch_manifest.yaml — подчистить руками).

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// Запись манифеста v2: путь в билде, размер, хэш содержимого (fnv1a64).
#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq, Debug)]
pub struct ManifestFile {
    pub dst: String,
    pub size: u64,
    pub hash: u64,
}

/// build_manifest.yaml (v2). Файлы отсортированы по dst.
#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq, Debug)]
pub struct Manifest {
    pub version: String,
    pub date: String,
    pub files: Vec<ManifestFile>,
    /// Суммарный хэш списка «dst:size:hash;».
    pub hash: u64,
    /// Хэш project.gproj (настройки/сцены билда — тоже часть сборки).
    pub project_hash: u64,
    /// Хэш data/uids.map (реестр uid — меняется при изменении набора ассетов).
    pub uids_hash: u64,
    /// Хэш data/player.cfg (0 — файла нет, конфиг дефолтный).
    pub player_cfg_hash: u64,
}

/// Итог дельты: куда записан патч и счётчики (removed — только имена).
#[derive(Clone, Debug)]
pub struct Delta {
    pub dir: PathBuf,
    pub added: usize,
    pub changed: usize,
    pub removed: Vec<String>,
}

/// Прочитать старый манифест. None — файла нет/это v1 (без `files:`):
/// базы для дельты нет, сборка считается полной.
pub fn read_manifest(out_dir: &Path) -> Option<Manifest> {
    let text = std::fs::read_to_string(out_dir.join("build_manifest.yaml")).ok()?;
    serde_yaml_ng::from_str(&text).ok()
}

/// Стриминговый FNV-1a поверх записи (копия файла одним io::copy без
/// чтения всего содержимого в память).
pub struct FnvWriter<W: std::io::Write> {
    inner: W,
    pub hash: u64,
    pub len: u64,
}

impl<W: std::io::Write> FnvWriter<W> {
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            hash: 0xcbf2_9ce4_8422_2325,
            len: 0,
        }
    }
}

impl<W: std::io::Write> std::io::Write for FnvWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        for &b in buf {
            self.hash ^= b as u64;
            self.hash = self.hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.len += buf.len() as u64;
        self.inner.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Хэш файла одним чтением (файлы до ~мегабайт: манифест, player.cfg).
pub fn hash_file(path: &Path) -> u64 {
    crate::asset_ids::fnv1a(&std::fs::read(path).unwrap_or_default())
}

/// Суммарный хэш манифеста: FNV-1a по строкам «dst:size:hash;».
pub fn manifest_total(files: &[ManifestFile]) -> u64 {
    let mut s = String::new();
    for f in files {
        s.push_str(&format!("{}:{}:{};", f.dst, f.size, f.hash));
    }
    crate::asset_ids::fnv1a(s.as_bytes())
}

/// Список манифеста из плана + хэши скопированных файлов (заполняется
/// package в момент копии — второй проход по дереву не нужен).
pub fn manifest_from_entries(entries: &[(String, u64, u64)]) -> Vec<ManifestFile> {
    let mut files: Vec<ManifestFile> = entries
        .iter()
        .map(|(dst, size, hash)| ManifestFile {
            dst: dst.clone(),
            size: *size,
            hash: *hash,
        })
        .collect();
    files.sort_by(|a, b| a.dst.cmp(&b.dst));
    files
}

/// Метка патча «YYYY-MM-DD_HHMM» (без двоеточий — имя папки Windows).
fn patch_stamp() -> String {
    let (y, mth, d, h, m) = crate::build::package::chrono_like_parts();
    format!("{y:04}-{mth:02}-{d:02}_{h:02}{m:02}")
}

/// Записать патч поверх предыдущей сборки (если `old` — v2-база):
/// изменившиеся/новые файлы из свежей сборки → `patch_<дата>/` рядом с
/// папкой сборки, туда же новые project.gproj/player.cfg и
/// build_manifest.yaml, плюс patch_manifest.yaml со списком удалённых.
/// None — базы нет или изменений нет (папка не создаётся).
pub fn write_patch(
    old: &Manifest,
    new: &Manifest,
    out_dir: &Path,
    project_src: &Path,
) -> Result<Option<Delta>, String> {
    if old.files.is_empty() {
        return Ok(None); // v1-манифест: базы нет.
    }
    let old_map: BTreeMap<&str, &ManifestFile> =
        old.files.iter().map(|f| (f.dst.as_str(), f)).collect();
    let new_map: BTreeMap<&str, &ManifestFile> =
        new.files.iter().map(|f| (f.dst.as_str(), f)).collect();

    let mut copied: Vec<String> = Vec::new();
    let mut added = 0usize;
    let mut changed = 0usize;
    for (dst, nf) in &new_map {
        let fresh = match old_map.get(*dst) {
            None => {
                added += 1;
                true
            }
            Some(of) => {
                let same = of.hash == nf.hash && of.size == nf.size;
                if !same {
                    changed += 1;
                }
                !same
            }
        };
        if fresh {
            copied.push((*dst).to_string());
        }
    }
    let removed: Vec<String> = old_map
        .keys()
        .filter(|dst| !new_map.contains_key(*dst))
        .map(|s| (*s).to_string())
        .collect();

    let project_changed = old.project_hash != new.project_hash;
    let uids_changed = old.uids_hash != new.uids_hash;
    let player_changed = old.player_cfg_hash != new.player_cfg_hash;
    if copied.is_empty()
        && removed.is_empty()
        && !project_changed
        && !uids_changed
        && !player_changed
    {
        return Ok(None); // Сборка байт-в-байт совпала — патч не нужен.
    }

    let base = out_dir.parent().unwrap_or(out_dir);
    // Метка поминутная; быстрые пересборки в ту же минуту получают
    // суффикс -2, -3… (ничего не перезаписываем).
    let stamp = patch_stamp();
    let mut dir = base.join(format!("patch_{stamp}"));
    let mut n = 2;
    while dir.exists() {
        dir = base.join(format!("patch_{stamp}-{n}"));
        n += 1;
    }
    let p_assets = dir.join("data/assets");
    for dst in &copied {
        // Копия из свежей сборки (data/assets/<dst>) в патч.
        let src = out_dir.join("data/assets").join(dst);
        let dst_path = p_assets.join(dst);
        std::fs::create_dir_all(dst_path.parent().expect("dst без родителя"))
            .map_err(|e| format!("{}: создать: {e}", dst_path.display()))?;
        std::fs::copy(&src, &dst_path)
            .map_err(|e| format!("{} → {}: копия: {e}", src.display(), dst_path.display()))?;
    }
    if project_changed {
        let dst = dir.join("data/project.gproj");
        std::fs::create_dir_all(dst.parent().expect("data"))
            .map_err(|e| format!("{}: создать: {e}", dst.display()))?;
        std::fs::copy(project_src, &dst).map_err(|e| e.to_string())?;
    }
    if uids_changed {
        let src = out_dir.join("data/uids.map");
        if src.is_file() {
            let dst = dir.join("data/uids.map");
            std::fs::create_dir_all(dst.parent().expect("data"))
                .map_err(|e| format!("{}: создать: {e}", dst.display()))?;
            std::fs::copy(&src, &dst).map_err(|e| e.to_string())?;
        }
    }
    if player_changed {
        let src = out_dir.join("data/player.cfg");
        if src.is_file() {
            let dst = dir.join("data/player.cfg");
            std::fs::create_dir_all(dst.parent().expect("data"))
                .map_err(|e| format!("{}: создать: {e}", dst.display()))?;
            std::fs::copy(&src, &dst).map_err(|e| e.to_string())?;
        }
    }
    // Свежий манифест внутри патча — следующий патч поверх применённого
    // обновления сравнивается с ним же, как и поверх полной сборки.
    let manifest_text = serde_yaml_ng::to_string(new).map_err(|e| format!("манифест: {e}"))?;
    std::fs::write(dir.join("build_manifest.yaml"), manifest_text)
        .map_err(|e| format!("build_manifest.yaml: {e}"))?;

    let mut patch_manifest = format!(
        "version: {}\ndate: {}\nfiles: {}\nadded: {added}\nchanged: {changed}\nremoved:\n",
        new.version,
        new.date,
        copied.len(),
    );
    for dst in &removed {
        patch_manifest.push_str(&format!("  - {dst}\n"));
    }
    std::fs::write(dir.join("patch_manifest.yaml"), patch_manifest)
        .map_err(|e| format!("patch_manifest.yaml: {e}"))?;
    Ok(Some(Delta {
        dir,
        added,
        changed,
        removed,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mf(dst: &str, size: u64, hash: u64) -> ManifestFile {
        ManifestFile {
            dst: dst.into(),
            size,
            hash,
        }
    }

    fn manifest(files: Vec<ManifestFile>) -> Manifest {
        Manifest {
            version: "1.0".into(),
            date: "2026-11-18 21:00".into(),
            hash: manifest_total(&files),
            files,
            project_hash: 10,
            uids_hash: 10,
            player_cfg_hash: 0,
        }
    }

    #[test]
    fn fnv_writer_matches_byte_hash() {
        let mut w = FnvWriter::new(Vec::new());
        w.write_all(b"hello world").unwrap();
        assert_eq!(w.hash, crate::asset_ids::fnv1a(b"hello world"));
        assert_eq!(w.len, 11);
    }

    #[test]
    fn manifest_sorted_and_total_changes_with_content() {
        let a = manifest_from_entries(&[("b".into(), 1, 2), ("a".into(), 3, 4)]);
        assert_eq!(a[0].dst, "a");
        let t1 = manifest_total(&a);
        let mut b = a.clone();
        b[0].hash ^= 1;
        assert_ne!(t1, manifest_total(&b));
    }

    #[test]
    fn v1_manifest_is_no_base() {
        let t = crate::build::collect::tests::golden_tree("delta_v1");
        let out = t.root.join("out");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(
            out.join("build_manifest.yaml"),
            "version: 1.0\ndate: x\nfiles: 3\nhash: aa\n",
        )
        .unwrap();
        assert!(read_manifest(&out).is_none(), "v1 не должен парситься");
    }
}
