//! Упаковка билда в папку (Б3): копирование манифеста ([`collect::BuildPlan`])
//! в `data/` сборки + build manifest v2 (версия, дата, пофайловые
//! хэши/размеры — [`delta`]) + OpenAL32.dll рядом с будущим exe.
//!
//! Исходники ассетов сюда не приходят: манифест уже содержит только
//! рантайм-форматы и .meta-сайдкары. Если в папке сборки лежит манифест
//! v2 прошлой сборки — рядом с билдом пишется дельта-патч
//! (`patch_<дата>/`, [`delta::write_patch`]).

use std::io::Write as _;
use std::path::{Path, PathBuf};

use crate::build::collect::BuildPlan;
use crate::build::delta::{self, Delta, Manifest};

/// Результат упаковки: каталог сборки, число скопированных файлов и
/// дельта-патч (None — базы не было или изменений нет).
#[derive(Clone, Debug)]
pub struct Packaged {
    pub dir: PathBuf,
    pub files: usize,
    pub delta: Option<Delta>,
}

/// Собрать игру в `out_dir`:
/// - `data/assets/<dst>` — файлы манифеста (та же структура, что в редакторе);
/// - `data/project.gproj` — проект (плеер читает стартовую сцену из него);
/// - `data/player.cfg` — конфиг плеера, когда он не дефолтный (Б5);
/// - `build_manifest.yaml` — манифест v2 (версия/дата/по-файловые хэши);
/// - `OpenAL32.dll` — рантайм-аудио (LoadLibrary ищет рядом с exe, Б1);
/// - `../patch_<дата>/` — дельта поверх предыдущей v2-сборки (Б6).
pub fn package(
    plan: &BuildPlan,
    project_src: &Path,
    openal_dll_src: &Path,
    out_dir: &Path,
    version: &str,
    player: &crate::app::PlayerCfg,
) -> Result<Packaged, String> {
    // Старый манифест читаем ДО записи новой сборки — база дельты.
    let old = delta::read_manifest(out_dir);

    let data = out_dir.join("data");
    let assets = data.join("assets");
    std::fs::create_dir_all(&assets).map_err(|e| format!("{}: создать: {e}", assets.display()))?;
    // Хвосты v1-сборок: .meta-сайдкары больше не копируются (uids.map
    // вместо них) — старые с прошлой сборки подметаем, чтобы в билде
    // не лежало лишнее (плеер с картой их не читает).
    sweep_stale_metas(&assets);

    // Копия с пофайловым хэшем/размером: один проход io::copy — файл не
    // читается в память целиком. .meta-сайдкары не копируются: uid-реестр
    // плеера — один data/uids.map (Б6).
    let mut entries: Vec<(String, u64, u64)> = Vec::new();
    for e in &plan.entries {
        if e.dst.ends_with(".meta") {
            continue;
        }
        let dst = assets.join(&e.dst);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("{}: создать: {err}", parent.display()))?;
        }
        let (size, hash) = copy_with_hash(&e.src, &dst)?;
        entries.push((e.dst.clone(), size, hash));
    }
    let copied = entries.len();

    if !project_src.is_file() {
        return Err(format!(
            "{}: project.gproj не найден",
            project_src.display()
        ));
    }
    std::fs::copy(project_src, data.join("project.gproj")).map_err(|e| e.to_string())?;

    // player.cfg (Б5): пишем только отличный от дефолта конфиг — пустые
    // билды не тащат файл, плеер сам берёт дефолты (borderless, vsync).
    if !player.is_default() {
        let text = serde_yaml_ng::to_string(player).map_err(|e| e.to_string())?;
        std::fs::write(data.join("player.cfg"), text).map_err(|e| e.to_string())?;
    }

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

    // uids.map (Б6): реестр uid плеера вместо .meta-сайдкаров.
    crate::build::uids::write(out_dir, plan)?;

    // Build manifest v2 (Б6): пофайловые хэши/размеры — база дельты.
    let files = delta::manifest_from_entries(&entries);
    let manifest = Manifest {
        version: version.to_string(),
        date: chrono_like_date(),
        hash: delta::manifest_total(&files),
        files,
        project_hash: delta::hash_file(project_src),
        uids_hash: delta::hash_file(&data.join("uids.map")),
        player_cfg_hash: data
            .join("player.cfg")
            .is_file()
            .then(|| delta::hash_file(&data.join("player.cfg")))
            .unwrap_or(0),
    };
    let manifest_text =
        serde_yaml_ng::to_string(&manifest).map_err(|e| format!("манифест: {e}"))?;
    std::fs::write(out_dir.join("build_manifest.yaml"), manifest_text)
        .map_err(|e| format!("build_manifest.yaml: {e}"))?;

    // Дельта-патч поверх предыдущей сборки (Б6): только изменившиеся файлы.
    let delta = match old {
        Some(old_m) => delta::write_patch(&old_m, &manifest, out_dir, project_src)?,
        None => None,
    };

    Ok(Packaged {
        dir: out_dir.to_path_buf(),
        files: copied,
        delta,
    })
}

