//! Упаковка билда в папку (Б3): копирование манифеста ([`collect::BuildPlan`])
//! в `data/` сборки + build manifest (версия, дата, число файлов, хэш —
//! фундамент дельта-обновлений) + OpenAL32.dll рядом с будущим exe.
//!
//! Исходники ассетов сюда не приходят: манифест уже содержит только
//! runtime-форматы и .meta-сайдкары.

use std::path::{Path, PathBuf};

use crate::build::collect::BuildPlan;

/// Результат упаковки: каталог сборки и число скопированных файлов.
#[derive(Clone, Debug)]
pub struct Packaged {
    pub dir: PathBuf,
    pub files: usize,
}

/// Собрать игру в `out_dir`:
/// - `data/assets/<dst>` — файлы манифеста (та же структура, что в редакторе);
/// - `data/project.gproj` — проект (плеер читает стартовую сцену из него);
/// - `build_manifest.yaml` — версия/дата/число файлов/хэш манифеста;
/// - `OpenAL32.dll` — рантайм-аудио (LoadLibrary ищет рядом с exe, Б1).
pub fn package(
    plan: &BuildPlan,
    project_src: &Path,
    openal_dll_src: &Path,
    out_dir: &Path,
    version: &str,
) -> Result<Packaged, String> {
    let data = out_dir.join("data");
    let assets = data.join("assets");
    std::fs::create_dir_all(&assets)
        .map_err(|e| format!("{}: создать: {e}", assets.display()))?;

    let mut copied = 0usize;
    for e in &plan.entries {
        let dst = assets.join(&e.dst);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("{}: создать: {err}", parent.display()))?;
        }
        std::fs::copy(&e.src, &dst)
            .map_err(|err| format!("{} → {}: копия: {err}", e.src.display(), dst.display()))?;
        copied += 1;
    }

    if !project_src.is_file() {
        return Err(format!("{}: project.gproj не найден", project_src.display()));
    }
    std::fs::copy(project_src, data.join("project.gproj")).map_err(|e| e.to_string())?;

    if openal_dll_src.is_file() {
        std::fs::copy(openal_dll_src, out_dir.join("OpenAL32.dll"))
            .map_err(|e| format!("OpenAL32.dll: копия: {e}"))?;
    }
    // DLL нет — не фатально: аудиосистема уходит в холостой режим
    // (отсутствие устройства учтено внутри), но предупреждаем.
    let mut warnings = plan.warnings.clone();
    if !openal_dll_src.is_file() {
        warnings.push(format!(
            "{}: OpenAL32.dll не найден — звук в билде не заведётся",
            openal_dll_src.display()
        ));
    }

    // Build manifest: версия, дата, число файлов, хэш списка (дельты потом).
    let hash = manifest_hash(plan);
    let text = format!(
        "version: {version}\ndate: {}\nfiles: {copied}\nhash: {hash:016x}\n",
        chrono_like_date(),
    );
    std::fs::write(out_dir.join("build_manifest.yaml"), text).map_err(|e| e.to_string())?;

    Ok(Packaged {
        dir: out_dir.to_path_buf(),
        files: copied,
    })
}

/// FNV-1a по списку «dst:размер» — fingerprint содержимого манифеста.
fn manifest_hash(plan: &BuildPlan) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for e in &plan.entries {
        let size = std::fs::metadata(&e.src).map(|m| m.len()).unwrap_or(0);
        for b in format!("{}:{size};", e.dst).as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

/// Дата сборки локальная, «YYYY-MM-DD HH:MM» (без новых зависимостей).
fn chrono_like_date() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    // civil-from-days (Howard Hinnant): дни от 1970-01-01.
    let days = secs.div_euclid(86400);
    let tod = secs.rem_euclid(86400);
    let (h, m, _) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mth = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mth <= 2 { y + 1 } else { y };
    format!("{y:04}-{mth:02}-{d:02} {h:02}:{m:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Б3: end-to-end — собрать «золотой» проект в папку: все файлы
    /// манифеста на месте (data/assets/<dst>), project.gproj в data/,
    /// build manifest записан, OpenAL32.dll рядом, исходников нет.
    #[test]
    fn packages_manifest_and_excludes_sources() {
        let t = crate::build::collect::tests::golden_tree("pkg");
        let mut p = crate::project::ProjectSettings {
            name: "Golden".into(),
            ..Default::default()
        };
        p.scenes.push(crate::scene::GesRef {
            uid: 0,
            path: "scenes/main.ges".into(),
        });
        let plan = crate::build::collect::collect(&p, &t.assets()).expect("collect");
        let openal = t.root.join("fake_OpenAL32.dll");
        std::fs::write(&openal, b"dll").unwrap();

        let out = t.root.join("out");
        let res = package(&plan, &t.project(), &openal, &out, "1.2.3").expect("package");
        assert_eq!(res.files, plan.file_count());

        // Каждый файл манифеста лежит по своему dst под data/assets/.
        for e in &plan.entries {
            let dst = out.join("data/assets").join(&e.dst);
            assert!(dst.is_file(), "в билде: {}", dst.display());
        }
        assert!(out.join("data/project.gproj").is_file());
        assert!(out.join("OpenAL32.dll").is_file());
        let manifest = std::fs::read_to_string(out.join("build_manifest.yaml")).unwrap();
        assert!(manifest.contains("version: 1.2.3"), "{manifest}");
        assert!(manifest.contains("files: "), "{manifest}");

        // Исходники не копировались.
        assert!(!out.join("data/assets/meshes/hero.glb").exists());
        assert!(!out.join("data/assets/textures/alb.png").exists());
        // runtime-формы на месте.
        assert!(out
            .join("data/assets/textures/.runtimes/00/0000000000000005.gtex")
            .is_file());
    }
}

