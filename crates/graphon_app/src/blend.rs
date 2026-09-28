//! Импорт .blend (этап 7c): конверсия в glTF установленным Blender'ом
//! (`blender -b`), дальше — обычный glTF-путь ([`crate::gltf`]). Новых
//! зависимостей нет: только `std::process::Command`.
//!
//! Blender ищется как в Unity (портативные установки автодетектом не
//! находятся нигде): env [`BLENDER_ENV`] → ассоциация .blend-файлов в
//! реестре (её пишет инсталлятор, для портативной можно прописать руками)
//! → PATH → стандартные пути установки → папка рабочего стола (`blender*`).
//!
//! Результат конверсии кэшируется в `%TEMP%\graphon_blend` по (путь, mtime):
//! перезагрузки сцены и round-trip сохранения не перезапускают Blender.
//!
//! Ограничения: экспортируется АКТИВНАЯ сцена файла статичной геометрией —
//! трансформы объектов запекаются в вершины (движок читает только меши),
//! материалы/текстуры не переносятся (как и у glTF-пути), арматура и
//! анимации не поддерживаются. Модификаторы применяет экспортёр glTF
//! (`export_apply`); Geometry Nodes зависят от версии Blender.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use graphon_render::mesh::CpuMesh;

/// Переменная окружения с путём до blender.exe (приоритетнее автодетекта).
pub const BLENDER_ENV: &str = "GRAPHON_BLENDER_PATH";

/// Таймаут одного запуска Blender (генерация фикстуры или конверсия).
const BLENDER_TIMEOUT: Duration = Duration::from_secs(60);

/// Версия экспортного скрипта: входит в ключ кэша — смена скрипта
/// инвалидирует старые GLB.
const SCRIPT_VERSION: &str = "v1";

// ─── Поиск Blender ───────────────────────────────────────────────────────

