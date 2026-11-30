//! FS-слой браузера: чтение мешей, перемещение/переименование/удаление, retarget редакторов (этап R7: механический вынос из content_browser.rs без изменения логики).
use super::*;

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

/// Путь назначения без затирания: существующий файл → «имя_1.ext» и далее.
pub fn unique_dest(dir: &Path, file_name: &str) -> PathBuf {
    let candidate = dir.join(file_name);
    if !candidate.exists() {
        return candidate;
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
    for i in 1..1000 {
        let candidate = dir.join(format!("{stem}_{i}{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    candidate // крайне маловероятно; затирание — меньшее зло
}

// ─── Перенос и переименование (drag-and-drop, DB1) ───────────────────────

/// Корректность нового имени: не пустое, без разделителей пути, не
/// скрытое (точка в начале — служебные: .meta, .runtimes).
pub(crate) fn valid_entry_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\'])
}

/// Перемещение файла ассета на новый rel: файл + .meta (критичный uid) +
/// .paint + stem-sidecars (.anim.yaml/.bspace.yaml) + runtime-артефакты uid
/// (.glb/.gem/.gtex/.gesk в `.runtimes`). `.meta` переносится ДО основного
/// файла: ошибка — Err без изменения диска; ошибка заведения .meta на новом
/// месте откатывает и файл, и .meta (best effort).
pub(crate) fn fs_move_rel(root: &Path, old_rel: &str, new_rel: &str) -> Result<(), String> {
    let src = root.join(old_rel);
    let dst = root.join(new_rel);
    if !src.is_file() {
        return Err(format!("{ROOT}/{old_rel}: файла нет"));
    }
    if dst.exists() {
        return Err(format!("{ROOT}/{new_rel}: уже существует"));
    }
    // uid/наличие .meta и общий stem — ДО rename: .meta едет как sidecar
    // (ссылки сцен «uid + путь» живут), runtime-файлы находятся по uid, а
    // общий `<stem>.anim.yaml` нельзя уносить, пока рядом остался другой
    // source с тем же stem (.glb/.blend).
    let meta_src = crate::asset_ids::meta_path_of(&src);
    let meta_dst = crate::asset_ids::meta_path_of(&dst);
    let had_meta = meta_src.is_file();
    let old_uid = crate::asset_ids::read_meta(&src).map(|m| m.uid);
    // Папку-источник сканируем только если stem-sidecars реально есть.
    let has_stem_sidecars = stem_sidecar_paths(&src).iter().any(|p| p.is_file());
    let move_stem = has_stem_sidecars && is_mesh_source(&src) && other_stem_source(&src).is_none();
    // fs::rename на Windows требует существующую папку назначения.
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    // 1. Критичный .meta — до файла; при ошибке основной файл не тронут.
    if had_meta {
        if meta_dst.exists() {
            return Err(format!("{ROOT}/{new_rel}.meta: уже существует"));
        }
        if let Err(e) = std::fs::rename(&meta_src, &meta_dst) {
            return Err(format!("{old_rel}: .meta не переехал: {e}"));
        }
    }
    // 2. Основной файл; ошибка — откат уже переехавшей .meta.
    if let Err(e) = std::fs::rename(&src, &dst) {
        if had_meta {
            let _ = std::fs::rename(&meta_dst, &meta_src);
        }
        return Err(format!("{old_rel} → {new_rel}: {e}"));
    }
    // 3. uid обязателен для ассета: валидная переехавшая .meta уже дала uid
    // (не трогаем её лишним refresh); нет/битая — заводим на новом месте.
    // Не вышло — откатываем файл (и .meta, если она была), успеха без uid нет.
    let uid = match (old_uid, crate::asset_ids::meta_kind_of(last_seg(new_rel))) {
        (Some(uid), _) => Some(uid),
        (None, Some(kind)) => match crate::asset_ids::ensure_uid(&dst, kind) {
            Some(uid) => Some(uid),
            None => {
                let _ = std::fs::rename(&dst, &src);
                if had_meta {
                    let _ = std::fs::rename(&meta_dst, &meta_src);
                }
                return Err(format!("{old_rel}: .meta не заведена — перенос отменён"));
            }
        },
        (None, None) => None,
    };
    move_asset_sidecars(&src, &dst, uid, move_stem);
    Ok(())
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

/// Перенос связанных с ассетом файлов вслед за основным: `.paint`, stem-
/// sidecars (если не общие) и runtime-артефакты `.runtimes/<2hex uid>/` с
/// префиксом `{uid:016x}` (.glb/.gem/.gtex/.gesk — кэш конверсий).
/// Отсутствие любого из них — не ошибка; неудача rename логируется.
fn move_asset_sidecars(src: &Path, dst: &Path, uid: Option<u64>, move_stem: bool) {
    let paint_src = graphon_render::paint::paint_sidecar_path(src);
    if paint_src.is_file() {
        let paint_dst = graphon_render::paint::paint_sidecar_path(dst);
        if let Err(e) = std::fs::rename(&paint_src, &paint_dst) {
            log::warn!(".paint не переехал ({}): {e}", src.display());
        }
    }
    if move_stem {
        let from = stem_sidecar_paths(src);
        let to = stem_sidecar_paths(dst);
        for (from, to) in from.iter().zip(to.iter()) {
            if !from.is_file() {
                continue;
            }
            if to.exists() {
                log::warn!("{}: stem-sidecar уже существует", to.display());
                continue;
            }
            if let Err(e) = std::fs::rename(from, to) {
                log::warn!("{} не переехал: {e}", from.display());
            }
        }
    }
    if let Some(uid) = uid {
        move_runtime_files(src, dst, uid);
    }
}

/// Перенос runtime-файлов uid в корзину новой папки source. Имена файлов
/// начинаются с `{uid:016x}` (схема blend/gem/texture), поэтому uid-префикс
/// безопасен: сосед с той же парой `2 hex` чужим префиксом не задет.
/// Пустые старая корзина и `.runtimes` схлопываются.
fn move_runtime_files(src: &Path, dst: &Path, uid: u64) {
    let (Some(from_parent), Some(to_parent)) = (src.parent(), dst.parent()) else {
        return;
    };
    let hex = format!("{:02x}", (uid >> 56) as u8);
    let from = from_parent.join(crate::asset_ids::RUNTIMES_DIR).join(&hex);
    let to = to_parent.join(crate::asset_ids::RUNTIMES_DIR).join(&hex);
    if from == to {
        return; // переименование в той же папке: корзина та же
    }
    let prefix = format!("{uid:016x}");
    let mut moved = false;
    // Перечислитель закрывается до удаления каталога: на Windows открытый
    // handle каталога блокирует remove_dir.
    {
        let Ok(entries) = std::fs::read_dir(&from) else {
            return;
        };
        for e in entries.flatten() {
            let name = e.file_name();
            let is_ours =
                name.to_str().is_some_and(|n| n.starts_with(&prefix)) && e.path().is_file();
            if !is_ours {
                continue;
            }
            if std::fs::create_dir_all(&to).is_err() {
                log::warn!("runtime-папка не создана: {}", to.display());
                break;
            }
            if let Err(err) = std::fs::rename(e.path(), to.join(&name)) {
                log::warn!("runtime {} не переехал: {err}", name.to_string_lossy());
            } else {
                moved = true;
            }
        }
    }
    if moved {
        let empty = |d: &Path| {
            std::fs::read_dir(d)
                .map(|mut it| it.next().is_none())
                .unwrap_or(false)
        };
        if empty(&from) {
            let _ = std::fs::remove_dir(&from);
            let runtimes = from_parent.join(crate::asset_ids::RUNTIMES_DIR);
            if empty(&runtimes) {
                let _ = std::fs::remove_dir(&runtimes);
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
fn unique_copy_dest(dir: &Path, file_name: &str) -> PathBuf {
    let free = |p: &Path| {
        !p.exists()
            && !crate::asset_ids::meta_path_of(p).exists()
            && !graphon_render::paint::paint_sidecar_path(p).exists()
            && (!is_mesh_source(p) || stem_sidecar_paths(p).iter().all(|s| !s.exists()))
    };
    let candidate = dir.join(file_name);
    if free(&candidate) {
        return candidate;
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
    for i in 1..1000 {
        let candidate = dir.join(format!("{stem}_{i}{ext}"));
        if free(&candidate) {
            return candidate;
        }
    }
    candidate // крайне маловероятно; затирание — меньшее зло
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
    let src = root.join(old_rel);
    if !src.is_file() {
        return Err(format!("{ROOT}/{old_rel}: файла нет"));
    }
    let wanted = root.join(new_rel);
    let parent = wanted.parent().unwrap_or(root);
    let name = wanted
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("{ROOT}/{new_rel}: плохое имя"))?;
    std::fs::create_dir_all(parent).map_err(|e| format!("{new_rel}: папка: {e}"))?;
    let dst = unique_copy_dest(parent, name);
    std::fs::copy(&src, &dst).map_err(|e| format!("{old_rel} → {}: {e}", root_rel(root, &dst)))?;
    let copied_uid = crate::asset_ids::copy_meta_fresh_uid(&src, &dst);
    if copied_uid.is_none() {
        log::warn!("копия {}: .meta не заведена", root_rel(root, &dst));
    }
    // Постфикс-пресет копии с `_1` больше не совпадает с исходным именем —
    // фиксируем в .meta фактические настройки источника (в т.ч. когда tex
    // в исходной .meta не было и пресет выводился из имени).
    if copied_uid.is_some()
        && crate::asset_ids::meta_kind_of(name) == Some(crate::asset_ids::MetaKind::Texture)
    {
        let tex = crate::texture_import::tex_settings_of(&src);
        if !crate::asset_ids::set_tex_settings(&dst, &tex) {
            log::warn!(
                "копия {}: настройки текстуры не записаны",
                root_rel(root, &dst)
            );
        }
    }
    let paint_src = graphon_render::paint::paint_sidecar_path(&src);
    if paint_src.is_file() {
        let paint_dst = graphon_render::paint::paint_sidecar_path(&dst);
        if let Err(e) = std::fs::copy(&paint_src, &paint_dst) {
            log::warn!("копия {}: .paint не скопирован: {e}", root_rel(root, &dst));
        }
    }
    let from = stem_sidecar_paths(&src);
    let to = stem_sidecar_paths(&dst);
    if is_mesh_source(&src) {
        for (from, to) in from.iter().zip(to.iter()) {
            if !from.is_file() {
                continue;
            }
            if let Err(e) = std::fs::copy(from, to) {
                log::warn!(
                    "копия {}: {} не скопирован: {e}",
                    root_rel(root, &dst),
                    from.display()
                );
            }
        }
    }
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
    let src = root.join(old_rel);
    let dst = root.join(&new_rel);
    if !src.is_dir() {
        return Err(format!("{ROOT}/{old_rel}: папки нет"));
    }
    if dst.exists() {
        return Err(format!("{ROOT}/{new_rel}: уже существует"));
    }
    std::fs::rename(&src, &dst).map_err(|e| format!("{old_rel} → {new_rel}: {e}"))?;
    Ok(new_rel)
}

/// Безвозвратное удаление файла ассета: файл + sidecar .meta (+ .paint-
/// сайдкар набора кистей, если есть) + runtime-файлы конверсии. Отсутствие
/// sidecar — не ошибка.
pub(crate) fn fs_delete_file(root: &Path, rel: &str) -> Result<(), String> {
    let path = root.join(rel);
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

/// Безвозвратное удаление папки: рекурсивно, вместе с .meta и прочими
/// сайдкарами внутри (лежат рядом с источниками).
pub(crate) fn fs_delete_folder(root: &Path, rel: &str) -> Result<(), String> {
    let path = root.join(rel);
    if !path.is_dir() {
        return Err(format!("{ROOT}/{rel}: папки нет"));
    }
    std::fs::remove_dir_all(&path).map_err(|e| format!("{rel}: {e}"))
}

/// Свободное имя «Новая папка», «Новая папка (2)», (3)… в `dir` и создание
/// каталога. Возвращает rel созданной папки.
pub(crate) fn new_folder_at(root: &Path, dir: &str) -> String {
    let base = "Новая папка";
    for i in 0..1000 {
        let name = if i == 0 {
            base.to_string()
        } else {
            format!("{base} ({})", i + 1)
        };
        let rel = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&rel).exists() {
            if let Err(e) = std::fs::create_dir_all(root.join(&rel)) {
                log::warn!("новая папка {rel}: {e}");
            }
            return rel;
        }
    }
    dir.to_string() // крайне маловероятно
}

/// Открытые из файла редакторы (сцена, шейдер-граф, скрипт) продолжают
/// работать по новому пути — иначе Ctrl+S пересоздаст старый файл.
pub(crate) fn retarget_open_editors(session: &mut EditorSession, old_rel: &str, new_rel: &str) {
    let old = format!("{ROOT}/{old_rel}");
    let new = format!("{ROOT}/{new_rel}");
    if session.scene_path == old {
        session.scene_path = new;
    } else if session.scene_path.starts_with(&format!("{old}/")) {
        let tail = session.scene_path[old.len()..].to_string();
        session.scene_path = format!("{new}{tail}");
    }
    if session.shader_editing.as_deref() == Some(old_rel) {
        session.shader_editing = Some(new_rel.to_string());
    }
    if session.behavior_editing.as_deref() == Some(old_rel) {
        session.behavior_editing = Some(new_rel.to_string());
    }
    if session.ui_tabs.iter().any(|t| t == old_rel) {
        // Мультидок дизайнера (2v волна 4): вкладка и стейт переименованы.
        for t in session.ui_tabs.iter_mut() {
            if t == old_rel {
                *t = new_rel.to_string();
            }
        }
        if let Some(st) = session.ui_stash.remove(old_rel) {
            session.ui_stash.insert(new_rel.to_string(), st);
        }
    }
    if session.ui_editing.as_deref() == Some(old_rel) {
        session.ui_editing = Some(new_rel.to_string());
    }
    if session.ui_panel.loaded.as_deref() == Some(old_rel) {
        session.ui_panel.loaded = Some(new_rel.to_string());
    }
    // SG17c-хвост: панель инстанса — сам открытый .gsm и ссылка на родителя.
    let p = &mut session.shader_panel;
    let dir_old = format!("{old_rel}/");
    let dir_new = format!("{new_rel}/");
    let remap = |s: &str| -> Option<String> {
        if s == old_rel {
            Some(new_rel.to_string())
        } else if s.starts_with(&dir_old) {
            Some(format!("{dir_new}{}", &s[dir_old.len()..]))
        } else {
            None
        }
    };
    if let Some(nu) = remap(p.loaded.as_deref().unwrap_or("")) {
        p.loaded = Some(nu);
    }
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
    let Ok(mut scene) =
        crate::scene::SceneData::from_ges_str(&text, &crate::asset_ids::AssetRegistry::empty())
    else {
        log::warn!("ретаргет {user}: сцена не разбирается — слоты шейдера не переписаны");
        return;
    };
    let mut changed = false;
    for o in &mut scene.objects {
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
    let Ok(after) = scene.to_ges_string(None) else {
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

/// Реакция на дисковое изменение переноса/переименования: свежий реестр
/// (uid-карта), индекс ссылок и кэши панели (листинг, дерево, превью).
pub(crate) fn after_fs_change(world: &mut World, session: &mut EditorSession, old_rel: &str) {
    world.rescan_assets();
    session.refs_dirty = true;
    session.browser.invalidate_asset(old_rel);
    session.browser.tree_dirs.clear();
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
            retarget_open_editors(session, old_rel, &new_rel);
            retarget_instance_parents(world, session, old_rel, &new_rel, false);
            after_fs_change(world, session, old_rel);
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
    let mut report = TransferReport::default();
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for rel in rels {
        if rel.is_empty() || root.join(rel).is_dir() || !seen.insert(rel.as_str()) {
            report.skipped += 1;
            continue;
        }
        let result = if copy {
            fs_copy(root, rel, dest_dir)
        } else {
            fs_move(root, rel, dest_dir)
        };
        match result {
            // move в свою папку — no-op, отдельной пары нет.
            Ok(new_rel) if !copy && new_rel == *rel => report.skipped += 1,
            Ok(new_rel) => report.pairs.push((rel.clone(), new_rel)),
            Err(e) => report.errors.push(e),
        }
    }
    report
}

/// Пакетный перенос/копирование ассетов с явным корнем (тесты гоняют во
/// временном каталоге). После batch — один рескан/инвалидация, чтобы новые
/// имена сразу появились в реестре и сетке. Move дополнительно: настройки
/// браузера (избранное) с записью на диск и ретаргет открытых редакторов/
/// ссылок сцен. Copy не ретаргетит сцены и не меняет выделение. О
/// результате — тосты (подробности ошибок в логе).
pub(crate) fn transfer_assets_in(
    root: &Path,
    world: &mut World,
    session: &mut EditorSession,
    rels: &[String],
    dest_dir: &str,
    copy: bool,
) -> TransferReport {
    let report = transfer_files(root, rels, dest_dir, copy);
    if !report.pairs.is_empty() {
        if !copy {
            for (old, new) in &report.pairs {
                session.browser.settings.replace_asset_rel(old, new);
            }
            session.browser.settings.save();
            for (old, new) in &report.pairs {
                retarget_open_editors(session, old, new);
            }
            // Графы ретаргетятся общим батчем: юзер-сцена могла переехать
            // в этом же наборе — старый rel из session.refs отображается
            // через pairs до чтения файла.
            retarget_instance_parents_batch(root, session, &report.pairs);
            session.refs_dirty = true;
            for (old, new) in &report.pairs {
                log::info!("{old} → {new}");
            }
        }
        // Один рескан и одна панорамная инвалидация на весь батч; копия
        // тоже должна появиться в реестре и сетке сразу.
        world.assets.rescan(root);
        world.asset_db = crate::asset_db::AssetDatabase::scan(root);
        session.browser.invalidate();
        if !copy {
            for (old, _) in &report.pairs {
                session.browser.invalidate_asset(old);
            }
        }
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
pub(crate) fn rename_asset(
    world: &mut World,
    session: &mut EditorSession,
    old_rel: &str,
    new_name: &str,
) {
    match fs_rename(&PathBuf::from(ROOT), old_rel, new_name) {
        Ok(new_rel) if new_rel == old_rel => {}
        Ok(new_rel) => {
            session
                .browser
                .settings
                .replace_asset_rel(old_rel, &new_rel);
            session.browser.settings.save();
            retarget_open_editors(session, old_rel, &new_rel);
            retarget_instance_parents(world, session, old_rel, &new_rel, false);
            after_fs_change(world, session, old_rel);
            log::info!("{old_rel} → {new_rel}");
        }
        Err(e) => log::warn!("переименование: {e}"),
    }
}

/// Переименование папки дерева (inline-редактирование строки).
pub(crate) fn rename_folder(
    world: &mut World,
    session: &mut EditorSession,
    old_rel: &str,
    new_name: &str,
) {
    match fs_rename_dir(&PathBuf::from(ROOT), old_rel, new_name) {
        Ok(new_rel) if new_rel == old_rel => {}
        Ok(new_rel) => {
            session
                .browser
                .settings
                .replace_folder_rel(old_rel, &new_rel);
            session.browser.settings.save();
            retarget_open_editors(session, old_rel, &new_rel);
            retarget_instance_parents(world, session, old_rel, &new_rel, true);
            after_fs_change(world, session, old_rel);
            log::info!("папка {old_rel} → {new_rel}");
        }
        Err(e) => log::warn!("переименование папки: {e}"),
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
    for (rel, is_dir) in &done {
        if !is_dir {
            world.asset_db.remove_rel(rel);
        }
    }
    if !done.is_empty() {
        world.rescan_assets();
        session.refs_dirty = true;
        if session.browser.purge_deleted(&done) {
            session.browser.settings.save();
        }
    }
    if !errors.is_empty() {
        session.add_toast(
            crate::toast::Kind::Error,
            format!("Удаление не удалось: {}", errors.join("; ")),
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
    let rel = new_folder_at(&PathBuf::from(ROOT), dir);
    session.browser.listing = None;
    session.browser.tree_dirs.clear();
    session.browser.expanded.insert(dir.to_string());
    session.browser.editing = Some(rel.clone());
    session.browser.edit_buffer = last_seg(&rel).to_string();
    session.browser.edit_focus_pending = true;
}
