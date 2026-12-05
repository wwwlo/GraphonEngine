---
name: multiscene-topic
description: Мультисцена (LoadedScene-реестр/вердикт 1 World/смена сцен/демо-остатки): состояние, ловушки, пределы (консолидация 11-14)
metadata:
  type: project
---

# Мультисцена и смена сцен

Консолидировано 2026-11-14 из 9 файлов памяти. Блоки — по исходным файлам.

### debug-shortcut-launch-path
- Статус: reference 11-14.
- Суть: ярлык D:\Destop\GraphonEngine — debug.lnk → target\debug\graphon_app.exe, аргументы пусты, WorkingDirectory=корень проекта; поведение = ручной запуск debug-редактора (восстановление набора сцен из editor_settings.yaml).
- Ловушки:
  - Бинарник может отставать от незакоммиченного дерева — перед проверкой «как у пользователя» собрать debug.

### demo-orbit-light-second-light-flies
- Статус: орбита lights[1] удалена ещё в 4adc4ea; аудит демо-остатков 11-04/11-05 (теги/HUD вычищены 11-05, статус коммита в файле — uncommitted).
- Суть: остатки демо-хардкода: SceneData::demo (scene.rs:111-688, канон demo.ges), moving_cube_transform (world.rs:1347-1354), HOPPER_NAME/HOPPER_BEHAVIOR (defs.rs:14,20), FX-хардкод «Трейсер»/«Вспышка» (behavior_graph.rs:172-173, exec_nodes.rs:825), дубль FOV 50 (camera.rs:21 vs defs.rs:277), смоук-хелперы (graphs.rs:235/263/309).
- Ловушки:
  - world.paused не является гейтом редактор/Play.
  - Точка спавна волны продублирована: constant-vec3 [0,0.6,-8] внутри spawn_wave.geb И позиция Спавнера в сцене — сместишь спавнер, волна всё равно из точки графа.
  - load_initial при битой сцене молча открывает демо.

### multiscene-architecture-verdict
- Статус: 11-14, закоммичено 977d2f1 (подтверждено по файлу; упоминание «unc» в multiscene-plan устарело).
- Суть: вердикт — single merged World правильно, не компромисс: мультисцена = владение/сейв-метаданные (реестр LoadedScene.entity_ids), рендер/физика/анимация на одном индексном пространстве; World знает о сценах 3 поля (scene_name/scene_path/scene_version+serial). Пределы: dirty по активной (shortcut), undo чистится при закрытии, библиотеки не ужимаются, DnD между секциями нет, одна «погода».
- Ловушки:
  - adopt_scene_additive / remove_entities_by_ids — симметричная пара, готовый примитив стриминга чанков в плеере.
  - Условия пересмотра single-World — только по факту: изолированная симуляция неактивных сцен, два неба сразу, refcount-выгрузка ассетов.

### multiscene-plan
- Статус: ЗАКОММИЧЕНО 977d2f1 11-01 (30 файлов +1912/−144).
- Суть: реестр LoadedScene{handle,path,name,dirty,entity_ids,source} в EditorSession (editor/scenes.rs), World не тронут. Аддитив: SceneData::load_with_used (мировой used-сет в take_node_id, ремап дублей чинит джойнты) → temp World::from_scene_in → adopt_scene_additive (world/multiscene.rs:19) — merge библиотек по именам с ремапом + append сущностей; сейв: from_world_subset (author.rs:713, orphan-родители→корни) + apply_settings_from; закрытие: remove_entities_by_ids (multiscene.rs:172, undo чистится целиком); UI: вкладки outliner.rs:610, секции дерева :666, caption.rs:46, Ctrl+Shift+O (app/hotkeys.rs:237), МС-5 restore app.rs:1166, additive_scenes (editor_settings.rs:580).
- Ловушки:
  - Зеркало пути: session.scene_path — зеркало, источник истины реестр; save_scene_by_handle читает путь реестра; тесты, пишущие только scene_path, молча уходят в save-as.
  - Префаб-дети в аддитиве безопасны без ремапа (derived_id от регенерированных id инстансов).
  - git stash -u + тест-прогон: поп падает на .meta (смоки бьют mtime) — откатывать git checkout -- *.meta до попа; при аборт-попе untracked «already exists» — безвредно.
- Осталось: headless GPU-смоук мультисцены (отложен), DnD сущностей между секциями (МС-5 из плана не делался).

