//! FS-слой браузера: чтение мешей, перемещение/переименование/удаление, retarget редакторов (этап R7: механический вынос из content_browser.rs без изменения логики).
use super::*;
mod batch;

/// Имена мешей внутри glTF-файла (JSON читается без загрузки буферов).
/// Неименованные получают «mesh_N»; нечитаемый файл — пустой список.
/// Позиции соответствуют индексам мешей документа (importer берёт имя
/// по mesh.index()). Для списков «для человека» — [`read_visual_mesh_names`].
pub fn read_mesh_names(path: &Path) -> Vec<String> {
    let Ok(doc) = gltf::Gltf::open(path) else {
        return Vec::new();
    };
    doc.meshes()
        .enumerate()
        .map(|(i, m)| m.name().map_or_else(|| format!("mesh_{i}"), str::to_string))
        .collect()
}

/// Визуальные меши source (П3): без коллизионных прокси UCX_/UBX_/USP_ —
/// они не ассеты для спавна/конверсии, их читает конвертер в COLS-блок
/// .gem. ВНИМАНИЕ: позиции НЕ соответствуют индексам документа.
pub fn read_visual_mesh_names(path: &Path) -> Vec<String> {
    read_mesh_names(path)
        .into_iter()
        .filter(|n| crate::gltf::collision_prefix_of(n).is_none())
        .collect()
}

/// Nearest-даунсемпл RGBA8 до вписывания в квадрат `max` (пропорции
/// сохраняются). Миниатюры браузера; движок текстуры тоже сэмплирует
/// nearest — картинка в тайле совпадает с текстурой на объекте.
pub fn downsample_rgba(rgba: &[u8], w: u32, h: u32, max: u32) -> (Vec<u8>, u32, u32) {
    if w <= max && h <= max {
        return (rgba.to_vec(), w, h);
    }
    let scale = max as f32 / w.max(h) as f32;
    let (tw, th) = (
        ((w as f32 * scale).round() as u32).max(1),
        ((h as f32 * scale).round() as u32).max(1),
    );
    let mut out = vec![0u8; (tw * th * 4) as usize];
    for y in 0..th {
        let sy = (((y as f32 + 0.5) / scale) as u32).min(h - 1) as usize;
        for x in 0..tw {
            let sx = (((x as f32 + 0.5) / scale) as u32).min(w - 1) as usize;
            let src = (sy * w as usize + sx) * 4;
            let dst = ((y * tw + x) * 4) as usize;
            out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }
    (out, tw, th)
}

/// Выбор свободного имени: при исчерпании диапазона возвращает ошибку,
/// но никогда не возвращает занятый путь. Проверка не резервирует имя:
/// записывающая сторона обязана использовать create_new.
fn find_unique_dest(
    dir: &Path,
    file_name: &str,
    is_free: impl Fn(&Path) -> bool,
) -> Result<PathBuf, String> {
    if !valid_entry_name(file_name)
        || Path::new(file_name).file_name().and_then(|n| n.to_str()) != Some(file_name)
    {
        return Err(format!("некорректное имя ассета: {file_name}"));
    }
    let candidate = dir.join(file_name);
    if is_free(&candidate) {
        return Ok(candidate);
    }
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("asset");
    let ext = Path::new(file_name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    for i in 1..=u32::MAX {
        let candidate = dir.join(format!("{stem}_{i}{ext}"));
        if is_free(&candidate) {
            return Ok(candidate);
        }
    }
    Err(format!("не удалось выбрать свободное имя для {file_name}"))
}

/// Путь назначения без затирания; результат нужно резервировать через create_new.
pub fn unique_dest(dir: &Path, file_name: &str) -> Result<PathBuf, String> {
    find_unique_dest(dir, file_name, |candidate| !candidate.exists())
}

/// Файловое копирование без перезаписи, с удалением неполного файла при ошибке.
pub(crate) fn copy_file_new(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::io::Write;

    let mut input = std::fs::File::open(src)?;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)?;
    let result = std::io::copy(&mut input, &mut output)
        .and_then(|_| output.flush())
        .and_then(|_| output.sync_all());
    if let Err(error) = result {
        drop(output);
        let _ = std::fs::remove_file(dst);
        return Err(error);
    }
    Ok(())
}

/// Build the source and its sidecars in an owned hidden directory; publish
/// the source last so neither watchers nor a late foreign .meta can race UID
/// creation at the final path. Rollback never unlinks a preexisting sidecar.
pub(crate) fn publish_file_bundle(
    dst: &Path,
    populate: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let dir = dst.parent().ok_or("Недопустимый путь назначения")?;
    let stage = batch::Stage::new(dir)?;
    let source = stage.0.join(dst.file_name().ok_or("Нет имени файла")?);
    populate(&source)?;
    let mut moves = Vec::new();
    for child in std::fs::read_dir(&stage.0).map_err(|e| e.to_string())? {
        let child = child.map_err(|e| e.to_string())?;
        if child.path() != source {
            moves.push((child.path(), dir.join(child.file_name())));
        }
    }
    moves.push((source, dst.to_path_buf()));
    commit_asset_moves(&moves).map(|_| ())
}

/// Mint a missing UID without ever adopting or replacing a sidecar another
/// writer published since preflight. A hard link avoids copying large meshes.
fn install_new_uid(path: &Path, kind: crate::asset_ids::MetaKind) -> Result<(), String> {
    let dir = path.parent().ok_or("Недопустимый путь ассета")?;
    let stage = batch::Stage::new(dir)?;
    let source = stage.0.join(path.file_name().ok_or("Нет имени файла")?);
    std::fs::hard_link(path, &source)
        .or_else(|_| copy_file_new(path, &source))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    crate::asset_ids::ensure_uid(&source, kind).ok_or("Не создан UID")?;
    let sidecar = crate::asset_ids::meta_path_of(path);
    rename_no_replace(&crate::asset_ids::meta_path_of(&source), &sidecar)
        .map_err(|e| format!("{}: {e}", sidecar.display()))
}

/// На Windows MoveFileW отказывает, если назначение появилось после
/// предварительной проверки; std::fs::rename может заменить чужой файл.
#[cfg(windows)]
fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn MoveFileW(existing: *const u16, new: *const u16) -> i32;
    }

    let from_wide: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to_wide: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    if unsafe { MoveFileW(from_wide.as_ptr(), to_wide.as_ptr()) } != 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(windows))]
fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        if to.exists() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "destination exists",
            ));
        }
        return std::fs::rename(from, to);
    }
    std::fs::hard_link(from, to)?;
    if let Err(error) = std::fs::remove_file(from) {
        let _ = std::fs::remove_file(to);
        return Err(error);
    }
    Ok(())
}

// ─── Перенос и переименование (drag-and-drop, DB1) ───────────────────────

