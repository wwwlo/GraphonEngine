//! Ассет «Анимационной машины» `.geam`: записи, условия и граф переходов.
//!
//! Запись — клип/blend-space или вложенная машина с СВОИМИ кривыми
//! смешивания. По команде behavior-графа («Машина: играть»), условию,
//! exit-time или auto-next цель входит в стек по своей кривой, остальные
//! активные источники гаснут по своим кривым выхода. Any State задаётся
//! `from: "*"`; точные рёбра имеют приоритет.
//!
//! Формат нативный, как у `.gecv`/`.genla`: файл и есть рантайм.
//! Каноническая запись — `to_geam_string`, круговой тест внизу.

use serde::{Deserialize, Serialize};

use graphon_render::anim::BlendCurve;

pub const GEAM_VERSION: u32 = 1;

/// Запись машины: одна анимация + её кривые смешивания.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MachineEntry {
    /// Имя записи — его указывают ноды behavior-графа.
    #[serde(default)]
    pub name: String,
    /// Клип скина: имя или тег (резолвится как `bg_play_anim_str`,
    /// play.rs) — числовая строка = legacy-индекс.
    #[serde(default)]
    pub clip: String,
    /// Луп по кругу; false — по концу держит последний кадр.
    #[serde(default = "default_looped")]
    pub looped: bool,
    /// Длительность входа, сек (вес 0→1 по fade_in_curve).
    #[serde(default = "default_fade_in")]
    pub fade_in: f32,
    /// Кривая входа: ключи (t 0..1, прогресс) — значение кривой есть
    /// прогресс перехода (как ease), вес = from + (to−from)·curve(p).
    /// Линейный вход — ключи (0,0)→(1,1). Пусто — Smoothstep (дефолт
    /// кроссфейдов контроллера).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fade_in_curve: Vec<(f32, f32)>,
    /// Длительность выхода, сек (вес →0 по fade_out_curve) — применяется,
    /// когда другая запись машины вытесняет эту.
    #[serde(default = "default_fade_out")]
    pub fade_out: f32,
    /// Кривая выхода: ключи (t 0..1, прогресс) — ТЕ ЖЕ rising-ключи, что у
    /// входа: вес = 1 − curve(p) (для from=1,to=0). Линейный выход —
    /// (0,0)→(1,1). Пусто — Smoothstep. Ключи «от 1 к 0» здесь НЕ
    /// рисуют падение веса — curve(p) идёт в формулу напрямую.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fade_out_curve: Vec<(f32, f32)>,
    /// Авто-переход по концу (Этап B): не-луп доиграл — стек уходит на
    /// запись `next` (вход по её fade_in, выход по fade_out текущей).
    /// Имя записи машины; самоссылка игнорируется (play_full не ресетит
    /// время). Прямой аналог `next` у секций-монтажей (controller.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    /// Root motion записи (Этап D): false глушит перенос корня, даже если
    /// клип несёт root-трансляцию (один клип в двух записях: «в движении» /
    /// «на месте»). true — наследовать гейт клипа (как до Этапа D).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub root_motion: bool,
    /// Этап H: вложенная машина вместо прямого источника. Путь — относительно
    /// `assets/`; пустой `entry` означает первую запись дочернего ассета.
    /// Дочерняя машина работает на слое и с маской корневого ассета.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submachine: Option<MachineSubmachine>,
    /// Маркеры записи (Этап E): именованные точки на таймлайне записи —
    /// footstep/hit-frame/звук. Время — в секундах от начала клипа (та же
    /// база, что у AnimEvent). Срабатывание — по пересечению границей кадра;
    /// у лупа — каждый круг. У спейс-записей игнорируются (как и детект
    /// конца: у спейсов таймлайна записи нет).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<MachineMarker>,
}

/// Ссылка записи на вложенную `.geam` (Этап H).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct MachineSubmachine {
    /// Путь к дочернему ассету относительно `assets/`.
    #[serde(default)]
    pub asset: String,
    /// Стартовая запись; пусто — первая запись дочернего ассета.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub entry: String,
}

