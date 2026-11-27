//! Окно «Консоль» редактора и захват логов для него.
//!
//! Вся экосистема пишет через фасад `log` (0.4.34). Редактор ставит
//! композитный [`ConsoleLogger`]: env_logger задаёт прежний фильтр RUST_LOG,
//! а записи попадают в кольцевой [`ConsoleBuffer`], который читает UI.
//! [`install_editor`] не дублирует их в stderr: после [`capture_stdio`]
//! этот поток читается обратно в буфер, иначе каждая запись появилась бы
//! дважды. [`install`] сохраняет вывод в stderr для fallback плеера.
//!
//! Прямые `println!`/`eprintln!` и штатный panic hook обходят фасад `log`,
//! поэтому на Windows [`capture_stdio`] перенаправляет stdout/stderr в pipe
//! и добавляет прочитанные строки в тот же буфер с target `stdout`/`stderr`.
//!
//! Фильтр `log`-записей = RUST_LOG: `debug!` попадает в консоль только при
//! `RUST_LOG=debug` (по умолчанию — info). Прямой stdio не фильтруется.
//!
//! Смоук-бины (src/bin/*.rs) остаются на чистом env_logger — буфер им не
//! нужен: редакторскую установку вызывает только main, остальные получают
//! [`buffer`] == None (UI рисует заглушку).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use log::{Level, Log, Metadata, Record};

use crate::editor::{
    docked_window_ui, floating_window_ui, DockSide, DockSpec, EditorSession, WIN_CONSOLE,
};

/// Кап кольцевого буфера записей. Поднимается одной константой.
pub const CAP: usize = 1000;

/// Запись консоли: уровень, target, сообщение и время от старта процесса.
#[derive(Clone, Debug, PartialEq)]
pub struct LogEntry {
    /// Порядковый номер (монотонный, после clear() не сбрасывается) —
    /// маркер «появились ли новые записи».
    pub seq: u64,
    pub level: Level,
    pub target: String,
    pub msg: String,
    /// Секунды от старта процесса.
    pub t_s: f64,
}

impl LogEntry {
    /// «мм:сс.mmm» — компактное время для строки консоли.
    pub fn fmt_time(&self) -> String {
        fmt_time(self.t_s)
    }

    /// Полная строка для копирования по клику.
    pub fn to_line(&self) -> String {
        format!(
            "{} {:<5} {} {}",
            self.fmt_time(),
            self.level,
            self.target,
            self.msg
        )
    }
}

/// Формат «мм:сс.mmm» (83.4567 c → «01:23.457»).
fn fmt_time(t_s: f64) -> String {
    let total = t_s.max(0.0);
    let m = (total / 60.0) as u64;
    let s = total - m as f64 * 60.0;
    format!("{m:02}:{s:06.3}")
}

/// Кольцевой буфер записей в памяти: push при переполнении вытесняет
/// старейшую запись. Пишут все потоки (логгер глобальный), читает UI —
/// поэтому `Mutex`; записи короткие, кап крошечный.
pub struct ConsoleBuffer {
    inner: Mutex<VecDeque<LogEntry>>,
    seq: AtomicU64,
    cap: usize,
    origin: Instant,
}

impl ConsoleBuffer {
    pub fn new(cap: usize) -> Self {
        Self {
            inner: Mutex::new(VecDeque::with_capacity(cap.min(1024))),
            seq: AtomicU64::new(0),
            cap: cap.max(1),
            origin: Instant::now(),
        }
    }

    /// Положить запись по частям (уровень/target/сообщение). Сюда доходят
    /// записи, уже прошедшие фильтр RUST_LOG: из [`ConsoleLogger::log`] и
    /// из тестов (Record с format_args! в лайфтаймах неудобен — см. тесты).
    pub(crate) fn push_parts(&self, level: Level, target: &str, msg: String) -> u64 {
        let entry = LogEntry {
            seq: self.seq.fetch_add(1, Ordering::Relaxed),
            level,
            target: target.to_string(),
            msg,
            t_s: self.origin.elapsed().as_secs_f64(),
        };
        let seq = entry.seq;
        let mut q = self.inner.lock().unwrap();
        while q.len() >= self.cap {
            q.pop_front();
        }
        q.push_back(entry);
        seq
    }

