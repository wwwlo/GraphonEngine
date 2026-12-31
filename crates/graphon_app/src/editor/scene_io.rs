//! Сцены как файлы: save/load/save_as/new, аддитивная загрузка,
//! сейв по сценам и закрытие (мультисцена), вход и выход из игрового
//! режима, выбор сцены через браузер.
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики;
//! мультисцена — МС-1..МС-3, реестр сцен в scenes.rs)

use super::*;

impl EditorSession {
    /// Ctrl+S: сборка сцены из живого мира и запись в файл сессии (.ges).
    /// uid ассетов подставляется из реестра мира. В Play правки мира —
    /// временные (Stop откатит), сохранять их нельзя — операция блокируется.
    /// Успешная запись снимает флаг грязного состояния (страж мультисценности).
    pub fn save_scene(&mut self, world: &World) {
        let path = self.scene_path.clone();
        self.save_scene_to(world, &path);
    }

    fn save_scene_to(&mut self, world: &World, path: &str) -> bool {
        if self.in_prefab_stage(){return self.save_prefab_stage(world);}
        if world.playing {
            log::warn!("сохранение в Play заблокировано — выйдите из Play (Esc/F5)");
            return false;
        }
        // Превью последовательности держит в мире кадр таймлайна, не
        // авторскую сцену: его нельзя записывать в .ges (как запрет в Play).
        if self.sequence_editor.preview {
            log::warn!(
                "сохранение при открытом превью последовательности заблокировано — остановите превью (■)"
            );
            // Warn-тост — один раз за превью: повторные Ctrl+S не спамят.
            if !self.sequence_editor.preview_save_warned {
                self.sequence_editor.preview_save_warned = true;
                self.add_toast(
                    crate::toast::Kind::Warn,
                    "Превью последовательности: остановите превью (■), чтобы сохранить сцену",
                );
            }
            return false;
        }
        let mut scene = if self.scenes.len() > 1 {
            let active = self.active_scene_ref();
            let mut s = SceneData::from_world_subset(world, &active.entity_ids);
            s.name = active.name.clone();
            s
        } else {
            SceneData::from_world(world)
        };
        self.active_scene_mut()
            .write_post_settings(world, &mut scene);
        let (obj_count, light_count) = (scene.objects.len(), scene.lights.len());
        match scene.save_ges(path, Some(&world.assets)) {
            Ok(()) => {
                self.active_scene_mut().dirty = false;
                self.active_scene_mut().source = scene;
                if self.scenes.len() == 1 {
                    self.active_scene_mut().name = world.scene_name.clone();
                }
                log::info!(
                    "сцена сохранена: {} ({} объектов, {} огней)",
                    path,
                    obj_count,
                    light_count
                );
                self.add_toast(
                    crate::toast::Kind::Success,
                    format!("Сцена сохранена: {path}"),
                );
                true
            }
            Err(e) => {
                log::warn!("сохранение не удалось: {e}");
                self.add_toast(
                    crate::toast::Kind::Error,
                    format!("Сохранение не удалось: {e}"),
                );
                false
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
        if self.block_stage_scene_command(){return;}
        if world.playing || !self.any_dirty() {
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
        if self.block_stage_scene_command(){return false;}
        if world.playing {
            log::warn!("загрузка в Play заблокирована — выйдите из Play (Esc/F5)");
            return false;
        }
        // Превью секвенции — снять до смены сцены: снимок восстанавливается
        // в СТАРОЙ сцене, иначе мир новой сцены остался бы «поставленным»
        // кадром таймлайна.
        if self.sequence_editor.preview {
            crate::sequence_editor::stop_preview(world, self);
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
                // Реестр мультисцены: открытие = одна сцена (решение 6 —
                // закрыть всё, открыть одну); сет id собирается из мира.
                self.reset_scenes(path.to_owned(), &scene, world);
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
                // парсера (uid-подмены, дубли id…) — окном-сводкой. Теги вне
                // словаря проекта (закрытый реестр) — туда же.
                self.load_error = None;
                let mut tag_warnings = crate::project::unknown_scene_tags(&scene, &world.project);
                self.load_warnings = scene.warnings;
                self.load_warnings.append(&mut tag_warnings);
                self.load_warnings.extend(world.unresolved_prefab_warnings().map(str::to_owned));
                self.selected = None;
                self.gizmo_drag = None;
                self.selected_camera = None;
                self.extra_selected.clear();
                self.undo.clear();
                self.redo.clear();
                // Загруженная сцена чиста по определению (страж
                // мультисценности — флаг снят reset_scenes).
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
        if self.block_stage_scene_command(){return;}
        if world.playing {
            self.exit_play(world);
        } else {
            // Превью секвенции — снять до снимка Play: иначе Stop вернул
            // бы не авторскую сцену, а кадр таймлайна.
            if self.sequence_editor.preview {
                crate::sequence_editor::stop_preview(world, self);
            }
            self.play_snapshot = Some(world.snapshot());
            world.start_play();
        }
    }

    /// Принудительный выход из Play (Esc): восстановление мира из снимка.
    /// Снимок без нужды (уже вне Play) — молча игнор.
    /// «Играть из стартовой» вернёт и пулы, и идентичность открытой
    /// сцены (путь/имя/реестр мультисцены/выделение/ракурс) из PlayReturn.
    pub fn exit_play(&mut self, world: &mut World) {
        world.stop_play();
        self.gizmo_drag = None;
        if let Some(ret) = self.play_return.take() {
            world.restore(ret.snap);
            self.scene_path = ret.scene_path.clone();
            world.scene_path = ret.scene_path;
            world.scene_name = ret.scene_name;
            self.scenes = ret.scenes;
            self.active_scene = ret.active_scene;
            self.selected = ret.selected;
            // Ракурс камеры открытой сцены: на входе он ушёл в
            // scene_camera_views — возвращаем, как при обычном переключении.
            if let Some(prefs) = self.scene_camera_views.get(&self.scene_path) {
                world.apply_editor_camera_prefs(prefs);
            }
            log::info!("play: возврат к сцене редактора «{}»", world.scene_name);
            return;
        }
        if let Some(snap) = self.play_snapshot.take() {
            world.restore(snap);
            log::info!("play: мир восстановлен из снимка");
        }
    }

    /// «Продолжить с последнего сейва» (меню кнопки «Играть»): вход в Play
    /// с применением свежайшего слота saves/*.gesave. Ошибка загрузки —
    /// тост, в Play не входим.
    pub fn play_from_latest_save(&mut self, world: &mut World) {
        if self.block_stage_scene_command(){return;}
        match World::latest_save().map(|p| (p.clone(), crate::world::SaveFile::load(&p))) {
            Some((_, Ok(save))) => self.start_play_with_save(world, &save),
            Some((path, Err(e))) => {
                self.add_toast(
                    crate::toast::Kind::Error,
                    format!("Сейв {}: {e}", path.display()),
                );
            }
            None => {
                self.add_toast(
                    crate::toast::Kind::Warn,
                    "Нет ни одного сейва (saves/*.gesave)",
                );
            }
        }
    }

    /// Ядро «продолжить»: снимок → старт Play → apply_save (механика — как
    /// у ноды «Загрузить сцену», Б6: контент сейва заменяет контент мира
    /// в памяти, файл текущей сцены не трогается, Stop откатывает
    /// редакторский снимок, грязный страж сцены не нужен). Ошибка
    /// применения — выход из Play с откатом к снапшоту.
    pub fn start_play_with_save(&mut self, world: &mut World, save: &crate::world::SaveFile) {
        if self.block_stage_scene_command(){return;}
        if world.playing {
            self.exit_play(world);
        }
        // Превью секвенции — снять до снимка Play: иначе Stop вернул бы
        // кадр таймлайна, а не авторскую сцену.
        if self.sequence_editor.preview {
            crate::sequence_editor::stop_preview(world, self);
        }
        self.play_snapshot = Some(world.snapshot());
        world.start_play();
        if let Err(e) = world.apply_save(save) {
            log::error!("play: сейв «{}»: {e} — откат к сцене", save.name);
            self.exit_play(world);
        }
    }

    /// Файловый диалог (этап 8): выбор .ges-сцены, затем обычная загрузка.
    /// Синхронный диалог блокирует GUI-поток — рендер-поток приостанавливает
    /// заказ кадров (render-driven), после закрытия цикл продолжается.
    pub fn browse_and_load_scene(&mut self, world: &mut World) {
        if self.block_stage_scene_command(){return;}
        let Some(file) = rfd::FileDialog::new()
            .add_filter("Сцены GraphonEngine", &["ges"])
            .set_title("Открыть сцену")
            .pick_file()
        else {
            return;
        };
        self.load_scene_from(world, &file.to_string_lossy());
    }

    /// Файловый диалог аддитивного открытия (Ctrl+Shift+O, МС-2): сцена
    /// присоединяется к живому миру, не закрывая открытые. Стража нет —
    /// ничего не разрушается.
    pub fn browse_and_load_additive(&mut self, world: &mut World) {
        if self.block_stage_scene_command(){return;}
        let Some(file) = rfd::FileDialog::new()
            .add_filter("Сцены GraphonEngine", &["ges"])
            .set_title("Открыть сцену добавочно")
            .pick_file()
        else {
            return;
        };
        self.load_scene_additive(world, &file.to_string_lossy());
    }

    // ─── Настройки редактора (этап 27) ──────────────────────────────────
}

impl EditorSession {
    /// Сохранить как (этап 24d): rfd-диалог имени, затем обычное
    /// сохранение по выбранному пути.
    pub fn save_scene_as(&mut self, world: &mut World) {
        if self.block_stage_scene_command(){return;}
        if world.playing {
            log::warn!("сохранение в Play заблокировано — выйдите из Play (Esc/F5)");
            return;
        }
        // Превью — до диалога и смены пути: «Сохранить как» не должно
        // перенацелить сцену на новый файл, если запись всё равно запрещена.
        if self.sequence_editor.preview {
            log::warn!(
                "сохранение при открытом превью последовательности заблокировано — остановите превью (■)"
            );
            self.add_toast(
                crate::toast::Kind::Warn,
                "Превью последовательности: остановите превью (■), чтобы сохранить сцену как",
            );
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
        self.save_scene_as_path(world, &path);
    }

    fn save_scene_as_path(&mut self, world: &mut World, path: &str) -> bool {
        // Retarget only after the package was written successfully.
        if !self.save_scene_to(world, path) {
            return false;
        }
        self.scene_path = path.to_owned();
        self.active_scene_mut().path = path.to_owned();
        world.scene_path = path.to_owned();
        self.push_recent_scene(path);
        true
    }

    /// Новая сцена (этап 24d): пустой мир, история и выделение сброшены,
    /// путь файла очищен. Страж мультисценности: при несохранённых правках
    /// действие откладывается в `pending_guard` до решения модалки.
    pub fn new_scene(&mut self, world: &mut World) {
        if self.block_stage_scene_command(){return;}
        if !world.playing && self.any_dirty() {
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
        if self.block_stage_scene_command(){return;}
        self.exit_play(world);
        // Превью секвенции — снять до замены контента: снимок возвращает
        // авторскую сцену, а не кладёт кадр таймлайна в новую.
        if self.sequence_editor.preview {
            crate::sequence_editor::stop_preview(world, self);
        }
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
        let empty = SceneData::empty();
        self.reset_scenes(String::new(), &empty, world);
        self.selected = None;
        self.selected_group = None;
        self.selected_camera = None;
        self.gizmo_drag = None;
        self.extra_selected.clear();
        self.copied.clear();
        self.undo.clear();
        self.redo.clear();
        // Новая сцена чиста по определению (страж мультисценности —
        // флаг снят reset_scenes).
        world.touch();
        log::info!("новая сцена");
    }

    /// Каждая сцена пишет только свои сущности и поля расселения; неактивная
    /// сохраняет исходные мир-настройки source. false — запись не удалась
    /// (флаги и диалоги — внутри).
    pub fn save_scene_by_handle(
        &mut self,
        world: &mut World,
        handle: super::scenes::SceneHandle,
    ) -> bool {
        if self.in_prefab_stage(){return self.save_prefab_stage(world);}
        let Some(idx) = self.scene_index(handle) else {
            return false;
        };
        if world.playing {
            log::warn!("сохранение в Play заблокировано — выйдите из Play (Esc/F5)");
            return false;
        }
        // Активная сцена пишется из живого мира, а при превью там кадр
        // таймлайна: запись отклоняется. Неактивные сцены пишутся
        // подмножеством своих сущностей и превью не задеты.
        // An unnamed scene also needs to become active to open Save As.
        // During preview that switch is forbidden, even if it is not the active
        // scene. Never report success based on another scene's dirty flag.
        let requires_active = handle == self.active_scene || self.scenes[idx].path.is_empty();
        if requires_active && self.sequence_editor.preview {
            log::warn!(
                "сохранение при открытом превью последовательности заблокировано — остановите превью (■)"
            );
            self.add_toast(
                crate::toast::Kind::Warn,
                "Превью последовательности: остановите превью (■), чтобы сохранить сцену",
            );
            return false;
        }
        let path = self.scenes[idx].path.clone();
        if path.is_empty() {
            // Безымянная: диалог «Сохранить как» подменяет путь сцены.
            if handle != self.active_scene {
                self.set_active_scene(world, handle);
            }
            self.save_scene_as(world);
            let ok = !self.active_scene_ref().dirty && !self.active_scene_ref().path.is_empty();
            return ok;
        }
        let active = handle == self.active_scene;
        let ids = self.scenes[idx].entity_ids.clone();
        let mut scene = if self.scenes.len() == 1 {
            SceneData::from_world(world)
        } else {
            SceneData::from_world_subset(world, &ids)
        };
        if active {
            self.scenes[idx].write_post_settings(world, &mut scene);
        } else {
            // Мир-настройки неактивной — её исходные (решение 2):
            // аддитивная загрузка их не применяла, живые — чужие.
            scene.apply_settings_from(&self.scenes[idx].source);
        }
        scene.name = self.scenes[idx].name.clone();
        match scene.save_ges(&path, Some(&world.assets)) {
            Ok(()) => {
                self.scenes[idx].dirty = false;
                self.scenes[idx].source = scene;
                log::info!("сцена сохранена: {path}");
                true
            }
            Err(e) => {
                log::warn!("сохранение не удалось: {e}");
                self.add_toast(
                    crate::toast::Kind::Error,
                    format!("Сохранение не удалось: {e}"),
                );
                false
            }
        }
    }

    /// Аддитивная загрузка (МС-2): сцена присоединяется к живому миру,
    /// не разрушая его. Коллизии id гасятся мировым used-сетом парсера
    /// (дубли получают свежие id, data-level ссылки следуют за ними);
    /// мир-настройки новой сцены НЕ применяются (они активной). Без
    /// стража — ничего не закрывается; в Play блок, как обычная загрузка.
    pub fn load_scene_additive(&mut self, world: &mut World, path: &str) {
        if self.block_stage_scene_command(){return;}
        if world.playing {
            log::warn!("аддитивная загрузка в Play заблокирована — выйдите из Play (Esc/F5)");
            return;
        }
        // Used-сет = ВСЕ живые id мира (реестр должен покрывать мир;
        // подстраховываемся сбором с мира — источник истины о живых).
        let mut used = super::scenes::world_entity_ids(world);
        let scene = match SceneData::load_with_used(path, &world.assets, &mut used) {
            Ok(s) => s,
            Err(e) => {
                log::warn!("аддитивная загрузка не удалась: {e}");
                self.load_error = Some(e);
                return;
            }
        };
        // The parser already remapped colliding authored IDs, but expanded
        // children have deterministic IDs that only exist after instantiation.
        // Validate before touching the current world, preview or authored assets.
        let mut temp = World::from_scene_in(&scene, &world.assets);
        if !temp.prefab_links.is_empty() {
            let existing = super::scenes::world_entity_ids(world);
            if let Some((&id, link)) = temp.prefab_links.iter()
                .filter(|(id, _)| existing.contains(*id))
                .min_by_key(|(id, _)| **id)
            {
                let error = format!(
                    "Не удалось добавить сцену «{path}»: ID {id} дочерней ноды префаба уже занят в открытом мире (экземпляр {}, нода шаблона {}). Откройте сцену отдельно и пересоздайте этот экземпляр. Открытые сцены не изменены.",
                    link.instance_id, link.template_id
                );
                log::warn!("{error}");
                self.load_error = Some(error);
                return;
            }
        }
        self.load_error = None;
        // Файл прочитан и распарсен — загрузка возможна, превью можно снять
        // (битый/отсутствующий файл превью не гасит). Снимок восстанавливает
        // авторский мир и не смешивается с новой сценой.
        if self.sequence_editor.preview {
            crate::sequence_editor::stop_preview(world, self);
        }
        // Миграция inline-кривых частиц → .gecv — только после валидации.
        temp.migrate_particle_curves();
        let name = scene.name.clone();
        let mut warnings = scene.warnings.clone();
        warnings.extend(temp.unresolved_prefab_warnings().map(str::to_owned));
        let ids = world.adopt_scene_additive(temp);
        let handle = self.push_scene(path.to_owned(), scene, ids);
        log::info!(
            "сцена «{name}» добавлена аддитивно: {} сущностей (handle {handle})",
            self.scenes[self.scene_index(handle).unwrap()]
                .entity_ids
                .len()
        );
        self.add_toast(
            crate::toast::Kind::Success,
            format!("Сцена «{name}» добавлена"),
        );
        // Предупреждения парсера (перегенерированные id…) — в сводку.
        if !warnings.is_empty() {
            self.load_warnings = warnings;
        }
    }

    /// Закрытие сцены (МС-3): её сущности выводятся из мира пачкой,
    /// реестр сжимается. Грязная — откладывается в страж (CloseScene).
    /// Последнюю сцену закрыть нельзя. При закрытии активной активной
    /// становится первая оставшаяся; undo чистится целиком (решение 4).
    pub fn close_scene(&mut self, world: &mut World, handle: super::scenes::SceneHandle) {
        if self.block_stage_scene_command(){return;}
        if world.playing {
            log::warn!("закрытие сцены в Play заблокировано — выйдите из Play (Esc/F5)");
            return;
        }
        if self.scenes.len() <= 1 {
            self.add_toast(crate::toast::Kind::Warn, "Последнюю сцену закрыть нельзя");
            return;
        }
        let Some(idx) = self.scene_index(handle) else {
            return;
        };
        if self.scenes[idx].dirty {
            self.pending_guard = Some(PendingGuard {
                action: GuardAction::CloseScene(handle),
            });
            return;
        }
        self.close_scene_now(world, handle);
    }

    /// Непосредственное закрытие (без стража): деселект, bulk-despawn,
    /// чистка undo, смена активной при необходимости.
    pub(crate) fn close_scene_now(
        &mut self,
        world: &mut World,
        handle: super::scenes::SceneHandle,
    ) {
        if self.block_stage_scene_command(){return;}
        // Устаревший handle не должен гасить превью: сначала валидность.
        let Some(idx) = self.scene_index(handle) else {
            return;
        };
        // Превью секвенции — снять до удаления сущностей: снимок не должен
        // воскрешать закрытую сцену или стирать кадр таймлайна поверх.
        if self.sequence_editor.preview {
            crate::sequence_editor::stop_preview(world, self);
        }
        // Ракурс закрываемой сцены — в кэш сессии (вернётся при повторном
        // открытии, как при переключении сцен).
        if !self.scenes[idx].path.is_empty() {
            self.scene_camera_views
                .insert(self.scenes[idx].path.clone(), world.editor_camera_prefs());
        }
        let ids = self.scenes[idx].entity_ids.clone();
        self.grass_drags.clear();
        self.selected_scatter_field = None;
        world.remove_entities_by_ids(&ids);
        self.scenes.remove(idx);
        if self.active_scene == handle {
            self.set_active_scene(world, self.scenes[0].handle);
        }
        // Undo/redo целиком: команды ссылались на сущности закрытой сцены
        // (решение 4) + тост, чтобы потеря истории не была молчаливой.
        if !self.undo.is_empty() || !self.redo.is_empty() {
            self.undo.clear();
            self.redo.clear();
            self.add_toast(crate::toast::Kind::Warn, "История очищена (закрытие сцены)");
        }
        self.selected = None;
        self.selected_group = None;
        self.selected_camera = None;
        self.selected_light = None;
        self.selected_emitter = None;
        self.selected_particles = None;
        self.selected_decal = None;
        self.selected_post_volume = None;
        self.extra_selected.clear();
        self.gizmo_drag = None;
        self.sync_selection(world);
        world.touch();
        log::info!("сцена закрыта ({} осталось)", self.scenes.len());
    }

    // ─── Страж несохранённых правок (мультисценность) ────────────────────

    /// Решение модалки стража: `save == true` — «Сохранить» (сохраняются
    /// ВСЕ грязные сцены; пустой путь ведёт в диалог «Сохранить как»,
    /// отмена диалога оставляет модалку), `save == false` — «Не
    /// сохранять». После успешного сохранения (или при отказе от него)
    /// отложенное действие выполняется.
    pub fn resolve_guard(&mut self, world: &mut World, save: bool) {
        if save && !self.save_all_dirty(world) {
            // Запись не удалась или пользователь отменил «Сохранить как»
            // — действие не выполняется, модалка остаётся.
            return;
        }
        self.run_guarded_action(world);
    }

    /// Сохранить все грязные сцены (реестр, МС-3). Активная — живой
    /// мир; неактивные — подмножество по сету id с исходными мир-
    /// настройками из source (аддитив их не применял). Безымянная
    /// грязная сцена открывает диалог «Сохранить как» (его отмена —
    /// отказ всей операции). false — что-то не записалось.
    pub fn save_all_dirty(&mut self, world: &mut World) -> bool {
        let handles: Vec<super::scenes::SceneHandle> = self
            .scenes
            .iter()
            .filter(|s| s.dirty)
            .map(|s| s.handle)
            .collect();
        for h in handles {
            if !self.save_scene_by_handle(world, h) {
                return false;
            }
        }
        true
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
            GuardAction::LeavePrefab => self.leave_prefab_stage(world),
            GuardAction::ReloadPrefab => self.reload_prefab_stage(world),
            GuardAction::Open(path) => {
                self.load_scene_from_now(world, &path);
            }
            GuardAction::OpenPlay(path) => self.enter_play_start_scene(world, &path),
            GuardAction::New => self.new_scene_now(world),
            // Закрытие грязной сцены после решения стража.
            GuardAction::CloseScene(handle) => self.close_scene_now(world, handle),
            // Выход из приложения: main.rs завершает цикл по флагу
            // (exit живёт в обоих путях закрытия окна).
            GuardAction::Quit => {
                if self.in_prefab_stage() {
                    self.leave_prefab_stage(world);
                    if self.any_dirty() {
                        self.pending_guard=Some(PendingGuard{action:GuardAction::Quit});
                        return;
                    }
                }
                if self.any_ui_dirty() {
                    self.ui_close_pending = Some(super::UiCloseAction::Quit);
                } else {
                    self.quit_confirmed = true;
                }
            }
        }
    }

    /// «Играть из стартовой» (лента «Игра» → «проект▾», ПР4): стартовая
    /// сцена проекта (uid в приоритете) открывается и сразу входит в Play.
    /// Страж мультисценности: грязная сцена откладывает действие в
    /// `pending_guard` (GuardAction::OpenPlay). Без стартовой — тост.
    pub fn play_start_scene(&mut self, world: &mut World) {
        if self.block_stage_scene_command(){return;}
        let Some(r) = world.project.start_scene.clone() else {
            self.add_toast(crate::toast::Kind::Warn, "Стартовая сцена не задана");
            return;
        };
        let Some(rel) = crate::project::resolve_scene_path(&r, &world.assets) else {
            self.add_toast(crate::toast::Kind::Warn, "Стартовая сцена: пустая ссылка");
            return;
        };
        let path = crate::project::scene_file_path(&rel);
        if world.playing || !self.any_dirty() {
            self.enter_play_start_scene(world, &path);
            return;
        }
        self.pending_guard = Some(PendingGuard {
            action: GuardAction::OpenPlay(path),
        });
    }

    /// Общий вход «играть из стартовой» (сразу и после стража грязной
    /// сцены): возвратный контекст — снимок пулов и идентичность открытой
    /// сцены — берётся ДО подмены контента стартовой, иначе Stop вернул бы
    /// редактор к стартовой, а не к открытой сцене.
    fn enter_play_start_scene(&mut self, world: &mut World, path: &str) {
        // Превью секвенции — снять до снимка возврата: PlayReturn обязан
        // держать авторскую сцену, а не кадр таймлайна.
        if self.sequence_editor.preview {
            crate::sequence_editor::stop_preview(world, self);
        }
        let ret = PlayReturn {
            snap: world.snapshot(),
            scene_path: self.scene_path.clone(),
            scene_name: world.scene_name.clone(),
            scenes: self.scenes.clone(),
            active_scene: self.active_scene,
            selected: self.selected,
        };
        if self.load_scene_from_now(world, path) && !world.playing {
            self.play_return = Some(ret);
            world.start_play();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{test_session, Command};
    use crate::scene::SceneData;
    use crate::world::World;

    #[test]
    fn camera_post_stack_duplicate_delete_undo_save_as_preserves_original() {
        use crate::scene::{CameraPostEntry, GesRef};
        use graphon_render::shader_graph::SgParamValue;
        let temp = std::env::temp_dir().join(format!(
            "graphon-camera-save-{}",
            crate::scene::new_scene_id()
        ));
        std::fs::create_dir_all(&temp).unwrap();
        let paths = ["source.ges", "copy.ges"].map(|p| temp.join(p).to_str().unwrap().to_owned());
        let [source, copy] = &paths;
        let mut scene = SceneData::empty();
        let mut cam = crate::scene::tests::scene_with_camera().cameras.remove(0);
        let ref0 = CameraPostEntry {
            graph: GesRef {
                uid: 9192,
                path: "fx/absent.gsg".into(),
            },
            params: std::collections::BTreeMap::from([("gain".into(), SgParamValue::Scalar(2.5))]),
        };
        cam.post_stack = vec![ref0.clone()];
        scene.cameras.push(cam);
        scene.save_ges(source, None).unwrap();
        let pristine = std::fs::read(source).unwrap();
        let mut world = World::from_scene(&scene);
        let mut session = test_session();
        session.reset_scenes(source.to_owned(), &scene, &world);
        session.select_entity_slot(&mut world, crate::world::EntitySlot::Camera(0));
        session.duplicate_selected(&mut world);
        assert_eq!(world.cameras.len(), 2);
        let duplicate = world.cameras[1].id;
        assert_ne!(duplicate, world.cameras[0].id);
        assert_eq!(world.cameras[1].post_stack, vec![ref0.clone()]);
        world.cameras[1].post_stack[0]
            .params
            .insert("gain".into(), SgParamValue::Scalar(4.0));
        let edited = world.cameras[1].post_stack.clone();
        session.delete_selected(&mut world);
        assert_eq!(world.cameras.len(), 1);
        session.undo(&mut world);
        assert_eq!(world.cameras[1].id, duplicate);
        assert_eq!(world.cameras[1].post_stack, edited);
        assert!(session.save_scene_as_path(&mut world, copy));
        assert_eq!(std::fs::read(source).unwrap(), pristine);
        let restored = SceneData::load(copy, &crate::asset_ids::AssetRegistry::empty()).unwrap();
        assert_eq!(restored.cameras.len(), 2);
        assert_eq!(restored.cameras[0].post_stack, vec![ref0]);
        assert_eq!(restored.cameras[1].post_stack, edited);
        let _ = std::fs::remove_dir_all(temp);
    }

    #[test]
    fn post_order_isolated_across_ctrl_s_save_as_and_additive_tabs() {
        use graphon_render::snapshot::{PostEffect, PostEffectOrder};
        let custom =
            PostEffectOrder::from_effects([PostEffect::Exposure, PostEffect::DepthOfField]);
        let edited = PostEffectOrder::from_effects([PostEffect::LensFlares, PostEffect::Bloom]);
        let temp = std::env::temp_dir().join(format!(
            "graphon-post-order-{}",
            crate::scene::new_scene_id()
        ));
        std::fs::create_dir_all(&temp).unwrap();
        let paths =
            ["A.ges", "B.ges", "B-copy.ges"].map(|p| temp.join(p).to_str().unwrap().to_owned());
        let [a, b, copy] = &paths;
        let mut scene = SceneData::empty();
        scene.post_effect_order = custom;
        scene.advanced_post.motion_blur.enabled = true;
        scene.advanced_post.local_exposure.strength = 0.25;
        scene.save_ges(a, None).unwrap();
        SceneData::empty().save_ges(b, None).unwrap();
        let read = |file: &str| {
            SceneData::load(file, &crate::asset_ids::AssetRegistry::empty())
                .unwrap()
                .post_effect_order
        };

        let mut world = World::from_scene(&scene);
        let mut session = test_session();
        session.reset_scenes(a.to_owned(), &scene, &world);
        session.load_scene_additive(&mut world, b);
        assert_eq!(
            world.post.order, custom,
            "additive load must not apply its settings"
        );
        assert!(world.post.motion_blur.enabled && world.post.local_exposure.strength == 0.25);
        world.post.local_exposure.strength = 0.75;
        let (ha, hb) = (session.active_scene, session.scenes[1].handle);
        world.post.order = edited;
        session.mark_dirty();
        session.set_active_scene(&mut world, hb);
        assert_eq!(world.post.order, Default::default());
        assert!(session.save_scene_by_handle(&mut world, ha));
        assert_eq!(read(a), edited, "inactive save preserves previous edits");
        assert_eq!(
            SceneData::load(a, &crate::asset_ids::AssetRegistry::empty())
                .unwrap()
                .advanced_post
                .local_exposure
                .strength,
            0.75
        );
        assert!(!world.post.motion_blur.enabled && world.post.local_exposure.strength == 0.0);
        session.save_scene(&world);
        assert_eq!(read(b), Default::default(), "Ctrl+S must not leak A into B");

        world.post.order = custom;
        session.mark_dirty();
        assert!(session.save_scene_as_path(&mut world, copy));
        assert_eq!(read(copy), custom);
        assert_eq!(read(b), Default::default(), "Save As left original intact");
        session.set_active_scene(&mut world, ha);
        assert_eq!(world.post.order, edited);
        assert!(world.post.motion_blur.enabled && world.post.local_exposure.strength == 0.75);
        session.close_scene_now(&mut world, ha);
        assert_eq!(
            world.post.order, custom,
            "closing active scene restores survivor"
        );
        session.new_scene_now(&mut world);
        assert_eq!(
            world.post.order,
            Default::default(),
            "new scene resets order"
        );
        for file in paths {
            std::fs::remove_file(file).unwrap();
        }
        let _ = std::fs::remove_dir(temp);
    }

    #[test]
    fn post_order_tab_switch_preserves_graph_refs_overrides_and_undo_owner() {
        use graphon_render::shader_graph::SgParamValue;
        use graphon_render::snapshot::{PostEffect, PostEffectOrder};
        let reg = crate::asset_ids::AssetRegistry::empty();
        let root = std::env::temp_dir().join(format!(
            "graphon-post-refs-{}",
            crate::scene::new_scene_id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let paths = ["A.ges", "B.ges"].map(|file| root.join(file).to_str().unwrap().to_owned());
        let [a, b] = &paths;
        let [red, blue, absent] = [
            "assets/fx/red.gsg",
            "assets/fx/blue.gsg",
            "assets/fx/missing.gsg",
        ];
        let params =
            |gain| std::collections::BTreeMap::from([("gain".into(), SgParamValue::Scalar(gain))]);
        let mut wa = SceneData::empty();
        wa.post_graphs = vec![red.into(), absent.into()];
        wa.post_params = [(red.into(), params(0.1)), (absent.into(), params(0.5))]
            .into_iter()
            .collect();
        let mut wb = SceneData::empty();
        wb.post_graphs = vec![blue.into()];
        wb.post_params.insert(blue.into(), params(0.8));
        let mut world = World::from_scene(&SceneData::empty());
        let mut session = test_session();
        // Mirrors the merged GPU/asset world after additive load: only these
        // two UIDs resolved. No file IO is allowed to be needed by tab selection.
        for (uid, key) in [(501, red), (502, blue)] {
            let g = graphon_render::ShaderGraph::from_gsg_str("version: 1\nkind: post\nname: qa\nnodes:\n  - id: 1\n    pos: [0.0,0.0]\n    kind: post-output\n").unwrap();
            world.shader_graphs.insert(uid, g);
            world
                .shader_graph_paths
                .insert(uid, key.trim_start_matches("assets/").into());
        }
        world.post_graph_uids = vec![501];
        world.post_sg_params.insert(501, params(0.1));
        session.reset_scenes(a.clone(), &wa, &world);
        let ha = session.active_scene();
        let hb = session.push_scene(b.clone(), wb.clone(), vec![]);
        session.push_post_params(&mut world, 501, params(0.3));
        session.set_active_scene(&mut world, hb);
        assert_eq!(world.post_graph_uids, [502]);
        assert_eq!(world.post_sg_params[&502], params(0.8));
        let count = session.undo.len();
        session.undo(&mut world); // foreign command remains pending; B unmodified
        assert_eq!(session.undo.len(), count);
        assert!(!world.post_sg_params.contains_key(&501));
        session.set_active_scene(&mut world, ha);
        session.undo(&mut world);
        assert_eq!(world.post_sg_params[&501], params(0.1));
        session.redo(&mut world);
        assert_eq!(world.post_sg_params[&501], params(0.3));
        session.set_active_scene(&mut world, hb);
        world.post.order = PostEffectOrder::from_effects([PostEffect::Bloom]);
        session.mark_dirty();
        assert!(session.save_all_dirty(&mut world));
        let saved_a = SceneData::load(a, &reg).unwrap();
        let saved_b = SceneData::load(b, &reg).unwrap();
        assert_eq!(
            saved_a.post_graphs, wa.post_graphs,
            "preserve unresolved reference as well"
        );
        assert_eq!(saved_a.post_params[absent], params(0.5));
        assert_eq!(saved_a.post_params[red], params(0.3));
        assert_eq!(saved_b.post_graphs, wb.post_graphs);
        assert_eq!(saved_b.post_params, wb.post_params);
        assert_eq!(saved_b.post_effect_order, world.post.order);
        session.push_post(&mut world, vec![502, 501]);
        session.set_active_scene(&mut world, ha);
        session.undo(&mut world);
        assert_eq!(world.post_graph_uids, [501]);
        session.set_active_scene(&mut world, hb);
        session.undo(&mut world);
        assert_eq!(world.post_graph_uids, [502]);
        // An intentional removal has a different contract from reordering
        // HDR stages: it must stay removed across switching and saving.
        session.push_post(&mut world, vec![]);
        session.set_active_scene(&mut world, ha);
        session.set_active_scene(&mut world, hb);
        assert!(world.post_graph_uids.is_empty());
        session.save_scene(&world);
        assert!(SceneData::load(b, &reg).unwrap().post_graphs.is_empty());
        // A missing file and its authored overrides survive; a deliberately removed
        // live effect is not saved. Undo after switching tabs restores its exact gain.
        session.set_active_scene(&mut world, ha);
        session.push_post(&mut world, vec![]);
        session.set_active_scene(&mut world, hb);
        session.set_active_scene(&mut world, ha);
        session.save_scene(&world);
        let removed = SceneData::load(a, &reg).unwrap();
        assert_eq!(removed.post_graphs, [absent]);
        assert!(!removed.post_params.contains_key(red));
        assert_eq!(removed.post_params[absent], params(0.5));
        session.undo(&mut world);
        assert_eq!(world.post_graph_uids, [501]);
        assert_eq!(world.post_sg_params[&501], params(0.3));
        session.set_active_scene(&mut world, hb);
        session.redo(&mut world);
        assert!(
            world.post_graph_uids.is_empty(),
            "wrong scene cannot replay A's edit"
        );
        session.set_active_scene(&mut world, ha);
        session.redo(&mut world);
        assert!(world.post_graph_uids.is_empty());
        assert!(!world.post_sg_params.contains_key(&501));
        // Additive asset residency changes after A is active, with no stack edit.
        // Saving A must retain the formerly missing path and its exact overrides.
        let g = world.shader_graphs[&502].clone();
        world.shader_graphs.insert(777, g);
        world
            .shader_graph_paths
            .insert(777, absent.trim_start_matches("assets/").into());
        assert!(!world.post_graph_uids.contains(&777));
        session.set_active_scene(&mut world, hb);
        session.set_active_scene(&mut world, ha);
        assert_eq!(world.post_graph_uids, [777]);
        assert_eq!(world.post_sg_params[&777], params(0.5));
        session.save_scene(&world);
        let late = SceneData::load(a, &reg).unwrap();
        assert_eq!(late.post_graphs, [absent]);
        assert_eq!(late.post_params[absent], params(0.5));
        for path in paths {
            std::fs::remove_file(path).unwrap();
        }
        let _ = std::fs::remove_dir(root);
    }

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
        session.mark_dirty();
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
        // Возврат к сцене редактора: правки восстановлены из снимка —
        // «не сохранять» в страже означало «не писать на диск», а не
        // «сбросить правки», поэтому сцена снова грязная.
        assert!(
            session.any_dirty(),
            "восстановленные правки — сцена снова грязная"
        );
        let i = session.scene_index(session.active_scene).unwrap();
        session.scenes[i].dirty = false;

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

    /// «Играть из стартовой» возвращает редактор к ОТКРЫТОЙ сцене после
    /// Stop: пулы, путь/имя сцены, реестр мультисцены, выделение.
    /// Регрессия: снимок брался после подмены контента — Stop возвращал
    /// стартовую сцену.
    #[test]
    fn play_start_scene_returns_to_editor_scene_on_stop() {
        let mut session = test_session();
        // Редактор: пустая сцена, отличающаяся от стартовой (demo.ges).
        let editor_scene = SceneData::empty();
        let mut world = World::from_scene(&editor_scene);
        world.scene_path = "editor.ges".into();
        session.scene_path = "editor.ges".into();
        session.reset_scenes("editor.ges".into(), &editor_scene, &world);
        session.selected = Some(0);
        assert_eq!(world.instances.len(), 0, "сцена редактора пуста");
        world.project.start_scene = Some(crate::scene::GesRef {
            uid: 0,
            path: repo_scene("demo.ges"),
        });

        // Чистая сцена — сразу Play из стартовой.
        session.play_start_scene(&mut world);
        assert!(world.playing, "вход в Play из стартовой");
        assert!(world.instances.len() > 0, "в мире контент стартовой (demo)");
        assert_eq!(
            session.scenes[0].name, "Демо-сцена фазы 1",
            "открыта стартовая сцена"
        );

        session.exit_play(&mut world);
        assert!(!world.playing);
        assert_eq!(world.instances.len(), 0, "пулы вернулись к сцене редактора");
        assert_eq!(session.scene_path, "editor.ges", "путь сцены восстановлен");
        assert_eq!(world.scene_path, "editor.ges");
        assert_eq!(
            world.scene_name, editor_scene.name,
            "имя сцены восстановлено"
        );
        assert_eq!(session.scenes.len(), 1, "реестр мультисцены — как до входа");
        assert_eq!(session.scenes[0].name, editor_scene.name);
        assert_eq!(session.selected, Some(0), "выделение восстановлено");
        assert!(
            session.play_return.is_none(),
            "возвратный контекст израсходован"
        );
    }

    /// «Продолжить с последнего сейва» (меню «Играть»): start_play_with_save
    /// входит в Play с контентом сейва, exit_play откатывает к сцене
    /// редактора. Битая версия сейва — откат без входа в Play.
    #[test]
    fn play_from_save_applies_and_exit_play_restores() {
        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        let editor_objs = world.instances.len();
        assert!(editor_objs > 0, "демо-сцена не пуста");

        // Сейв с ДРУГИМ контентом (пустая сцена): apply_save заменяет пулы.
        let other = World::from_scene(&SceneData::empty());
        let save = other.capture_save("продолжить-тест").unwrap();
        session.start_play_with_save(&mut world, &save);
        assert!(world.playing, "вход в Play с сейвом");
        assert_eq!(
            world.instances.len(),
            0,
            "контент сейва (пустая сцена) применён"
        );
        session.exit_play(&mut world);
        assert!(!world.playing);
        assert_eq!(
            world.instances.len(),
            editor_objs,
            "Stop откатывает к сцене редактора"
        );

        // Битая версия формата: apply_save отказывает — откат к сцене.
        let mut bad = other.capture_save("битый").unwrap();
        bad.version = crate::world::GESAVE_VERSION + 1;
        session.start_play_with_save(&mut world, &bad);
        assert!(!world.playing, "битый сейв — Play не остался");
        assert_eq!(
            world.instances.len(),
            editor_objs,
            "мир откачен к сцене редактора"
        );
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
            discrete: true,
            owner: session.active_scene(),
            before: vec![].into(),
            after: vec![7].into(),
        });
        assert!(session.is_dirty(), "push контентной команды — грязно");

        // Успешное сохранение снимает флаг и пишет файл.
        let tmp =
            std::env::temp_dir().join(format!("ge_guard_lifecycle_{}.ges", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        session.scene_path = tmp.to_string_lossy().into_owned();
        let p = session.scene_path.clone();
        session.active_scene_mut().path = p;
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
        // Реестр — источник истины пути: зеркало и запись синхронизируем.
        let p = session.scene_path.clone();
        session.active_scene_mut().path = p;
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

    /// Две сцены с одинаковыми id (копия) — аддитивная загрузка
    /// перегенерирует коллидирующие id, parent и джойнты следуют за
    /// новыми id, мир-настройки базовой сцены не тронуты (решение 2).
    #[test]
    fn additive_load_dedups_ids_and_keeps_base_settings() {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let path_a = dir.join(format!("ge_ms_add_a_{pid}.ges"));
        let path_b = dir.join(format!("ge_ms_add_b_{pid}.ges"));

        // Сцена A: два объекта (родитель/ребёнок) + джойнт между ними.
        let mut scene = SceneData::demo();
        scene.name = "MS-A".into();
        scene.objects.truncate(2);
        scene.lights.clear();
        scene.decals.clear();
        scene.audio.clear();
        scene.particles.clear();
        scene.groups.clear();
        scene.cameras.clear();
        scene.post_volumes.clear();
        scene.instances.clear();
        let (id0, id1) = (scene.objects[0].id, scene.objects[1].id);
        scene.objects[1].parent = Some(id0);
        scene.physics.joints = vec![crate::scene::GesJoint {
            a: id0,
            b: id1,
            kind: crate::scene::GesJointKind::Fixed,
            axis: [0.0; 3],
            limits: None,
            anchor_a: [0.0; 3],
            anchor_b: [0.0; 3],
        }];
        scene.save_ges(path_a.to_str().unwrap(), None).unwrap();

        // Сцена B — копия A с ДРУГИМ солнцем (проверка «настройки не едут»).
        let mut scene_b = scene.clone();
        scene_b.name = "MS-B".into();
        scene_b.sun.intensity = scene.sun.intensity + 7.0;
        let sun_b = scene_b.sun.intensity;
        scene_b.save_ges(path_b.to_str().unwrap(), None).unwrap();

        let mut world = World::from_scene(&scene);
        let base_sun = world.sun.intensity;
        let mut session = test_session();
        session.reset_scenes(path_a.to_string_lossy().into_owned(), &scene, &world);

        session.load_scene_additive(&mut world, path_b.to_str().unwrap());
        assert_eq!(world.instances.len(), 4, "две сцены по 2 объекта");
        assert!(!session.is_dirty(), "аддитив сам по себе чист");
        assert_eq!(session.scenes.len(), 2);

        // Уникальность id всех четырёх объектов.
        let ids: std::collections::HashSet<u64> = world.instances.iter().map(|o| o.id).collect();
        assert_eq!(ids.len(), 4, "коллизий id нет");

        // Ремап parent: ребёнок каждой копии ссылается на куб СВОЕЙ копии.
        let children: Vec<(u64, Option<u64>)> = world
            .instances
            .iter()
            .map(|o| (o.id, o.parent))
            .filter(|(_, p)| p.is_some())
            .collect();
        assert_eq!(children.len(), 2, "ребёнок в каждой копии");
        for (_, p) in &children {
            assert!(ids.contains(&p.unwrap()), "parent живёт в мире");
        }
        // Родители разных копий — разные id (копии не слились).
        let parents: std::collections::HashSet<u64> =
            children.iter().map(|(_, p)| p.unwrap()).collect();
        assert_eq!(parents.len(), 2, "родители двух копий различны");

        // Ремап джойнтов: обе пары (оригинал + перегенерированная) живут.
        assert_eq!(world.physics_joints.len(), 2);
        let joint_pairs: std::collections::HashSet<(u64, u64)> =
            world.physics_joints.iter().map(|j| (j.a, j.b)).collect();
        assert!(joint_pairs.contains(&(id0, id1)), "исходной пары");
        assert!(
            joint_pairs.iter().any(|(a, b)| *a != id0 && *b != id1),
            "перегенерированная пара есть"
        );
        for (a, b) in &joint_pairs {
            assert!(ids.contains(a) && ids.contains(b), "джойнт на живых id");
        }

        // Мир-настройки — базовые: солнце B не приехало.
        assert_eq!(
            world.sun.intensity, base_sun,
            "солнце активной сцены не перебито аддитивом"
        );
        assert_ne!(base_sun, sun_b, "тест честный: солнца различались");

        // Реестр: сет второй сцены — ровно её свежие id.
        let b_ids = &session.scenes[1].entity_ids;
        assert_eq!(b_ids.intersection(&ids).count(), 2, "в сцене B два объекта");
        let fog_a: std::collections::HashSet<_> = scene.fog_volumes.iter().map(|v| v.id).collect();
        let all_fog: std::collections::HashSet<_> =
            world.fog_volume_nodes.iter().map(|v| v.id).collect();
        assert_eq!(
            all_fog.len(),
            2 * fog_a.len(),
            "два независимых набора Fog Volume"
        );
        assert_eq!(
            b_ids.intersection(&all_fog).count(),
            fog_a.len(),
            "Fog Volume принадлежат B"
        );
        assert_eq!(b_ids.len(), 2 + fog_a.len(), "все и только сущности B");
        assert!(
            b_ids.is_disjoint(&session.scenes[0].entity_ids),
            "id двух сцен не пересекаются"
        );
        assert!(
            fog_a.is_subset(&session.scenes[0].entity_ids),
            "исходные Fog Volume остались в A"
        );
        assert!(b_ids.iter().all(|id| *id != id0 && *id != id1));

        let _ = std::fs::remove_file(&path_a);
        let _ = std::fs::remove_file(&path_b);
    }

    /// Закрытие аддитивной сцены выводит ТОЛЬКО её сущности: мир возвращается
    /// к базовому составу, активная переключается, undo чистится.
    #[test]
    fn close_scene_removes_only_its_entities() {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let path_a = dir.join(format!("ge_ms_cls_a_{pid}.ges"));
        let path_b = dir.join(format!("ge_ms_cls_b_{pid}.ges"));

        let mut scene = SceneData::demo();
        scene.name = "MS-A".into();
        scene.objects.truncate(2);
        scene.save_ges(path_a.to_str().unwrap(), None).unwrap();
        let mut scene_b = scene.clone();
        scene_b.name = "MS-B".into();
        scene_b.save_ges(path_b.to_str().unwrap(), None).unwrap();

        let mut world = World::from_scene(&scene);
        let mut session = test_session();
        session.reset_scenes(path_a.to_string_lossy().into_owned(), &scene, &world);
        session.load_scene_additive(&mut world, path_b.to_str().unwrap());
        assert_eq!(world.instances.len(), 4);
        let handle_b = session.scenes[1].handle;
        let active_a = session.active_scene();

        session.push(crate::editor::undo::Command::PostStack {
            discrete: true,
            owner: session.active_scene(),
            before: vec![].into(),
            after: vec![7].into(),
        });
        assert!(!session.undo.is_empty());

        session.close_scene(&mut world, handle_b);
        assert_eq!(world.instances.len(), 2, "осталась только базовая сцена");
        assert_eq!(session.scenes.len(), 1);
        assert_eq!(
            session.active_scene(),
            session.scenes[0].handle,
            "активная — оставшаяся"
        );
        assert_ne!(session.active_scene(), handle_b);
        assert_eq!(session.active_scene(), active_a, "базовая была активной");
        assert!(session.undo.is_empty(), "undo очищен закрытием (решение 4)");
        // Последнюю закрыть нельзя.
        let last = session.scenes[0].handle;
        session.close_scene(&mut world, last);
        assert_eq!(
            session.scenes.len(),
            1,
            "последняя сцена закрытию не подлежит"
        );

        let _ = std::fs::remove_file(&path_a);
        let _ = std::fs::remove_file(&path_b);
    }

    /// Грязное закрытие откладывается в страж; «Не сохранять» закрывает,
    /// «Сохранить» сначала пишет файл.
    #[test]
    fn dirty_close_goes_through_guard() {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let path_a = dir.join(format!("ge_ms_dg_a_{pid}.ges"));
        let path_b = dir.join(format!("ge_ms_dg_b_{pid}.ges"));

        let mut scene = SceneData::demo();
        scene.name = "MS-A".into();
        scene.objects.truncate(2);
        scene.save_ges(path_a.to_str().unwrap(), None).unwrap();
        let scene_b = scene.clone();
        scene_b.save_ges(path_b.to_str().unwrap(), None).unwrap();

        let mut world = World::from_scene(&scene);
        let mut session = test_session();
        session.reset_scenes(path_a.to_string_lossy().into_owned(), &scene, &world);
        session.load_scene_additive(&mut world, path_b.to_str().unwrap());
        let handle_b = session.scenes[1].handle;

        session.set_active_scene(&mut world, handle_b);
        session.mark_dirty();
        session.close_scene(&mut world, handle_b);
        assert!(
            matches!(
                session.pending_guard.as_ref().map(|g| &g.action),
                Some(GuardAction::CloseScene(_))
            ),
            "грязная: закрытие в страже"
        );
        assert_eq!(session.scenes.len(), 2, "мир не тронут");
        session.resolve_guard(&mut world, false);
        assert_eq!(session.scenes.len(), 1, "«Не сохранять» закрыла");
        assert!(!session.is_dirty());

        let _ = std::fs::remove_file(&path_a);
        let _ = std::fs::remove_file(&path_b);
    }

    /// Сейв неактивной сцены пишет подмножество своих сущностей с её
    /// исходными мир-настройками (не живыми настройками активной).
    #[test]
    fn subset_save_keeps_scene_own_settings() {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let path_a = dir.join(format!("ge_ms_ss_a_{pid}.ges"));
        let path_b = dir.join(format!("ge_ms_ss_b_{pid}.ges"));

        let mut scene = SceneData::demo();
        scene.name = "MS-A".into();
        scene.objects.truncate(2);
        scene.sun.intensity = 1.25;
        scene.save_ges(path_a.to_str().unwrap(), None).unwrap();
        let mut scene_b = scene.clone();
        scene_b.name = "MS-B".into();
        scene_b.sun.intensity = 9.5;
        scene_b.save_ges(path_b.to_str().unwrap(), None).unwrap();

        let mut world = World::from_scene(&scene);
        let mut session = test_session();
        session.reset_scenes(path_a.to_string_lossy().into_owned(), &scene, &world);
        session.load_scene_additive(&mut world, path_b.to_str().unwrap());
        let handle_b = session.scenes[1].handle;

        // B НЕ активна: сейв идёт подмножеством (активная пишет весь мир).
        session.mark_dirty();
        session.active_scene_mut().dirty = false;
        let idx_b = session.scene_index(handle_b).unwrap();
        session.scenes[idx_b].dirty = true;
        assert!(session.save_scene_by_handle(&mut world, handle_b));
        assert!(!session.scenes[session.scene_index(handle_b).unwrap()].dirty);

        let saved = SceneData::load(path_b.to_str().unwrap(), &world.assets).unwrap();
        assert_eq!(saved.name, "MS-B");
        assert_eq!(saved.objects.len(), 2, "только сущности сцены B");
        assert_eq!(
            saved.sun.intensity, 9.5,
            "солнце сцены B, а не живые 1.25 активной"
        );

        let _ = std::fs::remove_file(&path_a);
        let _ = std::fs::remove_file(&path_b);
    }

    /// E1-1: неактивная сцена сохраняет СВОИ последовательности/активный
    /// файл/тейк, а не живые refs активной сцены из мира.
    #[test]
    fn subset_save_keeps_scene_own_sequences() {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let path_a = dir.join(format!("ge_ms_seq_a_{pid}.ges"));
        let path_b = dir.join(format!("ge_ms_seq_b_{pid}.ges"));
        let ref_of = |p: &str| crate::scene::GesRef {
            uid: 0,
            path: p.into(),
        };

        let mut scene_a = SceneData::demo();
        scene_a.name = "MS-SEQ-A".into();
        scene_a.objects.truncate(2);
        scene_a.sequences = vec![ref_of("sequences/a1.geseq"), ref_of("sequences/a2.geseq")];
        scene_a.active_sequence = 1;
        scene_a.active_take = 2;
        scene_a.sequence = Some(ref_of("sequences/a2.geseq"));
        scene_a.save_ges(path_a.to_str().unwrap(), None).unwrap();

        let mut scene_b = scene_a.clone();
        scene_b.name = "MS-SEQ-B".into();
        scene_b.sequences = vec![ref_of("sequences/b.geseq")];
        scene_b.active_sequence = 0;
        scene_b.active_take = 1;
        scene_b.sequence = Some(ref_of("sequences/b.geseq"));
        scene_b.save_ges(path_b.to_str().unwrap(), None).unwrap();

        let mut world = World::from_scene(&scene_a);
        let mut session = test_session();
        session.reset_scenes(path_a.to_string_lossy().into_owned(), &scene_a, &world);
        session.load_scene_additive(&mut world, path_b.to_str().unwrap());
        let handle_b = session.scenes[1].handle;
        let idx_b = session.scene_index(handle_b).unwrap();
        session.scenes[idx_b].dirty = true;
        assert!(session.save_scene_by_handle(&mut world, handle_b));

        let saved = SceneData::load(path_b.to_str().unwrap(), &world.assets).unwrap();
        assert_eq!(saved.sequences, scene_b.sequences);
        assert_eq!(saved.active_sequence, 0);
        assert_eq!(saved.active_take, 1);
        assert_eq!(saved.sequence, Some(ref_of("sequences/b.geseq")));

        let _ = std::fs::remove_file(&path_a);
        let _ = std::fs::remove_file(&path_b);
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
                discrete: true,
                owner: session.active_scene(),
                before: vec![].into(),
                after: vec![3].into(),
            }],
        });
        assert!(session.is_dirty(), "batch с контентной командой — грязно");
    }

    /// C1: «Сохранить как» при превью выходит ДО диалога/смены пути —
    /// реестр и путь сессии остаются прежними.
    #[test]
    fn save_scene_as_blocked_before_path_change_on_preview() {
        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        let old = "old_scene.ges".to_string();
        session.scene_path = old.clone();
        session.active_scene_mut().path = old.clone();
        session.sequence_editor.preview = true;
        session.save_scene_as(&mut world);
        assert_eq!(session.scene_path, old, "путь сессии не подменён");
        assert_eq!(
            session.active_scene_ref().path,
            old,
            "путь сцены в реестре не подменён"
        );
        assert!(session.sequence_editor.preview, "превью не снято молча");
    }

    #[test]
    fn post_order_save_all_rejects_an_unnamed_inactive_scene_in_preview() {
        let scene = SceneData::empty();
        let mut world = World::from_scene(&scene);
        let mut session = test_session();
        session.reset_scenes("clean-named-A.ges".into(), &scene, &world);
        let active = session.active_scene();
        let other = session.push_scene(String::new(), SceneData::empty(), vec![]);
        let idx = session.scene_index(other).unwrap();
        session.scenes[idx].dirty = true;
        session.sequence_editor.preview = true;
        assert!(!session.save_all_dirty(&mut world));
        assert_eq!(session.active_scene(), active);
        assert!(session.scenes[idx].dirty);
        assert!(session.scenes[idx].path.is_empty());
    }

    /// C1: save_all_dirty при превью не пишет грязную активную сцену:
    /// false, файл прежний, dirty сохранён.
    #[test]
    fn save_all_dirty_blocked_for_active_preview() {
        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        let tmp = std::env::temp_dir().join(format!(
            "ge_seq_preview_save_all_{}.ges",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        session.scene_path = tmp.to_string_lossy().into_owned();
        let p = session.scene_path.clone();
        session.active_scene_mut().path = p;
        session.save_scene(&world);
        let before = std::fs::read_to_string(&tmp).expect("файл записан");
        session.mark_dirty();
        session.sequence_editor.preview = true;
        assert!(
            !session.save_all_dirty(&mut world),
            "сохранение активной при превью отклонено"
        );
        assert_eq!(
            std::fs::read_to_string(&tmp).unwrap(),
            before,
            "файл не изменился"
        );
        assert!(session.is_dirty(), "dirty не снят");
        let _ = std::fs::remove_file(&tmp);
    }

    /// C1: при превью НЕактивная сцена сохраняется подмножеством —
    /// запрет касается только активной (кадр таймлайна в живом мире).
    #[test]
    fn inactive_scene_saves_during_preview() {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let path_a = dir.join(format!("ge_seq_prev_inact_a_{pid}.ges"));
        let path_b = dir.join(format!("ge_seq_prev_inact_b_{pid}.ges"));
        let mut scene = SceneData::demo();
        scene.name = "MS-A".into();
        scene.objects.truncate(2);
        scene.save_ges(path_a.to_str().unwrap(), None).unwrap();
        let mut scene_b = scene.clone();
        scene_b.name = "MS-B".into();
        scene_b.save_ges(path_b.to_str().unwrap(), None).unwrap();

        let mut world = World::from_scene(&scene);
        let mut session = test_session();
        session.reset_scenes(path_a.to_string_lossy().into_owned(), &scene, &world);
        session.load_scene_additive(&mut world, path_b.to_str().unwrap());
        let handle_b = session.scenes[1].handle;
        let idx_b = session.scene_index(handle_b).unwrap();
        session.scenes[idx_b].dirty = true;
        session.sequence_editor.preview = true;
        assert!(
            session.save_scene_by_handle(&mut world, handle_b),
            "неактивная сцена сохраняется при превью"
        );
        assert!(!session.scenes[session.scene_index(handle_b).unwrap()].dirty);
        let saved = SceneData::load(path_b.to_str().unwrap(), &world.assets).unwrap();
        assert_eq!(saved.name, "MS-B");
        assert_eq!(saved.objects.len(), 2);
        let _ = std::fs::remove_file(&path_a);
        let _ = std::fs::remove_file(&path_b);
    }

    /// B2: Ctrl+S при открытом превью последовательности не пишет кадр
    /// таймлайна в .ges и не снимает dirty (как запрет в Play).
    #[test]
    fn save_scene_blocked_during_sequence_preview() {
        let mut session = test_session();
        let world = World::from_scene(&SceneData::demo());
        let tmp =
            std::env::temp_dir().join(format!("ge_seq_preview_save_{}.ges", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        session.scene_path = tmp.to_string_lossy().into_owned();
        let p = session.scene_path.clone();
        session.active_scene_mut().path = p;
        session.save_scene(&world);
        let before = std::fs::read_to_string(&tmp).expect("файл записан");
        session.mark_dirty();
        session.sequence_editor.preview = true;
        let toasts_before = session.toasts.len();
        session.save_scene(&world);
        assert_eq!(
            std::fs::read_to_string(&tmp).unwrap(),
            before,
            "файл при превью не изменился"
        );
        assert!(session.is_dirty(), "dirty не снят — сохранение отклонено");
        assert!(session.sequence_editor.preview, "превью не снимается молча");
        // D4: Warn-тост — один на превью; второй Ctrl+S не спамит.
        let toasts = session.toasts.len();
        assert_eq!(toasts, toasts_before + 1, "один Warn-тост за превью");
        assert!(session.sequence_editor.preview_save_warned);
        session.save_scene(&world);
        assert_eq!(
            session.toasts.len(),
            toasts,
            "повторный save_scene тост не добавляет"
        );
        let _ = std::fs::remove_file(&tmp);
    }

    /// B3: смена сцены при открытом превью сначала восстанавливает старый
    /// мир, поэтому новая сцена не остаётся «поставленной» кадром.
    #[test]
    fn load_scene_from_now_stops_sequence_preview() {
        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        let author_exposure = world.exposure;
        session.sequence_preview = Some(crate::sequence_editor::SequencePreview {
            snapshot: world.snapshot(),
            view_camera: world.view_camera,
            scene_name: world.scene_name.clone(),
        });
        session.sequence_editor.preview = true;
        // Кадр таймлайна в старом мире.
        world.exposure = author_exposure + 1.0;
        assert!(session.load_scene_from_now(&mut world, &repo_scene("play_smoke.ges")));
        assert!(!session.sequence_editor.preview, "превью завершено");
        assert!(session.sequence_preview.is_none(), "снимок израсходован");
        assert_ne!(world.scene_name, "Демо-сцена фазы 1", "сцена сменилась");
        assert!(
            (world.exposure - (author_exposure + 1.0)).abs() > 1e-6,
            "мир новой сцены не поставлен кадром таймлайна: {}",
            world.exposure
        );
    }

    /// Открыть превью снимающим снимком текущего мира.
    fn arm_preview(session: &mut EditorSession, world: &World) {
        session.sequence_preview = Some(crate::sequence_editor::SequencePreview {
            snapshot: world.snapshot(),
            view_camera: world.view_camera,
            scene_name: world.scene_name.clone(),
        });
        session.sequence_editor.preview = true;
    }

    /// C2: новая сцена при открытом превью сначала снимает превью: снимок
    /// не воскрешает авторские сущности, а кадр таймлайна не остаётся.
    #[test]
    fn new_scene_now_stops_sequence_preview() {
        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        let author_exposure = world.exposure;
        arm_preview(&mut session, &world);
        world.exposure = author_exposure + 1.0;
        session.new_scene_now(&mut world);
        assert!(!session.sequence_editor.preview, "превью снято");
        assert!(session.sequence_preview.is_none(), "снимок израсходован");
        assert!(world.instances.is_empty(), "снимок не воскресил сущности");
        assert!(
            (world.exposure - (author_exposure + 1.0)).abs() > 1e-6,
            "кадр таймлайна не остался в новой сцене: {}",
            world.exposure
        );
    }

    /// C2: аддитивная загрузка при превью снимает превью до добавки —
    /// база не теряется, кадр таймлайна не попадает в новый мир.
    #[test]
    fn load_scene_additive_stops_sequence_preview() {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let path_b = dir.join(format!("ge_seq_prev_add_{pid}.ges"));
        let mut scene_b = SceneData::demo();
        scene_b.name = "ADD".into();
        scene_b.objects.truncate(2);
        scene_b.save_ges(path_b.to_str().unwrap(), None).unwrap();

        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        let author_exposure = world.exposure;
        let base_entities = world.instances.len();
        session.reset_scenes(world.scene_path.clone(), &SceneData::demo(), &world);
        arm_preview(&mut session, &world);
        world.exposure = author_exposure + 1.0;
        session.load_scene_additive(&mut world, path_b.to_str().unwrap());
        assert!(!session.sequence_editor.preview, "превью снято");
        assert!(session.sequence_preview.is_none(), "снимок израсходован");
        assert_eq!(
            world.instances.len(),
            base_entities + 2,
            "база + аддитивная сцена"
        );
        assert!(
            (world.exposure - author_exposure).abs() < 1e-6,
            "превью вернуло авторский мир: {}",
            world.exposure
        );
        let _ = std::fs::remove_file(&path_b);
    }

    /// D3: битый/отсутствующий файл аддитивной загрузки не гасит превью —
    /// сначала чтение/парсинг, потом stop_preview.
    #[test]
    fn load_scene_additive_missing_file_keeps_sequence_preview() {
        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        arm_preview(&mut session, &world);
        session.load_scene_additive(
            &mut world,
            "assets/scenes/definitely_missing_ge_seq_file.ges",
        );
        assert!(session.sequence_editor.preview, "превью не снято");
        assert!(session.sequence_preview.is_some(), "снимок не израсходован");
        assert!(session.load_error.is_some(), "ошибка загрузки записана");
    }

    /// C2: закрытие сцены при превью снимает превью до удаления сущностей:
    /// снимок не воскрешает закрытую сцену и не стирает кадр таймлайна.
    #[test]
    fn close_scene_now_stops_sequence_preview() {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let path_a = dir.join(format!("ge_seq_prev_cls_a_{pid}.ges"));
        let path_b = dir.join(format!("ge_seq_prev_cls_b_{pid}.ges"));
        let mut scene_a = SceneData::demo();
        scene_a.name = "MS-A".into();
        scene_a.objects.truncate(2);
        scene_a.save_ges(path_a.to_str().unwrap(), None).unwrap();
        let mut scene_b = scene_a.clone();
        scene_b.name = "MS-B".into();
        scene_b.save_ges(path_b.to_str().unwrap(), None).unwrap();

        let mut world = World::from_scene(&scene_a);
        let author_exposure = world.exposure;
        let base_entities = world.instances.len();
        let mut session = test_session();
        session.reset_scenes(path_a.to_string_lossy().into_owned(), &scene_a, &world);
        session.load_scene_additive(&mut world, path_b.to_str().unwrap());
        let handle_b = session.scenes[1].handle;
        arm_preview(&mut session, &world);
        world.exposure = author_exposure + 1.0;
        session.close_scene_now(&mut world, handle_b);
        assert!(!session.sequence_editor.preview, "превью снято");
        assert!(session.sequence_preview.is_none(), "снимок израсходован");
        assert_eq!(
            world.instances.len(),
            base_entities,
            "осталась только базовая сцена"
        );
        assert!(
            (world.exposure - author_exposure).abs() < 1e-6,
            "превью вернуло авторский мир: {}",
            world.exposure
        );
        let _ = std::fs::remove_file(&path_a);
        let _ = std::fs::remove_file(&path_b);
    }

    /// D3: устаревший handle закрытия не гасит превью — валидность раньше
    /// stop_preview.
    #[test]
    fn close_scene_now_stale_handle_keeps_sequence_preview() {
        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        session.reset_scenes(world.scene_path.clone(), &SceneData::demo(), &world);
        arm_preview(&mut session, &world);
        session.close_scene_now(&mut world, 999_999);
        assert!(session.sequence_editor.preview, "превью не снято");
        assert!(session.sequence_preview.is_some(), "снимок не израсходован");
    }

    /// B4: «продолжить с сейва» из превью снимает превью ДО снимка Play —
    /// Stop возвращает авторский мир, а не кадр таймлайна.
    #[test]
    fn play_from_save_from_preview_keeps_author_snapshot() {
        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        let author_exposure = world.exposure;
        session.sequence_preview = Some(crate::sequence_editor::SequencePreview {
            snapshot: world.snapshot(),
            view_camera: world.view_camera,
            scene_name: world.scene_name.clone(),
        });
        session.sequence_editor.preview = true;
        world.exposure = author_exposure + 1.0;
        let empty = World::from_scene(&SceneData::empty());
        let save = empty.capture_save("preview-play").unwrap();
        session.start_play_with_save(&mut world, &save);
        assert!(!session.sequence_editor.preview, "превью снято до снимка");
        assert!(session.sequence_preview.is_none());
        session.exit_play(&mut world);
        assert!(
            (world.exposure - author_exposure).abs() < 1e-6,
            "Stop вернул кадр превью: {} != {author_exposure}",
            world.exposure
        );
    }

    /// B4: вход «из стартовой» при открытом превью тоже снимает превью до
    /// снимка возврата; Stop отдаёт авторский мир.
    #[test]
    fn play_start_scene_from_preview_keeps_author_snapshot() {
        let mut session = test_session();
        let mut world = World::from_scene(&SceneData::demo());
        let author_exposure = world.exposure;
        world.project.start_scene = Some(crate::scene::GesRef {
            uid: 0,
            path: repo_scene("demo.ges"),
        });
        session.sequence_preview = Some(crate::sequence_editor::SequencePreview {
            snapshot: world.snapshot(),
            view_camera: world.view_camera,
            scene_name: world.scene_name.clone(),
        });
        session.sequence_editor.preview = true;
        world.exposure = author_exposure + 1.0;
        session.play_start_scene(&mut world);
        assert!(world.playing, "вход в Play из стартовой");
        assert!(!session.sequence_editor.preview);
        assert!(session.sequence_preview.is_none());
        session.exit_play(&mut world);
        assert!(
            (world.exposure - author_exposure).abs() < 1e-6,
            "Stop вернул кадр превью: {} != {author_exposure}",
            world.exposure
        );
    }
}
