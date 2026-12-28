//! Окно «Последовательность» (`.geseq`): таймлайн сцены.
//!
//! Черновик — рабочая копия ассета в сессии (правки идут сюда, «Сохранить»
//! пишет на диск и перечитывает мир). Undo — `Command::Sequence` со
//! снапшотами канонического YAML и merge по жесту drag'а/контрола.
//!
//! Превью-скраббинг снимает `WorldSnapshot` при первом входе и
//! восстанавливает мир на ■/закрытии/смене ассета — правки ключей не
//! пачкают авторскую сцену. На время превью гизмо вьюпорта блокируется
//! (флаг `session.sequence_editor.preview` читает frame-гейт).

use crate::editor::windows::{docked_window_ui, floating_window_ui, DockSide, DockSpec};
use crate::editor::{EditorSession, WIN_SEQUENCE};
use crate::sequence::{
    sample_shake_envelope, CameraKey, CutKey, PropertyKey, SeqEase, SeqEvent, SeqTake, SeqTrack,
    SeqValue, SequenceAsset, ShakeKey, TransformKey,
};
use crate::world::{camera_pose_decompose, World};

const SEQ_SPEC: DockSpec = DockSpec {
    panel_id: "sequence_editor_dock",
    side: DockSide::Bottom,
    panel_default: 420.0,
    panel_min: 220.0,
    win_width: 900.0,
    win_size: Some([900.0, 430.0]),
    win_pos: Some([140.0, 140.0]),
    collapsible: false,
    pin: Some((
        "pin_sequence",
        "Прикрепить «Последовательность» (нижний док)",
    )),
};

/// Состояние панели (живёт в EditorSession).
pub struct SequenceEditorState {
    /// Видимое окно таймлайна, сек; None — весь ассет.
    pub view: Option<[f32; 2]>,
    pub playhead: f32,
    pub selected_track: Option<usize>,
    pub selected_key: Option<usize>,
    /// Редактируемый тейк открытого файла (0 — «Основной»). Play идёт по
    /// активному тейку сцены; панель может смотреть другой.
    pub take: usize,
    pub snap: f32,
    pub preview: bool,
    /// Статус live-record (ошибка выбора/нет Play/результат merge).
    pub record_note: Option<String>,
    /// Число чужих pending-записей, о которых уже сказано в `record_note`:
    /// подсказка «Запись ждёт …» не спамится каждый кадр.
    pending_seen: usize,
    /// Warn-тост «Превью: остановите превью» показан за текущее превью.
    pub preview_save_warned: bool,
    /// Предыдущая позиция скраба: события полного скраба ищутся в
    /// `(prev_scrub, playhead]` (Э11).
    pub prev_scrub: f32,
    /// События/звуки последнего шага скраба — компактная строка панели,
    /// шина не копится.
    pub last_scrub_events: Vec<String>,
    /// Счётчик жестов: drag/правка одного контрола — одна undo-команда.
    gesture: u64,
    last_control: Option<u64>,
    /// Исходные индексы ключа на время редактирования в инспекторе: после
    /// сортировки по `t` текущий индекс меняется, а undo-жест остаётся тем же.
    inspector_origin: Option<(usize, usize)>,
    drag: Option<KeyDrag>,
    /// Кэш канонического YAML черновика для dirty-маркера: пересчёт только
    /// при вводе/клике или после внешней замены черновика (undo/redo,
    /// pending-запись), а не каждый кадр панели.
    pub(crate) dirty_text: Option<String>,
    /// Подтверждение потери несохранённого черновика при reload/open.
    pending_draft: Option<DraftIntent>,
}

impl Default for SequenceEditorState {
    fn default() -> Self {
        Self {
            view: None,
            playhead: 0.0,
            selected_track: None,
            selected_key: None,
            take: 0,
            snap: 1.0 / 30.0,
            preview: false,
            record_note: None,
            pending_seen: 0,
            preview_save_warned: false,
            prev_scrub: 0.0,
            last_scrub_events: Vec::new(),
            gesture: 0,
            last_control: None,
            inspector_origin: None,
            drag: None,
            dirty_text: None,
            pending_draft: None,
        }
    }
}

impl SequenceEditorState {
    pub(crate) fn has_pending_draft(&self) -> bool {
        self.pending_draft.is_some()
    }

    fn gesture_for(&mut self, control: u64) -> u64 {
        if self.last_control != Some(control) {
            self.gesture += 1;
            self.last_control = Some(control);
        }
        self.gesture
    }

    fn fresh_gesture(&mut self) -> u64 {
        self.gesture += 1;
        self.last_control = None;
        self.inspector_origin = None;
        self.gesture
    }

    /// Undo/redo заменяет ассет целиком: индексы активного жеста и выбора
    /// больше не описывают те же объекты, поэтому безопаснее их снять.
    pub(crate) fn sanitize_after_external_edit(&mut self, asset: &SequenceAsset) {
        self.drag = None;
        self.selected_track = None;
        self.selected_key = None;
        self.fresh_gesture();
        self.take = self.take.min(asset.take_count().saturating_sub(1));
        let duration = asset.take_duration(self.take).max(0.0);
        self.playhead = self.playhead.clamp(0.0, duration);
        if let Some(view) = self.view {
            store_view(self, view, duration.max(0.05));
        }
    }
}

struct KeyDrag {
    track: usize,
    key: usize,
    before: String,
    gesture: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DraftIntent {
    Reload,
    Open(String),
}

/// Снимок мира до превью-скраббинга.
pub struct SequencePreview {
    pub snapshot: crate::world::WorldSnapshot,
    pub view_camera: Option<u64>,
    /// Имя сцены на момент снимка: после смены сцены снимок не
    /// восстанавливается (иначе вернул бы чужой мир).
    pub scene_name: String,
}

pub(crate) fn docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    docked_window_ui(
        &SEQ_SPEC,
        ui,
        session.sequence_open,
        session.sequence_docked,
        |ui| panel_body(ui, world, session),
    )
}

pub(crate) fn float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let saved = session.float_rect_of(WIN_SEQUENCE);
    let out = floating_window_ui(
        &SEQ_SPEC,
        ui,
        session.sequence_open,
        session.sequence_docked,
        WIN_SEQUENCE,
        saved,
        |ui| panel_body(ui, world, session),
    );
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(WIN_SEQUENCE, rect);
    }
    session.sequence_open = out.open;
    if out.pin_dock_clicked {
        session.sequence_docked = true;
    }
}

/// Тело панели — общее для дока и плавающего окна.
pub fn panel_body(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    // Play сам разыгрывает секвенцию: превью-снимок редактора сбрасываем
    // БЕЗ restore — иначе кадр таймлайна лёг бы поверх идущего Play.
    if world.playing && session.sequence_editor.preview {
        session.sequence_editor.preview = false;
        session.sequence_preview = None;
        session.sequence_editor.prev_scrub = 0.0;
        session.sequence_editor.last_scrub_events.clear();
        // Флаги скраба снимаем без restore поз/камер: Play ведёт кадр.
        world.sequence_scrub_cancel();
    }
    let Some(rel) = session.sequence_editing.clone() else {
        ui.label("Нет ассета: двойной клик по .geseq в браузере.");
        return;
    };
    if session.sequence_editor.preview && session.sequence_draft_rel.as_deref() != Some(&rel) {
        stop_preview(world, session);
    }
    ensure_draft(world, session, &rel);
    let mut draft = session.sequence_draft.take();
    body(ui, world, session, &mut draft, &rel);
    session.sequence_draft = draft;
}

fn ensure_draft(world: &World, session: &mut EditorSession, rel: &str) {
    if session.sequence_draft_rel.as_deref() == Some(rel) {
        return;
    }
    session.sequence_editor.selected_track = None;
    session.sequence_editor.selected_key = None;
    session.sequence_editor.drag = None;
    session.sequence_editor.view = None;
    session.sequence_editor.fresh_gesture();
    // resolve_asset_path учитывает loose-моды: панель открывает тот же
    // файл, который потом читает рантайм.
    let path = crate::gltf::resolve_asset_path(rel);
    let loaded = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| SequenceAsset::from_geseq_str(&t).ok());
    session.sequence_saved_text = loaded.as_ref().and_then(|a| a.to_geseq_string().ok());
    // Тейк: назначенный сцене файл открывается на активном тейке сцены,
    // иначе сохраняется прежний выбор и клампится к числу тейков.
    let mut take = session.sequence_editor.take;
    if let Some(a) = &loaded {
        take = take.min(a.take_count().saturating_sub(1));
        // Композиция: у каждого файла сцены свой тейк; у активного файла
        // зеркало — `sequence_take`, если вектор ещё не нормализован.
        let active = world.sequence_ref.as_ref().is_some_and(|r| {
            crate::world::graph_rel_key(&r.path) == crate::world::graph_rel_key(rel)
        });
        let scene_take = world
            .sequence_take_for_rel(rel)
            .or_else(|| active.then_some(world.sequence_take));
        if let Some(scene_take) = scene_take {
            take = scene_take.min(a.take_count().saturating_sub(1));
        }
    }
    session.sequence_editor.take = take;
    session.sequence_editor.playhead = loaded.as_ref().map_or(0.0, |a| {
        session
            .sequence_editor
            .playhead
            .clamp(0.0, a.take_duration(take).max(0.0))
    });
    session.sequence_editor.dirty_text = None;
    session.sequence_draft = loaded;
    session.sequence_draft_rel = Some(rel.to_string());
}

fn draft_dirty(draft: Option<&SequenceAsset>, saved: Option<&str>) -> bool {
    draft.is_some_and(|asset| {
        asset
            .to_geseq_string()
            .map_or(true, |text| saved != Some(text.as_str()))
    })
}

/// Двойной клик по `.geseq`: грязный черновик сначала требует явного
/// подтверждения, чистый переключается сразу.
pub(crate) fn request_open_sequence(world: &World, session: &mut EditorSession, rel: String) {
    session.sequence_open = true;
    if session.sequence_editing.as_deref() == Some(rel.as_str()) {
        return;
    }
    if let Some(recorded) = session
        .sequence_editing
        .as_deref()
        .and_then(|current| world.sequence_record_take_for(current))
    {
        session.sequence_editor.record_note = Some(format!(
            "Идёт запись в тейк {} — сначала нажмите «■ Стоп»",
            recorded + 1
        ));
        return;
    }
    if draft_dirty(
        session.sequence_draft.as_ref(),
        session.sequence_saved_text.as_deref(),
    ) {
        session.sequence_editor.pending_draft = Some(DraftIntent::Open(rel));
    } else {
        session.sequence_editing = Some(rel);
    }
}

fn request_reload_sequence(
    world: &World,
    session: &mut EditorSession,
    rel: &str,
    draft: Option<&SequenceAsset>,
) {
    if let Some(recorded) = world.sequence_record_take_for(rel) {
        session.sequence_editor.record_note = Some(format!(
            "Идёт запись в тейк {} — перечитывание доступно после «■ Стоп»",
            recorded + 1
        ));
        return;
    }
    if draft_dirty(draft, session.sequence_saved_text.as_deref()) {
        session.sequence_editor.pending_draft = Some(DraftIntent::Reload);
    } else {
        session.sequence_draft_rel = None;
    }
}

fn apply_draft_intent(session: &mut EditorSession, intent: DraftIntent) {
    session.sequence_editor.pending_draft = None;
    session.sequence_draft_rel = None;
    if let DraftIntent::Open(rel) = intent {
        session.sequence_editing = Some(rel);
    }
}

pub(crate) fn draft_guard_ui(ctx: &egui::Context, session: &mut EditorSession) {
    let Some(intent) = session.sequence_editor.pending_draft.clone() else {
        return;
    };
    let (mut discard, mut cancel) = (false, false);
    let escape = crate::editor::save_prompt::show(
        ctx,
        "sequence_draft_guard",
        "Несохранённые изменения",
        |ui| {
            ui.label(match &intent {
                DraftIntent::Reload => {
                    "Перечитать файл и отбросить несохранённые изменения?".to_string()
                }
                DraftIntent::Open(rel) => {
                    format!("Открыть «{rel}» и отбросить несохранённые изменения?")
                }
            });
            ui.add_space(4.0);
            ui.weak("Отмена оставляет черновик открытым; его можно сохранить кнопкой ниже.");
            ui.horizontal(|ui| {
                if ui.button("Не сохранять").clicked() {
                    discard = true;
                }
                if ui.button("Отмена").clicked() {
                    cancel = true;
                }
            });
        },
    );
    if discard {
        apply_draft_intent(session, intent);
    } else if cancel || escape {
        session.sequence_editor.pending_draft = None;
    }
}

fn save(world: &mut World, session: &mut EditorSession, rel: &str, text: &str) {
    let path = crate::gltf::resolve_asset_path(rel);
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("последовательность «{rel}»: запись не удалась: {e}");
        return;
    }
    session.sequence_saved_text = Some(text.to_string());
    // Мир перечитывает сохранённый файл: активный — в рантайм панели,
    // неактивный — в свой слой композиции (Play играет его вместе с другими).
    let active = world
        .sequence_ref
        .as_ref()
        .is_some_and(|r| crate::world::graph_rel_key(&r.path) == crate::world::graph_rel_key(rel));
    match world.reload_sequence_file(rel) {
        Ok(()) => {
            if active {
                sync_active_take_after_reload(world, session);
            }
        }
        Err(e) => log::warn!("последовательность «{rel}»: мир не перечитал ассет: {e}"),
    }
    session.browser.invalidate_asset(rel);
    log::info!("последовательность «{rel}» сохранена");
}

/// После перечитывания сохранённого ассета: сохранённый черновик мог
/// добавить тейк, поэтому активный тейк сцены — выбранный в панели (иначе
/// Play играл бы старый). Сцена помечается dirty только если тейк реально
/// сменился: обычное сохранение не должно пачкать сцену.
fn sync_active_take_after_reload(world: &mut World, session: &mut EditorSession) {
    let before = world.sequence_take;
    world.set_sequence_take(session.sequence_editor.take);
    if world.sequence_take != before {
        session.mark_dirty();
    }
}

/// `prev_scrub` после первого входа в drag: на t=0 сохраняем стартовый
/// −ε, чтобы событие ровно на нуле сработало на первом движении.
fn scrub_prev_after_enter(t: f32) -> f32 {
    if t <= 0.0 {
        -1e-4
    } else {
        t
    }
}

/// Временное окно всегда остаётся внутри длительности выбранного тейка.
fn clamp_view(view: [f32; 2], duration: f32) -> [f32; 2] {
    let duration = if duration.is_finite() {
        duration.max(0.05)
    } else {
        0.05
    };
    let raw_span = view[1] - view[0];
    let span = if raw_span.is_finite() {
        raw_span.clamp(0.05, duration)
    } else {
        duration
    };
    let start = if view[0].is_finite() {
        view[0].clamp(0.0, duration - span)
    } else {
        0.0
    };
    [start, start + span]
}

fn store_view(state: &mut SequenceEditorState, view: [f32; 2], duration: f32) {
    let view = clamp_view(view, duration);
    state.view = if view[1] - view[0] >= duration - 1e-4 {
        None
    } else {
        Some(view)
    };
}

fn start_preview(
    world: &mut World,
    session: &mut EditorSession,
    asset: &SequenceAsset,
    take: usize,
) {
    if session.sequence_preview.is_none() {
        session.sequence_preview = Some(SequencePreview {
            snapshot: world.snapshot(),
            view_camera: world.view_camera,
            scene_name: world.scene_name.clone(),
        });
    }
    session.sequence_editor.preview = true;
    session.sequence_editor.preview_save_warned = false;
    // Скраб (Э11): бэкап аниматоров, NLA снят, базовые камеры запомнены.
    // Композиция: черновик открытого файла заменяет свой слой, остальные
    // файлы сцены остаются в кадре.
    world.sequence_scrub_begin_composed(session.sequence_draft_rel.as_deref(), asset, take);
    // Событие ровно на t=0 — на первом движении.
    session.sequence_editor.prev_scrub = session.sequence_editor.playhead - 1e-4;
    session.sequence_editor.last_scrub_events.clear();
}

pub(crate) fn stop_preview(world: &mut World, session: &mut EditorSession) {
    session.sequence_editor.preview = false;
    session.sequence_editor.preview_save_warned = false;
    session.sequence_editor.prev_scrub = 0.0;
    session.sequence_editor.last_scrub_events.clear();
    // Аниматоры/NLA/камеры скраба — из бэкапа; снимок ниже вернёт мир.
    world.sequence_scrub_end();
    if let Some(p) = session.sequence_preview.take() {
        if p.scene_name == world.scene_name {
            // Превью возвращает контент, но не авторскую секвенцию: смена
            // тейка/«＋ тейк» во время превью не должна откатываться
            // снимком, взятым до правки.
            let seq = world.sequence_authoring_state();
            world.restore(p.snapshot);
            world.restore_sequence_authoring(seq);
            world.view_camera = p.view_camera;
        }
    }
}

fn has_edit_input(ui: &egui::Ui) -> bool {
    ui.ctx().input(|i| {
        i.pointer.any_pressed()
            || i.pointer.any_released()
            || i.pointer.primary_down()
            || i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::Paste(_)
                )
            })
    })
}