/// Маркер записи (Этап E): именованная точка времени записи.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MachineMarker {
    /// Имя маркера — его фильтрует нода «Машина: маркер».
    #[serde(default)]
    pub name: String,
    /// Время в секундах от начала клипа (не нормированная доля).
    #[serde(default)]
    pub at: f32,
}

impl Default for MachineEntry {
    fn default() -> Self {
        Self {
            name: String::new(),
            clip: String::new(),
            looped: true,
            fade_in: default_fade_in(),
            fade_in_curve: Vec::new(),
            fade_out: default_fade_out(),
            fade_out_curve: Vec::new(),
            next: None,
            root_motion: true,
            submachine: None,
            markers: Vec::new(),
        }
    }
}

impl MachineEntry {
    /// Кривая входа для контроллера (пустой список → Smoothstep).
    pub fn fade_in_blend(&self) -> BlendCurve {
        blend_of(&self.fade_in_curve)
    }

    /// Кривая выхода для контроллера (пустой список → Smoothstep).
    pub fn fade_out_blend(&self) -> BlendCurve {
        blend_of(&self.fade_out_curve)
    }
}

fn blend_of(keys: &[(f32, f32)]) -> BlendCurve {
    if keys.is_empty() {
        BlendCurve::Smoothstep
    } else {
        BlendCurve::from_keys(keys.to_vec())
    }
}

/// Режим слияния слоя машины с нижними слоями (Этап H).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum MachineLayerMode {
    /// Перезапись покрытых каналов — прежнее поведение.
    #[default]
    Overwrite,
    /// Дельта от rest-позы поверх результата нижних слоёв.
    Additive,
}

/// Ассет `.geam`: записи машины на скелет.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MachineAsset {
    #[serde(
        default = "default_version",
        skip_serializing_if = "is_version_current"
    )]
    pub version: u32,
    /// Имя скелета (`Skeleton::name`) — подсказка/фильтр, как в `.genla`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub skeleton: String,
    /// Слой аниматора машины (Этап D): 0 = база (прежнее поведение), 1+ =
    /// верх тела/оверлеи поверх базовой локомоции. Кап слоёв —
    /// `MAX_ANIM_LAYERS` рендера (4).
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub layer: u8,
    /// Этап H: overwrite или additive поверх нижних слоёв.
    #[serde(default, skip_serializing_if = "is_overwrite_mode")]
    pub mode: MachineLayerMode,
    /// Этап H: маска слоя — кость и всё её поддерево. None/пусто — весь
    /// скелет. Вложенная машина наследует слой и маску родителя.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_bone: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<MachineEntry>,
    /// Оверрайды кроссфейдов пар A→B (Этап C): когда «разные пары из одной
    /// записи требуют разной формы». Лег до дефолтного fade_out записи
    /// from: `fade` (длительность) и/или `curve` (ключи, пусто = дефолт
    /// записи; сама запись наследует FOREIGN/свой дефолт без пары).
    /// `conditions` (Этап D) непустые превращают строку в ребро графа
    /// состояний: когда все условия true, стек уходит в `to`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transitions: Vec<MachineTransition>,
    /// Параметры графа состояний (Этап D): объявление с дефолтами
    /// (Unity-style). Рантайм-значения живут в MachinePlayback и сбрасываются
    /// при назначении машины / входе в Play.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<MachineParam>,
}

/// Оверрайд кроссфейда для конкретной пары записей (Этап C) + ребро графа
/// состояний (Этап D, непустые `conditions`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MachineTransition {
    /// Запись, чей выход переопределяется.
    #[serde(default)]
    pub from: String,
    /// Запись, ПРИ ВХОДЕ в которую применяется оверрайд.
    #[serde(default)]
    pub to: String,
    /// Длительность выхода from вместо её fade_out (None — наследовать).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade: Option<f32>,
    /// Кривая выхода (ключи t/прогресс, rising как у fade_in_curve);
    /// пусто — кривая fade_out записи from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub curve: Vec<(f32, f32)>,
    /// Условия ребра (Этап D): когда список непуст и все условия true —
    /// переход срабатывает немедленно (проверка каждый кадр в update).
    /// Пусто — строка лишь оверрайдит форму кроссфейда пары (Этап C).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<MachineCondition>,
    /// F5: ждать заданную нормированную фазу текущего клипа перед переходом.
    /// Условия проверяются в момент пересечения фазы; без них переход
    /// срабатывает по одному exit-time. У лупа пересечение учитывает wrap.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_exit_time: bool,
    /// Нормированная фаза выхода (0..1). Имеет смысл при `has_exit_time`.
    #[serde(
        default = "default_exit_time",
        skip_serializing_if = "is_default_exit_time"
    )]
    pub exit_time: f32,
}

