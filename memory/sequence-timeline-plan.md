---
name: sequence-timeline-plan
description: Сценарный таймлайн .geseq — Э1–Э11, композиция, gameplay-рантайм
  (SEQ_VERSION=3) и UI-исправления; тесты и e2e демо-сцены есть
metadata:
  node_type: memory
  type: project
  originSessionId: sess_f8d0ea24-f215-48fd-8cfe-83858bb61af5
---

# Таймлайн постановочной сцены (`.geseq`) — реализован

2026-12-04, master `58ca3d5`, отправлен в `origin/master`. Э1–Э11
закрыты: формат/рантайм, панель, ассеты, шейк, live-record, roll, список
`.geseq` на сцену, тейки внутри файла, точный seek аниматоров и полный
скраб. Сверху добавлена композиция слоёв (см. ниже).

## Что сделано
- `crates/graphon_app/src/sequence.rs`: `SequenceAsset` (`SEQ_VERSION = 3`),
  `SeqTake`, `SeqTrack` (camera/transform/camera_cut/camera_shake/property/
  anim/event), easing, сортировка/санитайз `t`, catmull-rom, look-at, roll
  камеры (кратчайшая дуга), `CameraSample`, канонический YAML, `merge_recorded_tracks`.
- `.geseq` v3: `bindings` — локальные слоты → теги сущностей сцены; без
  binding число остаётся legacy-id. Рантайм резолвит camera/shake/transform/
  property/anim/cut/look_at/event.at, поэтому постановка не зависит от id сцены.
- Сцена: `GesSettings`/`SceneData` — `sequence` (легаси) + `sequences`,
  `active_sequence`, `active_take`, `sequence_takes` (тейк каждого файла);
  единая `normalize_sequence_refs` (миграция, длина takes, кламп);
  `apply_settings_from` копирует все sequence-поля.
- World: `sequence_refs/sequence_active/sequence_takes/sequence_take`;
  `assign_sequence`/`remove_sequence`/`set_active_sequence`/
  `set_sequence_take`/`set_sequence_take_for_rel`; `rebuild_sequence_layers`
  — все файлы сцены в `sequence_layers` (активный из памяти, остальные с
  диска); `reload_sequence_file(_in)` и `reload_sequence_if_active`
  обновляют слой любого файла.
- Рантайм `world/sequence.rs`: Play по **композиции** всех файлов слоями
  (порядок списка = приоритет): transform/property/camera/кат — last-wins,
  shake — аддитивно, события/anim-cue всех слоёв (сортировка по t, затем
  слой), длительность = max по слоям. Скраб/seek — все слои; превью
  панели — черновик заменяет свой слой или добавляется сверху.
- Скраб/seek: `anim_seek_clip_on` (play_on fade 0 → update(0) → set_time),
  `sequence_anim_scrub_sources` — желаемое по `(инстанс, слой)` с last-wins
  источников; изменившийся слой восстанавливается **поштучно** из
  `seq_scrub_layer_backup`, соседние слои не сбрасываются; слой, созданный
  скрабом, — сброс инстанса. NLA off/restore, заморозка, кат назад.
- Панель: composed preview (`sequence_apply_asset_composed`/
  `sequence_scrub_asset_composed`), per-file take (`sequence_take_for_rel`,
  `set_sequence_take_for_rel`, `reload_sequence_file`), «Сцена:» показывает
  «тейк N»; layout-guard док+floating проверяет метку.
- Документы: `docs/SEQUENCES.md` (раздел «Композиция», сцена/рантайм/
  ограничения), `docs/EDITOR_ROADMAP.md`, `docs/ASSETS.md`, `docs/CAMERAS.md`.
- Смоук: `assets/scenes/seq_smoke.ges` + `assets/sequences/intro.geseq`,
  `GRAPHON_SEQ_TIME`; A/B `artifacts/seq_smoke_t0.png`/`seq_smoke_t25.png`.

## Проверки (2026-12-04)
- `cargo test -p graphon_app --lib -- sequence` — 116 passed, 0 failed.
- `cargo test -p graphon_app --lib` — 1641 passed, 0 failed, 8 ignored.
- `rustfmt --check` по затронутым файлам — чисто; clippy по sequence-файлам
  без новых замечаний; `cargo build` — успешно.
