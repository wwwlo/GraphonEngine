//! Контекст кадра и хост-интерфейс: то, что граф видит о мире, без знания
//! о конкретном мире (развязка ядра от graphon_app). Мировая шина событий
//! конвертируется в [`BgEvent`] на тике; ввод — реализацией [`BgInput`].

use crate::model::BgCustomData;

/// Событие кадра в терминах ядра (набор — ровно то, что читают
/// событийные ноды; лишнего не возим). Conversions GameEvent→BgEvent —
/// на стороне graphon_app.
#[derive(Clone, Debug, PartialEq)]
pub enum BgEvent {
    /// Начало столкновения физики с участием сущностей (a, b, импульс).
    CollisionStart { a: u64, b: u64, impulse: f32 },
    /// Сущность умерла (переменная здоровья дошла до нуля).
    Death { entity: u64 },
    /// Урон по цели (источник, величина).
    Damage {
        target: u64,
        killer: u64,
        amount: f32,
    },
    /// Пользовательское событие (связь графов): имя + payload
    /// [`BgCustomData`] + адресат (0 — всем).
    Custom {
        name: String,
        sender: u64,
        target: u64,
        data: BgCustomData,
    },
    /// Сработало анимационное событие клипа (сущность, индекс клипа).
    Anim { entity: u64, clip: u32 },
    /// Запись анимационной машины доиграла до конца.
    MachineFinished { entity: u64, entry: String },
    /// Событие клипа записи машины.
    MachineAnimEvent {
        entity: u64,
        entry: String,
        event: String,
    },
    /// Маркер записи машины (время записи пересекло маркер .geam).
    MachineMarker {
        entity: u64,
        entry: String,
        marker: String,
    },
}

/// Снимок ввода кадра в терминах ядра: map-независимый доступ по именам
/// действий/осей. Реализуется состоянием ввода graphon_app (грани нажатий
/// собираются там же).
pub trait BgInput {
    /// Действие зажато.
    fn action_down(&self, _name: &str) -> bool {
        false
    }
    /// Грань «не зажато → зажато» в этом кадре (авто-повтор не тикает).
    fn action_pressed(&self, _name: &str) -> bool {
        false
    }
    /// Ось карты ввода (−1..1).
    fn axis(&self, _name: &str) -> f32 {
        0.0
    }
}

/// Контекст кадра: то, что скрипт видит о кадре. Собирается хостом на
/// тик и живёт всё исполнение (события шины — снимок кадра).
pub struct BgFrame<'a> {
    /// Дельта кадра (сек).
    pub dt: f32,
    /// Игровое время Play (сек от старта; пауза не тикает).
    pub play_time: f32,
    /// Снимок ввода кадра (нажатия-грани — для OnKey/ActionPressed).
    pub input: &'a dyn BgInput,
    /// События шины кадра.
    pub events: &'a [BgEvent],
    /// Трассировка отладчика графов: писать ли события/значения в
    /// [`crate::runtime::BgTrace`].
    pub trace: bool,
}

/// Хост исполнения: адресуемый дефами узлов мир (мутируют только
/// ноды-действия; data-подграф чистый, кроме read-нод — они берут `&dyn
/// BgHost` через [`crate::cx::EvalCx::as_any`]). Реализуется `World` в
/// graphon_app; тесты — фейком.
pub trait BgHost: std::any::Any {
    /// Публиковать событие в шину кадра (нода «Отправить событие»).
    /// Реализация решает, видно ли событие в текущий кадр.
    fn post_event(&mut self, ev: BgEvent);

    /// Даункаст к конкретной реализации — мост переходного периода:
    /// доменные рукава, ещё не разложенные на методы хоста, работают с
    /// `World` напрямую.
    fn as_any(&self) -> &dyn std::any::Any;
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
}
