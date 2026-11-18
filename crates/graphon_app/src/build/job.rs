//! Фоновая сборка игры (Б4): поток делает данные (collect+package), затем
//! плеер (cargo; release долгий — пропуск по fingerprint кода), копирует exe
//! в папку сборки и по флагу запускает игру. UI (окно «Проект», лента)
//! читает статус/лог из [`BuildMonitor`], отмена — [`BuildJob::cancel`]
//! (флаг между шагами + kill cargo).
//!
//! Всё, что происходит со сборкой, дублируется в лог (консоль редактора):
//! клик по кнопке без открытого окна «Проект» больше не «молчит».

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Статус сборки для панели «Сборка».
#[derive(Clone, Debug, PartialEq)]
pub enum BuildStatus {
    /// Сборки не было / предыдущая завершена и acknowledged.
    Idle,
    /// Идёт: текущий шаг («данные», «плеер (release)», «exe»).
    Running(&'static str),
    /// Готово: папка сборки.
    Done(PathBuf),
    Failed(String),
    Cancelled,
}

/// Состояние, которое пишет поток сборки и читает UI каждый кадр.
/// Единственный источник правды: ручка отмены живёт здесь же — поток
/// сам очищает её на терминальном статусе (иначе кнопка после первой
/// сборки молча отказывала бы «уже идёт»).
#[derive(Debug)]
pub struct BuildMonitor {
    pub status: BuildStatus,
    /// Последние строки вывода (хвост лога, кольцо).
    pub log: VecDeque<String>,
    pub started: Option<Instant>,
    cancel: Option<BuildJob>,
}

impl Default for BuildMonitor {
    fn default() -> Self {
        Self {
            status: BuildStatus::Idle,
            log: VecDeque::with_capacity(LOG_CAP),
            started: None,
            cancel: None,
        }
    }
}

impl BuildMonitor {
    /// Идёт ли сборка (кнопки ленты гаснут, повторный старт не плодит потоки).
    pub fn is_running(&self) -> bool {
        self.cancel.is_some()
    }
}

const LOG_CAP: usize = 200;

/// Ручка отмены: ставит флаг; поток убивает cargo и выходит.
#[derive(Clone, Debug)]
pub struct BuildJob {
    cancel: Arc<AtomicBool>,
}

impl BuildJob {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

fn push_log(mon: &Arc<Mutex<BuildMonitor>>, line: String) {
    if let Ok(mut m) = mon.lock() {
        if m.log.len() >= LOG_CAP {
            m.log.pop_front();
        }
        m.log.push_back(line.clone());
        // Консоль редактора видит то же, что и панель «Сборка».
        log::info!("сборка: {line}");
    }
}

fn push_warn(mon: &Arc<Mutex<BuildMonitor>>, line: String) {
    if let Ok(mut m) = mon.lock() {
        if m.log.len() >= LOG_CAP {
            m.log.pop_front();
        }
        m.log.push_back(format!("warning: {line}"));
        log::warn!("сборка: {line}");
    }
}

/// Терминальный статус: ставит его и освобождает ручку отмены —
/// без этого повторный клик «собрать» молча игнорировался бы навсегда.
fn finish(mon: &Arc<Mutex<BuildMonitor>>, status: BuildStatus) {
    let line = match &status {
        BuildStatus::Done(dir) => Some(format!("готово: {}", dir.display())),
        BuildStatus::Failed(e) => Some(format!("ОШИБКА: {e}")),
        BuildStatus::Cancelled => Some("отменено".to_string()),
        _ => None,
    };
    if let Ok(mut m) = mon.lock() {
        m.status = status;
        m.cancel = None;
    }
    match line {
        Some(l) if l.starts_with("ОШИБКА") => log::error!("сборка: {l}"),
        Some(l) => log::info!("сборка: {l}"),
        None => {}
    }
}

/// Имя exe билда: проект (слаг), без имени — player.exe.
pub fn game_exe_name(project_name: &str) -> String {
    let slug: String = project_name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if slug.is_empty() {
        "player.exe".to_string()
    } else {
        format!("{slug}.exe")
    }
}

/// Стартовать сборку. None — уже идёт (дубли писать в лог, а не молчать)
/// или автор отменил диалог выбора папки.
///
/// Папка сборки: если в project.gproj не задана (output_dir пуст) —
/// спрашиваем диалогом (Б4: «куда собрать») и запоминаем выбор в проекте
/// (write-through, как все правки project.gproj).
pub fn start(
    session: &mut crate::editor::EditorSession,
    world: &mut crate::world::World,
    run_after: bool,
) -> Option<BuildJob> {
    {
        let mon = session.build.lock();
        match mon {
            Ok(m) if m.is_running() => {
                log::warn!("сборка: уже идёт — дождитесь завершения (окно «Проект» → «Сборка»)");
                return None;
            }
            _ => {}
        }
    }
    // Папка не указана — диалог. Отмена диалога = отмена сборки.
    if world.project.build.output_dir.trim().is_empty() {
        let picked = rfd::FileDialog::new()
            .set_title("Куда собрать игру")
            .pick_folder();
        match picked {
            Some(dir) => {
                world.project.build.output_dir = dir.to_string_lossy().replace('\\', "/");
                if let Err(e) = world
                    .project
                    .save(&world.project_path)
                {
                    log::warn!("сборка: папка выбрана, но project.gproj не записался: {e}");
                }
                log::info!(
                    "сборка: папка {} запомнена в project.gproj",
                    world.project.build.output_dir
                );
            }
            None => {
                log::warn!("сборка: отменена — папка сборки не выбрана");
                return None;
            }
        }
    }

    let job = BuildJob {
        cancel: Arc::new(AtomicBool::new(false)),
    };
    if let Ok(mut m) = session.build.lock() {
        m.cancel = Some(job.clone());
        m.status = BuildStatus::Running("данные");
        m.started = Some(Instant::now());
        m.log.clear();
    }
    log::info!(
        "сборка: старт ({}{})",
        world.project.build.output_dir(),
        if run_after { ", затем запуск игры" } else { "" }
    );

    let mon = session.build.clone();
    let project = world.project.clone();
    let project_path = world.project_path.clone();
    let assets_root = PathBuf::from(crate::asset_ids::ASSETS_ROOT);
    let openal = PathBuf::from("vendor/openal-soft/OpenAL32.dll");
    let repo = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let cancel_thread = job.cancel.clone();
    std::thread::spawn(move || {
        run_build(
            &mon,
            &BuildJob {
                cancel: cancel_thread,
            },
            &project,
            &project_path,
            &assets_root,
            &openal,
            &repo,
            run_after,
        );
    });
    Some(job)
}

/// Отмена из UI: флаг + терминальный статус выставит сам поток.
pub fn request_cancel(session: &mut crate::editor::EditorSession) {
    let job = session
        .build
        .lock()
        .ok()
        .and_then(|mut m| m.cancel.take());
    if let Some(job) = job {
        job.cancel();
        log::warn!("сборка: отмена по кнопке");
    }
}

/// Отметить Done/Failed просмотренным (клик «Закрыть» в панели).
pub fn acknowledge(session: &mut crate::editor::EditorSession) {
    if let Ok(mut m) = session.build.lock() {
        m.status = BuildStatus::Idle;
    }
}

fn run_build(
    mon: &Arc<Mutex<BuildMonitor>>,
    job: &BuildJob,
    project: &crate::project::ProjectSettings,
    project_path: &Path,
    assets_root: &Path,
    openal: &Path,
    repo: &Path,
    run_after: bool,
) {
    let out_dir = repo.join(project.build.output_dir());
    push_log(mon, format!("папка сборки: {}", out_dir.display()));

    // ── Шаг 1: данные (collect → package). ──
    if job.cancelled() {
        finish(mon, BuildStatus::Cancelled);
        return;
    }
    let plan = match crate::build::collect::collect(project, assets_root) {
        Ok(p) => p,
        Err(e) => {
            finish(mon, BuildStatus::Failed(e));
            return;
        }
    };
    for w in &plan.warnings {
        push_warn(mon, w.clone());
    }
    push_log(mon, format!("данные: {} файлов в манифесте", plan.file_count()));
    match &project.start_scene {
        Some(r) => push_log(mon, format!("плеер: стартовая сцена — {}", r.path)),
        None => push_warn(
            mon,
            "плеер: стартовая не задана — игра запустит демо-сцену по умолчанию".into(),
        ),
    }
    let version = if !project.build.version.trim().is_empty() {
        project.build.version.trim().to_string()
    } else if !project.name.trim().is_empty() {
        project.name.trim().to_string()
    } else {
        "1.0".to_string()
    };
    let packaged = match crate::build::package::package(
        &plan,
        project_path,
        openal,
        &out_dir,
        &version,
        &project.build.player,
    ) {
        Ok(p) => p,
        Err(e) => {
            finish(mon, BuildStatus::Failed(e));
            return;
        }
    };
    push_log(mon, format!("данные: собраны в {}", out_dir.display()));
    if let Some(d) = &packaged.delta {
        push_log(
            mon,
            format!(
                "дельта: {} новых, {} изменено, {} удалено → {}",
                d.added,
                d.changed,
                d.removed.len(),
                d.dir.display()
            ),
        );
    }

    // Имя билда: проект, а не «player» — в manifest и имени exe.
    let game_exe = game_exe_name(&project.name);

    // ── Шаг 2: плеер (cargo). ──
    if job.cancelled() {
        finish(mon, BuildStatus::Cancelled);
        return;
    }
    // Папка target/{debug,release} и имя cargo-профиля различаются:
    // у cargo отладочный профиль — «dev» (а папка — target/debug).
    // GRAPHON_BUILD_DEBUG=1 — быстрая проверка пайплайна без release.
    let (profile_dir, cargo_profile): (&str, &str) =
        if std::env::var("GRAPHON_BUILD_DEBUG").as_deref() == Ok("1") {
            ("debug", "dev")
        } else {
            ("release", "release")
        };
    if let Ok(mut m) = mon.lock() {
        m.status = BuildStatus::Running("плеер");
    }
    let exe_src = repo.join("target").join(profile_dir).join("player.exe");
    if compile_skippable(repo, profile_dir) {
        push_log(mon, "плеер: код не менялся — сборка пропущена".to_string());
    } else {
        match cargo_command(repo) {
            Ok(mut cmd) => {
                cmd.current_dir(repo)
                    .args([
                        "build",
                        "--profile",
                        cargo_profile,
                        "-p",
                        "graphon_app",
                        "--bin",
                        "player",
                    ])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                match cmd.spawn() {
                    Ok(mut child) => {
                        // Вывод cargo стримим в лог сборки сразу — и прогресс
                        // виден, и при падении причина остаётся в консоли.
                        if let Some(s) = child.stdout.take() {
                            stream_cargo_log(&mon, s);
                        }
                        if let Some(s) = child.stderr.take() {
                            stream_cargo_log(&mon, s);
                        }
                        // Опрос: завершился ли; флаг отмены — kill.
                        loop {
                            if job.cancelled() {
                                let _ = child.kill();
                                let _ = child.wait();
                                finish(mon, BuildStatus::Cancelled);
                                return;
                            }
                            match child.try_wait() {
                                Ok(Some(status)) => {
                                    push_log(mon, format!("cargo: завершился: {status}"));
                                    if !status.success() {
                                        finish(
                                            mon,
                                            BuildStatus::Failed(
                                                "cargo build не удался — причина в строках cargo выше"
                                                    .into(),
                                            ),
                                        );
                                        return;
                                    }
                                    break;
                                }
                                Ok(None) => {
                                    std::thread::sleep(std::time::Duration::from_millis(200))
                                }
                                Err(e) => {
                                    finish(mon, BuildStatus::Failed(format!("cargo: {e}")));
                                    return;
                                }
                            }
                        }
                        store_fingerprint(repo, profile_dir, player_fingerprint(repo));
                    }
                    Err(e) => {
                        finish(
                            mon,
                            BuildStatus::Failed(format!("cargo не запустился: {e}")),
                        );
                        return;
                    }
                }
            }
            Err(e) => {
                finish(mon, BuildStatus::Failed(e));
                return;
            }
        }
    }
    if !exe_src.is_file() {
        finish(
            mon,
            BuildStatus::Failed(format!(
                "exe не найден: {} — cargo не произвёл бинарник плеера",
                exe_src.display()
            )),
        );
        return;
    }

    // ── Шаг 3: exe рядом с данными. ──
    if let Ok(mut m) = mon.lock() {
        m.status = BuildStatus::Running("exe");
    }
    let exe_dst = out_dir.join("player.exe");
    if let Err(e) = std::fs::copy(&exe_src, &exe_dst) {
        finish(mon, BuildStatus::Failed(format!("копия exe: {e}")));
        return;
    }
    // Именованная копия — игра запускается/показывается под именем проекта.
    let game_dst = out_dir.join(&game_exe);
    if game_dst != exe_dst {
        if let Err(e) = std::fs::copy(&exe_src, &game_dst) {
            finish(
                mon,
                BuildStatus::Failed(format!("копия exe «{game_exe}»: {e}")),
            );
            return;
        }
    }
    push_log(mon, format!("exe: {} → {game_exe}", exe_src.display()));

    // ── Готово (запуск по флагу). ──
    finish(mon, BuildStatus::Done(out_dir.clone()));
    if run_after {
        if let Err(e) = Command::new(&game_dst)
            .current_dir(&out_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            log::error!("сборка: запуск игры не удался: {e}");
        }
    }
}

/// Поток-ридер вывода cargo: строки уходят в лог сборки по мере появления.
fn stream_cargo_log(mon: &Arc<Mutex<BuildMonitor>>, s: impl std::io::Read + Send + 'static) {
    let mon = mon.clone();
    std::thread::spawn(move || {
        use std::io::BufRead as _;
        let reader = std::io::BufReader::new(s);
        for line in reader.lines() {
            if let Ok(l) = line {
                if !l.trim().is_empty() {
                    push_log(&mon, format!("cargo: {l}"));
                }
            }
        }
    });
}

/// cargo из PATH (%CARGO%, PATH, ~/.cargo/bin) — shim'и rustup в Git Bash
/// неполные (AGENTS.md), для плеера это не важно, для сборки — критично.
fn cargo_command(repo: &Path) -> Result<Command, String> {
    if let Ok(c) = std::env::var("CARGO") {
        if !c.is_empty() {
            return Ok(Command::new(c));
        }
    }
    if Command::new("cargo").arg("--version").output().is_ok() {
        return Ok(Command::new("cargo"));
    }
    if let Ok(home) = std::env::var("USERPROFILE") {
        for c in [
            PathBuf::from(&home).join(".cargo/bin/cargo.exe"),
            PathBuf::from(&home)
                .join(".rustup/toolchains/stable-x86_64-pc-windows-msvc/bin/cargo.exe"),
        ] {
            if c.is_file() {
                return Ok(Command::new(c));
            }
        }
    }
    Err(format!(
        "cargo не найден (PATH, %CARGO%, ~/.cargo/bin) — соберите плеер вручную: \
         cargo build --profile {} -p graphon_app --bin player (в {})",
        if std::env::var("GRAPHON_BUILD_DEBUG").as_deref() == Ok("1") {
            "dev"
        } else {
            "release"
        },
        repo.display()
    ))
}

/// Fingerprint исходников workspace: Cargo.lock + все .rs/.toml под crates/.
/// mtime+len каждого файла — упрощение из плана (Б4): без изменений кода
/// повторная сборка плеера не стартует вовсе.
pub fn player_fingerprint(repo: &Path) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut mix = |bytes: &[u8]| {
        for b in bytes {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    let mut files: Vec<PathBuf> = Vec::new();
    collect_sources(&repo.join("crates"), &mut files);
    files.sort();
    for f in files {
        if let Ok(md) = std::fs::metadata(&f) {
            if let Ok(m) = md.modified() {
                let mt = m
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(0);
                mix(format!("{}:{}:{mt};", f.display(), md.len()).as_bytes());
            }
        }
    }
    if let Ok(md) = std::fs::metadata(repo.join("Cargo.lock")) {
        if let Ok(m) = md.modified() {
            let mt = m
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0);
            mix(format!("lock:{}:{mt};", md.len()).as_bytes());
        }
    }
    h
}

fn collect_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for e in read.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        let p = e.path();
        if ft.is_dir() {
            if p.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            collect_sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs" || x == "toml") {
            out.push(p);
        }
    }
}