    /// Дополнить уже показанный неполный stdio-фрагмент. Между чтениями в
    /// буфер могут вклиниться другие потоки, поэтому ищем по seq, а не по
    /// последней позиции. Вытесненная запись считается отсутствующей.
    fn update_message(&self, seq: u64, msg: &str) -> bool {
        let mut q = self.inner.lock().unwrap();
        if let Some(entry) = q.iter_mut().find(|entry| entry.seq == seq) {
            entry.msg = msg.to_owned();
            true
        } else {
            false
        }
    }

    /// Положить запись лога (то, что пишет логгер).
    pub fn push(&self, record: &Record) {
        self.push_parts(record.level(), record.target(), record.args().to_string());
    }

    /// Снапшот для UI — копия списка в порядке от старых к новым.
    pub fn snapshot(&self) -> Vec<LogEntry> {
        self.inner.lock().unwrap().iter().cloned().collect()
    }

    /// Очистить буфер (кнопка «Очистить» в тулбаре консоли).
    pub fn clear(&self) {
        self.inner.lock().unwrap().clear();
    }
}

/// Композитный логгер: фильтр env_logger + буфер для UI консоли. Вывод в
/// stderr включается только там, где stdio не перенаправлен обратно в буфер.
struct ConsoleLogger {
    stderr: env_logger::Logger,
    buf: Arc<ConsoleBuffer>,
    echo_stderr: bool,
}

impl Log for ConsoleLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        self.stderr.enabled(metadata)
    }

    fn log(&self, record: &Record) {
        if self.echo_stderr {
            self.stderr.log(record);
        }
        self.buf.push(record);
    }

    fn flush(&self) {
        self.stderr.flush();
    }
}

static BUFFER: OnceLock<Arc<ConsoleBuffer>> = OnceLock::new();

/// Буфер консоли: Some после [`install`] (только редактор). Смоук-бины на
/// чистом env_logger получают None — UI консоли рисует заглушку.
pub fn buffer() -> Option<Arc<ConsoleBuffer>> {
    BUFFER.get().cloned()
}

/// Поставить композитный логгер с дублем в stderr. Используется fallback
/// плеера, когда `player.log` создать не удалось.
pub fn install() -> Result<(), log::SetLoggerError> {
    install_inner(true)
}

/// Логгер редактора: записи идут только в буфер. stderr перенаправляется
/// через [`capture_stdio`], поэтому дубль здесь был бы второй копией.
pub fn install_editor() -> Result<(), log::SetLoggerError> {
    install_inner(false)
}

fn install_inner(echo_stderr: bool) -> Result<(), log::SetLoggerError> {
    let stderr =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).build();
    let max = stderr.filter();
    let buf = Arc::new(ConsoleBuffer::new(CAP));
    log::set_boxed_logger(Box::new(ConsoleLogger {
        stderr,
        buf: buf.clone(),
        echo_stderr,
    }))?;
    log::set_max_level(max);
    let _ = BUFFER.set(buf);
    Ok(())
}

/// Перенаправить прямой stdout/stderr редактора в консольный буфер. Ошибка
/// не фатальна: `log`-записи продолжают попадать в UI, а причина видна там же.
pub fn capture_stdio() {
    #[cfg(windows)]
    {
        let Some(buf) = buffer() else {
            return;
        };
        if let Err(e) = stdio_capture::install(buf) {
            log::error!("консоль: перехват stdout/stderr не включён: {e}");
        }
    }
}

fn forward_stdio_lines<R: std::io::Read>(
    mut reader: R,
    buf: Arc<ConsoleBuffer>,
    level: Level,
    target: &'static str,
) {
    let mut chunk = [0u8; 8192];
    let mut pending = Vec::new();
    let mut pending_seq = None;
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let mut start = 0;
                for (offset, byte) in chunk[..n].iter().enumerate() {
                    if *byte != b'\n' {
                        continue;
                    }
                    pending.extend_from_slice(&chunk[start..offset]);
                    if pending.last() == Some(&b'\r') {
                        pending.pop();
                    }
                    publish_stdio_fragment(&buf, level, target, &pending, &mut pending_seq, false);
                    pending.clear();
                    start = offset + 1;
                }
                if start < n {
                    pending.extend_from_slice(&chunk[start..n]);
                    publish_stdio_fragment(&buf, level, target, &pending, &mut pending_seq, true);
                }
            }
            Err(e) => {
                buf.push_parts(
                    Level::Error,
                    "stdio",
                    format!("чтение перенаправленного вывода: {e}"),
                );
                break;
            }
        }
    }
}

