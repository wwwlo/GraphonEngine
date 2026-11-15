//! Контекст кадра и хост-интерфейс: то, что граф видит о мире, без знания
//! о конкретном мире (развязка ядра от graphon_app). Мировая шина событий
//! конвертируется в [`BgEvent`] на тике; ввод — реализацией [`BgInput`].

use crate::model::{BgCustomData, BgValue};
use std::collections::BTreeMap;

/// Событие кадра в терминах ядра: поля — байт-паритет с мировой шиной
/// GameEvent (graphon_app конвертирует 1:1; лишние для нод поля — killer,
/// layer — возятся для этого паритета и тестов).
#[derive(Clone, Debug, PartialEq)]
pub enum BgEvent {
    /// Начало столкновения физики с участием сущностей (a, b, импульс).
    CollisionStart { a: u64, b: u64, impulse: f32 },
    /// Контакт пар закончился (расстались/тело удалено).
    CollisionStop { a: u64, b: u64 },
    /// Сущность умерла (переменная здоровья дошла до нуля; killer —
    /// нанёсший последний урон, 0 — среда).
    Death { entity: u64, killer: u64 },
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
    /// Сработало анимационное событие клипа (сущность, слой, индекс клипа).
    Anim { entity: u64, layer: u32, clip: u32 },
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
    /// Дельта мыши за кадр (dx, dy), px.
    fn look(&self) -> (f32, f32) {
        (0.0, 0.0)
    }
    /// Игровые оси движения: [forward, strafe, up] (−1..1).
    fn move_axes(&self) -> [f32; 3] {
        [0.0; 3]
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

    // ─── Мир-операции для яровых дефов (этап декомпозиции: трансформы,
    // ── спавн, удаление идут в ядро поверх этих методов — trait-путь
    // ── без downcast) ──

    /// Позиция сущности в мире (None — не найдена).
    fn entity_position(&self, id: u64) -> Option<glam::Vec3>;
    /// Сдвиг сущности (дельта к позиции).
    fn translate(&mut self, id: u64, delta: glam::Vec3);
    /// Поворот сущности (дельта к Эйлеру YXZ, градусы).
    fn rotate_deg(&mut self, id: u64, delta_deg: glam::Vec3);
    /// Включить/выключить сущность.
    fn set_enabled(&mut self, id: u64, on: bool);
    /// Телепорт сущности в точку (масштаб 1, поворот сохраняется).
    fn set_position(&mut self, id: u64, pos: glam::Vec3);
    /// Поставить игровую камеру «смотреть из точки на цель».
    fn camera_look_at(&mut self, eye: glam::Vec3, at: glam::Vec3);
    /// Сдвиг персонажа капсульным контроллером; Some(grounded) — физика
    /// активна, None — нет контроллера.
    fn move_character(
        &mut self,
        id: u64,
        delta: glam::Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
    ) -> Option<bool>;
    /// Заспавнить объект с опциональным .geb-скриптом (стартовые значения
    /// переменных — карта params) и кинематической капсулой-коллайдером.
    /// Возвращает id спавна (0 — не спавнилось).
    fn spawn_script_object(
        &mut self,
        mesh: &str,
        pos: glam::Vec3,
        collider: bool,
        script: Option<&str>,
        params: &BTreeMap<String, BgValue>,
    ) -> u64;
    /// Заспавнить точечный свет; возвращает id.
    fn spawn_light(
        &mut self,
        pos: glam::Vec3,
        color: glam::Vec3,
        intensity: f32,
        radius: f32,
    ) -> u64;
    /// Удалить сущность (отложенно до конца тика — хвосты веток доживают
    /// кадр).
    fn destroy_entity(&mut self, id: u64);
}