fn fingerprint_path(repo: &Path, profile: &str) -> PathBuf {
    repo.join("target")
        .join(format!(".player_build_fp_{profile}"))
}

/// Совпал с записанным — пропуск сборки.
fn compile_skippable(repo: &Path, profile: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(fingerprint_path(repo, profile)) else {
        return false;
    };
    text.trim()
        .parse::<u64>()
        .is_ok_and(|saved| saved == player_fingerprint(repo))
}

fn store_fingerprint(repo: &Path, profile: &str, fp: u64) {
    let _ = std::fs::write(fingerprint_path(repo, profile), format!("{fp}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fingerprint стабилен между вызовами и меняется при правке кода.
    #[test]
    fn fingerprint_tracks_sources() {
        let dir = std::env::temp_dir().join(format!("graphon_fp_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("crates/x/src")).unwrap();
        std::fs::create_dir_all(dir.join("target")).unwrap();
        std::fs::write(dir.join("Cargo.lock"), "lock").unwrap();
        std::fs::write(dir.join("crates/x/src/lib.rs"), "fn main() {}").unwrap();
        let a = player_fingerprint(&dir);
        let b = player_fingerprint(&dir);
        assert_eq!(a, b, "стабилен");
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.join("crates/x/src/lib.rs"), "fn main() { println!(); }").unwrap();
        let c = player_fingerprint(&dir);
        assert_ne!(a, c, "правка кода меняет fingerprint");
        assert!(!compile_skippable(&dir, "test"));
        store_fingerprint(&dir, "test", c);
        assert!(compile_skippable(&dir, "test"), "совпал — пропуск");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Регрессия «кнопка сборки не работает»: терминальный статус освобождает
    /// ручку отмены — после Failed/Done повторный старт снова возможен
    /// (раньше build_cancel оставался в сессии навсегда и второй клик
    /// молча игнорировался).
    #[test]
    fn restart_after_terminal_status_is_allowed() {
        let mut session = crate::editor::test_session();
        let mut world = crate::world::World::new();
        // Папка задана — иначе старт откроет диалог (в тесте он недопустим).
        world.project.build.output_dir = std::env::temp_dir()
            .join(format!("graphon_job_{}", std::process::id()))
            .to_string_lossy()
            .into_owned();
        let wait_idle = |session: &crate::editor::EditorSession| {
            for _ in 0..300 {
                if !session
                    .build
                    .lock()
                    .map(|m| m.is_running())
                    .unwrap_or(false)
                {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("сборка не завершилась");
        };
        start(&mut session, &mut world, false).expect("первый старт");
        wait_idle(&session);
        {
            let m = session.build.lock().unwrap();
            assert!(!m.is_running(), "ручка отмены освобождена потоком");
            match &m.status {
                BuildStatus::Failed(e) => assert!(e.contains("сцен"), "{e}"),
                s => panic!("ожидался Failed(нет сцен билда), получили {s:?}"),
            }
        }
        // Второй клик — снова стартует (и снова падает на пустых сценах — ок).
        start(&mut session, &mut world, false).expect("повторный старт");
        wait_idle(&session);
    }
}