/// Корректность нового имени: не пустое, без разделителей пути, не
/// скрытое (точка в начале — служебные: .meta, .runtimes).
pub(crate) fn valid_entry_name(name: &str) -> bool {
    if name.is_empty()
        || name.starts_with('.')
        || name.ends_with(['.', ' '])
        || name.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '#'
                )
        })
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(*prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

pub(crate) use crate::asset_ids::is_redirected;

pub(super) fn checked_rel(root: &Path, rel: &str, allow_root: bool) -> Result<PathBuf, String> {
    let root_meta =
        std::fs::symlink_metadata(root).map_err(|e| format!("{}: {e}", root.display()))?;
    if !root_meta.is_dir() || is_redirected(&root_meta) {
        return Err("Недопустимый корень ассетов".into());
    }
    if rel.is_empty() {
        return if allow_root {
            Ok(root.to_path_buf())
        } else {
            Err("Операция над корнем ассетов запрещена".into())
        };
    }
    let mut path = root.to_path_buf();
    for component in rel.split('/') {
        if !valid_entry_name(component) {
            return Err(format!("Недопустимый путь ассета: {rel}"));
        }
        path.push(component);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if is_redirected(&meta) => {
                return Err(format!(
                    "Переадресованный путь запрещён: {}",
                    path.display()
                ))
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Ok(path)
}

fn check_tree_no_links(path: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if is_redirected(&meta) {
        return Err(format!(
            "Переадресованный путь запрещён: {}",
            path.display()
        ));
    }
    if meta.is_dir() {
        for entry in std::fs::read_dir(path).map_err(|e| format!("{}: {e}", path.display()))? {
            let child = entry.map_err(|e| format!("{}: {e}", path.display()))?;
            check_tree_no_links(&child.path())?;
        }
    }
    Ok(())
}

pub(crate) fn remap_rel(rel: &str, old: &str, new: &str) -> Option<String> {
    if rel == old {
        Some(new.to_string())
    } else {
        rel.strip_prefix(old)
            .and_then(|tail| tail.strip_prefix('/'))
            .map(|tail| format!("{new}/{tail}"))
    }
}

/// Перенос ассета и всех принадлежащих ему sidecar/runtime-файлов как
/// единого плана. При сбое rename выполненные шаги откатываются в обратном
/// порядке, а ошибка сообщает, если часть отката не удалась.
pub(crate) fn fs_move_rel(root: &Path, old_rel: &str, new_rel: &str) -> Result<(), String> {
    let src = checked_rel(root, old_rel, false)?;
    let dst = checked_rel(root, new_rel, false)?;
    if !src.is_file() {
        return Err(format!("{ROOT}/{old_rel}: файла нет"));
    }
    if dst.exists() {
        return Err(format!("{ROOT}/{new_rel}: уже существует"));
    }

    let meta_src = crate::asset_ids::meta_path_of(&src);
    let meta_dst = crate::asset_ids::meta_path_of(&dst);
    let old_uid = crate::asset_ids::read_meta(&src).map(|m| m.uid);
    let had_meta = meta_src.is_file();
    let move_stem = is_mesh_source(&src)
        && stem_sidecar_paths(&src).iter().any(|p| p.is_file())
        && other_stem_source(&src).is_none();

    let mut moves = Vec::new();
    if had_meta {
        moves.push((meta_src, meta_dst.clone()));
    }
    moves.push((src.clone(), dst.clone()));
    let paint_src = graphon_render::paint::paint_sidecar_path(&src);
    if paint_src.is_file() {
        moves.push((paint_src, graphon_render::paint::paint_sidecar_path(&dst)));
    }
    if move_stem {
        for (from, to) in stem_sidecar_paths(&src)
            .into_iter()
            .zip(stem_sidecar_paths(&dst))
        {
            if from.is_file() {
                moves.push((from, to));
            }
        }
    }
    let runtime_source_bucket = if let Some(uid) = old_uid {
        collect_runtime_moves(&src, &dst, uid, &mut moves)?
    } else {
        None
    };

    // Проверяем ВСЕ назначения до первого изменения; оставшаяся гонка с
    // внешним писателем проверяется заново непосредственно перед rename.
    if !had_meta && crate::asset_ids::meta_kind_of(last_seg(new_rel)).is_some() && meta_dst.exists()
    {
        return Err(format!("{}: .meta уже существует", meta_dst.display()));
    }
    for (from, to) in &moves {
        if to.exists() {
            return Err(format!("{}: уже существует", to.display()));
        }
        if !from.is_file() {
            return Err(format!("{}: исходный файл исчез", from.display()));
        }
    }

    let count = commit_asset_moves(&moves)?;
    if old_uid.is_none() {
        if let Some(kind) = crate::asset_ids::meta_kind_of(last_seg(new_rel)) {
            if let Err(cause) = install_new_uid(&dst, kind) {
                let error = rollback_asset_moves(&moves, count);
                return Err(format!(
                    "{old_rel}: .meta не заведена ({cause}) — перенос отменён{error}"
                ));
            }
        }
    }
    if let Some(bucket) = runtime_source_bucket {
        cleanup_empty_runtime_bucket(&bucket);
    }
    Ok(())
}

/// Откат уже выполненных шагов; пустая строка означает успешный откат.
fn rollback_asset_moves(moves: &[(PathBuf, PathBuf)], count: usize) -> String {
    let mut errors = Vec::new();
    for (from, to) in moves[..count].iter().rev() {
        if let Err(e) = rename_no_replace(to, from) {
            errors.push(format!("{} → {}: {e}", to.display(), from.display()));
        }
    }
    if errors.is_empty() {
        String::new()
    } else {
        format!("; ОШИБКИ ОТКАТА: {}", errors.join("; "))
    }
}

fn commit_asset_moves(moves: &[(PathBuf, PathBuf)]) -> Result<usize, String> {
    let mut count = 0;
    for (from, to) in moves {
        let result = if to.exists() {
            Err(format!("{}: уже существует", to.display()))
        } else if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("{}: {e}", parent.display()))
                .and_then(|_| {
                    rename_no_replace(from, to)
                        .map_err(|e| format!("{} → {}: {e}", from.display(), to.display()))
                })
        } else {
            Err(format!("{}: путь без родительского каталога", to.display()))
        };
        if let Err(error) = result {
            let rollback_error = rollback_asset_moves(moves, count);
            return Err(format!("{error}{rollback_error}"));
        }
        count += 1;
    }
    Ok(count)
}

/// `<stem>.anim.yaml` / `<stem>.bspace.yaml` рядом с source (единая схема
/// путей gem_convert: `with_extension(“anim.yaml”)`). Общий helper move/copy.
fn stem_sidecar_paths(source: &Path) -> [PathBuf; 2] {
    [
        source.with_extension("anim.yaml"),
        source.with_extension("bspace.yaml"),
    ]
}

/// Stem-sidecars принадлежат mesh-источникам (.glb/.gltf/.blend/.gem):
/// у текстуры одноимённый `.anim.yaml` переносить/копировать не нужно.
fn is_mesh_source(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .and_then(crate::asset_ids::meta_kind_of)
        == Some(crate::asset_ids::MetaKind::Mesh)
}

/// Другой source-ассет с тем же stem в папке источника: общий
/// `<stem>.anim.yaml`/`.bspace.yaml` нельзя уносить вместе с одним из
/// мешей, пока рядом остаётся второй (.glb/.blend). Сравнение без регистра
/// — Windows-имена регистр не различают.
fn other_stem_source(src: &Path) -> Option<PathBuf> {
    let dir = src.parent()?;
    let stem = src.file_stem()?.to_str()?;
    let entries = std::fs::read_dir(dir).ok()?;
    for e in entries.flatten() {
        let path = e.path();
        if path.as_path() == src || !path.is_file() {
            continue;
        }
        let same_stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case(stem));
        if !same_stem {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if crate::asset_ids::meta_kind_of(&name) == Some(crate::asset_ids::MetaKind::Mesh) {
            return Some(path);
        }
    }
    None
}

/// Подготовка списка runtime-артефактов текущего UID до первого rename.
fn collect_runtime_moves(
    src: &Path,
    dst: &Path,
    uid: u64,
    moves: &mut Vec<(PathBuf, PathBuf)>,
) -> Result<Option<PathBuf>, String> {
    let (Some(from_parent), Some(to_parent)) = (src.parent(), dst.parent()) else {
        return Ok(None);
    };
    let bucket = format!("{:02x}", (uid >> 56) as u8);
    let from = from_parent
        .join(crate::asset_ids::RUNTIMES_DIR)
        .join(&bucket);
    let to = to_parent.join(crate::asset_ids::RUNTIMES_DIR).join(&bucket);
    if from == to || !from.exists() {
        return Ok(None);
    }
    let entries = std::fs::read_dir(&from).map_err(|e| format!("{}: {e}", from.display()))?;
    let prefix = format!("{uid:016x}");
    let mut found = false;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", from.display()))?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(&prefix))
            && entry.file_type().map_err(|e| e.to_string())?.is_file()
        {
            moves.push((entry.path(), to.join(entry.file_name())));
            found = true;
        }
    }
    Ok(found.then_some(from))
}

/// После успешного commit удаляем только пустые каталоги runtime-кэша.
fn cleanup_empty_runtime_bucket(bucket: &Path) {
    let is_empty = |path: &Path| {
        std::fs::read_dir(path)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(false)
    };
    if is_empty(bucket) {
        let _ = std::fs::remove_dir(bucket);
        if let Some(parent) = bucket.parent() {
            if is_empty(parent) {
                let _ = std::fs::remove_dir(parent);
            }
        }
    }
}

/// Перенос файла в папку `dest_dir` (rel; "" — корень) с тем же именем.
/// Перенос в свою папку — no-op (Ok со старым rel).
pub(crate) fn fs_move(root: &Path, old_rel: &str, dest_dir: &str) -> Result<String, String> {
    let new_rel = if dest_dir.is_empty() {
        last_seg(old_rel).to_string()
    } else {
        format!("{dest_dir}/{}", last_seg(old_rel))
    };
    if new_rel == old_rel {
        return Ok(old_rel.to_string());
    }
    fs_move_rel(root, old_rel, &new_rel)?;
    Ok(new_rel)
}

/// rel-путь от корня с «/» (как ключи браузера).
fn root_rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Свободное имя копии: не занято ни файлом, ни его `.meta`, `.paint` и
/// stem-sidecars — иначе копия унаследует чужой uid из осиротевшей меты,
/// покраску или анимационные sidecars.
pub(crate) fn unique_copy_dest(dir: &Path, file_name: &str) -> Result<PathBuf, String> {
    find_unique_dest(dir, file_name, |candidate| {
        !candidate.exists()
            && !crate::asset_ids::meta_path_of(candidate).exists()
            && !graphon_render::paint::paint_sidecar_path(candidate).exists()
            && (!is_mesh_source(candidate)
                || stem_sidecar_paths(candidate)
                    .iter()
                    .all(|sidecar| !sidecar.exists()))
    })
}

