---
name: cinematic-scenes-topic
description: Постановочные in-game сцены GE — секвенсор и UI-исправления
  закоммичены 58ca3d5; gameplay-рантайм запуска .geseq влит в master
  (a32b975f3, a68214161); видео-вывод не относится
metadata:
  node_type: memory
  type: project
  originSessionId: sess_d0d43776-08ea-4e7e-bf7f-f62c3542bb32
---

# Постановочные сцены (in-game)

Аудит по коду на 2026-12-03, HEAD master `54ed528`. Вопрос был «чего не хватает для постановочных сцен».

Уточнение пользователя (2026-12-03): «постановочные сцены» — разыгранная in-game сцена, а не кат-сцена/кино для записи. Видео-вывод к задаче не относится, в пробелы и план его не включать.

## Уже есть
- Камеры-сущности: активная, fov/near/far, орто, вложенность, Ctrl+E, скрипты `.geb`, camera-look-at/set-camera-fov.
- Play F5/F6/F10, детерминированный `anim_seek`, окончательный PNG/фотосерия.
- Скелетная анимация: клипы `.gean`, машина `.geam`, NLA+IK/aim, blend spaces, root motion, слои, клипы/ключи в `anim_editor`.
- Пост: DoF v1, bloom, ACES, grade sat/contrast/temp, CA, grain, vignette, letterbox, flares, автоэкспозиция, пост-вольюмы.
- Свет: солнце, точки/споты, CSM, куб-тени, GI/APV, SSR, пробы, fog; частицы/декали/стекло/SG.
- Звук: эмиттеры, шины, EFX, звуковые ноды, footsteps.

## Пробелы (приоритет)
- **P0 секвенсор — закрыт 2026-12-03.** `.geseq` + Play-рантайм + панель; детали в [[sequence-timeline-plan]].
- **P0 камера-треки — базовые закрыты.** Spline/look-at/кат, shake и roll есть; per-camera DoF/RT и нода `set-active-camera` в `.geb` — открыты.
- **P0 запись действия — реализована.** Live-record из Play пишет камеру и выбранные сущности каждый fixed-шаг; только активный файл и позы, события/свойства/клипы/shake не записываются. Видео-вывод не требуется.
- **P1 анимация свойств.** `.geseq` property-треки покрывают свет/пост/солнце/fog; `AnimCurve` остаётся внутри skin-клипов, морф-веса не анимируются и не идут в GPU (только статический `GRAPHON_MORPH`).
- **P1 актёрский пайплайн.** Нет retargeting; редакторский спавн не создаёт `Animator` (актёр оживает после перезагрузки сцены); стартовые слои не применяются к инстансам префабов; ragdoll не активируется из графа.
- **P2 звук/картинка.** Нет музыкального таймлайна и синхронизации с секвенцией, доплер не работает, стриминга нет; нет motion blur, 3D LUT/кривых, area lights; пост не per-camera.

## 2026-12-04: data-driven сценарий «кнопка → пролёт → персонаж»

Запрос: персонаж нажимает кнопку, кнопка запускает пролёт камеры по `.geseq`, в точке остановки камеры появляется персонаж — без хардкода. Аудит кода/доков.

Не хватает:
- **Запуск `.geseq` из игры/графа — жёсткий блокер.** `start_sequence_play` вызывается только из `start_play` и `pub(crate)`; все `sequence_refs` сцены играют сразу при входе в Play (`docs/SEQUENCES.md`). Ноды «играть секвенцию» нет; нода `sequence` в графах — потоковое «оба выхода по очереди».
- Сигнала `SequenceFinished`/`CameraStopped` в шине: только флаг `SequencePlayback.finished` для поллинга и ручной event-трек. Автоматического события «камера остановилась» нет.
- Спавна актёра: `spawn-object` создаёт процедурный меш без `Animator` (skinned-меш в rest-позе), без материала/графа и без выходного id — только `NEXT_OUT`.
- Треков enable/visibility/spawn: `SeqTrack` — только camera/camera_shake/transform/camera_cut/property/anim/event; property-whitelist без `visible`/`enabled`.
- Системы интерактива: action `interact` (E) объявлен в input map, но движком не читается; нет ноды Raycast/OnInteract и подсветки.

