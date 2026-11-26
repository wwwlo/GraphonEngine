//! Контекст кадра и хост-интерфейс: то, что граф видит о мире, без знания
//! о конкретном мире (развязка ядра от graphon_app). Мировая шина событий
//! конвертируется в [`BgEvent`] на тике; ввод — реализацией [`BgInput`].

use crate::model::BgValue;
use crate::runtime::BgDebugger;
use std::collections::BTreeMap;

/// Имена событий шины мира (graphon_app маппит GameEvent ↔ BgEvent).
pub const EV_COLLISION_START: &str = "collision-start";
/// Конец контакта пары.
pub const EV_COLLISION_STOP: &str = "collision-stop";
/// Урон по цели (sender — источник, target — цель, data: amount).
pub const EV_DAMAGE: &str = "damage";
/// Смерть (target — умерший, sender — нанёсший, 0 — среда).
pub const EV_DEATH: &str = "death";
/// Событие клипа анимации (sender — сущность, data: layer, clip).
pub const EV_ANIM: &str = "anim";
/// Запись машины доиграла (sender — сущность, data: entry).
pub const EV_MACHINE_FINISHED: &str = "machine-finished";
/// Событие клипа записи машины (data: entry, event).
pub const EV_MACHINE_ANIM_EVENT: &str = "machine-anim-event";
/// Маркер записи машины (data: entry, marker).
pub const EV_MACHINE_MARKER: &str = "machine-marker";
/// Клик по элементу игрового UI (Этап 1, docs/ui.md): sender 0 (система),
/// target 0 (всем), data: path — имя элемента, value — подпись кнопки.
pub const EV_UI_CLICK: &str = "ui-click";
/// Наведение указателя на интерактивный элемент UI (data: path).
pub const EV_UI_HOVER: &str = "ui-hover";
/// Событие по временной оси UI-анимации (Этап 4.6): data.path — имя
/// события из `events:` анимации, data.value — имя анимации.
pub const EV_UI_ANIM_EVENT: &str = "ui-anim-event";
/// Значение виджета UI изменилось (CheckBox/Slider): data.path — элемент,
/// data.value — "true"/"false" или число строкой.
pub const EV_UI_CHANGE: &str = "ui-change";

/// Событие кадра в терминах ядра — обобщённое: имя + отправитель +
/// адресат + карта значений. Домен — в имени и ключах карты (конвенция
/// в константах выше и ключах data); ядро знает только форму. Ноды
/// «При событии» ловят ЛЮБОЕ имя по фильтру — доменные источники
/// (on-damage-taken и пр.) — сахар над тем же сканом.
#[derive(Clone, Debug, PartialEq)]
pub struct BgEvent {
    /// Имя события (EV_* или пользовательское).
    pub name: String,
    /// Отправитель (сущность; 0 — система).
    pub sender: u64,
    /// Адресат (0 — всем; «по себе» — target == своя сущность).
    pub target: u64,
    /// Значения события (ключи — конвенция шины).
    pub data: BTreeMap<String, BgValue>,
}

impl BgEvent {
    /// Конструктор-сахар: имя + sender/target + пары (ключ, значение).
    pub fn new(
        name: &str,
        sender: u64,
        target: u64,
        pairs: impl IntoIterator<Item = (&'static str, BgValue)>,
    ) -> Self {
        BgEvent {
            name: name.to_string(),
            sender,
            target,
            data: pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        }
    }

    /// Первое событие кадра с именем `name`, адресованное self (target
    /// 0 или self_id). База источников активации и read-нод.
    pub fn first<'a>(events: &'a [BgEvent], name: &str, self_id: u64) -> Option<&'a BgEvent> {
        events
            .iter()
            .find(|ev| ev.name == name && (ev.target == 0 || ev.target == self_id))
    }

    pub fn f32_of(&self, key: &str) -> f32 {
        match self.data.get(key) {
            Some(BgValue::F32(v)) => *v,
            _ => 0.0,
        }
    }

    pub fn entity_of(&self, key: &str) -> u64 {
        match self.data.get(key) {
            Some(BgValue::Entity(v)) => *v,
            _ => 0,
        }
    }

    pub fn vec3_of(&self, key: &str) -> [f32; 3] {
        match self.data.get(key) {
            Some(BgValue::Vec3(v)) => *v,
            _ => [0.0; 3],
        }
    }

    pub fn flag_of(&self, key: &str) -> bool {
        matches!(self.data.get(key), Some(BgValue::Bool(true)))
    }

    pub fn str_of(&self, key: &str) -> &str {
        match self.data.get(key) {
            Some(BgValue::Str(v)) => v,
            _ => "",
        }
    }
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