fn body(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    draft: &mut Option<SequenceAsset>,
    rel: &str,
) {
    ui.horizontal(|ui| {
        ui.label(rel.to_string());
        if ui
            .small_button("↻")
            .on_hover_text("Перечитать .geseq с диска")
            .clicked()
        {
            request_reload_sequence(world, session, rel, draft.as_ref());
        }
    });
    let Some(asset) = draft.as_mut() else {
        ui.colored_label(
            egui::Color32::YELLOW,
            "Файл не читается как .geseq (отсутствует или битый).",
        );
        return;
    };
    if !asset.duration.is_finite() || asset.duration <= 0.0 {
        asset.duration = 1.0;
    }
    let take = session
        .sequence_editor
        .take
        .min(asset.take_count().saturating_sub(1));
    session.sequence_editor.take = take;
    if session
        .sequence_editor
        .selected_track
        .is_some_and(|i| i >= asset.take_tracks(take).len())
    {
        session.sequence_editor.selected_track = None;
        session.sequence_editor.selected_key = None;
    }
    // Live-record: результат мог финализироваться стопом Play без панели.
    // Забираем только запись этого rel/сцены/тейка; чужую оставляем ждать
    // свой `.geseq` и подсказываем, где она.
    let scene_name = world.scene_name.clone();
    let scene_path = world.scene_path.clone();
    let take_u32 = take as u32;
    if let Some(tracks) =
        world.take_sequence_record_pending(rel, &scene_name, &scene_path, take_u32)
    {
        // Своя запись забрана — счётчик чужих pending и подсказка сброшены.
        session.sequence_editor.pending_seen = 0;
        if session
            .sequence_editor
            .record_note
            .as_deref()
            .is_some_and(|n| n.starts_with("Запись ждёт"))
        {
            session.sequence_editor.record_note = None;
        }
        merge_record(world, session, asset, rel, take, tracks);
    } else {
        let others = world.sequence_record_pending_others(rel, &scene_name, &scene_path, take_u32);
        if others.is_empty() {
            // Pending забран/исчез — не держим жёлтую строку.
            session.sequence_editor.pending_seen = 0;
            if session
                .sequence_editor
                .record_note
                .as_deref()
                .is_some_and(|n| n.starts_with("Запись ждёт"))
            {
                session.sequence_editor.record_note = None;
            }
        } else if session.sequence_editor.pending_seen != others.len() {
            // Подсказка — только при изменении числа чужих pending.
            session.sequence_editor.pending_seen = others.len();
            if let Some((other_rel, other_scene, other_path)) = others.first() {
                let path_note = if other_path.is_empty() {
                    String::new()
                } else {
                    format!(" · {other_path}")
                };
                session.sequence_editor.record_note = Some(format!(
                    "Запись ждёт «{other_rel}» (сцена «{other_scene}»{path_note}), не слита"
                ));
            }
        }
    }
    toolbar(ui, world, session, asset, rel, take);
    if let Some(note) = session.sequence_editor.record_note.clone() {
        ui.colored_label(crate::theme::STATUS_WARN, note);
    }
    ui.separator();
    // Тулбар и сохранение остаются на месте; длинный список дорожек и
    // инспектор прокручиваются в оставшейся высоте дока/окна.
    let footer_height = 36.0;
    let scroll_height = (ui.available_height() - footer_height).max(60.0);
    let content_width = ui.available_width();
    let mut serialization_failed = false;
    egui::ScrollArea::vertical()
        .id_salt(("sequence_body", rel, take))
        .auto_shrink([false, false])
        .max_width(content_width)
        .max_height(scroll_height)
        .show(ui, |ui| {
            ui.set_min_width(content_width);
            ui.set_max_width(content_width);
            timeline_ui(ui, world, session, asset, rel, take);
            // Полный скраб (Э11): события/звуки последнего шага — компактной
            // строкой; шину мира панель дренирует, чтобы не копились.
            if !session.sequence_editor.last_scrub_events.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(crate::theme::STATUS_WARN, "скраб:");
                    ui.weak(session.sequence_editor.last_scrub_events.join(" · "));
                });
            }
            ui.separator();
            key_inspector(ui, world, session, asset, rel, take);
            // Канонический YAML пересчитывается не каждый кадр: ввод/клик или
            // внешняя замена черновика (undo/redo, pending-запись) сбрасывают кэш.
            let may_edit = has_edit_input(ui);
            if may_edit || session.sequence_editor.dirty_text.is_none() {
                match asset.to_geseq_string() {
                    Ok(text) => session.sequence_editor.dirty_text = Some(text),
                    Err(_) => serialization_failed = true,
                }
            }
        });
    let dirty = {
        let text = session.sequence_editor.dirty_text.as_deref();
        session.sequence_saved_text.as_deref() != text
    };
    ui.separator();
    ui.horizontal(|ui| {
        if ui
            .add_enabled(dirty, egui::Button::new("Сохранить"))
            .on_hover_text("Записать .geseq и перечитать ассет в мир")
            .clicked()
        {
            if let Some(text) = session.sequence_editor.dirty_text.clone() {
                save(world, session, rel, &text);
            }
        }
        if dirty {
            ui.colored_label(egui::Color32::YELLOW, "● не сохранено");
        }
        if session.sequence_editor.preview {
            ui.colored_label(crate::theme::STATUS_WARN, "превью: мир снимком");
        }
    });
    if serialization_failed {
        ui.colored_label(egui::Color32::RED, "Сериализация .geseq не удалась");
    }
}

fn toolbar(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    asset: &mut SequenceAsset,
    rel: &str,
    take: usize,
) {
    ui.horizontal(|ui| {
        ui.label("Длительность:");
        let mut duration = asset.take_duration(take);
        if ui
            .add(
                egui::DragValue::new(&mut duration)
                    .speed(0.05)
                    .range(0.1..=3600.0)
                    .suffix(" с"),
            )
            .changed()
        {
            set_duration(session, asset, rel, take, duration);
        }
        ui.label("Снап:");
        ui.add(
            egui::DragValue::new(&mut session.sequence_editor.snap)
                .speed(0.001)
                .range(0.001..=1.0)
                .suffix(" с"),
        );
        if ui
            .small_button("▶")
            .on_hover_text("Превью с playhead (снимок мира, ■ — вернуть)")
            .clicked()
        {
            start_preview(world, session, asset, take);
            let t = session.sequence_editor.playhead;
            world.sequence_apply_asset_composed(Some(rel), asset, take, t);
        }
        if ui
            .small_button("■")
            .on_hover_text("Остановить превью и вернуть мир")
            .clicked()
        {
            stop_preview(world, session);
        }
        if ui
            .small_button("⏺")
            .on_hover_text(
                "Ключ текущей позы/значения в playhead; тряска без ключей — \
                 amp 0.05, 12 Гц, rot 0, roll 0",
            )
            .clicked()
        {
            record_key(world, session, asset, rel, take);
        }
        // Live-record из Play (Э7): отдельно от ручного «⏺».
        if let Some((t, keys)) = world.sequence_recording() {
            let record_take = world.sequence_record_take_for(rel).unwrap_or(take as u32);
            ui.colored_label(
                egui::Color32::from_rgb(230, 70, 70),
                format!("● REC {t:.1} с · {keys} ключей"),
            );
            if ui
                .small_button("■ Стоп")
                .on_hover_text("Финализировать запись и добавить ключи в черновик")
                .clicked()
            {
                let scene_name = world.scene_name.clone();
                let scene_path = world.scene_path.clone();
                if let Some(tracks) =
                    world.stop_sequence_record(rel, &scene_name, &scene_path, record_take)
                {
                    merge_record(world, session, asset, rel, record_take as usize, tracks);
                } else if let Some((other_rel, other_scene, other_path)) = world
                    .sequence_record_pending_others(rel, &scene_name, &scene_path, take as u32)
                    .first()
                {
                    // Запись начата из другого черновика: результат остался
                    // в pending и не слит в открытый.
                    let path_note = if other_path.is_empty() {
                        String::new()
                    } else {
                        format!(" · {other_path}")
                    };
                    session.sequence_editor.record_note = Some(format!(
                        "Запись ждёт «{other_rel}» (сцена «{other_scene}»{path_note}), не слита"
                    ));
                }
            }
        } else if ui
            .small_button("● Запись")
            .on_hover_text(
                "Запись поз из Play: камера Play и выбранные объект/пустышка/свет; \
                 ключи по fixed-шагу, easing линейный",
            )
            .clicked()
        {
            start_record(world, session, rel, take);
        }
        ui.menu_button("＋ трек", |ui| {
            add_track_menu(ui, world, session, asset, take, rel)
        });
        if ui
            .small_button("Назначить сцене")
            .on_hover_text(
                "Добавить этот .geseq в список последовательностей сцены и сделать активным",
            )
            .clicked()
        {
            match world.assign_sequence(rel.to_string()) {
                Ok(()) => {
                    session.mark_dirty();
                    session.sequence_editor.take = world.sequence_take;
                    log::info!("последовательность «{rel}» назначена сцене");
                }
                Err(e) => log::warn!("последовательность «{rel}»: {e}"),
            }
        }
        let active = world.sequence_ref.as_ref().is_some_and(|r| {
            crate::world::graph_rel_key(&r.path) == crate::world::graph_rel_key(rel)
        });
        if active {
            ui.colored_label(egui::Color32::LIGHT_GREEN, "сцена");
        }
    });
    // Тейки (Э9): селектор, добавление/удаление/переименование. Активный
    // тейк сцены — тот, что играет Play; панель переключает и его.
    take_row(ui, world, session, asset, rel, take);
    let mut autoplay = asset.autoplay;
    if ui
        .checkbox(&mut autoplay, "Автозапуск в Play")
        .on_hover_text("Снимите для запуска кнопкой или нодой Play Sequence")
        .changed()
    {
        let before = asset.to_geseq_string().unwrap_or_default();
        asset.autoplay = autoplay;
        let after = asset.to_geseq_string().unwrap_or_default();
        let gesture = session.sequence_editor.fresh_gesture();
        session.push_sequence(rel.to_string(), gesture, before, after);
        session.sequence_editor.dirty_text = None;
    }
    // Список последовательностей сцены: активный/открытый, «Снять».
    scene_sequences_row(ui, world, session, rel);
}

fn set_duration(
    session: &mut EditorSession,
    asset: &mut SequenceAsset,
    rel: &str,
    take: usize,
    duration: f32,
) {
    let before = asset.to_geseq_string().unwrap_or_default();
    *asset.take_duration_mut(take) = duration;
    let after = asset.to_geseq_string().unwrap_or_default();
    let g = session.sequence_editor.gesture_for(9002);
    session.push_sequence(rel.to_string(), g, before, after);
}

fn take_label(asset: &SequenceAsset, take: usize) -> String {
    if take == 0 {
        "Основной".to_string()
    } else {
        let name = asset.take_name(take);
        if name.is_empty() {
            format!("Тейк {}", take + 1)
        } else {
            name.to_string()
        }
    }
}

fn take_row(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    asset: &mut SequenceAsset,
    rel: &str,
    take: usize,
) {
    let mut chosen = take;
    let mut switched = false;
    if let Some(recorded) = world.sequence_record_take_for(rel) {
        ui.horizontal(|ui| {
            ui.label("Тейк:");
            ui.strong(take_label(asset, take));
            ui.weak(format!(
                "· идёт запись в тейк {}; сначала нажмите «■ Стоп»",
                recorded + 1
            ));
        });
        return;
    }
    ui.horizontal(|ui| {
        ui.label("Тейк:");
        egui::ComboBox::from_id_salt("sequence_take")
            .selected_text(take_label(asset, take))
            .show_ui(ui, |ui| {
                for i in 0..asset.take_count() {
                    if ui
                        .selectable_label(i == take, take_label(asset, i))
                        .clicked()
                        && i != take
                    {
                        chosen = i;
                        switched = true;
                    }
                }
            });
        if ui
            .small_button("＋ тейк")
            .on_hover_text("Добавить тейк с длительностью текущего")
            .clicked()
        {
            chosen = add_take(session, asset, rel, take);
            switched = true;
        }
        if take > 0 {
            if ui
                .add_enabled(asset.take_count() > 1, egui::Button::new("Удалить тейк"))
                .on_hover_text("Последний тейк удалить нельзя")
                .clicked()
            {
                let before = asset.to_geseq_string().unwrap_or_default();
                asset.takes.remove(take - 1);
                let after = asset.to_geseq_string().unwrap_or_default();
                let g = session.sequence_editor.fresh_gesture();
                session.push_sequence(rel.to_string(), g, before, after);
                chosen = take.saturating_sub(1).min(asset.take_count() - 1);
                switched = true;
            }
            let mut name = asset.take_name(take).to_string();
            if ui
                .add(egui::TextEdit::singleline(&mut name).hint_text("имя тейка"))
                .changed()
            {
                let before = asset.to_geseq_string().unwrap_or_default();
                asset.takes[take - 1].name = name;
                let after = asset.to_geseq_string().unwrap_or_default();
                let g = session.sequence_editor.gesture_for(9001 + take as u64);
                session.push_sequence(rel.to_string(), g, before, after);
            }
        }
    });
    if switched {
        switch_take(world, session, asset, rel, chosen);
    }
}

/// «＋ тейк»: новый тейк с длительностью текущего + одна undo-команда.
/// Возвращает индекс нового тейка.
fn add_take(
    session: &mut EditorSession,
    asset: &mut SequenceAsset,
    rel: &str,
    take: usize,
) -> usize {
    let before = asset.to_geseq_string().unwrap_or_default();
    let duration = asset.take_duration(take).max(0.1);
    let name = format!("Тейк {}", asset.take_count() + 1);
    asset.takes.push(SeqTake {
        name,
        duration,
        tracks: Vec::new(),
    });
    let after = asset.to_geseq_string().unwrap_or_default();
    let g = session.sequence_editor.fresh_gesture();
    session.push_sequence(rel.to_string(), g, before, after);
    asset.take_count() - 1
}

/// Переключение тейка панели: активный тейк сцены (если файл активен) и
/// продолжение превью уже на новом тейке. Вынесено из `take_row` для
/// тестов без egui.
fn switch_take(
    world: &mut World,
    session: &mut EditorSession,
    asset: &mut SequenceAsset,
    rel: &str,
    chosen: usize,
) {
    if let Some(recorded) = world.sequence_record_take_for(rel) {
        session.sequence_editor.record_note = Some(format!(
            "Идёт запись в тейк {} — смена тейка отменена",
            recorded + 1
        ));
        return;
    }
    let chosen = chosen.min(asset.take_count().saturating_sub(1));
    session.sequence_editor.take = chosen;
    session.sequence_editor.selected_track = None;
    session.sequence_editor.selected_key = None;
    session.sequence_editor.view = None;
    session.sequence_editor.drag = None;
    session.sequence_editor.fresh_gesture();
    session.sequence_editor.playhead = session
        .sequence_editor
        .playhead
        .clamp(0.0, asset.take_duration(chosen).max(0.0));
    // Файл сцены: переключение тейка меняет его слой композиции (активный
    // файл заодно — рантайм панели). Членство — по refs, а не по вектору
    // тейков: у свежей сцены он ещё может быть пуст.
    let key = crate::world::graph_rel_key(rel);
    let active = world
        .sequence_ref
        .as_ref()
        .is_some_and(|r| crate::world::graph_rel_key(&r.path) == key);
    let in_scene = active
        || world
            .sequence_refs
            .iter()
            .any(|r| crate::world::graph_rel_key(&r.path) == key);
    let before_take = if in_scene {
        Some(world.sequence_take_for_rel(rel).unwrap_or(if active {
            world.sequence_take
        } else {
            0
        }))
    } else {
        None
    };
    // Новый тейк обязан существовать в ассете мира: «＋ тейк» пишет только
    // в черновик, и без обновления слоя set_sequence_take(_for_rel)
    // клампился бы по старому файлу. Черновик → мир, затем выбор тейка.
    if in_scene {
        match asset.to_geseq_string() {
            Ok(text) => {
                if let Err(e) = world.store_sequence_asset(rel, &text) {
                    log::warn!("последовательность «{rel}»: {e}");
                }
            }
            Err(e) => log::warn!("последовательность «{rel}»: сериализация: {e}"),
        }
    }
    if !active {
        if let Some(before) = before_take {
            let actual = world.set_sequence_take_for_rel(rel, chosen);
            session.sequence_editor.take = actual;
            if actual != before {
                session.mark_dirty();
            }
        }
    } else {
        world.set_sequence_take(chosen);
        session.mark_dirty();
    }
    // Превью с другим тейком: снимок старого тейка возвращает авторский
    // мир, затем превью продолжается уже на новом тейке (трансформы/
    // свойства/свет/fov старого тейка не остаются).
    if session.sequence_editor.preview {
        stop_preview(world, session);
        start_preview(world, session, asset, chosen);
        let t = session.sequence_editor.playhead;
        world.sequence_apply_asset_composed(Some(rel), asset, chosen, t);
        session.sequence_editor.prev_scrub = t;
        session.sequence_editor.last_scrub_events.clear();
    }
}

/// Активный тейк сцены переносится в панель только когда открыт именно
/// активный файл: иначе переключение сцены на другой `.geseq` переписало
/// бы тейк открытого черновика.
fn sync_take_if_open_active(world: &World, session: &mut EditorSession) {
    let open = session
        .sequence_draft_rel
        .as_deref()
        .map(crate::world::graph_rel_key);
    let active = world.sequence_rel().map(|s| s.to_string());
    if open.is_some() && open == active && session.sequence_editor.take != world.sequence_take {
        session.sequence_editor.take = world.sequence_take;
        session.sequence_editor.selected_track = None;
        session.sequence_editor.selected_key = None;
        session.sequence_editor.view = None;
        session.sequence_editor.drag = None;
        session.sequence_editor.fresh_gesture();
    }
}

fn scene_sequences_row(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label("Сцена:")
            .on_hover_text("Все файлы сцены играют слоями: порядок списка = приоритет");
        if world.sequence_refs.is_empty() {
            ui.weak("последовательностей нет");
        }
        let mut set_active: Option<usize> = None;
        let mut remove: Option<String> = None;
        for (i, r) in world.sequence_refs.iter().enumerate() {
            let active = i == world.sequence_active;
            let open = crate::world::graph_rel_key(&r.path) == crate::world::graph_rel_key(rel);
            let take = world.sequence_takes.get(i).copied().unwrap_or(0);
            let mut text = r.path.clone();
            if active {
                text.push_str(" · активна");
            }
            if open {
                text.push_str(" · открыта");
            }
            if take > 0 {
                text.push_str(&format!(" · тейк {}", take + 1));
            }
            if ui.selectable_label(active, text).clicked() && !active {
                set_active = Some(i);
            }
            if ui.small_button("Снять").clicked() {
                remove = Some(r.path.clone());
            }
        }
        if let Some(i) = set_active {
            match world.set_active_sequence(i) {
                Ok(()) => {
                    sync_take_if_open_active(world, session);
                    session.sequence_editor.selected_track = None;
                    session.sequence_editor.selected_key = None;
                    session.mark_dirty();
                }
                Err(e) => log::warn!("последовательность #{i}: {e}"),
            }
        }
        if let Some(path) = remove {
            world.remove_sequence(&path);
            sync_take_if_open_active(world, session);
            session.sequence_editor.selected_track = None;
            session.sequence_editor.selected_key = None;
            session.mark_dirty();
        }
    });
}

/// Камера редактора для ката/«Камера (активная)»: в Play — камера Play
/// (кадр ведёт она), вне Play — `view_camera` (вид редактора), иначе камера
/// Play. Иначе ключ уходил на невидимую камеру, а не на ту, что на экране.
fn editor_camera_id(world: &World) -> Option<u64> {
    if world.playing {
        world.play_source_camera_id()
    } else {
        world.view_camera.or_else(|| world.play_source_camera_id())
    }
}

/// Управление undo-жестом инспектора ключа: (трек, ключ, поле) — правки
/// разных ключей/полей не склеиваются в одну команду.
fn key_control(track: usize, key: usize, field: u64) -> u64 {
    ((track as u64) << 32) | ((key as u64) << 16) | field
}

fn inspector_gesture(state: &mut SequenceEditorState, track: usize, key: usize, field: u64) -> u64 {
    let (origin_track, origin_key) = *state.inspector_origin.get_or_insert((track, key));
    state.gesture_for(key_control(origin_track, origin_key, field))
}

/// Добавление трека в выбранный тейк с undo: добавление — отдельная
/// команда (свежий жест), откат убирает ровно трек, не трогая ключи.
fn push_track(
    session: &mut EditorSession,
    asset: &mut SequenceAsset,
    rel: &str,
    take: usize,
    track: SeqTrack,
) {
    let before = asset.to_geseq_string().unwrap_or_default();
    asset.take_tracks_mut(take).push(track);
    let after = asset.to_geseq_string().unwrap_or_default();
    let g = session.sequence_editor.fresh_gesture();
    session.push_sequence(rel.to_string(), g, before, after);
}

