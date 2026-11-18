//! UiRuntime: документ + шрифты + атлас + ввод → кадр для render-пасса.
//! Живёт на стороне мира (main thread); GPU ничего не знает о модели.

use crate::atlas::{Atlas, AtlasKey};
use crate::batch::{BatchBuilder, RenderFrame};
use crate::layout::{layout, LayoutResult, UiRect};
use crate::model::*;
use crate::text::CosmicFonts;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

/// Событие UI для шины .geb (app маппит в BgEvent EV_UI_*).
#[derive(Clone, Debug, PartialEq)]
pub struct UiEvent {
    pub kind: UiEventKind,
    /// Имя элемента-источника (уникально в документе).
    pub path: String,
    /// Значение-смысловка (текст кнопки и т.п.).
    pub value: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiEventKind {
    /// Указатель вошёл на интерактивный элемент.
    Hover,
    /// Отпускание ЛКМ над тем же элементом, что и нажатие.
    Click,
    /// Значение виджета изменилось (CheckBox — тогл, Slider — конец drag/
    /// клавиатурный шаг): value — "true"/"false" или число строкой.
    Change,
    /// Событие по оси анимации (Этап 4.6): path — имя события,
    /// value — имя анимации.
    AnimEvent,
}

/// Типизированное значение свойства (app конвертирует BgValue ↔ UiValue).
#[derive(Clone, Debug, PartialEq)]
pub enum UiValue {
    F32(f32),
    Bool(bool),
    Str(String),
    Color([f32; 4]),
}

/// Клавиши навигации фокусом (Этап 4.4). Хост маппит физические клавиши/
/// геймпад-кнопки на этот enum; ядро не знает раскладок.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiNavKey {
    Tab,
    BackTab,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Enter,
    Space,
}

pub struct UiRuntime {
    doc: UiDocument,
    fonts: CosmicFonts,
    atlas: Atlas,
    vp: [f32; 2],
    laid: Option<LayoutResult>,
    hover: Option<usize>,
    pressed: Option<usize>,
    /// Активный drag Slider'а (индекс элемента) — движение мыши пишет value.
    drag: Option<usize>,
    /// Фокус клавиатурной навигации (Этап 4.4) — индекс кнопки; мышь его
    /// снимает (движение указателя) — hover важнее фокуса.
    focus: Option<usize>,
    events: Vec<UiEvent>,
    /// Играющие UI-анимации (Этап 4.3): индекс в doc.animations + время.
    active_anims: Vec<ActiveAnim>,
    /// Повторяющиеся диагностические предупреждения — один раз.
    warned: HashMap<&'static str, bool>,
    /// Кадр изменился с прошлого bake (Этап 4.11): мутации (свойства,
    /// ввод, анимации, invalidate) ставят; bake сбрасывает. Пасс при
    /// changed=false пропускает upload и Clear.
    dirty: bool,
}

struct ActiveAnim {
    anim: usize,
    time: f32,
}

impl UiRuntime {
    /// Размер атласа по умолчанию (сторона квадрата, px).
    pub const ATLAS_SIZE: u32 = 2048;

    pub fn new(doc: UiDocument, fonts: CosmicFonts) -> Self {
        Self {
            doc,
            fonts,
            atlas: Atlas::new(Self::ATLAS_SIZE),
            vp: [0.0; 2],
            laid: None,
            hover: None,
            pressed: None,
            drag: None,
            focus: None,
            events: Vec::new(),
            active_anims: Vec::new(),
            warned: HashMap::new(),
            dirty: true,
        }
    }

    pub fn doc(&self) -> &UiDocument {
        &self.doc
    }

    /// Мутабельный доступ к документу (панель-дизайнер). После правок
    /// зови [`Self::invalidate`], иначе раскладка останется старой.
    pub fn doc_mut(&mut self) -> &mut UiDocument {
        &mut self.doc
    }

    /// Сброс раскладки (после правок документа в обход set_property).
    pub fn invalidate(&mut self) {
        self.laid = None;
        self.dirty = true;
    }

    /// Rect элемента после раскладки (None — нет/не раскладывался).
    pub fn layout_rect(&mut self, idx: usize) -> Option<UiRect> {
        self.ensure_layout();
        self.laid.as_ref()?.rects.get(idx).map(|l| l.rect)
    }

    /// Верхний видимый элемент под точкой (любой, не только Button) —
    /// выделение в дизайнере. z = порядок в векторе (поздние выше).
    pub fn element_at(&mut self, p: [f32; 2]) -> Option<usize> {
        self.ensure_layout();
        let laid = self.laid.as_ref()?;
        for i in (0..self.doc.elements.len()).rev() {
            let e = &self.doc.elements[i];
            if !e.visible || !laid.rects[i].rect.contains(p) {
                continue;
            }
            if self.clip_chain_allows(laid, i, p) {
                return Some(i);
            }
        }
        None
    }

    pub fn fonts_mut(&mut self) -> &mut CosmicFonts {
        &mut self.fonts
    }

    /// Атлас (CPU-образ — растеризатор канваса дизайнера).
    pub fn atlas(&self) -> &Atlas {
        &self.atlas
    }

    /// Мутабельный доступ к атласу: app грузит картинки Image/NineSlice
    /// (Этап 4.7) после rebuild_ui.
    pub fn atlas_mut(&mut self) -> &mut Atlas {
        &mut self.atlas
    }

    pub fn set_viewport(&mut self, vp: [f32; 2]) {
        if self.vp != vp {
            self.vp = vp;
            self.laid = None;
            self.dirty = true;
        }
    }

