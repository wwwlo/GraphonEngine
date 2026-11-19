//! Домен behavior-графов «Игровой UI» (Этап 1, docs/ui.md): запись/чтение
//! свойств элементов канваса. Значения — через data-пины (динамика из
//! графа); путь — параметром. Хост адресует канвас своей сущности (Этап 3:
//! у носителя с компонентом Canvas) либо глобальный UI сцены. События UI
//! приходят шиной: EV_UI_CLICK/EV_UI_HOVER ловятся обычной нодой
//! «При событии» по имени (фильтр), адрес — target сущности канваса.

use graphon_behavior::{
    data_in, data_out, exec_port, BgNode, BgNodeCategory, BgNodeDef, BgParamDefault, BgParamSpec,
    BgParamType, BgPort, BgType, BgValue, EvalCx, ExecCx,
};

pub fn ui_defs() -> Vec<std::sync::Arc<dyn BgNodeDef>> {
    vec![
        std::sync::Arc::new(UiSetText),
        std::sync::Arc::new(UiSetNumber),
        std::sync::Arc::new(UiSetVisible),
        std::sync::Arc::new(UiSetColor),
        std::sync::Arc::new(UiGetText),
        std::sync::Arc::new(UiGetNumber),
        std::sync::Arc::new(UiGetBool),
        std::sync::Arc::new(UiPlayAnim),
        std::sync::Arc::new(UiStopAnim),
    ]
}

const SET_PORTS: &[BgPort] = &[
    exec_port("пуск"),
    data_in("значение", BgValue::Str(String::new())),
];
const SET_NUM_PORTS: &[BgPort] = &[exec_port("пуск"), data_in("значение", BgValue::F32(0.0))];
const SET_BOOL_PORTS: &[BgPort] = &[exec_port("пуск"), data_in("значение", BgValue::Bool(true))];
const SET_COLOR_PORTS: &[BgPort] =
    &[exec_port("пуск"), data_in("значение", BgValue::Vec3([1.0, 1.0, 1.0]))];
const SET_OUT: &[BgPort] = &[exec_port("далее")];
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
        if let Err(e) = cx.host.ui_set_property(cx.self_id, &path, BgValue::Str(value)) {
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
        if let Err(e) = cx.host.ui_set_property(cx.self_id, &path, BgValue::F32(value)) {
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
        let path = node.param_str_or("path", "panel.visible");
        if let Err(e) = cx.host.ui_set_property(cx.self_id, &path, BgValue::Bool(value)) {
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
        if let Err(e) = cx.host.ui_set_property(cx.self_id, &path, BgValue::Vec3(value)) {
            log::warn!("ui-set-color «{path}»: {e}");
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
    const P: &[BgParamSpec] = &[BgParamSpec::with_default(
        "anim",
        BgParamType::Str,
        BgParamDefault::Str("fade_in"),
    )
    .with_label("анимация")
    .with_hint("имя из .gui (animations:) канваса этой сущности")];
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
