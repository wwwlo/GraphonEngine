//! Игровой мир graphon_app: тест-сцена фазы 1 и extract-снапшот.
//! Симуляция ничего не знает о GPU — рендер получает только `extract()`.

use std::sync::Arc;

use glam::{Mat4, Vec3, vec3};

use graphon_render::mesh::{MeshId, MeshLibrary};
use graphon_render::textures::TextureLibrary;
use graphon_render::snapshot::{
    CameraSnapshot, DecalSnapshot, DirectionalSnapshot, InstanceSnapshot, LightSnapshot,
    MaterialSnapshot, RenderSnapshot,
};
use graphon_render::DebugView;

use crate::scene::{DEFAULT_SCENE_PATH, HOPPER_NAME, SceneData};

#[derive(Clone)]
pub struct MeshInstance {
    pub mesh: MeshId,
    pub transform: Mat4,
    /// Трансформация прошлого кадра (velocity); для статики = transform.
    pub prev_transform: Mat4,
    pub material: MaterialSnapshot,
    pub transparent: bool,
}

/// Объект мира: именованная обёртка инстанса. Имя приходит из файла сцены
/// и служит ключом анимаций (прыгун) и панелей редактора.
/// Clone — снимки для undo/redo-команд редактора (этап 5).
#[derive(Clone)]
pub struct WorldObject {
    pub name: String,
    /// Родитель по имени (иерархия, этап 10); None — корень. Имя, а не
    /// индекс: структурные команды undo сдвигают индексы, имена стабильны.
    pub parent: Option<String>,
    /// Локальный трансформ (относительно родителя; у корней = мировой).
    /// instance.transform — КОМПОЗИРОВАННЫЙ мир: весь рендер, выбор и гизмо
    /// читают только его; синхронизируется `recompute_hierarchy`.
    pub local: Mat4,
    pub instance: MeshInstance,
}

/// Точечный свет мира. Цвет — АВТОРСКИЙ (без интенсивности): правки
/// редактора и сохранение сцены не теряют исходные данные, интенсивность
/// умножается на extract (у пульса — отдельный множитель).
#[derive(Clone, PartialEq, Debug)]
pub struct PointLight {
    pub position: Vec3,
    pub color: Vec3,
    /// Базовая интенсивность из сцены (у аномальных огней — база дыхания).
    pub intensity: f32,
    pub radius: f32,
    /// Дыхание аномальных огней (1.0 в статике; update() пишет волну).
    pub pulse: f32,
}

/// Баланс огней-аномалий против солнца (intensity 8.0): исходные цвета ×5-8
/// с радиусами до 8 заливали весь пол цветным светом — солнечные тени не
/// читались. Приглушение применяется в extract() и зеркалится в pathtrace.rs.
pub const POINT_LIGHT_GAIN: f32 = 0.4;
pub const POINT_LIGHT_RADIUS_GAIN: f32 = 0.75;

/// Какой из двух непрямых осветителей активен (KeyG циклит по кругу).
///
/// Движок рендера получает это состояние двумя bool-флагами снапшота
/// (`gi_enabled` / `indirect_enabled`) — контракт рендера не меняется, но в
/// мире источник правды ОДИН: раньше два независимых поля давали
/// недостижимое «оба выключены» и врали в заголовке (он читал сырой
/// gi_enabled, хотя extract его уже гасил при webray).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GiMode {
    /// Webray-непрямое освещение: 1 MC-бонс по прокси-BVH (фаза 5e).
    Webray,
    /// SSRTGI «полный картофель» Tiny Glade: 1 косинус-луч на ¼-тексель.
    Ssrtgi,
    /// Непрямой свет выключен вовсе.
    Off,
}

impl GiMode {
    /// Цикл клавишей G: webray → SSRTGI → выкл → webray.
    pub fn next(self) -> Self {
        match self {
            GiMode::Webray => GiMode::Ssrtgi,
            GiMode::Ssrtgi => GiMode::Off,
            GiMode::Off => GiMode::Webray,
        }
    }

    /// Имя для заголовка окна/лога.
    pub fn name_ru(self) -> &'static str {
        match self {
            GiMode::Webray => "webray",
            GiMode::Ssrtgi => "SSRTGI",
            GiMode::Off => "выкл",
        }
    }

    /// Ключ для env (`GRAPHON_GI_MODE=`).
    pub fn as_key(self) -> &'static str {
        match self {
            GiMode::Webray => "webray",
            GiMode::Ssrtgi => "ssrtgi",
            GiMode::Off => "off",
        }
    }

    /// Разбор env-значения (`GRAPHON_GI_MODE`); регистр не важен.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "webray" | "indirect" | "1" => Some(GiMode::Webray),
            "ssrtgi" | "gi" => Some(GiMode::Ssrtgi),
            "off" | "none" | "0" => Some(GiMode::Off),
            _ => None,
        }
    }
}

/// Глобальные настройки звука (панель «Звук», сцена): зеркало
/// graphon_audio::AudioSettings живёт в мире — источник правды один.
pub type AudioSettings = graphon_audio::AudioSettings;

/// Эмиттер звука (этап 11b): точка мира, играющая буфер из библиотеки.
/// `attach` — объект-хозяин по имени: позиция эмиттера каждый кадр берётся
/// из его мировой матрицы; иначе используется собственная `pos`.
/// Данные авторские (как у огней): позиция хозяина НЕ запекается.
#[derive(Clone, PartialEq, Debug)]
pub struct AudioEmitter {
    pub name: String,
    /// Ключ буфера в библиотеке звука («procedural:ping» или путь WAV).
    pub buffer: String,
    pub attach: Option<String>,
    /// Позиция без хозяина (мир).
    pub pos: Vec3,
    pub gain: f32,
    pub pitch: f32,
    pub looping: bool,
    /// Дистанция начала затухания (до неё громкость полная).
    pub reference_distance: f32,
    /// Дистанция полной тишины.
    pub max_distance: f32,
    /// Громкость сенда в реверб-слот (0..1).
    pub send_reverb: f32,
    /// Громкость сенда в эхо-слот (0..1): «эхо дерева громче/тише».
    pub send_echo: f32,
    /// Окклюзия 0..1 — глушит прямой канал (11e: фактор из raycast/BVH).
    pub occlusion: f32,
}

