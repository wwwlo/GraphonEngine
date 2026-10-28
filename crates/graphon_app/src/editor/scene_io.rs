//! Сцены как файлы: save/load/save_as/new, вход и выход из
//! игрового режима, выбор сцены через браузер.
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики)

use super::*;

impl EditorSession {
    /// Ctrl+S: сборка сцены из живого мира и запись в файл сессии (.ges).
    /// uid ассетов подставляется из реестра мира. В Play правки мира —
    /// временные (Stop откатит), сохранять их нельзя — операция блокируется.
    pub fn save_scene(&mut self, world: &World) {
        if world.playing {
            log::warn!("сохранение в Play заблокировано — выйдите из Play (Esc/F5)");
            return;
        }
        let scene = SceneData::from_world(world);
        match scene.save_ges(&self.scene_path, Some(&world.assets)) {
            Ok(()) => {
                log::info!(
                    "сцена сохранена: {} ({} объектов, {} огней)",
                    self.scene_path,
                    scene.objects.len(),
                    scene.lights.len()
                );
                self.add_toast(
                    crate::toast::Kind::Success,
                    format!("Сцена сохранена: {}", self.scene_path),
                );
            }
            Err(e) => {
                log::warn!("сохранение не удалось: {e}");
                self.add_toast(
                    crate::toast::Kind::Error,
                    format!("Сохранение не удалось: {e}"),
                );
            }
        }
    }

    /// Ctrl+O: загрузка файла сцены по пути из поля «Файл» (путь правится
    /// текстом). Поле остаётся как ввели при фейле — опечатку можно
    /// исправить и повторить; Ctrl+S по нему же работает как «сохранить как».
    pub fn load_scene(&mut self, world: &mut World) {
        let path = self.scene_path.clone();
        self.load_scene_from(world, &path);
    }

    /// Загрузка по явному пути (файловый диалог, недавние, браузер ассетов).
    /// Мир заменяется целиком; индексы и история относятся к прежнему миру —
    /// выделение и undo/redo сбрасываются. В Play загрузка блокируется (мир
    /// подменили бы под ногами игрока). Путь сессии и мира коммитится только
    /// при успехе: упавший парсинг не должен оставлять прежний мир
    /// нацеленным на выбранный файл — следующий Ctrl+S молча записал бы
    /// старую сцену в него.
    pub fn load_scene_from(&mut self, world: &mut World, path: &str) {
        if world.playing {
            log::warn!("загрузка в Play заблокирована — выйдите из Play (Esc/F5)");
            return;
        }
        // Реестр в мир должен попасть ДО спавна инстансов (этап 18):
        // uid-ссылки резолвятся при спавне, прежний from_scene терял
        // реестр — ссылки жили на путь-фолбэке, Ctrl+S писал uid: 0.
        let assets = world.assets.clone();
        match SceneData::load(path, &assets) {
            Ok(scene) => {
                // Уходящая сцена: снимок камеры — в момент переключения,
                // ровно с тем ракурсом, с которым ушли (не на тике).
                let prev_scene = world.scene_path.clone();
                if !prev_scene.is_empty() {
                    self.scene_camera_views
                        .insert(prev_scene, world.editor_camera_prefs());
                }
                // Мир заменён целиком: серийник нового мира сам меняет
                // PT-ключ (база scene_version) и scene_serial снапшота —
                // touch() для сброса накопления не нужен. Рендер-тоглы и
                // ассет-база переживают замену (replace_with_scene).
                world.replace_with_scene(&scene);
                self.scene_path = path.to_owned();
                world.scene_path = self.scene_path.clone();
                // Входящая сцена: сохранённый ракурс применяется сразу,
                // до первого кадра — дефолтный ракурс не мелькает. Нет
                // записи — остаются дефолты загрузки.
                if let Some(prefs) = self.scene_camera_views.get(&self.scene_path).copied() {
                    world.apply_editor_camera_prefs(&prefs);
                    log::info!("ракурс камеры сцены восстановлен: {}", self.scene_path);
                }
                // Недавние сцены: успешная загрузка — свежая запись.
                self.push_recent_scene(path);
                // Успешная загрузка гасит прежнее окно ошибки; предупреждения
                // парсера (uid-подмены, дубли id…) — окном-сводкой.
                self.load_error = None;
                self.load_warnings = scene.warnings;
                self.selected = None;
                self.gizmo_drag = None;
                self.particles_sel = None;
                self.selected_camera = None;
                self.extra_selected.clear();
                self.undo.clear();
                self.redo.clear();
                log::info!(
                    "сцена загружена: {} ({} объектов)",
                    self.scene_path,
                    world.instances.len()
                );
                let warnings = self.load_warnings.len();
                if warnings == 0 {
                    self.add_toast(crate::toast::Kind::Success, "Сцена загружена");
                } else {
                    self.add_toast(
                        crate::toast::Kind::Warn,
                        format!("Сцена загружена, предупреждений: {warnings}"),
                    );
                }
            }
            Err(e) => {
                // Предупреждения прежней успешной загрузки к новой сцене
                // не относятся — оставаться они должны только при ошибке.
                self.load_warnings = Vec::new();
                log::warn!("загрузка не удалась: {e}");
                self.load_error = Some(e);
            }
        }
    }