/// Значение параметра машины (Этап D): float или bool (развилка с
/// пользователем; int/trigger не делаем). Untagged — как BgValue: в YAML
/// пишется голым `0.5` / `true` (тегированные ньютайпы serde_yaml_ng
/// не сериализует); порядок вариантов важен — F32 первым.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(untagged)]
pub enum MachineParamValue {
    F32(f32),
    Bool(bool),
}

impl Default for MachineParamValue {
    fn default() -> Self {
        MachineParamValue::F32(0.0)
    }
}

impl MachineParamValue {
    /// Оценка условия против значения параметра. Типы должны совпадать
    /// (иначе false — валидация редактора ловит заранее). Bool допускает
    /// только равенство/неравенство.
    pub fn check(&self, op: MachineCondOp, rhs: &MachineParamValue) -> bool {
        match (self, rhs) {
            (MachineParamValue::F32(a), MachineParamValue::F32(b)) => match op {
                MachineCondOp::Less => a < b,
                MachineCondOp::LessEq => a <= b,
                MachineCondOp::Eq => (a - b).abs() < 1e-6,
                MachineCondOp::NotEq => (a - b).abs() >= 1e-6,
                MachineCondOp::GreaterEq => a >= b,
                MachineCondOp::Greater => a > b,
            },
            (MachineParamValue::Bool(a), MachineParamValue::Bool(b)) => match op {
                MachineCondOp::Eq => a == b,
                MachineCondOp::NotEq => a != b,
                _ => false,
            },
            _ => false,
        }
    }
}

/// Объявление параметра графа состояний (Этап D): имя + дефолт. Рантайм —
/// в MachinePlayback.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MachineParam {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub value: MachineParamValue,
}

/// Оператор условия перехода (Этап D). Bool-параметры допускают только
/// равенство/неравенство (см. MachineParamValue::check).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum MachineCondOp {
    #[default]
    Greater,
    Less,
    LessEq,
    Eq,
    NotEq,
    GreaterEq,
}

/// Одно условие ребра: параметр op значение. Все условия ребра — AND.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MachineCondition {
    #[serde(default)]
    pub param: String,
    #[serde(default)]
    pub op: MachineCondOp,
    #[serde(default)]
    pub value: MachineParamValue,
}

impl Default for MachineTransition {
    fn default() -> Self {
        Self {
            from: String::new(),
            to: String::new(),
            fade: None,
            curve: Vec::new(),
            conditions: Vec::new(),
            has_exit_time: false,
            exit_time: default_exit_time(),
        }
    }
}

impl MachineTransition {
    /// Кривая выхода для контроллера (пустой список → Smoothstep — как у
    /// записей; длительность выбирает caller).
    pub fn blend(&self) -> BlendCurve {
        blend_of(&self.curve)
    }
}

impl MachineAsset {
    /// Каноническая запись .geam (byte-stable диффы в git, как у .ges/.gecv).
    pub fn to_geam_string(&self) -> Result<String, serde_yaml_ng::Error> {
        serde_yaml_ng::to_string(self)
    }