/// Неполная строка видна сразу и дополняется in-place следующим чтением.
/// Исходные байты храним до LF, чтобы разделённая чтением UTF-8 последовательность
/// не превращалась в несколько replacement-символов.
fn publish_stdio_fragment(
    buf: &ConsoleBuffer,
    level: Level,
    target: &'static str,
    bytes: &[u8],
    pending_seq: &mut Option<u64>,
    incomplete: bool,
) {
    let msg = String::from_utf8_lossy(bytes).into_owned();
    if let Some(seq) = *pending_seq {
        if buf.update_message(seq, &msg) {
            if !incomplete {
                *pending_seq = None;
            }
            return;
        }
        *pending_seq = None;
    }
    let seq = buf.push_parts(level, target, msg);
    *pending_seq = incomplete.then_some(seq);
}

#[cfg(windows)]
mod stdio_capture {
    use super::{forward_stdio_lines, ConsoleBuffer};
    use log::Level;
    use std::fs::File;
    use std::os::windows::io::{FromRawHandle, RawHandle};
    use std::sync::Arc;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
    use windows_sys::Win32::System::Pipes::CreatePipe;

    pub(super) fn install(buf: Arc<ConsoleBuffer>) -> Result<(), String> {
        redirect(STD_OUTPUT_HANDLE, Level::Info, "stdout", buf.clone())?;
        redirect(STD_ERROR_HANDLE, Level::Error, "stderr", buf)
    }

    fn redirect(
        std_handle: u32,
        level: Level,
        target: &'static str,
        buf: Arc<ConsoleBuffer>,
    ) -> Result<(), String> {
        let mut read = std::ptr::null_mut();
        let mut write = std::ptr::null_mut();
        // null security attributes: CreatePipe сам не создаёт наследуемые
        // handle. Записывающий конец принадлежит стандартному handle процесса
        // и намеренно живёт до выхода.
        if unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) } == 0 {
            return Err(format!("CreatePipe({target}): {}", unsafe {
                GetLastError()
            }));
        }

        let reader = unsafe { File::from_raw_handle(read as RawHandle) };
        let spawn = std::thread::Builder::new()
            .name(format!("console-{target}"))
            .spawn(move || {
                forward_stdio_lines(reader, buf, level, target);
            });
        if let Err(e) = spawn {
            unsafe {
                CloseHandle(write);
            }
            return Err(format!("поток чтения {target}: {e}"));
        }

        if unsafe { SetStdHandle(std_handle, write) } == 0 {
            let error = unsafe { GetLastError() };
            unsafe {
                CloseHandle(write);
            }
            return Err(format!("SetStdHandle({target}): {error}"));
        }
        Ok(())
    }
}

/// Логгер плеера (Б1): env_logger в stderr плюс дубль строк в файл рядом
/// с exe — у игрока окна «Консоль» нет, диагностика собирается файлом.
/// Формат строки — как [`LogEntry::to_line`] (мм:сс.mmm уровень target msg).
pub fn install_with_file(file: std::fs::File) -> Result<(), log::SetLoggerError> {
    let stderr =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).build();
    let max = stderr.filter();
    log::set_boxed_logger(Box::new(FileLogger {
        stderr,
        file: Mutex::new(file),
    }))?;
    log::set_max_level(max);
    Ok(())
}

/// Секунды от старта процесса (метка времени строки файла).
fn t_seconds() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// env_logger (тот же фильтр/формат stderr) + файл игры.
struct FileLogger {
    stderr: env_logger::Logger,
    file: Mutex<std::fs::File>,
}

impl Log for FileLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        self.stderr.enabled(metadata)
    }

    fn log(&self, record: &Record) {
        self.stderr.log(record);
        use std::io::Write as _;
        if let Ok(mut f) = self.file.lock() {
            let _ = writeln!(
                f,
                "{} {:<5} {} {}",
                fmt_time(t_seconds()),
                record.level(),
                record.target(),
                record.args()
            );
        }
    }

    fn flush(&self) {
        self.stderr.flush();
    }
}

