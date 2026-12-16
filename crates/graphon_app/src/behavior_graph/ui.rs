//! Домен behavior-графов «Игровой UI» (Этап 1, docs/ui.md): запись/чтение
//! свойств элементов канваса. Значения — через data-пины (динамика из
//! графа); путь — параметром. Хост адресует канвас своей сущности (Этап 3:
//! у носителя с компонентом Canvas) либо глобальный UI сцены. События UI
//! приходят шиной: EV_UI_CLICK/EV_UI_HOVER ловятся обычной нодой
//! «При событии» по имени (фильтр), адрес — target сущности канваса.

use graphon_behavior::{
    data_in, data_out, exec_port, BgEvent, BgFrame, BgNode, BgNodeCategory, BgNodeDef,
    BgParamDefault, BgParamSpec, BgParamType, BgPort, BgRuntime, BgType, BgValue, EvalCx, ExecCx,
    EV_UI_CHANGE, EV_UI_CLICK,
};

pub fn ui_defs() -> Vec<std::sync::Arc<dyn BgNodeDef>> {
    vec![
        std::sync::Arc::new(UiCollectionMutate),
        std::sync::Arc::new(UiSetText),
        std::sync::Arc::new(UiSetNumber),
        std::sync::Arc::new(UiSetVisible),
        std::sync::Arc::new(UiSetColor),
        std::sync::Arc::new(UiSetDropdownOptions),
        std::sync::Arc::new(UiGetText),
        std::sync::Arc::new(UiGetNumber),
        std::sync::Arc::new(UiGetBool),
        std::sync::Arc::new(UiPlayAnim),
        std::sync::Arc::new(UiStopAnim),
        std::sync::Arc::new(UiSetCursor),
        std::sync::Arc::new(UiCursorCaptured),
        std::sync::Arc::new(OnUiChange),
        std::sync::Arc::new(OnUiClick),
    ]
}

const SET_PORTS: &[BgPort] = &[
    exec_port("пуск"),
    data_in("значение", BgValue::Str(String::new())),
];
const SET_NUM_PORTS: &[BgPort] = &[exec_port("пуск"), data_in("значение", BgValue::F32(0.0))];
const SET_BOOL_PORTS: &[BgPort] = &[exec_port("пуск"), data_in("значение", BgValue::Bool(true))];
const SET_COLOR_PORTS: &[BgPort] = &[
    exec_port("пуск"),
    data_in("значение", BgValue::Vec3([1.0, 1.0, 1.0])),
];
const SET_OUT: &[BgPort] = &[exec_port("далее")];
const ONE_IN: &[BgPort] = &[exec_port("пуск")];
const GET_PORTS: &[BgPort] = &[];
const GET_TEXT_OUT: &[BgPort] = &[data_out("текст", BgType::Str)];
const GET_NUM_OUT: &[BgPort] = &[data_out("число", BgType::F32)];
const GET_BOOL_OUT: &[BgPort] = &[data_out("флаг", BgType::Bool)];

fn path_param() -> &'static [BgParamSpec] {
    const P: &[BgParamSpec] = &[BgParamSpec::with_default(
        "path",
        BgParamType::Str,
        BgParamDefault::Str("title.text.value"),
    )
    .with_label("путь")
    .with_hint("элемент.компонент.поле")];
    P
}

/// Observable collection mutation (stage 3). The item key is an Entity/u64
/// so it remains exact beyond the f32 integer precision range.
pub struct UiCollectionMutate;

const COLLECTION_PORTS: &[BgPort] = &[
    exec_port("пуск"),
    data_in("item_key", BgValue::Entity(0)),
    data_in("index", BgValue::F32(0.0)),
    data_in("value (YAML)", BgValue::Str(String::new())),
];

const COLLECTION_PARAMS: &[BgParamSpec] = &[
    BgParamSpec::with_default("collection", BgParamType::Str, BgParamDefault::Str("items"))
        .with_label("коллекция"),
    BgParamSpec::with_default("action", BgParamType::Str, BgParamDefault::Str("insert"))
        .with_label("действие")
        .with_hint("insert / remove / move / update / update_field"),
    BgParamSpec::with_default("field", BgParamType::Str, BgParamDefault::Str(""))
        .with_label("поле"),
];