/// Копирование файла ассета на `new_rel` без затирания: фактическое имя
/// выбирает [`unique_copy_dest`] (возвращается). Копируются source, `.paint`
/// и stem-sidecars (с новым stem); `.meta` копии получает НОВЫЙ uid, сохраняя
/// настройки импорта/текстуры/материала
/// ([`crate::asset_ids::copy_meta_fresh_uid`]). Для текстур фактические
/// `tex_settings_of(src)` пинятся в .meta копии: суффикс `_1` иначе сменил
/// бы постфикс-пресет. Runtime-кэш не копируется: копия конвертируется
/// заново под свой uid.
pub(crate) fn fs_copy_rel(root: &Path, old_rel: &str, new_rel: &str) -> Result<String, String> {
    let src = checked_rel(root, old_rel, false)?;
    if !src.is_file() {
        return Err(format!("{ROOT}/{old_rel}: файла нет"));
    }
    let wanted = checked_rel(root, new_rel, false)?;
    let parent = wanted.parent().unwrap_or(root);
    let name = wanted
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("{ROOT}/{new_rel}: плохое имя"))?;
    std::fs::create_dir_all(parent).map_err(|e| format!("{new_rel}: папка: {e}"))?;
    let dst = unique_copy_dest(parent, name)?;
    publish_file_bundle(&dst, |staged| {
        copy_file_new(&src, staged)
            .map_err(|e| format!("{old_rel} → {}: {e}", root_rel(root, &dst)))?;
        let copied_uid = crate::asset_ids::copy_meta_fresh_uid(&src, staged);
        if crate::asset_ids::meta_kind_of(name).is_some() && copied_uid.is_none() {
            return Err(format!("{}: не удалось создать .meta копии", dst.display()));
        }
        if copied_uid.is_some()
            && crate::asset_ids::meta_kind_of(name) == Some(crate::asset_ids::MetaKind::Texture)
        {
            let tex = crate::texture_import::tex_settings_of(&src);
            if !crate::asset_ids::set_tex_settings(staged, &tex) {
                return Err(format!("{}: настройки текстуры не записаны", dst.display()));
            }
        }
        let paint = graphon_render::paint::paint_sidecar_path(&src);
        if paint.is_file() {
            copy_file_new(&paint, &graphon_render::paint::paint_sidecar_path(staged))
                .map_err(|e| format!("{}: .paint: {e}", dst.display()))?;
        }
        if is_mesh_source(&src) {
            for (from, to) in stem_sidecar_paths(&src)
                .into_iter()
                .zip(stem_sidecar_paths(staged))
            {
                if from.is_file() {
                    copy_file_new(&from, &to).map_err(|e| format!("{}: {e}", from.display()))?;
                }
            }
        }
        Ok(())
    })?;
    Ok(root_rel(root, &dst))
}

/// Копирование файла в папку `dest_dir` (rel; "" — корень) без затирания:
/// свободное имя выбирается автоматически («имя_1.ext»).
pub(crate) fn fs_copy(root: &Path, old_rel: &str, dest_dir: &str) -> Result<String, String> {
    let new_rel = if dest_dir.is_empty() {
        last_seg(old_rel).to_string()
    } else {
        format!("{dest_dir}/{}", last_seg(old_rel))
    };
    fs_copy_rel(root, old_rel, &new_rel)
}

/// Переименование файла в той же папке.
pub(crate) fn fs_rename(root: &Path, old_rel: &str, new_name: &str) -> Result<String, String> {
    if !valid_entry_name(new_name) {
        return Err(format!("имя «{new_name}» не годится"));
    }
    let new_rel = match parent_of(old_rel) {
        "" => new_name.to_string(),
        p => format!("{p}/{new_name}"),
    };
    if new_rel == old_rel {
        return Ok(old_rel.to_string());
    }
    fs_move_rel(root, old_rel, &new_rel)?;
    Ok(new_rel)
}

/// Переименование папки: дети и их .meta уезжают вместе с каталогом
/// (fs::rename каталога), префиксы ссылок чинит рескан реестра.
pub(crate) fn fs_rename_dir(root: &Path, old_rel: &str, new_name: &str) -> Result<String, String> {
    if !valid_entry_name(new_name) {
        return Err(format!("имя «{new_name}» не годится"));
    }
    let new_rel = match parent_of(old_rel) {
        "" => new_name.to_string(),
        p => format!("{p}/{new_name}"),
    };
    if new_rel == old_rel {
        return Ok(old_rel.to_string());
    }
    let src = checked_rel(root, old_rel, false)?;
    let dst = checked_rel(root, &new_rel, false)?;
    if !src.is_dir() {
        return Err(format!("{ROOT}/{old_rel}: папки нет"));
    }
    if dst.exists() {
        return Err(format!("{ROOT}/{new_rel}: уже существует"));
    }
    check_tree_no_links(&src)?;
    rename_no_replace(&src, &dst).map_err(|e| format!("{old_rel} → {new_rel}: {e}"))?;
    Ok(new_rel)
}