/// Удаление трека с undo; выделение клампится к оставшимся индексам.
fn remove_track_with_undo(
    session: &mut EditorSession,
    asset: &mut SequenceAsset,
    rel: &str,
    take: usize,
    ti: usize,
) {
    if ti >= asset.take_tracks(take).len() {
        return;
    }
    let before = asset.to_geseq_string().unwrap_or_default();
    asset.take_tracks_mut(take).remove(ti);
    let after = asset.to_geseq_string().unwrap_or_default();
    let g = session.sequence_editor.fresh_gesture();
    session.push_sequence(rel.to_string(), g, before, after);
    session.sequence_editor.selected_track = match session.sequence_editor.selected_track {
        Some(sel) if sel == ti => None,
        Some(sel) if sel > ti => Some(sel - 1),
        other => other,
    };
    let key_ok = session
        .sequence_editor
        .selected_track
        .and_then(|sel| asset.take_tracks(take).get(sel))
        .map(key_count)
        .unwrap_or(0);
    if session
        .sequence_editor
        .selected_key
        .is_some_and(|k| k >= key_ok)
    {
        session.sequence_editor.selected_key = key_ok.checked_sub(1);
    }
}

fn add_track_menu(
    ui: &mut egui::Ui,
    world: &World,
    session: &mut EditorSession,
    asset: &mut SequenceAsset,
    take: usize,
    rel: &str,
) {
    let active_cam = editor_camera_id(world).or_else(|| world.cameras.first().map(|c| c.id));
    if let Some(id) = active_cam {
        // Дубли не создаём: рантайм агрегирует их, но лишние треки
        // путают инспектор и merge live-record.
        let has_camera = asset
            .take_tracks(take)
            .iter()
            .any(|t| matches!(t, SeqTrack::Camera { entity, .. } if *entity == id));
        let has_shake = asset
            .take_tracks(take)
            .iter()
            .any(|t| matches!(t, SeqTrack::CameraShake { entity, .. } if *entity == id));
        if ui
            .add_enabled(!has_camera, egui::Button::new("Камера (активная)"))
            .on_hover_text(if has_camera {
                "Трек камеры этой сущности уже есть"
            } else {
                "Поза активной камеры: позиция, yaw/pitch/roll, FOV"
            })
            .clicked()
        {
            push_track(
                session,
                asset,
                rel,
                take,
                SeqTrack::Camera {
                    entity: id,
                    spline: false,
                    keys: Vec::new(),
                },
            );
            ui.close();
        }
        // Тряска — офсет поверх camera-трека: без него рантайм её не
        // применит (тихий no-op), поэтому пункт disabled.
        let shake_hover = if !has_camera {
            "Сначала добавьте камеру (трек позы): тряска — офсет поверх camera-трека"
        } else if has_shake {
            "Трек тряски этой камеры уже есть"
        } else {
            "Детерминированная тряска позы активной камеры"
        };
        if ui
            .add_enabled(has_camera && !has_shake, egui::Button::new("Тряска камеры"))
            .on_hover_text(shake_hover)
            .clicked()
        {
            push_track(
                session,
                asset,
                rel,
                take,
                SeqTrack::CameraShake {
                    entity: id,
                    keys: Vec::new(),
                },
            );
            ui.close();
        }
    }
    if let Some(idx) = session.selected {
        if let Some(o) = world.instances.get(idx) {
            for (path, label) in [
                ("entity.enabled", "Включение объекта"),
                ("interactable.enabled", "Включение взаимодействия"),
            ] {
                if path == "interactable.enabled" && o.interactable.is_none() {
                    continue;
                }
                let exists = asset.take_tracks(take).iter().any(|track| {
                    matches!(track, SeqTrack::Property { entity, path: p, .. } if *entity == o.id && p == path)
                });
                if ui.add_enabled(!exists, egui::Button::new(label)).clicked() {
                    push_track(
                        session,
                        asset,
                        rel,
                        take,
                        SeqTrack::Property {
                            entity: o.id,
                            path: path.into(),
                            keys: Vec::new(),
                        },
                    );
                    ui.close();
                }
            }
            let has_transform = asset
                .take_tracks(take)
                .iter()
                .any(|t| matches!(t, SeqTrack::Transform { entity, .. } if *entity == o.id));
            if ui
                .add_enabled(
                    !has_transform,
                    egui::Button::new(format!("Объект: {}", o.name)),
                )
                .on_hover_text(if has_transform {
                    "Transform-трек этого объекта уже есть"
                } else {
                    "Мировой трансформ объекта"
                })
                .clicked()
            {
                push_track(
                    session,
                    asset,
                    rel,
                    take,
                    SeqTrack::Transform {
                        entity: o.id,
                        keys: Vec::new(),
                    },
                );
                ui.close();
            }
            let has_anim = asset
                .take_tracks(take)
                .iter()
                .any(|t| matches!(t, SeqTrack::Anim { entity, .. } if *entity == o.id));
            if world.animators.iter().any(|a| a.instance == idx)
                && ui
                    .add_enabled(!has_anim, egui::Button::new("Анимация объекта"))
                    .on_hover_text(if has_anim {
                        "Трек анимации этого объекта уже есть"
                    } else {
                        "Триггеры клипов скелетной анимации"
                    })
                    .clicked()
            {
                push_track(
                    session,
                    asset,
                    rel,
                    take,
                    SeqTrack::Anim {
                        entity: o.id,
                        keys: Vec::new(),
                    },
                );
                ui.close();
            }
        }
    }
    if let Some(idx) = session.selected_group {
        if let Some(g) = world.groups.get(idx) {
            let has_transform = asset
                .take_tracks(take)
                .iter()
                .any(|t| matches!(t, SeqTrack::Transform { entity, .. } if *entity == g.id));
            if ui
                .add_enabled(
                    !has_transform,
                    egui::Button::new(format!("Пустышка: {}", g.name)),
                )
                .on_hover_text(if has_transform {
                    "Transform-трек этой пустышки уже есть"
                } else {
                    "Мировой трансформ пустышки"
                })
                .clicked()
            {
                push_track(
                    session,
                    asset,
                    rel,
                    take,
                    SeqTrack::Transform {
                        entity: g.id,
                        keys: Vec::new(),
                    },
                );
                ui.close();
            }
        }
    }
    if let Some(idx) = session.selected_light {
        if let Some(l) = world.lights.get(idx) {
            let has_light = asset.take_tracks(take).iter().any(|t| {
                matches!(
                    t,
                    SeqTrack::Property { entity, path, .. }
                        if *entity == l.id && path == "light.intensity"
                )
            });
            if ui
                .add_enabled(!has_light, egui::Button::new(format!("Свет: {}", l.name)))
                .on_hover_text(if has_light {
                    "Property-трек этого света уже есть"
                } else {
                    "Свойства света: интенсивность, цвет, радиус, тени"
                })
                .clicked()
            {
                push_track(
                    session,
                    asset,
                    rel,
                    take,
                    SeqTrack::Property {
                        entity: l.id,
                        path: "light.intensity".into(),
                        keys: Vec::new(),
                    },
                );
                ui.close();
            }
        }
    }
    ui.menu_button("Сцена", |ui| {
        for path in [
            "post.exposure",
            "fog.density",
            "time_of_day.hours",
            "sun.azimuth",
            "sun.elevation",
            "sun.intensity",
        ] {
            let exists = asset.take_tracks(take).iter().any(|t| {
                matches!(
                    t,
                    SeqTrack::Property { entity: 0, path: p, .. } if p == path
                )
            });
            if ui
                .add_enabled(!exists, egui::Button::new(path))
                .on_hover_text(if exists {
                    "Property-трек этого пути уже есть"
                } else {
                    "Ключи свойства сцены"
                })
                .clicked()
            {
                push_track(
                    session,
                    asset,
                    rel,
                    take,
                    SeqTrack::Property {
                        entity: 0,
                        path: path.into(),
                        keys: Vec::new(),
                    },
                );
                ui.close();
            }
        }
    });
    let has_cut = asset
        .take_tracks(take)
        .iter()
        .any(|t| matches!(t, SeqTrack::CameraCut { .. }));
    if ui
        .add_enabled(!has_cut, egui::Button::new("Смена камеры (кат)"))
        .on_hover_text(if has_cut {
            "Трек катов уже есть: добавляйте ключи в него"
        } else {
            "Step-ключи активной камеры"
        })
        .clicked()
    {
        push_track(
            session,
            asset,
            rel,
            take,
            SeqTrack::CameraCut { keys: Vec::new() },
        );
        ui.close();
    }
    if ui.button("События").clicked() {
        push_track(
            session,
            asset,
            rel,
            take,
            SeqTrack::Event { events: Vec::new() },
        );
        ui.close();
    }
}

/// «● Запись»: старт live-record из Play — камера Play + выбранные
/// объект/пустышка/свет из сессии. Запись привязывается к rel черновика,
/// адресу сцены и тейку: готовый take не сливается в чужой `.geseq`.
/// Пишем только в активный файл сцены — иначе ключи лягут мимо Play.
fn start_record(world: &mut World, session: &mut EditorSession, rel: &str, take: usize) {
    let active = world
        .sequence_ref
        .as_ref()
        .is_some_and(|r| crate::world::graph_rel_key(&r.path) == crate::world::graph_rel_key(rel));
    if !active {
        session.sequence_editor.record_note =
            Some("Запись: файл не активен у сцены — назначьте его сцене".into());
        return;
    }
    let camera = world.play_source_camera_id();
    let mut entities = Vec::new();
    if let Some(i) = session.selected {
        if let Some(o) = world.instances.get(i) {
            entities.push(o.id);
        }
    }
    if let Some(i) = session.selected_group {
        if let Some(g) = world.groups.get(i) {
            entities.push(g.id);
        }
    }
    if let Some(i) = session.selected_light {
        if let Some(l) = world.lights.get(i) {
            entities.push(l.id);
        }
    }
    if camera.is_none() && entities.is_empty() {
        session.sequence_editor.record_note =
            Some("Запись: нужна камера Play или выбранный объект/пустышка/свет".into());
        return;
    }
    let scene_name = world.scene_name.clone();
    let scene_path = world.scene_path.clone();
    world.start_sequence_record(rel, &scene_name, &scene_path, take as u32, camera, entities);
    session.sequence_editor.record_note = if world.sequence_recording().is_some() {
        None
    } else {
        Some("Запись доступна только в Play".into())
    };
}

/// Результат live-record → черновик: одна undo-команда `Command::Sequence`
/// на всю запись (merge по жесту не нужен).
fn merge_record(
    world: &World,
    session: &mut EditorSession,
    asset: &mut SequenceAsset,
    rel: &str,
    take: usize,
    tracks: Vec<SeqTrack>,
) {
    // Запись могла быть сделана до смены сцены: id прежнего мира в новом
    // не существует. Такие Camera/Transform-треки отбрасываем, иначе ключи
    // легли бы на несуществующие сущности (мешанина id).
    let wanted = tracks.len();
    let mut skipped = 0usize;
    let tracks: Vec<SeqTrack> = tracks
        .into_iter()
        .filter(|track| {
            let ok = match track {
                SeqTrack::Camera { entity, .. } => world.cameras.iter().any(|c| c.id == *entity),
                SeqTrack::Transform { entity, .. } => world.world_transform_of(*entity).is_some(),
                _ => true,
            };
            if !ok {
                skipped += 1;
            }
            ok
        })
        .collect();
    if tracks.is_empty() {
        if skipped > 0 {
            log::warn!(
                "последовательность «{rel}»: запись пропущена целиком — {skipped} из {wanted} \
                 треков ссылаются на id несуществующих сущностей (смена сцены)"
            );
            session.sequence_editor.record_note = Some(format!(
                "Запись: {skipped} из {wanted} треков с чужими id пропущено (смена сцены)"
            ));
        }
        return;
    }
    if skipped > 0 {
        log::warn!(
            "последовательность «{rel}»: в записи пропущено {skipped} из {wanted} треков — \
             id несуществующих сущностей (смена сцены)"
        );
    }
    let before = asset.to_geseq_string().unwrap_or_default();
    crate::sequence::merge_recorded_tracks(asset, take, tracks);
    session.sequence_editor.dirty_text = None;
    let after = asset.to_geseq_string().unwrap_or_default();
    let g = session.sequence_editor.fresh_gesture();
    session.push_sequence(rel.to_string(), g, before, after);
    session.sequence_editor.record_note = if skipped > 0 {
        Some(format!(
            "запись добавлена в черновик; {skipped} из {wanted} треков с чужими id пропущено"
        ))
    } else {
        Some("запись добавлена в черновик".into())
    };
}

/// «⏺»: ключ текущего состояния мира в playhead для выбранного трека.
fn record_key(
    world: &World,
    session: &mut EditorSession,
    asset: &mut SequenceAsset,
    rel: &str,
    take: usize,
) {
    let Some(track_idx) = session.sequence_editor.selected_track else {
        return;
    };
    let t = session.sequence_editor.playhead;
    let before = asset.to_geseq_string().unwrap_or_default();
    let Some(track) = asset.take_tracks_mut(take).get_mut(track_idx) else {
        return;
    };
    let mut added = false;
    match track {
        SeqTrack::Camera { entity, keys, .. } => {
            if let Some(c) = world.cameras.iter().find(|c| c.id == *entity) {
                let (pos, yaw, pitch, roll) = camera_pose_decompose(c.transform);
                keys.push(CameraKey {
                    t,
                    pos: pos.to_array(),
                    yaw,
                    pitch,
                    roll,
                    fov: Some(c.fov),
                    look_at: 0,
                    ease: SeqEase::Linear,
                });
                added = true;
            }
        }
        SeqTrack::Transform { entity, keys } => {
            if let Some(m) = world.world_transform_of(*entity) {
                let (pos, rot, scale) = crate::scene::decompose_trs(m);
                keys.push(TransformKey {
                    t,
                    pos: pos.to_array(),
                    rot: rot.to_array(),
                    scale: scale.to_array(),
                    ease: SeqEase::Linear,
                });
                added = true;
            }
        }
        SeqTrack::Property { entity, path, keys } => {
            if let Some(value) = world.sequence_property_value(*entity, path) {
                keys.push(PropertyKey {
                    t,
                    value,
                    ease: SeqEase::Linear,
                });
                added = true;
            }
        }
        SeqTrack::CameraCut { keys } => {
            if let Some(id) = editor_camera_id(world) {
                keys.push(CutKey { t, camera: id });
                added = true;
            }
        }
        SeqTrack::Event { events } => {
            events.push(SeqEvent {
                t,
                name: "event".into(),
                sound: None,
                at: 0,
            });
            added = true;
        }
        SeqTrack::CameraShake { keys, .. } => {
            // Огибающая в playhead; пустой трек — дефолты панели.
            let (amplitude, frequency, rotation, roll) =
                sample_shake_envelope(keys, t).unwrap_or((0.05, 12.0, 0.0, 0.0));
            keys.push(ShakeKey {
                t,
                amplitude,
                frequency,
                rotation,
                roll,
                ease: SeqEase::Linear,
            });
            added = true;
        }
        SeqTrack::Anim { .. } => {}
    }
    if !added {
        return;
    }
    // Ключ добавлен в конец — его индекс до сортировки; после сортировки
    // выделение переходит на него по времени (⏺ в середине трека).
    let hint = key_count(&asset.take_tracks(take)[track_idx]).saturating_sub(1);
    asset.sort_keys();
    if let Some(new_ki) = key_index_at_time(&asset.take_tracks(take)[track_idx], t, Some(hint)) {
        session.sequence_editor.selected_key = Some(new_ki);
    } else {
        let last = key_count(&asset.take_tracks(take)[track_idx]).saturating_sub(1);
        session.sequence_editor.selected_key = Some(hint.min(last));
    }
    let after = asset.to_geseq_string().unwrap_or_default();
    let g = session.sequence_editor.fresh_gesture();
    session.push_sequence(rel.to_string(), g, before, after);
}