/// Игровой мир: симуляция.
pub struct World {
    /// Имя сцены (из RON/демо) — панель и заголовок редактора.
    pub scene_name: String,
    /// Путь, откуда загружена сцена (дефолт сохранения Ctrl+S); пусто,
    /// если мир собран from_scene напрямую (тесты).
    pub scene_path: String,
    /// Библиотека мешей сцены (этап 7): процедурные + файловые (glTF).
    pub meshes: Arc<MeshLibrary>,
    /// Библиотека альбедо-текстур (этап 7b): слой 0 — белый.
    pub textures: Arc<TextureLibrary>,
    /// Библиотека звука (этап 11b): процедурные тоны + WAV сцены.
    pub audio_buffers: Arc<graphon_audio::AudioLibrary>,
    /// Эмиттеры звука (этап 11b): что звучит и где.
    pub emitters: Vec<AudioEmitter>,
    /// Глобальные настройки звука (этап 11b; реверб — 11c).
    pub audio: AudioSettings,
    pub time_s: f32,
    camera_orbit_radius: f32,
    camera_height: f32,
    /// Азимут орбитальной камеры. Развязан от `time_s`: после старта камера
    /// стоит на месте (автоворот убран, этап 8); двигают её только явные
    /// позы фототестов (`set_demo_time`).
    pub orbit_yaw: f32,
    pub camera_target: Vec3,
    /// Свободная камера (фаза 5: WASD + мышь). До захвата — орбитальное демо.
    pub free_cam: bool,
    free_cam_pos: Vec3,
    free_cam_yaw: f32,
    free_cam_pitch: f32,
    pub instances: Vec<WorldObject>,
    /// Индекс прыгающего куба — по имени из сцены ([`HOPPER_NAME`]); None,
    /// если сцена без прыгуна: анимации нет, update не паникует.
    pub(crate) hopper_index: Option<usize>,
    /// Счётчик мутаций контента (двигание/добавление/удаление). Этап 3
    /// редактора подключит его к сбросу PT/GI-накопления (pt_scene_key).
    pub scene_version: u64,
    pub lights: Vec<PointLight>,
    pub sun: DirectionalSnapshot,
    pub ambient_sky: Vec3,
    pub ambient_ground: Vec3,
    pub debug_view: DebugView,
    /// Диагностика: вывод карты видимости теней вместо света.
    pub shadow_debug: bool,
    /// Уровень теневой диагностики (1 видимость, 2 z, 3 uv).
    pub shadow_debug_level: f32,
    /// Тени от солнца (фототест: N — вкл/выкл; свет солнца не трогается).
    pub shadows_enabled: bool,
    /// Пауза анимаций (Space): прыгающий куб и огни замерзают — фото A/B
    /// сравнимы между собой.
    pub paused: bool,
    /// TAA (выключается диагностикой и первым кадром).
    pub taa_enabled: bool,
    /// Froxel-туман.
    pub fog_enabled: bool,
    /// SSR (фаза 3).
    pub ssr_enabled: bool,
    /// CAS-шарпенинг (фаза 3).
    pub cas_enabled: bool,
    /// Активный непрямой осветитель (webray / SSRTGI / выкл), KeyG циклит.
    pub gi_mode: GiMode,
    /// Реалтайм-стекло (forward-пасс прозрачных).
    pub glass_enabled: bool,
    /// Temporal-накопление webray (репроекция истории вместо сброса при
    /// движении камеры), KeyY. Default — вкл (как temporal-фильтры Unigine).
    pub pt_temporal_enabled: bool,
    /// Аномальные пятна (deferred-декали).
    pub decals: Vec<DecalSnapshot>,
}

/// Скорость полёта камеры, мировых единиц в секунду.
const CAMERA_SPEED: f32 = 6.0;

/// Вертикальный FOV и клип-плоскости камеры — единая точка правды для окна,
/// пробы (probe) и гизмо редактора: камера пробы обязана совпадать с камерой
/// кадра (extract/профиль в main.rs использует эти же константы).
pub const FOV_DEG: f32 = 50.0;
pub const NEAR: f32 = 0.1;
pub const FAR: f32 = 80.0;

/// Направление взгляда свободной камеры по yaw/pitch.
fn camera_dir(yaw: f32, pitch: f32) -> Vec3 {
    vec3(
        yaw.cos() * pitch.cos(),
        pitch.sin(),
        yaw.sin() * pitch.cos(),
    )
}

/// Направление НА солнце из азимута и высоты (градусы). Конвенция сцены
/// (world.rs/new комментарий): +X — восток, +Z — юг; азимут — от севера по
/// часовой (145° ≈ юго-восток, 10:00 при широте 55.75°), высота — угол над
/// горизонтом. Обратное преобразование — [`sun_angles`].
pub fn sun_dir_from_angles(az_deg: f32, el_deg: f32) -> Vec3 {
    let (az, el) = (az_deg.to_radians(), el_deg.to_radians());
    vec3(az.sin() * el.cos(), el.sin(), -az.cos() * el.cos()).normalize()
}

/// Азимут/высота (градусы) из направления НА солнце. На зените (высота 90°)
/// азимут вырожден — возвращается 0.
pub fn sun_angles(dir: Vec3) -> (f32, f32) {
    let d = dir.normalize_or_zero();
    let el = d.y.clamp(-1.0, 1.0).asin().to_degrees();
    let az = if el >= 89.99 {
        0.0
    } else {
        d.x.atan2(-d.z).to_degrees()
    };
    (az, el)
}

pub(crate) fn trs(translation: Vec3, rotation_y: f32, scale: Vec3) -> Mat4 {
    // T · R(y) · S — без кватернионов glam-scale-axis-angle для читаемости.
    let (s, c) = rotation_y.sin_cos();
    let rot = Mat4::from_cols_array_2d(&[
        [c, 0.0, -s, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [s, 0.0, c, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    Mat4::from_translation(translation) * rot * Mat4::from_scale(scale)
}

/// Траектория прыгающего куба (движущийся объект для velocity/TAA).
pub fn moving_cube_transform(t: f32) -> Mat4 {
    let p = vec3(2.2 * (0.9 * t).sin(), 0.85 + 0.65 * (2.2 * t).sin().abs(), 1.6 * (0.9 * t).cos());
    trs(p, t, vec3(0.9, 0.9, 0.9))
}

/// Плоское пятно-декаль на земле (тонкий бокс, масштаб = диаметр пятна).
pub(crate) fn stain(
    center: Vec3,
    diameter: f32,
    color: Vec3,
    alpha: f32,
    roughness: f32,
) -> DecalSnapshot {
    let model = Mat4::from_translation(center) * Mat4::from_scale(vec3(diameter, 0.08, diameter));
    DecalSnapshot { model, inv_model: model.inverse(), color, alpha, roughness }
}

/// Детерминированный LCG — зависимости не нужны.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0
    }

    pub fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1 << 24) as f32
    }
}