impl BgNodeDef for UiCollectionMutate {
    fn kind_id(&self) -> &'static str {
        "ui-collection-mutate"
    }
    fn title(&self) -> &'static str {
        "UI: изменить коллекцию"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Ui
    }
    fn inputs(&self) -> &'static [BgPort] {
        COLLECTION_PORTS
    }
    fn outputs(&self) -> &'static [BgPort] {
        SET_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        COLLECTION_PARAMS
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let item_key = cx.eval_in_entity(1);
        let index = cx.eval_in_f32(2);
        let value = cx.eval_in_str(3);
        let collection = node.param_str_or("collection", "items");
        let action = node.param_str_or("action", "insert");
        let field = node.param_str_or("field", "");
        if index.is_finite() && index >= 0.0 && index.fract() == 0.0 && index <= usize::MAX as f32 {
            if let Err(error) = cx.host.ui_collection_command(
                cx.self_id,
                &collection,
                &action,
                item_key,
                index as usize,
                &field,
                &value,
            ) {
                log::warn!("ui-collection-mutate {collection}: {error}");
            }
        } else {
            log::warn!("ui-collection-mutate: invalid index {index}");
        }
        cx.next();
    }
}

/// Записать строковое свойство элемента UI.
pub struct UiSetText;

impl BgNodeDef for UiSetText {
    fn kind_id(&self) -> &'static str {
        "ui-set-text"
    }
    fn title(&self) -> &'static str {
        "UI: текст свойства"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Ui
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_PORTS
    }
    fn outputs(&self) -> &'static [BgPort] {
        SET_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        path_param()
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let value = cx.eval_in_str(1);
        let path = node.param_str_or("path", "title.text.value");
        if let Err(e) = cx
            .host
            .ui_set_property(cx.self_id, &path, BgValue::Str(value))
        {
            log::warn!("ui-set-text «{path}»: {e}");
        }
        cx.next();
    }
}

/// Записать числовое свойство элемента UI (progress_bar.value, text.size…).
pub struct UiSetNumber;

impl BgNodeDef for UiSetNumber {
    fn kind_id(&self) -> &'static str {
        "ui-set-number"
    }
    fn title(&self) -> &'static str {
        "UI: число свойства"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Ui
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_NUM_PORTS
    }
    fn outputs(&self) -> &'static [BgPort] {
        SET_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        path_param()
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let value = cx.eval_in_f32(1);
        let path = node.param_str_or("path", "progress.value");
        if let Err(e) = cx
            .host
            .ui_set_property(cx.self_id, &path, BgValue::F32(value))
        {
            log::warn!("ui-set-number «{path}»: {e}");
        }
        cx.next();
    }
}

/// Записать булево свойство элемента UI (видимость элемента и т.п.).
pub struct UiSetVisible;

impl BgNodeDef for UiSetVisible {
    fn kind_id(&self) -> &'static str {
        "ui-set-visible"
    }
    fn title(&self) -> &'static str {
        "UI: видимость свойства"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Ui
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_BOOL_PORTS
    }
    fn outputs(&self) -> &'static [BgPort] {
        SET_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        path_param()
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let value = cx.eval_in_bool(1);
        let resolved;
        let mut path = node.param_str_or("path", "panel.visible");
        if let Some(alias) = path
            .strip_prefix('$')
            .and_then(|p| p.strip_suffix(".visible"))
        {
            let Some(BgValue::Str(name)) =
                cx.host
                    .gameplay_property_get(cx.self_id, "UiElements", alias)
            else {
                log::warn!("Missing UiElements.{alias}");
                cx.next();
                return;
            };
            resolved = format!("{name}.visible");
            path = &resolved;
        }
        if let Err(e) = cx
            .host
            .ui_set_property(cx.self_id, &path, BgValue::Bool(value))
        {
            log::warn!("ui-set-visible «{path}»: {e}");
        }
        cx.next();
    }
}

/// Записать цвет свойства элемента UI (panel.color, button.hover…).
/// Пишет RGB из vec3, альфа компонента — 1.0.
pub struct UiSetColor;

impl BgNodeDef for UiSetColor {
    fn kind_id(&self) -> &'static str {
        "ui-set-color"
    }
    fn title(&self) -> &'static str {
        "UI: цвет свойства"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Ui
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_COLOR_PORTS
    }
    fn outputs(&self) -> &'static [BgPort] {
        SET_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        path_param()
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let value = cx.eval_in_vec3(1);
        let path = node.param_str_or("path", "panel.color");
        if let Err(e) = cx
            .host
            .ui_set_property(cx.self_id, &path, BgValue::Vec3(value))
        {
            log::warn!("ui-set-color «{path}»: {e}");
        }
        cx.next();
    }
}