/// Канвас: заголовки треков + линейка + ключи. Вертикальный скролл колесом,
/// pan Shift+колесом/СКМ, zoom Ctrl+колесо; клик по пустому — скраб,
/// drag ключа — время.
fn timeline_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    asset: &mut SequenceAsset,
    rel: &str,
    take: usize,
) {
    const HEADER_W: f32 = 190.0;
    const ROW_H: f32 = 20.0;
    const RULER_H: f32 = 20.0;
    let rows = asset.take_tracks(take).len();
    let height = RULER_H + rows as f32 * ROW_H + 6.0;
    let (response, painter) = ui.allocate_painter(
        egui::vec2(ui.available_width().max(200.0), height),
        egui::Sense::click_and_drag(),
    );
    let rect = response.rect;
    let canvas_x = rect.left() + HEADER_W;
    let canvas_w = (rect.right() - canvas_x).max(1.0);
    let duration = asset.take_duration(take).max(0.1);
    session.sequence_editor.playhead = session.sequence_editor.playhead.clamp(0.0, duration);
    let view = session
        .sequence_editor
        .view
        .map(|v| clamp_view(v, duration))
        .unwrap_or([0.0, duration]);
    if session.sequence_editor.view.is_some() {
        store_view(&mut session.sequence_editor, view, duration);
    }
    let t_of = |x: f32| view[0] + ((x - canvas_x) / canvas_w) * (view[1] - view[0]);
    let x_of = |t: f32| canvas_x + ((t - view[0]) / (view[1] - view[0])) * canvas_w;
    let row_of = |y: f32| ((y - rect.top() - RULER_H) / ROW_H).floor();

    // Фон и разделители.
    painter.rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
    painter.line_segment(
        [
            egui::pos2(canvas_x, rect.top()),
            egui::pos2(canvas_x, rect.bottom()),
        ],
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
    // Линейка: шаг 1 с (или 5 с на длинных).
    let step = if view[1] - view[0] > 30.0 { 5.0 } else { 1.0 };
    let mut t = (view[0] / step).floor() * step;
    while t <= view[1] {
        let x = x_of(t);
        painter.line_segment(
            [
                egui::pos2(x, rect.top() + 4.0),
                egui::pos2(x, rect.bottom()),
            ],
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        painter.text(
            egui::pos2(x + 3.0, rect.top() + 2.0),
            egui::Align2::LEFT_TOP,
            format!("{t:.0}s"),
            egui::FontId::proportional(10.0),
            ui.visuals().weak_text_color(),
        );
        t += step;
    }
    // Дорожки: подпись + ключи.
    for (i, track) in asset.take_tracks(take).iter().enumerate() {
        let y = rect.top() + RULER_H + i as f32 * ROW_H;
        let selected = session.sequence_editor.selected_track == Some(i);
        if selected {
            painter.rect_filled(
                egui::Rect::from_min_size(
                    egui::pos2(rect.left(), y),
                    egui::vec2(rect.width(), ROW_H),
                ),
                0.0,
                ui.visuals().selection.bg_fill.gamma_multiply(0.35),
            );
        }
        painter.text(
            egui::pos2(rect.left() + 6.0, y + ROW_H * 0.5),
            egui::Align2::LEFT_CENTER,
            track_label(world, track),
            egui::FontId::proportional(11.0),
            if selected {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().text_color()
            },
        );
        // «×» удаления трека в заголовке: клик — удаление с undo.
        let hovered_row = response.hover_pos().is_some_and(|p| {
            let row = row_of(p.y);
            p.x < canvas_x && row >= 0.0 && row as usize == i
        });
        painter.text(
            egui::pos2(canvas_x - 12.0, y + ROW_H * 0.5),
            egui::Align2::CENTER_CENTER,
            "×",
            egui::FontId::proportional(12.0),
            if hovered_row {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().weak_text_color()
            },
        );
        let times: Vec<f32> = match track {
            SeqTrack::Camera { keys, .. } => keys.iter().map(|k| k.t).collect(),
            SeqTrack::CameraShake { keys, .. } => keys.iter().map(|k| k.t).collect(),
            SeqTrack::Transform { keys, .. } => keys.iter().map(|k| k.t).collect(),
            SeqTrack::CameraCut { keys } => keys.iter().map(|k| k.t).collect(),
            SeqTrack::Property { keys, .. } => keys.iter().map(|k| k.t).collect(),
            SeqTrack::Anim { keys, .. } => keys.iter().map(|k| k.t).collect(),
            SeqTrack::Event { events } => events.iter().map(|k| k.t).collect(),
        };
        for (ki, t) in times.iter().enumerate() {
            let x = x_of(*t);
            if x < canvas_x - 6.0 || x > rect.right() + 6.0 {
                continue;
            }
            let cy = y + ROW_H * 0.5;
            let is_sel = selected && session.sequence_editor.selected_key == Some(ki);
            let color = if is_sel {
                egui::Color32::WHITE
            } else {
                ui.visuals().selection.bg_fill
            };
            let r = 4.0;
            painter.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(x, cy - r),
                    egui::pos2(x + r, cy),
                    egui::pos2(x, cy + r),
                    egui::pos2(x - r, cy),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
    }
    // Playhead.
    let px = x_of(session.sequence_editor.playhead);
    painter.line_segment(
        [egui::pos2(px, rect.top()), egui::pos2(px, rect.bottom())],
        egui::Stroke::new(1.5, egui::Color32::from_rgb(255, 120, 60)),
    );
    painter.text(
        egui::pos2(px + 3.0, rect.top() + 2.0),
        egui::Align2::LEFT_TOP,
        format!("{:.2}", session.sequence_editor.playhead),
        egui::FontId::proportional(10.0),
        egui::Color32::from_rgb(255, 160, 100),
    );

    // Zoom/pan. egui превращает Ctrl+колесо в zoom_delta и обнуляет
    // smooth_scroll_delta. Вертикальное колесо остаётся ScrollArea: оно
    // вычитает дельту после построения содержимого, поэтому здесь её не читаем.
    if response.hovered() {
        let (scroll, zoom) = ui.ctx().input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
        if zoom.is_finite() && zoom > 0.0 && (zoom - 1.0).abs() > 1e-4 {
            let mouse_x = ui
                .ctx()
                .input(|i| i.pointer.hover_pos().map(|p| p.x))
                .unwrap_or(canvas_x + canvas_w * 0.5);
            let anchor = t_of(mouse_x).clamp(view[0], view[1]);
            let span = ((view[1] - view[0]) / zoom).clamp(0.05, duration);
            let frac = (anchor - view[0]) / (view[1] - view[0]);
            let start = anchor - span * frac;
            store_view(
                &mut session.sequence_editor,
                [start, start + span],
                duration,
            );
        } else if scroll.x.abs() > 0.1 {
            let shift = (view[1] - view[0]) * (scroll.x / 400.0);
            let start = view[0] - shift;
            store_view(
                &mut session.sequence_editor,
                [start, start + (view[1] - view[0])],
                duration,
            );
        }
    }
    if response.dragged_by(egui::PointerButton::Middle) {
        let dx = ui.ctx().input(|i| i.pointer.delta().x);
        let start = view[0] - dx / canvas_w * (view[1] - view[0]);
        store_view(
            &mut session.sequence_editor,
            [start, start + (view[1] - view[0])],
            duration,
        );
    }

    // Hit-test ключа.
    let pointer = response.interact_pointer_pos();
    let hit_key = pointer.and_then(|p| {
        if p.x < canvas_x {
            return None;
        }
        let row = row_of(p.y);
        if row < 0.0 {
            return None;
        }
        let i = row as usize;
        let track = asset.take_tracks(take).get(i)?;
        let times: Vec<f32> = match track {
            SeqTrack::Camera { keys, .. } => keys.iter().map(|k| k.t).collect(),
            SeqTrack::CameraShake { keys, .. } => keys.iter().map(|k| k.t).collect(),
            SeqTrack::Transform { keys, .. } => keys.iter().map(|k| k.t).collect(),
            SeqTrack::CameraCut { keys } => keys.iter().map(|k| k.t).collect(),
            SeqTrack::Property { keys, .. } => keys.iter().map(|k| k.t).collect(),
            SeqTrack::Anim { keys, .. } => keys.iter().map(|k| k.t).collect(),
            SeqTrack::Event { events } => events.iter().map(|k| k.t).collect(),
        };
        let y = rect.top() + RULER_H + i as f32 * ROW_H + ROW_H * 0.5;
        times
            .iter()
            .enumerate()
            .find(|(_, t)| (x_of(**t) - p.x).abs() <= 6.0 && (y - p.y).abs() <= 8.0)
            .map(|(ki, _)| (i, ki))
    });

    // Клик по «×» в заголовке трека — удаление трека (с undo).
    if response.clicked() {
        if let Some(p) = pointer {
            let row = row_of(p.y);
            if p.x < canvas_x
                && row >= 0.0
                && (row as usize) < rows
                && (p.x - (canvas_x - 12.0)).abs() <= 10.0
            {
                remove_track_with_undo(session, asset, rel, take, row as usize);
            }
        }
    }

    if response.clicked() || response.drag_started_by(egui::PointerButton::Primary) {
        if let Some((ti, ki)) = hit_key {
            session.sequence_editor.inspector_origin = None;
            session.sequence_editor.selected_track = Some(ti);
            session.sequence_editor.selected_key = Some(ki);
        } else if let Some(p) = pointer {
            if p.x >= canvas_x {
                let row = row_of(p.y);
                if row >= 0.0 && (row as usize) < rows {
                    session.sequence_editor.inspector_origin = None;
                    session.sequence_editor.selected_track = Some(row as usize);
                    session.sequence_editor.selected_key = None;
                }
            }
        }
    }

    // ПКМ по ключу — удаление.
    if response.secondary_clicked() {
        if let Some((ti, ki)) = hit_key {
            let before = asset.to_geseq_string().unwrap_or_default();
            remove_key(&mut asset.take_tracks_mut(take)[ti], ki);
            let after = asset.to_geseq_string().unwrap_or_default();
            let g = session.sequence_editor.fresh_gesture();
            session.push_sequence(rel.to_string(), g, before, after);
            session.sequence_editor.selected_key = None;
        }
    }

    if response.drag_started_by(egui::PointerButton::Primary) {
        if let Some((ti, ki)) = hit_key {
            session.sequence_editor.inspector_origin = None;
            session.sequence_editor.selected_track = Some(ti);
            session.sequence_editor.selected_key = Some(ki);
            session.sequence_editor.drag = Some(KeyDrag {
                track: ti,
                key: ki,
                before: asset.to_geseq_string().unwrap_or_default(),
                gesture: session.sequence_editor.fresh_gesture(),
            });
        } else if let Some(p) = pointer {
            if p.x >= canvas_x {
                // Скраб: первый вход включает превью.
                start_preview(world, session, asset, take);
                let t = t_of(p.x).clamp(0.0, duration);
                session.sequence_editor.playhead = t;
                world.sequence_apply_asset_composed(Some(rel), asset, take, t);
                // Состояние уже в t: события до первого движения не копим.
                // На t=0 оставляем стартовый −ε, иначе событие ровно на
                // нуле не попадёт в (prev, to].
                session.sequence_editor.prev_scrub = scrub_prev_after_enter(t);
            }
        }
    }

    // Клик по линейке — прыжок без событий (снять превью — ■).
    if response.clicked() && hit_key.is_none() {
        if let Some(p) = pointer {
            if p.x >= canvas_x && row_of(p.y) < 0.0 {
                start_preview(world, session, asset, take);
                let t = t_of(p.x).clamp(0.0, duration);
                session.sequence_editor.playhead = t;
                world.sequence_apply_asset_composed(Some(rel), asset, take, t);
                session.sequence_editor.prev_scrub = t;
            }
        }
    }

    if response.dragged_by(egui::PointerButton::Primary) {
        if let Some(p) = pointer {
            if let Some(drag) = session.sequence_editor.drag.as_ref() {
                let ti = drag.track;
                let ki = drag.key;
                let mut t = t_of(p.x).clamp(0.0, duration);
                if ui.ctx().input(|i| i.modifiers.command) {
                    let snap = session.sequence_editor.snap.max(0.001);
                    t = (t / snap).round() * snap;
                }
                if let Some(track) = asset.take_tracks_mut(take).get_mut(ti) {
                    set_key_time(track, ki, t);
                } else {
                    // Undo/redo мог заменить черновик между кадрами жеста.
                    session.sequence_editor.drag = None;
                }
            } else if p.x >= canvas_x {
                let t = t_of(p.x).clamp(0.0, duration);
                if session.sequence_editor.preview && t != session.sequence_editor.prev_scrub {
                    // Полный скраб: поза + seek аниматоров + события
                    // (prev, t] только вперёд.
                    let from = session.sequence_editor.prev_scrub;
                    let fired =
                        world.sequence_scrub_asset_composed(Some(rel), asset, take, from, t);
                    session.sequence_editor.prev_scrub = t;
                    session.sequence_editor.playhead = t;
                    session.sequence_editor.last_scrub_events = scrub_event_labels(&fired);
                    // Шина живёт кадр — забираем, чтобы не копилась.
                    let _ = world.drain_game_events();
                } else {
                    session.sequence_editor.playhead = t;
                }
            }
        }
    }

    if response.drag_stopped_by(egui::PointerButton::Primary) {
        if let Some(drag) = session.sequence_editor.drag.take() {
            // Сортировка по t переставляет ключи: хотим, чтобы выделение
            // осталось на перетащенном ключе, а не на соседе.
            stay_on_key_after_sort(session, asset, take, drag.track, drag.key);
            let after = asset.to_geseq_string().unwrap_or_default();
            session.push_sequence(rel.to_string(), drag.gesture, drag.before, after);
        }
    }

    // Двойной клик по пустому месту — новый ключ (значение текущего мира).
    if response.double_clicked() {
        if let Some(p) = pointer {
            if p.x >= canvas_x && hit_key.is_none() {
                let row = row_of(p.y);
                if row >= 0.0 && (row as usize) < rows {
                    let ti = row as usize;
                    let t = t_of(p.x).clamp(0.0, duration);
                    let before = asset.to_geseq_string().unwrap_or_default();
                    if let Some(new_key) =
                        insert_default_key(world, &mut asset.take_tracks_mut(take)[ti], t)
                    {
                        let after = asset.to_geseq_string().unwrap_or_default();
                        let g = session.sequence_editor.fresh_gesture();
                        session.push_sequence(rel.to_string(), g, before, after);
                        session.sequence_editor.selected_track = Some(ti);
                        // Выбор — фактический индекс вставленного ключа:
                        // при вставке в середину это не 0.
                        session.sequence_editor.selected_key = Some(new_key);
                    }
                }
            }
        }
    }
}

/// Подписи сработавших на скрабе событий: имя и one-shot звук.
fn scrub_event_labels(events: &[SeqEvent]) -> Vec<String> {
    events
        .iter()
        .map(|ev| {
            let mut parts: Vec<String> = Vec::new();
            if !ev.name.is_empty() {
                parts.push(ev.name.clone());
            }
            if let Some(sound) = &ev.sound {
                if !sound.buffer.is_empty() {
                    parts.push(format!("звук: {}", sound.buffer));
                }
            }
            if parts.is_empty() {
                parts.push("событие".into());
            }
            format!("{:.2}с {}", ev.t, parts.join(", "))
        })
        .collect()
}

fn track_label(world: &World, track: &SeqTrack) -> String {
    match track {
        SeqTrack::Camera { entity, .. } => format!("Камера · {}", entity_name(world, *entity)),
        SeqTrack::CameraShake { entity, .. } => {
            format!("Тряска · {}", entity_name(world, *entity))
        }
        SeqTrack::Transform { entity, .. } => format!("Объект · {}", entity_name(world, *entity)),
        SeqTrack::CameraCut { .. } => "Смена камеры".into(),
        SeqTrack::Property { entity, path, .. } => {
            if *entity == 0 {
                format!("Сцена · {path}")
            } else {
                let kind = if path.starts_with("light.") {
                    "Свет"
                } else {
                    "Объект"
                };
                format!("{kind} · {} · {path}", entity_name(world, *entity))
            }
        }
        SeqTrack::Anim { entity, .. } => format!("Анимация · {}", entity_name(world, *entity)),
        SeqTrack::Event { .. } => "События".into(),
    }
}

fn entity_name(world: &World, id: u64) -> String {
    if let Some(o) = world.instances.iter().find(|o| o.id == id) {
        return o.name.clone();
    }
    if let Some(g) = world.groups.iter().find(|g| g.id == id) {
        return g.name.clone();
    }
    if let Some(c) = world.cameras.iter().find(|c| c.id == id) {
        return c.name.clone();
    }
    if let Some(l) = world.lights.iter().find(|l| l.id == id) {
        return l.name.clone();
    }
    format!("#{id}")
}

fn key_count(track: &SeqTrack) -> usize {
    match track {
        SeqTrack::Camera { keys, .. } => keys.len(),
        SeqTrack::CameraShake { keys, .. } => keys.len(),
        SeqTrack::Transform { keys, .. } => keys.len(),
        SeqTrack::CameraCut { keys } => keys.len(),
        SeqTrack::Property { keys, .. } => keys.len(),
        SeqTrack::Anim { keys, .. } => keys.len(),
        SeqTrack::Event { events } => events.len(),
    }
}

fn key_time(track: &SeqTrack, key: usize) -> Option<f32> {
    match track {
        SeqTrack::Camera { keys, .. } => keys.get(key).map(|k| k.t),
        SeqTrack::CameraShake { keys, .. } => keys.get(key).map(|k| k.t),
        SeqTrack::Transform { keys, .. } => keys.get(key).map(|k| k.t),
        SeqTrack::CameraCut { keys } => keys.get(key).map(|k| k.t),
        SeqTrack::Property { keys, .. } => keys.get(key).map(|k| k.t),
        SeqTrack::Anim { keys, .. } => keys.get(key).map(|k| k.t),
        SeqTrack::Event { events } => events.get(key).map(|k| k.t),
    }
}

fn set_key_time(track: &mut SeqTrack, key: usize, t: f32) {
    match track {
        SeqTrack::Camera { keys, .. } => {
            if let Some(k) = keys.get_mut(key) {
                k.t = t;
            }
        }
        SeqTrack::CameraShake { keys, .. } => {
            if let Some(k) = keys.get_mut(key) {
                k.t = t;
            }
        }
        SeqTrack::Transform { keys, .. } => {
            if let Some(k) = keys.get_mut(key) {
                k.t = t;
            }
        }
        SeqTrack::CameraCut { keys } => {
            if let Some(k) = keys.get_mut(key) {
                k.t = t;
            }
        }
        SeqTrack::Property { keys, .. } => {
            if let Some(k) = keys.get_mut(key) {
                k.t = t;
            }
        }
        SeqTrack::Anim { keys, .. } => {
            if let Some(k) = keys.get_mut(key) {
                k.t = t;
            }
        }
        SeqTrack::Event { events } => {
            if let Some(k) = events.get_mut(key) {
                k.t = t;
            }
        }
    }
}

fn remove_key(track: &mut SeqTrack, key: usize) {
    match track {
        SeqTrack::Camera { keys, .. } => {
            if key < keys.len() {
                keys.remove(key);
            }
        }
        SeqTrack::CameraShake { keys, .. } => {
            if key < keys.len() {
                keys.remove(key);
            }
        }
        SeqTrack::Transform { keys, .. } => {
            if key < keys.len() {
                keys.remove(key);
            }
        }
        SeqTrack::CameraCut { keys } => {
            if key < keys.len() {
                keys.remove(key);
            }
        }
        SeqTrack::Property { keys, .. } => {
            if key < keys.len() {
                keys.remove(key);
            }
        }
        SeqTrack::Anim { keys, .. } => {
            if key < keys.len() {
                keys.remove(key);
            }
        }
        SeqTrack::Event { events } => {
            if key < events.len() {
                events.remove(key);
            }
        }
    }
}

/// Сортировка asset'а с сохранением выделения на ключе `key` трека
/// `track_idx`: запоминается t до сортировки, после — индекс по нему.
fn stay_on_key_after_sort(
    session: &mut EditorSession,
    asset: &mut SequenceAsset,
    take: usize,
    track_idx: usize,
    key: usize,
) {
    let Some(track) = asset.take_tracks(take).get(track_idx) else {
        return;
    };
    let t = key_time(track, key);
    asset.sort_keys();
    if let Some(t) = t {
        if let Some(new_ki) = key_index_at_time(&asset.take_tracks(take)[track_idx], t, Some(key)) {
            session.sequence_editor.selected_track = Some(track_idx);
            session.sequence_editor.selected_key = Some(new_ki);
        }
    }
}

/// Индекс ключа с временем `t` после `sort_keys`: точное совпадение
/// (допуск 1e-6), иначе ближайший по `t`. При нескольких равных по времени
/// ключах (допуск 1e-6) побеждает ближайший к `hint` — старому индексу, —
/// иначе выделение прыгало бы на первый из них.
fn key_index_at_time(track: &SeqTrack, t: f32, hint: Option<usize>) -> Option<usize> {
    let count = key_count(track);
    let mut exact: Option<usize> = None;
    let mut best: Option<(usize, f32)> = None;
    for i in 0..count {
        let Some(kt) = key_time(track, i) else {
            continue;
        };
        let d = (kt - t).abs();
        if d <= 1e-6 {
            exact = match (exact, hint) {
                (None, _) => Some(i),
                (Some(e), Some(h))
                    if (i as isize - h as isize).abs() < (e as isize - h as isize).abs() =>
                {
                    Some(i)
                }
                (Some(e), _) => Some(e),
            };
            continue;
        }
        if best.is_none_or(|(_, bd)| d < bd) {
            best = Some((i, d));
        }
    }
    exact.or_else(|| best.map(|(i, _)| i))
}

/// Индекс только что добавленного ключа в отсортированном списке.
fn sorted_index_by_time<K>(keys: &[K], t: f32, time: impl Fn(&K) -> f32) -> usize {
    keys.iter()
        .position(|k| (time(k) - t).abs() <= 1e-6)
        .unwrap_or_else(|| keys.len().saturating_sub(1))
}

/// Новый ключ в `t` со значением из текущего мира (для пустых треков —
/// нейтральный дефолт). Возвращает фактический индекс после сортировки:
/// двойной клик в середине выбирает вставленный ключ, а не крайний.
fn insert_default_key(world: &World, track: &mut SeqTrack, t: f32) -> Option<usize> {
    match track {
        SeqTrack::Camera { entity, keys, .. } => {
            let c = world.cameras.iter().find(|c| c.id == *entity)?;
            let (pos, yaw, pitch, roll) = camera_pose_decompose(c.transform);
            keys.push(CameraKey {
                t,
                pos: pos.to_array(),
                yaw,
                pitch,
                roll,
                fov: Some(c.fov),
                look_at: 0,
                ease: SeqEase::Linear,
            });
            keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            Some(sorted_index_by_time(keys, t, |k| k.t))
        }
        SeqTrack::CameraShake { keys, .. } => {
            // Огибающая в `t`; пустой трек — дефолты панели (amp 0.05,
            // 12 Гц, rot 0, roll 0).
            let (amplitude, frequency, rotation, roll) =
                sample_shake_envelope(keys, t).unwrap_or((0.05, 12.0, 0.0, 0.0));
            keys.push(ShakeKey {
                t,
                amplitude,
                frequency,
                rotation,
                roll,
                ease: SeqEase::Linear,
            });
            keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            Some(sorted_index_by_time(keys, t, |k| k.t))
        }
        SeqTrack::Transform { entity, keys } => {
            let m = world.world_transform_of(*entity)?;
            let (pos, rot, scale) = crate::scene::decompose_trs(m);
            keys.push(TransformKey {
                t,
                pos: pos.to_array(),
                rot: rot.to_array(),
                scale: scale.to_array(),
                ease: SeqEase::Linear,
            });
            keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            Some(sorted_index_by_time(keys, t, |k| k.t))
        }
        SeqTrack::CameraCut { keys } => {
            let id = editor_camera_id(world)?;
            keys.push(CutKey { t, camera: id });
            keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            Some(sorted_index_by_time(keys, t, |k| k.t))
        }
        SeqTrack::Property { entity, path, keys } => {
            let value = world.sequence_property_value(*entity, path)?;
            keys.push(PropertyKey {
                t,
                value,
                ease: SeqEase::Linear,
            });
            keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            Some(sorted_index_by_time(keys, t, |k| k.t))
        }
        SeqTrack::Anim { keys, .. } => {
            keys.push(crate::sequence::AnimCue {
                t,
                clip: String::new(),
                fade: 0.2,
                layer: 0,
            });
            keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            Some(sorted_index_by_time(keys, t, |k| k.t))
        }
        SeqTrack::Event { events } => {
            events.push(SeqEvent {
                t,
                name: "event".into(),
                sound: None,
                at: 0,
            });
            events.sort_by(|a, b| a.t.total_cmp(&b.t));
            Some(sorted_index_by_time(events, t, |k| k.t))
        }
    }
}

/// Инспектор выбранного ключа: время + типизированные поля.
fn key_inspector(
    ui: &mut egui::Ui,
    world: &World,
    session: &mut EditorSession,
    asset: &mut SequenceAsset,
    rel: &str,
    take: usize,
) {
    let (Some(ti), Some(ki)) = (
        session.sequence_editor.selected_track,
        session.sequence_editor.selected_key,
    ) else {
        return;
    };
    let Some(track) = asset.take_tracks(take).get(ti) else {
        return;
    };
    let Some(mut t) = key_time(track, ki) else {
        return;
    };
    // «До» нужно только в кадрах возможного ввода, а не при каждом показе
    // выбранного ключа. primary_down покрывает промежуточные кадры drag.
    let before = has_edit_input(ui).then(|| asset.to_geseq_string().unwrap_or_default());
    let mut changed = false;
    let mut any_active = false;
    // Поле, которое изменилось в этом кадре: id жеста включает его, иначе
    // правки разных ключей/полей склеивались бы в одну undo-команду.
    let mut control: Option<u64> = None;
    macro_rules! touch_field {
        ($resp:expr, $field:expr) => {{
            let r = $resp;
            any_active |= r.has_focus() || r.dragged();
            if r.changed() {
                control = Some($field);
            }
            r.changed()
        }};
    }
    ui.horizontal(|ui| {
        ui.label("Ключ:");
        let time_response = ui.add(
            egui::DragValue::new(&mut t)
                .speed(0.01)
                .range(0.0..=3600.0)
                .prefix("t "),
        );
        any_active |= time_response.has_focus() || time_response.dragged();
        if time_response.changed() {
            control = Some(0);
            changed = true;
        }
        ui.label(track_label(world, track));
    });
    // Тип-специфичные поля.
    match &mut asset.take_tracks_mut(take)[ti] {
        SeqTrack::Camera { keys, spline, .. } => {
            changed |= touch_field!(ui.checkbox(spline, "Сплайн позиции"), 1);
            if let Some(k) = keys.get_mut(ki) {
                ui.horizontal(|ui| {
                    for i in 0..3 {
                        changed |= touch_field!(
                            ui.add(
                                egui::DragValue::new(&mut k.pos[i])
                                    .speed(0.01)
                                    .prefix(format!("{} ", ["x", "y", "z"][i]))
                            ),
                            2 + i as u64
                        );
                    }
                });
                ui.horizontal(|ui| {
                    changed |= touch_field!(
                        ui.add(egui::DragValue::new(&mut k.yaw).speed(0.01).prefix("yaw ")),
                        5
                    );
                    changed |= touch_field!(
                        ui.add(
                            egui::DragValue::new(&mut k.pitch)
                                .speed(0.01)
                                .prefix("pitch ")
                        ),
                        6
                    );
                    changed |= touch_field!(
                        ui.add(
                            egui::DragValue::new(&mut k.roll)
                                .speed(0.01)
                                .prefix("roll ")
                        )
                        .on_hover_text("Крен вокруг взгляда, радианы"),
                        7
                    );
                    let mut fov = k.fov.unwrap_or(50.0);
                    if touch_field!(
                        ui.add(
                            egui::DragValue::new(&mut fov)
                                .speed(0.1)
                                .range(1.0..=170.0)
                                .prefix("fov ")
                        ),
                        8
                    ) {
                        k.fov = Some(fov);
                        changed = true;
                    }
                });
            }
        }
        SeqTrack::CameraShake { keys, .. } => {
            if let Some(k) = keys.get_mut(ki) {
                ui.horizontal(|ui| {
                    changed |= touch_field!(
                        ui.add(
                            egui::DragValue::new(&mut k.amplitude)
                                .speed(0.001)
                                .range(0.0..=10.0)
                                .prefix("amp ")
                        )
                        .on_hover_text("Смещение позиции, метры"),
                        10
                    );
                    changed |= touch_field!(
                        ui.add(
                            egui::DragValue::new(&mut k.frequency)
                                .speed(0.1)
                                .range(0.0..=100.0)
                                .suffix(" Гц")
                        ),
                        11
                    );
                    changed |= touch_field!(
                        ui.add(
                            egui::DragValue::new(&mut k.rotation)
                                .speed(0.01)
                                .range(0.0..=3.15)
                                .prefix("rot ")
                        )
                        .on_hover_text("Амплитуда yaw/pitch, радианы"),
                        12
                    );
                    changed |= touch_field!(
                        ui.add(
                            egui::DragValue::new(&mut k.roll)
                                .speed(0.01)
                                .range(0.0..=3.15)
                                .prefix("roll ")
                        )
                        .on_hover_text("Амплитуда крена, радианы"),
                        13
                    );
                });
                // Рантайм-фолбэка нет: без camera-трека этой камеры офсет
                // не применяется.
                ui.label(
                    egui::RichText::new("офсет поверх camera-трека этой камеры")
                        .small()
                        .weak(),
                );
            }
        }
        SeqTrack::Transform { keys, .. } => {
            if let Some(k) = keys.get_mut(ki) {
                ui.horizontal(|ui| {
                    for (i, label) in ["x", "y", "z"].iter().enumerate() {
                        changed |= touch_field!(
                            ui.add(
                                egui::DragValue::new(&mut k.pos[i])
                                    .speed(0.01)
                                    .prefix(format!("{label} "))
                            ),
                            20 + i as u64
                        );
                    }
                });
                ui.horizontal(|ui| {
                    for (i, label) in ["rx", "ry", "rz"].iter().enumerate() {
                        changed |= touch_field!(
                            ui.add(
                                egui::DragValue::new(&mut k.rot[i])
                                    .speed(0.005)
                                    .prefix(format!("{label} "))
                            ),
                            23 + i as u64
                        );
                    }
                });
            }
        }
        SeqTrack::CameraCut { keys } => {
            if let Some(k) = keys.get_mut(ki) {
                let mut id = k.camera;
                if touch_field!(
                    ui.add(
                        egui::DragValue::new(&mut id)
                            .speed(1.0)
                            .prefix("camera id ")
                    ),
                    30
                ) {
                    k.camera = id;
                    changed = true;
                }
            }
        }
        SeqTrack::Property { keys, .. } => {
            if let Some(k) = keys.get_mut(ki) {
                match &mut k.value {
                    SeqValue::F32(v) => {
                        changed |= touch_field!(ui.add(egui::DragValue::new(v).speed(0.01)), 40);
                    }
                    SeqValue::Vec3(v) => {
                        for (i, label) in ["x", "y", "z"].iter().enumerate() {
                            changed |= touch_field!(
                                ui.add(
                                    egui::DragValue::new(&mut v[i])
                                        .speed(0.01)
                                        .prefix(format!("{label} "))
                                ),
                                41 + i as u64
                            );
                        }
                    }
                    SeqValue::Vec4(v) => {
                        for (i, label) in ["r", "g", "b", "a"].iter().enumerate() {
                            changed |= touch_field!(
                                ui.add(
                                    egui::DragValue::new(&mut v[i])
                                        .speed(0.01)
                                        .prefix(format!("{label} "))
                                ),
                                45 + i as u64
                            );
                        }
                    }
                    SeqValue::Bool(v) => {
                        changed |= touch_field!(ui.checkbox(v, "значение"), 49);
                    }
                }
            }
        }
        SeqTrack::Anim { keys, .. } => {
            if let Some(k) = keys.get_mut(ki) {
                changed |= touch_field!(
                    ui.add(egui::TextEdit::singleline(&mut k.clip).hint_text("имя клипа")),
                    50
                );
                changed |= touch_field!(
                    ui.add(
                        egui::DragValue::new(&mut k.fade)
                            .speed(0.01)
                            .prefix("fade ")
                    ),
                    51
                );
            }
        }
        SeqTrack::Event { events } => {
            if let Some(k) = events.get_mut(ki) {
                changed |= touch_field!(
                    ui.add(egui::TextEdit::singleline(&mut k.name).hint_text("имя события")),
                    60
                );
            }
        }
    }
    if changed {
        let field = control.unwrap_or(0);
        let before = before.unwrap_or_default();
        set_key_time(&mut asset.take_tracks_mut(take)[ti], ki, t);
        asset.sort_keys();
        // Сортировка по t переставила ключи: selected_key обязан указывать
        // на изменённый, а не на чужой, вставший на его место.
        if let Some(new_ki) = key_index_at_time(&asset.take_tracks(take)[ti], t, Some(ki)) {
            session.sequence_editor.selected_key = Some(new_ki);
        }
        let after = asset.to_geseq_string().unwrap_or_default();
        let g = inspector_gesture(&mut session.sequence_editor, ti, ki, field);
        session.push_sequence(rel.to_string(), g, before, after);
    }
    if !any_active && !ui.ctx().input(|i| i.pointer.primary_down()) {
        session.sequence_editor.inspector_origin = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_labels_and_key_helpers() {
        let mut asset = SequenceAsset::new_empty("t");
        asset.tracks.push(SeqTrack::Camera {
            entity: 7,
            spline: false,
            keys: vec![CameraKey {
                t: 1.0,
                pos: [0.0; 3],
                yaw: 0.0,
                pitch: 0.0,
                roll: 0.0,
                fov: Some(50.0),
                look_at: 0,
                ease: SeqEase::Linear,
            }],
        });
        assert_eq!(key_time(&asset.tracks[0], 0), Some(1.0));
        set_key_time(&mut asset.tracks[0], 0, 2.0);
        assert_eq!(key_time(&asset.tracks[0], 0), Some(2.0));
        remove_key(&mut asset.tracks[0], 0);
        assert!(key_time(&asset.tracks[0], 0).is_none());
    }

    #[test]
    fn post_order_remains_with_its_scene_after_play_or_preview_stop() {
        use crate::{asset_ids::AssetRegistry, scene::SceneData};
        use graphon_render::snapshot::{PostEffect, PostEffectOrder};
        for play in [true, false] {
            let root = std::env::temp_dir().join(format!(
                "graphon-post-owner-{}",
                crate::scene::new_scene_id()
            ));
            std::fs::create_dir_all(&root).unwrap();
            let a = root.join("A.ges").to_str().unwrap().to_owned();
            let b = root.join("B.ges").to_str().unwrap().to_owned();
            let mut primary = SceneData::empty();
            primary.post_effect_order = PostEffectOrder::from_effects([PostEffect::Exposure]);
            primary.save_ges(&a, None).unwrap();
            SceneData::empty().save_ges(&b, None).unwrap();
            let b_before = std::fs::read(&b).unwrap();
            let mut world = World::from_scene(&primary);
            let mut session = crate::editor::test_session();
            session.reset_scenes(a.clone(), &primary, &world);
            session.load_scene_additive(&mut world, &b);
            let original = session.active_scene();
            let next = session.scenes[1].handle;

            if play {
                session.toggle_play(&mut world);
            } else {
                start_preview(
                    &mut world,
                    &mut session,
                    &SequenceAsset::new_empty("preview"),
                    0,
                );
            }
            // Even a runtime-authored value is not a change to the .ges.
            world.post.order = PostEffectOrder::from_effects([PostEffect::LensFlares]);
            assert!(!session.can_switch_active_scene(&world));
            session.set_active_scene(&mut world, next);
            assert_eq!(session.active_scene(), original);
            if play {
                session.exit_play(&mut world);
            } else {
                stop_preview(&mut world, &mut session);
            }
            assert_eq!(world.post.order, primary.post_effect_order);
            session.save_scene(&world);
            assert_eq!(
                SceneData::load(&a, &AssetRegistry::empty())
                    .unwrap()
                    .post_effect_order,
                primary.post_effect_order
            );
            assert_eq!(std::fs::read(&b).unwrap(), b_before);
            assert!(session.can_switch_active_scene(&world));
            session.set_active_scene(&mut world, next);
            assert_eq!(world.post.order, Default::default());
            for path in [a, b] {
                std::fs::remove_file(path).unwrap();
            }
            let _ = std::fs::remove_dir(root);
        }
    }

    /// Э11: превью открывает скраб (prev_scrub = playhead − ε), полный
    /// скраб возвращает события для строки панели, ■ снимает всё и
    /// возвращает камеру из снимка.
    #[test]
    fn preview_scrub_begin_and_stop_restore_state() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut a = SequenceAsset::new_empty("preview");
        a.duration = 2.0;
        a.tracks = vec![SeqTrack::Event {
            events: vec![SeqEvent {
                t: 0.5,
                name: "boom".into(),
                sound: None,
                at: 0,
            }],
        }];
        let mut session = crate::editor::test_session();
        session.sequence_editor.playhead = 1.0;
        start_preview(&mut world, &mut session, &a, 0);
        assert!(world.seq_scrub_active);
        assert!(
            (session.sequence_editor.prev_scrub - (1.0 - 1e-4)).abs() < 1e-6,
            "prev_scrub = playhead − ε"
        );
        let fired = world.sequence_scrub_asset(&a, 0, 0.0, 1.0);
        assert_eq!(fired.len(), 1);
        session.sequence_editor.last_scrub_events = scrub_event_labels(&fired);
        assert!(
            session.sequence_editor.last_scrub_events[0].contains("boom"),
            "лог панели: {:?}",
            session.sequence_editor.last_scrub_events
        );
        // Камера, уведённая превью, возвращается снимком на ■.
        world.view_camera = Some(7);
        stop_preview(&mut world, &mut session);
        assert!(!world.seq_scrub_active);
        assert!(world.view_camera.is_none());
        assert_eq!(session.sequence_editor.prev_scrub, 0.0);
        assert!(session.sequence_editor.last_scrub_events.is_empty());
        assert!(!session.sequence_editor.preview);
    }

    /// E1-3: старт drag ровно на t=0 не затирает стартовый −ε — событие
    /// на нуле срабатывает на первом движении.
    #[test]
    fn drag_from_zero_fires_event_at_zero() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut a = SequenceAsset::new_empty("zero");
        a.duration = 1.0;
        a.tracks = vec![SeqTrack::Event {
            events: vec![SeqEvent {
                t: 0.0,
                name: "start".into(),
                sound: None,
                at: 0,
            }],
        }];
        let mut session = crate::editor::test_session();
        session.sequence_editor.playhead = 0.0;
        start_preview(&mut world, &mut session, &a, 0);
        assert!((session.sequence_editor.prev_scrub + 1e-4).abs() < 1e-6);
        // Эмуляция drag_started: кадр в t=0, prev — с epsilon.
        world.sequence_apply_asset(&a, 0, 0.0);
        session.sequence_editor.prev_scrub = scrub_prev_after_enter(0.0);
        assert!(session.sequence_editor.prev_scrub < 0.0);
        let fired = world.sequence_scrub_asset(&a, 0, session.sequence_editor.prev_scrub, 0.1);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].name, "start");
        stop_preview(&mut world, &mut session);
    }

    #[test]
    fn inspector_time_sort_keeps_one_gesture() {
        let mut state = SequenceEditorState::default();
        let first = inspector_gesture(&mut state, 0, 0, 0);
        let after_sort = inspector_gesture(&mut state, 0, 1, 0);
        assert_eq!(first, after_sort, "смена индекса не дробит drag t");
        let other_field = inspector_gesture(&mut state, 0, 1, 1);
        assert_ne!(first, other_field, "другое поле — отдельный жест");
    }

    #[test]
    fn merged_sequence_edit_clears_redo() {
        let mut world = World::new();
        let rel = "sequences/redo_merge.geseq";
        let asset = |name: &str| SequenceAsset::new_empty(name).to_geseq_string().unwrap();
        let mut session = crate::editor::test_session();
        session.sequence_draft_rel = Some(rel.into());
        session.push_sequence(rel.into(), 1, asset("a"), asset("b"));
        session.push_sequence(rel.into(), 2, asset("b"), asset("c"));
        session.undo(&mut world);
        assert_eq!(session.redo.len(), 1);
        session.push_sequence(rel.into(), 1, asset("b"), asset("d"));
        assert!(session.redo.is_empty(), "новая правка отбрасывает redo");
        assert_eq!(session.undo.len(), 1, "правка склеена с первой командой");
    }

    #[test]
    fn duration_edit_has_undo_and_redo() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let rel = "sequences/duration.geseq";
        let mut asset = SequenceAsset::new_empty("duration");
        asset.duration = 5.0;
        let mut session = crate::editor::test_session();
        session.sequence_draft_rel = Some(rel.into());
        session.sequence_draft = Some(asset.clone());
        set_duration(&mut session, &mut asset, rel, 0, 2.0);
        assert_eq!(session.undo.len(), 1);
        session.undo(&mut world);
        assert_eq!(session.sequence_draft.as_ref().unwrap().duration, 5.0);
        session.redo(&mut world);
        assert_eq!(session.sequence_draft.as_ref().unwrap().duration, 2.0);
    }

    #[test]
    fn undo_and_redo_cancel_active_key_drag() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let rel = "sequences/drag_undo.geseq";
        let before = SequenceAsset::new_empty("drag");
        let mut after = before.clone();
        after.tracks.push(SeqTrack::Event {
            events: vec![SeqEvent {
                t: 1.0,
                name: "event".into(),
                sound: None,
                at: 0,
            }],
        });
        let before_text = before.to_geseq_string().unwrap();
        let after_text = after.to_geseq_string().unwrap();
        let mut session = crate::editor::test_session();
        session.sequence_draft_rel = Some(rel.into());
        session.sequence_draft = Some(after.clone());
        session.push_sequence(rel.into(), 1, before_text.clone(), after_text.clone());
        session.sequence_editor.drag = Some(KeyDrag {
            track: 0,
            key: 0,
            before: before_text,
            gesture: 2,
        });
        session.sequence_editor.selected_track = Some(0);
        session.sequence_editor.selected_key = Some(0);
        session.undo(&mut world);
        assert!(session.sequence_editor.drag.is_none());
        assert_eq!(session.sequence_editor.selected_track, None);
        assert_eq!(session.sequence_editor.selected_key, None);
        assert!(session.sequence_draft.as_ref().unwrap().tracks.is_empty());
        session.sequence_editor.drag = Some(KeyDrag {
            track: 0,
            key: 0,
            before: String::new(),
            gesture: 3,
        });
        session.redo(&mut world);
        assert!(session.sequence_editor.drag.is_none());
        assert_eq!(session.sequence_draft.as_ref().unwrap().tracks.len(), 1);
    }

    #[test]
    fn sequence_undo_merge_requires_continuous_yaml() {
        let mut session = crate::editor::test_session();
        let rel = "sequences/merge.geseq";
        session.push_sequence(rel.into(), 7, "a".into(), "b".into());
        session.push_sequence(rel.into(), 7, "b".into(), "c".into());
        assert_eq!(session.undo.len(), 1, "непрерывный жест склеен");
        session.push_sequence(rel.into(), 7, "external".into(), "edited".into());
        assert_eq!(session.undo.len(), 2, "внешняя правка разрывает жест");
    }

    #[test]
    fn view_is_clamped_and_full_range_becomes_default() {
        let mut state = SequenceEditorState {
            view: Some([40.0, 45.0]),
            ..Default::default()
        };
        let view = state.view.unwrap();
        store_view(&mut state, view, 5.0);
        assert_eq!(state.view, None);
        store_view(&mut state, [4.0, 40.0], 5.0);
        assert_eq!(state.view, None);
        store_view(&mut state, [-10.0, -8.0], 20.0);
        assert_eq!(state.view, Some([0.0, 2.0]));
        assert_eq!(clamp_view([f32::NAN, f32::NAN], 5.0), [0.0, 5.0]);
    }

    #[test]
    fn dirty_draft_guards_reload_and_open() {
        let world = World::new();
        let mut asset = SequenceAsset::new_empty("draft");
        let saved = asset.to_geseq_string().unwrap();
        asset.duration = 3.0;
        let mut session = crate::editor::test_session();
        session.sequence_editing = Some("sequences/old.geseq".into());
        session.sequence_draft_rel = Some("sequences/old.geseq".into());
        session.sequence_draft = Some(asset.clone());
        session.sequence_saved_text = Some(saved);
        request_reload_sequence(&world, &mut session, "sequences/old.geseq", Some(&asset));
        assert_eq!(
            session.sequence_draft_rel.as_deref(),
            Some("sequences/old.geseq")
        );
        assert_eq!(
            session.sequence_editor.pending_draft,
            Some(DraftIntent::Reload)
        );
        session.sequence_editor.pending_draft = None;
        request_open_sequence(&world, &mut session, "sequences/new.geseq".into());
        assert_eq!(
            session.sequence_editing.as_deref(),
            Some("sequences/old.geseq")
        );
        assert!(session.sequence_open);
        assert_eq!(
            session.sequence_editor.pending_draft,
            Some(DraftIntent::Open("sequences/new.geseq".into()))
        );
        let intent = session.sequence_editor.pending_draft.clone().unwrap();
        apply_draft_intent(&mut session, intent);
        assert_eq!(
            session.sequence_editing.as_deref(),
            Some("sequences/new.geseq")
        );
        assert_eq!(session.sequence_draft_rel, None);
        assert_eq!(session.sequence_editor.pending_draft, None);
    }

    #[test]
    fn recording_locks_take_switch_and_sequence_undo() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.playing = true;
        let rel = "sequences/record.geseq";
        let scene_name = world.scene_name.clone();
        let scene_path = world.scene_path.clone();
        world.start_sequence_record(rel, &scene_name, &scene_path, 1, Some(200), Vec::new());
        assert_eq!(
            world.sequence_record_take_for("assets/sequences/record.geseq"),
            Some(1)
        );
        assert_eq!(
            world.sequence_record_take_for("sequences/other.geseq"),
            None
        );
        let mut asset = SequenceAsset::new_empty("record");
        asset.takes.push(SeqTake {
            name: "second".into(),
            duration: 5.0,
            tracks: Vec::new(),
        });
        let mut session = crate::editor::test_session();
        session.sequence_editor.take = 1;
        switch_take(&mut world, &mut session, &mut asset, rel, 0);
        assert_eq!(session.sequence_editor.take, 1);
        assert!(session
            .sequence_editor
            .record_note
            .as_deref()
            .unwrap()
            .contains("запись"));
        session.sequence_editing = Some(rel.into());
        session.sequence_draft_rel = Some(rel.into());
        request_open_sequence(&world, &mut session, "sequences/other.geseq".into());
        assert_eq!(session.sequence_editing.as_deref(), Some(rel));
        assert_eq!(session.sequence_editor.pending_draft, None);
        request_reload_sequence(&world, &mut session, rel, Some(&asset));
        assert_eq!(session.sequence_draft_rel.as_deref(), Some(rel));
        assert_eq!(session.sequence_editor.pending_draft, None);
        session.push_sequence(rel.into(), 1, "before".into(), "after".into());
        let undo_len = session.undo.len();
        session.undo(&mut world);
        assert_eq!(
            session.undo.len(),
            undo_len,
            "undo во время записи отклонён"
        );

        let mut redo_world = World::from_scene(&crate::scene::SceneData::demo());
        let mut redo_session = crate::editor::test_session();
        redo_session.push_sequence(rel.into(), 1, "before".into(), "after".into());
        redo_session.undo(&mut redo_world);
        assert_eq!(redo_session.redo.len(), 1);
        redo_world.playing = true;
        redo_world.start_sequence_record(rel, &scene_name, &scene_path, 0, Some(200), Vec::new());
        redo_session.redo(&mut redo_world);
        assert_eq!(redo_session.redo.len(), 1, "redo во время записи отклонён");
    }

    #[test]
    fn take_switch_resets_view_and_clamps_playhead() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut asset = SequenceAsset::new_empty("takes");
        asset.duration = 10.0;
        asset.takes.push(SeqTake {
            name: "short".into(),
            duration: 2.0,
            tracks: Vec::new(),
        });
        let mut session = crate::editor::test_session();
        session.sequence_editor.view = Some([4.0, 6.0]);
        session.sequence_editor.playhead = 8.0;
        switch_take(
            &mut world,
            &mut session,
            &mut asset,
            "sequences/takes.geseq",
            1,
        );
        assert_eq!(session.sequence_editor.take, 1);
        assert_eq!(session.sequence_editor.view, None);
        assert_eq!(session.sequence_editor.playhead, 2.0);
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    fn asset() -> SequenceAsset {
        let mut a = SequenceAsset::new_empty("guard");
        a.duration = 5.0;
        a.tracks = vec![
            SeqTrack::Camera {
                entity: 7,
                spline: false,
                keys: vec![CameraKey {
                    t: 1.0,
                    pos: [0.0, 2.0, -4.0],
                    yaw: 0.3,
                    pitch: -0.1,
                    roll: 0.0,
                    fov: Some(50.0),
                    look_at: 0,
                    ease: SeqEase::Linear,
                }],
            },
            SeqTrack::Property {
                entity: 0,
                path: "post.exposure".into(),
                keys: vec![PropertyKey {
                    t: 0.5,
                    value: SeqValue::F32(1.2),
                    ease: SeqEase::Linear,
                }],
            },
            SeqTrack::Event {
                events: vec![SeqEvent {
                    t: 2.0,
                    name: "boom".into(),
                    sound: None,
                    at: 0,
                }],
            },
            SeqTrack::CameraShake {
                entity: 7,
                keys: vec![ShakeKey {
                    t: 1.5,
                    amplitude: 0.05,
                    frequency: 12.0,
                    rotation: 0.0,
                    roll: 0.0,
                    ease: SeqEase::Linear,
                }],
            },
        ];
        a
    }

    #[test]
    fn sequence_seek_and_undo_restore_asset() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let a = asset();
        world.sequence_asset = Some(a.clone());
        let exposure_before = world.exposure;
        let snap = world.snapshot();
        world.sequence_seek(1.0);
        assert!(world.sequence_asset.is_some());
        // Свойства кадра (post.exposure) реально применились...
        assert!(
            (world.exposure - 1.2).abs() < 1e-4,
            "seek обязан писать exposure: {}",
            world.exposure
        );
        world.restore(snap);
        // ...и restore возвращает авторское значение, а не кадр таймлайна.
        assert!(
            (world.exposure - exposure_before).abs() < 1e-4,
            "restore обязан вернуть exposure: {} != {exposure_before}",
            world.exposure
        );
        assert!(world.sequence_asset.is_some(), "restore не трогает ассет");
        // Undo/redo текста .geseq: мир перечитывает ассет на месте.
        let before = a.to_geseq_string().unwrap();
        let mut b = a.clone();
        b.name = "edited".into();
        let after = b.to_geseq_string().unwrap();
        let mut session = crate::editor::test_session();
        let rel = "sequences/undo.geseq".to_string();
        // store_sequence_asset — только для назначенной сцене последовательности.
        world.sequence_ref = Some(crate::scene::GesRef {
            uid: 0,
            path: rel.clone(),
        });
        world.store_sequence_asset(&rel, &before).unwrap();
        session.push_sequence(rel.clone(), 1, before.clone(), after.clone());
        session.undo(&mut world);
        assert_eq!(world.sequence_asset().unwrap().name, "guard");
        session.redo(&mut world);
        assert_eq!(world.sequence_asset().unwrap().name, "edited");
    }

    #[test]
    fn sequence_panel_visible_headless_both_variants() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();
        session.sequence_open = true;
        session.sequence_editing = Some("sequences/guard.geseq".into());
        session.sequence_draft_rel = Some("sequences/guard.geseq".into());
        session.sequence_draft = Some(asset());
        // Заведомо другой текст — панель показывает «● не сохранено» и
        // кнопку «Сохранить» (опорная подпись хвоста).
        session.sequence_saved_text = Some("version: 1\nname: stale\nduration: 1\n".into());
        session.sequence_editor.selected_track = Some(3);
        session.sequence_editor.selected_key = Some(0);
        let ctx = egui::Context::default();
        let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                )),
                ..Default::default()
            };
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::sequence_editor::docked_ui(ui, world, session);
                    crate::sequence_editor::float_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        // Плавающее окно: первый прогон — sizing-пасс, проверяем второй.
        let _ = run(&mut session, &mut world);
        let floating = run(&mut session, &mut world);
        session.sequence_docked = true;
        let _ = run(&mut session, &mut world);
        let docked = run(&mut session, &mut world);
        for needle in [
            "Длительность:",
            "Снап:",
            "Тейк:",
            "＋ тейк",
            "● Запись",
            "Камера · Дальний куб (запад)",
            "Сцена · post.exposure",
            "События",
            "Тряска · Дальний куб (запад)",
            "amp ",
            "Ключ:",
            "Сохранить",
        ] {
            assert!(
                floating.iter().any(|t| t.contains(needle)),
                "плавающее окно: «{needle}» пропало из кадра: {floating:?}"
            );
            assert!(
                docked.iter().any(|t| t.contains(needle)),
                "док-панель: «{needle}» пропала из кадра: {docked:?}"
            );
        }
    }

    fn run_timeline(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
        asset: &mut SequenceAsset,
        events: Vec<egui::Event>,
    ) {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 600.0),
            )),
            events,
            ..Default::default()
        };
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::no_frame().show(ctx, |ui| {
                timeline_ui(ui, world, session, asset, "sequences/interaction.geseq", 0);
            });
        });
        full.textures_delta.clear();
    }

    #[test]
    fn primary_click_selects_existing_key() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut asset = asset();
        let mut session = crate::editor::test_session();
        session.sequence_editor.selected_track = Some(3);
        session.sequence_editor.selected_key = Some(0);
        let ctx = egui::Context::default();
        run_timeline(&ctx, &mut world, &mut session, &mut asset, Vec::new());
        // no_frame: canvas_x=190, canvas_w=810; ключ Camera t=1 из 5 с.
        let at = egui::pos2(190.0 + 810.0 / 5.0, 30.0);
        run_timeline(
            &ctx,
            &mut world,
            &mut session,
            &mut asset,
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert_eq!(session.sequence_editor.selected_track, Some(0));
        assert_eq!(session.sequence_editor.selected_key, Some(0));
    }

    #[test]
    fn ctrl_wheel_zooms_through_egui_zoom_delta() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut asset = asset();
        let mut session = crate::editor::test_session();
        let ctx = egui::Context::default();
        let at = egui::pos2(500.0, 10.0);
        run_timeline(
            &ctx,
            &mut world,
            &mut session,
            &mut asset,
            vec![egui::Event::PointerMoved(at)],
        );
        let modifiers = egui::Modifiers {
            command: true,
            ctrl: true,
            ..Default::default()
        };
        run_timeline(
            &ctx,
            &mut world,
            &mut session,
            &mut asset,
            vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, 1.0),
                modifiers,
                phase: egui::TouchPhase::Move,
            }],
        );
        let view = session
            .sequence_editor
            .view
            .expect("Ctrl+колесо задаёт zoom");
        assert!(view[1] - view[0] < asset.duration, "view={view:?}");
    }

    #[test]
    fn middle_drag_pans_without_scrub_or_key_edit() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut asset = asset();
        let before = asset.to_geseq_string().unwrap();
        let mut session = crate::editor::test_session();
        session.sequence_editor.view = Some([0.0, 2.0]);
        let ctx = egui::Context::default();
        run_timeline(&ctx, &mut world, &mut session, &mut asset, Vec::new());
        let at = egui::pos2(190.0 + 810.0 / 2.0, 30.0);
        run_timeline(
            &ctx,
            &mut world,
            &mut session,
            &mut asset,
            vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Middle,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        run_timeline(
            &ctx,
            &mut world,
            &mut session,
            &mut asset,
            vec![egui::Event::PointerMoved(at + egui::vec2(-40.0, 0.0))],
        );
        run_timeline(
            &ctx,
            &mut world,
            &mut session,
            &mut asset,
            vec![egui::Event::PointerButton {
                pos: at + egui::vec2(-40.0, 0.0),
                button: egui::PointerButton::Middle,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(session.sequence_editor.view.unwrap()[0] > 0.0);
        assert!(!session.sequence_editor.preview, "СКМ не запускает скраб");
        assert_eq!(session.sequence_editor.playhead, 0.0);
        assert_eq!(asset.to_geseq_string().unwrap(), before);
        assert!(session.undo.is_empty());
        assert!(session.sequence_editor.drag.is_none());
    }

    fn run_panel_texts(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Pos2)> {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            events,
            ..Default::default()
        };
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::sequence_editor::docked_ui(ui, world, session);
                crate::sequence_editor::float_ui(ui, world, session);
            });
        });
        full.textures_delta.clear();
        full.shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some((t.galley.job.text.clone(), t.pos)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn many_tracks_scroll_to_inspector_and_keep_save_visible() {
        for docked in [false, true] {
            let mut world = World::from_scene(&crate::scene::SceneData::demo());
            let mut a = SequenceAsset::new_empty("long");
            a.duration = 5.0;
            a.tracks = (0..30)
                .map(|i| SeqTrack::Event {
                    events: vec![SeqEvent {
                        t: i as f32 * 0.1,
                        name: format!("event {i}"),
                        sound: None,
                        at: 0,
                    }],
                })
                .collect();
            a.tracks[29] = SeqTrack::Property {
                entity: 0,
                path: "post.exposure".into(),
                keys: vec![PropertyKey {
                    t: 2.9,
                    value: SeqValue::F32(1.2),
                    ease: SeqEase::Linear,
                }],
            };
            let mut session = crate::editor::test_session();
            session.sequence_open = true;
            session.sequence_docked = docked;
            session.sequence_editing = Some("sequences/long.geseq".into());
            session.sequence_draft_rel = Some("sequences/long.geseq".into());
            session.sequence_draft = Some(a);
            session.sequence_saved_text = Some("stale".into());
            session.sequence_editor.selected_track = Some(29);
            session.sequence_editor.selected_key = Some(0);
            session.sequence_editor.view = Some([1.0, 3.0]);
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|style| style.animation_time = 0.0);
            let _ = run_panel_texts(&ctx, &mut world, &mut session, Vec::new());
            let initial = run_panel_texts(&ctx, &mut world, &mut session, Vec::new());
            assert!(initial.iter().any(|(t, _)| t.contains("Сохранить")));
            assert!(initial.iter().any(|(t, _)| t.contains("Автозапуск в Play")));
            assert!(!initial.iter().any(|(t, _)| t.contains("Ключ:")));
            let at = initial
                .iter()
                .find(|(t, _)| t.contains("События"))
                .map(|(_, p)| *p)
                .expect("дорожка видна до скролла");
            for _ in 0..6 {
                run_panel_texts(
                    &ctx,
                    &mut world,
                    &mut session,
                    vec![
                        egui::Event::PointerMoved(at),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(0.0, -300.0),
                            modifiers: egui::Modifiers::NONE,
                            phase: egui::TouchPhase::Move,
                        },
                    ],
                );
            }
            let scrolled = run_panel_texts(&ctx, &mut world, &mut session, Vec::new());
            assert!(
                scrolled.iter().any(|(t, _)| t.contains("Ключ:")),
                "docked={docked}: инспектор недоступен после скролла"
            );
            assert!(
                scrolled.iter().any(|(t, _)| t.contains("Сохранить")),
                "docked={docked}: сохранение ушло за край"
            );
            assert_eq!(
                session.sequence_editor.view,
                Some([1.0, 3.0]),
                "docked={docked}: вертикальный скролл не должен панорамировать время"
            );
        }
    }

    #[test]
    fn pending_record_merges_into_draft_with_one_undo() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let a = asset();
        world.sequence_asset = Some(a.clone());
        let mut session = crate::editor::test_session();
        session.sequence_open = true;
        session.sequence_docked = true;
        session.sequence_editing = Some("sequences/guard.geseq".into());
        session.sequence_draft_rel = Some("sequences/guard.geseq".into());
        session.sequence_draft = Some(a.clone());
        session.sequence_saved_text = Some(a.to_geseq_string().unwrap());
        let undo_before = session.undo.len();
        // id из живого мира: фильтр D2 отбрасывает записи чужих сцен.
        let recorded_id = world.instances[0].id;
        // Запись, авто-финализированная стопом Play без панели: адрес —
        // открытый черновик и текущая сцена.
        world.sequence_record_pending = vec![crate::world::sequence::SequenceRecordPending {
            rel: "sequences/guard.geseq".into(),
            scene_name: world.scene_name.clone(),
            scene_path: world.scene_path.clone(),
            take: 0,
            tracks: vec![SeqTrack::Transform {
                entity: recorded_id,
                keys: vec![TransformKey {
                    t: 6.0,
                    pos: [1.0, 2.0, 3.0],
                    rot: [0.0; 3],
                    scale: [1.0; 3],
                    ease: SeqEase::Linear,
                }],
            }],
        }];
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            )),
            ..Default::default()
        };
        let mut full = ctx.run_ui(raw.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::sequence_editor::docked_ui(ui, &mut world, &mut session);
            });
        });
        full.textures_delta.clear();
        // Второй прогон — после sizing-пасса.
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::sequence_editor::docked_ui(ui, &mut world, &mut session);
            });
        });
        full.textures_delta.clear();
        // Результат забран в черновик один раз.
        let scene_name = world.scene_name.clone();
        let scene_path = world.scene_path.clone();
        assert!(world
            .take_sequence_record_pending("sequences/guard.geseq", &scene_name, &scene_path, 0)
            .is_none());
        let draft = session.sequence_draft.as_ref().expect("черновик");
        let keys = draft
            .tracks
            .iter()
            .find_map(|t| match t {
                SeqTrack::Transform { entity, keys } if *entity == recorded_id => Some(keys),
                _ => None,
            })
            .expect("Transform-трек дописан");
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].pos, [1.0, 2.0, 3.0]);
        assert!((draft.duration - 6.0).abs() < 1e-6);
        // Одна undo-команда на всю запись, снапшоты различаются.
        assert_eq!(session.undo.len(), undo_before + 1);
        match session.undo.last().expect("команда") {
            crate::editor::Command::Sequence { before, after, .. } => {
                assert_ne!(before, after, "live-record изменил YAML");
            }
            _ => panic!("ожидалась Command::Sequence"),
        }
    }

    /// D1: «Запись ждёт …» появляется один раз на новый pending и не
    /// спамится каждый кадр; при исчезновении pending строка снимается.
    #[test]
    fn pending_foreign_note_not_repeated_and_cleared() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let a = asset();
        let rel = "sequences/guard.geseq";
        let mut session = crate::editor::test_session();
        session.sequence_editing = Some(rel.into());
        session.sequence_draft_rel = Some(rel.into());
        session.sequence_draft = Some(a.clone());
        session.sequence_saved_text = Some(a.to_geseq_string().unwrap());
        world.sequence_record_pending = vec![crate::world::sequence::SequenceRecordPending {
            rel: "sequences/other.geseq".into(),
            scene_name: world.scene_name.clone(),
            scene_path: world.scene_path.clone(),
            take: 0,
            tracks: vec![SeqTrack::Transform {
                entity: 999_999,
                keys: vec![TransformKey {
                    t: 1.0,
                    pos: [0.0; 3],
                    rot: [0.0; 3],
                    scale: [1.0; 3],
                    ease: SeqEase::Linear,
                }],
            }],
        }];
        let ctx = egui::Context::default();
        let run = |session: &mut EditorSession, world: &mut World| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                )),
                ..Default::default()
            };
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::sequence_editor::panel_body(ui, world, session);
                });
            });
            full.textures_delta.clear();
        };
        run(&mut session, &mut world);
        let note = session
            .sequence_editor
            .record_note
            .clone()
            .expect("подсказка появилась на первом кадре");
        assert!(note.starts_with("Запись ждёт"), "note={note}");
        assert_eq!(session.sequence_editor.pending_seen, 1);
        // Второй кадр: тот же pending — строка та же, счётчик не растёт.
        run(&mut session, &mut world);
        assert_eq!(
            session.sequence_editor.record_note.as_deref(),
            Some(note.as_str())
        );
        assert_eq!(session.sequence_editor.pending_seen, 1);
        // Pending забран/исчез — строка снимается, счётчик обнулён.
        world.sequence_record_pending.clear();
        run(&mut session, &mut world);
        assert!(
            session.sequence_editor.record_note.is_none(),
            "строка снята"
        );
        assert_eq!(session.sequence_editor.pending_seen, 0);
    }

    /// B1: Ctrl+Z/Redo перечитывает открытый черновик из снапшота команды.
    /// `sequence_saved_text` (диск) не трогается — dirty считается из него.
    #[test]
    fn undo_redo_refreshes_open_sequence_draft() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut a = asset();
        let before = a.to_geseq_string().unwrap();
        a.name = "changed".into();
        let after = a.to_geseq_string().unwrap();
        let mut session = crate::editor::test_session();
        let rel = "sequences/undo_draft.geseq".to_string();
        session.sequence_editing = Some(rel.clone());
        session.sequence_draft_rel = Some(rel.clone());
        session.sequence_draft = Some(SequenceAsset::from_geseq_str(&after).unwrap());
        let disk_text = "version: 1\nname: disk\nduration: 1\n".to_string();
        session.sequence_saved_text = Some(disk_text.clone());
        session.push_sequence(rel.clone(), 1, before.clone(), after.clone());

        session.undo(&mut world);
        let draft = session.sequence_draft.as_ref().expect("черновик открыт");
        assert_eq!(
            draft.to_geseq_string().unwrap(),
            before,
            "undo обязан вернуть черновик к before"
        );
        assert_eq!(
            session.sequence_saved_text.as_deref(),
            Some(disk_text.as_str()),
            "sequence_saved_text — по-прежнему версия с диска"
        );

        session.redo(&mut world);
        let draft = session.sequence_draft.as_ref().expect("черновик открыт");
        assert_eq!(
            draft.to_geseq_string().unwrap(),
            after,
            "redo обязан вернуть черновик к after"
        );
    }

    /// B4: панель во время Play сбрасывает флаг превью, но мир снимком не
    /// перезаписывает — Play уже разыгрывает сцену.
    #[test]
    fn panel_body_in_play_discards_preview_without_restore() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.playing = true;
        let author_exposure = world.exposure;
        let mut snap_world = World::from_scene(&crate::scene::SceneData::demo());
        snap_world.exposure = author_exposure + 1.0;
        let mut session = crate::editor::test_session();
        session.sequence_preview = Some(SequencePreview {
            snapshot: snap_world.snapshot(),
            view_camera: None,
            scene_name: world.scene_name.clone(),
        });
        session.sequence_editor.preview = true;
        session.sequence_editing = None;
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            )),
            ..Default::default()
        };
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::sequence_editor::panel_body(ui, &mut world, &mut session);
            });
        });
        full.textures_delta.clear();
        assert!(!session.sequence_editor.preview, "флаг превью сброшен");
        assert!(session.sequence_preview.is_none(), "снимок не ждёт");
        assert!(
            (world.exposure - author_exposure).abs() < 1e-6,
            "мир Play не перезаписан снимком превью: {} != {author_exposure}",
            world.exposure
        );
    }

    /// C4: drag ключа через соседа сохраняет выделение на перетащенном
    /// ключе (а не на переехавшем соседе).
    #[test]
    fn drag_reselect_keeps_moved_key() {
        let key = |t: f32, x: f32| TransformKey {
            t,
            pos: [x, 0.0, 0.0],
            rot: [0.0; 3],
            scale: [1.0; 3],
            ease: SeqEase::Linear,
        };
        let mut asset = SequenceAsset::new_empty("drag");
        asset.tracks = vec![SeqTrack::Transform {
            entity: 7,
            keys: vec![key(0.0, 0.0), key(1.0, 1.0), key(2.0, 2.0)],
        }];
        // Перетаскиваем ключ 1 (t=1, x=1) за соседа 2 (t=2) → 2.5.
        set_key_time(&mut asset.tracks[0], 1, 2.5);
        let mut session = crate::editor::test_session();
        session.sequence_editor.selected_track = Some(0);
        session.sequence_editor.selected_key = Some(1);
        stay_on_key_after_sort(&mut session, &mut asset, 0, 0, 1);
        assert_eq!(
            session.sequence_editor.selected_key,
            Some(2),
            "выделение — на перетащенном ключе"
        );
        let SeqTrack::Transform { keys, .. } = &asset.tracks[0] else {
            panic!("transform");
        };
        assert_eq!(keys[2].pos[0], 1.0, "выбран именно перетащенный ключ");
    }

    /// C4: ⏺ в середине трека выбирает фактический индекс добавленного
    /// ключа, а не первый.
    #[test]
    fn record_key_selects_inserted_key_in_middle() {
        let world = World::from_scene(&crate::scene::SceneData::demo());
        let id = world.instances[0].id;
        let key = |t: f32, x: f32| TransformKey {
            t,
            pos: [x, 0.0, 0.0],
            rot: [0.0; 3],
            scale: [1.0; 3],
            ease: SeqEase::Linear,
        };
        let mut asset = SequenceAsset::new_empty("rec");
        asset.duration = 4.0;
        asset.tracks = vec![SeqTrack::Transform {
            entity: id,
            keys: vec![key(0.0, 0.0), key(2.0, 2.0)],
        }];
        let mut session = crate::editor::test_session();
        session.sequence_editor.selected_track = Some(0);
        session.sequence_editor.playhead = 1.0;
        record_key(
            &world,
            &mut session,
            &mut asset,
            "sequences/record_key.geseq",
            0,
        );
        assert_eq!(
            session.sequence_editor.selected_key,
            Some(1),
            "⏺ выбирает добавленный ключ в середине"
        );
        assert_eq!(key_time(&asset.tracks[0], 1), Some(1.0));
    }

    /// Э8: ⏺ камеры пишет крен позы (decompose матрицы ноды).
    #[test]
    fn record_key_writes_camera_roll() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let m = crate::world::camera_basis_roll(glam::Vec3::new(1.0, 2.0, 3.0), 0.4, -0.2, 0.55);
        world.cameras.push(crate::world::CameraNode {
            tags: Vec::new(),
            id: 200,
            name: "cam".into(),
            parent: None,
            local: m,
            transform: m,
            fov: 50.0,
            near: 0.1,
            far: 100.0,
            projection: crate::scene::CamProjection::Perspective,
            post_stack: Vec::new(),
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            fly: false,
            speed: 6.0,
            sensitivity: 2.2,
            active: false,
            behavior_graph: Vec::new(),
            script_params: std::collections::BTreeMap::new(),
            canvas: None,
        });
        let mut asset = SequenceAsset::new_empty("roll");
        asset.tracks = vec![SeqTrack::Camera {
            entity: 200,
            spline: false,
            keys: Vec::new(),
        }];
        let mut session = crate::editor::test_session();
        session.sequence_editor.selected_track = Some(0);
        session.sequence_editor.playhead = 1.0;
        record_key(&world, &mut session, &mut asset, "sequences/roll.geseq", 0);
        let SeqTrack::Camera { keys, .. } = &asset.tracks[0] else {
            panic!("camera");
        };
        assert_eq!(keys.len(), 1);
        assert!(
            (keys[0].roll - 0.55).abs() < 1e-4,
            "⏺ пишет крен: {}",
            keys[0].roll
        );
        assert!(
            (keys[0].yaw - 0.4).abs() < 1e-4,
            "yaw позы: {}",
            keys[0].yaw
        );
    }

    /// D5: при равном t (допуск 1e-6) ближайший к hint индекс, а не первый.
    #[test]
    fn key_index_at_time_prefers_hint_on_equal_times() {
        let key = |t: f32, x: f32| TransformKey {
            t,
            pos: [x, 0.0, 0.0],
            rot: [0.0; 3],
            scale: [1.0; 3],
            ease: SeqEase::Linear,
        };
        let mut asset = SequenceAsset::new_empty("tie");
        asset.tracks = vec![SeqTrack::Transform {
            entity: 7,
            keys: vec![key(0.0, 0.0), key(1.0, 1.0), key(1.0, 2.0), key(2.0, 3.0)],
        }];
        assert_eq!(
            key_index_at_time(&asset.tracks[0], 1.0, Some(1)),
            Some(1),
            "hint=1 — остаёмся на первом из равных"
        );
        assert_eq!(
            key_index_at_time(&asset.tracks[0], 1.0, Some(2)),
            Some(2),
            "hint=2 — остаёмся на втором из равных"
        );
        assert_eq!(
            key_index_at_time(&asset.tracks[0], 1.0, None),
            Some(1),
            "без hint — первый из равных"
        );
    }

    /// D2: запись с id несуществующих сущностей не создаёт трек; чужие
    /// Camera/Transform-треки отбрасываются, существующие — добавляются.
    #[test]
    fn merge_record_skips_stale_ids() {
        let world = World::from_scene(&crate::scene::SceneData::demo());
        let live = world.instances[0].id;
        let tkey = |t: f32| TransformKey {
            t,
            pos: [0.0; 3],
            rot: [0.0; 3],
            scale: [1.0; 3],
            ease: SeqEase::Linear,
        };
        let mut asset = SequenceAsset::new_empty("stale");
        let mut session = crate::editor::test_session();
        let before = asset.to_geseq_string().unwrap();
        merge_record(
            &world,
            &mut session,
            &mut asset,
            "sequences/stale.geseq",
            0,
            vec![
                SeqTrack::Transform {
                    entity: 999_999,
                    keys: vec![tkey(1.0)],
                },
                SeqTrack::Camera {
                    entity: 999_999,
                    spline: false,
                    keys: vec![CameraKey {
                        t: 1.0,
                        pos: [0.0; 3],
                        yaw: 0.0,
                        pitch: 0.0,
                        roll: 0.0,
                        fov: None,
                        look_at: 0,
                        ease: SeqEase::Linear,
                    }],
                },
                SeqTrack::Transform {
                    entity: live,
                    keys: vec![tkey(2.0)],
                },
            ],
        );
        assert_eq!(asset.tracks.len(), 1, "добавлен только живой трек");
        assert!(
            matches!(&asset.tracks[0], SeqTrack::Transform { entity, .. } if *entity == live),
            "трек — по существующему id"
        );
        assert_eq!(session.undo.len(), 1, "одна undo-команда на запись");
        assert_ne!(asset.to_geseq_string().unwrap(), before);

        // Только чужие id → ассет и undo не меняются.
        let mut asset2 = SequenceAsset::new_empty("stale2");
        let mut session2 = crate::editor::test_session();
        let before2 = asset2.to_geseq_string().unwrap();
        merge_record(
            &world,
            &mut session2,
            &mut asset2,
            "sequences/stale2.geseq",
            0,
            vec![SeqTrack::Transform {
                entity: 999_999,
                keys: vec![tkey(1.0)],
            }],
        );
        assert!(asset2.tracks.is_empty(), "чужой трек не добавлен");
        assert_eq!(asset2.to_geseq_string().unwrap(), before2);
        assert_eq!(session2.undo.len(), 0, "undo не пушится");
        assert!(
            session2
                .sequence_editor
                .record_note
                .as_deref()
                .is_some_and(|n| n.contains("пропущено")),
            "пропуск отражён в note: {:?}",
            session2.sequence_editor.record_note
        );
    }

    /// B8: после правки t и сортировки выбран тот же ключ, а не чужой.
    #[test]
    fn selected_key_follows_key_after_time_sort() {
        let key = |t: f32, x: f32| TransformKey {
            t,
            pos: [x, 0.0, 0.0],
            rot: [0.0; 3],
            scale: [1.0; 3],
            ease: SeqEase::Linear,
        };
        let mut asset = SequenceAsset::new_empty("t");
        asset.tracks = vec![SeqTrack::Transform {
            entity: 7,
            keys: vec![key(0.0, 0.0), key(1.0, 1.0), key(2.0, 2.0)],
        }];
        // Инспектор выбран ключ 2 (t=2), правит t → 0.5 и сортирует.
        set_key_time(&mut asset.tracks[0], 2, 0.5);
        asset.sort_keys();
        let idx = key_index_at_time(&asset.tracks[0], 0.5, None).expect("ключ найден");
        assert_eq!(idx, 1, "t=0.5 встаёт между 0 и 1");
        let SeqTrack::Transform { keys, .. } = &asset.tracks[0] else {
            panic!("transform");
        };
        assert_eq!(keys[idx].pos[0], 2.0, "выбран тот же ключ, а не сосед");
    }

    /// B8: вставка в середину возвращает фактический индекс, а не 0.
    #[test]
    fn insert_default_key_selects_inserted_index() {
        let world = World::from_scene(&crate::scene::SceneData::demo());
        let id = world.instances[0].id;
        let key = |t: f32, x: f32| TransformKey {
            t,
            pos: [x, 0.0, 0.0],
            rot: [0.0; 3],
            scale: [1.0; 3],
            ease: SeqEase::Linear,
        };
        let mut track = SeqTrack::Transform {
            entity: id,
            keys: vec![key(0.0, 0.0), key(2.0, 2.0)],
        };
        let idx = insert_default_key(&world, &mut track, 1.0).expect("ключ вставлен");
        assert_eq!(idx, 1, "вставка в середину — фактический индекс");
        assert_eq!(key_time(&track, 0), Some(0.0));
        assert_eq!(key_time(&track, 1), Some(1.0));
        assert_eq!(key_time(&track, 2), Some(2.0));
    }

    // ─── Тейки панели (Э9) ───────────────────────────────────────────────

    fn multi_take_asset(root_entity: u64) -> SequenceAsset {
        let mut a = SequenceAsset::new_empty("multi");
        a.duration = 2.0;
        a.tracks = vec![SeqTrack::Transform {
            entity: root_entity,
            keys: Vec::new(),
        }];
        a.takes = vec![SeqTake {
            name: "Дубль".into(),
            duration: 5.0,
            tracks: vec![SeqTrack::Property {
                entity: 0,
                path: "fog.density".into(),
                keys: Vec::new(),
            }],
        }];
        a
    }

    /// Панель правит выбранный тейк, а не корневой: ⏺ кладёт ключ в тейк,
    /// undo возвращает черновик к состоянию до правки.
    #[test]
    fn panel_edits_selected_take_and_undo_restores() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let rel = "sequences/take_undo.geseq".to_string();
        world.sequence_ref = Some(crate::scene::GesRef {
            uid: 0,
            path: rel.clone(),
        });
        let mut asset = multi_take_asset(world.instances[0].id);
        let before = asset.to_geseq_string().unwrap();
        let mut session = crate::editor::test_session();
        session.sequence_editing = Some(rel.clone());
        session.sequence_draft_rel = Some(rel.clone());
        session.sequence_draft = Some(asset.clone());
        session.sequence_saved_text = Some(before.clone());
        session.sequence_editor.take = 1;
        session.sequence_editor.selected_track = Some(0);
        session.sequence_editor.playhead = 1.0;

        record_key(&world, &mut session, &mut asset, &rel, 1);
        assert_eq!(key_count(&asset.tracks[0]), 0, "корневой тейк не тронут");
        let take = asset.take_tracks(1);
        assert_eq!(take.len(), 1);
        assert_eq!(key_count(&take[0]), 1, "⏺ пишет в выбранный тейк");
        assert_eq!(session.undo.len(), 1);

        session.undo(&mut world);
        let draft = session.sequence_draft.as_ref().expect("черновик");
        let take = draft.take_tracks(1);
        assert_eq!(take.len(), 1);
        assert_eq!(key_count(&take[0]), 0, "undo вернул тейк к before");
        session.redo(&mut world);
        let draft = session.sequence_draft.as_ref().expect("черновик");
        assert_eq!(key_count(&draft.take_tracks(1)[0]), 1, "redo вернул ключ");
    }

    /// Панель показывает список последовательностей сцены (активная/
    /// открытая) и тейки открытого файла — в доке и плавающем окне.
    #[test]
    fn panel_shows_scene_sequence_list_and_selected_take() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let open_rel = "sequences/open.geseq";
        world.sequence_refs = vec![
            crate::scene::GesRef {
                uid: 0,
                path: "sequences/other.geseq".into(),
            },
            crate::scene::GesRef {
                uid: 0,
                path: open_rel.into(),
            },
        ];
        world.sequence_active = 0;
        world.sequence_takes = vec![0, 1];
        world.sequence_ref = Some(world.sequence_refs[0].clone());
        let mut session = crate::editor::test_session();
        session.sequence_open = true;
        session.sequence_editing = Some(open_rel.into());
        session.sequence_draft_rel = Some(open_rel.into());
        session.sequence_draft = Some(multi_take_asset(world.instances[0].id));
        session.sequence_saved_text = session
            .sequence_draft
            .as_ref()
            .and_then(|a| a.to_geseq_string().ok());
        session.sequence_editor.take = 1;
        let ctx = egui::Context::default();
        let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                )),
                ..Default::default()
            };
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::sequence_editor::docked_ui(ui, world, session);
                    crate::sequence_editor::float_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        let _ = run(&mut session, &mut world);
        let floating = run(&mut session, &mut world);
        session.sequence_docked = true;
        let _ = run(&mut session, &mut world);
        let docked = run(&mut session, &mut world);
        for needle in [
            "Сцена:",
            "sequences/other.geseq · активна",
            "sequences/open.geseq · открыта · тейк 2",
            "Снять",
            "Тейк:",
            "Дубль",
            // Тейк 1: его property-трек виден, корневой transform — нет.
            "Сцена · fog.density",
        ] {
            assert!(
                floating.iter().any(|t| t.contains(needle)),
                "плавающее окно: «{needle}» пропало: {floating:?}"
            );
            assert!(
                docked.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропала: {docked:?}"
            );
        }
        assert!(
            !docked.iter().any(|t| t.contains("Объект ·")),
            "панель показывает треки выбранного тейка, а не корня: {docked:?}"
        );
    }

    // ─── Дефекты панели/undo (Э12) ───────────────────────────────────────

    fn key(t: f32, x: f32) -> TransformKey {
        TransformKey {
            t,
            pos: [x, 0.0, 0.0],
            rot: [0.0; 3],
            scale: [1.0; 3],
            ease: SeqEase::Linear,
        }
    }

    /// E2-1: смена тейка при активном превью возвращает авторский мир и
    /// продолжает превью на новом тейке (трансформ/exposure старого не
    /// остаются).
    #[test]
    fn preview_take_switch_restores_authoring_world() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let id = world.instances[0].id;
        let rel = "sequences/switch.geseq".to_string();
        world.sequence_ref = Some(crate::scene::GesRef {
            uid: 0,
            path: rel.clone(),
        });
        world.sequence_refs = vec![world.sequence_ref.clone().unwrap()];
        let mut asset = SequenceAsset::new_empty("switch");
        asset.duration = 2.0;
        asset.tracks = vec![
            SeqTrack::Transform {
                entity: id,
                keys: vec![key(0.0, 5.0), key(2.0, 5.0)],
            },
            SeqTrack::Property {
                entity: 0,
                path: "post.exposure".into(),
                keys: vec![PropertyKey {
                    t: 0.0,
                    value: SeqValue::F32(2.0),
                    ease: SeqEase::Linear,
                }],
            },
        ];
        asset.takes = vec![SeqTake {
            name: "b".into(),
            duration: 2.0,
            tracks: Vec::new(),
        }];
        world.sequence_asset = Some(asset.clone());
        let author_pos = world.world_transform_of(id).unwrap().w_axis.x;
        let author_exposure = world.exposure;
        let mut session = crate::editor::test_session();
        session.sequence_editor.playhead = 1.0;
        start_preview(&mut world, &mut session, &asset, 0);
        world.sequence_apply_asset(&asset, 0, 1.0);
        assert!(
            (world.world_transform_of(id).unwrap().w_axis.x - 5.0).abs() < 1e-4,
            "превью тейка 0 двигает объект"
        );
        assert!((world.exposure - 2.0).abs() < 1e-4, "превью пишет exposure");

        switch_take(&mut world, &mut session, &mut asset, &rel, 1);
        assert!(session.sequence_editor.preview, "превью продолжается");
        assert_eq!(session.sequence_editor.take, 1);
        assert_eq!(world.sequence_take, 1, "активный тейк сцены — 1");
        assert!(
            (world.world_transform_of(id).unwrap().w_axis.x - author_pos).abs() < 1e-4,
            "трансформ старого тейка не остался"
        );
        assert!(
            (world.exposure - author_exposure).abs() < 1e-4,
            "exposure старого тейка не остался"
        );
        stop_preview(&mut world, &mut session);
    }

    /// E2-2: «＋ тейк» становится активным тейком сцены, переживает
    /// сохранение/перечитывание, Play/seek играет именно его.
    #[test]
    fn new_take_becomes_active_and_play_uses_it() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let id = world.instances[0].id;
        let rel = "sequences/new_take.geseq";
        world.sequence_ref = Some(crate::scene::GesRef {
            uid: 0,
            path: rel.to_string(),
        });
        world.sequence_refs = vec![world.sequence_ref.clone().unwrap()];
        let mut asset = SequenceAsset::new_empty("a");
        asset.duration = 2.0;
        world.sequence_asset = Some(asset.clone());
        let mut session = crate::editor::test_session();
        session.sequence_draft_rel = Some(rel.to_string());
        let idx = add_take(&mut session, &mut asset, rel, 0);
        assert_eq!(idx, 1, "новый тейк — индекс 1");
        asset.takes[0].tracks.push(SeqTrack::Transform {
            entity: id,
            keys: vec![key(0.0, 7.0), key(2.0, 7.0)],
        });
        switch_take(&mut world, &mut session, &mut asset, rel, idx);
        assert_eq!(session.sequence_editor.take, 1);
        assert_eq!(world.sequence_take, 1, "новый тейк активен в мире");
        assert_eq!(world.sequence_asset().unwrap().take_count(), 2);

        // «Сохранить» → мир перечитал ассет и снова ставит выбранный тейк.
        sync_active_take_after_reload(&mut world, &mut session);
        assert_eq!(world.sequence_take, 1);
        // Play/seek идёт по активному тейку.
        world.sequence_seek(1.0);
        assert!(
            (world.world_transform_of(id).unwrap().w_axis.x - 7.0).abs() < 1e-4,
            "seek применяет трек тейка 1"
        );
    }

    /// E3-4: сохранение активной `.geseq` пачкает сцену только при реальной
    /// смене тейка (обычный Ctrl+S — не правка сцены).
    /// Композиция: выбор тейка неактивного файла сцены сохраняется в его
    /// слоте, активный тейк другого файла не меняется.
    #[test]
    fn non_active_scene_file_keeps_own_take() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.sequence_refs = vec![
            crate::scene::GesRef {
                uid: 0,
                path: "sequences/a.geseq".into(),
            },
            crate::scene::GesRef {
                uid: 0,
                path: "sequences/b.geseq".into(),
            },
        ];
        world.sequence_takes = vec![0, 0];
        world.sequence_active = 1;
        world.sequence_ref = Some(world.sequence_refs[1].clone());
        // Слой неактивного файла на диске — с одним тейком; черновик ниже
        // добавляет второй, и выбор должен пройти, а не клампиться слоем.
        world.sequence_layers = vec![crate::world::sequence::SequenceLayer {
            rel: "sequences/a.geseq".into(),
            take: 0,
            asset: SequenceAsset::new_empty("a"),
        }];
        let mut session = crate::editor::test_session();
        let mut asset = multi_take_asset(world.instances[0].id);
        switch_take(&mut world, &mut session, &mut asset, "sequences/a.geseq", 1);
        assert_eq!(
            world.sequence_take_for_rel("sequences/a.geseq"),
            Some(1),
            "тейк неактивного файла запомнен"
        );
        assert_eq!(
            world.sequence_layers[0].take, 1,
            "слой переключен на новый тейк"
        );
        assert_eq!(world.sequence_take, 0, "тейк активного B не тронут");
        assert_eq!(session.sequence_editor.take, 1);
    }

    #[test]
    fn sync_active_take_marks_dirty_only_on_change() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut asset = SequenceAsset::new_empty("takes");
        asset.takes = vec![SeqTake {
            name: "b".into(),
            duration: 2.0,
            tracks: Vec::new(),
        }];
        world.sequence_asset = Some(asset);
        world.sequence_take = 0;
        let mut session = crate::editor::test_session();
        session.sequence_editor.take = 0;
        assert!(!session.is_dirty(), "новая сессия чистая");
        sync_active_take_after_reload(&mut world, &mut session);
        assert_eq!(world.sequence_take, 0);
        assert!(!session.is_dirty(), "тейк не менялся — сцена не пачкается");
        session.sequence_editor.take = 1;
        sync_active_take_after_reload(&mut world, &mut session);
        assert_eq!(world.sequence_take, 1);
        assert!(session.is_dirty(), "выбор другого тейка пачкает сцену");
    }

    /// E2-3: активация другого файла не переписывает тейк открытого.
    #[test]
    fn activating_other_sequence_keeps_open_take() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let a = crate::scene::GesRef {
            uid: 0,
            path: "sequences/a.geseq".into(),
        };
        let b = crate::scene::GesRef {
            uid: 0,
            path: "sequences/b.geseq".into(),
        };
        world.sequence_refs = vec![a.clone(), b.clone()];
        world.sequence_active = 1;
        world.sequence_ref = Some(b.clone());
        world.sequence_rel = Some("sequences/b.geseq".into());
        world.sequence_take = 0;
        let mut session = crate::editor::test_session();
        session.sequence_draft_rel = Some("sequences/b.geseq".into());
        session.sequence_editor.take = 0;
        // A активируется с active_take=2 (как после set_active_sequence).
        world.sequence_active = 0;
        world.sequence_ref = Some(a.clone());
        world.sequence_rel = Some("sequences/a.geseq".into());
        world.sequence_take = 2;
        sync_take_if_open_active(&world, &mut session);
        assert_eq!(
            session.sequence_editor.take, 0,
            "тейк открытого B не тронут"
        );
        // Открыт сам активный файл — синхронизация работает.
        session.sequence_draft_rel = Some("sequences/a.geseq".into());
        sync_take_if_open_active(&world, &mut session);
        assert_eq!(session.sequence_editor.take, 2);
    }

    /// E2-4: «＋ трек» и удаление трека — откатываемые команды; выделение
    /// после удаления клампится.
    #[test]
    fn add_and_delete_track_undo() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let rel = "sequences/tracks.geseq";
        let mut asset = SequenceAsset::new_empty("tracks");
        let mut session = crate::editor::test_session();
        session.sequence_draft_rel = Some(rel.to_string());
        session.sequence_draft = Some(asset.clone());
        push_track(
            &mut session,
            &mut asset,
            rel,
            0,
            SeqTrack::Transform {
                entity: 7,
                keys: vec![key(0.0, 1.0)],
            },
        );
        assert_eq!(asset.tracks.len(), 1);
        assert_eq!(session.undo.len(), 1, "добавление — одна команда");
        session.undo(&mut world);
        assert_eq!(
            session.sequence_draft.as_ref().unwrap().tracks.len(),
            0,
            "undo убирает добавленный трек"
        );
        session.redo(&mut world);
        assert_eq!(session.sequence_draft.as_ref().unwrap().tracks.len(), 1);

        session.sequence_editor.selected_track = Some(0);
        session.sequence_editor.selected_key = Some(0);
        remove_track_with_undo(&mut session, &mut asset, rel, 0, 0);
        assert_eq!(asset.tracks.len(), 0);
        assert_eq!(session.sequence_editor.selected_track, None);
        assert_eq!(session.sequence_editor.selected_key, None);
        session.undo(&mut world);
        assert_eq!(
            session.sequence_draft.as_ref().unwrap().tracks.len(),
            1,
            "undo возвращает удалённый трек"
        );
        session.redo(&mut world);
        assert_eq!(
            session.sequence_draft.as_ref().unwrap().tracks.len(),
            0,
            "redo снова удаляет трек"
        );
    }

    /// E2-5: id жеста зависит от трека/ключа/поля — правки разных ключей
    /// не склеиваются, один Ctrl+Z откатывает только вторую.
    #[test]
    fn inspector_gesture_undoes_only_last_key() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let rel = "sequences/inspector.geseq";
        let mut asset = SequenceAsset::new_empty("inspector");
        asset.tracks = vec![SeqTrack::Transform {
            entity: 7,
            keys: vec![key(0.0, 0.0), key(1.0, 1.0)],
        }];
        let mut session = crate::editor::test_session();
        session.sequence_draft_rel = Some(rel.to_string());
        session.sequence_draft = Some(asset.clone());

        let t0 = asset.to_geseq_string().unwrap();
        let SeqTrack::Transform { keys, .. } = &mut asset.tracks[0] else {
            panic!("transform");
        };
        keys[0].pos[0] = 5.0;
        let t1 = asset.to_geseq_string().unwrap();
        let g1 = session.sequence_editor.gesture_for(key_control(0, 0, 20));
        session.push_sequence(rel.to_string(), g1, t0, t1.clone());

        let SeqTrack::Transform { keys, .. } = &mut asset.tracks[0] else {
            panic!("transform");
        };
        keys[1].pos[0] = 6.0;
        let t2 = asset.to_geseq_string().unwrap();
        let g2 = session.sequence_editor.gesture_for(key_control(0, 1, 20));
        assert_ne!(g1, g2, "разные ключи — разные жесты");
        session.push_sequence(rel.to_string(), g2, t1, t2);
        assert_eq!(session.undo.len(), 2, "правки не слиплись");

        session.undo(&mut world);
        let draft = session.sequence_draft.as_ref().unwrap();
        let SeqTrack::Transform { keys, .. } = &draft.tracks[0] else {
            panic!("transform");
        };
        assert_eq!(keys[0].pos[0], 5.0, "первая правка осталась");
        assert_eq!(keys[1].pos[0], 1.0, "вторая правка откатилась");
        // После внешней замены черновика жест разорван: новая правка не должна
        // склеиться с командой, которая уже участвует в undo/redo-истории.
        let g2b = session.sequence_editor.gesture_for(key_control(0, 1, 20));
        assert_ne!(g2, g2b);
    }

    /// E3-2: в Play кат/«Камера (активная)» берут камеру Play, а не
    /// `view_camera`; вне Play — наоборот.
    #[test]
    fn cut_keys_prefer_play_camera_while_playing() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let m = crate::world::camera_basis_roll(glam::Vec3::new(1.0, 2.0, 3.0), 0.0, 0.0, 0.0);
        let cam = |id: u64, active: bool| crate::world::CameraNode {
            tags: Vec::new(),
            id,
            name: format!("cam {id}"),
            parent: None,
            local: m,
            transform: m,
            fov: 50.0,
            near: 0.1,
            far: 100.0,
            projection: crate::scene::CamProjection::Perspective,
            post_stack: Vec::new(),
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            fly: false,
            speed: 6.0,
            sensitivity: 2.2,
            active,
            behavior_graph: Vec::new(),
            script_params: std::collections::BTreeMap::new(),
            canvas: None,
        };
        world.cameras.push(cam(200, false));
        world.cameras.push(cam(201, true));
        world.view_camera = Some(200);
        assert_eq!(
            editor_camera_id(&world),
            Some(200),
            "вне Play — вид редактора"
        );
        world.playing = true;
        assert_eq!(editor_camera_id(&world), Some(201), "в Play — камера Play");
        world.playing = false;
        assert_eq!(
            editor_camera_id(&world),
            Some(200),
            "после Play — снова вид"
        );
    }

    /// E2-6: кат/«Камера (активная)» берут `view_camera`, а не первую
    /// камеру Play.
    #[test]
    fn cut_keys_prefer_view_camera() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let m = crate::world::camera_basis_roll(glam::Vec3::new(1.0, 2.0, 3.0), 0.0, 0.0, 0.0);
        world.cameras.push(crate::world::CameraNode {
            tags: Vec::new(),
            id: 200,
            name: "cam B".into(),
            parent: None,
            local: m,
            transform: m,
            fov: 50.0,
            near: 0.1,
            far: 100.0,
            projection: crate::scene::CamProjection::Perspective,
            post_stack: Vec::new(),
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            fly: false,
            speed: 6.0,
            sensitivity: 2.2,
            active: false,
            behavior_graph: Vec::new(),
            script_params: std::collections::BTreeMap::new(),
            canvas: None,
        });
        world.view_camera = Some(200);
        assert_eq!(editor_camera_id(&world), Some(200));

        let mut asset = SequenceAsset::new_empty("cut");
        asset.tracks = vec![SeqTrack::CameraCut { keys: Vec::new() }];
        let mut session = crate::editor::test_session();
        session.sequence_editor.selected_track = Some(0);
        record_key(&world, &mut session, &mut asset, "sequences/cut.geseq", 0);
        let SeqTrack::CameraCut { keys } = &asset.tracks[0] else {
            panic!("cut");
        };
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].camera, 200, "⏺ ката берёт view_camera");

        let mut track = SeqTrack::CameraCut { keys: Vec::new() };
        insert_default_key(&world, &mut track, 1.0).expect("кат вставлен");
        let SeqTrack::CameraCut { keys } = &track else {
            panic!("cut");
        };
        assert_eq!(keys[0].camera, 200, "двойной клик берёт view_camera");
    }
}