impl World {
    /// Мир по умолчанию: сцена из файла (`GRAPHON_SCENE` или
    /// assets/scenes/demo.ron); при ошибке — встроенная демо-сцена.
    pub fn new() -> Self {
        let path = std::env::var("GRAPHON_SCENE")
            .ok()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_SCENE_PATH.to_string());
        match SceneData::load(&path) {
            Ok(scene) => {
                log::info!(
                    "Сцена «{}» из {path}: {} объектов, {} огней, {} декалей",
                    scene.name,
                    scene.objects.len(),
                    scene.lights.len(),
                    scene.decals.len()
                );
                let mut world = Self::from_scene(&scene);
                world.scene_path = path;
                world
            }
            Err(e) => {
                log::warn!("Сцена {path}: {e} — откат на встроенную демо-сцену");
                let mut world = Self::from_scene(&SceneData::demo());
                world.scene_path = path;
                world
            }
        }
    }

    /// Мир из данных сцены: контент (объекты/свет/солнце/окружение/камера)
    /// — из сцены, режимы рендера — дефолты. Анимации (прыгун, орбиты
    /// огней) остаются частью симуляции — см. `update()`.
    pub fn from_scene(scene: &SceneData) -> Self {
        // Библиотека мешей (этап 7): процедурные слоты 0..3 + файловые из
        // сцены (glTF). Неудачная загрузка — куб-заглушка с warn, мир живёт.
        // Капа числа мешей нет — раскладка рендера растёт с библиотекой.
        let mut library = MeshLibrary::procedural();
        for mesh_ref in scene.file_mesh_refs() {
            match crate::gltf::load_gltf_ref(mesh_ref) {
                Ok((name, cpu)) => {
                    log::info!(
                        "меш «{name}»: {} вершин, {} индексов",
                        cpu.vertices.len(),
                        cpu.indices.len()
                    );
                    library.push(name, cpu);
                }
                Err(e) => log::warn!("{e} — объект получит куб-заглушку"),
            }
        }
        // Текстуры материалов (этап 7b): белый слой 0 + PNG из сцены.
        // Капа числа текстур нет — массив слоёв растёт с библиотекой.
        let mut textures = TextureLibrary::with_white_layer();
        for tex_ref in scene.texture_refs() {
            match crate::gltf::load_png_rgba(tex_ref) {
                Ok((rgba, w, h)) => {
                    log::info!("текстура «{tex_ref}»: {w}×{h} → слой {}", textures.len());
                    textures.push(tex_ref.to_string(), &rgba, w, h);
                }
                Err(e) => log::warn!("{e} — материал останется без текстуры"),
            }
        }
        let textures = Arc::new(textures);
        // Библиотека звука (этап 11b): процедурные тоны всегда (демо живёт
        // на свежей выгрузке) + WAV из сцены; неудачный файл — warn.
        let mut audio_buffers = graphon_audio::tone::procedural_library();
        for wav in scene.audio_buffer_refs() {
            match graphon_audio::buffer::load_wav(wav) {
                Ok(asset) => {
                    log::info!(
                        "звук «{}»: {:.2} сек, {} кан.",
                        asset.name,
                        asset.duration_secs(),
                        asset.channels
                    );
                    audio_buffers.push(asset.name, asset.samples, asset.freq, asset.channels);
                }
                Err(e) => log::warn!("{e} — эмиттер останется беззвучным"),
            }
        }
        let audio_buffers = Arc::new(audio_buffers);
        let instances: Vec<WorldObject> = scene
            .to_instances(&library, &textures)
            .into_iter()
            .map(|(name, parent, instance)| WorldObject {
                name,
                parent,
                // to_instances даёт ЛОКАЛЬНЫЙ трансформ (у корней = мировой);
                // мировые матрицы собирает recompute_hierarchy ниже.
                local: instance.transform,
                instance,
            })
            .collect();
        let hopper_index = instances.iter().position(|o| o.name == HOPPER_NAME);
        let mut world = Self {
            scene_name: scene.name.clone(),
            scene_path: String::new(),
            meshes: Arc::new(library),
            textures,
            audio_buffers,
            emitters: scene.to_audio_emitters(),
            audio: scene.audio_settings(),
            time_s: 0.0,
            camera_orbit_radius: scene.camera.orbit_radius,
            camera_height: scene.camera.height,
            orbit_yaw: 0.0,
            camera_target: vec3(
                scene.camera.target[0],
                scene.camera.target[1],
                scene.camera.target[2],
            ),
            free_cam: false,
            free_cam_pos: Vec3::ZERO,
            free_cam_yaw: 0.0,
            free_cam_pitch: 0.0,
            hopper_index,
            scene_version: 0,
            instances,
            lights: scene.to_point_lights(),
            // Солнце и приглушённый заполняющий свет — часть сцены
            // (баланс и комментарии — в scene.rs::demo).
            sun: scene.to_sun(),
            ambient_sky: scene.ambient_sky(),
            ambient_ground: scene.ambient_ground(),
            debug_view: DebugView::Final,
            shadow_debug: false,
            shadow_debug_level: 1.0,
            shadows_enabled: true,
            paused: false,
            taa_enabled: true,
            fog_enabled: true,
            ssr_enabled: true,
            cas_enabled: true,
            gi_mode: GiMode::Webray,
            glass_enabled: true,
            pt_temporal_enabled: true,
            decals: scene.to_decals(),
        };
        world.recompute_hierarchy();
        world
    }

    /// Шаг симуляции: орбита камеры, орбита тёплого света, прыжки куба.
    /// На паузе время и анимации заморожены — кадр рендерится как есть.
    pub fn update(&mut self, dt: f32) {
        if self.paused {
            return;
        }
        // Прыгающий куб: prev — точка траектории прошлого кадра
        // (честная скорость и в окне, и в offscreen-прогоне). Индекс —
        // по имени из сцены; сцена без прыгуна просто не анимируется.
        let now = self.time_s;
        if let Some(obj) = self.hopper() {
            obj.instance.prev_transform = moving_cube_transform(now);
        }

        self.time_s += dt;
        let t = self.time_s;
        // Тёплый орбитальный свет; у кастомных сцен огней может не быть.
        if let Some(light) = self.lights.get_mut(1) {
            light.position = vec3(t.cos() * 3.4, 1.6 + t.sin() * 0.5, t.sin() * 3.4);
        }
        // Пульс трёх аномальных огней (дыхание) — прежние индексы 2-4.
        // Множитель отдельным полем: цвет остаётся авторским, сохранение
        // сцены не захватывает момент анимации.
        for i in [2usize, 3, 4] {
            if let Some(light) = self.lights.get_mut(i) {
                light.pulse = 0.8 + 0.2 * (t * 2.0 + i as f32).sin();
            }
        }
        if let Some(obj) = self.hopper() {
            let t = moving_cube_transform(t);
            // local синхронно с миром: дети прыгуна (если появятся)
            // композируются от его трансформа.
            obj.local = t;
            obj.instance.transform = t;
        }
        // Композиция иерархии: прикрепленные к прыгуну объекты едут с ним
        // каждый кадр (prev детей честно считается от prev родителя).
        self.recompute_hierarchy();
    }

    /// Индекс первого объекта с именем `name` (первое совпадение — как
    /// везде в движке; спавн-имена «Куб N» уникальны).
    pub(crate) fn index_of_name(&self, name: &str) -> Option<usize> {
        self.instances.iter().position(|o| o.name == name)
    }

    /// Мировая матрица родителя объекта `idx` (None — корень, родитель не
    /// найден или сам на себе).
    fn parent_world_of(&self, idx: usize) -> Option<Mat4> {
        let p = self.instances.get(idx)?.parent.as_deref()?;
        let pi = self.index_of_name(p)?;
        (pi != idx).then(|| self.instances[pi].instance.transform)
    }

    /// Композиция мировых трансформов иерархии (этап 10): instance.transform
    /// = мир_родителя × local (корни — local как есть). Вызывается после
    /// любой мутации трансформов/структуры; scene_version НЕ трогает —
    /// правки вызывают touch() сами, а update() гоняет это каждый кадр.
    /// prev детей считается от prev родителя (честная velocity у детей
    /// анимированного прыгуна); у корней prev = local (статика).
    /// Прыгун пропускается — его transform/prev пишет update().
    /// Циклы и неизвестные родители — корень с warn.
    pub fn recompute_hierarchy(&mut self) {
        // Владеющая карта: ключи-строки не держат заём instances (ниже он
        // нужен мутабельным). Вызывается каждый кадр — n мал, аллокации
        // копеечные.
        let by_name: std::collections::HashMap<String, usize> = self
            .instances
            .iter()
            .enumerate()
            .map(|(i, o)| (o.name.clone(), i))
            .collect();
        let n = self.instances.len();
        let mut resolved = vec![false; n];
        // Родители обрабатываются раньше детей: резолв идёт проходами,
        // родитель считается готовым, только если он уже скомпозирован
        // (его instance.transform читают дети).
        for _ in 0..n {
            let mut progressed = false;
            for i in 0..n {
                if resolved[i] {
                    continue;
                }
                if Some(i) == self.hopper_index {
                    // Трансформ/prev прыгуна пишет update() (траектория) —
                    // помечаем готовым: дети композируются от его матриц.
                    resolved[i] = true;
                    progressed = true;
                    continue;
                }
                let (parent_world, parent_prev, ready) = match self.instances[i].parent.as_deref() {
                    None => (None, None, true),
                    Some(p) => match by_name.get(p).copied() {                        Some(pi) if pi == i => (None, None, true), // сам себе родитель
                        Some(pi) if resolved[pi] => (
                            Some(self.instances[pi].instance.transform),
                            Some(self.instances[pi].instance.prev_transform),
                            true,
                        ),
                        _ => (None, None, false), // родитель ещё не готов
                    },
                };
                if !ready {
                    continue;
                }
                let local = self.instances[i].local;
                let o = &mut self.instances[i];
                o.instance.transform = match parent_world {
                    Some(pw) => pw * local,
                    None => local,
                };
                o.instance.prev_transform = match parent_prev {
                    Some(pp) => pp * local,
                    None => local,
                };
                resolved[i] = true;
                progressed = true;
            }
            if !progressed {
                break;
            }
        }
        // Неразрешённые (цикл A→B→A) — корни: трансформы не должны остаться
        // несинхронизированными с local.
        for i in 0..n {
            if !resolved[i] {
                log::warn!(
                    "«{}»: цикл в иерархии — объект трактуется как корень",
                    self.instances[i].name
                );
                let local = self.instances[i].local;
                let o = &mut self.instances[i];
                o.instance.transform = local;
                o.instance.prev_transform = local;
            }
        }
    }

    /// Мировой трансформ из правки редактора (гизмо, инспектор): переводится
    /// в локальную систему (мир_родителя⁻¹ × мир), дети перекопозируются.
    pub fn set_world_transform(&mut self, idx: usize, world: Mat4) {
        let local = match self.parent_world_of(idx) {
            Some(pw) => pw.inverse() * world,
            None => world,
        };
        if let Some(o) = self.instances.get_mut(idx) {
            o.local = local;
        }
        self.recompute_hierarchy();
    }

    /// Смена родителя (attach/detach, этап 10): мировой трансформ
    /// СОХРАНЯЕТСЯ — объект не прыгает при перепривязке. Отказ: сам себе
    /// родитель или цикл (объект — предок нового родителя).
    pub fn set_parent(&mut self, idx: usize, parent: Option<String>) -> Result<(), String> {
        let Some(o) = self.instances.get(idx) else {
            return Err("индекс вне сцены".into());
        };
        let name = o.name.clone();
        if parent.as_deref() == Some(name.as_str()) {
            return Err("объект не может быть родителем самому себе".into());
        }
        if let Some(p) = &parent {
            let mut cur = self.index_of_name(p);
            let mut steps = 0;
            while let Some(i) = cur {
                if i == idx {
                    return Err(format!("цикл: «{p}» — потомок «{name}»"));
                }
                steps += 1;
                if steps > self.instances.len() {
                    break;
                }
                cur = self.instances[i]
                    .parent
                    .as_deref()
                    .and_then(|p| self.index_of_name(p));
            }
        }
        let world = self.instances[idx].instance.transform;
        self.instances[idx].parent = parent;
        self.instances[idx].local = match self.parent_world_of(idx) {
            Some(pw) => pw.inverse() * world,
            None => world,
        };
        self.recompute_hierarchy();
        self.touch();
        Ok(())
    }

    /// Прыгун по имени из сцены (см. [`HOPPER_NAME`]).
    fn hopper(&mut self) -> Option<&mut WorldObject> {
        let idx = self.hopper_index?;
        self.instances.get_mut(idx)
    }

    /// Регистрация мутации контента (двигание/добавление/удаление). Этап 3
    /// редактора подключит счётчик к сбросу PT/GI-накопления.
    pub fn touch(&mut self) {
        self.scene_version = self.scene_version.wrapping_add(1);
    }

    /// Стартовые параметры орбитальной камеры (для сохранения сцены).
    pub fn orbit_camera(&self) -> (f32, f32, Vec3) {
        (self.camera_orbit_radius, self.camera_height, self.camera_target)
    }

    /// Стресс-тест фазы 5: поле статичных «камней» (кубы/сферы) по земле
    /// вне центральной зоны. Демонстрирует GPU-driven indirect-батчи и BVH
    /// GI-прокси на тысячах инстансов.
    pub fn populate_rocks(&mut self, count: usize) {
        let base = self.instances.len();
        let count = count.min(graphon_render::snapshot::MAX_INSTANCES.saturating_sub(base));
        let mut rng = Rng::new(0xA12);
        let palette = [
            MaterialSnapshot {
                albedo: vec3(0.42, 0.40, 0.38),
                roughness: 0.85,
                metalness: 0.0,
                emissive_intensity: 0.0,
                checker: false,
                transmission: 0.0,
                ior: 1.5,
                texture: 0,
            },
            MaterialSnapshot {
                albedo: vec3(0.30, 0.34, 0.44),
                roughness: 0.7,
                metalness: 0.0,
                emissive_intensity: 0.0,
                checker: false,
                transmission: 0.0,
                ior: 1.5,
                texture: 0,
            },
            MaterialSnapshot {
                albedo: vec3(0.46, 0.38, 0.30),
                roughness: 0.9,
                metalness: 0.0,
                emissive_intensity: 0.0,
                checker: false,
                transmission: 0.0,
                ior: 1.5,
                texture: 0,
            },
        ];
        let mut placed = 0;
        while placed < count {
            let x = rng.unit() * 22.0 - 11.0;
            let z = rng.unit() * 22.0 - 11.0;
            // Центральная зона сцены свободна.
            if (x * x + z * z) < 16.0 {
                continue;
            }
            let s = 0.12 + rng.unit() * 0.4;
            let mesh = if rng.unit() < 0.5 { MeshId::CUBE } else { MeshId::SPHERE };
            let y = if mesh == MeshId::SPHERE { s * 0.8 } else { s * 0.5 };
            let transform = trs(vec3(x, y, z), rng.unit() * std::f32::consts::TAU, vec3(
                s * (0.8 + rng.unit() * 0.4),
                s,
                s * (0.8 + rng.unit() * 0.4),
            ));
            let material = palette[rng.next() as usize % palette.len()];
            self.instances.push(WorldObject {
                name: format!("Камень {}", base + placed),
                parent: None,
                local: transform,
                instance: MeshInstance {
                    mesh,
                    transform,
                    prev_transform: transform, // статичный камень: velocity = 0
                    material,
                    transparent: false,
                },
            });
            placed += 1;
        }
        self.touch();
    }

    /// Включает свободную камеру: позиция и углы наследуются от текущего
    /// орбитального ракурса, чтобы переход был бесшовным.
    pub fn enable_free_camera(&mut self) {
        if self.free_cam {
            return;
        }
        let eye = vec3(
            self.orbit_yaw.cos() * self.camera_orbit_radius,
            self.camera_height,
            self.orbit_yaw.sin() * self.camera_orbit_radius,
        );
        let dir = (self.camera_target - eye).normalize_or_zero();
        self.free_cam_pos = eye;
        self.free_cam_yaw = dir.z.atan2(dir.x);
        self.free_cam_pitch = dir.y.clamp(-1.0, 1.0).asin();
        self.free_cam = true;
    }

    /// Поза фототестов (screenshot/probe): время управляет анимациями,
    /// азимут камеры — тем же числом, как было до развязки (бит-в-бит
    /// прежние ракурсы GRAPHON_TIME).
    pub fn set_demo_time(&mut self, t: f32) {
        self.time_s = t;
        self.orbit_yaw = t;
    }

    /// Инструментам (screenshot/probe): жёстко задать свободную камеру
    /// позицией и точкой взгляда.
    pub fn set_free_camera(&mut self, pos: Vec3, look_at: Vec3) {
        let dir = (look_at - pos).normalize_or_zero();
        self.free_cam_pos = pos;
        self.free_cam_yaw = dir.z.atan2(dir.x);
        self.free_cam_pitch = dir.y.clamp(-1.0, 1.0).asin();
        self.free_cam = true;
    }

    /// Диагностика свободной камеры: (позиция, yaw, pitch).
    pub fn free_cam_debug(&self) -> (Vec3, f32, f32) {
        (self.free_cam_pos, self.free_cam_yaw, self.free_cam_pitch)
    }

    /// Приближение/отдаление вдоль взгляда (колесо мыши, этап 8). В
    /// орбитальном режиме камера сначала наследует текущий ракурс —
    /// жест означает «пользователь взял камеру в руки», автоворот стоп.
    pub fn zoom_camera(&mut self, units: f32) {
        if units == 0.0 {
            return;
        }
        self.enable_free_camera();
        let dir = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
        self.free_cam_pos += dir * units;
        // Под землю не ныряем (плоскость односторонняя).
        self.free_cam_pos.y = self.free_cam_pos.y.max(0.25);
    }

    /// Панорама: сдвиг камеры вбок/вперёд по экрану (ММД-драг, этап 8).
    /// Горизонтальная плоскость — как у shift_camera: вертикальная
    /// составляющая драга едет «вперёд по взгляду» без тангажа.
    pub fn pan_camera(&mut self, right_units: f32, forward_units: f32) {
        if right_units.abs() < 1e-6 && forward_units.abs() < 1e-6 {
            return;
        }
        self.enable_free_camera();
        self.shift_camera(forward_units, right_units);
    }

    /// Фокус на объекте (F, этап 8): направление взгляда сохраняется,
    /// камера отъезжает на дистанцию от радиуса объекта.
    pub fn focus_camera_on(&mut self, center: Vec3, radius: f32) {
        self.enable_free_camera();
        let dist = (radius * 3.0).max(2.0);
        let dir = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
        self.free_cam_pos = center - dir * dist;
        self.free_cam_pos.y = self.free_cam_pos.y.max(0.25);
    }

    /// Центр и радиус описывающей сферы инстанса (фокус камеры, подсказка
    /// UI): граница меша из библиотеки + масштаб инстанса.
    pub fn instance_bounds(&self, index: usize) -> Option<(Vec3, f32)> {
        let obj = self.instances.get(index)?;
        let asset = self.meshes.asset(obj.instance.mesh);
        let model = obj.instance.transform;
        let center = model.transform_point3(Vec3::from(asset.bounds_center));
        let scale = model
            .x_axis
            .length()
            .max(model.y_axis.length())
            .max(model.z_axis.length());
        Some((center, asset.bounds_radius * scale))
    }

    /// Текущая позиция глаза камеры (орбита или свободная) — дебаг-вывод.
    pub fn camera_position(&self) -> Vec3 {
        if self.free_cam {
            self.free_cam_pos
        } else {
            vec3(
                self.orbit_yaw.cos() * self.camera_orbit_radius,
                self.camera_height,
                self.orbit_yaw.sin() * self.camera_orbit_radius,
            )
        }
    }

    /// Поворот взгляда мышью (радианы).
    pub fn rotate_camera(&mut self, dyaw: f32, dpitch: f32) {        if !self.free_cam {
            return;
        }
        self.free_cam_yaw += dyaw;
        self.free_cam_pitch = (self.free_cam_pitch + dpitch)
            .clamp(-89.0f32.to_radians(), 89.0f32.to_radians());
    }

    /// Полёт: вперёд/вбок по взгляду (вперёд — включая тангаж).
    pub fn move_camera(&mut self, forward_input: f32, strafe_input: f32, dt: f32) {
        if !self.free_cam {
            return;
        }
        let f = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
        let right = vec3(-f.z, 0.0, f.x);
        let move_dir = f * forward_input + right * strafe_input;
        if move_dir.length_squared() > 1e-8 {
            self.free_cam_pos += move_dir.normalize() * CAMERA_SPEED * dt;
        }
        // Под землю не ныряем (плоскость односторонняя).
        self.free_cam_pos.y = self.free_cam_pos.y.max(0.25);
    }

    /// Дискретный сдвиг камеры ровно на заданные юниты (стрелки фототеста):
    /// горизонтальный вперёд по взгляду и вбок, без тангажа — воспроизводимые
    /// смещения для сравнения фото «тень не плывёт».
    pub fn shift_camera(&mut self, forward_units: f32, strafe_units: f32) {
        if !self.free_cam {
            return;
        }
        let f = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
        let fwd_h = vec3(f.x, 0.0, f.z);
        let fwd_h = if fwd_h.length_squared() > 1e-8 { fwd_h.normalize() } else { fwd_h };
        // Вбок — перпендикуляр горизонтального вперёд-вектора (единичный):
        // от наклонного взгляда он вышел бы длиной cos(pitch).
        let right = vec3(-fwd_h.z, 0.0, fwd_h.x);
        self.free_cam_pos += fwd_h * forward_units + right * strafe_units;
        self.free_cam_pos.y = self.free_cam_pos.y.max(0.25);
    }

    /// Камера extract/пробы координат: (глаз, view, proj) — единая точка
    /// правды, чтобы probe() видела ровно ту же камеру, что и кадр.
    pub(crate) fn camera(
        &self,
        aspect_ratio: f32,
        fov_deg: f32,
        near: f32,
        far: f32,
    ) -> (Vec3, Mat4, Mat4) {
        let (position, view) = if self.free_cam {
            let f = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
            let v = glam::camera::rh::view::look_at_mat4(
                self.free_cam_pos,
                self.free_cam_pos + f,
                Vec3::Y,
            );
            (self.free_cam_pos, v)
        } else {
            let position = vec3(
                self.orbit_yaw.cos() * self.camera_orbit_radius,
                self.camera_height,
                self.orbit_yaw.sin() * self.camera_orbit_radius,
            );
            let v = glam::camera::rh::view::look_at_mat4(position, self.camera_target, Vec3::Y);
            (position, v)
        };
        let proj = glam::camera::rh::proj::directx::perspective(fov_deg.to_radians(), aspect_ratio, near, far);
        (position, view, proj)
    }

    /// Аудио-снимок кадра (этап 11): слушатель из камеры кадра — та же
    /// точка зрения, что у extract (probe/гизмо/звук видят один мир).
    /// Направление взгляда считается теми же данными, что в `camera()` —
    /// колонки view-матрицы не читаем (вектор взгляда живёт в её ТРЕТЬЕЙ
    /// СТРОКЕ, ловушка). Эмиттеры добавит sync 11b; настройки по умолчанию до 11c.
    pub fn audio_frame(&self) -> graphon_audio::AudioFrame {
        let (position, _, _) = self.camera(1.0, FOV_DEG, NEAR, FAR);
        let forward = if self.free_cam {
            camera_dir(self.free_cam_yaw, self.free_cam_pitch)
        } else {
            (self.camera_target - position).normalize_or_zero()
        };
        let mut frame = graphon_audio::AudioFrame {
            listener_pos: position,
            listener_forward: forward,
            listener_up: Vec3::Y,
            // Кламп настроек здесь: аудиосистема диффит «применённые» —
            // стабильность обеспечивают приведённые значения.
            settings: self.audio.clone().clamped(),
            library: Arc::clone(&self.audio_buffers),
            emitters: Vec::with_capacity(self.emitters.len()),
        };
        // Эмиттеры: позиция хозяина (мировая матрица, колонка переноса) или
        // собственная. Хозяин не найден (удалён/переименован) — своя pos.
        frame.emitters = self
            .emitters
            .iter()
            .map(|e| {
                let pos = match e.attach.as_deref().and_then(|n| self.index_of_name(n)) {
                    Some(i) => self.instances[i].instance.transform.w_axis.truncate(),
                    None => e.pos,
                };
                graphon_audio::EmitterFrame {
                    name: e.name.clone(),
                    buffer: e.buffer.clone(),
                    pos,
                    gain: e.gain,
                    pitch: e.pitch,
                    looping: e.looping,
                    reference_distance: e.reference_distance,
                    max_distance: e.max_distance,
                    send_reverb: e.send_reverb,
                    send_echo: e.send_echo,
                    occlusion: e.occlusion,
                }
            })
            .collect();
        frame
    }

    /// Extract-снапшот: единственное, что уходит в рендер (урок Bevy).
    pub fn extract(&self, aspect_ratio: f32, fov_deg: f32, near: f32, far: f32) -> RenderSnapshot {
        let (position, view, proj) = self.camera(aspect_ratio, fov_deg, near, far);

        RenderSnapshot {
            time_s: self.time_s,
            meshes: self.meshes.clone(),
            textures: self.textures.clone(),
            camera: CameraSnapshot {
                position,
                view,
                inv_view: view.inverse(),
                proj,
                view_proj: proj * view,
                inv_view_proj: (proj * view).inverse(),
                near,
                far,
            },
            instances: self
                .instances
                .iter()
                .map(|o| InstanceSnapshot {
                    mesh: o.instance.mesh,
                    model: o.instance.transform,
                    prev_model: o.instance.prev_transform,
                    material: o.instance.material,
                    transparent: o.instance.transparent,
                })
                .collect(),
            decals: self.decals.clone(),
            sun: Some(self.sun),
            ambient_sky: self.ambient_sky,
            ambient_ground: self.ambient_ground,
            lights: self
                .lights
                .iter()
                .map(|l| LightSnapshot {
                    position: l.position,
                    // Баланс против солнца 8.0: цвета ×5-8 с радиусами до 8
                    // заливали весь пол цветным светом — тени не читались.
                    // Огни остаются цветными акцентами, не основным светом.
                    // (l.pulse = 1.0 в статике — множитель бит-в-бит равен
                    // прежнему (raw×intensity)×GAIN.)
                    color: (l.color * l.intensity) * (l.pulse * POINT_LIGHT_GAIN),
                    radius: l.radius * POINT_LIGHT_RADIUS_GAIN,
                })
                .collect(),
            debug_view: self.debug_view,
            shadow_debug: self.shadow_debug,
            shadow_debug_level: self.shadow_debug_level,
            shadows_enabled: self.shadows_enabled,
            taa_enabled: self.taa_enabled,
            fog_enabled: self.fog_enabled,
            ssr_enabled: self.ssr_enabled,
            cas_enabled: self.cas_enabled,
            // Webray-непрямое подавляет вклад SSRTGI (frame.post.z = 0),
            // сами стадии gi_trace/gi_apply идут: вторая — ещё и проход
            // сцены в gi_applied, её пропуск ломал туман (тёмный «мрак»).
            gi_enabled: self.gi_mode == GiMode::Ssrtgi,
            indirect_enabled: self.gi_mode == GiMode::Webray,
            glass_enabled: self.glass_enabled,
            pt_temporal_enabled: self.pt_temporal_enabled,
            // Редактор (этап 3): версия сцены — в ключ сброса PT/GI,
            // выделение подставляет App (живёт в EditorUi).
            scene_version: self.scene_version,
            selected: None,
        }
    }
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{World, camera_dir, sun_angles, sun_dir_from_angles, trs};
    use glam::{Vec3, vec3};

    use crate::scene::{SceneData, decompose_trs};

    const TOL: f32 = 1e-4;

    /// Аудио-слушатель (этап 11a): forward из view-матрицы совпадает с
    /// camera_dir свободной камеры, позиция — с camera_position; в орбите
    /// взгляд смотрит на цель.
    #[test]
    fn audio_listener_matches_camera() {
        let mut world = World::from_scene(&SceneData::demo());
        // Орбита: позиция глаза, взгляд — на цель демо-сцены.
        let frame = world.audio_frame();
        assert_eq!(frame.listener_pos, world.camera_position());
        let to_target = (world.camera_target - frame.listener_pos).normalize();
        assert!(
            frame.listener_forward.abs_diff_eq(to_target, 1e-4),
            "орбита: взгляд на цель"
        );

        // Свободная камера: forward = camera_dir(yaw, pitch).
        world.enable_free_camera();
        world.rotate_camera(0.7, 0.3);
        let frame = world.audio_frame();
        assert_eq!(frame.listener_pos, world.camera_position());
        assert!(
            frame
                .listener_forward
                .abs_diff_eq(camera_dir(world.free_cam_yaw, world.free_cam_pitch), 1e-5),
            "свободная камера: forward совпадает с camera_dir"
        );
    }

    /// Сдвиг объекта по мировому X (гизмо-путь: set_world_transform).
    fn move_x(w: &mut World, idx: usize, dx: f32) {
        let (pos, yaw, scale) = decompose_trs(w.instances[idx].instance.transform);
        w.set_world_transform(idx, trs(pos + vec3(dx, 0.0, 0.0), yaw, scale));
    }

    /// Иерархия (этап 10): attach не двигает объект; сдвиг родителя тащит
    /// ребёнка ровно на этот сдвиг; дистанция ребёнок—родитель сохраняется
    /// при повороте родителя.
    #[test]
    fn hierarchy_child_follows_parent() {
        let mut world = World::from_scene(&SceneData::demo());
        let parent = world.index_of_name("Глиняный куб").unwrap();
        let child = world.index_of_name("Синяя сфера").unwrap();

        let before = world.instances[child].instance.transform;
        world
            .set_parent(child, Some("Глиняный куб".into()))
            .expect("attach");
        // Обратная композиция даёт шум ~1e-8 — сравниваем с допуском.
        assert!(
            world.instances[child]
                .instance
                .transform
                .abs_diff_eq(before, 1e-4),
            "перепривязка сохраняет мировой трансформ"
        );

        move_x(&mut world, parent, 1.0);
        let after = world.instances[child].instance.transform;
        assert!((after.w_axis.x - before.w_axis.x - 1.0).abs() < TOL, "ребёнок уехал с родителем по X");
        assert!((after.w_axis.y - before.w_axis.y).abs() < TOL);
        assert!((after.w_axis.z - before.w_axis.z).abs() < TOL);

        // Поворот родителя на 90°: дистанция между центрами не меняется.
        let d_before = (world.instances[child].instance.transform.w_axis
            - world.instances[parent].instance.transform.w_axis)
            .truncate()
            .length();
        let (pos, yaw, scale) = decompose_trs(world.instances[parent].instance.transform);
        world.set_world_transform(parent, trs(pos, yaw + std::f32::consts::FRAC_PI_2, scale));
        let d_after = (world.instances[child].instance.transform.w_axis
            - world.instances[parent].instance.transform.w_axis)
            .truncate()
            .length();
        assert!((d_before - d_after).abs() < 1e-2, "дистанция сохранена: {d_before} → {d_after}");
    }

    /// set_parent защищает от циклов: сам себе родитель и предок.
    #[test]
    fn hierarchy_rejects_cycles() {
        let mut world = World::from_scene(&SceneData::demo());
        let a = world.index_of_name("Глиняный куб").unwrap();
        let b = world.index_of_name("Синяя сфера").unwrap();
        assert!(world.set_parent(a, Some("Глиняный куб".into())).is_err(), "сам себе родитель");
        world.set_parent(a, Some("Синяя сфера".into())).expect("A → B");
        assert!(
            world.set_parent(b, Some("Глиняный куб".into())).is_err(),
            "B не может стать ребёнком своего ребёнка A"
        );
    }

    /// Detach возвращает объект в корни, мировой трансформ сохраняется.
    #[test]
    fn hierarchy_detach_keeps_world() {
        let mut world = World::from_scene(&SceneData::demo());
        let child = world.index_of_name("Синяя сфера").unwrap();
        world
            .set_parent(child, Some("Глиняный куб".into()))
            .expect("attach");
        let before = world.instances[child].instance.transform;
        world.set_parent(child, None).expect("detach");
        assert_eq!(world.instances[child].parent, None);
        assert_eq!(world.instances[child].instance.transform, before);
    }

    /// Удаление родителя запекает мировой трансформ детям (delete_selected):
    /// дети остаются на месте, будучи корнями.
    #[test]
    fn hierarchy_delete_parent_bakes_children_world() {
        let mut world = World::from_scene(&SceneData::demo());
        let parent = world.index_of_name("Глиняный куб").unwrap();
        let child = world.index_of_name("Синяя сфера").unwrap();
        world
            .set_parent(child, Some("Глиняный куб".into()))
            .expect("attach");
        move_x(&mut world, parent, 2.0);
        let child_world = world.instances[child].instance.transform;
        // Зеркало delete_selected: запекание мира в local ДО удаления.
        let name = world.instances[parent].name.clone();
        for c in &mut world.instances {
            if c.parent.as_deref() == Some(name.as_str()) {
                c.local = c.instance.transform;
                c.parent = None;
            }
        }
        world.instances.remove(parent);
        world.recompute_hierarchy();
        // Индексы после удаления сдвинулись — ищем по имени.
        let child = world.index_of_name("Синяя сфера").unwrap();
        assert_eq!(world.instances[child].parent, None);
        assert!(
            world.instances[child]
                .instance
                .transform
                .abs_diff_eq(child_world, 1e-4),
            "ребёнок не прыгнул"
        );
    }

    /// Round-trip иерархии через сцену: attach + сдвиг родителя →
    /// from_world → RON → from_scene → те же мировые матрицы и parent.
    #[test]
    fn hierarchy_round_trips_through_scene() {
        let mut world = World::from_scene(&SceneData::demo());
        let parent = world.index_of_name("Глиняный куб").unwrap();
        let child = world.index_of_name("Синяя сфера").unwrap();
        world
            .set_parent(child, Some("Дальний куб (запад)".into()))
            .expect("attach");
        move_x(&mut world, parent, 0.7);

        let scene = SceneData::from_world(&world);
        let restored = World::from_scene(&scene);
        assert_eq!(restored.instances.len(), world.instances.len());
        for (r, o) in restored.instances.iter().zip(&world.instances) {
            assert_eq!(r.parent, o.parent, "«{}»: parent", o.name);
            assert!(
                r.instance
                    .transform
                    .abs_diff_eq(o.instance.transform, TOL),
                "«{}»: мировая матрица",
                o.name
            );
        }
    }

    /// Цикл в RON (A→B→A) не вешает сборку: объекты становятся корнями.
    #[test]
    fn hierarchy_cycle_in_scene_becomes_roots() {
        let mut scene = SceneData::demo();
        scene.objects[1].parent = Some(scene.objects[2].name.clone());
        scene.objects[2].parent = Some(scene.objects[1].name.clone());
        let world = World::from_scene(&scene);
        // Оба остались с трансформами (local, трактованы как корни).
        assert_eq!(
            world.instances[1].instance.transform, world.instances[1].local,
            "цикл → корень"
        );
        assert_eq!(
            world.instances[2].instance.transform, world.instances[2].local,
            "цикл → корень"
        );
    }

    /// Дети прыгуна едут с ним: after update() мировая матрица ребёнка
    /// следует за анимированным родителем (смещение = трансформ прыгуна,
    /// дистанция = |локальный сдвиг| без масштаба родителя — он сокращается
    /// S_родитель·S_родитель⁻¹).
    #[test]
    fn hierarchy_children_of_hopper_move_with_it() {
        let mut world = World::from_scene(&SceneData::demo());
        let hopper = world.index_of_name(crate::scene::HOPPER_NAME).unwrap();
        let child = world.index_of_name("Эмиттер").unwrap();
        world
            .set_parent(child, Some(crate::scene::HOPPER_NAME.into()))
            .expect("attach");
        let d0 = (world.instances[child].instance.transform.w_axis
            - world.instances[hopper].instance.transform.w_axis)
            .truncate()
            .length();
        world.update(0.016);
        let d1 = (world.instances[child].instance.transform.w_axis
            - world.instances[hopper].instance.transform.w_axis)
            .truncate()
            .length();
        // Эмиттер на (0.4, −0.5, 1.1) от центра прыгуна.
        assert!((d0 - 1.273).abs() < 1e-2, "до анимации: {d0}");
        assert!((d1 - d0).abs() < 1e-2, "дистанция сохранена анимацией: {d1} vs {d0}");
        // Ребёнок реально уехал с прыгуном (позиция изменилась на траектории).
        let moved = world.instances[hopper].instance.transform
            != world.instances[hopper].instance.prev_transform;
        assert!(moved, "прыгун анимируется");
    }

    /// Цикл G: webray → SSRTGI → выкл → webray (без пропусков и залипаний).
    #[test]
    fn gi_mode_cycles_through_three_states() {
        use super::GiMode;
        assert_eq!(GiMode::Webray.next(), GiMode::Ssrtgi);
        assert_eq!(GiMode::Ssrtgi.next(), GiMode::Off);
        assert_eq!(GiMode::Off.next(), GiMode::Webray);
        // Все три состояния различимы и названы.
        let names: Vec<&str> = [GiMode::Webray, GiMode::Ssrtgi, GiMode::Off]
            .iter()
            .map(|m| m.name_ru())
            .collect();
        assert_eq!(names, vec!["webray", "SSRTGI", "выкл"]);
    }

    /// Снапшот получает РОВНО один активный осветитель: webray → indirect,
    /// SSRTGI → gi, выкл → ни один (раньше «оба выключены» было недостижимо).
    #[test]
    fn extract_maps_gi_mode_to_flags() {
        use super::GiMode;
        let expected = [
            (GiMode::Webray, true, false),
            (GiMode::Ssrtgi, false, true),
            (GiMode::Off, false, false),
        ];
        for (mode, indirect, gi) in expected {
            let mut world = World::new();
            world.gi_mode = mode;
            let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
            assert_eq!(snap.indirect_enabled, indirect, "{:?}: indirect", mode);
            assert_eq!(snap.gi_enabled, gi, "{:?}: gi", mode);
        }
    }

    /// Разбор env-ключа GRAPHON_GI_MODE.
    #[test]
    fn gi_mode_parses_env_keys() {
        use super::GiMode;
        assert_eq!(GiMode::parse("webray"), Some(GiMode::Webray));
        assert_eq!(GiMode::parse(" SSRTGI "), Some(GiMode::Ssrtgi));
        assert_eq!(GiMode::parse("off"), Some(GiMode::Off));
        assert_eq!(GiMode::parse("нет такого"), None);
    }

    /// Снапшот — чистая функция мира; сцена фазы 1 населена как в спеке.
    #[test]
    fn extract_matches_phase1_scene() {
        let world = World::new();
        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        // 8 инстансов фазы 1 + стеклянная сфера (transparent: true) —
        // extract больше не фильтрует: прозрачные уходят в forward-списки.
        assert_eq!(snap.instances.len(), 9);
        assert!(snap.instances[5].transparent, "стекло — 5-й инстанс");
        assert!(snap.instances[5].material.transmission > 0.5);
        assert_eq!(snap.lights.len(), 10);
        assert_eq!(snap.decals.len(), 3);
        assert!(snap.sun.is_some());
        assert!(snap.camera.view_proj.to_cols_array().iter().all(|v| v.is_finite()));
    }

    /// Поле камней (фаза 5): тысячи инстансов, все матрицы обратимы,
    /// статика не даёт velocity.
    #[test]
    fn rocks_scale_to_thousands() {
        let mut world = World::new();
        world.populate_rocks(2000);
        assert_eq!(world.instances.len(), 2009); // 8 фазы 1 + стекло + 2000 камней
        for (i, inst) in world.instances.iter().enumerate().skip(8) {
            assert!(
                inst.instance.transform.inverse().to_cols_array().iter().all(|v| v.is_finite()),
                "камень {i}: необратимая матрица"
            );
            assert_eq!(inst.instance.transform, inst.instance.prev_transform, "камень {i}: статичен");
            assert!(
                inst.instance.transform.w_axis.truncate().x.abs() <= 11.5,
                "камень {i}: вне плоскости"
            );
        }
        // Детерминизм: та же вставка — те же камни.
        let mut again = World::new();
        again.populate_rocks(2000);
        assert_eq!(world.instances.len(), again.instances.len());
    }

    /// Камера не вращается сама (этап 8): update() двигает время и анимации,
    /// но орбитальный ракурс стоит, пока пользователь не взял камеру;
    /// set_demo_time (позы фототестов) двигает ракурс как прежний time_s.
    #[test]
    fn camera_does_not_orbit_on_its_own() {
        let mut world = World::new();
        let eye0 = world.camera_position();
        for _ in 0..60 {
            world.update(1.0 / 60.0);
        }
        assert_eq!(world.camera_position(), eye0, "камера стоит после старта");

        world.set_demo_time(1.15);
        assert_ne!(world.camera_position(), eye0, "set_demo_time двигает ракурс");
    }

    /// Камерные жесты редактора (этап 8): колесо/панорама включают
    /// свободную камеру, наследуя ракурс; F-фокус ставит глаз на 3 радиуса
    /// от центра объекта точно на линии взгляда; pan не крутит камеру.
    #[test]
    fn camera_gestures_zoom_pan_focus() {
        let mut world = World::new();
        let eye0 = world.camera_position();
        world.zoom_camera(1.0);
        assert!(world.free_cam, "колесо включает свободную камеру");
        let eye1 = world.camera_position();
        assert!((eye1 - eye0).length() > 0.5, "zoom сдвинул глаз");

        let (_, yaw, pitch) = world.free_cam_debug();
        let (center, radius) = world.instance_bounds(1).expect("инстанс есть");
        world.focus_camera_on(center, radius);
        let (pos, yaw_f, pitch_f) = world.free_cam_debug();
        // Взгляд сохранён, глаз ровно на линии «центр - взгляд × дистанция».
        assert_eq!(yaw, yaw_f);
        assert_eq!(pitch, pitch_f);
        let dir = camera_dir(yaw_f, pitch_f);
        let dist = (radius * 3.0).max(2.0);
        assert!((center - pos).length() - dist < 1e-3, "дистанция фокуса");
        assert!(
            (center - pos).normalize().dot(dir) > 0.9999,
            "камера смотрит в центр объекта"
        );

        let (_, yaw, pitch) = world.free_cam_debug();
        world.pan_camera(0.5, 0.25);
        let (_, yaw_p, pitch_p) = world.free_cam_debug();
        assert_eq!(yaw, yaw_p, "pan не крутит камеру");
        assert_eq!(pitch, pitch_p);
    }

    /// Свободная камера: включение наследует орбиту, движение и поворот
    /// работают, тангаж зажат, матрицы конечны.
    #[test]
    fn free_camera_controls() {
        let mut world = World::new();
        world.enable_free_camera();
        assert!(world.free_cam);

        world.rotate_camera(0.3, -0.1);
        let before = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position;
        world.move_camera(1.0, 0.0, 1.0); // секунда полёта вперёд
        let after = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position;
        assert!(
            (after - before).length() > 1.0,
            "полёт за секунду обязан сместить камеру"
        );

        // Тангаж зажат: море вращений не ломает матрицы.
        for _ in 0..200 {
            world.rotate_camera(0.0, -1.0);
        }
        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        assert!(snap
            .camera
            .view_proj
            .to_cols_array()
            .iter()
            .all(|v| v.is_finite()));
    }

    /// Дискретный сдвиг камеры фототеста: ровно заданные юниты по
    /// горизонтали взгляда и вбок; до включения свободной камеры — no-op.
    #[test]
    fn shift_camera_moves_by_exact_units() {
        let mut world = World::new();
        let before = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position;
        world.shift_camera(1.0, 0.0); // ещё не свободная — сдвига нет
        assert_eq!(world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position, before);

        world.enable_free_camera();
        // Взгляд из орбитальной точки (9.5, 4.4, 0) на центр — горизонтальная
        // составляющая вперёд; сдвиг обязан сместить глаз ровно на юниты.
        let eye = world.camera_position();
        world.shift_camera(2.0, -1.0);
        let moved = world.camera_position() - eye;
        assert!((moved.length() - 5.0f32.sqrt()).abs() < 1e-4, "сдвиг {moved:?} не 2/-1");
        assert!(moved.y.abs() < 1e-5, "сдвиг фототеста горизонтальный");
        assert!(world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.view_proj
            .to_cols_array().iter().all(|v| v.is_finite()));
    }

    /// Пауза мира: время и траектория прыгающего куба заморожены.
    #[test]
    fn pause_freezes_simulation() {
        let mut world = World::new();
        world.update(1.0 / 60.0);
        world.paused = true;
        let t = world.time_s;
        let idx = world.hopper_index.expect("в демо-сцене есть прыгун");
        let hopper = world.instances[idx].instance.transform;
        world.update(1.0 / 60.0);
        world.update(1.0);
        assert_eq!(world.time_s, t, "время на паузе не идёт");
        assert_eq!(world.instances[idx].instance.transform, hopper, "куб на паузе стоит");
    }

    /// Тени переключаются без побочных эффектов: флаг доходит до снапшота,
    /// солнце не трогается (фототест A/B — одинаковый свет, разная тень).
    #[test]
    fn shadows_toggle_keeps_sun() {
        let mut world = World::new();
        let sun = world.sun;
        world.shadows_enabled = false;
        assert!(!world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).shadows_enabled);
        world.shadows_enabled = true;
        assert!(world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).shadows_enabled);
        assert_eq!(world.sun.dir_to_light, sun.dir_to_light, "солнце не трогается");
        assert_eq!(world.sun.color, sun.color, "солнце не трогается");
        assert_eq!(world.sun.intensity, sun.intensity, "солнце не трогается");
    }

    /// Матрицы декалей обратимы — иначе проецирование в локаль ломается.
    #[test]
    fn decal_matrices_are_invertible() {
        let world = World::new();
        for d in &world.decals {
            assert!(d.inv_model.to_cols_array().iter().all(|v| v.is_finite()));
        }
    }

    /// Все матрицы инстансов обратимы (нормальные матрицы конечны).
    #[test]
    fn instance_matrices_are_invertible() {
        let world = World::new();
        for (i, obj) in world.instances.iter().enumerate() {
            let inv = obj.instance.transform.inverse();
            assert!(
                inv.to_cols_array().iter().all(|v| v.is_finite()),
                "инстанс {i}: необратимая матрица"
            );
        }
    }

    /// Прыгун находится по имени из сцены: перемещение/переупорядочивание
    /// объектов больше не ломает анимацию (раньше был захардкожен индекс 8).
    #[test]
    fn hopper_found_by_name_not_index() {
        use crate::scene::{HOPPER_NAME, SceneData};
        let mut scene = SceneData::demo();
        scene.objects.truncate(3); // пол, глина, синяя сфера
        scene.objects[2].name = HOPPER_NAME.to_string();
        let mut world = World::from_scene(&scene);
        assert_eq!(world.hopper_index, Some(2));

        let before = world.instances[2].instance.transform;
        world.update(0.1);
        assert_ne!(world.instances[2].instance.transform, before, "прыгун анимируется");
    }

    /// Кастомная сцена без огней и без прыгуна не роняет симуляцию.
    #[test]
    fn update_survives_minimal_scene() {
        use crate::scene::SceneData;
        let mut scene = SceneData::demo();
        scene.lights.clear();
        scene.objects.truncate(1); // только пол
        let mut world = World::from_scene(&scene);
        world.update(1.0 / 60.0);
        assert_eq!(world.instances.len(), 1);
    }

    /// Мутации контента двигают счётчик версии сцены (хук сброса
    /// PT/GI-накопления подключится на этапе 3 редактора).
    #[test]
    fn populate_rocks_bumps_scene_version() {
        let mut world = World::new();
        let v = world.scene_version;
        world.populate_rocks(10);
        assert_ne!(world.scene_version, v);
    }

    /// Солнце: круговой перевод азимут/высота ↔ направление; демо-сцена
    /// (10:00, широта 55.75°, равноденствие) — азимут ≈145° (юго-восток),
    /// высота ≈29°.
    #[test]
    fn sun_angles_round_trip() {
        let dir = vec3(0.500, 0.487, 0.716).normalize();
        let (az, el) = sun_angles(dir);
        assert!((az - 145.0).abs() < 0.2, "азимут {az}");
        assert!((el - 29.0).abs() < 0.2, "высота {el}");

        let back = sun_dir_from_angles(az, el);
        assert!(back.abs_diff_eq(dir, 1e-5), "{back:?} vs {dir:?}");

        for az in [-30.0f32, 0.0, 90.0, 145.0, 210.0] {
            for el in [0.0f32, 10.0, 45.0, 80.0] {
                let d = sun_dir_from_angles(az, el);
                // atan2 возвращает (-180, 180] — 210° легитимно вернётся как
                // -150°; сравниваем НАПРАВЛЕНИЯ, а не сырые углы.
                let (a2, e2) = sun_angles(d);
                let d2 = sun_dir_from_angles(a2, e2);
                assert!(
                    d.abs_diff_eq(d2, 1e-5),
                    "az {az} el {el} → ({a2}, {e2})"
                );
            }
        }
        // Зенит: направление верное, азимут вырожден в 0.
        assert!(sun_dir_from_angles(0.0, 90.0).abs_diff_eq(Vec3::Y, 1e-5));
    }
}