/// Заполнить пунктами выпадающий список (меню LOAD): берёт слоты хоста
/// («Перечислить сейвы») и ставит Dropdown'у элемент-путь `path` пункты
/// «слот — дата». Выбранное читается событием ui-change (data.value —
/// подпись, data.index — индекс для обратного маппинга в «Перечислить
/// сейвы» → пин «слот» ноды «Загрузить игру»). Типа «список» в BgValue нет —
/// узкая композиция осознанна (общий list-тип — отдельная работа).
pub struct UiSetDropdownOptions;

impl BgNodeDef for UiSetDropdownOptions {
    fn kind_id(&self) -> &'static str {
        "ui-set-dropdown-options"
    }
    fn title(&self) -> &'static str {
        "UI: пункты списка"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Ui
    }
    fn inputs(&self) -> &'static [BgPort] {
        ONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        SET_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default(
                    "path",
                    BgParamType::Str,
                    BgParamDefault::Str("dropdown"),
                )
                .with_label("путь")
                .with_hint("имя элемента с dropdown"),
            ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let path = node.param_str_or("path", "dropdown");
        let options: Vec<String> = cx
            .host
            .save_slots()
            .into_iter()
            .map(|(slot, date)| format!("{slot} — {date}"))
            .collect();
        if let Err(e) = cx.host.ui_set_dropdown_options(cx.self_id, &path, options) {
            log::warn!("ui-set-dropdown-options «{path}»: {e}");
        }
        cx.next();
    }
}

/// Прочитать строковое свойство элемента UI.
pub struct UiGetText;
impl BgNodeDef for UiGetText {
    fn kind_id(&self) -> &'static str {
        "ui-get-text"
    }
    fn title(&self) -> &'static str {
        "UI: прочитать текст"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Ui
    }
    fn inputs(&self) -> &'static [BgPort] {
        GET_PORTS
    }
    fn outputs(&self) -> &'static [BgPort] {
        GET_TEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        path_param()
    }
    fn eval_out(&self, node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let path = node.param_str_or("path", "title.text.value");
        cx.host.ui_get_property(cx.self_id, &path)
    }
}

/// Прочитать числовое свойство элемента UI.
pub struct UiGetNumber;

impl BgNodeDef for UiGetNumber {
    fn kind_id(&self) -> &'static str {
        "ui-get-number"
    }
    fn title(&self) -> &'static str {
        "UI: прочитать число"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Ui
    }
    fn inputs(&self) -> &'static [BgPort] {
        GET_PORTS
    }
    fn outputs(&self) -> &'static [BgPort] {
        GET_NUM_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        path_param()
    }
    fn eval_out(&self, node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let path = node.param_str_or("path", "progress.value");
        match cx.host.ui_get_property(cx.self_id, &path) {
            Some(BgValue::F32(v)) => Some(BgValue::F32(v)),
            // Str с числом (например подпись кнопки с цифрой) — пропускаем.
            _ => None,
        }
    }
}

/// Прочитать числовое свойство элемента UI.
pub struct UiGetBool;

impl BgNodeDef for UiGetBool {
    fn kind_id(&self) -> &'static str {
        "ui-get-bool"
    }
    fn title(&self) -> &'static str {
        "UI: прочитать флаг"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Ui
    }
    fn inputs(&self) -> &'static [BgPort] {
        GET_PORTS
    }
    fn outputs(&self) -> &'static [BgPort] {
        GET_BOOL_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        path_param()
    }
    fn eval_out(&self, node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let path = node.param_str_or("path", "check.checked");
        match cx.host.ui_get_property(cx.self_id, &path) {
            Some(BgValue::Bool(v)) => Some(BgValue::Bool(v)),
            _ => None,
        }
    }
}

/// Параметр имени анимации (Этап 4.3).
fn anim_param() -> &'static [BgParamSpec] {
    const P: &[BgParamSpec] =
        &[
            BgParamSpec::with_default("anim", BgParamType::Str, BgParamDefault::Str("fade_in"))
                .with_label("анимация")
                .with_hint("имя из .gui (animations:) канваса этой сущности"),
        ];
    P
}