/// Путь до blender.exe: цепочка автодетекта, см. модульную шапку. Ошибка
/// перечисляет, что именно проверялось — пользователь видит, чем помочь.
pub fn find_blender() -> Result<PathBuf, String> {
    let mut tried: Vec<String> = Vec::new();

    if let Some(val) = std::env::var_os(BLENDER_ENV) {
        let p = PathBuf::from(&val);
        if p.is_file() {
            return Ok(p);
        }
        tried.push(format!("{BLENDER_ENV}={val:?} (файла нет)"));
    } else {
        tried.push(format!("{BLENDER_ENV} не задана"));
    }

    if let Some(p) = blender_from_association() {
        return Ok(p);
    }
    tried.push("ассоциация .blend в реестре (HKCU/HKLM blendfile)".into());

    if let Some(p) = blender_from_path() {
        return Ok(p);
    }
    tried.push("PATH".into());

    for dir in ["C:\\Program Files", "D:\\Program Files", "C:\\Program Files (x86)"] {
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
        "Blender не найден. Проверено: {}. Установите Blender, задайте {BLENDER_ENV}=<путь до blender.exe> или ассоциируйте .blend-файлы",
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
/// HKLM) → путь до exe. Портативная установка ассоциацию не пишет — для неё
/// env-переменная или ручная прописка в реестре (так же устроен Unity).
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

// ─── Конверсия в GLB с кэшем ─────────────────────────────────────────────

/// FNV-1a 64: стабильный хэш без зависимостей (DefaultHasher не даёт
/// гарантии между версиями Rust, а ключ кэша переживает перезапуски).
fn fnv1a(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Путь кэша GLB для .blend: %TEMP%\graphon_blend\<стем>-<hash>.glb, где
/// hash — канонический путь (импорт и загрузка сцены ссылаются на файл
/// по-разному — ключ обязан совпадать), mtime и версия скрипта.
/// None — у файла нет mtime (не существует).
fn cached_glb_path(blend: &Path) -> Option<PathBuf> {
    let mtime = blend
        .metadata()
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    let canonical = std::fs::canonicalize(blend).unwrap_or_else(|_| blend.to_path_buf());
    let mut key = Vec::new();
    key.extend_from_slice(canonical.to_string_lossy().as_bytes());
    key.extend_from_slice(&mtime.to_le_bytes());
    key.extend_from_slice(SCRIPT_VERSION.as_bytes());
    let stem = blend.file_stem().and_then(|s| s.to_str()).unwrap_or("blend");
    // Стем чистится от символов, неудобных файловой системе (на всякий
    // случай — имена бывают странные).
    let stem: String = stem
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    Some(
        std::env::temp_dir()
            .join("graphon_blend")
            .join(format!("{stem}-{:016x}.glb", fnv1a(&key))),
    )
}

/// Свежий кэш конверсии, если он есть (без запуска Blender — вызов из UI).
pub fn cached_glb(blend: &Path) -> Option<PathBuf> {
    let glb = cached_glb_path(blend)?;
    glb.is_file().then_some(glb)
}

/// Конверсия .blend → GLB при необходимости (кэш свеж — Blender не
/// запускается). Ошибка содержит хвост вывода Blender.
pub fn ensure_glb(blend: &Path) -> Result<PathBuf, String> {
    if !blend.is_file() {
        return Err(format!("Blender {}: файл недоступен", blend.display()));
    }
    if let Some(glb) = cached_glb(blend) {
        return Ok(glb);
    }
    let glb = cached_glb_path(blend)
        .ok_or_else(|| format!("Blender {}: нет mtime", blend.display()))?;
    let blender = find_blender()?;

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
fn run_with_timeout(blender: &Path, args: &[std::ffi::OsString]) -> Result<std::process::Output, String> {
    use std::io::Read;
    let mut child = Command::new(blender)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("запуск {}: {e}", blender.display()))?;
    let drain =
        |pipe: Option<std::process::ChildStdout>, pipe_err: Option<std::process::ChildStderr>| {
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

/// Python-скрипт экспорта: запекание мировых трансформов в геометрию +
/// экспорт GLB. Параметры экспортёра спрашиваются у самого оператора
/// (интроспекция RNA) — имена опций плавают между версиями Blender.
/// `@OUT@` заменяется путём результата.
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
    bpy.ops.object.select_all(action='DESELECT')
    for o in meshes:
        if o.data.users > 1:
            o.data = o.data.copy()
        # Имя меша = имя объекта: ссылка "file:x.blend#ИмяОбъекта" резолвится.
        o.data.name = o.name
        o.select_set(True)
    bpy.context.view_layer.objects.active = meshes[0]
    # Мировые трансформы в вершины: движок трансформы нод glTF не читает.
    bpy.ops.object.transform_apply(location=True, rotation=True, scale=True)
    kw = {{'filepath': out, 'export_format': 'GLB'}}
    props = set(bpy.ops.export_scene.gltf.get_rna_type().properties.keys())
    if 'export_apply' in props:
        kw['export_apply'] = True
    if 'export_selected_objects' in props:
        kw['export_selected_objects'] = False
    if 'export_materials' in props:
        kw['export_materials'] = 'PLACEHOLDER'
    if 'export_yup' in props:
        kw['export_yup'] = True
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
pub fn load_blend_mesh(path: &str, name: Option<&str>) -> Result<CpuMesh, String> {
    let resolved = crate::gltf::resolve_asset_path(path);
    let path = resolved.to_str().unwrap_or(path);
    let glb = ensure_glb(Path::new(path))?;
    crate::gltf::load_gltf_mesh(glb.to_str().unwrap_or_default(), name)
        .map_err(|e| e.replace(&format!("glTF {}:", glb.display()), &format!("Blender {path}:")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FNV-1a 64 — известные векторы (спецификация хэша).
    #[test]
    fn fnv1a_known_vectors() {
        assert_eq!(fnv1a(b""), 0xcbf29ce484222325);
        assert_eq!(fnv1a(b"a"), 0xaf63dc4c8601ec8c);
        assert_eq!(fnv1a(b"foobar"), 0x85944171f73967e8);
    }

    /// Ключ кэша меняется от mtime и стабилен между вызовами.
    #[test]
    fn cache_key_depends_on_mtime() {
        let t = std::env::temp_dir().join(format!("graphon_blend_test_{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        let a = t.join("модель test.blend");
        std::fs::write(&a, b"x").unwrap();
        let p1 = cached_glb_path(&a).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&a, b"yy").unwrap();
        let p2 = cached_glb_path(&a).unwrap();
        // Стем не-ASCII/пробелы чистятся в безопасное имя файла.
        assert!(p1.file_name().unwrap().to_string_lossy().starts_with("модель_test-"));
        assert_ne!(p1, p2, "mtime входит в ключ");
        let _ = std::fs::remove_dir_all(&t);
    }

    /// Разбор вывода reg query: значение после REG_SZ, пустое — None.
    #[test]
    fn reg_output_parsing() {
        let out = "HKEY_CURRENT_USER\\...\\Shell Folders\n\n    Desktop    REG_SZ    D:\\Destop\n";
        assert_eq!(parse_reg_value(out), Some("D:\\Destop".to_string()));
        assert_eq!(parse_reg_value("    (значение не задано)    REG_SZ    \n"), None);
        assert_eq!(parse_reg_value("no match here"), None);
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
        assert!(s.contains("transform_apply"));
        assert!(s.contains("export_scene.gltf"));
        assert!(s.contains("GRAPHON_EXPORT_ERROR"));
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
    /// кириллические имена переживают конверсию, кэш не перезапускает
    /// Blender повторно.
    #[test]
    fn blend_converts_and_loads() {
        let Ok(blender) = find_blender() else {
            eprintln!("пропуск: Blender не найден");
            return;
        };
        let t = std::env::temp_dir().join(format!("graphon_blend_it_{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        let blend = t.join("столбик.blend");
        let make = format!(
            r#"import bpy
bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.mesh.primitive_cube_add(size=1, location=(0, 0, 0))
bpy.context.object.name = "Нижний"
bpy.ops.mesh.primitive_cube_add(size=1, location=(0, 0, 3))
bpy.context.object.name = "Верхний"
bpy.ops.wm.save_as_mainfile(filepath=r"{}")
"#,
            blend.display()
        );
        let out = Command::new(&blender)
            .args(["-b", "--python-expr", &make])
            .output()
            .expect("запуск blender для фикстуры");
        assert!(out.status.success(), "фикстура не создалась: {}", String::from_utf8_lossy(&out.stderr));

        let glb = ensure_glb(&blend).expect("конверсия");
        let glb_mtime = glb.metadata().unwrap().modified().unwrap();
        let glb2 = ensure_glb(&blend).expect("повторная конверсия");
        assert_eq!(glb, glb2);
        assert_eq!(glb_mtime, glb2.metadata().unwrap().modified().unwrap(), "кэш не пересоздаётся");

        let (name, cpu) = load_blend_ref(&format!("file:{}#Верхний", blend.display())).expect("верхний");
        assert!(name.ends_with("#Верхний"));
        assert_eq!(cpu.indices.len() % 3, 0);
        assert!(!cpu.vertices.is_empty());
        // Y-up: второй куб ВЫСОКО по Y (в Blender он был по Z=3), по Z — низко.
        let max_y = cpu.vertices.iter().map(|v| v[1]).fold(f32::MIN, f32::max);
        let max_z = cpu.vertices.iter().map(|v| v[2]).fold(f32::MIN, f32::max);
        assert!((max_y - 3.5).abs() < 1e-3, "max_y = {max_y} (ожидалось 3.5 — куб на Z=3 в Y-up)");
        assert!(max_z < 0.6, "max_z = {max_z} (ожидался тонкий столбик по Z)");
        // Нормали единичные.
        for v in &cpu.vertices {
            let len = (v[3] * v[3] + v[4] * v[4] + v[5] * v[5]).sqrt();
            assert!((len - 1.0).abs() < 1e-4, "нормаль {len}");
        }
        // Несуществующее имя — ошибка со списком доступных.
        let err = load_blend_ref(&format!("file:{}#НетТакого", blend.display())).unwrap_err();
        assert!(err.contains("НетТакого"), "{err}");

        let _ = std::fs::remove_dir_all(&t);
    }
}