- Code-reviewer прогнан по диффу композиции; исправлено: `WorldSnapshot`
  теперь несёт sequence refs/active/takes/asset/layers (Stop после
  «Играть из стартовой» не подменяет постановку), `stop_preview` сохраняет
  live авторское состояние; transform-пачка применяется по уровням
  иерархии (предок+потомок); ошибки `assign/set_active` не портят
  активный тейк; реимпорт/сохранение ранее битого слоя дособирает его;
  «＋ тейк» неактивного файла выбирается; dirty-YAML кэшируется (не каждый
  кадр); панель читает/пишет `.geseq` через `resolve_asset_path`; убрано
  мёртвое `seq_scrub_applied`.

## Аудит и исправление интерфейса 2026-12-04

Первый read-only review нашёл блокеры, которые не ловились зелёным suite.
Все штатные сценарии исправлены в том же uncommitted-дереве:

- Клик выставляет оба `selected_track`/`selected_key`; drag/scrub только Primary,
  СКМ — pan, Ctrl+колесо — `zoom_delta()`. Вертикальное колесо отдано ScrollArea,
  горизонтальный pan — Shift+колесо/СКМ; viewport клампится и сбрасывается на
  смене файла/тейка, ключи вне canvas не рисуются.
- Undo/redo через `sanitize_after_external_edit` снимает drag и неоднозначное
  selection; обращение к треку — безопасный `get_mut`. Длительность получила
  `Command::Sequence`; merge требует `last_after == before`, очищает redo, а
  исходный `(track,key,field)` инспектора сохраняется после сортировки по `t`.
- Канвас+инспектор прокручиваются, тулбар/«Сохранить» остаются снаружи;
  guard с 30 дорожками проходит dock и floating на 1280×720.
- Live-record stop/merge использует тейк старта; смена структуры тейков,
  undo/redo, reload и смена открытого ассета на REC блокируются с объяснением.
- Dirty draft нельзя молча потерять через «↻» или open другого `.geseq`:
  есть подтверждение «Не сохранять»/«Отмена». Повторный code-review также
  закрыл одновременный wheel pan+scroll, дробление inspector-жеста и redo-хвост;
  покадровая YAML-сериализация инспектора/имени тейка убрана из idle-кадров.

Проверки после фиксов: 40 panel-тестов, 127 sequence-тестов; полный app suite
с `--test-threads=1` — 1654 passed, 8 ignored. fmt и clippy exit 0. Параллельный
suite давал меняющиеся asset/UID-флейки, см. [[test-infra-cwd-and-temp]].
Живой визуальный smoke на момент записи 2026-12-04 не выполнялся; проверка была только headless/synthetic input. Позже добавлены демо-сцена и e2e-тест (см. «Обновление 2026-12-18»).

## Остатки / ограничения
- Шаг линейки по-прежнему фиксирован 1 с/5 с; при сильном зуме со span <1 с
  подписи могут отсутствовать (адаптивные тики не реализованы).
- У каждого файла активен ровно один тейк; два тейка ОДНОГО файла
  одновременно не играют (файл входит в список один раз).
- Полный скраб при прыжке через большой интервал может дать залп звуков/
  событий (выбор пользователя); прыжки/`GRAPHON_SEQ_TIME` событий не играют.
- NLA на скрабе снимается; root motion в превью in-place.
- Live-record пишет только активный файл сцены и только позы; события/
  свойства/клипы/тряска не записываются.
- `missing_audio_buffers` инвалидируется при реимпорте/импорте звука.
- Физические тела и transform-трек конфликтуют: секвенция применяется
  последней (authoritative).

## Обновление 2026-12-18
- `SEQ_VERSION = 3` подтверждён кодом (`crates/graphon_app/src/sequence.rs`). Статус «живой smoke не выполнен» устарел: демо-сцена `cinematic_button.ges` и e2e-тест есть.
- В master добавлены ноды `play/pause/resume/stop/seek-sequence`, события `on-sequence-*`, `bindings` по тегам v3, `autoplay: false` у sequence-ref.
- Открыто: параллельные плееры, per-camera DoF/RT, сохранение транспорта и блокировок ввода в сейв.

**Why:** постановочная in-game сцена разыгрывается таймлайном с
многофайловыми тейками, roll, точным скрабом и композицией слоёв.
**How to apply:** формат `.geseq` расширять аддитивно (`SEQ_VERSION`),
сцену — через `sequence_takes`/`normalize_sequence_refs`; сверять с
[[cinematic-scenes-topic]].
