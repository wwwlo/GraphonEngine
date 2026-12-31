//! Общая палитра и константы UI редактора (этапы 11–12, 29).
//!
//! Цвета подобраны в «Параметрах»/«Иерархии» и разошлись копиями по панелям;
//! здесь единый источник — менять только тут. Токены сгруппированы по роли:
//! «текст», «статусы», «пины графов», «оси гизмо», «семантические иконки».
//! Контраст проверен расчётом WCAG против дефолтных фонов egui dark
//! (окно ~#1e1e1e, панель ~#262626, канвас ~#17181b): текст ≥ 4.5:1,
//! значимые не-текстовые элементы ≥ 3:1.

use egui::Color32;

pub(crate) mod typed_wire;

/// Стиль snarl-холста (шейдер-граф, визуальный скрипт) из токенов темы:
/// фон нод, обводка, холст, сетка, выделение — акцент.
pub(crate) fn snarl_style(wires: crate::editor_settings::WirePresentation) -> egui_snarl::ui::SnarlStyle {
    let mut style = egui_snarl::ui::SnarlStyle::default();
    style.node_frame = Some(
        egui::Frame::NONE
            .fill(SNARL_NODE_FILL)
            .stroke(egui::Stroke::new(1.0, SNARL_NODE_STROKE))
            .corner_radius(6),
    );
    style.bg_frame = Some(egui::Frame::NONE.fill(SNARL_CANVAS));
    style.bg_pattern_stroke = Some(egui::Stroke::new(1.0, SNARL_GRID));
    style.select_stoke = Some(egui::Stroke::new(1.0, ACCENT));
    style.select_fill = Some(ACCENT_FILL);
    // Провода заметнее (как в ASE) — на тёмном холсте однопиксельные теряются.
    style.wire_width = Some(2.0);
    style.wire_style = Some(wires.routing.snarl_style());
    style.wire_typed = Some(wires.typed);
    style.wire_arrows = Some(wires.arrows);
    // Пин явно (дефолт interact_size*0.6 ≈ 14px — крупный и налезает на
    // подпись выхода).
    style.pin_size = Some(SNARL_PIN_SIZE);
    // Треугольник сворачивания шейдер-граф рисует сам (меньше и ниже
    // родной icon_width-иконки); поведение panels включают обратно.
    style.collapsible = Some(false);
    style
}

// ─── Акцент и навигация ──────────────────────────────────────────────────

/// Акцентный синий: выделение, активные иконки, рамки.
pub const ACCENT: Color32 = Color32::from_rgb(0x38, 0xa0, 0xff);

/// Тот же акцент с прозрачностью: заливка рамки box-select.
pub const ACCENT_FILL: Color32 = Color32::from_rgba_unmultiplied_const(0x38, 0xa0, 0xff, 26);

/// Фон под курсором: подсветка строк и иконок.
pub const HOVER_BG: Color32 = Color32::from_rgb(0x37, 0x39, 0x3d);

/// Зелёный узлов: пустышки в «Иерархии», сцены в браузере ассетов.
pub const NODE_COLOR: Color32 = Color32::from_rgb(0x9f, 0xd0, 0x7f);

/// Жёлтая маркерная активность (выделенная нода, метки таймлайна).
pub const HIGHLIGHT: Color32 = Color32::from_rgb(0xf0, 0xc8, 0x50);

/// Фон кнопки «Стоп» во время Play.
pub const STOP_FILL: Color32 = Color32::from_rgb(0x1e, 0x60, 0x9e);

// ─── Текст и приглушённые значки ─────────────────────────────────────────

/// Сильный текст/иконка (заголовки, активные глифы). ≥ 4.5:1 на фонах.
pub const TEXT_STRONG: Color32 = Color32::from_rgb(0xe8, 0xea, 0xee);

/// Приглушённый серый: неактивные иконки, вторичный текст. ≥ 4.5:1.
pub const GHOST: Color32 = Color32::from_rgb(0x8a, 0x8e, 0x96);

/// «Скрытый» глиф (глаз скрытой строки): специально тусклее, но ≥ 3:1 —
/// состояние не должно исчезать.
pub const ICON_FAINT: Color32 = Color32::from_rgb(0x72, 0x77, 0x7f);

// ─── Статусы (success / warning / error) ─────────────────────────────────

/// Статус «успешно» (сводки проверок, зелёные подписи).
pub const STATUS_OK: Color32 = Color32::from_rgb(0x80, 0xd0, 0x80);

/// Статус «ошибка» (валидация, отчёты, сохранение не удалось).
pub const STATUS_ERROR: Color32 = Color32::from_rgb(0xe0, 0x70, 0x60);

/// Статус «предупреждение» (amber; сводки, ошибки парсинга).
pub const STATUS_WARN: Color32 = Color32::from_rgb(0xd0, 0xa0, 0x40);

/// Обводка ноды, исполненной в последнем тике (оверлей отладчика
/// behavior-графов): обводка обводит рамку ноды, альфа — свежесть exec.
pub const BG_DEBUG_EXEC: Color32 = Color32::from_rgb(0x50, 0xc8, 0x60);