/// Настройки капсульного движения в терминах behavior-ядра.
#[derive(Clone, Copy, Debug)]
pub struct BgCharacterSettings {
    /// Максимальный проходимый уклон, радианы.
    pub max_slope_angle: f32,
    pub max_step_height: f32,
    pub stick_to_floor: bool,
    pub stick_distance: f32,
}

impl Default for BgCharacterSettings {
    fn default() -> Self {
        Self {
            max_slope_angle: 50.0f32.to_radians(),
            max_step_height: 0.0,
            stick_to_floor: false,
            stick_distance: 0.3,
        }
    }
}

/// Результат одного капсульного движения.
#[derive(Clone, Copy, Debug, Default)]
pub struct BgCharacterMove {
    pub delta: glam::Vec3,
    pub grounded: bool,
    pub landed: bool,
    pub hit_ceiling: bool,
    pub stepped: bool,
    pub ground_normal: glam::Vec3,
}

/// Результат хитскана хоста: цель, дистанция, точка, нормаль. Точка —
/// origin + dir·dist (считает деф, хост возвращает дистанцию по лучу).
#[derive(Clone, Copy, Debug)]
pub struct BgRayHit {
    pub target: u64,
    pub dist: f32,
    pub point: glam::Vec3,
    pub normal: glam::Vec3,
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
    /// Определения отладчика для этого инстанса (точки остановки/watch).
    /// None — отладка выключена (обычный прогон); Some — ядро проверяет
    /// точки остановки перед шагами активации/Delay и перед вызовом
    /// подграфа (run-graph). Мир прокидывает ссылку на сессионные
    /// определения (живут в EditorSession.behavior_debug).
    pub debug: Option<&'a BgDebugger>,
}

/// Хост исполнения: адресуемый дефами узлов мир (мутируют только
/// ноды-действия; data-подграф чистый, кроме read-нод — они берут `&dyn
/// BgHost` в момент вычисления). Реализуется `World` в graphon_app;
/// тесты — фейком. Все доменные виды (анимация/бой/звук/теги/навигация/
/// чтения) идут в ядро поверх этих методов — downcast'а нет.
pub trait BgHost {
    /// Публиковать событие в шину кадра (нода «Отправить событие», урон,
    /// смерть). Реализация решает, видно ли событие в текущий кадр.
    fn post_event(&mut self, ev: BgEvent);

    // ─── Мир-операции для яровых дефов (трансформы, спавн, удаление) ──

    /// Позиция сущности в мире (None — не найдена).
    fn entity_position(&self, id: u64) -> Option<glam::Vec3>;
    /// Родитель сущности; None — корень или сущность не найдена.
    fn entity_parent(&self, _id: u64) -> Option<u64> {
        None
    }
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
    /// Вертикальный FOV камеры-сущности в градусах.
    fn camera_fov(&self, _id: u64) -> Option<f32> {
        None
    }
    /// Изменить вертикальный FOV камеры-сущности.
    fn set_camera_fov(&mut self, _id: u64, _fov: f32) -> bool {
        false
    }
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

