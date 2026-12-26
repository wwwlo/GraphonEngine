//! Импорт .blend (этап 7c): конверсия в glTF установленным Blender'ом
//! (`blender -b`), дальше — обычный glTF-путь ([`crate::gltf`]). Новых
//! зависимостей нет: только `std::process::Command`.
//!
//! Поиск Blender: env [`BLENDER_ENV`] → путь из настроек редактора →
//! ассоциация .blend-файлов в
//! реестре (её пишет инсталлятор, для портативной можно прописать руками)
//! → PATH → стандартные пути установки → папка рабочего стола (`blender*`).
//!
//! Результат конверсии — runtime-GLB (этап 15b, аналог data/.runtimes
//! Unigine): `assets/.runtimes/<2 hex uid>/<uid>.glb` рядом с source.
//! Имя = uid source из `.meta`, свежесть — по отпечатку содержимого:
//! хэш source совпадает с записанным в .meta (`runtime.hash`) — GLB
//! используется как есть, Blender не запускается (и не нужен вовсе:
//! runtime коммитится вместе с ассетом). Ссылки всегда указывают на
//! source — разрешение в runtime идёт по uid, GUID-своп Unigine не нужен.
//!
//! Ограничения: экспортируется АКТИВНАЯ сцена файла. Скинned-меши едут со
//! скелетом и клипами (BL1: явные опции анимаций); узлы glTF несут реальные
//! TRS (BL2) — прямые ссылки компонуют мировую матрицу узла при загрузке,
//! «Импорт как сцену» даёт редактируемое дерево. Материалы/текстуры не
//! переносятся (как и у glTF-пути). Модификаторы применяет экспортёр glTF
//! (`export_apply`); Geometry Nodes зависят от версии Blender.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::RwLock;
use std::time::Duration;

use graphon_render::mesh::CpuMesh;

use crate::asset_ids::{self, MetaKind, RUNTIMES_DIR};

pub mod bridge;