/// Scene placements are authoring data, not a regenerable import cache.
/// Refuse to strand any saved scene, even after the generic deletion prompt.
fn protect_instance_data(root: &Path, rel: &str, folder: bool) -> Result<(), String> {
    let target = rel.to_lowercase();
    if target != "instance" && !target.starts_with("instance/") {
        return Ok(());
    }
    if !folder && !target.ends_with(".gei") {
        return Ok(());
    }
    let inside = format!("{target}/");
    let index = crate::refs_index::RefsIndex::build(root);
    let mut users = std::collections::BTreeSet::new();
    for (used, scenes) in index.users_of {
        let path = used.to_lowercase();
        if path.ends_with(".gei") && (path == target || (folder && path.starts_with(&inside))) {
            users.extend(scenes);
        }
    }
    if !users.is_empty() {
        return Err(format!(
            "Расселение используется сценами: {}. Удалите слой в сцене и сохраните её.",
            users.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(())
}
/// Безвозвратное удаление файла ассета: файл + sidecar .meta (+ .paint-
/// сайдкар набора кистей, если есть) + runtime-файлы конверсии. Отсутствие
/// sidecar — не ошибка.
pub(crate) fn fs_delete_file(root: &Path, rel: &str) -> Result<(), String> {
    let path = checked_rel(root, rel, false)?;
    protect_instance_data(root, rel, false)?;
    if !path.is_file() {
        return Err(format!("{ROOT}/{rel}: файла нет"));
    }
    // uid ДО удаления .meta: runtime-файлы лежат в `<папка>/.runtimes/
    // <2 hex uid>/` и начинаются с `{uid:016x}` (.gem/.gesk/.gtex/.glb) —
    // чистим по префиксу сразу (stale-GC на rescan собрал бы их позже,
    // но мёртвый вес не должен дожидаться rescan'а).
    let uid = crate::asset_ids::read_meta(&path).map(|m| m.uid);
    std::fs::remove_file(&path).map_err(|e| format!("{rel}: {e}"))?;
    let meta = crate::asset_ids::meta_path_of(&path);
    if meta.is_file() {
        let _ = std::fs::remove_file(&meta);
    }
    let paint = graphon_render::paint::paint_sidecar_path(&path);
    if paint.is_file() {
        let _ = std::fs::remove_file(&paint);
    }
    if let Some(uid) = uid {
        remove_runtime_files(&path, uid);
    }
    Ok(())
}

/// Удаление runtime-файлов ассета: в корзине `<папка source>/.runtimes/
/// <2 hex uid>/` убираются файлы с префиксом `{uid:016x}`; пустые корзина
/// и `.runtimes` схлопываются. Префикс безопасен: у каждого ассета свой
/// uid, соседи в корзине (та же пара `2 hex`) чужим префиксом не трогаются.
pub(crate) fn remove_runtime_files(source: &Path, uid: u64) {
    let Some(parent) = source.parent() else {
        return;
    };
    let bucket = parent
        .join(crate::asset_ids::RUNTIMES_DIR)
        .join(format!("{:02x}", (uid >> 56) as u8));
    let prefix = format!("{uid:016x}");
    if let Ok(entries) = std::fs::read_dir(&bucket) {
        for e in entries.flatten() {
            let is_ours = e
                .file_name()
                .to_str()
                .is_some_and(|n| n.starts_with(&prefix));
            if is_ours && e.path().is_file() {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let empty = |d: &Path| {
        std::fs::read_dir(d)
            .map(|mut it| it.next().is_none())
            .unwrap_or(false)
    };
    if empty(&bucket) {
        let _ = std::fs::remove_dir(&bucket);
        let runtimes = parent.join(crate::asset_ids::RUNTIMES_DIR);
        if empty(&runtimes) {
            let _ = std::fs::remove_dir(&runtimes);
        }
    }
}

/// Batch targets are disjoint: selecting a folder and a descendant must
/// not schedule deletion of the descendant a second time.
pub(crate) fn normalize_deletion_targets(mut targets: Vec<(String, bool)>) -> Vec<(String, bool)> {
    targets.sort();
    targets.dedup();
    let folders: Vec<String> = targets
        .iter()
        .filter(|(_, dir)| *dir)
        .map(|(rel, _)| rel.clone())
        .collect();
    targets.retain(|(rel, _)| {
        !folders.iter().any(|folder| {
            rel.strip_prefix(folder.as_str())
                .is_some_and(|tail| tail.starts_with('/'))
        })
    });
    targets
}

pub(crate) fn deletion_users(
    index: &crate::refs_index::RefsIndex,
    targets: &[(String, bool)],
) -> Vec<String> {
    let deleted = |rel: &str| {
        targets.iter().any(|(target, dir)| {
            rel == target
                || (*dir
                    && rel
                        .strip_prefix(target.as_str())
                        .is_some_and(|tail| tail.starts_with('/')))
        })
    };
    let mut users: Vec<String> = index
        .users_of
        .iter()
        .filter(|(rel, _)| deleted(rel))
        .flat_map(|(_, users)| users.iter())
        .filter(|user| !deleted(user))
        .cloned()
        .collect();
    users.sort();
    users.dedup();
    users
}

/// Безвозвратное удаление папки: рекурсивно, вместе с .meta и прочими
/// сайдкарами внутри (лежат рядом с источниками).
pub(crate) fn fs_delete_folder(root: &Path, rel: &str) -> Result<(), String> {
    let path = checked_rel(root, rel, false)?;
    protect_instance_data(root, rel, true)?;
    if !path.is_dir() {
        return Err(format!("{ROOT}/{rel}: папки нет"));
    }
    check_tree_no_links(&path)?;
    std::fs::remove_dir_all(&path).map_err(|e| format!("{rel}: {e}"))
}

/// Свободное имя «Новая папка», «Новая папка (2)», (3)… в `dir` и создание
/// каталога. Возвращает rel созданной папки.
pub(crate) fn new_folder_at(root: &Path, dir: &str) -> Result<String, String> {
    let parent = checked_rel(root, dir, true)?;
    if !parent.is_dir() {
        return Err(format!("{ROOT}/{dir}: папки нет"));
    }
    let base = "Новая папка";
    for i in 0..1000 {
        let name = if i == 0 {
            base.to_string()
        } else {
            format!("{base} ({})", i + 1)
        };
        let rel = if dir.is_empty() {
            name.clone()
        } else {
            format!("{dir}/{name}")
        };
        match std::fs::create_dir(parent.join(&name)) {
            Ok(()) => return Ok(rel),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{rel}: {e}")),
        }
    }
    Err(format!("{ROOT}/{dir}: нет свободного имени папки"))
}

fn remap_camera_stack(
    entries: &mut [crate::scene::CameraPostEntry],
    old: &str,
    new: &str,
    registry: &crate::asset_ids::AssetRegistry,
) {
    for entry in entries {
        // Preserve unresolved UID+fallback byte-for-byte; never rebind it to
        // a different asset occupying the old path. Saving re-stamps known UIDs.
        let graph_path = if entry.graph.uid == 0 {
            Some(entry.graph.path.as_str())
        } else {
            registry.path_of(entry.graph.uid)
        };
        if let Some((path, _)) = graph_path.and_then(|p| remap_ref_string(p, old, new)) {
            entry.graph.path = path;
        }
        for value in entry.params.values_mut() {
            if let graphon_render::shader_graph::SgParamValue::Texture(t) = value {
                if let Some((path, _)) = remap_ref_string(&t.path, old, new) {
                    t.path = path;
                }
            }
        }
    }
}

pub(super) fn retarget_live_camera_stacks(
    world: &mut World,
    session: &mut EditorSession,
    old: &str,
    new: &str,
) {
    let remap_ref = |item: &mut Option<crate::scene::GesRef>| {
        if let Some(asset) = item {
            let from = if asset.uid == 0 {
                Some(asset.path.as_str())
            } else {
                world.assets.path_of(asset.uid)
            };
            if let Some((path, _)) = from.and_then(|p| remap_ref_string(p, old, new)) {
                asset.path = path;
            }
        }
    };
    let remap_state = |s: &mut crate::scene::AdvancedPost| {
        remap_ref(&mut s.lut_asset);
        remap_ref(&mut s.dirt_mask);
    };
    remap_ref(&mut world.scene_lut.selected);
    remap_ref(&mut world.scene_dirt.selected);
    for loaded in &mut session.scenes {
        remap_state(&mut loaded.source.advanced_post);
    }
    for cmd in session.undo.iter_mut().chain(&mut session.redo) {
        cmd.remap_post_assets(&remap_ref);
    }
    if let Some(snapshot) = &mut session.play_snapshot {
        remap_ref(&mut snapshot.scene_lut.selected);
        remap_ref(&mut snapshot.scene_dirt.selected);
    }
    if let Some(ret) = &mut session.play_return {
        remap_ref(&mut ret.snap.scene_lut.selected);
        remap_ref(&mut ret.snap.scene_dirt.selected);
        for loaded in &mut ret.scenes {
            remap_state(&mut loaded.source.advanced_post);
        }
    }
    let remap = |entries: &mut [crate::scene::CameraPostEntry]| {
        remap_camera_stack(entries, old, new, &world.assets);
    };
    let remap_volume = |resource: &mut crate::scene::LocalPostResources| {
        for input in [&mut resource.lut_asset, &mut resource.dirt_mask]
            .into_iter()
            .flatten()
        {
            if let Some(asset) = input.asset_mut() {
                let mut value = Some(asset.clone());
                remap_ref(&mut value);
                if let Some(next) = value {
                    *asset = next;
                }
            }
        }
        remap(&mut resource.post_stack);
    };
    for v in &mut world.post_volumes {
        remap_volume(&mut v.profile.resources);
    }
    for loaded in &mut session.scenes {
        for v in &mut loaded.source.post_volumes {
            remap_volume(&mut v.profile.resources);
        }
    }
    for cmd in session.undo.iter_mut().chain(&mut session.redo) {
        cmd.remap_local_post_assets(&remap_volume);
    }
    for item in &mut session.copied {
        if let crate::editor::CopiedEntity::PostVolume(v) = item {
            remap_volume(&mut v.profile.resources);
        }
    }
    if let Some(snapshot) = &mut session.play_snapshot {
        for v in &mut snapshot.post_volumes {
            remap_volume(&mut v.profile.resources);
        }
    }
    if let Some(ret) = &mut session.play_return {
        for v in &mut ret.snap.post_volumes {
            remap_volume(&mut v.profile.resources);
        }
        for loaded in &mut ret.scenes {
            for v in &mut loaded.source.post_volumes {
                remap_volume(&mut v.profile.resources);
            }
        }
    }
    for camera in &mut world.cameras {
        remap(&mut camera.post_stack);
    }
    for source in &mut session.scenes {
        for camera in &mut source.source.cameras {
            remap(&mut camera.post_stack);
        }
    }
    for command in session.undo.iter_mut().chain(&mut session.redo) {
        command.remap_camera_post_assets(&remap);
    }
    for item in &mut session.copied {
        if let crate::editor::CopiedEntity::Camera(camera) = item {
            remap(&mut camera.post_stack);
        }
    }
    if let Some(snapshot) = &mut session.play_snapshot {
        for camera in &mut snapshot.cameras {
            remap(&mut camera.post_stack);
        }
    }
    if let Some(ret) = &mut session.play_return {
        for camera in &mut ret.snap.cameras {
            remap(&mut camera.post_stack);
        }
        for loaded in &mut ret.scenes {
            for camera in &mut loaded.source.cameras {
                remap(&mut camera.post_stack);
            }
        }
    }
}

/// Открытые из файла редакторы (сцена, шейдер-граф, скрипт) продолжают
/// работать по новому пути — иначе Ctrl+S пересоздаст старый файл.
pub(crate) fn retarget_open_editors(session: &mut EditorSession, old_rel: &str, new_rel: &str) {
    fn path_remap(path: &mut String, old: &str, new: &str) {
        if let Some(rel) = path.strip_prefix("assets/") {
            if let Some(mapped) = remap_rel(rel, old, new) {
                *path = format!("assets/{mapped}");
            }
        } else if let Some(mapped) = remap_rel(path, old, new) {
            *path = mapped;
        }
    }
    path_remap(&mut session.scene_path, old_rel, new_rel);
    for scene in &mut session.scenes {
        path_remap(&mut scene.path, old_rel, new_rel);
    }
    for path in &mut session.recent_scenes {
        path_remap(path, old_rel, new_rel);
    }
    for field in [
        &mut session.shader_editing,
        &mut session.shader_panel.loaded,
        &mut session.behavior_editing,
        &mut session.behavior_panel.loaded,
        &mut session.ui_editing,
        &mut session.ui_panel.loaded,
        &mut session.curve_editing,
        &mut session.curve_draft_rel,
        &mut session.nla_editing,
        &mut session.nla_draft_rel,
        &mut session.machine_editing,
        &mut session.machine_draft_rel,
        &mut session.sequence_editing,
        &mut session.sequence_draft_rel,
        &mut session.input_draft_rel,
    ] {
        if let Some(path) = field {
            path_remap(path, old_rel, new_rel);
        }
    }
    for path in &mut session.ui_tabs {
        path_remap(path, old_rel, new_rel);
    }
    let stash = std::mem::take(&mut session.ui_stash);
    session.ui_stash = stash
        .into_iter()
        .map(|(mut path, mut state)| {
            path_remap(&mut path, old_rel, new_rel);
            if let Some(loaded) = &mut state.loaded {
                path_remap(loaded, old_rel, new_rel);
            }
            (path, state)
        })
        .collect();
    let views = std::mem::take(&mut session.scene_camera_views);
    session.scene_camera_views = views
        .into_iter()
        .map(|(mut path, view)| {
            path_remap(&mut path, old_rel, new_rel);
            (path, view)
        })
        .collect();
}

/// SG17c-хвост: перезаписать parent.path в .gsm-файлах, ссылающихся на
/// перенесённый/переименованный .gsg (точное совпадение или префикс папки).
/// Резолв по uid пережил бы переезд (uid в .meta стабилен), но «Открыть
/// граф», отображение и загрузка по пути должны указывать на новое место.
pub(crate) fn retarget_instance_parents(
    world: &mut World,
    session: &mut EditorSession,
    old_rel: &str,
    new_rel: &str,
    is_dir: bool,
) {
    retarget_instance_parents_in(Path::new(ROOT), world, session, old_rel, new_rel, is_dir);
}

/// Ядро ретаргета с явным корнем (тесты гоняют его во временном каталоге).
pub(crate) fn retarget_instance_parents_in(
    root: &Path,
    world: &mut World,
    session: &mut EditorSession,
    old_rel: &str,
    new_rel: &str,
    is_dir: bool,
) {
    // Ретаргетят родителей-графы и прямые слоты шейдера в .ges/.gesp
    // (путь-строка без uid — после rename протухает, MISSING_SHADER_UID
    // при загрузке сцены).
    if !(old_rel.ends_with(".gsg")
        || old_rel.ends_with(".gsm")
        || old_rel.ends_with(".wgsl")
        || is_dir)
    {
        return;
    }
    if session.refs_dirty {
        session.refs = crate::refs_index::RefsIndex::build_with_project(root, &world.project);
        session.refs_dirty = false;
    }
    // Кандидаты-родители: сам файл и (для папки) все .gsg под новым
    // префиксом, промэпленные назад в старые rel для запроса индекса.
    let mut old_parents: Vec<String> = vec![old_rel.to_string()];
    if is_dir {
        let dir_old = format!("{old_rel}/");
        let dir_new = format!("{new_rel}/");
        let mut stack = vec![root.join(&new_rel).to_string_lossy().into_owned()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p.to_string_lossy().into_owned());
                } else if p.extension().is_some_and(|x| x == "gsg") {
                    let nu = p
                        .strip_prefix(root)
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let ou = format!("{dir_old}{}", &nu[dir_new.len()..]);
                    old_parents.push(ou);
                }
            }
        }
    }
    let mut users: Vec<String> = Vec::new();
    for op in &old_parents {
        users.extend(session.refs.users_of(op).iter().cloned());
    }
    users.sort();
    users.dedup();
    let dir_old = format!("{old_rel}/");
    let dir_new = format!("{new_rel}/");
    for user in users {
        if user.ends_with(".ges") || user.ends_with(".gesp") {
            retarget_scene_shader_slots(root, &user, old_rel, new_rel, &dir_old, &dir_new);
        }
    }
}

/// Пакетный ретаргет ссылок на перенесённые графы: один общий map
/// «старый rel → новый rel». Если сцена и граф переехали одним батчем,
/// индекс (`session.refs`) может всё ещё хранить СТАРЫЙ rel сцены-юзера —
/// перед чтением файла он отображается через пары. Индекс строится
/// лениво один раз, затем по O(users) на перенесённый граф.
pub(crate) fn retarget_instance_parents_batch(
    root: &Path,
    session: &mut EditorSession,
    pairs: &[(String, String)],
) {
    let graphs: Vec<(&str, &str)> = pairs
        .iter()
        .filter(|(old, _)| old.ends_with(".gsg") || old.ends_with(".gsm") || old.ends_with(".wgsl"))
        .map(|(old, new)| (old.as_str(), new.as_str()))
        .collect();
    if graphs.is_empty() {
        return;
    }
    if session.refs_dirty {
        session.refs = crate::refs_index::RefsIndex::build(root);
        session.refs_dirty = false;
    }
    let map: std::collections::HashMap<&str, &str> = pairs
        .iter()
        .map(|(old, new)| (old.as_str(), new.as_str()))
        .collect();
    for (old, new) in graphs {
        let mut users = session.refs.users_of(old).to_vec();
        users.sort();
        users.dedup();
        let dir_old = format!("{old}/");
        let dir_new = format!("{new}/");
        for user in users {
            let user = map
                .get(user.as_str())
                .map(|mapped| (*mapped).to_string())
                .unwrap_or(user);
            if user.ends_with(".ges") || user.ends_with(".gesp") {
                retarget_scene_shader_slots(root, &user, old, new, &dir_old, &dir_new);
            }
        }
    }
}

/// Замена пути в слоте шейдера: точное совпадение или префикс папки
/// (перенос каталога). true — путь переписан. Слот может хранить путь с
/// префиксом «assets/» (так пишет to_ges) — префикс сохраняем.
fn retarget_shader_slot(
    p: &mut String,
    old_rel: &str,
    new_rel: &str,
    dir_old: &str,
    dir_new: &str,
) -> bool {
    let (prefixed, bare) = match p.strip_prefix("assets/") {
        Some(b) => (true, b.to_string()),
        None => (false, p.clone()),
    };
    let new_bare = if bare == old_rel {
        Some(new_rel.to_string())
    } else if let Some(tail) = bare.strip_prefix(dir_old) {
        Some(format!("{dir_new}{tail}"))
    } else {
        None
    };
    match new_bare {
        Some(nb) => {
            *p = if prefixed { format!("assets/{nb}") } else { nb };
            true
        }
        None => false,
    }
}

/// Ретаргет прямых слотов шейдера в .ges/.gesp при rename графа: сцена
/// хранит путь-строку (без uid), иначе следующая загрузка даёт
/// MISSING_SHADER_UID и розовый PBR-фолбэк. Сериализация — путь редактора
/// (to_ges_string(None), тот же при сохранении сцены). Живой мир не трогаем:
/// инстансы держат шейдер по uid, рендер сессии rename не ломает.
fn retarget_scene_shader_slots(
    root: &Path,
    user: &str,
    old_rel: &str,
    new_rel: &str,
    dir_old: &str,
    dir_new: &str,
) {
    let path = root.join(user);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let Ok((mut scene, refs)) =
        crate::scene::gei::index_document(&text, &crate::asset_ids::AssetRegistry::empty())
    else {
        log::warn!("ретаргет {user}: сцена не разбирается — слоты шейдера не переписаны");
        return;
    };
    let mut changed = false;
    for o in scene
        .objects
        .iter_mut()
        .chain(scene.scatter_fields.iter_mut().map(|f| &mut f.owner))
    {
        if let Some(s) = &mut o.material.shader {
            changed |= retarget_shader_slot(s, old_rel, new_rel, dir_old, dir_new);
        }
        for sf in &mut o.surfaces {
            if let Some(s) = &mut sf.material.shader {
                changed |= retarget_shader_slot(s, old_rel, new_rel, dir_old, dir_new);
            }
        }
    }
    if !changed {
        return;
    }
    let mut doc = scene.to_ges(None);
    doc.instance_files = refs;
    let Ok(after) = serde_yaml_ng::to_string(&doc) else {
        return;
    };
    if after == text {
        return;
    }
    if let Err(e) = std::fs::write(&path, &after) {
        log::warn!("ретаргет {user}: {e}");
        return;
    }
    log::info!("ретаргет {user}: слоты шейдера → {new_rel}");
}

/// Publish existing destinations first: the index can transfer tags and discovery
/// time by UID only while the previous path still has a record.
pub(super) fn sync_transfer_index(
    root: &Path,
    world: &mut World,
    pairs: &[(String, String)],
    copy: bool,
    rewritten: &[String],
) {
    let result = (|| -> Result<(), String> {
        for (_, new) in pairs {
            if root.join(new).is_dir() {
                world.reconcile_asset_subtree_in(root, new)?;
            } else {
                refresh_indexed_file(root, world, new)?;
            }
        }
        if !copy {
            for (old, new) in pairs {
                if root.join(new).is_dir() {
                    world.reconcile_asset_subtree_in(root, old)?;
                } else {
                    world.remove_asset_record_in(root, old);
                }
            }
        }
        for rel in rewritten {
            // A same-length path substitution can leave size and second-level
            // mtime unchanged. These are known writes, not passive discovery.
            if crate::asset_ids::meta_kind_of(last_seg(rel)).is_some()
                && world.refresh_asset_record_verified_in(root, rel).is_none()
            {
                return Err(format!("Не обновлена запись {rel}"));
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        log::warn!("Индекс после операции: {error}; выполняется полный перескан");
        world.assets.rescan(root);
        world.asset_db = crate::asset_db::AssetDatabase::scan(root);
    }
    world.refresh_asset_consumers_in(root);
}

fn refresh_indexed_file(root: &Path, world: &mut World, rel: &str) -> Result<(), String> {
    if crate::asset_ids::meta_kind_of(last_seg(rel)).is_some()
        && world.refresh_asset_record_in(root, rel).is_none()
    {
        return Err(format!("Не обновлена запись {rel}"));
    }
    Ok(())
}

fn after_fs_change(
    world: &mut World,
    session: &mut EditorSession,
    old_rel: &str,
    new_rel: &str,
    rewritten: &[String],
) {
    sync_transfer_index(
        Path::new(ROOT),
        world,
        &[(old_rel.into(), new_rel.into())],
        false,
        rewritten,
    );
    session.refs_dirty = true;
    session.browser.invalidate_asset(old_rel);
    session.browser.invalidate_tree();
}

/// Дроп тайла на папку дерева: перенос файла + обновление избранных
/// ассетов, реестра uid и кэшей панели.
pub(crate) fn move_asset(
    world: &mut World,
    session: &mut EditorSession,
    old_rel: &str,
    dest_dir: &str,
) {
    match fs_move(&PathBuf::from(ROOT), old_rel, dest_dir) {
        Ok(new_rel) if new_rel == old_rel => {}
        Ok(new_rel) => {
            session
                .browser
                .settings
                .replace_asset_rel(old_rel, &new_rel);
            session.browser.settings.save();
            retarget_live_camera_stacks(world, session, old_rel, &new_rel);
            retarget_open_editors(session, old_rel, &new_rel);
            let pairs = [(old_rel.to_string(), new_rel.clone())];
            session.browser.remap_file_selection(&pairs);
            session.browser.remap_clipboard(&pairs);
            let old = format!("assets/{old_rel}");
            let new = format!("assets/{new_rel}");
            if let Some(path) = remap_rel(&world.scene_path, &old, &new) {
                world.scene_path = path;
            }
            after_fs_change(world, session, old_rel, &new_rel, &[]);
            log::info!("{old_rel} → {new_rel}");
        }
        Err(e) => log::warn!("перенос: {e}"),
    }
}

/// Итог пакетного переноса/копирования (DB1): успешные пары «старый →
/// новый rel», ошибки по элементам и число пропущенных (пустые/дубли rel,
/// перенос в свою же папку).
#[derive(Default, Debug)]
pub(crate) struct TransferReport {
    pub(crate) pairs: Vec<(String, String)>,
    pub(crate) errors: Vec<String>,
    /// Final paths of documents with rewritten references (including external users).
    pub(super) rewritten: Vec<String>,
    pub(crate) skipped: usize,
}

/// Пакетный перенос/копирование на уровне диска (без мира и сессии).
/// `copy = true` — copy через [`fs_copy`] (конфликт решается свободным
/// именем), иначе move через [`fs_move`] (конфликт — ошибка элемента).
/// Дубли rel, пустые rel и папки (`root.join(rel).is_dir()`) отбрасываются;
/// ошибка одного элемента не останавливает остальные.
pub(crate) fn transfer_files(
    root: &Path,
    rels: &[String],
    dest_dir: &str,
    copy: bool,
) -> TransferReport {
    let index = crate::refs_index::RefsIndex::build(root);
    batch::transfer(root, &index, rels, dest_dir, copy, &[])
}

/// User-facing batch transfer: read-only dependency snapshot precedes mutation.
pub(crate) fn transfer_assets_in(
    root: &Path,
    world: &mut World,
    session: &mut EditorSession,
    rels: &[String],
    dest_dir: &str,
    copy: bool,
) -> TransferReport {
    let index = crate::refs_index::RefsIndex::build_with_project(root, &world.project);
    let open_users = open_reference_documents(session);
    let report = batch::transfer(root, &index, rels, dest_dir, copy, &open_users);
    if !report.pairs.is_empty() {
        if !copy {
            for (old, new) in &report.pairs {
                if root.join(new).is_dir() {
                    session.browser.remap_folder_state(old, new);
                } else {
                    session.browser.settings.replace_asset_rel(old, new);
                    session
                        .browser
                        .remap_file_selection(&[(old.clone(), new.clone())]);
                    session.browser.invalidate_asset(old);
                }
                retarget_live_camera_stacks(world, session, old, new);
                retarget_open_editors(session, old, new);
                let old_scene = format!("assets/{old}");
                let new_scene = format!("assets/{new}");
                if let Some(path) = remap_rel(&world.scene_path, &old_scene, &new_scene) {
                    world.scene_path = path;
                }
            }
            session.browser.settings.save();
            session.browser.remap_clipboard(&report.pairs);
        }
        session.refs_dirty = true;
        sync_transfer_index(root, world, &report.pairs, copy, &report.rewritten);
        session.browser.invalidate();
    } else if report.errors.iter().any(|e| e.contains("ОШИБКИ ОТКАТА")) {
        world.assets.rescan(root);
        world.asset_db = crate::asset_db::AssetDatabase::scan(root);
        session.refs_dirty = true;
        session.browser.invalidate();
    }
    let action = if copy {
        "Копирование"
    } else {
        "Перемещение"
    };
    for e in &report.errors {
        log::warn!("{action}: {e}");
    }
    if !report.pairs.is_empty() && report.errors.is_empty() {
        session.add_toast(
            crate::toast::Kind::Success,
            format!(
                "{}: {}",
                if copy {
                    "Скопировано"
                } else {
                    "Перемещено"
                },
                report.pairs.len()
            ),
        );
    }
    if !report.errors.is_empty() {
        let kind = if report.pairs.is_empty() {
            crate::toast::Kind::Error
        } else {
            crate::toast::Kind::Warn
        };
        let first = report.errors.first().map(String::as_str).unwrap_or("");
        session.add_toast(
            kind,
            if report.pairs.is_empty() {
                format!("{action}: {first}")
            } else {
                format!(
                    "{action}: успешно {}, ошибок {}. Первая ошибка: {first}",
                    report.pairs.len(),
                    report.errors.len()
                )
            },
        );
    }
    if report.skipped > 0 {
        session.add_toast(
            crate::toast::Kind::Warn,
            format!(
                "{action}: пропущено {} (дубли или уже в этой папке)",
                report.skipped
            ),
        );
    }
    report
}

/// То же на рабочем корне `assets/` (точка вызова UI-DnD).
pub(crate) fn transfer_assets(
    world: &mut World,
    session: &mut EditorSession,
    rels: &[String],
    dest_dir: &str,
    copy: bool,
) -> TransferReport {
    transfer_assets_in(Path::new(ROOT), world, session, rels, dest_dir, copy)
}

/// Переименование файла (попап из контекст-меню тайла).
pub(crate) fn rename_entry_in(
    root: &Path,
    index: &crate::refs_index::RefsIndex,
    old_rel: &str,
    new_name: &str,
    open_users: &[String],
) -> Result<String, String> {
    batch::rename_one(root, index, old_rel, new_name, open_users).map(|(new, _)| new)
}
pub(crate) fn rename_asset(
    world: &mut World,
    session: &mut EditorSession,
    old_rel: &str,
    new_name: &str,
) {
    let root = Path::new(ROOT);
    let index = crate::refs_index::RefsIndex::build_with_project(root, &world.project);
    let open_users = open_reference_documents(session);
    match batch::rename_one(root, &index, old_rel, new_name, &open_users) {
        Ok((new_rel, _)) if new_rel == old_rel => {}
        Ok((new_rel, rewritten)) => {
            session
                .browser
                .settings
                .replace_asset_rel(old_rel, &new_rel);
            session.browser.settings.save();
            retarget_live_camera_stacks(world, session, old_rel, &new_rel);
            retarget_open_editors(session, old_rel, &new_rel);
            let pairs = [(old_rel.to_string(), new_rel.clone())];
            session.browser.remap_file_selection(&pairs);
            session.browser.remap_clipboard(&pairs);
            let old = format!("assets/{old_rel}");
            let new = format!("assets/{new_rel}");
            if let Some(path) = remap_rel(&world.scene_path, &old, &new) {
                world.scene_path = path;
            }
            after_fs_change(world, session, old_rel, &new_rel, &rewritten);
            log::info!("{old_rel} → {new_rel}");
        }
        Err(e) => {
            log::warn!("переименование: {e}");
            session.add_toast(crate::toast::Kind::Error, format!("Переименование: {e}"));
        }
    }
}

/// Filesystem rename preflight is intentionally distinct from the diagnostic
/// index. Inspect known authored YAML formats for exact structural asset
/// references, including path-only links. Never substitute arbitrary strings
/// in source code or comments. An ambiguous reference blocks the operation.
fn reference_documents(root: &Path) -> Result<Vec<String>, String> {
    fn walk(root: &Path, path: &Path, out: &mut Vec<String>) -> Result<(), String> {
        for entry in std::fs::read_dir(path).map_err(|e| format!("{}: {e}", path.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let child = entry.path();
            let meta = std::fs::symlink_metadata(&child)
                .map_err(|e| format!("{}: {e}", child.display()))?;
            if is_redirected(&meta) {
                continue;
            }
            if meta.is_dir() {
                walk(root, &child, out)?;
            } else if meta.is_file()
                && matches!(
                    child
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(str::to_ascii_lowercase)
                        .as_deref(),
                    Some(
                        "ges"
                            | "gesp"
                            | "gmat"
                            | "gdm"
                            | "gsg"
                            | "gsf"
                            | "gsm"
                            | "geb"
                            | "gcs"
                            | "gcp"
                            | "gui"
                            | "guivm"
                            | "guit"
                            | "geseq"
                            | "geam"
                            | "genla"
                            | "gdf"
                            | "gdfm"
                            | "geim"
                    )
                )
            {
                out.push(root_rel(root, &child));
            }
        }
        Ok(())
    }
    let mut documents = Vec::new();
    walk(root, root, &mut documents)?;
    documents.sort();
    Ok(documents)
}

fn remap_ref_string(value: &str, old: &str, new: &str) -> Option<(String, String)> {
    let (mut prefix, mut rel) = (String::new(), value);
    while let Some(rest) = rel.strip_prefix("file:") {
        prefix.push_str("file:");
        rel = rest;
    }
    if let Some(rest) = rel.strip_prefix("assets/") {
        prefix.push_str("assets/");
        rel = rest;
    }
    let (rel, fragment) = rel
        .split_once('#')
        .map_or((rel, String::new()), |(path, name)| {
            (path, format!("#{name}"))
        });
    let normalized = rel.replace('\\', "/");
    remap_rel(&normalized, old, new)
        .map(|mapped| (format!("{prefix}{mapped}{fragment}"), normalized))
}

fn is_ref_field(field: &str) -> bool {
    matches!(
        field,
        "shader"
            | "texture"
            | "texture_normal"
            | "texture_mr"
            | "texture_emissive"
            | "texture_height"
            | "normal_texture"
            | "flow_texture"
            | "distortion_texture"
            | "noise_texture"
            | "albedo"
            | "normal"
            | "mr"
            | "material"
            | "mesh"
            | "source"
            | "buffer"
            | "scene"
            | "document"
            | "doc"
            | "view_model"
            | "template"
            | "sky_env"
            | "sky_graph"
            | "ui_doc"
            | "navmesh"
            | "instance_files"
            | "probe_volume_rel"
            | "baked_rel"
            | "heightmap"
            | "noise"
            | "behavior_graph"
            | "post_graphs"
            | "compute_graphs"
            | "sequence"
            | "sequences"
            | "animation_nla"
            | "animation_machine"
            | "skeleton"
            | "parent"
            | "function"
            | "asset"
            | "pass"
            | "clip"
            | "rel"
    )
}

/// Keep texture parameter names opaque: a parameter called "normal" or "name" is
/// still a typed SgParamValue. Only descend into this schema under a camera.
fn camera_ref_field<'a>(ext: &str, parent: &str, key: &'a str) -> (&'a str, bool) {
    if matches!(ext, "ges" | "gesp") {
        match (parent, key) {
            ("post_volume", "profile") => return ("@local-profile", false),
            ("@local-profile", "resources") => return ("@local-resources", false),
            ("advanced_post" | "@local-resources", "lut_asset" | "dirt_mask") => {
                return ("@scene-optics-asset", true)
            }
            ("camera" | "@local-resources", "post_stack") => return ("@camera-stack", false),
            ("@camera-stack", "graph") => return ("@camera-graph", true),
            ("@camera-stack", "params") => return ("@camera-params", false),
            ("@camera-params", _) => return ("@camera-param", true),
            _ => {}
        }
    }
    (key, is_ref_field(key))
}

fn rewrite_ref_yaml(
    value: &mut serde_yaml_ng::Value,
    root: &Path,
    document_ext: &str,
    old: &str,
    new: &str,
    field: &str,
    is_reference: bool,
) -> Result<bool, String> {
    use serde_yaml_ng::Value;
    let mut changed = false;
    match value {
        Value::String(path) => {
            if let Some((mapped, source_rel)) = remap_ref_string(path, old, new) {
                if is_reference {
                    let ambiguous_scalar = matches!(
                        field,
                        "source" | "asset" | "pass" | "parent" | "clip" | "rel" | "normal"
                    ) && !path.starts_with("assets/")
                        && !path.starts_with("file:")
                        && !(field == "normal" && document_ext == "gdm")
                        && !(field == "rel"
                            && matches!(document_ext, "ges" | "gesp")
                            && (source_rel.ends_with(".gepv") || source_rel.ends_with(".gecube")));
                    if ambiguous_scalar || !checked_rel(root, &source_rel, false)?.is_file() {
                        return Err(format!(
                            "Неоднозначная или отсутствующая ссылка: {field} = {path}"
                        ));
                    }
                    *path = mapped;
                    changed = true;
                } else if !matches!(
                    field,
                    "name" | "label" | "description" | "comment" | "title" | "text"
                ) {
                    return Err(format!("Неизвестный тип ссылки: {field} = {path}"));
                }
            }
        }
        Value::Sequence(items) => {
            for item in items {
                changed |=
                    rewrite_ref_yaml(item, root, document_ext, old, new, field, is_reference)?;
            }
        }
        Value::Mapping(map) => {
            let has_uid = map.iter().any(|(key, value)| {
                key.as_str() == Some("uid")
                    && (value.as_u64().is_some()
                        || value.as_str().is_some_and(|s| s.parse::<u64>().is_ok()))
            });
            let map_keys_are_assets = matches!(field, "post_params" | "compute_params");
            let entries = std::mem::take(map);
            for (mut key, mut item) in entries {
                let key_name = key.as_str().unwrap_or("").to_string();
                if map_keys_are_assets {
                    changed |=
                        rewrite_ref_yaml(&mut key, root, document_ext, old, new, field, true)?;
                } else if field != "@camera-params"
                    && key
                        .as_str()
                        .is_some_and(|key| remap_ref_string(key, old, new).is_some())
                {
                    return Err(format!("Неизвестный ключ ссылки: {key_name}"));
                }
                // GesRef and SgAssetRef encode a path with a UID; legacy
                // path-only wrappers have a schema field like shader/source.
                let path_field = key_name == "path" && (has_uid || is_reference);
                let (child, recognized) = camera_ref_field(document_ext, field, &key_name);
                changed |= rewrite_ref_yaml(
                    &mut item,
                    root,
                    document_ext,
                    old,
                    new,
                    child,
                    path_field || recognized,
                )?;
                if map.insert(key, item).is_some() {
                    return Err("Коллизия ключей после переименования".into());
                }
            }
        }
        Value::Tagged(tagged) => {
            changed |= rewrite_ref_yaml(
                &mut tagged.value,
                root,
                document_ext,
                old,
                new,
                field,
                is_reference,
            )?;
        }
        _ => {}
    }
    Ok(changed)
}

struct RefRewrite {
    rel: String,
    before: String,
    after: String,
}

fn folder_reference_plan(
    root: &Path,
    index: &crate::refs_index::RefsIndex,
    old: &str,
    new: &str,
) -> Result<Vec<RefRewrite>, String> {
    let mut indexed_users: HashSet<String> = index
        .users_of
        .iter()
        .filter(|(rel, _)| remap_rel(rel, old, new).is_some())
        .flat_map(|(_, users)| users.iter().cloned())
        .collect();
    if indexed_users.contains(crate::refs_index::PROJECT_USER) {
        return Err("На папку ссылается project.gproj; сначала измените ссылку проекта".into());
    }
    let mut result = Vec::new();
    for rel in reference_documents(root)? {
        let indexed = indexed_users.remove(&rel);
        let path = checked_rel(root, &rel, false)?;
        let before = std::fs::read_to_string(&path).map_err(|e| format!("{rel}: {e}"))?;
        let mut yaml: serde_yaml_ng::Value = match serde_yaml_ng::from_str(&before) {
            Ok(value) => value,
            Err(e)
                if indexed || before.contains(old) || before.contains(&old.replace('/', "\\")) =>
            {
                return Err(format!(
                    "{rel}: не удалось разобрать потенциальную зависимость: {e}"
                ));
            }
            Err(_) => continue,
        };
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let changed = rewrite_ref_yaml(&mut yaml, root, &extension, old, new, "", false)
            .map_err(|e| format!("{rel}: {e}"))?;
        if changed {
            // Detect any unresolved structural references before committing,
            // not after moving the tree.
            let after = serde_yaml_ng::to_string(&yaml).map_err(|e| format!("{rel}: {e}"))?;
            result.push(RefRewrite { rel, before, after });
        } else if indexed {
            return Err(format!(
                "{rel}: ссылка есть в индексе, но безопасный ретаргет не найден"
            ));
        }
    }
    if !indexed_users.is_empty() {
        let mut unsupported: Vec<_> = indexed_users.into_iter().collect();
        unsupported.sort();
        return Err(format!(
            "Не удалось проверить зависимости: {}",
            unsupported.join(", ")
        ));
    }
    Ok(result)
}

fn replace_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let temp = path.with_file_name(format!(
        ".graphon-folder-rename-{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|e| format!("{}: {e}", temp.display()))?;
    let wrote = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    let result = wrote.and_then(|_| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(|e| format!("{}: {e}", path.display()))
}

pub(crate) fn rename_folder_transaction(
    root: &Path,
    index: &crate::refs_index::RefsIndex,
    old: &str,
    name: &str,
    open_users: &[String],
) -> Result<String, String> {
    let src = checked_rel(root, old, false)?;
    if !src.is_dir() || !valid_entry_name(name) {
        return Err(format!("Переименование папки {old}: недопустимое имя/путь"));
    }
    let new = if parent_of(old).is_empty() {
        name.to_string()
    } else {
        format!("{}/{name}", parent_of(old))
    };
    if old == new {
        return Ok(new);
    }
    let dst = checked_rel(root, &new, false)?;
    if dst.exists() {
        return Err(format!("{ROOT}/{new}: уже существует"));
    }
    check_tree_no_links(&src)?;
    let plan = folder_reference_plan(root, index, old, &new)?;
    // A disk rewrite must not be overwritten later by an already open
    // document's stale in-memory snapshot; moving its path alone is fine.
    if let Some(rewrite) = plan.iter().find(|r| {
        open_users
            .iter()
            .any(|p| p == &r.rel || p.strip_prefix("assets/") == Some(r.rel.as_str()))
    }) {
        return Err(format!(
            "Закройте зависимый открытый документ {} перед переименованием",
            rewrite.rel
        ));
    }
    fs_rename_dir(root, old, name)?;
    let mut written: Vec<(String, &[u8])> = Vec::new();
    for rewrite in &plan {
        let rel = remap_rel(&rewrite.rel, old, &new).unwrap_or_else(|| rewrite.rel.clone());
        let result = checked_rel(root, &rel, false).and_then(|path| {
            let current = std::fs::read_to_string(&path).map_err(|e| format!("{rel}: {e}"))?;
            if current != rewrite.before {
                return Err(format!("{rel}: файл изменился после проверки"));
            }
            replace_file_atomic(&path, rewrite.after.as_bytes())
        });
        if let Err(error) = result {
            let mut rollback_errors = Vec::new();
            for (written_rel, original) in written.into_iter().rev() {
                if let Err(e) = checked_rel(root, &written_rel, false)
                    .and_then(|path| replace_file_atomic(&path, original))
                {
                    rollback_errors.push(e);
                }
            }
            if let Err(e) = rename_no_replace(&dst, &src) {
                rollback_errors.push(format!("Откат папки: {e}"));
            }
            return if rollback_errors.is_empty() {
                Err(format!("{error}; переименование отменено"))
            } else {
                Err(format!(
                    "{error}; ОШИБКИ ОТКАТА: {}",
                    rollback_errors.join("; ")
                ))
            };
        }
        written.push((rel, rewrite.before.as_bytes()));
    }
    Ok(new)
}

pub(crate) fn open_reference_documents(session: &EditorSession) -> Vec<String> {
    let mut paths = vec![session.scene_path.clone()];
    paths.extend(session.scenes.iter().map(|scene| scene.path.clone()));
    paths.extend(session.ui_tabs.iter().cloned());
    paths.extend(
        [
            &session.shader_editing,
            &session.shader_panel.loaded,
            &session.behavior_editing,
            &session.behavior_panel.loaded,
            &session.ui_editing,
            &session.ui_panel.loaded,
            &session.curve_editing,
            &session.curve_draft_rel,
            &session.nla_editing,
            &session.nla_draft_rel,
            &session.machine_editing,
            &session.machine_draft_rel,
            &session.sequence_editing,
            &session.sequence_draft_rel,
            &session.input_draft_rel,
        ]
        .into_iter()
        .filter_map(|path| path.as_ref().cloned()),
    );
    paths.extend(session.ui_stash.keys().cloned());
    paths.extend(
        session
            .ui_stash
            .values()
            .filter_map(|state| state.loaded.clone()),
    );
    paths
}

/// Переименование папки дерева (inline-редактирование строки).
pub(crate) fn rename_folder(
    world: &mut World,
    session: &mut EditorSession,
    old_rel: &str,
    new_name: &str,
) {
    let root = Path::new(ROOT);
    let index = crate::refs_index::RefsIndex::build_with_project(root, &world.project);
    let open_users = open_reference_documents(session);
    match batch::rename_one(root, &index, old_rel, new_name, &open_users) {
        Ok((new_rel, _)) if new_rel == old_rel => {}
        Ok((new_rel, rewritten)) => {
            session.browser.remap_folder_state(old_rel, &new_rel);
            session
                .browser
                .remap_clipboard(&[(old_rel.to_string(), new_rel.clone())]);
            session.browser.settings.save();
            retarget_live_camera_stacks(world, session, old_rel, &new_rel);
            retarget_open_editors(session, old_rel, &new_rel);
            let old = format!("assets/{old_rel}");
            let new = format!("assets/{new_rel}");
            if let Some(path) = remap_rel(&world.scene_path, &old, &new) {
                world.scene_path = path;
            }
            after_fs_change(world, session, old_rel, &new_rel, &rewritten);
            log::info!("папка {old_rel} → {new_rel}");
        }
        Err(e) => {
            log::warn!("переименование папки: {e}");
            session.add_toast(
                crate::toast::Kind::Error,
                format!("Переименование папки: {e}"),
            );
        }
    }
}

/// Подтверждённое удаление: файлы/папки с диска, записи из ассет-базы,
/// рескан реестра, чистка кэшей/выделения/избранного панели. Не undoable
/// (как rename/move — история команд у сцены). Мировые библиотеки (меши,
/// текстуры по uid) не трогаем: remove-API нет, объекты продолжат рисовать
/// удалённый меш до перезагрузки сцены (фолбэк — куб/белый), как и при
/// внешнем удалении файла.
pub(crate) fn confirm_delete(
    world: &mut World,
    session: &mut EditorSession,
    targets: Vec<(String, bool)>,
) {
    let root = PathBuf::from(ROOT);
    let mut done: Vec<(String, bool)> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let targets = normalize_deletion_targets(targets);
    for (rel, is_dir) in &targets {
        let r = if *is_dir {
            fs_delete_folder(&root, rel)
        } else {
            fs_delete_file(&root, rel)
        };
        match r {
            Ok(()) => done.push((rel.clone(), *is_dir)),
            Err(e) => errors.push(e),
        }
    }
    if !done.is_empty() {
        let mut recovery = false;
        for (rel, is_dir) in &done {
            if *is_dir {
                if let Err(error) = world.reconcile_asset_subtree_in(&root, rel) {
                    log::warn!("Индекс после удаления {rel}: {error}");
                    recovery = true;
                }
            } else {
                world.remove_asset_record_in(&root, rel);
            }
        }
        if recovery {
            world.rescan_assets();
        } else {
            world.refresh_asset_consumers_in(&root);
        }
        session.refs_dirty = true;
        if session.browser.purge_deleted(&done) {
            session.browser.settings.save();
        }
    }
    if !errors.is_empty() {
        // remove_dir_all may have removed some children before returning Err.
        world.rescan_assets();
        session.refs_dirty = true;
        session.browser.invalidate();
        session.add_toast(
            crate::toast::Kind::Error,
            format!(
                "Удаление не удалось: {}. Проверьте содержимое папки.",
                errors.join("; ")
            ),
        );
    }
    if !done.is_empty() {
        session.add_toast(
            crate::toast::Kind::Success,
            format!("Удалено ассетов: {}", done.len()),
        );
    }
}

/// «Новая папка» в `dir` (rel; "" — корень): создание на диске, сразу
/// inline-переименование новой строки дерева.
pub(crate) fn new_folder(session: &mut EditorSession, dir: &str) {
    let rel = match new_folder_at(Path::new(ROOT), dir) {
        Ok(rel) => rel,
        Err(error) => {
            session.add_toast(
                crate::toast::Kind::Error,
                format!("Создание папки: {error}"),
            );
            return;
        }
    };
    session.browser.invalidate_listing();
    session.browser.invalidate_tree();
    session.browser.expanded.insert(dir.to_string());
    session.browser.editing = Some(rel.clone());
    session.browser.edit_buffer = last_seg(&rel).to_string();
    session.browser.edit_focus_pending = true;
}