/// Насыщенный amber: конфликт имён, неполный контракт, чужие параметры.
pub const STATUS_WARN_HI: Color32 = Color32::from_rgb(0xe0, 0xa0, 0x40);

/// Приглушённое уведомление (нет параметров у родительского графа).
pub const STATUS_WARN_SOFT: Color32 = Color32::from_rgb(0xd0, 0xb0, 0x60);

// ─── Пины нодовых графов (общая палитра SgType/BgType) ───────────────────
// Единая семантика: exec — красный; скаляры — серый; векторы — тёплые;
// булевы и entity — холодные. Vec2 получил собственный синий, чтобы не
// сливаться с зелёным булевых.

/// Цвет пина exec-потока (визуальный скрипт, иконки .geb).
pub const PIN_EXEC: Color32 = Color32::from_rgb(0xe0, 0x60, 0x50);

/// Пин «число/скаляр».
pub const PIN_SCALAR: Color32 = Color32::from_rgb(0xa0, 0xa6, 0xb0);

/// Пин «булево» (визуальный скрипт).
pub const PIN_BOOL: Color32 = Color32::from_rgb(0x8a, 0xc0, 0x8a);

/// Пин vec2 (шейдер-граф).
pub const PIN_VEC2: Color32 = Color32::from_rgb(0x58, 0xa8, 0xd8);

/// Пин vec3/цвет.
pub const PIN_VEC3: Color32 = Color32::from_rgb(0xd8, 0xa8, 0x68);

/// Пин vec4.
pub const PIN_VEC4: Color32 = Color32::from_rgb(0xc0, 0x78, 0x78);

/// Пин «булево» (шейдер-граф) и его векторные градации.
pub const PIN_BOOLV: Color32 = Color32::from_rgb(0x9a, 0x8e, 0xdc);
/// Пин boolvec2.
pub const PIN_BOOLV2: Color32 = Color32::from_rgb(0x86, 0x7c, 0xcc);
/// Пин boolvec3.
pub const PIN_BOOLV3: Color32 = Color32::from_rgb(0x74, 0x6a, 0xbc);
/// Пин boolvec4.
pub const PIN_BOOLV4: Color32 = Color32::from_rgb(0x62, 0x58, 0xac);
/// Пин состояния сэмплера (шейдер-граф) — лавандовый, рядом с bool-семейством.
pub const PIN_SAMPLER: Color32 = Color32::from_rgb(0xb0, 0x7a, 0xd8);

/// Пин mat4x4f (fn-пины .gsf, волна .gsf-3) — бирюзовый.
pub const PIN_MATRIX: Color32 = Color32::from_rgb(0x50, 0xc8, 0xb8);

/// Пин текстуры-объекта (texture_2d_array, волна «Texture2D-пины») — травяной.
pub const PIN_TEXTURE: Color32 = Color32::from_rgb(0x8a, 0xc8, 0x60);

/// Пин «сущность» (визуальный скрипт).
pub const PIN_ENTITY: Color32 = Color32::from_rgb(0xa8, 0x88, 0xd8);

// ─── Оси гизмо (конвенция X/Y/Z каналов) ─────────────────────────────────

pub const AXIS_X: Color32 = Color32::from_rgb(215, 60, 50);
pub const AXIS_Y: Color32 = Color32::from_rgb(70, 200, 90);
pub const AXIS_Z: Color32 = Color32::from_rgb(70, 120, 235);
/// Квад плоскости XZ (каноничный жёлтый плоскости).
pub const PLANE_XZ: Color32 = Color32::from_rgb(235, 200, 70);
/// Равномерный масштаб — белый, как центральная точка.
pub const SCALE_CENTER: Color32 = Color32::from_rgb(240, 240, 240);

// ─── Семантические цвета типов сущностей (значки, строки) ────────────────

pub const ICON_LIGHT: Color32 = Color32::from_rgb(0xff, 0xd5, 0x4d);
pub const ICON_SPOT: Color32 = Color32::from_rgb(0xff, 0xa5, 0x3d);
pub const ICON_EMITTER: Color32 = Color32::from_rgb(0x4d, 0xc8, 0xff);
pub const ICON_PARTICLES: Color32 = Color32::from_rgb(0xff, 0x8c, 0x4d);
pub const ICON_GROUP: Color32 = Color32::from_rgb(0xc8, 0xcc, 0xd4);
pub const ICON_CAMERA: Color32 = Color32::from_rgb(0xb0, 0x7c, 0xff);
pub const ICON_DECAL: Color32 = Color32::from_rgb(0x7c, 0xe0, 0x8c);
pub const ICON_POSTVOL: Color32 = Color32::from_rgb(0xe0, 0x7c, 0xc8);
pub const ICON_FOGVOL: Color32 = Color32::from_rgb(0x9e, 0xc4, 0xe8);
/// Reflection-проба (зеркальная сфера): бирюзовый.
pub const ICON_REFLPROBE: Color32 = Color32::from_rgb(0x8e, 0xd8, 0xd2);
pub const ICON_SCRIPT: Color32 = Color32::from_rgb(0x8f, 0xb8, 0xff);
/// Узел «Мир» в «Иерархии».
pub const ICON_WORLD: Color32 = Color32::from_rgb(0x7e, 0xb8, 0xe8);
/// Папки в Content Browser.
pub const FOLDER: Color32 = Color32::from_rgb(0xd9, 0xa9, 0x4b);
/// Ноты звука/заметки в мини-превью.
pub const NOTE: Color32 = Color32::from_rgb(0xc8, 0x9b, 0x3c);