/// Состояние вида консоли (session-only, в файл не пишется): фильтры по
/// уровням, поисковая строка, автопрокрутка списка.
#[derive(Clone, Debug, PartialEq)]
pub struct ConsoleViewState {
    pub errors: bool,
    pub warnings: bool,
    pub messages: bool,
    /// Debug и Trace (с RUST_LOG=trace trace сюда же).
    pub debug: bool,
    pub search: String,
    pub autoscroll: bool,
}

impl Default for ConsoleViewState {
    fn default() -> Self {
        Self {
            errors: true,
            warnings: true,
            messages: true,
            debug: true,
            search: String::new(),
            autoscroll: true,
        }
    }
}

impl ConsoleViewState {
    fn level_on(&self, level: Level) -> bool {
        match level {
            Level::Error => self.errors,
            Level::Warn => self.warnings,
            Level::Info => self.messages,
            Level::Debug | Level::Trace => self.debug,
        }
    }

    /// Проходит ли запись фильтры вида (уровни + подстрока поиска по
    /// сообщению и target, регистронезависимо).
    fn passes(&self, e: &LogEntry) -> bool {
        if !self.level_on(e.level) {
            return false;
        }
        let q = self.search.trim().to_lowercase();
        q.is_empty() || e.msg.to_lowercase().contains(&q) || e.target.to_lowercase().contains(&q)
    }
}

/// «Консоль»: правый док или плавающее окно. Дефолт — плавает внизу по
/// центру: нижний док занят браузером, левый — «Параметры»/«История».
const CONSOLE_SPEC: DockSpec = DockSpec {
    panel_id: "console_dock",
    side: DockSide::Right,
    panel_default: 240.0,
    panel_min: 140.0,
    win_width: 560.0,
    win_size: Some([560.0, 240.0]),
    win_pos: Some([360.0, 470.0]),
    collapsible: false,
    pin: Some(("pin_console", "Прикрепить «Консоль» (правый док)")),
};

/// Док-часть пары: панель, если окно открыто и прикреплено. Вызов — из
/// док-блока frame.rs (до любых Areas).
pub(crate) fn console_docked_ui(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    docked_window_ui(
        &CONSOLE_SPEC,
        ui,
        session.console_open,
        session.console_docked,
        |ui| console_body_ui(ui, session),
    )
}

/// Плавающая часть пары: окно с крестиком + пин прикрепления. Вызов — из
/// плавающей секции frame.rs (после всех Areas).
pub(crate) fn console_float_ui(ui: &mut egui::Ui, session: &mut EditorSession) {
    let saved = session.float_rect_of(WIN_CONSOLE);
    let out = floating_window_ui(
        &CONSOLE_SPEC,
        ui,
        session.console_open,
        session.console_docked,
        WIN_CONSOLE,
        saved,
        |ui| console_body_ui(ui, session),
    );
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(WIN_CONSOLE, rect);
    }
    session.console_open = out.open;
    if out.pin_dock_clicked {
        session.console_docked = true;
    }
}