/// One private Blender process per asset. Use the bundled add-on even when
/// the editor is launched from a project without a scripts directory.
pub(crate) fn open_in_blender(path: &Path, mesh: Option<&str>) -> Result<(), String> {
    use std::io::Write;
    let blender = find_blender()?;
    if !path.is_file() {
        return Err(format!("Файл не найден: {}", path.display()));
    }
    let source = std::path::absolute(path).map_err(|e| e.to_string())?;
    let editor = std::env::current_exe().map_err(|e| e.to_string())?;
    let script = std::env::temp_dir().join(format!(
        "graphon_blender_{}_{}.py",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let mut file = std::fs::File::create_new(&script).map_err(|e| e.to_string())?;
    let start = (|| {
        file.write_all(include_bytes!("../../../scripts/graphon_blender.py"))?;
        drop(file);
        let mut cmd = Command::new(blender);
        cmd.arg("--disable-autoexec");
        if crate::content_browser::is_blend(&source) {
            cmd.arg(&source);
        }
        cmd.arg("--python")
            .arg(&script)
            .arg("--")
            .arg("--graphon-open")
            .arg(source)
            .arg(editor)
            .arg(mesh.unwrap_or_default())
            .spawn()
    })();
    let mut child = start.map_err(|e| {
        let _ = std::fs::remove_file(&script);
        format!("Не удалось запустить Blender: {e}")
    })?;
    std::thread::spawn(move || {
        let _ = child.wait();
        let _ = std::fs::remove_file(script);
    });
    Ok(())
}

/// Переменная окружения с путём до blender.exe (приоритетнее автодетекта).
pub const BLENDER_ENV: &str = "GRAPHON_BLENDER_PATH";

/// Таймаут одного запуска Blender (генерация фикстуры или конверсия).
const BLENDER_TIMEOUT: Duration = Duration::from_secs(60);

// ─── Поиск Blender ───────────────────────────────────────────────────────

// Импорт доступен до создания UI и из фоновых задач без EditorSession.
static EDITOR_PATH: RwLock<String> = RwLock::new(String::new());

pub(crate) fn set_editor_path(path: &str) {
    path.clone_into(&mut EDITOR_PATH.write().unwrap());
}

pub(crate) fn environment_path() -> Option<PathBuf> {
    std::env::var_os(BLENDER_ENV).map(PathBuf::from)
}

pub(crate) fn editor_path(path: &str) -> Result<Option<PathBuf>, String> {
    let path = path.trim().trim_matches('"');
    if path.is_empty() {
        return Ok(None);
    }
    let path = Path::new(path);
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err("Укажите полный путь к blender.exe".into());
    }
    if !path.is_file() {
        return Err("Файл не найден. Выберите blender.exe или очистите поле".into());
    }
    Ok(Some(path.to_owned()))
}

/// Путь до blender.exe: цепочка автодетекта, см. модульную шапку. Ошибка
/// перечисляет, что именно проверялось — пользователь видит, чем помочь.
pub fn find_blender() -> Result<PathBuf, String> {
    let path = EDITOR_PATH.read().unwrap().clone();
    find_blender_with(environment_path(), &path)
}

fn find_blender_with(environment: Option<PathBuf>, path: &str) -> Result<PathBuf, String> {
    let mut tried: Vec<String> = Vec::new();

    if let Some(p) = environment {
        if p.is_file() {
            return Ok(p);
        }
        tried.push(format!("{BLENDER_ENV}={p:?} (файла нет)"));
    } else {
        tried.push(format!("{BLENDER_ENV} не задана"));
    }

    if let Some(p) = editor_path(path)
        .map_err(|error| format!("Настройки → Основные → Blender 3D ({path}): {error}"))?
    {
        return Ok(p);
    }

    if let Some(p) = blender_from_association() {
        return Ok(p);
    }
    tried.push("ассоциация .blend в реестре (HKCU/HKLM blendfile)".into());

    if let Some(p) = blender_from_path() {
        return Ok(p);
    }
    tried.push("PATH".into());

    for dir in [
        "C:\\Program Files",
        "D:\\Program Files",
        "C:\\Program Files (x86)",
    ] {
        if let Some(p) = newest_blender_in(&PathBuf::from(dir).join("Blender Foundation")) {
            return Ok(p);
        }
    }
    tried.push("Program Files\\Blender Foundation".into());

    if let Some(desktop) = desktop_dir() {
        if let Some(p) = newest_blender_in(&desktop) {
            return Ok(p);
        }
        tried.push(format!("{}\\blender* (нет blender.exe)", desktop.display()));
    }

    Err(format!(
        "Blender не найден. Укажите blender.exe в «Настройки → Основные → Blender 3D» или задайте {BLENDER_ENV}. Проверено: {}",
        tried.join("; ")
    ))
}

/// blender.exe в подкаталогах каталога (шаблоны «Blender 4.2»,
/// «blender-5.2.0»): максимум по имени каталога — свежая версия. None —
/// кандидатов нет.
fn newest_blender_in(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(std::ffi::OsString, PathBuf)> = None;
    if let Ok(read) = std::fs::read_dir(dir) {
        for e in read.flatten() {
            let candidate = e.path().join("blender.exe");
            if candidate.is_file() {
                let name = e.file_name();
                if best.as_ref().is_none_or(|(bn, _)| name > *bn) {
                    best = Some((name, candidate));
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

/// Папка рабочего стола (реестр — путь мог быть перенесён; фолбэк профиль).
fn desktop_dir() -> Option<PathBuf> {
    if let Some(p) = reg_query(
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Shell Folders",
        "Desktop",
    ) {
        let p = PathBuf::from(p);
        if p.is_dir() {
            return Some(p);
        }
    }
    std::env::var_os("USERPROFILE").map(|u| PathBuf::from(u).join("Desktop"))
}

/// Ассоциация .blend-файлов: `blendfile\shell\open\command` (HKCU затем
/// HKLM) → путь до exe. Для портативных установок путь можно указать в редакторе.
fn blender_from_association() -> Option<PathBuf> {
    for hive in [r"HKCU\SOFTWARE\Classes", r"HKLM\SOFTWARE\Classes"] {
        if let Some(cmd) = reg_query(&format!(r"{hive}\blendfile\shell\open\command"), "") {
            if let Some(p) = exe_path_from_command(&cmd) {
                // blender-launcher.exe — обёртка: рядом лежит основной exe.
                if p.file_stem().and_then(|s| s.to_str()) == Some("blender-launcher") {
                    let main = p.with_file_name("blender.exe");
                    if main.is_file() {
                        return Some(main);
                    }
                }
                return Some(p);
            }
        }
    }
    None
}

/// Поиск blender.exe в каталогах PATH.
fn blender_from_path() -> Option<PathBuf> {
    let dirs = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&dirs) {
        let candidate = dir.join("blender.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Значение реестра через reg.exe (без зависимости от winapi-крейтов).
/// `value = ""` — параметр по умолчанию. None — раздел/параметр не найден.
fn reg_query(key: &str, value: &str) -> Option<String> {
    let mut cmd = Command::new("reg");
    cmd.args(["query", key]);
    if value.is_empty() {
        cmd.arg("/ve");
    } else {
        cmd.args(["/v", value]);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_reg_value(&String::from_utf8_lossy(&out.stdout))
}

/// Разбор вывода `reg query`: строка с «REG_SZ», значение — хвост после
/// типа. Пустой хвост (значение по умолчанию не задано) → None.
fn parse_reg_value(stdout: &str) -> Option<String> {
    let line = stdout.lines().find(|l| l.contains("REG_SZ"))?;
    let val = line.split("REG_SZ").nth(1)?.trim();
    if val.is_empty() {
        None
    } else {
        Some(val.to_string())
    }
}

/// Путь до exe из командной строки ассоциации: `"...путь..." "%1"` или
/// `путь %1`. Без кавычек путь с пробелами неоднозначен — пробуются
/// префиксы от длинного к короткому, первый существующий .exe выигрывает.
/// Несуществующий файл — None.
fn exe_path_from_command(cmd: &str) -> Option<PathBuf> {
    let cmd = cmd.trim();
    if let Some(rest) = cmd.strip_prefix('"') {
        let end = rest.find('"')?;
        let p = PathBuf::from(&rest[..end]);
        return p.is_file().then_some(p);
    }
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    (1..=parts.len())
        .rev()
        .filter_map(|n| {
            let candidate = parts[..n].join(" ");
            let p = PathBuf::from(&candidate);
            (candidate.to_ascii_lowercase().ends_with(".exe") && p.is_file()).then_some(p)
        })
        .next()
}

// ─── Конверсия в runtime-GLB ─────────────────────────────────────────────

/// Путь runtime-GLB: `<папка source>/.runtimes/<2 hex uid>/<uid:016x>.glb`.
/// Группировка по префиксу uid — как в Unigine (папки не разрастаются);
/// имя файла = uid source, поэтому переименование source не ломает
/// соответствие.
fn runtime_glb_path(blend: &Path, uid: u64) -> PathBuf {
    let dir = blend
        .parent()
        .unwrap_or(Path::new("."))
        .join(RUNTIMES_DIR)
        .join(format!("{:02x}", (uid >> 56) as u8));
    dir.join(format!("{uid:016x}.glb"))
}

/// Свежий runtime-GLB, если он есть (только чтение — вызов из UI: сетка
/// браузера раскрывает .blend по мешам без запуска Blender и без записи).
/// Свежесть: mtime/размер source совпадают с записанными в .meta (П2:
/// разъехались — верим хэшу контента), хэш source совпадает с отпечатком
/// конверсии И версия конвертера — текущая (BL1).
pub fn fresh_runtime_glb(blend: &Path) -> Option<PathBuf> {
    let meta = asset_ids::read_meta(blend)?;
    let glb = runtime_glb_path(blend, meta.uid);
    let (hash, size, mtime) = (meta.hash?, meta.size?, meta.mtime?);
    let (cur_size, cur_mtime) = asset_ids::size_mtime(blend)?;
    let content_ok =
        (cur_size == size && cur_mtime == mtime) || asset_ids::content_hash(blend) == Some(hash);
    (glb.is_file()
        && content_ok
        && meta.runtime_hash == Some(hash)
        && meta.runtime_conv == Some(asset_ids::CONV_VERSION))
    .then_some(glb)
}

/// Runtime-GLB по необходимости: свежий — берётся как есть (Blender не
/// нужен), устаревший/отсутствующий — конверсия + запись отпечатка в
/// `.meta`. Ошибка содержит хвост вывода Blender.
pub fn ensure_glb(blend: &Path) -> Result<PathBuf, String> {
    if !blend.is_file() {
        return Err(format!("Blender {}: файл недоступен", blend.display()));
    }
    let refreshed = asset_ids::refresh_meta(blend, MetaKind::Mesh)
        .ok_or_else(|| format!("Blender {}: файл не читается", blend.display()))?;
    let uid = refreshed.record.uid;
    let source_hash = refreshed.record.hash.unwrap_or_default();
    let glb = runtime_glb_path(blend, uid);
    // Свежесть: хэш source + версия конвертера (BL1: правка скрипта
    // экспорта устаревает старые GLB без правки source).
    if glb.is_file()
        && refreshed.record.runtime_hash == Some(source_hash)
        && refreshed.record.runtime_conv == Some(asset_ids::CONV_VERSION)
    {
        return Ok(glb);
    }
    let blender = find_blender()?;
    if let Some(dir) = glb.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("Blender {}: папка runtime: {e}", dir.display()))?;
    }

    let started = std::time::Instant::now();
    let mut args: Vec<std::ffi::OsString> = vec![
        "--factory-startup".into(),
        "-b".into(),
        blend.as_os_str().to_owned(),
        "--python-expr".into(),
        export_script(&glb).into(),
    ];
    let out = run_with_timeout(&blender, &mut args)?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if let Some(msg) = stdout.split("GRAPHON_EXPORT_ERROR:").nth(1) {
        return Err(format!(
            "Blender {}: экспорт не удался:{}",
            blend.display(),
            msg.trim_end()
        ));
    }
    if !out.status.success() {
        return Err(format!(
            "Blender {}: код {}, хвост вывода:\n{}",
            blend.display(),
            out.status,
            output_tail(&out.stdout, &out.stderr)
        ));
    }
    if !glb.is_file() || glb.metadata().map(|m| m.len() == 0).unwrap_or(true) {
        return Err(format!(
            "Blender {}: GLB не создан. Хвост вывода:\n{}",
            blend.display(),
            output_tail(&out.stdout, &out.stderr)
        ));
    }
    // Отпечаток конверсии в .meta: следующая загрузка не перезапустит
    // Blender, пока source не изменился.
    if !asset_ids::set_runtime_hash(blend, source_hash) {
        log::warn!(
            "Blender {}: .meta не обновлён — конверсия повторится",
            blend.display()
        );
    }
    log::info!(
        "blend → glb: {} → {} ({:.1} с)",
        blend.display(),
        glb.display(),
        started.elapsed().as_secs_f32()
    );
    Ok(glb)
}

/// Запуск с таймаутом: пайпы вывода дренируют фоновые потоки (иначе
/// переполненный буфер пайпа подвесил бы Blender), основной поток ждёт
/// завершения и убивает процесс по дедлайну.
fn run_with_timeout(
    blender: &Path,
    args: &[std::ffi::OsString],
) -> Result<std::process::Output, String> {
    use std::io::Read;
    let mut child = Command::new(blender)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("запуск {}: {e}", blender.display()))?;
    let drain = |pipe: Option<std::process::ChildStdout>,
                 pipe_err: Option<std::process::ChildStderr>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            if let Some(mut pipe) = pipe_err {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        })
    };
    let stdout = drain(child.stdout.take(), None);
    let stderr = drain(None, child.stderr.take());

    let deadline = std::time::Instant::now() + BLENDER_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return Ok(std::process::Output {
                    status,
                    stdout: stdout.join().unwrap_or_default(),
                    stderr: stderr.join().unwrap_or_default(),
                });
            }
            Ok(None) => {}
            Err(e) => return Err(format!("ожидание blender: {e}")),
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            // Потоки-дрены дочитаются после закрытия пайпов — забираем их,
            // чтобы не висели.
            let _ = stdout.join();
            let _ = stderr.join();
            return Err(format!(
                "Blender {}: таймаут {} с",
                blender.display(),
                BLENDER_TIMEOUT.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Хвост stdout+stderr для сообщений об ошибках (Blender болтлив).
fn output_tail(stdout: &[u8], stderr: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(stderr).into_owned();
    text.push_str(&String::from_utf8_lossy(stdout));
    let text = text.trim_end();
    if text.len() <= 800 {
        return text.to_string();
    }
    let cut = text
        .char_indices()
        .rev()
        .nth(800)
        .map(|(i, _)| i)
        .unwrap_or(0);
    format!("…{}", &text[cut..])
}

/// Python-скрипт экспорта: GLB со скинами, анимациями и РЕАЛЬНЫМИ
/// трансформами узлов (BL2: запекание мировых трансформов в вершины убрано —
/// движок компонует поворот/масштаб узла при прямой загрузке, пивот остаётся
/// в нуле, а «Импорт как сцену» получает редактируемые ноды с локальными
/// TRS). Скинned-меши (арматурный модификатор или арматура-родитель)
/// обрабатываются так же — их вершины и так живут в пространстве арматуры.
/// Опции экспортёра спрашиваются у самого оператора (интроспекция RNA) —
/// имена опций плавают между версиями Blender; анимационные фиксируются
/// явно: дефолты не гарантированы, а CUBICSPLINE движок пропускает —
/// сэмплируем в LINEAR на экспорте. `@OUT@` заменяется путём результата.
pub fn export_script(out: &Path) -> String {
    format!(
        r#"import bpy, sys
out = r"@OUT@"
try:
    if bpy.context.mode != 'OBJECT':
        bpy.ops.object.mode_set(mode='OBJECT')
    meshes = [o for o in bpy.data.objects if o.type == 'MESH']
    if not meshes:
        print("GRAPHON_EXPORT_ERROR: в сцене нет меш-объектов")
        sys.exit(1)
    for o in meshes:
        if o.data.users > 1:
            o.data = o.data.copy()
        # Имя меша = имя объекта: ссылка "file:x.blend#ИмяОбъекта" резолвится.
        o.data.name = o.name
    kw = {{'filepath': out, 'export_format': 'GLB'}}
    props = set(bpy.ops.export_scene.gltf.get_rna_type().properties.keys())
    if 'export_apply' in props:
        kw['export_apply'] = True
    if 'export_selected_objects' in props:
        kw['export_selected_objects'] = False
    if 'export_materials' in props:
        kw['export_materials'] = 'EXPORT'
    if 'export_image_format' in props:
        # Нужен PNG (движок читает только его), но не во всех версиях он есть
        # в enum (5.x: AUTO/JPEG/WEBP/NONE) — там берём AUTO.
        eitems = bpy.ops.export_scene.gltf.get_rna_type().properties['export_image_format'].enum_items
        kw['export_image_format'] = 'PNG' if 'PNG' in eitems.keys() else 'AUTO'
    if 'export_yup' in props:
        kw['export_yup'] = True
    # Цвет вершин (BL5): дефолт MATERIAL рисует фейковый белый COLOR_0,
    # когда материал не ссылается на атрибут (настоящий цвет уходит в
    # COLOR_1, движок читает COLOR_0) — форсим активный атрибут.
    if 'export_vertex_color' in props:
        kw['export_vertex_color'] = 'ACTIVE'
    # Анимации и скины (BL1): дефолты экспортёра плавают между версиями.
    if 'export_animations' in props:
        kw['export_animations'] = True
    if 'export_skins' in props:
        kw['export_skins'] = True
    if 'export_animation_mode' in props:
        kw['export_animation_mode'] = 'ACTIONS'
    if 'export_sampling' in props:
        kw['export_sampling'] = True
    if 'export_sampling_interpolation_function' in props:
        kw['export_sampling_interpolation_function'] = 'LINEAR'
    bpy.ops.export_scene.gltf(**kw)
except Exception as e:
    print("GRAPHON_EXPORT_ERROR:", e)
    sys.exit(1)
"#
    )
    .replace("@OUT@", &out.to_string_lossy())
}

// ─── Загрузка по сценовой ссылке ─────────────────────────────────────────

/// Загрузка по ссылке "file:путь.blend#ИмяОбъекта" (имя опционально —
/// первый меш). Имя в библиотеке = полная ссылка: round-trip RON стабильный.
pub fn load_blend_ref(r#ref: &str) -> Result<(String, CpuMesh), String> {
    let rest = r#ref
        .strip_prefix("file:")
        .ok_or_else(|| format!("«{ref}»: не file-ссылка"))?;
    let (path, name) = match rest.split_once('#') {
        Some((p, n)) => (p, Some(n)),
        None => (rest, None),
    };
    load_blend_mesh(path, name).map(|cpu| (r#ref.to_string(), cpu))
}

/// Конверсия (кэш) + загрузка меша из результата. `name = None` — первый.
/// Прямая ссылка (BL2): геометрия в файле локальная — поворот и масштаб
/// узла запекаются в вершины здесь, пивот остаётся в нуле (тесты и внешние
/// вызовы видят автора).
pub fn load_blend_mesh(path: &str, name: Option<&str>) -> Result<CpuMesh, String> {
    let resolved = crate::gltf::resolve_asset_path(path);
    let path = resolved.to_str().unwrap_or(path);
    let glb = ensure_glb(Path::new(path))?;
    let mut cpu = crate::gltf::load_gltf_mesh(glb.to_str().unwrap_or_default(), name)
        .map(|(cpu, _surfaces, _morphs)| cpu)
        .map_err(|e| {
            e.replace(
                &format!("glTF {}:", glb.display()),
                &format!("Blender {path}:"),
            )
        })?;
    let ref_str = match name {
        Some(n) => format!("file:{path}#{n}"),
        None => format!("file:{path}"),
    };
    if let Some(m) = crate::gltf::node_rot_scale_of_ref(&ref_str) {
        crate::gltf::bake_world_matrix(&mut cpu, &m);
    }
    Ok(cpu)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runtime-путь: рядом с source, папка = 2 hex старших байта uid,
    /// имя = полный uid.
    #[test]
    fn runtime_path_groups_by_uid_prefix() {
        let blend = Path::new("somewhere/модель.blend");
        let p = runtime_glb_path(blend, 0xAB12_3456_7890_CDEF);
        assert_eq!(
            p,
            Path::new("somewhere/.runtimes/ab/ab1234567890cdef.glb"),
            "папка — 2 hex префикс, имя — uid"
        );
    }

    /// Разбор вывода reg query: значение после REG_SZ, пустое — None.
    #[test]
    fn reg_output_parsing() {
        let out = "HKEY_CURRENT_USER\\...\\Shell Folders\n\n    Desktop    REG_SZ    D:\\Destop\n";
        assert_eq!(parse_reg_value(out), Some("D:\\Destop".to_string()));
        assert_eq!(
            parse_reg_value("    (значение не задано)    REG_SZ    \n"),
            None
        );
        assert_eq!(parse_reg_value("no match here"), None);
    }

    #[test]
    fn blender_path_precedence_and_invalid_override() {
        let exe = std::env::current_exe().unwrap();
        let missing = exe.with_extension("missing.exe");
        let quoted = format!(" \"{}\" ", exe.display());
        assert_eq!(find_blender_with(Some(exe.clone()), "bad").unwrap(), exe);
        assert_eq!(
            find_blender_with(Some(missing.clone()), &quoted).unwrap(),
            exe
        );
        assert_eq!(find_blender_with(None, &quoted).unwrap(), exe);
        assert!(find_blender_with(None, missing.to_str().unwrap())
            .unwrap_err()
            .contains("Файл не найден"));
        assert!(editor_path("blender.exe").is_err());
        assert!(editor_path("  ").unwrap().is_none());
    }

    /// Путь из команды ассоциации: в кавычках и без.
    #[test]
    fn command_path_extraction() {
        assert_eq!(
            exe_path_from_command(r#""C:\Program Files\Blender\blender.exe" "%1""#),
            None,
            "путь не существует → None"
        );
        // Существующий путь: берём сам тестовый исполняемый.
        let me = std::env::current_exe().unwrap();
        let quoted = format!("\"{}\" \"%1\"", me.display());
        assert_eq!(exe_path_from_command(&quoted), Some(me.clone()));
        let bare = format!("{} %1", me.display());
        assert_eq!(exe_path_from_command(&bare), Some(me));
        assert_eq!(exe_path_from_command(""), None);
    }

    /// Экспортный скрипт: путь результата внутри, ключевые шаги на месте.
    #[test]
    fn script_embeds_output_path() {
        let s = export_script(Path::new(r"C:\temp\out dir\x.glb"));
        assert!(s.contains(r#"out = r"C:\temp\out dir\x.glb""#));
        // BL2: запекания трансформов больше нет — узлы несут реальные TRS.
        assert!(!s.contains("transform_apply"));
        assert!(s.contains("export_scene.gltf"));
        assert!(s.contains("GRAPHON_EXPORT_ERROR"));
        // BL1: скины/анимации — явно.
        assert!(s.contains("export_animations"));
        assert!(s.contains("export_skins"));
        assert!(s.contains("'ACTIONS'"));
        assert!(
            s.contains("'LINEAR'"),
            "сэмпл в LINEAR (CUBICSPLINE движок пропускает)"
        );
    }

    /// Ошибки понятны и без Blender: несуществующий файл, не-file-ссылка.
    #[test]
    fn load_errors_are_actionable() {
        let err = load_blend_ref("file:нет_такого.blend#Куб").unwrap_err();
        assert!(err.contains("нет_такого.blend"), "{err}");
        assert!(err.contains("файл недоступен"), "{err}");
        let err = load_blend_ref("сцена:что-то").unwrap_err();
        assert!(err.contains("не file-ссылка"), "{err}");
    }

    /// Интеграция (требует Blender; без него — тихий пропуск): файл с
    /// двумя кубами по Z конвертируется в Y-up GLB, оба меша резолвятся,
    /// кириллические имена переживают конверсию; runtime лежит в
    /// `.runtimes/<префикс uid>/<uid>.glb`, свежесть — без повторного
    /// запуска Blender (mtime не меняется), UI-проверка fresh_runtime_glb
    /// видит его сразу после конверсии. Краска вершин «Верхнего» доезжает
    /// COLOR_0 (BL5, не фейковый белый дефолта MATERIAL).
    #[test]
    fn blend_converts_and_loads() {
        let Ok(blender) = find_blender() else {
            eprintln!("пропуск: Blender не найден");
            return;
        };
        let t = std::env::temp_dir().join(format!("graphon_blend_it_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(&t).unwrap();
        let blend = t.join("столбик.blend");
        let make = format!(
            r#"import bpy
bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.mesh.primitive_cube_add(size=1, location=(0, 0, 0))
bpy.context.object.name = "Нижний"
mat = bpy.data.materials.new("Красный")
mat.use_nodes = True
bsdf = mat.node_tree.nodes["Principled BSDF"]
bsdf.inputs["Base Color"].default_value = (0.8, 0.1, 0.1, 1.0)
bpy.context.object.data.materials.append(mat)
bpy.ops.mesh.primitive_cube_add(size=1, location=(0, 0, 3))
bpy.context.object.name = "Верхний"
# BL5: краска вершин у меша без материала — активный атрибут должен
# приехать COLOR_0 (красный), а не фейковый белый от дефолта MATERIAL.
vc = bpy.context.object.data.color_attributes.new(name="VC", type='FLOAT_COLOR', domain='POINT')
for i in range(len(bpy.context.object.data.vertices)):
    vc.data[i].color = (1.0, 0.0, 0.0, 1.0)
bpy.ops.wm.save_as_mainfile(filepath=r"{}")
"#,
            blend.display()
        );
        let out = Command::new(&blender)
            .args(["-b", "--python-expr", &make])
            .output()
            .expect("запуск blender для фикстуры");
        assert!(
            out.status.success(),
            "фикстура не создалась: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        let glb = ensure_glb(&blend).expect("конверсия");
        assert!(
            glb.to_string_lossy()
                .replace('\\', "/")
                .contains(".runtimes/"),
            "runtime в .runtimes: {}",
            glb.display()
        );
        assert!(
            glb.file_stem().and_then(|s| s.to_str()).map_or(false, |s| {
                s.len() == 16 && s.chars().all(|c| c.is_ascii_hexdigit())
            }),
            "имя runtime = uid: {}",
            glb.file_name().unwrap().to_string_lossy()
        );
        let glb_mtime = glb.metadata().unwrap().modified().unwrap();
        let glb2 = ensure_glb(&blend).expect("повторная конверсия");
        assert_eq!(glb, glb2);
        assert_eq!(
            glb_mtime,
            glb2.metadata().unwrap().modified().unwrap(),
            "свежий runtime не пересоздаётся"
        );
        // UI-проверка (только чтение) видит свежий runtime.
        assert_eq!(fresh_runtime_glb(&blend), Some(glb.clone()));

        let (name, cpu) =
            load_blend_ref(&format!("file:{}#Верхний", blend.display())).expect("верхний");
        assert!(name.ends_with("#Верхний"));
        assert_eq!(cpu.indices.len() % 3, 0);
        assert!(!cpu.vertices.is_empty());
        // Y-up: пивот сброшен — «Верхний» (в Blender стоял на Z=3) грузится
        // в нуле, куб размера 1 даёт max_y = 0.5; по Z — низко.
        let max_y = cpu.vertices.iter().map(|v| v[1]).fold(f32::MIN, f32::max);
        let max_z = cpu.vertices.iter().map(|v| v[2]).fold(f32::MIN, f32::max);
        assert!(
            (max_y - 0.5).abs() < 1e-3,
            "max_y = {max_y} (ожидалось 0.5 — пивот в нуле)"
        );
        assert!(
            max_z < 0.6,
            "max_z = {max_z} (ожидался тонкий столбик по Z)"
        );
        // Нормали единичные.
        for v in &cpu.vertices {
            let len = (v[3] * v[3] + v[4] * v[4] + v[5] * v[5]).sqrt();
            assert!((len - 1.0).abs() < 1e-4, "нормаль {len}");
        }
        // BL5: краска вершин доезжает COLOR_0 — «Верхний» весь красный.
        for (i, v) in cpu.vertices.iter().enumerate() {
            let c = &v[12..16];
            assert!(
                c[0] > 0.99 && c[1] < 0.01 && c[2] < 0.01 && c[3] > 0.99,
                "вершина {i}: {c:?} (ожидался красный COLOR_0, не фейковый белый)"
            );
        }
        // Несуществующее имя — ошибка со списком доступных.
        let err = load_blend_ref(&format!("file:{}#НетТакого", blend.display())).unwrap_err();
        assert!(err.contains("НетТакого"), "{err}");

        // BL2: узлы GLB несут реальные TRS, но ссылка отдаёт только
        // поворот/масштаб — позиция узла сброшена (пивот в нуле), у кубов
        // без поворота матрица единичная даже у «Верхнего» (он на Z=3).
        let m_top =
            crate::gltf::node_rot_scale_of_ref(&format!("file:{}#Верхний", blend.display()))
                .expect("матрица верхнего");
        assert!(m_top.abs_diff_eq(glam::Mat4::IDENTITY, 1e-5), "{m_top:?}");
        let m_bottom =
            crate::gltf::node_rot_scale_of_ref(&format!("file:{}#Нижний", blend.display()))
                .expect("матрица нижнего");
        assert!(
            m_bottom.abs_diff_eq(glam::Mat4::IDENTITY, 1e-5),
            "{m_bottom:?}"
        );
        let glb = fresh_runtime_glb(&blend).expect("GLB есть");
        let (local_top, _, _) =
            crate::gltf::load_gltf_mesh(glb.to_str().unwrap(), Some("Верхний")).unwrap();
        let local_max_y = local_top
            .vertices
            .iter()
            .map(|v| v[1])
            .fold(f32::MIN, f32::max);
        assert!(
            (local_max_y - 0.5).abs() < 1e-3,
            "локальный куб в нуле: max_y = {local_max_y}"
        );

        // BL3: PBR-факторы едут из Blender (экспорт материалов EXPORT) —
        // «Нижний» красный, «Верхний» без материала — дефолт движка.
        // Текстуры здесь нет (extraction покрыт тестом импортера, чтобы не
        // плодить assets/ в CWD тестов).
        let mats = crate::gltf::mesh_materials(&glb, "столбик");
        let red = mats
            .iter()
            .find(|m| m.mesh == "Нижний")
            .expect("материал нижнего");
        assert!(
            (red.albedo[0] - 0.8).abs() < 1e-4,
            "albedo {:?}",
            red.albedo
        );
        assert!(
            (red.albedo[1] - 0.1).abs() < 1e-4,
            "albedo {:?}",
            red.albedo
        );
        assert!(red.has_material, "флаг материала");
        let bare = mats.iter().find(|m| m.mesh == "Верхний").expect("верхний");
        assert!(!bare.has_material, "верхний без материала");

        // П2: переписывание тем же контентом (пляска mtime) не роняет
        // свежесть — верим хэшу, а не временим файла.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let same = std::fs::read(&blend).unwrap();
        std::fs::write(&blend, &same).unwrap();
        assert_eq!(
            fresh_runtime_glb(&blend),
            Some(glb.clone()),
            "хэш спас свежесть при разъехавшемся mtime"
        );

        // Внешняя правка source: runtime устарел — fresh не отдаёт его.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&blend, b"not a blend, but content differs").unwrap();
        assert_eq!(
            fresh_runtime_glb(&blend),
            None,
            "изменившийся source устарил runtime"
        );

        let _ = std::fs::remove_dir_all(&t);
    }

    /// Интеграция скинned-рига (BL1; требует Blender, без него — пропуск):
    /// файл с арматурой (2 кости, keyframe поворота кости 2) и мешем с
    /// vertex-группой конвертируется вместе со скином и клипом. Регрессия
    /// IBM-ремапа (BL1): в бинд-позе палитра единична — вершины на месте
    /// (с перепутанными инверсами bind «плывёт» молча); в середине клипа
    /// кость поворачивается — вершины уезжают.
    #[test]
    fn blend_skinned_rig_converts_with_animation() {
        let Ok(blender) = find_blender() else {
            eprintln!("пропуск: Blender не найден");
            return;
        };
        let t = std::env::temp_dir().join(format!("graphon_blend_skin_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(&t).unwrap();
        let blend = t.join("риг.blend");
        let make = format!(
            r#"import bpy, math
bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.object.armature_add(location=(0, 0, 0))
arm = bpy.context.object
arm.name = "Рука"
bpy.context.view_layer.objects.active = arm
bpy.ops.object.mode_set(mode='EDIT')
eb = arm.data.edit_bones
b1 = eb.new("Кость1")
b1.head = (0, 0, 0); b1.tail = (0, 0, 1)
b2 = eb.new("Кость2")
b2.head = (0, 0, 1); b2.tail = (0, 0, 2); b2.parent = b1
bpy.ops.object.mode_set(mode='OBJECT')
bpy.ops.mesh.primitive_plane_add(size=1, location=(0, 0, 1))
obj = bpy.context.object
obj.name = "Лоскут"
obj.parent = arm
vg = obj.vertex_groups.new(name="Кость2")
vg.add(list(range(len(obj.data.vertices))), 1.0, 'REPLACE')
mod = obj.modifiers.new("Рука", 'ARMATURE')
mod.object = arm
arm.animation_data_create()
sc = bpy.context.scene
sc.frame_start = 1
sc.frame_end = 10
pb = arm.pose.bones["Кость2"]
pb.rotation_mode = 'XYZ'
pb.rotation_euler = (0.0, 0.0, 0.0)
pb.keyframe_insert(data_path="rotation_euler", frame=1)
pb.rotation_euler = (math.pi / 2.0, 0.0, 0.0)
pb.keyframe_insert(data_path="rotation_euler", frame=10)
bpy.ops.wm.save_as_mainfile(filepath=r"{}")
"#,
            blend.display()
        );
        let out = Command::new(&blender)
            .args(["-b", "--python-expr", &make])
            .output()
            .expect("запуск blender для фикстуры");
        assert!(
            out.status.success(),
            "фикстура не создалась: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        // Полный тракт: конверсия + диспетчер по обычной ссылке.
        let r#ref = format!("file:{}#Лоскут", blend.display());
        let (name, loaded) = crate::world::load_file_mesh_full(&r#ref).expect("диспетчер");
        assert_eq!(name, r#ref);
        let skin = loaded.skin.expect("скин из .blend");
        // Риг из ТРЁХ костей с двумя корнями (авто-кость Bone без родителя и
        // цепочка Кость1→Кость2): лес обязан собраться целиком (BL1 — раньше
        // DFS падал «иерархия не связная» и меш молча ехал статичным).
        assert_eq!(skin.skeleton.num_joints(), 3, "все кости");
        assert_eq!(skin.skeleton.parents, vec![-1, -1, 1], "лес: два корня");
        assert!(
            skin.clips.iter().any(|c| !c.channels.is_empty()),
            "клип с каналами экспортирован"
        );

        // Бинд-поза = единичная палитра: все вершины на своих местах.
        // Регрессия чтения IBM по топо-индексу вместо позиции в skin.joints.
        use graphon_render::anim::AnimationController;
        let clip_ix = 0;
        let mut ctrl = AnimationController::new(skin.skeleton.rest_local.clone());
        ctrl.play(clip_ix, 0.0);
        let mut palette = Vec::new();
        ctrl.set_time(clip_ix, 0.0);
        ctrl.evaluate(&skin.clips, &[], &skin.skeleton, &mut palette);
        assert_eq!(palette.len(), 3);
        for (j, m) in palette.iter().enumerate() {
            assert!(
                m.abs_diff_eq(glam::Mat4::IDENTITY, 1e-4),
                "бинд-поза: палитра джойнта {j} не единичная: {m:?}"
            );
        }

        // Меш движется: скин-позиция вершины 0 (веса как в вершинном
        // шейдере — Σ wᵢ·palette[jointᵢ]) в середине клипа уходит от бинда.
        let skinned = |palette: &[glam::Mat4], vi: usize| -> [f32; 3] {
            let (j, w) = (skin.joints[vi], skin.weights[vi]);
            let v = glam::Vec4::new(
                loaded.cpu.vertices[vi][0],
                loaded.cpu.vertices[vi][1],
                loaded.cpu.vertices[vi][2],
                1.0,
            );
            let mut acc = glam::Vec3::ZERO;
            for k in 0..4 {
                acc += (palette[j[k] as usize] * v).truncate() * w[k];
            }
            acc.to_array()
        };
        let bind = skinned(&palette, 0);
        let duration = skin.clips[clip_ix].duration;
        ctrl.set_time(clip_ix, duration * 0.5);
        ctrl.evaluate(&skin.clips, &[], &skin.skeleton, &mut palette);
        let mid = skinned(&palette, 0);
        let moved = glam::Vec3::from_array(bind).distance(glam::Vec3::from_array(mid));
        assert!(moved > 0.3, "в середине клипа вершина уехала на {moved}");

        let _ = std::fs::remove_dir_all(&t);
    }
}