// ─── Snarl-холсты (шейдер-граф, визуальный скрипт) ───────────────────────

/// Фон ноды snarl (чуть светлее канваса).
pub const SNARL_NODE_FILL: Color32 = Color32::from_rgb(0x2f, 0x32, 0x37);
/// Обводка ноды snarl.
pub const SNARL_NODE_STROKE: Color32 = Color32::from_rgb(0x3a, 0x3c, 0x42);
/// Фон холста snarl (темнее окон).
pub const SNARL_CANVAS: Color32 = Color32::from_rgb(0x16, 0x17, 0x1a);
/// Тон сетки фона snarl-холста.
pub const SNARL_GRID: Color32 = Color32::from_rgb(0x2a, 0x2c, 0x31);

/// Рерут Unity-стиля: левая (входная) половина капсулы — темнее.
pub const REROUTE_LEFT: Color32 = Color32::from_rgb(0x28, 0x2a, 0x2e);
/// Правая (выходная) половина капсулы рерута — светлее.
pub const REROUTE_RIGHT: Color32 = Color32::from_rgb(0x38, 0x3b, 0x41);
/// Заливка кольца-пина рерута.
pub const REROUTE_PIN_FILL: Color32 = Color32::from_rgb(0x1a, 0x1b, 0x1e);
/// Ободок кольца-пина рерута в покое (под наведением — ACCENT).
pub const REROUTE_RING: Color32 = Color32::from_rgb(0x6b, 0x6f, 0x76);
/// Светлая точка в центре пина рерута.
pub const REROUTE_DOT: Color32 = Color32::from_rgb(0xd9, 0xdb, 0xde);

/// Категория ноды шейдер-графа → цвет шапки (стиль Amplify Shader Editor:
/// цветная полоса-заголовок кодирует тип ноды). Категории повторяют группы
/// палитры «Ноды» (NODE_MENU) — цвет ноды на холсте = раздел палитры.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SnarlCat {
    /// Выход поверхности (master-нода ASE — зелёная).
    Master,
    /// Константы.
    Const,
    /// Параметры графа/материала.
    Param,
    /// Математика и векторная сборка.
    Math,
    /// Текстуры и экран.
    Texture,
    /// Входы, освещение, хелперы движка, compute-чтения.
    Input,
    /// Логика и ветвления.
    Logic,
    /// Циклы, функции, свободные вызовы/записи, подграфы.
    Flow,
    /// Заметки-стикеры (SG27a) — цвет задаёт сама нода, шапка не красится.
    Note,
    /// Неизвестная нода.
    Default,
}

/// Минимальная ширина ноды шейдер-графа (как в Blender — узлы примерно
/// одной ширины): шапка задаёт нижнюю границу, длинные заголовки/подписи
/// пинов ноду расширяют.
pub const SNARL_NODE_MIN_WIDTH: f32 = 140.0;

/// Размер круглого пина snarl (диаметр). Явно задан, чтобы подпись выхода
/// знала отступ (пин + зазор) и не перекрывалась кружком.
pub const SNARL_PIN_SIZE: f32 = 10.0;

/// Заливка шапки ноды по категории: приглушённые тёмные тона — белый жирный
/// текст читается на любом, категории различимы на тёмном холсте.
pub fn snarl_header_fill(cat: SnarlCat) -> Color32 {
    match cat {
        SnarlCat::Master => Color32::from_rgb(0x3d, 0x6b, 0x47),
        SnarlCat::Const => Color32::from_rgb(0x58, 0x3c, 0x8a),
        SnarlCat::Param => Color32::from_rgb(0x6b, 0x3f, 0x82),
        SnarlCat::Math => Color32::from_rgb(0x2f, 0x4e, 0x82),
        SnarlCat::Texture => Color32::from_rgb(0x82, 0x57, 0x2c),
        SnarlCat::Input => Color32::from_rgb(0x2c, 0x62, 0x5e),
        SnarlCat::Logic => Color32::from_rgb(0x82, 0x3c, 0x3c),
        SnarlCat::Flow => Color32::from_rgb(0x7d, 0x6b, 0x2c),
        // Заметки красятся цветом самой ноды — ветка для полноты матча.
        SnarlCat::Note => Color32::from_rgb(0x8a, 0x74, 0x2c),
        SnarlCat::Default => Color32::from_rgb(0x3a, 0x41, 0x4b),
    }
}

// ─── Размеры ─────────────────────────────────────────────────────────────

/// Сторона квадратной иконки-переключателя (углы панелей, столбик окон).
pub const ICON_SIZE: f32 = 22.0;

/// Отступ под пин-кнопку в заголовке плавающего окна.
pub const PIN_OVERLAY_OFFSET: f32 = 52.0;