Обходы без кода (данные + графы):
- Кнопка: `.geb` на объекте-кнопке — `on-key("interact")` → расстояние от `camera-ray` до себя → `send-event`.
- Появление персонажа: предразмещённый **disabled** skinned-объект (аниматоры создаются при загрузке сцены для всех инстансов) → `on-event` → `set-position` → `set-enabled(true)` → `play-anim` (нода играет на target entity). Выключенные объекты не рендерятся.
- Точка остановки: event-трек в конце camera-трека; событие с `at: 0` несёт `vec3` = позиция `play_cam` в этот момент (`play_sequence_event`).

Минимальные доработки: `BgHost::sequence_play(path, take, time)`/`stop`/`seek` + ноды и отключаемый автозапуск (`autoplay: false` у sequence-ref); `GameEvent::SequenceFinished`; `spawn-object` с выходом id и `Animator` для skinned-меша (или нода `SpawnPrefab` по `.ges`); трек `enable`/`visibility` в `.geseq`.

**Why:** это вертикальный срез, после которого постановку можно разыгрывать в движке; остальное (motion blur, LUT, retargeting) — следующий слой.

**How to apply:** при планировании постановочных сцен начинать с P0; не предлагать запись видео как часть задачи; сверять статус с [[animation-topic]], [[editor-ui-topic]] и [[taa-postfx-topic]].

## Ветка feature/sequence-gameplay-runtime (2026-12-05) — влита в master

Обновление 2026-12-18: ветки `feature/sequence-gameplay-runtime` больше нет; gameplay-рантайм в `master` (`a32b975f3`, `a68214161`), описан в `docs/SEQUENCES.md` §«Запуск из игры». Демо-сцена `cinematic_button.ges` и e2e-тест есть.

Ниже — исходное состояние ветки, не master: ноды запуска/остановки/паузы/seek .geseq и lifecycle,
автозапуск выключается через autoplay: false в ассете. Добавлен
mesh.interactable с физическим лучом, дистанцией, action/prompt/one_shot,
адресными событиями on-interact, focus-enter/exit и нодами чтения
фокуса/включения компонента. Формат и патчи префабов поддерживают поле.
Cargo/fmt/clippy/runtime не запускались: нет toolchain в среде.
Открыто: инспектор Interactable и autoplay, HUD, управление вводом/камерой,
телепорт/спавн актёра, IK, интеграционная сцена.

Этап 3: добавлены set/get-active-camera, get-camera-transform,
set-player-control, set-camera-control, get-control-state. Глобальный
игровой ввод очищается в Frame/Fixed без паузы мира; Timeline удерживает
ручной вид до Stop/Finish, в том числе на паузе. Явный возврат
контроля из графа после телепорта. Сейв транспорта/блокировок не
реализован, при новом Play блокировки сбрасываются. Blend/Attach,
телепорт/спавн, инспекторы и интеграционная сцена ещё открыты.

Этапы 4–9 (та же ветка): teleport-entity и синхронизация физических тел
при enable/disable; spawn-prefab с аниматором, телами и графами (без
вложенных префабов, камер, post-volume, ragdoll); property entity.enabled
и interactable.enabled, событие для необратимого спавна; инспектор
Interactable и флаг autoplay с undo; on-actor-marker и выбор IK по
конечной кости; демо cinematic_button.ges/.geb/.geseq с тестом
завершения/Stop. Демо процедурное, без импортированного rig/клипа.
Телепорт сбрасывает скорость тела, не произвольные переменные графа и не
ищет свободный объём. Сборка, fmt, clippy и тесты не запускались:
toolchain недоступен. Полный сквозной сценарий ещё требует проверки.