/// Тело консоли: тулбар (чипы уровней со счётчиками, поиск, автопрокрутка,
/// очистка, счётчик записей) + прокручиваемый список записей. Снапшот буфера
/// берём только когда панель открыта — вызовы идут из док/флоат веток, то
/// есть при закрытой панели сюда не доходим.
pub(crate) fn console_body_ui(ui: &mut egui::Ui, session: &mut EditorSession) {
    let Some(buf) = buffer() else {
        ui.label("логгер консоли не установлен (буфер — только редактор)");
        return;
    };
    let all = buf.snapshot();
    let view = &mut session.console;
    let q = view.search.trim().to_lowercase();
    // Счётчики чипов считаем по поиску (без учёта чипов уровней), чтобы
    // выключенный чип не обнулял свою же цифру.
    let hits = |level: fn(&LogEntry) -> bool| {
        all.iter()
            .filter(|e| level(e))
            .filter(|e| {
                q.is_empty()
                    || e.msg.to_lowercase().contains(&q)
                    || e.target.to_lowercase().contains(&q)
            })
            .count()
    };
    let n_err = hits(|e| e.level == Level::Error);
    let n_warn = hits(|e| e.level == Level::Warn);
    let n_info = hits(|e| e.level == Level::Info);
    let n_debug = hits(|e| matches!(e.level, Level::Debug | Level::Trace));
    let shown = all.iter().filter(|e| view.passes(e)).count();

    ui.horizontal_wrapped(|ui| {
        level_chip(
            ui,
            &mut view.errors,
            "Ошибки",
            n_err,
            crate::theme::STATUS_ERROR,
        );
        level_chip(
            ui,
            &mut view.warnings,
            "Предупреждения",
            n_warn,
            crate::theme::STATUS_WARN,
        );
        level_chip(
            ui,
            &mut view.messages,
            "Сообщения",
            n_info,
            crate::theme::TEXT_STRONG,
        );
        level_chip(ui, &mut view.debug, "Отладка", n_debug, crate::theme::GHOST);
    });
    ui.horizontal_wrapped(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut view.search)
                .hint_text("Поиск (сообщение/target)")
                .desired_width(170.0),
        );
        ui.checkbox(&mut view.autoscroll, "Автопрокрутка");
        if ui
            .button("Очистить")
            .on_hover_text("Очистить буфер консоли")
            .clicked()
        {
            buf.clear();
        }
        ui.separator();
        ui.label(
            egui::RichText::new(format!("{shown} / {}", all.len()))
                .small()
                .color(crate::theme::GHOST),
        );
    });
    ui.separator();

    // Список: домашний рецепт из egui-layout-guard (ловушка 2) — явная
    // ширина ScrollArea, чтобы длинные строки не раздували панель.
    let w = ui.available_width();
    let list_h = ui.available_height();
    let stick = view.autoscroll;
    egui::ScrollArea::vertical()
        .id_salt("console_list")
        .auto_shrink([false, false])
        .min_scrolled_width(w)
        .max_width(w)
        .max_height(list_h)
        .stick_to_bottom(stick)
        .show(ui, |ui| {
            ui.set_max_width(w - 8.0);
            let mut drawn = 0usize;
            for e in &all {
                if !view.passes(e) {
                    continue;
                }
                drawn += 1;
                entry_row_ui(ui, e);
            }
            if drawn == 0 {
                ui.label(
                    egui::RichText::new("нет записей")
                        .small()
                        .color(crate::theme::GHOST),
                );
            }
        });
}

/// Чип-фильтр уровня: toggle_value с цветным лейблом и счётчиком (паттерн
/// чипов типов браузера, content_browser.rs).
fn level_chip(ui: &mut egui::Ui, on: &mut bool, label: &str, count: usize, color: egui::Color32) {
    let text = if *on {
        egui::RichText::new(format!("{label} ({count})")).color(color)
    } else {
        egui::RichText::new(format!("{label} ({count})")).color(crate::theme::GHOST)
    };
    ui.toggle_value(on, text)
        .on_hover_text(format!("Показывать уровень «{label}»"));
}

/// Цвет сообщения по уровню (токены theme.rs).
fn level_color(level: Level) -> egui::Color32 {
    match level {
        Level::Error => crate::theme::STATUS_ERROR,
        Level::Warn => crate::theme::STATUS_WARN,
        Level::Info => crate::theme::TEXT_STRONG,
        Level::Debug | Level::Trace => crate::theme::GHOST,
    }
}