    /// Расширенный ход персонажа. Дефолт сохраняет старые хосты и графы.
    fn move_character_ex(
        &mut self,
        id: u64,
        delta: glam::Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
        _settings: BgCharacterSettings,
    ) -> Option<BgCharacterMove> {
        self.move_character(id, delta, radius, half_height, dt)
            .map(|grounded| BgCharacterMove {
                delta,
                grounded,
                ..Default::default()
            })
    }

    /// Можно ли увеличить капсулу до стоячей высоты с сохранением ступней.
    fn character_can_stand(
        &self,
        _id: u64,
        _radius: f32,
        _current_half_height: f32,
        _standing_half_height: f32,
    ) -> Option<bool> {
        None
    }

    /// Стоит ли персонаж на земле — результат последнего move_character
    /// сущности (None — не персонаж/не ходил). IsGrounded читает; состояние
    /// хранит хост (у контроллера мира), ядро — нет.
    fn character_grounded(&self, _id: u64) -> Option<bool> {
        None
    }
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

    // ─── Мир-данные (read-ноды: Data-категория) ──────────────────────────

    /// Рыскан игровой камеры (радианы) — нода GetCameraYaw.
    fn camera_yaw(&self) -> f32 {
        0.0
    }

    /// Вертикаль гравитации мира Play (м/с²) — нода GetGravityY.
    fn gravity_y(&self) -> f32 {
        0.0
    }

    /// Числовой параметр машины анимации сущности (bool — 1/0); None —
    /// нет машины/параметра. Нода GetMachineParam.
    fn machine_param_f32(&self, id: u64, name: &str) -> Option<f32> {
        let _ = (id, name);
        None
    }

    /// Луч из игровой камеры: (позиция, направление взгляда) — пара для
    /// Raycast. Нода CameraRay.
    fn camera_ray(&self) -> Option<(glam::Vec3, glam::Vec3)> {
        None
    }

    /// Есть ли тег у сущности (иерархический префикс решает хост).
    /// Нода HasTag.
    fn has_tag(&self, id: u64, tag: &str, include_children: bool) -> bool {
        let _ = (id, tag, include_children);
        false
    }

    /// Сущности с тегом (без кеша — разовые запросы; дочерние по
    /// include_children). Нода FindByTag и преследование.
    fn find_by_tag(&self, tag: &str, include_children: bool) -> Vec<u64> {
        let _ = (tag, include_children);
        Vec::new()
    }

    /// То же с кешем хоста (тики каждый кадр — rescan на агента дорог).
    /// Дефолт — разовый запрос без кеша.
    fn find_by_tag_cached(&mut self, tag: &str, include_children: bool) -> Vec<u64> {
        self.find_by_tag(tag, include_children)
    }

    // ─── Теги (динамические, мутации) ────────────────────────────────────

    /// Добавить тег сущности (сразу виден find_by_tag).
    fn add_tag(&mut self, id: u64, tag: &str) {
        let _ = (id, tag);
    }

    /// Снять тег сущности.
    fn remove_tag(&mut self, id: u64, tag: &str) {
        let _ = (id, tag);
    }

    // ─── Переменные сущностей (боевой слой на переменных графа) ─────────

    /// f32-переменная графа ЧУЖОЙ сущности по имени («hp» и прочие).
    /// None — нет графа/переменной или тип не тот (сущность вне боевой
    /// системы). Своя сущность читается из рантайма напрямую.
    fn entity_var_f32(&self, id: u64, name: &str) -> Option<f32> {
        let _ = (id, name);
        None
    }

    /// Записать f32-переменную чужой сущности. false — записи не было
    /// (вне боевой системы).
    fn set_entity_var_f32(&mut self, id: u64, name: &str, value: f32) -> bool {
        let _ = (id, name, value);
        false
    }

    /// Переменная сущности любого типа (None — нет графа/переменной).
    /// Дефолт — f32-сужение: хост, реализовавший только старую пару,
    /// продолжает работать.
    fn entity_var(&self, id: u64, name: &str) -> Option<BgValue> {
        self.entity_var_f32(id, name).map(BgValue::F32)
    }