    pub fn from_geam_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
        serde_yaml_ng::from_str(s)
    }

    /// Пустая машина для «Создать анимационную машину» в браузере.
    pub fn new_empty() -> Self {
        Self {
            version: GEAM_VERSION,
            skeleton: String::new(),
            layer: 0,
            mode: MachineLayerMode::Overwrite,
            start_bone: None,
            entries: Vec::new(),
            transitions: Vec::new(),
            params: Vec::new(),
        }
    }

    /// Запись по имени (ноды графа адресуют записи именами).
    pub fn entry(&self, name: &str) -> Option<&MachineEntry> {
        self.entries.iter().find(|e| e.name == name)
    }

    /// Оверрайд кроссфейда пары A→B (Этап C): сначала точная пара,
    /// затем Any State (`* → B`). Первая подходящая запись в своём классе.
    pub fn transition(&self, from: &str, to: &str) -> Option<&MachineTransition> {
        self.transitions
            .iter()
            .find(|t| t.from == from && t.to == to)
            .or_else(|| {
                self.transitions
                    .iter()
                    .find(|t| t.from == "*" && t.to == to)
            })
    }
}

fn default_version() -> u32 {
    GEAM_VERSION
}

fn is_version_current(v: &u32) -> bool {
    *v == GEAM_VERSION
}

fn default_looped() -> bool {
    true
}

fn default_true() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_overwrite_mode(v: &MachineLayerMode) -> bool {
    *v == MachineLayerMode::Overwrite
}

fn default_exit_time() -> f32 {
    1.0
}

fn is_default_exit_time(v: &f32) -> bool {
    *v == 1.0
}

fn default_fade_in() -> f32 {
    0.25
}