    /// Ввод: движение указателя. Координаты — px, y вниз (оконные).
    pub fn on_mouse_move(&mut self, x: f32, y: f32) {
        self.dirty = true;
        self.ensure_layout();
        if let Some(i) = self.drag {
            self.slider_drag_to(i, x);
        }
        let hit = self.hit([x, y]);
        if hit != self.hover {
            self.hover = hit;
            // Мышь важнее клавиатурного фокуса: указатель ушёл с кнопки —
            // фокус снимается (иначе две кнопки подсвечены).
            if hit.is_some() {
                self.focus = None;
            }
            if let Some(i) = hit {
                self.events.push(UiEvent {
                    kind: UiEventKind::Hover,
                    path: self.doc.elements[i].name.clone(),
                    value: None,
                });
            }
        }
    }

    /// Ввод: кнопка мыши (button 0 = ЛКМ; остальные Этап 1 игнорирует).
    pub fn on_mouse_button(&mut self, button: u8, down: bool, x: f32, y: f32) {
        self.dirty = true;
        if button != 0 {
            return;
        }
        self.ensure_layout();
        if down {
            self.pressed = self.hit([x, y]);
            // Slider захватывает drag: value следует за указателем уже
            // с нажатия (клик по треку прыгает к курсору).
            if let Some(i) = self.pressed {
                if has_slider(&self.doc.elements[i]) {
                    self.drag = Some(i);
                    self.slider_drag_to(i, x);
                }
            }
        } else {
            if let Some(i) = self.drag.take() {
                self.slider_drag_to(i, x);
                if let Some(v) = slider_value_string(&self.doc.elements[i]) {
                    self.events.push(UiEvent {
                        kind: UiEventKind::Change,
                        path: self.doc.elements[i].name.clone(),
                        value: Some(v),
                    });
                }
            }
            let released_on = self.hit([x, y]);
            if released_on.is_some() && released_on == self.pressed {
                let i = released_on.unwrap();
                // CheckBox тоглится до Click: Change уходит раньше клика.
                self.toggle_checkbox(i);
                self.events.push(UiEvent {
                    kind: UiEventKind::Click,
                    path: self.doc.elements[i].name.clone(),
                    value: click_label(&self.doc.elements[i]),
                });
            }
            self.pressed = None;
        }
    }

    /// Тогл CheckBox (мышь/клавиатура): flipped checked + Change.
    fn toggle_checkbox(&mut self, i: usize) {
        let el = &mut self.doc.elements[i];
        let mut fired = false;
        for c in el.components.iter_mut() {
            if let Component::CheckBox(cb) = c {
                cb.checked = !cb.checked;
                fired = true;
            }
        }
        if fired {
            let checked = matches!(
                self.doc.elements[i]
                    .components
                    .iter()
                    .find(|c| matches!(c, Component::CheckBox(_))),
                Some(Component::CheckBox(cb)) if cb.checked
            );
            self.events.push(UiEvent {
                kind: UiEventKind::Change,
                path: self.doc.elements[i].name.clone(),
                value: Some(checked.to_string()),
            });
        }
    }