    /// Запись переменной сущности любого типа (true — записано). Дефолт
    /// проводит только f32-значения (остальные — нет у хоста).
    fn set_entity_var(&mut self, id: u64, name: &str, value: BgValue) -> bool {
        match value {
            BgValue::F32(v) => self.set_entity_var_f32(id, name, v),
            _ => {
                let _ = (id, name);
                false
            }
        }
    }

    // ─── Луч и навигация ─────────────────────────────────────────────────

    /// Хитскан по физическому миру Play (маска слоя shooter решает хост).
    /// Ноды Raycast/Weapon; вызывается из exec-контекста (&mut).
    fn cast_ray(
        &mut self,
        origin: glam::Vec3,
        dir: glam::Vec3,
        max_dist: f32,
        exclude: u64,
    ) -> Option<BgRayHit> {
        let _ = (origin, dir, max_dist, exclude);
        None
    }

    // ─── Игровой UI (Этап 1, docs/ui.md; домен app, ноды ui-*) ───────────

    /// Установить свойство элемента UI — путь "элемент.компонент.поле".
    /// `entity` — сущность-носитель скрипта: у хоста с канвас-компонентом
    /// (Этап 3) адресует канвас сущности, иначе глобальный UI сцены.
    /// Дефолт: UI у хоста нет.
    fn ui_set_property(
        &mut self,
        _entity: u64,
        _path: &str,
        _value: BgValue,
    ) -> Result<(), String> {
        Err("игровой UI недоступен".to_string())
    }

    /// Прочитать свойство элемента UI (маршрутизация — как в ui_set_property).
    fn ui_get_property(&self, _entity: u64, _path: &str) -> Option<BgValue> {
        None
    }

    /// Заменить пункты выпадающего списка (меню LOAD: нода «Перечислить
    /// сейвы» → «UI: пункты списка»). Маршрутизация — как в ui_set_property.
    /// Дефолт: UI у хоста нет.
    fn ui_set_dropdown_options(
        &mut self,
        _entity: u64,
        _path: &str,
        _options: Vec<String>,
    ) -> Result<(), String> {
        Err("игровой UI недоступен".to_string())
    }

    /// Запустить UI-анимацию документа (Этап 4.3): у сущности с канвасом —
    /// из её документа (префикс `#<id>/`), иначе из глобального UI.
    /// Дефолт: UI у хоста нет.
    fn ui_play_anim(&mut self, _entity: u64, _name: &str) -> Result<(), String> {
        Err("игровой UI недоступен".to_string())
    }

    /// Остановить UI-анимацию (значения остаются на текущем сэмпле).
    fn ui_stop_anim(&mut self, _entity: u64, _name: &str) {
        let _ = (_entity, _name);
    }

    /// Сменить курсор игры (нода ui-set-cursor): rel-путь PNG/.gtex от
    /// корня assets + хот-спот в пикселях картинки. Пустой path — системный
    /// курсор. Применяется хостом отложенно (создание CustomCursor требует
    /// ActiveEventLoop). Дефолт: UI у хоста нет.
    fn ui_set_cursor(
        &mut self,
        _path: &str,
        _hotspot_x: u16,
        _hotspot_y: u16,
    ) -> Result<(), String> {
        Err("кастомный курсор недоступен".to_string())
    }

    /// Захватить/освободить курсор (нода ui-cursor-captured): false —
    /// отпустить grab и показать курсор (кликабельное меню в Play), true —
    /// захватить обратно. Дефолт: недоступно.
    fn ui_set_cursor_captured(&mut self, _captured: bool) -> Result<(), String> {
        Err("захват курсора недоступен".to_string())
    }

    /// Путь по навмешу (точки полилинии); None — пути нет. Нода MoveTo.
    /// (Имя nav_path — чтобы не спорить с свойственным `World::nav_find_path`
    /// о приоритете method-вызова.)
    fn nav_path(&mut self, from: glam::Vec3, to: glam::Vec3) -> Option<Vec<glam::Vec3>> {
        let _ = (from, to);
        None
    }