fn default_fade_out() -> f32 {
    0.3
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Дефолтная запись (пустой файл-скелет) парсится и пишется канонично.
    #[test]
    fn geam_round_trip_empty() {
        let a = MachineAsset::new_empty();
        let s = a.to_geam_string().unwrap();
        let b = MachineAsset::from_geam_str(&s).unwrap();
        assert_eq!(a, b);
    }

    /// Полная запись с кривыми: круговая запись/чтение без потерь.
    #[test]
    fn geam_round_trip_full_entry() {
        let a = MachineAsset {
            version: GEAM_VERSION,
            skeleton: "rig".into(),
            layer: 2,
            mode: MachineLayerMode::Additive,
            start_bone: Some("spine".into()),
            entries: vec![
                MachineEntry {
                    name: "idle".into(),
                    clip: "idle".into(),
                    looped: true,
                    fade_in: 0.25,
                    fade_in_curve: vec![(0.0, 0.0), (1.0, 1.0)],
                    fade_out: 0.3,
                    fade_out_curve: vec![(0.0, 0.0), (1.0, 1.0)],
                    next: None,
                    root_motion: true,
                    submachine: None,
                    markers: Vec::new(),
                },
                MachineEntry {
                    name: "hit".into(),
                    clip: "hit".into(),
                    looped: false,
                    fade_in: 0.05,
                    fade_in_curve: Vec::new(),
                    fade_out: 0.5,
                    // Холд на старте, ускорение к концу: прогресс 0 держит
                    // вес, к p=1 доезжает до полного перехода.
                    fade_out_curve: vec![(0.0, 0.0), (0.2, 0.0), (1.0, 1.0)],
                    next: Some("idle".into()),
                    root_motion: false,
                    submachine: None,
                    // Этап E: маркеры удара — хитбокс и звук попадания.
                    markers: vec![
                        MachineMarker {
                            name: "хитбокс".into(),
                            at: 0.1,
                        },
                        MachineMarker {
                            name: "звук".into(),
                            at: 0.12,
                        },
                    ],
                },
            ],
            transitions: vec![
                // Этап C: пара walk→idle выходит не за 0.5 c (дефолт
                // записи walk), а за 2 c линейно (rising-ключи прогресса).
                MachineTransition {
                    from: "walk".into(),
                    to: "idle".into(),
                    fade: Some(2.0),
                    curve: vec![(0.0, 0.0), (1.0, 1.0)],
                    conditions: vec![MachineCondition {
                        param: "speed".into(),
                        op: MachineCondOp::Less,
                        value: MachineParamValue::F32(0.4),
                    }],
                    has_exit_time: true,
                    exit_time: 0.75,
                },
                // Пара без длительности: наследует fade_out from, кривая своя.
                MachineTransition {
                    from: "idle".into(),
                    to: "walk".into(),
                    fade: None,
                    curve: vec![(0.0, 0.0), (0.3, 0.0), (1.0, 1.0)],
                    conditions: Vec::new(),
                    has_exit_time: false,
                    exit_time: 1.0,
                },
            ],
            params: vec![
                MachineParam {
                    name: "speed".into(),
                    value: MachineParamValue::F32(0.0),
                },
                MachineParam {
                    name: "is_aiming".into(),
                    value: MachineParamValue::Bool(false),
                },
            ],
        };
        let s = a.to_geam_string().unwrap();
        let b = MachineAsset::from_geam_str(&s).unwrap();
        assert_eq!(a, b);
        // Пустые кривые не пишутся (дефолт Smoothstep читается без поля).
        assert!(!s.contains("fade_in_curve: []"));
        // Этап E: маркеры записи пишутся в файл.
        assert!(
            s.contains("хитбокс") && s.contains("at:"),
            "маркеры сериализуются"
        );
        assert!(s.contains("has_exit_time: true") && s.contains("exit_time: 0.75"));
        let legacy =
            MachineAsset::from_geam_str("version: 1\ntransitions:\n  - from: idle\n    to: walk\n")
                .unwrap();
        assert!(!legacy.transitions[0].has_exit_time);
        assert_eq!(legacy.transitions[0].exit_time, 1.0);
        // Дефолты не пишутся: layer 0 / root_motion true сериализуются пусто.
        let minimal = MachineAsset::from_geam_str("version: 1\nentries: []\n").unwrap();
        assert_eq!(minimal.layer, 0);
        assert!(minimal.transitions.is_empty() && minimal.params.is_empty());
    }

    /// Пустая кривая → Smoothstep (дефолт совместимости с кроссфейдами).
    #[test]
    fn geam_empty_curve_means_smoothstep() {
        let e = MachineEntry {
            name: "x".into(),
            clip: "x".into(),
            looped: true,
            fade_in: 0.2,
            fade_in_curve: Vec::new(),
            fade_out: 0.2,
            fade_out_curve: vec![(0.0, 0.0), (1.0, 1.0)],
            next: None,
            root_motion: true,
            submachine: None,
            markers: Vec::new(),
        };
        assert_eq!(e.fade_in_blend(), BlendCurve::Smoothstep);
        assert_eq!(
            e.fade_out_blend(),
            BlendCurve::Keys(vec![(0.0, 0.0), (1.0, 1.0)])
        );
    }

    /// Поиск записи по имени (адресация нод графа).
    #[test]
    fn geam_entry_lookup_by_name() {
        let mut a = MachineAsset::new_empty();
        a.entries.push(MachineEntry {
            name: "walk".into(),
            clip: "walk".into(),
            looped: true,
            fade_in: 0.25,
            fade_in_curve: Vec::new(),
            fade_out: 0.3,
            fade_out_curve: Vec::new(),
            next: None,
            root_motion: true,
            submachine: None,
            markers: Vec::new(),
        });
        assert!(a.entry("walk").is_some());
        assert!(a.entry("run").is_none());
    }

    /// F6: Any State — fallback для оверрайда кроссфейда; точная пара
    /// сохраняет приоритет над wildcard.
    #[test]
    fn geam_transition_lookup_prefers_exact_over_any_state() {
        let mut a = MachineAsset::new_empty();
        a.transitions.push(MachineTransition {
            from: "*".into(),
            to: "walk".into(),
            fade: Some(0.7),
            ..Default::default()
        });
        assert_eq!(a.transition("idle", "walk").unwrap().fade, Some(0.7));
        a.transitions.push(MachineTransition {
            from: "idle".into(),
            to: "walk".into(),
            fade: Some(0.2),
            ..Default::default()
        });
        assert_eq!(a.transition("idle", "walk").unwrap().fade, Some(0.2));
        assert_eq!(a.transition("run", "walk").unwrap().fade, Some(0.7));
    }
}