### play-physics-kinematic-fixes
- Статус: ЗАКОММИЧЕНЫ cc4a829 2026-10-07 (712 тестов).
- Суть: 6 фиксов Play: (1) синк физики откатывал kinematic-тела → simulated_body_ids() только Dynamic; (2) MoveCharacter самоблокировка → exclude_rigid_body + set_kinematic_pose; (3) автозахват мыши (App::capture_cursor, was_playing) + play_cam_manual (follow-скрипт не затирает ручной взгляд) + орбита камеры вокруг игрока (target+dist=|eye−target|); (4) авто-разворот лицом к движению (rot.y += diff·(1−exp(−12·dt))); (5) sync_kinematic_collider из всех bg_-мутаторов + ground_delta перенос платформой (луч 0.35 м из точки у ног) + FRICTION=0.2; (6) ground_delta исключает СВОЁ тело (иначе экспоненциальный разгон → провал сквозь пол).
- Ловушки:
  - Фронт меша в GE = локальная −Z: target_yaw = atan2(−dx, −dz); брать ЖЕЛАЕМОЕ направление (desired до коллизий), не фактическую дельту (шум депенетрации ~1e-4 вращал стоящего).
  - rapier хранит позу БЕЗ масштаба (BodyEntry.scale отдельно); MoveCharacter трактует desired как смещение за вызов, не скорость.
  - cast_ray в физике должен исключать тело самого персонажа как контроллер — иначе самоссылка-разгон; QueryFilter принимается по значению, не по ссылке.
  - f32::rem_euclidean не существует — нормализация через % + две поправки.

### scene-save-camera-zoom-gap
- Статус: ЗАКОММИЧЕНО cc4a829 2026-10-07; гэп зума не закрыт.
- Суть: «не сохраняется масштаб» = Play терял scale: body_transform возвращал scale [1,1,1] (фикс BodyEntry.scale, graphon_physics ~70/290) и bg_translate/bg_rotate/bg_set_position пересобирали с Vec3::ONE (фикс decompose_trs).
- Ловушки:
  - quat→mat после шагов даёт f32-дрейф (2.0→1.9999999) — сравнивать с допуском, не assert_eq; порядок decompose = (pos, rot, scale).
  - НЕ сделано: зум вьюпорта не пишется в .ges (Ctrl+S пишет только orbit_camera; free-cam поза теряется) — решение за пользователем.

### scene-switch-audit
- Статус: фиксы №1–№6 ЗАКОММИЧЕНЫ 5e0982d 2026-10-15.
- Суть: аудит утечек при смене сцены (*world = from_scene_in без сигнала рендеру/аудио): №1 монотонный next_asset_generation (AtomicU64 с 1) вместо generation=0 у новых библиотек; №2 load_scene_from коммитит путь только в Ok-ветке; №3 NEXT_SCENE_SERIAL (load.rs) — база scene_version, PT-ключ уникален; №4 World::scene_serial → RenderSnapshot → сброс prev_view_proj/prev_csm; №5 аудио NEXT_LIBRARY_VERSION + SourceState (buffer_key, buffer_gen) ребайндит AL_BUFFER; №6 FrameContext.scene_changed гасит атлас точечных теней.
- Ловушки:
  - Корень почти всех багов один: счётчики стартуют с 0 у каждого нового экземпляра библиотеки.
  - НЕ исправлено: чужие выделения редактора (selected_light/emitter/decal/anim_object переживают смену сцены, индекс в границах нового мира = чужой объект).
  - Медленные утечки: mesh_gens/текстурные массивы только растут, surface_variants не выселяются, старая sky_env HDRI, AL-буферы.
  - Второй #[ignore]-тест с AudioSystem::new() нельзя (два WASAPI-контекста крашат процесс) — только единый смоук.

### startup-loads-all-scenes-multiscene-restore
- Статус: диагноз 11-11 — штатное поведение МС-5, не баг.
- Суть: старт редактора грузит набор прошлой сессии: app.rs:265-287 (last_scene, фолбэк demo.ges) → reset_scenes app.rs:1159-1163 → load_scene_additive app.rs:1166-1173 (scene_io.rs:347); additive_scenes: Vec<String> (editor_settings.rs:551) пишется в sync_settings app.rs:436-442.
- Ловушки:
  - Грузятся НЕ все сцены проекта; обход — закрыть лишние вкладки до выхода или очистить список в конфиге.

### world-node-own-scene-only
- Статус: правило зафиксировано 2026-11-05.
- Суть: нода «Мир» в иерархии — строго своей сцены (туман/небо/солнце/пробы пишут в данные своей сцены), не глобально; при мультисцене правка «Мира» одной вкладки не влияет на другие.
- Ловушки:
  - Не предлагать «глобальный мир» как место сценарных настроек.

## ОТКРЫТО

- multiscene-plan: не сделаны headless GPU-смоук мультисцены (нужен рендер-харнесс) и DnD сущностей между секциями (МС-5).
- multiscene-architecture-verdict: точечные пределы by design (dirty по активной, undo при закрытии, библиотеки не ужимаются, DnD, одна «погода») — пересматривать только по факту.
- scene-switch-audit: НЕ исправлены чужие выделения редактора при смене сцены (selected_light/emitter/decal/anim_object); медленные утечки (mesh_gens, surface_variants, sky_env, AL-буферы).
- demo-orbit-light-second-light-flies: демо-остатки на вычистку — SceneData::demo (scene.rs:111-688), moving_cube_transform, HOPPER_*, FX-хардкод трейсера, дубль FOV 50, смоук-хелперы в production World; статус коммита вычистки тегов/HUD 11-05 не подтверждён.
- scene-save-camera-zoom-gap: зум вьюпорта (free-cam) не пишется в .ges — решение за пользователем.