    // ─── Анимация ────────────────────────────────────────────────────────

    /// Играть клип (строка «имя|тег|индекс», резолв — хост).
    fn play_anim(&mut self, id: u64, clip: &str, layer: usize, fade: f32) {
        let _ = (id, clip, layer, fade);
    }

    /// Погасить клип (фейд к базовой позе).
    fn stop_anim(&mut self, id: u64, clip: &str, fade: f32) {
        let _ = (id, clip, fade);
    }

    /// Переход машины анимации по записи (.geam цели).
    fn play_machine_anim(&mut self, id: u64, entry: &str) {
        let _ = (id, entry);
    }

    /// Погасить запись машины (фейд к базовой позе).
    fn stop_machine_anim(&mut self, id: u64, entry: &str) {
        let _ = (id, entry);
    }

    /// Назначить/снять машину .geam (пустой путь — снять).
    fn set_machine(&mut self, id: u64, path: &str) {
        let _ = (id, path);
    }

    /// Глобальный темп кроссфейдов машин (slow-mo/хит-стоп).
    fn set_machine_fade(&mut self, scale: f32) {
        let _ = scale;
    }

    /// Числовой параметр графа состояний (виден условиям в том же кадре).
    fn set_machine_param_f32(&mut self, id: u64, name: &str, value: f32) {
        let _ = (id, name, value);
    }

    /// Bool-параметр графа состояний.
    fn set_machine_param_bool(&mut self, id: u64, name: &str, value: bool) {
        let _ = (id, name, value);
    }

    /// Играть NLA-композицию (.genla); speed > 0 — темп поверх дефолта.
    fn play_nla(&mut self, id: u64, nla: &str, speed: f32) {
        let _ = (id, nla, speed);
    }

    /// Снять NLA-композицию с аниматора цели.
    fn stop_nla(&mut self, id: u64) {
        let _ = id;
    }

    /// Играть секцию клипа (локальный диапазон) на слое.
    fn play_section(&mut self, id: u64, section: usize, layer: usize, fade: f32) {
        let _ = (id, section, layer, fade);
    }

    /// Прыжок в секцию без фейда.
    fn jump_section(&mut self, id: u64, section: usize, layer: usize) {
        let _ = (id, section, layer);
    }

    /// Играть бленд-спейс на слое.
    fn play_blend_space(&mut self, id: u64, space: usize, layer: usize, fade: f32) {
        let _ = (id, space, layer, fade);
    }

    /// Погасить бленд-спейс (во всех слоях).
    fn stop_blend_space(&mut self, id: u64, space: usize, fade: f32) {
        let _ = (id, space, fade);
    }

    /// Параметр бленд-спейсов (ось axis) в единицах осей.
    fn set_anim_param(&mut self, id: u64, axis: usize, value: f32) {
        let _ = (id, axis, value);
    }

    /// Вес слоя анимации.
    fn set_layer_weight(&mut self, id: u64, layer: usize, weight: f32) {
        let _ = (id, layer, weight);
    }

    /// Рут-моушен клипов (перемещение из анимации в контроллер).
    fn set_root_motion(&mut self, id: u64, on: bool) {
        let _ = (id, on);
    }

    /// Цель наведения прицела (None — сброс, плавный отвод). Ставится
    /// своей сущности.
    fn set_aim_target(&mut self, id: u64, target: Option<u64>) {
        let _ = (id, target);
    }

    /// Цель взгляда (голова/глаза следят).
    fn set_look_target(&mut self, id: u64, target: Option<u64>) {
        let _ = (id, target);
    }

    /// Цель IK-ригга.
    fn set_ik_target(&mut self, id: u64, target: Option<u64>) {
        let _ = (id, target);
    }

    /// Цель IK-полосы NLA (strip).
    fn set_nla_ik_target(&mut self, id: u64, strip: &str, target: Option<u64>) {
        let _ = (id, strip, target);
    }

