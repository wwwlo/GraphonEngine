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

/// Перемещение файла ассета на новый rel: файл + sidecar .meta (+ свежий
/// runtime-GLB конверсии .blend, этап 15b). Цель проверяется заранее:
/// при ошибке rename состояние на диске не меняется.
pub(crate) fn fs_move_rel(root: &Path, old_rel: &str, new_rel: &str) -> Result<(), String> {
    let src = root.join(old_rel);
    let dst = root.join(new_rel);
    if !src.is_file() {
        return Err(format!("{ROOT}/{old_rel}: файла нет"));
    }
    if dst.exists() {
        return Err(format!("{ROOT}/{new_rel}: уже существует"));
    }
    // Runtime-кэш ищется ДО переименования: fresh_runtime_glb сверяет
    // mtime/size source с .meta — после rename источник «устареет».
    let runtime = if is_blend(&src) {
        crate::blend::fresh_runtime_glb(&src)
    } else {
        None
    };
    // fs::rename на Windows требует существующую папку назначения.
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    std::fs::rename(&src, &dst).map_err(|e| format!("{old_rel} → {new_rel}: {e}"))?;
    // Sidecar .meta — источник uid (14a): переезжает вместе с файлом,
    // чтобы ссылки сцен «uid + путь» продолжили резолвиться. Был без
    // .meta (импортирован вручную) — заводим на новом месте.
    let meta_src = crate::asset_ids::meta_path_of(&src);
    let meta_dst = crate::asset_ids::meta_path_of(&dst);
    if meta_src.is_file() {
        if let Err(e) = std::fs::rename(&meta_src, &meta_dst) {
            log::warn!(".meta не переехал ({old_rel}): {e}");
        }
    } else if let Some(kind) = crate::asset_ids::meta_kind_of(last_seg(new_rel)) {
        crate::asset_ids::ensure_uid(&dst, kind);
    }
    // Runtime-GLB переезжает вместе с .blend, иначе конверсия заново.
    if let Some(rt) = runtime {
        let hex = rt
            .parent()
            .and_then(|p| p.file_name().map(|h| h.to_os_string()));
        let fname = rt.file_name().map(|f| f.to_os_string());
        if let (Some(hex), Some(fname), Some(to_parent)) = (hex, fname, dst.parent()) {
            let to_dir = to_parent.join(crate::asset_ids::RUNTIMES_DIR).join(hex);
            if std::fs::create_dir_all(&to_dir).is_ok() {
                let _ = std::fs::rename(rt, to_dir.join(fname));
            }
        }
    }
    Ok(())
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
    if let Some(nu) = remap(p.instance_loaded.as_deref().unwrap_or("")) {
        p.instance_loaded = Some(nu);
    }
    if let Some(nu) = remap(p.loaded.as_deref().unwrap_or("")) {
        p.loaded = Some(nu);
    }
    // Рабочая копия: родитель переехал — путь в ней тоже.
    if let Some(inst) = p.instance.as_mut() {
        if let Some(nu) = remap(&inst.parent.path) {
            inst.parent.path = nu;
        }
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
        session.refs = crate::refs_index::RefsIndex::build(root);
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
            continue;
        }
        if !user.ends_with(".gsm") {
            continue;
        }
        let path = root.join(&user);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(mut inst) = crate::material_instance::MaterialInstance::from_gsm_str(&text) else {
            continue;
        };
        inst.parent.path = if inst.parent.path == old_rel {
            new_rel.to_string()
        } else if let Some(tail) = inst.parent.path.strip_prefix(&dir_old) {
            format!("{dir_new}{tail}")
        } else {
            continue;
        };
        let Ok(after) = inst.to_gsm_string() else {
            continue;
        };
        if after == text {
            continue;
        }
        if let Err(e) = std::fs::write(&path, &after) {
            log::warn!("ретаргет {user}: {e}");
            continue;
        }
        // Мир: перезагрузка (uid тот же, кэши резолва сбросятся).
        if let Err(e) = world.load_material_instance(&user) {
            log::warn!("ретаргет {user}: {e}");
        }
        log::info!("ретаргет {user}: родитель → {}", inst.parent.path);
    }
}

/// Замена пути в слоте шейдера: точное совпадение или префикс папки
/// (перенос каталога). true — путь переписан. Слот может хранить путь с
/// префиксом «assets/» (так пишет to_ges) — префикс сохраняем.
fn retarget_shader_slot(p: &mut String, old_rel: &str, new_rel: &str, dir_old: &str, dir_new: &str) -> bool {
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
pub(crate) fn move_asset(world: &mut World, session: &mut EditorSession, old_rel: &str, dest_dir: &str) {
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

/// Переименование файла (попап из контекст-меню тайла).
pub(crate) fn rename_asset(world: &mut World, session: &mut EditorSession, old_rel: &str, new_name: &str) {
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
pub(crate) fn rename_folder(world: &mut World, session: &mut EditorSession, old_rel: &str, new_name: &str) {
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
pub(crate) fn confirm_delete(world: &mut World, session: &mut EditorSession, targets: Vec<(String, bool)>) {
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
