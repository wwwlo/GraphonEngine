//! Сцены как файлы: save/load/save_as/new, вход и выход из
//! игрового режима, выбор сцены через браузер.
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики)

use super::*;

impl EditorSession {
    /// Ctrl+S: сборка сцены из живого мира и запись в файл сессии (.ges).
    /// uid ассетов подставляется из реестра мира. В Play правки мира —
    /// временные (Stop откатит), сохранять их нельзя — операция блокируется.
    /// Успешная запись снимает флаг грязного состояния (страж мультисценности).
    pub fn save_scene(&mut self, world: &World) {
        if world.playing {
            log::warn!("сохранение в Play заблокировано — выйдите из Play (Esc/F5)");
            return;
        }
        let scene = SceneData::from_world(world);
        match scene.save_ges(&self.scene_path, Some(&world.assets)) {
            Ok(()) => {
                self.scene_dirty = false;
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

    /// Загрузка по явному пути (файловый диалог, недавние, браузер ассетов,
    /// переключатель сцен ленты). Мир заменяется целиком; индексы и история
    /// относятся к прежнему миру — выделение и undo/redo сбрасываются.
    /// Страж мультисценности: при несохранённых правках загрузка не
    /// выполняется — действие откладывается в `pending_guard` до решения
    /// модалки «Сохранить / Не сохранять / Отмена».
    pub fn load_scene_from(&mut self, world: &mut World, path: &str) {
        if world.playing || !self.scene_dirty {
            self.load_scene_from_now(world, path);
            return;
        }
        self.pending_guard = Some(PendingGuard {
            action: GuardAction::Open(path.to_owned()),
        });
    }

    /// Непосредственная загрузка (без стража): resolve_guard, чистые сцены
    /// и внутренние переходы. В Play загрузка блокируется (мир подменили бы
    /// под ногами игрока). Путь сессии и мира коммитится только при успехе:
    /// упавший парсинг не должен оставлять прежний мир нацеленным на
    /// выбранный файл — следующий Ctrl+S молча записал бы старую сцену в него.
    pub(crate) fn load_scene_from_now(&mut self, world: &mut World, path: &str) -> bool {
        if world.playing {
            log::warn!("загрузка в Play заблокирована — выйдите из Play (Esc/F5)");
            return false;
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
                // Загруженная сцена чиста по определению (страж
                // мультисценности).
                self.scene_dirty = false;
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
                true
            }
            Err(e) => {
                // Предупреждения прежней успешной загрузки к новой сцене
                // не относятся — оставаться они должны только при ошибке.
                self.load_warnings = Vec::new();
                log::warn!("загрузка не удалась: {e}");
                self.load_error = Some(e);
                false
            }
        }
    }

    // ─── Play mode (этап 21c) ────────────────────────────────────────────

    /// Играть/стоп (лента ribbon, F5). Вход: снимок мира → world.start_play.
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
    /// путь файла очищен. Страж мультисценности: при несохранённых правках
    /// действие откладывается в `pending_guard` до решения модалки.
    pub fn new_scene(&mut self, world: &mut World) {
        if !world.playing && self.scene_dirty {
            self.pending_guard = Some(PendingGuard {
                action: GuardAction::New,
            });
            return;
        }
        self.new_scene_now(world);
    }

    /// Непосредственное создание новой сцены (без стража): пустой мир,
    /// история и выделение сброшены, путь файла очищен. Реестр ассетов
    /// переживает (миру нужен для последующих импортов).
    pub(crate) fn new_scene_now(&mut self, world: &mut World) {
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
        // Новая сцена чиста по определению (страж мультисценности).
        self.scene_dirty = false;
        world.touch();
        log::info!("новая сцена");
    }

    // ─── Страж несохранённых правок (мультисценность) ────────────────────

    /// Решение модалки стража: `save == true` — «Сохранить» (пустой путь
    /// ведёт в диалог «Сохранить как»; отмена диалога оставляет модалку),
    /// `save == false` — «Не сохранять». После успешного сохранения (или
    /// при отказе от него) отложенное действие выполняется.
    pub fn resolve_guard(&mut self, world: &mut World, save: bool) {
        if save {
            if self.scene_path.is_empty() {
                self.save_scene_as(world);
            } else {
                self.save_scene(world);
            }
            if self.scene_dirty {
                // Запись не удалась или пользователь отменил «Сохранить
                // как» — действие не выполняется, модалка остаётся.
                return;
            }
        }
        self.run_guarded_action(world);
    }

    /// «Отмена» модалки стража: отложенное действие снимается.
    pub fn cancel_guard(&mut self) {
        self.pending_guard = None;
    }

    /// Выполнить отложенное действие (вызывается resolve_guard после
    /// решения пользователя; путь без стража идёт сразу сюда).
    fn run_guarded_action(&mut self, world: &mut World) {
        let Some(guard) = self.pending_guard.take() else {
            return;
        };
        match guard.action {
            GuardAction::Open(path) => {
                self.load_scene_from_now(world, &path);
            }
            // ПР4: «Играть из стартовой» — после стража грязной сцены сцена
            // открывается и сразу входит в Play (снимок — как у toggle_play).
            GuardAction::OpenPlay(path) => {
                if self.load_scene_from_now(world, &path) && !world.playing {
                    self.play_snapshot = Some(world.snapshot());
                    world.start_play();
                }
            }
            GuardAction::New => self.new_scene_now(world),
            // Выход из приложения: main.rs завершает цикл по флагу
            // (exit живёт в обоих путях закрытия окна).
            GuardAction::Quit => self.quit_confirmed = true,
        }
    }

    /// «Играть из стартовой» (лента «Игра» → «проект▾», ПР4): стартовая
    /// сцена проекта (uid в приоритете) открывается и сразу входит в Play.
    /// Страж мультисценности: грязная сцена откладывает действие в
    /// `pending_guard` (GuardAction::OpenPlay). Без стартовой — тост.
    pub fn play_start_scene(&mut self, world: &mut World) {
        let Some(r) = world.project.start_scene.clone() else {
            self.add_toast(crate::toast::Kind::Warn, "Стартовая сцена не задана");
            return;
        };
        let Some(rel) = crate::project::resolve_scene_path(&r, &world.assets) else {
            self.add_toast(crate::toast::Kind::Warn, "Стартовая сцена: пустая ссылка");
            return;
        };
        let path = crate::project::scene_file_path(&rel);
        if world.playing || !self.scene_dirty {
            if self.load_scene_from_now(world, &path) && !world.playing {
                self.play_snapshot = Some(world.snapshot());
                world.start_play();
            }
            return;
        }
        self.pending_guard = Some(PendingGuard {
            action: GuardAction::OpenPlay(path),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{test_session, Command};
    use crate::scene::SceneData;
    use crate::world::World;

    /// Путь к .ges в репозитории (CWD тестов — crates/graphon_app).
    fn repo_scene(name: &str) -> String {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("assets/scenes")
            .join(name)
            .to_string_lossy()
            .into_owned()
    }

    /// ПР4: «Играть из стартовой» — грязная сцена откладывает действие в
    /// страж (OpenPlay); «Не сохранять» открывает стартовую и сразу
    /// входит в Play. Чистая сцена — без модалки, сразу Play.
    #[test]
    fn play_start_scene_guards_dirty_and_enters_play() {
        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        world.project.start_scene = Some(crate::scene::GesRef {
            uid: 0,
            // Абсолютный путь: cwd тестов — пакет, не корень репо.
            path: repo_scene("demo.ges"),
        });
        // Грязная: действие уходит в страж.
        session.scene_dirty = true;
        session.play_start_scene(&mut world);
        assert!(
            matches!(
                session.pending_guard.as_ref().map(|g| &g.action),
                Some(GuardAction::OpenPlay(_))
            ),
            "грязная сцена — действие в страже"
        );
        assert!(!world.playing, "Play не стартовал до решения стража");
        // «Не сохранять»: сцена открыта, Play пошёл.
        session.resolve_guard(&mut world, false);
        assert!(session.pending_guard.is_none(), "страж решён");
        assert!(world.playing, "вход в Play после открытия стартовой");
        assert_eq!(
            world.scene_name, "Демо-сцена фазы 1",
            "открыта стартовая сцена"
        );
        session.exit_play(&mut world);

        // Чистая: без стража, сразу Play.
        session.play_start_scene(&mut world);
        assert!(session.pending_guard.is_none(), "чистая — без стража");
        assert!(world.playing, "сразу в Play");
        session.exit_play(&mut world);

        // Без стартовой — тост, ничего не происходит.
        world.project.start_scene = None;
        session.play_start_scene(&mut world);
        assert!(!world.playing, "без стартовой Play не стартует");
        assert!(session.pending_guard.is_none());
    }

    /// Жизненный цикл флага грязного состояния (страж мультисценности):
    /// контентная команда пачкает, save/load/new снимают.
    #[test]
    fn dirty_flag_lifecycle() {
        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        assert!(!session.is_dirty(), "свежая сцена чиста");

        // Контентная команда помечает грязным.
        session.push(Command::PostStack {
            before: vec![],
            after: vec![7],
        });
        assert!(session.is_dirty(), "push контентной команды — грязно");

        // Успешное сохранение снимает флаг и пишет файл.
        let tmp =
            std::env::temp_dir().join(format!("ge_guard_lifecycle_{}.ges", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        session.scene_path = tmp.to_string_lossy().into_owned();
        session.save_scene(&world);
        assert!(!session.is_dirty(), "save снимает флаг");
        assert!(tmp.exists(), "сцена записана");
        let _ = std::fs::remove_file(&tmp);

        // Успешная загрузка снимает флаг. Guarded-путь при грязном флаге
        // отложил бы действие (отдельный тест) — здесь проверяем саму
        // загрузку, зовём непосредственный вариант.
        session.mark_dirty();
        session.load_scene_from_now(&mut world, &repo_scene("demo.ges"));
        assert!(!session.is_dirty(), "load снимает флаг");

        // Новая сцена (чистая) выполняется сразу и чиста.
        session.new_scene(&mut world);
        assert!(!session.is_dirty(), "new снимает флаг");
        assert!(world.scene_path.is_empty(), "путь новой сцены пуст");
    }

    /// Грязная сцена откладывает открытие до решения модалки стража:
    /// «Отмена» снимает pending, «Не сохранять» выполняет переход.
    #[test]
    fn dirty_open_deferred_until_guard_resolves() {
        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        let other = repo_scene("play_smoke.ges");
        session.mark_dirty();
        session.load_scene_from(&mut world, &other);
        assert!(
            session.pending_guard.is_some(),
            "грязно: переход отложен модалкой"
        );
        assert_eq!(world.scene_name, "Демо-сцена фазы 1", "мир не тронут");

        // Отмена: pending снят, мир и флаг прежние.
        session.cancel_guard();
        assert!(session.pending_guard.is_none());
        assert!(session.is_dirty());

        // Повторный переход + «Не сохранять»: выполняется, флаг чист.
        session.load_scene_from(&mut world, &other);
        session.resolve_guard(&mut world, false);
        assert!(session.pending_guard.is_none());
        assert_eq!(world.scene_path, other, "переход выполнен");
        assert!(!session.is_dirty(), "загруженная сцена чиста");
    }

    /// «Сохранить» в модалке пишет файл, затем выполняет переход.
    #[test]
    fn guard_save_then_open() {
        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        let other = repo_scene("demo.ges");
        let tmp = std::env::temp_dir().join(format!("ge_guard_save_{}.ges", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        session.scene_path = tmp.to_string_lossy().into_owned();
        session.mark_dirty();
        session.load_scene_from(&mut world, &other);
        session.resolve_guard(&mut world, true);
        assert!(tmp.exists(), "файл записан перед переходом");
        assert!(!session.is_dirty(), "сохранение сняло флаг");
        assert_eq!(world.scene_path, other, "переход выполнен после записи");
        let _ = std::fs::remove_file(&tmp);
    }

    /// Грязная «новая сцена» откладывается; «Не сохранять» выполняет.
    #[test]
    fn dirty_new_scene_deferred() {
        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        session.mark_dirty();
        session.new_scene(&mut world);
        assert!(
            matches!(
                session.pending_guard.as_ref().map(|g| &g.action),
                Some(GuardAction::New)
            ),
            "грязно: новая сцена отложена"
        );
        assert_eq!(world.scene_name, "Демо-сцена фазы 1", "мир не тронут");
        session.resolve_guard(&mut world, false);
        assert!(world.scene_path.is_empty(), "новая сцена создана");
        assert!(!session.is_dirty());
    }

    /// Страж Quit: решение ставит quit_confirmed — main.rs завершает цикл
    /// по флагу.
    #[test]
    fn guard_quit_sets_confirmed() {
        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        session.pending_guard = Some(PendingGuard {
            action: GuardAction::Quit,
        });
        session.resolve_guard(&mut world, false);
        assert!(session.quit_confirmed, "выход подтверждён");
        assert!(session.pending_guard.is_none());
    }

    /// В Play страж не вмешивается: загрузка блокируется штатно, pending
    /// не ставится (модалка в Play не появляется).
    #[test]
    fn guard_skipped_in_play() {
        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        world.playing = true;
        session.mark_dirty();
        session.load_scene_from(&mut world, &repo_scene("demo.ges"));
        assert!(session.pending_guard.is_none(), "в Play — штатный блок");
        assert!(session.is_dirty(), "флаг прежний");
    }

    /// Правки посторонних ассетов (.gsg и т.п.) сцену не пачкают: граф
    /// живёт в своём файле и в .ges не пишется.
    #[test]
    fn asset_commands_do_not_dirty_scene() {
        let mut session = test_session();
        session.push(Command::ShaderGraph {
            rel: "shader_graphs/x.gsg".into(),
            before: String::new(),
            after: "nodes: []".into(),
        });
        assert!(!session.is_dirty(), ".gsg — посторонний ассет");
        session.push(Command::Batch {
            cmds: vec![Command::PostStack {
                before: vec![],
                after: vec![3],
            }],
        });
        assert!(session.is_dirty(), "batch с контентной командой — грязно");
    }
}