    // ─── Звук ────────────────────────────────────────────────────────────

    /// Разовый звук сущности (позиционный).
    fn play_sound(
        &mut self,
        id: u64,
        buffer: &str,
        bus: &str,
        gain: f32,
        pitch: f32,
        trim: (f32, f32),
    ) {
        let _ = (id, buffer, bus, gain, pitch, trim);
    }

    /// Луп-звук сущности: upsert по ключу (стабильный (сущность, нода)) —
    /// повторный exec обновляет громкость/питч, не плодя источников.
    fn play_sound_loop(
        &mut self,
        id: u64,
        key: &str,
        buffer: &str,
        bus: &str,
        gain: f32,
        pitch: f32,
        trim: (f32, f32),
    ) {
        let _ = (id, key, buffer, bus, gain, pitch, trim);
    }

    /// Погасить все луп-звуки сущности.
    fn stop_sound_loops(&mut self, id: u64) {
        let _ = id;
    }

    /// Громкость всех луп-звуков сущности.
    fn set_sound_volume(&mut self, id: u64, gain: f32) {
        let _ = (id, gain);
    }

    /// Вибрация геймпада (rumble, хвост волны 4.14): сильный/слабый моторы
    /// 0..1 на `seconds` секунд. Хост дренит запрос к устройству после
    /// update (у графов нет выхода на gilrs). Дефолт — no-op.
    fn pad_rumble(&mut self, strong: f32, weak: f32, seconds: f32) {
        let _ = (strong, weak, seconds);
    }

    // ─── Физика/эффекты ──────────────────────────────────────────────────

    /// Включить/выключить физ-куклу сущности (ragdoll). Возвращает число
    /// активированных/деактивированных тел (0 — куклы нет).
    fn set_ragdoll_active(&mut self, id: u64, on: bool) -> usize {
        let _ = (id, on);
        0
    }

    /// Спавнить визуальный эффект (эмиссивный, без теней) с временем жизни.
    fn spawn_fx(&mut self, name: &str, mesh: &str, trs: glam::Mat4, lifetime: f32) {
        let _ = (name, mesh, trs, lifetime);
    }

    /// Декаль попадания на поверхность.
    fn spawn_hit_decal(&mut self, point: glam::Vec3, normal: glam::Vec3) {
        let _ = (point, normal);
    }

    /// Загрузить и скомпилировать .geb по rel-пути (кеш планов хоста) —
    /// «Вызвать граф». None — не загрузился/не компилируется.
    fn behavior_plan(&mut self, path: &str) -> Option<std::sync::Arc<crate::compile::BgPlan>> {
        let _ = path;
        None
    }

    // ─── Сейвы (Э2 сейв-системы) ─────────────────────────────────────────

    /// Запрос ноды «Сохранить игру»: хост пишет слот в конце тика (мир
    /// менять в середине исполнения графа нельзя). Default — no-op.
    fn save_game_request(&mut self, _slot: &str) {}

    /// Запрос ноды «Загрузить игру»: хост применяет слот в конце тика.
    /// Default — no-op.
    fn load_game_request(&mut self, _slot: &str) {}

    /// Список слотов сейвов (слот, дата «ГГГГ-ММ-ДД ЧЧ:ММ»), свежайший
    /// первым — нода «Перечислить сейвы» для меню LOAD. Default — пусто.
    fn save_slots(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    // ─── Сцены (Б6 build-pipeline) ────────────────────────────────────────

    /// Запрос ноды «Загрузить сцену»: хост меняет сцену в конце тика
    /// (замена контента + заново старт Play). `fade_s` >0 — затемнение,
    /// своп на чёрной точке и проявление (11-20). Default — no-op.
    fn load_scene_request(&mut self, _scene: &str, _fade_s: f32) {}

    /// Запрос ноды «Выйти из приложения»: плеер закрывается штатным
    /// путём, редактор — останавливает Play. Default — no-op.
    fn quit_app_request(&mut self) {}
}