/// Строка записи: время (mono, приглушённо), target (mono, dim), сообщение
/// (цвет уровня) — одним LayoutJob. Клик копирует полную строку в буфер
/// обмена.
fn entry_row_ui(ui: &mut egui::Ui, e: &LogEntry) {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &e.fmt_time(),
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::monospace(10.0),
            color: crate::theme::ICON_FAINT,
            ..Default::default()
        },
    );
    job.append(
        &format!(" {} ", e.target),
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::monospace(10.0),
            color: crate::theme::GHOST,
            ..Default::default()
        },
    );
    job.append(
        &e.msg,
        0.0,
        egui::TextFormat {
            color: level_color(e.level),
            ..Default::default()
        },
    );
    let line = e.to_line();
    let resp = ui
        .add(egui::Label::new(job).sense(egui::Sense::click()))
        .on_hover_text("клик — скопировать строку");
    if resp.clicked() {
        ui.ctx().copy_text(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Тесты НЕ трогают глобальный set_logger (он одноразовый на процесс —
    // съест и остальные тесты крейта): проверяем куски — буфер, формат,
    // делегирование enabled() по фильтру. Записи кладём через push_parts:
    // Record с format_args! в лайфтаймах из хелпера не вернуть.

    /// Глобальный буфер между тестами консоли один — тесты, что его чистят
    /// и что рисуют из него, сериализуем (иначе гонка: «нет записей»).
    static BUF_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// Переполнение капа вытесняет старейшую запись; порядок сохраняется.
    #[test]
    fn buffer_evicts_oldest_at_cap() {
        let buf = ConsoleBuffer::new(3);
        for i in 0..5 {
            buf.push_parts(Level::Info, "t", format!("m{i}"));
        }
        let snap = buf.snapshot();
        assert_eq!(snap.len(), 3, "кап выдержан");
        assert_eq!(snap[0].msg, "m2");
        assert_eq!(snap[2].msg, "m4");
        assert!(snap[0].seq < snap[1].seq && snap[1].seq < snap[2].seq);
    }

    /// clear() пустит буфер (seq при этом не сбрасывается — маркер новых).
    #[test]
    fn clear_empties_but_keeps_seq() {
        let buf = ConsoleBuffer::new(10);
        buf.push_parts(Level::Info, "t", "a".into());
        let seq = buf.snapshot()[0].seq;
        buf.clear();
        assert!(buf.snapshot().is_empty());
        buf.push_parts(Level::Info, "t", "b".into());
        assert!(buf.snapshot()[0].seq > seq);
    }

    /// Формат времени «мм:сс.mmm».
    #[test]
    fn time_format_mm_ss_mmm() {
        assert_eq!(fmt_time(0.0), "00:00.000");
        assert_eq!(fmt_time(83.4567), "01:23.457");
        assert_eq!(fmt_time(600.5), "10:00.500");
        let e = LogEntry {
            seq: 0,
            level: Level::Info,
            target: "t".into(),
            msg: "m".into(),
            t_s: 65.25,
        };
        assert_eq!(e.fmt_time(), "01:05.250");
        assert!(e.to_line().contains("INFO"));
    }

    /// Потоковый вывод режется по LF, CRLF не оставляет \r, последняя строка
    /// без перевода строки не теряется, пустые строки сохраняются.
    #[test]
    fn stdio_lines_keep_empty_lines_and_unterminated_tail() {
        let buf = Arc::new(ConsoleBuffer::new(10));
        forward_stdio_lines(
            std::io::Cursor::new(b"one\r\n\ntwo\nlast"),
            buf.clone(),
            Level::Info,
            "stdout",
        );
        let snap = buf.snapshot();
        let messages: Vec<_> = snap.iter().map(|e| e.msg.as_str()).collect();
        assert_eq!(messages, ["one", "", "two", "last"]);
        assert!(snap.iter().all(|e| e.level == Level::Info));
        assert!(snap.iter().all(|e| e.target == "stdout"));
    }

    /// Не-UTF-8 байты сторонних библиотек не обрывают чтение потока.
    #[test]
    fn stdio_lines_replace_invalid_utf8_and_continue() {
        let buf = Arc::new(ConsoleBuffer::new(10));
        forward_stdio_lines(
            std::io::Cursor::new([b'a', 0xff, b'\n', b'b', b'\n']),
            buf.clone(),
            Level::Error,
            "stderr",
        );
        let snap = buf.snapshot();
        assert_eq!(snap.len(), 2);
        assert_eq!(snap[0].msg, "a\u{fffd}");
        assert_eq!(snap[1].msg, "b");
    }

    /// Неполная строка видна до EOF/закрытия writer, а продолжение обновляет
    /// её существующий seq, а не добавляет вторую запись.
    #[test]
    fn stdio_partial_line_is_visible_before_writer_closes() {
        struct OpenWriterReader {
            step: usize,
            buf: Arc<ConsoleBuffer>,
            first_seq: Option<u64>,
        }

        impl std::io::Read for OpenWriterReader {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                match self.step {
                    0 => {
                        out[..4].copy_from_slice(b"part");
                        self.step = 1;
                        Ok(4)
                    }
                    1 => {
                        let snap = self.buf.snapshot();
                        assert_eq!(snap.len(), 1);
                        assert_eq!(snap[0].msg, "part");
                        self.first_seq = Some(snap[0].seq);
                        out[..8].copy_from_slice(b"ial\nnext");
                        self.step = 2;
                        Ok(8)
                    }
                    2 => {
                        let snap = self.buf.snapshot();
                        assert_eq!(snap.len(), 2);
                        assert_eq!(snap[0].msg, "partial");
                        assert_eq!(snap[0].seq, self.first_seq.unwrap());
                        assert_eq!(snap[1].msg, "next");
                        Ok(0)
                    }
                    _ => unreachable!(),
                }
            }
        }

        let buf = Arc::new(ConsoleBuffer::new(10));
        let reader = OpenWriterReader {
            step: 0,
            buf: buf.clone(),
            first_seq: None,
        };
        forward_stdio_lines(reader, buf.clone(), Level::Info, "stdout");
        assert_eq!(buf.snapshot().len(), 2);
    }

    /// enabled() честно режет по фильтру внутреннего env_logger (правило
    /// RUST_LOG): при фильтре info debug-записи в буфер не попадут бы.
    #[test]
    fn enabled_delegates_to_stderr_filter() {
        let stderr = env_logger::Builder::new()
            .filter_level(log::LevelFilter::Info)
            .build();
        let buf = Arc::new(ConsoleBuffer::new(10));
        let logger = ConsoleLogger {
            stderr,
            buf,
            echo_stderr: true,
        };
        assert!(logger.enabled(&Metadata::builder().level(Level::Info).target("x").build()));
        assert!(logger.enabled(&Metadata::builder().level(Level::Warn).target("x").build()));
        assert!(!logger.enabled(&Metadata::builder().level(Level::Debug).target("x").build()));
        assert!(!logger.enabled(&Metadata::builder().level(Level::Trace).target("x").build()));
    }

    /// Фильтр вида консоли: уровни и подстрока поиска (регистронезависимо,
    /// по msg и target).
    #[test]
    fn view_state_filters_levels_and_search() {
        let mut v = ConsoleViewState::default();
        let e = LogEntry {
            seq: 0,
            level: Level::Warn,
            target: "graphon_render::shadow".into(),
            msg: "каскад обрезан".into(),
            t_s: 1.0,
        };
        assert!(v.passes(&e));
        v.warnings = false;
        assert!(!v.passes(&e), "выключенный уровень режется");
        v.warnings = true;
        v.search = "SHADOW".into();
        assert!(v.passes(&e), "поиск по target регистронезависим");
        v.search = "каскад".into();
        assert!(v.passes(&e), "поиск по msg");
        v.search = "несуществует".into();
        assert!(!v.passes(&e));
        v.search = "  ".into();
        assert!(v.passes(&e), "пробелы — пустой поиск");
    }

    // ─── Стражи видимости (egui-layout-guard): док и плавающее окно ────────

    /// Headless-кадр: тексты с rect и диагонали (крестик заголовка окна).
    struct Frame {
        places: Vec<(String, egui::Rect)>,
        diagonals: Vec<egui::Rect>,
    }

    fn run(
        ctx: &egui::Context,
        session: &mut EditorSession,
        events: Vec<egui::Event>,
        docked: bool,
    ) -> Frame {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        raw.events = events;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if docked {
                    console_docked_ui(ui, session);
                } else {
                    console_float_ui(ui, session);
                }
            });
        });
        full.textures_delta.clear();
        let mut places = Vec::new();
        let mut diagonals = Vec::new();
        for c in &full.shapes {
            match &c.shape {
                egui::epaint::Shape::Text(t) => places.push((
                    t.galley.job.text.clone(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                egui::epaint::Shape::LineSegment { points, .. } => {
                    let d = (points[1] - points[0]).abs();
                    if d.x > 4.0 && (d.x - d.y).abs() < 1.0 {
                        diagonals.push(egui::Rect::from_two_pos(points[0], points[1]));
                    }
                }
                _ => {}
            }
        }
        Frame { places, diagonals }
    }

    fn texts(f: &Frame) -> Vec<&str> {
        f.places.iter().map(|(t, _)| t.as_str()).collect()
    }

    /// Тестовый буфер с двумя записями (ERROR и INFO): глобальный set_logger
    /// не трогаем — ставим только OnceLock-буфер (второй set вернёт Err, что
    /// не страшно: тестам нужен любой живой буфер).
    fn ensure_test_buffer() -> Arc<ConsoleBuffer> {
        if let Some(b) = buffer() {
            if b.snapshot().len() < 2 {
                b.push_parts(Level::Error, "graphon_test", "smoke err".into());
                b.push_parts(Level::Info, "graphon_test", "smoke info".into());
            }
            return b;
        }
        let b = Arc::new(ConsoleBuffer::new(CAP));
        b.push_parts(Level::Error, "graphon_test", "smoke err".into());
        b.push_parts(Level::Info, "graphon_test", "smoke info".into());
        let _ = BUFFER.set(b.clone());
        buffer().unwrap()
    }

    /// Страж (egui-layout-guard), оба варианта пары. Опорные подписи — снизу
    /// сгиба тела: «Очистить», «Автопрокрутка», строка поиска; плюс записи
    /// тестового буфера в списке. Плавающее окно прогреваем кадром (первый
    /// прогон — sizing-пасс, шейпов нет).
    #[test]
    fn console_visible_headless_both_variants() {
        let _g = BUF_TEST_LOCK.lock().unwrap();
        let buf = ensure_test_buffer();
        for docked in [true, false] {
            // Детерминированное наполнение перед каждым вариантом (гонки
            // с clear_button_empties_buffer исключены локом выше).
            buf.clear();
            buf.push_parts(Level::Error, "graphon_test", "smoke err".into());
            buf.push_parts(Level::Info, "graphon_test", "smoke info".into());
            let ctx = egui::Context::default();
            let mut session = crate::editor::test_session();
            session.console_open = true;
            session.console_docked = docked;
            run(&ctx, &mut session, vec![], docked);
            let f = run(&ctx, &mut session, vec![], docked);
            let texts = texts(&f);
            for needle in ["Очистить", "Автопрокрутка", "Поиск (сообщение/target)"]
            {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "док={docked}: «{needle}» пропал из кадра: {texts:?}"
                );
            }
            assert!(
                texts.iter().any(|t| t.contains("smoke err")),
                "док={docked}: записи буфера не видны: {texts:?}"
            );
            assert!(
                texts.iter().any(|t| t.contains("Ошибки (")),
                "док={docked}: чип уровней не виден: {texts:?}"
            );
        }
        // Буфер не пуст — страж честный, не заглушку проверяет.
        assert!(buf.snapshot().len() >= 2);
    }

    /// Клик по «Очистить» чистит буфер (не глобальный логгер — только память).
    #[test]
    fn clear_button_empties_buffer() {
        let _g = BUF_TEST_LOCK.lock().unwrap();
        let buf = ensure_test_buffer();
        buf.clear();
        buf.push_parts(Level::Error, "graphon_test", "smoke err".into());
        buf.push_parts(Level::Info, "graphon_test", "smoke info".into());
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.console_open = true;
        session.console_docked = true;
        run(&ctx, &mut session, vec![], true);
        let f = run(&ctx, &mut session, vec![], true);
        // Хит-тест по виджетам прошлого кадра — клик на третьем прогоне.
        let r = f
            .places
            .iter()
            .find(|(t, _)| t.contains("Очистить"))
            .map(|(_, r)| *r)
            .unwrap_or_else(|| panic!("«Очистить» не найден: {:?}", f.places));
        let c = r.center();
        let click = vec![
            egui::Event::PointerMoved(c),
            egui::Event::PointerButton {
                pos: c,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
            egui::Event::PointerButton {
                pos: c,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        ];
        run(&ctx, &mut session, click, true);
        assert!(buffer().unwrap().snapshot().is_empty(), "буфер очищен");
    }

    /// env-гейт GRAPHON_PANEL=console: открытость и прикрепление консоли
    /// под гейтом, остальные поля применяются (паттерн particles,
    /// editor.rs::ui_settings_snapshot_and_apply).
    #[test]
    fn console_prefs_env_gated_like_particles() {
        let mut s = crate::editor::test_session();
        s.console_open = true;
        s.console_docked = true;
        let ui = s.ui_snapshot();
        assert!(ui.console_open && ui.console_docked, "снапшот несёт флаги");

        let mut c = crate::editor::test_session();
        let vp = c.viewport_snapshot();
        c.apply_ui_settings(&ui, &vp, true, false);
        assert!(
            !c.console_open && !c.console_docked,
            "GRAPHON_PANEL сильнее настроек: открытость и прикрепление под гейтом"
        );

        let mut b = crate::editor::test_session();
        b.apply_ui_settings(&ui, &vp, false, false);
        assert!(
            b.console_open && b.console_docked,
            "без env-гейта применяются"
        );
        assert_eq!(b.ui_snapshot().console_open, true);
    }
}