    /// Slider под указателем: value из x с зажимом и квантом step.
    fn slider_drag_to(&mut self, i: usize, x: f32) {
        let rect = match self.laid.as_ref().and_then(|l| l.rects.get(i)) {
            Some(l) => l.rect,
            None => return,
        };
        let el = &mut self.doc.elements[i];
        for c in el.components.iter_mut() {
            if let Component::Slider(s) = c {
                let t = if rect.w > 0.0 {
                    ((x - rect.x) / rect.w).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                s.value = slider_quantize(s, s.min + t * (s.max - s.min));
            }
        }
        self.dirty = true;
    }

    /// Клавиатурный шаг Slider'а под фокусом (стрелки). true — съедено.
    fn nudge_focused_slider(&mut self, dir: f32) -> bool {
        let Some(i) = self.focus else {
            return false;
        };
        let el = &mut self.doc.elements[i];
        let mut done = false;
        for c in el.components.iter_mut() {
            if let Component::Slider(s) = c {
                let (lo, hi) = slider_range(s);
                let dv = if s.step > 0.0 {
                    s.step
                } else {
                    (hi - lo) * 0.01
                };
                s.value = slider_quantize(s, s.value + dir * dv);
                done = true;
            }
        }
        if done {
            if let Some(v) = slider_value_string(&self.doc.elements[i]) {
                self.events.push(UiEvent {
                    kind: UiEventKind::Change,
                    path: self.doc.elements[i].name.clone(),
                    value: Some(v),
                });
            }
            self.dirty = true;
        }
        done
    }

    /// Клавиатурная навигация фокусом (Этап 4.4; основа геймпад-навигации):
    /// Tab/стрелки двигают фокус по видимым интерактивным элементам (порядок
    /// вектора = порядок табуляции), Enter/Space активируют (Click; CheckBox
    /// дополнительно тоглится и шлёт Change), стрелки на сфокусированном
    /// Slider'е шагают значение вместо перехода фокуса. Мышь сохраняет
    /// приоритет: движение указателя снимает фокус. Возвращает true, если
    /// клавиша съедена UI.
    pub fn on_key(&mut self, key: UiNavKey) -> bool {
        self.dirty = true;
        self.ensure_layout();
        match key {
            UiNavKey::Tab | UiNavKey::ArrowDown => {
                self.move_focus(1);
                true
            }
            UiNavKey::BackTab | UiNavKey::ArrowUp => {
                self.move_focus(-1);
                true
            }
            UiNavKey::ArrowRight => {
                if !self.nudge_focused_slider(1.0) {
                    self.move_focus(1);
                }
                true
            }
            UiNavKey::ArrowLeft => {
                if !self.nudge_focused_slider(-1.0) {
                    self.move_focus(-1);
                }
                true
            }
            UiNavKey::Enter | UiNavKey::Space => {
                if let Some(i) = self.focus {
                    self.toggle_checkbox(i);
                    self.events.push(UiEvent {
                        kind: UiEventKind::Click,
                        path: self.doc.elements[i].name.clone(),
                        value: click_label(&self.doc.elements[i]),
                    });
                }
                true
            }
        }
    }

    /// Есть ли фокус (кнопка подсвечена клавиатурой) — хост решает,
    /// активировать ли Enter/Space: без фокуса пробел остаётся игре.
    pub fn has_focus(&self) -> bool {
        self.focus.is_some()
    }

    /// Есть ли фокусируемые (Button/CheckBox/Slider) элементы — хост решает,
    /// маршрутизировать ли клавиатуру в UI (в режиме GameAndUi не отбираем
    /// клавиши у игры, если табулировать нечего).
    pub fn has_focusable(&mut self) -> bool {
        self.ensure_layout();
        self.doc
            .elements
            .iter()
            .any(|e| e.visible && is_interactive(e))
    }

    /// Следующая/предыдущая видимая кнопка по порядку документа (цикл).
    fn move_focus(&mut self, dir: isize) {
        let count = self.doc.elements.len();
        if count == 0 {
            return;
        }
        let start = match self.focus {
            Some(i) => i as isize,
            None => {
                // С нуля фокус идёт на первую (dir=1) или последнюю (dir=-1).
                if dir > 0 {
                    -1
                } else {
                    count as isize
                }
            }
        };
        let mut idx = start;
        for _ in 0..count {
            idx = (idx + dir).rem_euclid(count as isize);
            let i = idx as usize;
            let e = &self.doc.elements[i];
            if e.visible && is_interactive(e) {
                self.focus = Some(i);
                return;
            }
        }
    }

    /// Точка над интерактивным элементом? (Маршрутизация ввода app-стороной:
    /// режим Ui поглощает события при попадании.)
    pub fn hit_test(&mut self, x: f32, y: f32) -> bool {
        self.ensure_layout();
        self.hit([x, y]).is_some()
    }

    /// Забрать события кадра (вызывает тик мира до формирования шины).
    pub fn take_events(&mut self) -> Vec<UiEvent> {
        std::mem::take(&mut self.events)
    }

    /// Запустить UI-анимацию по имени (Этап 4.3). Имя — уже в пространстве
    /// документа (у канвасов мега-документа с префиксом `#<id>/`; глобальные
    /// — как есть). Уже играющая — рестарт с нуля. Err — нет анимации.
    pub fn play_anim(&mut self, name: &str) -> Result<(), String> {
        let idx = self
            .doc
            .animations
            .iter()
            .position(|a| a.name == name)
            .ok_or_else(|| format!("анимация UI «{name}» не найдена"))?;
        match self.active_anims.iter_mut().find(|a| a.anim == idx) {
            Some(active) => active.time = 0.0,
            None => self.active_anims.push(ActiveAnim { anim: idx, time: 0.0 }),
        }
        self.dirty = true;
        Ok(())
    }

    /// Остановить играющую анимацию (значения остаются на текущем сэмпле).
    pub fn stop_anim(&mut self, name: &str) {
        if let Some(idx) = self.doc.animations.iter().position(|a| a.name == name) {
            self.active_anims.retain(|a| a.anim != idx);
            self.dirty = true;
        }
    }

    /// Тик UI-анимаций: двигает часы, сэмплирует ключи и пишет свойства;
    /// события по оси (Этап 4.6) пересекшие интервал тика уходят в events
    /// (UiEventKind::AnimEvent, path = имя события, value = имя анимации).
    /// Режимы (Этап 4.5): once — снятие с активных по концу; loop — часы
    /// по модулю duration; ping_pong — треугольная волна туда-обратно.
    pub fn tick_anims(&mut self, dt: f32) {
        if self.active_anims.is_empty() {
            return;
        }
        self.dirty = true;
        let running = std::mem::take(&mut self.active_anims);
        for mut active in running {
            let t0 = active.time;
            active.time += dt;
            let t1 = active.time;
            let (name, duration, tracks, mode, anim_events) = {
                let a = &self.doc.animations[active.anim];
                (
                    a.name.clone(),
                    a.duration,
                    a.tracks.clone(),
                    a.mode,
                    a.events.clone(),
                )
            };
            // Фаза сэмпла: t ∈ [0, duration] (для ping_pong — в обратную сторону).
            let dur = duration.max(1e-6);
            let sample_t = match mode {
                AnimPlayMode::Once => active.time.min(dur),
                AnimPlayMode::Loop => active.time.rem_euclid(dur),
                AnimPlayMode::PingPong => {
                    let cycle = active.time.rem_euclid(dur * 2.0);
                    if cycle <= dur {
                        cycle
                    } else {
                        dur * 2.0 - cycle
                    }
                }
            };
            for track in &tracks {
                let Some(value) = sample_track(track, sample_t) else {
                    continue;
                };
                if let Err(e) = self.set_property(&track.path, value) {
                    self.warn_once("anim-track", &format!("анимация «{name}»: {e}"));
                }
            }
            for ev in &anim_events {
                if anim_event_crossed(ev.t, t0, t1, dur, mode) {
                    self.events.push(UiEvent {
                        kind: UiEventKind::AnimEvent,
                        path: ev.name.clone(),
                        value: Some(name.clone()),
                    });
                }
            }
            let done = active.time >= dur;
            match mode {
                AnimPlayMode::Once => {
                    if !done {
                        self.active_anims.push(active);
                    }
                }
                AnimPlayMode::Loop | AnimPlayMode::PingPong => {
                    // duration <= 0 не завершает циклические режимы (защита
                    // от вырожденного деления — крутимся с минимальной фазой).
                    if duration > 1e-6 || !done {
                        self.active_anims.push(active);
                    }
                }
            }
        }
    }

    /// Установить свойство: путь "элемент.компонент.поле"
    /// (например "health.text.value", "bar.progress_bar.value").
    pub fn set_property(&mut self, path: &str, value: UiValue) -> Result<(), String> {
        let (elem, comp, field) = split_prop(path)?;
        let idx = self
            .doc
            .find(elem)
            .ok_or_else(|| format!("элемент '{elem}' не найден"))?;
        let element = &mut self.doc.elements[idx];
        let mut done = false;
        for c in element.components.iter_mut() {
            done |= set_component_field(c, comp, &field, &value);
            if done {
                break;
            }
        }
        if !done {
            return Err(format!(
                "'{path}': компонент '{comp}' или поле '{field}' не найдены"
            ));
        }
        self.laid = None;
        self.dirty = true;
        Ok(())
    }

    /// Прочитать свойство (путь — как в set_property).
    pub fn get_property(&self, path: &str) -> Result<UiValue, String> {
        let (elem, comp, field) = split_prop(path)?;
        let idx = self
            .doc
            .find(elem)
            .ok_or_else(|| format!("элемент '{elem}' не найден"))?;
        let element = &self.doc.elements[idx];
        for c in element.components.iter() {
            if let Some(v) = get_component_field(c, comp, &field) {
                return Ok(v);
            }
        }
        Err(format!("'{path}': компонент/поле не найдены"))
    }

    /// Испечь кадр (вызывается при extract'е в RenderSnapshot). Раскладка
    /// пересчитывается при необходимости; растеризация глифов — по мере
    /// промахов атласа.
    pub fn bake(&mut self) -> RenderFrame {
        if self.vp[0] <= 0.0 || self.vp[1] <= 0.0 {
            return RenderFrame::default();
        }
        self.ensure_layout();
        let mut builder = BatchBuilder::new();
        let white = self.atlas.white_uv();
        let laid = self.laid.as_ref().unwrap();

        // Обход с корнями; clip-стек из предков.
        fn walk(
            rt: &mut UiRuntime,
            builder: &mut BatchBuilder,
            idxs: &[usize],
            clip: Option<UiRect>,
            white: [f32; 4],
        ) {
            for &i in idxs {
                let el = rt.doc.elements[i].clone();
                if !el.visible {
                    continue;
                }
                let l = rt.laid.as_ref().unwrap().rects[i];
                if l.rect.w <= 0.0 || l.rect.h <= 0.0 {
                    continue;
                }
                let mut clip_now = clip;
                if el
                    .components
                    .iter()
                    .any(|c| matches!(c, Component::ClipRect(_)))
                {
                    clip_now = Some(match clip_now {
                        Some(c) => c.intersect(&l.rect),
                        None => l.rect,
                    });
                }
                for c in &el.components {
                    emit_component(rt, builder, &el, &l, c, clip_now, white);
                }
                let children = rt.laid.as_ref().unwrap().children[i].clone();
                walk(rt, builder, &children, clip_now, white);
            }
        }
        let roots = laid.roots.clone();
        walk(self, &mut builder, &roots, None, white);

        let deltas = self.atlas.take_deltas();
        let mut frame = builder.build(deltas);
        frame.changed = std::mem::replace(&mut self.dirty, false);
        frame
    }

    // ─── внутреннее ────────────────────────────────────────────────────────

    fn ensure_layout(&mut self) {
        if self.laid.is_some() {
            return;
        }
        let doc = &self.doc;
        let fonts = &mut self.fonts;
        let atlas = &self.atlas;
        let mut measure = |doc: &UiDocument, i: usize| -> [f32; 2] {
            let mut size = [0.0f32; 2];
            for c in &doc.elements[i].components {
                match c {
                    Component::Text(t) => {
                        let l = fonts.layout(&t.font, t.size, &t.value, None);
                        size[0] = size[0].max(l.width);
                        size[1] = size[1].max(l.height);
                    }
                    Component::Button(b) => {
                        let l = fonts.layout(&b.font, b.size, &b.text, None);
                        size[0] = size[0].max(l.width + 24.0);
                        size[1] = size[1].max(l.height + 14.0);
                    }
                    Component::CheckBox(cb) => {
                        let l = fonts.layout(&cb.font, cb.size, &cb.text, None);
                        size[0] = size[0].max(cb.box_size + 8.0 + l.width);
                        size[1] = size[1].max(l.height.max(cb.box_size));
                    }
                    // Точечный Slider без размеров — дефолтная длина трека.
                    Component::Slider(s) => {
                        size[0] = size[0].max(160.0);
                        size[1] = size[1].max(s.handle_size);
                    }
                    // Точечные картинки меряются в натуральный размер слота
                    // (пока app не загрузил файл — [0,0], раскладка уходит в
                    // stretch-фолбэк, как у прочих неизмеримых).
                    Component::Image(im) if !im.texture.is_empty() => {
                        if let Some([w, h]) = atlas.image_size(&im.texture) {
                            size[0] = size[0].max(w);
                            size[1] = size[1].max(h);
                        }
                    }
                    Component::NineSlice(ns) if !ns.texture.is_empty() => {
                        if let Some([w, h]) = atlas.image_size(&ns.texture) {
                            size[0] = size[0].max(w);
                            size[1] = size[1].max(h);
                        }
                    }
                    _ => {}
                }
            }
            size
        };
        self.laid = Some(layout(doc, self.vp, &mut measure));
    }

    /// Верхний интерактивный (Button/CheckBox/Slider) элемент под точкой с
    /// учётом clip-цепи.
    fn hit(&self, p: [f32; 2]) -> Option<usize> {
        let laid = self.laid.as_ref()?;
        for (i, e) in self.doc.elements.iter().enumerate().rev() {
            if !e.visible || !is_interactive(e) {
                continue;
            }
            if !laid.rects[i].rect.contains(p) {
                continue;
            }
            if self.clip_chain_allows(laid, i, p) {
                return Some(i);
            }
        }
        None
    }

    /// Точка внутри rect'ов всех ClipRect-предков?
    fn clip_chain_allows(&self, laid: &LayoutResult, mut i: usize, p: [f32; 2]) -> bool {
        loop {
            let parent = match self.doc.elements[i].parent.as_deref() {
                Some(name) => match self.doc.find(name) {
                    Some(p) => p,
                    None => return true,
                },
                None => return true,
            };
            if self.doc.elements[parent]
                .components
                .iter()
                .any(|c| matches!(c, Component::ClipRect(_)))
                && !laid.rects[parent].rect.contains(p)
            {
                return false;
            }
            i = parent;
        }
    }

    fn warn_once(&mut self, key: &'static str, msg: &str) {
        if self.warned.insert(key, true).is_none() {
            log::warn!("{msg}");
        }
    }
}

fn click_label(e: &UiElement) -> Option<String> {
    e.components.iter().find_map(|c| match c {
        Component::Button(b) => Some(b.text.clone()),
        Component::CheckBox(cb) => Some(cb.text.clone()),
        _ => None,
    })
}

/// Интерактивен для указателя (hit/mаршрутизация поглощения) и участвует
/// в фокусной навигации (порядок документа = табуляция).
fn is_interactive(e: &UiElement) -> bool {
    e.components.iter().any(|c| {
        matches!(
            c,
            Component::Button(_) | Component::CheckBox(_) | Component::Slider(_)
        )
    })
}

fn has_slider(e: &UiElement) -> bool {
    e.components
        .iter()
        .any(|c| matches!(c, Component::Slider(_)))
}

/// Диапазон слайдера в безопасном порядке (min > max не паникует).
fn slider_range(s: &Slider) -> (f32, f32) {
    if s.min <= s.max {
        (s.min, s.max)
    } else {
        (s.max, s.min)
    }
}

/// Зажим в диапазон + квант step (> 0), безопасный при вырожденном range.
fn slider_quantize(s: &Slider, v: f32) -> f32 {
    let (lo, hi) = slider_range(s);
    let v = if v.is_finite() { v } else { lo };
    let v = v.max(lo).min(hi);
    if s.step > 0.0 && hi > lo {
        let q = ((v - lo) / s.step).round() * s.step + lo;
        q.max(lo).min(hi)
    } else {
        v
    }
}

/// Текущее value Slider'а элементом — строкой для Change (Display f32 —
/// краткий roundtrip).
fn slider_value_string(e: &UiElement) -> Option<String> {
    e.components.iter().find_map(|c| match c {
        Component::Slider(s) => Some(format!("{}", s.value)),
        _ => None,
    })
}

/// Сэмпл трека в момент t (Этап 4.3/4.6): зажим крайними ключами,
/// интерполяция между соседями по easing ключа (F32 и Color по компонентам;
/// step — дискретный переход на следующем ключе). Ключей < 1 — None.
fn sample_track(track: &AnimTrack, t: f32) -> Option<UiValue> {
    let keys = &track.keys;
    let first = keys.first()?;
    if keys.len() == 1 || t <= first.t {
        return Some(key_value(first.value));
    }
    let last = keys.last().expect("len > 1");
    if t >= last.t {
        return Some(key_value(last.value));
    }
    let mut prev = first;
    for next in &keys[1..] {
        if t <= next.t {
            let span = next.t - prev.t;
            let f = if span > 1e-6 { (t - prev.t) / span } else { 1.0 };
            let f = apply_ease(prev.ease, f);
            return Some(lerp_value(prev.value, next.value, f));
        }
        prev = next;
    }
    Some(key_value(last.value))
}

/// Easing-функция (Этап 4.6): квадратичные + smoothstep; step — 0 до
/// конца сегмента (дискретный переход).
fn apply_ease(ease: AnimEase, f: f32) -> f32 {
    match ease {
        AnimEase::Linear => f,
        AnimEase::EaseIn => f * f,
        AnimEase::EaseOut => 1.0 - (1.0 - f) * (1.0 - f),
        AnimEase::EaseInOut => {
            // smoothstep
            f * f * (3.0 - 2.0 * f)
        }
        AnimEase::Step => 0.0,
    }
}

/// Прошло ли событие оси (время e_t) интервал тика [t0, t1) с учётом
/// режима (Этап 4.6): once — прямое пересечение; loop — период duration;
/// ping_pong — период 2·duration, событие стреляет на прямом проходе
/// (e_t) и на обратном (2d − e_t).
fn anim_event_crossed(e_t: f32, t0: f32, t1: f32, dur: f32, mode: AnimPlayMode) -> bool {
    if t1 <= t0 {
        return false;
    }
    let hits = |offset: f32, period: f32| -> bool {
        // offset + k·period ∈ [t0, t1)
        let k0 = ((t0 - offset) / period).ceil();
        for k in [k0, k0 + 1.0] {
            let t = offset + k * period;
            if t >= t0 && t < t1 {
                return true;
            }
        }
        false
    };
    match mode {
        AnimPlayMode::Once => e_t >= t0 && e_t < t1,
        AnimPlayMode::Loop => hits(e_t, dur),
        AnimPlayMode::PingPong => {
            hits(e_t, dur * 2.0)
                || (dur - e_t).abs() > 1e-6 && hits(dur * 2.0 - e_t, dur * 2.0)
                || (dur - e_t).abs() > 1e-6 && hits(e_t + dur, dur * 2.0)
        }
    }
}

fn key_value(v: AnimValue) -> UiValue {
    match v {
        AnimValue::F32(v) => UiValue::F32(v),
        AnimValue::Color(c) => UiValue::Color(c),
    }
}

fn lerp_value(a: AnimValue, b: AnimValue, f: f32) -> UiValue {
    match (a, b) {
        (AnimValue::F32(a), AnimValue::F32(b)) => UiValue::F32(a + (b - a) * f),
        (AnimValue::Color(a), AnimValue::Color(b)) => UiValue::Color([
            a[0] + (b[0] - a[0]) * f,
            a[1] + (b[1] - a[1]) * f,
            a[2] + (b[2] - a[2]) * f,
            a[3] + (b[3] - a[3]) * f,
        ]),
        // Разнотипные ключи на треке — некорректный документ: прыжок к b.
        (_, b) => key_value(b),
    }
}

/// Глиф → квады: растр в атласе (растеризация по промаху), tint — цвет текста.
fn emit_component(
    rt: &mut UiRuntime,
    builder: &mut BatchBuilder,
    el: &UiElement,
    l: &crate::ElementLayout,
    c: &Component,
    clip: Option<UiRect>,
    white: [f32; 4],
) {
    let rect = l.rect;
    match c {
        Component::Panel(p) => {
            builder.push(rect, white, p.color, clip);
        }
        Component::ProgressBar(pb) => {
            builder.push(rect, white, pb.back, clip);
            let v = pb.value.clamp(0.0, 1.0);
            if v > 0.0 {
                builder.push(
                    UiRect {
                        w: rect.w * v,
                        ..rect
                    },
                    white,
                    pb.fill,
                    clip,
                );
            }
        }
        Component::Button(b) => {
            let color = match hover_state(rt, el) {
                HoverState::Pressed => b.pressed,
                HoverState::Hovered | HoverState::Focused => b.hover,
                HoverState::None => b.normal,
            };
            builder.push(rect, white, color, clip);
            let layout = rt.fonts.layout(&b.font, b.size, &b.text, None);
            let offset = [
                rect.x + (rect.w - layout.width) * 0.5,
                rect.y + (rect.h - layout.height) * 0.5,
            ];
            emit_glyphs(rt, builder, &layout, offset, b.text_color, clip);
        }
        Component::CheckBox(cb) => {
            // Бокс — слева по центру; фон по hover-статусу, при checked
            // внутренняя заливка check-цветом (галка-символ шрифтом
            // не гарантируется — читаемый filled-box).
            let bs = cb.box_size.min(rect.w).min(rect.h);
            let bx = rect.x;
            let by = rect.y + (rect.h - bs) * 0.5;
            let bg = match hover_state(rt, el) {
                HoverState::Pressed | HoverState::Hovered | HoverState::Focused => cb.hover,
                HoverState::None => cb.normal,
            };
            builder.push(UiRect { x: bx, y: by, w: bs, h: bs }, white, bg, clip);
            if cb.checked && bs > 4.0 {
                let inset = bs * 0.22;
                builder.push(
                    UiRect {
                        x: bx + inset,
                        y: by + inset,
                        w: bs - inset * 2.0,
                        h: bs - inset * 2.0,
                    },
                    white,
                    cb.check,
                    clip,
                );
            }
            if !cb.text.is_empty() {
                let layout = rt.fonts.layout(&cb.font, cb.size, &cb.text, None);
                let offset = [
                    bx + bs + 8.0,
                    rect.y + (rect.h - layout.height) * 0.5,
                ];
                emit_glyphs(rt, builder, &layout, offset, cb.text_color, clip);
            }
        }
        Component::Slider(s) => {
            let (lo, hi) = slider_range(s);
            let t = if hi > lo {
                ((s.value - lo) / (hi - lo)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let th = s.track_height.min(rect.h);
            let ty = rect.y + (rect.h - th) * 0.5;
            builder.push(
                UiRect { x: rect.x, y: ty, w: rect.w, h: th },
                white,
                s.back,
                clip,
            );
            if t > 0.0 {
                builder.push(
                    UiRect { x: rect.x, y: ty, w: rect.w * t, h: th },
                    white,
                    s.fill,
                    clip,
                );
            }
            let hs = s.handle_size.min(rect.h);
            builder.push(
                UiRect {
                    x: rect.x + rect.w * t - hs * 0.5,
                    y: rect.y + (rect.h - hs) * 0.5,
                    w: hs,
                    h: hs,
                },
                white,
                s.handle,
                clip,
            );
        }
        Component::Text(t) => {
            let layout = rt.fonts.layout(&t.font, t.size, &t.value, None);
            let dx = match t.align {
                TextAlign::Left => rect.x,
                TextAlign::Center => rect.x + (rect.w - layout.width) * 0.5,
                TextAlign::Right => rect.x + rect.w - layout.width,
            };
            emit_glyphs(rt, builder, &layout, [dx, rect.y], t.color, clip);
        }
        Component::Image(img) => {
            if img.texture.is_empty() {
                return;
            }
            let key = AtlasKey::Image(img.texture.clone());
            match rt.atlas.uv(&key) {
                Some(uv) => builder.push(rect, uv, img.color, clip),
                None => rt.warn_once(
                    "ui-image-not-loaded",
                    &format!(
                        "UI-картинка «{}» не в атласе (загружает app при rebuild_ui)",
                        img.texture
                    ),
                ),
            }
        }
        Component::NineSlice(ns) => {
            if ns.texture.is_empty() {
                return;
            }
            let Some(slot) = rt.atlas.image_rect(&ns.texture) else {
                rt.warn_once(
                    "ui-image-not-loaded",
                    &format!(
                        "UI-картинка «{}» не в атласе (загружает app при rebuild_ui)",
                        ns.texture
                    ),
                );
                return;
            };
            emit_nine_slice(rt, builder, rect, slot, ns, clip);
        }
        Component::Canvas(_) | Component::LayoutBox(_) | Component::ClipRect(_) => {}
    }
}

/// Сетка 3×3 nine-slice (Этап 4.7): углы 1:1 в px исходника, рёбра/центр
/// растянуты на остаток rect'а. Insets, не влезающие в rect по сумме,
/// сжимаются пропорционально (fit_edges) — без наложения углов.
fn emit_nine_slice(
    rt: &UiRuntime,
    builder: &mut BatchBuilder,
    rect: UiRect,
    slot: crate::atlas::AtlasRect,
    ns: &NineSlice,
    clip: Option<UiRect>,
) {
    let (sw, sh) = (slot.w, slot.h);
    let [il, it, ir, ib] = ns.insets;
    let (dl, dr) = fit_edges(il, ir, rect.w);
    let (dt, db) = fit_edges(it, ib, rect.h);
    // Dest-точки сетки.
    let dx = [
        rect.x,
        rect.x + dl,
        rect.x + rect.w - dr,
        rect.x + rect.w,
    ];
    let dy = [
        rect.y,
        rect.y + dt,
        rect.y + rect.h - db,
        rect.y + rect.h,
    ];
    // Source-точки (px внутри слота); s1 <= s2 — иначе центр «переворачивается».
    let sx1 = il.max(0.0).min(sw);
    let sx2 = (sw - ir.max(0.0)).max(sx1).min(sw);
    let sy1 = it.max(0.0).min(sh);
    let sy2 = (sh - ib.max(0.0)).max(sy1).min(sh);
    let sx = [0.0, sx1, sx2, sw];
    let sy = [0.0, sy1, sy2, sh];
    for j in 0..3 {
        for i in 0..3 {
            let d = UiRect {
                x: dx[i],
                y: dy[j],
                w: dx[i + 1] - dx[i],
                h: dy[j + 1] - dy[j],
            };
            if d.w <= 0.0 || d.h <= 0.0 {
                continue;
            }
            let s = crate::atlas::AtlasRect {
                x: slot.x + sx[i],
                y: slot.y + sy[j],
                w: sx[i + 1] - sx[i],
                h: sy[j + 1] - sy[j],
            };
            builder.push(d, rt.atlas.uv_rect(s), ns.color, clip);
        }
    }
}

/// Insets одной оси, влезающие в total: как есть; не влезают — пропорциональный
/// сжим кромок (центр не отрицателен).
fn fit_edges(a: f32, b: f32, total: f32) -> (f32, f32) {
    let a = a.max(0.0);
    let b = b.max(0.0);
    if a + b <= total {
        (a, b)
    } else {
        let k = total / (a + b);
        (a * k, b * k)
    }
}

#[derive(PartialEq)]
enum HoverState {
    None,
    Hovered,
    Pressed,
    /// Фокус клавиатурной навигации (Этап 4.4) — подсветка как hover.
    Focused,
}

fn hover_state(rt: &UiRuntime, el: &UiElement) -> HoverState {
    let Some(laid) = rt.laid.as_ref() else {
        return HoverState::None;
    };
    let Some(i) = rt.doc.find(&el.name) else {
        return HoverState::None;
    };
    if rt.pressed == Some(i) {
        HoverState::Pressed
    } else if rt.hover == Some(i) {
        HoverState::Hovered
    } else if rt.focus == Some(i) {
        HoverState::Focused
    } else {
        HoverState::None
    }
}

/// Квады глифов раскладки: atlas-промах → растеризация → дельта.
fn emit_glyphs(
    rt: &mut UiRuntime,
    builder: &mut BatchBuilder,
    layout: &crate::text::TextLayout,
    offset: [f32; 2],
    color: [f32; 4],
    clip: Option<UiRect>,
) {
    for g in &layout.glyphs {
        let mut hasher = DefaultHasher::new();
        g.cache_key.hash(&mut hasher);
        let key = AtlasKey::Glyph(hasher.finish());
        if rt.atlas.uv(&key).is_none() {
            match rt.fonts.rasterize(g.cache_key) {
                Some(r) => {
                    let _ = rt.atlas.glyph_slot(key.clone(), r.w, r.h, Some(r.rgba));
                }
                None => {
                    rt.warn_once("glyph-raster", "UI-текст: глиф не растеризовался");
                    continue;
                }
            }
        }
        let Some(uv) = rt.atlas.uv(&key) else {
            rt.warn_once("glyph-atlas-full", "UI-атлас переполнен");
            continue;
        };
        builder.push(
            UiRect {
                x: offset[0] + g.x,
                y: offset[1] + g.y,
                w: g.w,
                h: g.h,
            },
            uv,
            color,
            clip,
        );
    }
}

// ─── свойства ───────────────────────────────────────────────────────────────

fn split_prop(path: &str) -> Result<(&str, &str, &str), String> {
    let mut parts = path.splitn(3, '.');
    let elem = parts.next().unwrap_or("");
    let comp = parts.next().unwrap_or("");
    let field = parts.next().unwrap_or("");
    if elem.is_empty() || comp.is_empty() || field.is_empty() {
        return Err(format!(
            "'{path}': жду путь вида 'элемент.компонент.поле'"
        ));
    }
    Ok((elem, comp, field))
}

fn set_component_field(c: &mut Component, comp: &str, field: &str, value: &UiValue) -> bool {
    macro_rules! f32_field {
        ($dst:expr) => {
            match value {
                UiValue::F32(v) => {
                    *$dst = *v;
                    return true;
                }
                _ => return false,
            }
        };
    }
    macro_rules! str_field {
        ($dst:expr) => {
            match value {
                UiValue::Str(v) => {
                    *$dst = v.clone();
                    return true;
                }
                _ => return false,
            }
        };
    }
    macro_rules! bool_field {
        ($dst:expr) => {
            match value {
                UiValue::Bool(v) => {
                    *$dst = *v;
                    return true;
                }
                _ => return false,
            }
        };
    }
    macro_rules! color_field {
        ($dst:expr) => {
            match value {
                UiValue::Color(v) => {
                    *$dst = *v;
                    return true;
                }
                _ => return false,
            }
        };
    }
    macro_rules! field {
        ($b:ident, { $($name:literal => $dst:expr,)* }) => {
            match field {
                $( $name => { let _ = &$b; $dst } )*
                _ => return false,
            }
        };
    }
    match (comp, c) {
        ("text", Component::Text(b)) => field!(b, {
            "value" => str_field!(&mut b.value),
            "size" => f32_field!(&mut b.size),
            "font" => str_field!(&mut b.font),
            "color" => color_field!(&mut b.color),
        }),
        ("panel", Component::Panel(b)) => field!(b, {
            "color" => color_field!(&mut b.color),
        }),
        ("button", Component::Button(b)) => field!(b, {
            "text" => str_field!(&mut b.text),
            "size" => f32_field!(&mut b.size),
            "font" => str_field!(&mut b.font),
            "normal" => color_field!(&mut b.normal),
            "hover" => color_field!(&mut b.hover),
            "pressed" => color_field!(&mut b.pressed),
            "text_color" => color_field!(&mut b.text_color),
        }),
        ("checkbox", Component::CheckBox(b)) => field!(b, {
            "checked" => bool_field!(&mut b.checked),
            "text" => str_field!(&mut b.text),
            "size" => f32_field!(&mut b.size),
            "font" => str_field!(&mut b.font),
            "box_size" => f32_field!(&mut b.box_size),
            "normal" => color_field!(&mut b.normal),
            "hover" => color_field!(&mut b.hover),
            "check" => color_field!(&mut b.check),
            "text_color" => color_field!(&mut b.text_color),
        }),
        ("progress_bar", Component::ProgressBar(b)) => field!(b, {
            "value" => f32_field!(&mut b.value),
            "fill" => color_field!(&mut b.fill),
            "back" => color_field!(&mut b.back),
        }),
        ("slider", Component::Slider(b)) => field!(b, {
            "value" => f32_field!(&mut b.value),
            "min" => f32_field!(&mut b.min),
            "max" => f32_field!(&mut b.max),
            "step" => f32_field!(&mut b.step),
            "track_height" => f32_field!(&mut b.track_height),
            "handle_size" => f32_field!(&mut b.handle_size),
            "fill" => color_field!(&mut b.fill),
            "back" => color_field!(&mut b.back),
            "handle" => color_field!(&mut b.handle),
        }),
        ("image", Component::Image(b)) => field!(b, {
            "color" => color_field!(&mut b.color),
        }),
        ("nine_slice", Component::NineSlice(b)) => field!(b, {
            "color" => color_field!(&mut b.color),
        }),
        _ => false,
    }
}

fn get_component_field(c: &Component, comp: &str, field: &str) -> Option<UiValue> {
    match (comp, c) {
        ("text", Component::Text(b)) => match field {
            "value" => Some(UiValue::Str(b.value.clone())),
            "size" => Some(UiValue::F32(b.size)),
            "font" => Some(UiValue::Str(b.font.clone())),
            "color" => Some(UiValue::Color(b.color)),
            _ => None,
        },
        ("panel", Component::Panel(b)) => match field {
            "color" => Some(UiValue::Color(b.color)),
            _ => None,
        },
        ("button", Component::Button(b)) => match field {
            "text" => Some(UiValue::Str(b.text.clone())),
            "size" => Some(UiValue::F32(b.size)),
            "font" => Some(UiValue::Str(b.font.clone())),
            "normal" => Some(UiValue::Color(b.normal)),
            "hover" => Some(UiValue::Color(b.hover)),
            "pressed" => Some(UiValue::Color(b.pressed)),
            "text_color" => Some(UiValue::Color(b.text_color)),
            _ => None,
        },
        ("checkbox", Component::CheckBox(b)) => match field {
            "checked" => Some(UiValue::Bool(b.checked)),
            "text" => Some(UiValue::Str(b.text.clone())),
            "size" => Some(UiValue::F32(b.size)),
            "font" => Some(UiValue::Str(b.font.clone())),
            "box_size" => Some(UiValue::F32(b.box_size)),
            "normal" => Some(UiValue::Color(b.normal)),
            "hover" => Some(UiValue::Color(b.hover)),
            "check" => Some(UiValue::Color(b.check)),
            "text_color" => Some(UiValue::Color(b.text_color)),
            _ => None,
        },
        ("progress_bar", Component::ProgressBar(b)) => match field {
            "value" => Some(UiValue::F32(b.value)),
            "fill" => Some(UiValue::Color(b.fill)),
            "back" => Some(UiValue::Color(b.back)),
            _ => None,
        },
        ("slider", Component::Slider(b)) => match field {
            "value" => Some(UiValue::F32(b.value)),
            "min" => Some(UiValue::F32(b.min)),
            "max" => Some(UiValue::F32(b.max)),
            "step" => Some(UiValue::F32(b.step)),
            "track_height" => Some(UiValue::F32(b.track_height)),
            "handle_size" => Some(UiValue::F32(b.handle_size)),
            "fill" => Some(UiValue::Color(b.fill)),
            "back" => Some(UiValue::Color(b.back)),
            "handle" => Some(UiValue::Color(b.handle)),
            _ => None,
        },
        ("image", Component::Image(b)) => match field {
            "color" => Some(UiValue::Color(b.color)),
            _ => None,
        },
        ("nine_slice", Component::NineSlice(b)) => match field {
            "color" => Some(UiValue::Color(b.color)),
            _ => None,
        },
        _ => None,
    }
}