/// Запустить UI-анимацию канваса (ключи по свойствам, docs/ui.md Этап 4.3).
pub struct UiPlayAnim;

impl BgNodeDef for UiPlayAnim {
    fn kind_id(&self) -> &'static str {
        "ui-play-anim"
    }
    fn title(&self) -> &'static str {
        "UI: анимация"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Ui
    }
    fn inputs(&self) -> &'static [BgPort] {
        const P: &[BgPort] = &[exec_port("пуск")];
        P
    }
    fn outputs(&self) -> &'static [BgPort] {
        SET_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        anim_param()
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let name = node.param_str_or("anim", "fade_in");
        if let Err(e) = cx.host.ui_play_anim(cx.self_id, &name) {
            log::warn!("ui-play-anim «{name}»: {e}");
        }
        cx.next();
    }
}

/// Остановить UI-анимацию (значения остаются на текущем сэмпле).
pub struct UiStopAnim;

impl BgNodeDef for UiStopAnim {
    fn kind_id(&self) -> &'static str {
        "ui-stop-anim"
    }
    fn title(&self) -> &'static str {
        "UI: стоп анимации"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Ui
    }
    fn inputs(&self) -> &'static [BgPort] {
        const P: &[BgPort] = &[exec_port("пуск")];
        P
    }
    fn outputs(&self) -> &'static [BgPort] {
        SET_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        anim_param()
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let name = node.param_str_or("anim", "fade_in");
        cx.host.ui_stop_anim(cx.self_id, &name);
        cx.next();
    }
}

/// Сменить курсор игры (кастомный курсор, OS-уровень winit CustomCursor):
/// rel-путь PNG/.gtex от корня assets + хот-спот (точка клика) в пикселях
/// картинки. Пустой path — системный курсор. Стартовая картинка задаётся в
/// «Проекте» (секция «Курсор»); видим в Play курсор становится после ноды
/// «UI: захват курсора» (false) — иначе курсор захвачен и скрыт.
pub struct UiSetCursor;

impl BgNodeDef for UiSetCursor {
    fn kind_id(&self) -> &'static str {
        "ui-set-cursor"
    }
    fn title(&self) -> &'static str {
        "UI: курсор"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Ui
    }
    fn inputs(&self) -> &'static [BgPort] {
        ONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        SET_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[
            BgParamSpec::with_default("path", BgParamType::Str, BgParamDefault::Str(""))
                .with_label("путь")
                .with_hint("ui/cursor.png — пусто: системный курсор"),
            BgParamSpec::with_default("hotspot_x", BgParamType::Int, BgParamDefault::Int(0))
                .with_label("хот-спот x"),
            BgParamSpec::with_default("hotspot_y", BgParamType::Int, BgParamDefault::Int(0))
                .with_label("хот-спот y"),
        ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let path = node.param_str_or("path", "");
        let hx = node.param_i64("hotspot_x", 0).clamp(0, u16::MAX as i64) as u16;
        let hy = node.param_i64("hotspot_y", 0).clamp(0, u16::MAX as i64) as u16;
        if let Err(e) = cx.host.ui_set_cursor(path, hx, hy) {
            log::warn!("ui-set-cursor «{path}»: {e}");
        }
        cx.next();
    }
}

/// Захватить/освободить курсор в Play: false — отпустить grab и показать
/// (кастомный) курсор для кликабельных меню, true — захватить обратно
/// (FPS-режим). Авто-возврат: выход из Play отпускает курсор, вход — захваты.
pub struct UiCursorCaptured;

impl BgNodeDef for UiCursorCaptured {
    fn kind_id(&self) -> &'static str {
        "ui-cursor-captured"
    }
    fn title(&self) -> &'static str {
        "UI: захват курсора"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Ui
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_BOOL_PORTS
    }
    fn outputs(&self) -> &'static [BgPort] {
        SET_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let captured = cx.eval_in_bool(1);
        if let Err(e) = cx.host.ui_set_cursor_captured(captured) {
            log::warn!("ui-cursor-captured: {e}");
        }
        cx.next();
    }
}