    // ─── Play mode (этап 21c) ────────────────────────────────────────────

    /// Играть/стоп (кнопка тулбара, F5). Вход: снимок мира → world.start_play.
    /// Выход: world.stop_play + восстановление из снимка (правки симуляции
    /// откатываются, undo-история не трогается — Play в историю не пишется).
    pub fn toggle_play(&mut self, world: &mut World) {
        if world.playing {
            self.exit_play(world);
        } else {
            self.play_snapshot = Some(world.snapshot());
            world.start_play();
        }
    }

    /// Принудительный выход из Play (Esc): восстановление мира из снимка.
    /// Снимок без нужды (уже вне Play) — молча игнор.
    pub fn exit_play(&mut self, world: &mut World) {
        world.stop_play();
        if let Some(snap) = self.play_snapshot.take() {
            world.restore(snap);
            self.gizmo_drag = None;
            log::info!("play: мир восстановлен из снимка");
        }
    }

    /// Файловый диалог (этап 8): выбор .ges-сцены, затем обычная загрузка.
    /// Синхронный диалог блокирует GUI-поток — рендер-поток приостанавливает
    /// заказ кадров (render-driven), после закрытия цикл продолжается.
    pub fn browse_and_load_scene(&mut self, world: &mut World) {
        let Some(file) = rfd::FileDialog::new()
            .add_filter("Сцены GraphonEngine", &["ges"])
            .set_title("Открыть сцену")
            .pick_file()
        else {
            return;
        };
        self.load_scene_from(world, &file.to_string_lossy());
    }

    // ─── Настройки редактора (этап 27) ──────────────────────────────────
}

impl EditorSession {
    /// Сохранить как (этап 24d): rfd-диалог имени, затем обычное
    /// сохранение по выбранному пути.
    pub fn save_scene_as(&mut self, world: &mut World) {
        if world.playing {
            log::warn!("сохранение в Play заблокировано — выйдите из Play (Esc/F5)");
            return;
        }
        let Some(file) = rfd::FileDialog::new()
            .add_filter("Сцены GraphonEngine", &["ges"])
            .set_title("Сохранить сцену как")
            .set_file_name("scene.ges")
            .save_file()
        else {
            return;
        };
        let mut path = file.to_string_lossy().into_owned();
        if !path.ends_with(".ges") {
            path.push_str(".ges");
        }
        self.scene_path = path;
        self.save_scene(world);
        // Файл появился — запись в недавних оправдана.
        let saved = self.scene_path.clone();
        self.push_recent_scene(&saved);
    }

    /// Новая сцена (этап 24d): пустой мир, история и выделение сброшены,
    /// путь файла очищен. Реестр ассетов переживает (миру нужен для
    /// последующих импортов).
    pub fn new_scene(&mut self, world: &mut World) {
        self.exit_play(world);
        // Уходящая сцена: снимок камеры — как при загрузке другой сцены.
        let prev_scene = world.scene_path.clone();
        if !prev_scene.is_empty() {
            self.scene_camera_views
                .insert(prev_scene, world.editor_camera_prefs());
        }
        // Рендер-тоглы и ассет-база переживают смену сцены — как при
        // загрузке файла (replace_with_scene).
        world.replace_with_scene(&SceneData::empty());
        world.scene_path = String::new();
        self.scene_path = String::new();
        self.selected = None;
        self.selected_group = None;
        self.selected_camera = None;
        self.particles_sel = None;
        self.gizmo_drag = None;
        self.extra_selected.clear();
        self.copied.clear();
        self.undo.clear();
        self.redo.clear();
        world.touch();
        log::info!("новая сцена");
    }
}