/// Удалить .meta-хвосты прошлых сборок (v1) рекурсивно; ошибки — не
/// фатально (чужой файл/лок — билд не должен падать на подметании).
fn sweep_stale_metas(dir: &Path) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for e in read.flatten() {
        let p = e.path();
        if p.is_dir() {
            sweep_stale_metas(&p);
        } else if p
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("meta"))
        {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// Копия файла с FNV-1a и размером на выходе (стриминг через [`delta::FnvWriter`]).
fn copy_with_hash(src: &Path, dst: &Path) -> Result<(u64, u64), String> {
    let mut rd =
        std::fs::File::open(src).map_err(|e| format!("{}: открыть: {e}", src.display()))?;
    let wr = std::fs::File::create(dst).map_err(|e| format!("{}: создать: {e}", dst.display()))?;
    let mut w = delta::FnvWriter::new(std::io::BufWriter::new(wr));
    std::io::copy(&mut rd, &mut w)
        .map_err(|e| format!("{} → {}: копия: {e}", src.display(), dst.display()))?;
    w.flush()
        .map_err(|e| format!("{}: запись: {e}", dst.display()))?;
    Ok((w.len, w.hash))
}

/// Дата сборки локальная, «YYYY-MM-DD HH:MM» (без новых зависимостей).
fn chrono_like_date() -> String {
    let (y, mth, d, h, m) = chrono_like_parts();
    format!("{y:04}-{mth:02}-{d:02} {h:02}:{m:02}")
}

/// Части локальной даты: (год, месяц, день, час, минута).
pub fn chrono_like_parts() -> (i64, u32, u32, u32, u32) {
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
    (y, mth as u32, d as u32, h as u32, m as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Б3: end-to-end — собрать «золотой» проект в папку: все файлы
    /// манифеста на месте (data/assets/<dst>), project.gproj в data/,
    /// build manifest v2 записан, OpenAL32.dll рядом, исходников нет.
    /// Первая сборка дельты не пишет; пересборка с изменением — пишет
    /// патч с одним файлом (Б6).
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
        let res = package(
            &plan,
            &t.project(),
            &openal,
            &out,
            "1.2.3",
            &Default::default(),
        )
        .expect("package");
        // .meta-сайдкары в билд не идут (uids.map вместо них) — число
        // файлов сборки меньше числа записей манифеста collect.
        let runtime_count = plan
            .entries
            .iter()
            .filter(|e| !e.dst.ends_with(".meta"))
            .count();
        assert!(runtime_count < plan.file_count());
        assert_eq!(res.files, runtime_count);
        assert!(res.delta.is_none(), "первая сборка — без дельты");

        // Каждый runtime-файл манифеста лежит по своему dst под data/assets/
        // (.meta-сайдкары заменены uids.map).
        for e in &plan.entries {
            if e.dst.ends_with(".meta") {
                assert!(
                    !out.join("data/assets").join(&e.dst).exists(),
                    ".meta не копируется: {}",
                    e.dst
                );
                continue;
            }
            let dst = out.join("data/assets").join(&e.dst);
            assert!(dst.is_file(), "в билде: {}", dst.display());
        }
        assert!(out.join("data/project.gproj").is_file());
        assert!(out.join("OpenAL32.dll").is_file());
        // Дефолтный player.cfg в билд не пишется.
        assert!(!out.join("data/player.cfg").exists());
        // Не-дефолтный — пишется и читается плеером обратно.
        let mut player = crate::app::PlayerCfg::default();
        player.autosave_on_exit = true;
        package(&plan, &t.project(), &openal, &out, "1.2.3", &player).expect("package 2");
        let cfg = std::fs::read_to_string(out.join("data/player.cfg")).unwrap();
        let back: crate::app::PlayerCfg = serde_yaml_ng::from_str(&cfg).unwrap();
        assert!(back.autosave_on_exit && !back.continue_last_save, "{cfg}");

        // Манифест v2: версия, пофайловые записи, хэш project.gproj.
        let m = delta::read_manifest(&out).expect("манифест v2 читается");
        assert_eq!(m.version, "1.2.3");
        assert_eq!(m.files.len(), runtime_count);
        assert_ne!(m.player_cfg_hash, 0, "player.cfg учтён в манифесте");
        assert_ne!(m.uids_hash, 0, "uids.map учтён в манифесте");
        // Б6: .meta в билде нет, реестр — один data/uids.map.
        fn walk_metas(dir: &Path) -> Vec<PathBuf> {
            let mut out = Vec::new();
            let Ok(read) = std::fs::read_dir(dir) else {
                return out;
            };
            for e in read.flatten() {
                let p = e.path();
                if p.is_dir() {
                    out.extend(walk_metas(&p));
                } else if p.extension().is_some_and(|x| x == "meta") {
                    out.push(p);
                }
            }
            out
        }
        assert!(
            walk_metas(&out.join("data/assets")).is_empty(),
            ".meta не должно быть в билде"
        );
        let reg = crate::asset_ids::AssetRegistry::from_uids(
            &std::fs::read_to_string(out.join("data/uids.map")).unwrap(),
        )
        .expect("uids.map парсится");
        assert!(reg.uid_of("scenes/main.ges").is_some(), "сцена в uids.map");
        for e in plan.entries.iter().filter(|e| !e.dst.ends_with(".meta")) {
            assert!(
                m.files.iter().any(|f| f.dst == e.dst && f.size > 0),
                "манифест без {}: {:?}",
                e.dst,
                m.files
            );
        }

        // Б6: пересборка байт-в-байт — дельты нет.
        let again = package(&plan, &t.project(), &openal, &out, "1.2.3", &player).expect("rebuild");
        assert!(again.delta.is_none(), "без изменений патч не пишется");

        // Б6: изменился один runtime-файл — патч ровно с ним.
        let changed = plan
            .entries
            .iter()
            .find(|e| e.src.extension().map_or(false, |x| x == "gtex"))
            .expect("в манифесте есть GTEX")
            .src
            .clone();
        // A texture dependency must remain a valid runtime container. Change
        // one texel rather than replacing the GTEX header with arbitrary bytes.
        let mut image = crate::tex_codec::read_gtex(&changed).expect("fixture GTEX");
        image.levels[0].data[0] ^= 0xff;
        crate::tex_codec::write_gtex(&changed, &image).unwrap();
        let plan2 = crate::build::collect::collect(&p, &t.assets()).expect("collect 2");
        let third = package(&plan2, &t.project(), &openal, &out, "1.2.3", &player)
            .expect("rebuild changed");
        let d = third.delta.expect("патч после изменения");
        assert_eq!(d.added + d.changed, 1, "изменился один файл: {d:?}");
        assert!(d.removed.is_empty());
        assert!(d.dir.join("patch_manifest.yaml").is_file());
        assert!(d.dir.join("build_manifest.yaml").is_file());
        // Изменённый файл лежит в патче по своей структуре.
        let rel = plan2
            .entries
            .iter()
            .find(|e| e.src == changed)
            .expect("файл в манифесте")
            .dst
            .clone();
        assert!(d.dir.join("data/assets").join(&rel).is_file());

        // Исходники не копировались.
        assert!(!out.join("data/assets/meshes/hero.glb").exists());
        assert!(!out.join("data/assets/textures/alb.png").exists());
        // runtime-формы на месте.
        assert!(out
            .join("data/assets/textures/.runtimes/00/0000000000000005.gtex")
            .is_file());
    }
}