/// Поймать изменение виджета (событие шины EV_UI_CHANGE: выбор пункта
/// Dropdown, коммит TextInput, тогл CheckBox, конец drag Slider).
/// Фильтр — имя элемента (пусто — любой). Выходы: значение (текст пункта/
/// строка ввода), индекс (только Dropdown — пункт списка, меню LOAD:
/// «Перечислить сейвы» → пин «слот» ноды «Загрузить игру»), путь (имя
/// элемента-источника). Generic-нода «При событии» этого не умеет: её
/// payload-пины читают фиксированные ключи («f32»/«flag»/…), а UI-шина
/// кладёт «value»/«index».
pub struct OnUiChange;

const ON_UI_CHANGE_OUT: &[BgPort] = &[
    exec_port("далее"),
    data_out("значение", BgType::Str),
    data_out("индекс", BgType::F32),
    data_out("путь", BgType::Str),
];

impl BgNodeDef for OnUiChange {
    fn kind_id(&self) -> &'static str {
        "on-ui-change"
    }
    fn title(&self) -> &'static str {
        "UI: при изменении"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn activates_frame(
        &self,
        node: &BgNode,
        frame: &BgFrame,
        _self_id: u64,
        rt: &mut BgRuntime,
    ) -> bool {
        let element = node.param_str("element");
        for ev in frame.events {
            if ev.name != EV_UI_CHANGE {
                continue;
            }
            // Путь в data — имя элемента без префикса канваса (маршрутизация
            // в play.rs срезала «#<id>/» и положила его в target).
            if !element.is_empty() && element != ev.str_of("path") {
                continue;
            }
            rt.payload_set(node.id, ev.clone());
            return true;
        }
        false
    }
    fn inputs(&self) -> &'static [BgPort] {
        ONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        ON_UI_CHANGE_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("element", BgParamType::Str, BgParamDefault::Str(""))
                    .with_label("элемент")
                    .with_hint("имя виджета (пусто — любой)"),
            ];
        P
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        // Порт 0 — exec «далее» (data-значения не имеет).
        let Some(d) = cx.payload::<BgEvent>() else {
            return Some(match port {
                2 => BgValue::F32(0.0),
                _ => BgValue::Str(String::new()),
            });
        };
        Some(match port {
            1 => BgValue::Str(d.str_of("value").to_string()),
            2 => BgValue::F32(d.f32_of("index")),
            _ => BgValue::Str(d.str_of("path").to_string()),
        })
    }
}

/// Клик по элементу канваса (меню: кнопки-экраны). Generic «При событии»
/// фильтра по элементу не имеет (payload-пины читают фиксированные
/// ключи «f32»/«flag»/…, а UI-шина кладёт «value»/«path») — эта нода
/// закрывает сценарий «клик по конкретной кнопке → действие».
pub struct OnUiClick;

const ON_UI_CLICK_OUT: &[BgPort] = &[
    exec_port("далее"),
    data_out("значение", BgType::Str),
    data_out("путь", BgType::Str),
];

impl BgNodeDef for OnUiClick {
    fn kind_id(&self) -> &'static str {
        "on-ui-click"
    }
    fn title(&self) -> &'static str {
        "UI: при клике"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn activates_frame(
        &self,
        node: &BgNode,
        frame: &BgFrame,
        _self_id: u64,
        rt: &mut BgRuntime,
    ) -> bool {
        let element = node.param_str("element");
        for ev in frame.events {
            if ev.name != EV_UI_CLICK {
                continue;
            }
            // Путь в data — имя элемента без префикса канваса (как в
            // «UI: при изменении»).
            if let Some(alias) = element.strip_prefix('$') {
                if !ev.flag_of(&format!("ui_alias:{alias}")) {
                    continue;
                }
            } else if !element.is_empty() && element != ev.str_of("path") {
                continue;
            }
            rt.payload_set(node.id, ev.clone());
            return true;
        }
        false
    }
    fn inputs(&self) -> &'static [BgPort] {
        ONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        ON_UI_CLICK_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("element", BgParamType::Str, BgParamDefault::Str(""))
                    .with_label("элемент")
                    .with_hint("имя виджета (пусто — любой)"),
            ];
        P
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        // Порт 0 — exec «далее» (data-значения не имеет).
        let Some(d) = cx.payload::<BgEvent>() else {
            return Some(BgValue::Str(String::new()));
        };
        Some(match port {
            1 => BgValue::Str(d.str_of("value").to_string()),
            _ => BgValue::Str(d.str_of("path").to_string()),
        })
    }
}
