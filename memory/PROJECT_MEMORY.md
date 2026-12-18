# GraphonEngine Project Memory

Этот файл — долговременная память проекта для AI-агентов и разработчиков. Здесь хранятся только устойчивые факты, решения и договорённости, которые полезны в следующих сессиях.

## Как использовать

- Перед существенной работой прочитать `AGENTS.md`, этот файл и профильную документацию из `docs/`.
- Обновлять этот файл, когда появляется новое устойчивое архитектурное решение, важное ограничение или договорённость пользователя.
- Не дублировать сюда подробные спецификации из `docs/`; вместо этого оставлять краткий вывод и ссылку на источник.
- Не хранить секреты, токены, пароли, персональные данные, временные логи и одноразовые детали текущей задачи.
- Если факт устарел, заменить его актуальным и при необходимости отметить изменение в журнале.

## Репозиторий

- Репозиторий: `wwwlo/GraphonEngine`.
- Текущая default-ветка GitHub: `master`. Не предполагать, что основная ветка называется `main`.
- По договорённости пользователя от 2026-12-05 вся дальнейшая работа, коммиты и push выполняются непосредственно в `master`; отдельные ветки создавать только по явной просьбе пользователя.
- На 2026-12-18 `master` = `origin/master` = `547f0262`. Локально есть отдельные ветки в worktree-каталогах `Workspaces/worker-0N` — их не трогать, подробности в `github-upload-constraints.md`.
- Проект Windows-first.
- Основной язык: Rust 2021.
- Графический стек: wgpu 30 + WGSL, winit 0.30.
- UI редактора: egui 0.36.2.
- Папка `memory/` используется как проектная долговременная память.

## Архитектурные ориентиры

- `graphon_gfx` — низкоуровневый слой wgpu.
- `graphon_render` — кадр, render stages, draw-листы, GPU-пассы и WGSL.
- `graphon_app` — окно, главный цикл, мир, extract, редактор и ассеты.
- `graphon_behavior` — behavior-графы; не должен напрямую зависеть от `World` или egui.
- `graphon_ui` — рендер-нейтральное retained-ядро игрового UI.
- `graphon_audio` — OpenAL Soft, голоса и звуковая система.
- `graphon_physics` и `graphon_jolt` — интеграция физики с миром и низкоуровневое ядро.
- `graphon_deform` — деформируемая физика и ткань.
- `graphon_simulation` и `graphon_simulation_gpu` — Simulation LOD и GPU-кандидаты.
- `graphon_navigation` — запекание навигации, полимеш, пути, порталы.
- `graphon_alife` — A-Life: GOAP, потребности, фракции, экономика, квесты.
- Игровой `World` не знает о GPU; рендер получает `RenderSnapshot`.
- GPU-цикл выполняется в рендер-потоке, Surface создаётся на главном потоке.
- Игровой UI использует только Screen Space – Overlay.

Подробные правила и границы находятся в `AGENTS.md` и профильных файлах `docs/`. Карта крейтов в `AGENTS.md` отстаёт от `Cargo.toml` (8 против 13) — сверять с `Cargo.toml`.

## Правила работы AI

- Сначала соблюдать `AGENTS.md` и релевантные `.agents/skills/*/SKILL.md`.
- Делать минимальные изменения без побочного рефакторинга.
- Не обновлять зависимости без необходимости.
- Не перезаписывать чужие изменения.
- Для обычных проверок использовать debug-сборку. Release — только по явной просьбе пользователя.
- После изменения сообщать отдельно: что изменено, что реально проверено, что осталось непроверенным.

## Устойчивые решения

Добавляй сюда только решения, которые должны пережить конкретный чат.

- `memory/PROJECT_MEMORY.md` является основным кратким файлом долговременного контекста проекта.
- Детальные технические спецификации остаются в `docs/`; этот файл не должен становиться их копией.
- MaterialPass поддерживает `execution: geometry|fullscreen`: fullscreen выполняется одним треугольником на активный material/pass и переиспользует MRT/reads/DAG; основной контракт — `docs/MATERIAL_PASSES.md`.
- CI в репозитории нет (удалён 2026-12-12). Гейт проверок — локальные скрипты, прежде всего `forward_p0_validate.cmd` и `scripts/forward_p0_validate.ps1`.
- Запуск приложения — `cargo run -p graphon_app --bin graphon_app`: в крейте 73 бинаря и нет `default-run`, вариант без `--bin` не работает.
- Порядок кадра — `graphon_render::stage::default_stages()`, на 2026-12-18 это 67 стадий; `docs/GETTING_STARTED.md` с числом «16» устарел.

## Открытые вопросы

- Синхронизировать `AGENTS.md` (карта крейтов), `README.md` и `docs/GETTING_STARTED.md` (`--bin graphon_app`, число стадий) с кодом.
- Forward P0 не принят: нет GPU A/B, Vulkan/D3D12 validation и замера 60 FPS (`docs/FORWARD_P0_VALIDATION.md`).
- A-Life M6 Production Readiness: NOT RELEASE APPROVED (`docs/ALIFE_PRODUCTION_READINESS.md`).
- Milestone GPU Visibility не принят (`docs/GPU_VISIBILITY_AUDIT_2026-12-16.md`).
- Этапы 11–27 `docs/SIMULATION_LOD_MIGRATION.md` не закрыты.

## Журнал памяти

### 2026-12-05

- Создан `memory/PROJECT_MEMORY.md`.
- Зафиксировано назначение папки `memory/` как долговременной памяти проекта.
- Зафиксирована текущая default-ветка GitHub: `master`.
- Добавлен fullscreen-режим многопроходных материалов (`execution: fullscreen`).

### 2026-12-18

- Память актуализирована после ~2446 коммитов с 2026-12-05 (предыдущее обновление — 2026-12-08).
- Добавлены темы: `vehicle-topic`, `alife-topic`, `simulation-topic`, `deformable-topic`, `native-gpu-textures-topic`, `forward-rendering-topic`, `raytracing-topic`, `audio-splines-topic`.
- Сняты устаревшие статусы uncommitted: footsteps, частицы, рантайм-моды, расширение дизайнера UI, game UI uploads, Survivarium pipeline, цвет навмеша, окно частиц.
- Зафиксировано: CI удалён, гейт — локальные скрипты; `GESAVE_VERSION = 2`; `.genav` v4; `SG_VERSION = 3`; `CONV_GEM_VERSION = 10`; `default_stages()` — 67 стадий; `master` = `origin/master` = `547f0262`.
- В рабочем дереве на момент обновления лежит чужой незакоммиченный WIP в `crates/graphon_render/src/resources/` — не откатывать.

# Индекс памяти GraphonEngine

## Активные темы и открытые задачи
- [Транспорт](vehicle-topic.md) — этапы 1–26 на уровне behavior-графов, `.gevc` v1, bit-exact fixed-step; открыты track-level приёмка, GPU-приёмка колёс и сериализация в сейв.
- [A-Life и навигация](alife-topic.md) — `graphon_alife` + `graphon_navigation`, opt-in через `alife.enabled`; M6 NOT RELEASE APPROVED, p95-гейт не измерен.
- [Simulation LOD](simulation-topic.md) — `graphon_simulation` (4 уровня LOD, 7 каналов) и `graphon_simulation_gpu`; этапы 11–27 открыты.
- [Деформируемая физика](deformable-topic.md) — `graphon_deform`, GPU dynamic topology, cloth/softbody; Play-приёмка и FPS не подтверждены.
- [Нативные GPU-текстуры](native-gpu-textures-topic.md) — физические пулы и таблица дескрипторов; в дереве чужой WIP «Phase A».
- [Forward/прозрачность/occlusion](forward-rendering-topic.md) — 67 стадий, weighted OIT, три глубины, MAX Hi-Z; Forward P0 не принят.
- [Лучевая трассировка](raytracing-topic.md) — software BLAS/TLAS, hardware queries, ray-hit интерпретатор SG; parity открыт.
- [Аудио и сплайны](audio-splines-topic.md) — OpenAL Soft и голоса, World API сплайнов; окклюзия, доплер и стриминг открыты.
- [Режимы окна](window-modes-topic.md) — 4 режима `59c8892`; открыт ручной smoke.
- [Игра в отдельном окне](play-in-separate-window-plan.md) — план не реализован, кода `PlayWin`/`play_clone` нет.
- [HDRP reflections analogue](hdrp-reflections-analog-plan.md) — Э1–Э4 `3341134`; Э5: particles и SG glass в planar.
- [Z-prepass](depth-prepass-plan.md) — реализован `dc5b31d`, default ON; prepass до `shadow_cull`, Two-Phase расширяет на forward opaque.
- [Screen GI/SSR late pass](screen-indirect-late-pass-plan.md) — single-target MRT реализован (`fs_gbuffer_late`, `gi_applied`); открыт live UI.
- [Crossing-aware ranking](crossing-aware-ranking-v6.md) — `rerank_by_crossings` и `crossings_with_budget` реализованы; дальше annealing/ILP.
- [Behavior graphs v2](behavior-graph-v2-topic.md) — сигнатуры, persistent RunGraph, `tick_interval`/LOD, portable action plan; дальше annealing/ILP.
- [ИИ](ai-topic.md) — историческая тема; актуальное состояние в `alife-topic.md`.
- [Рендер-ядро](render-core-topic.md) — форматы, normals/HDR/overlay, три глубины; подробности в `forward-rendering-topic.md`, `raytracing-topic.md`, `native-gpu-textures-topic.md`.
- [Система частиц](particles-topic.md) — этапы 1–6 и hashed alpha закоммичены `943c25ed`; прозрачность через sorted/WBOIT; нет Random/Custom/Mesh частиц.
- [CPU/GPU async](async-multithreading-roadmap.md) — belt `d00ec61` default ON; game-UI uploads закоммичены `7007fcf4`; актуальные контракты в `docs/GPU_DYNAMIC_TOPOLOGY.md` и `docs/SIMULATION_LOD_MIGRATION.md`.
- [Shader Graph](sg-topic.md) — `SG_VERSION = 3`, классы Volume/Decal/Sky/Free, 7 MRT, directional SH GI ноды; открыты matcher'ы и Decal-возможности.
- [TAA/postfx](taa-postfx-topic.md) — R8 fog reactive mask, hashed = world IGN + mask bit30; ветка foliage-alpha слита в master.
- [Анимация](animation-topic.md) — `.geam` закрыт `437480d`; ретаргетинг, Skeleton Editor и Animation LOD реализованы; открыты CCD/FABRIK и IK-retargeting.
- [UI редактора](editor-ui-topic.md) — окно частиц, footsteps UI и цвет навмеша в master; scatter brush реализован; открыты хвосты Asset Browser и wheel zoom над gizmo.
- [Импорт/форматы](import-formats-topic.md) — Survivarium pipeline закоммичен, `CONV_GEM_VERSION = 10`; открыты stale uid, stage18 и Sponza scale.
- [Мультисцена](multiscene-topic.md) — один World `977d2f1`; открыты headless GPU-смоук и DnD между секциями.
- [Scatter/трава](scatter-grass-topic.md) — GPU procedural tiles, instance DB, foliage-иерархия; milestone GPU Visibility не принят, `Cull Data` p50 5.157 мс при бюджете 2.0 мс.
- [GI/PT](gi-pt-topic.md) — APV реализован; дефект RNG исправлен, CPU/GPU parity открыт.
- [Материалы](materials-topic.md) — `.gmat + .gsg/.wgsl`, MaterialPass v2, `.gtex` BC6H/BC7; pass-only инстанс отсутствует в planar/probe/PT.
- [Контактные тени](../docs/CONTACT_SHADOWS.md) — этапы 1–10 и hybrid wavefront валидированы на RTX 4070 Ti; async через `GRAPHON_ASYNC_COMPUTE=1` и `GRAPHON_CONTACT_ASYNC=1`.
- [VGSF](../docs/SHADOW_DENOISER.md) — этапы 1–10, настройки, пресеты, debug modes, GPU timing; end-to-end speedup не доказан.
- [Тени](shadows-topic.md) — аудит 2026-12-02 закрыт частично; planar uniform сообщает 2 каскада при `cascades=1`.
- [Туман/небо](fog-sky-topic.md) — R8 mask, локальные объёмы с 3D-атласами и CSM/point-shadow; half-res `fog_apply` не сделан.
- [Отражения](reflections-topic.md) — SSR denoise/temporal/threshold; MAX Hi-Z уже есть, открыты perf-денойз и живая проверка.
- [Терраин](terrain-topic.md) — mesh terrain `2fb2838`, scatter через GPU tiles; UV отсутствуют у части тайлов, `.geterrain` нет.
- [Gameplay/physics/player](gameplay-topic.md) — fixed-step FPS `6d954a6`, footsteps закоммичены `040ed929c`, Hull raycast исправлен; транспорт в `vehicle-topic.md`.
- [Perf/железо](open-issues-status.md) — CI удалён, `AGENTS.md` отстаёт по крейтам, Forward P0 и A-Life M6 не приняты, в дереве чужой WIP.
- [Игровой UI](game-ui-implementation-plan.md) — overlay only; Style System, ListView/GridView, `.guivm`; открыт release gate Dynamic UI.
- [Моды](mod-support-plan.md) — runtime-плеер закоммичен `b44cf274`; редактор, экспорт и менеджер модов не начаты.
- [Сайт GraphonEngine](website-frutiger-aero-topic.md) — статический `website/`; янтарный Frutiger Aero, Acrylic/liquid glass, pointer-блики, reduced fallbacks; хостинг с оплатой в рублях.
- [Постановочные сцены](cinematic-scenes-topic.md) — gameplay-рантайм в master (`a32b975f3`), демо `cinematic_button.ges`.
- [Таймлайн-секвенсор .geseq](sequence-timeline-plan.md) — `SEQ_VERSION = 3`, ноды play/pause/seek, события и bindings v3; открыты параллельные плееры.
- [Справочники](references-topic.md) — custom GI/SSR, SSR denoise, WGSL/glam и внешние ссылки.
- [GitHub upload](github-upload-constraints.md) — приватный `wwwlo/GraphonEngine`; `master`=`origin/master`=`547f0262`; CI удалён; `Normal test.blend` 89 КБ; `gh` по полному пути.

## Завершённые планы и реализованные темы
- [Mesh blend / DepthFade](mesh-blend-depth-fade-plan.md) — закоммичено `e93b970`, A/B smokes зелёные.
- [Иерархия v2](hierarchy-v2.md) — parent-child и HierarchyOrder `613b92f`.
- [Параллельный encode](parallel-encode-plan.md) — `a4031f3`, default OFF, speedup не доказан.
- [GPU parallelism](gpu-parallelism-analysis.md) — Vulkan async `5cffec5`, default OFF, speedup нет.
- [UI fragments](ui-fragments-topic.md) — `.gui` ссылки и params `ff23d12`.
- [Runtime saves](save-system-topic.md) — `GESAVE_VERSION = 2`, секция `mods`, LOAD-меню и autosave в редакторе.
- [План runtime saves](runtime-saves-plan.md) — архив, актуальное в save-system-topic.
- [Универсальные .gsf](gsf-universal-plan.md) — план закрыт; multi-output reverse WGSL import пока несовместим с repo round-trip.
- [Reflection probes](unity-reflection-probes-plan.md) — план закрыт `36da669`,`5f98972`,`ce9d1ab`.
- [UI Designer 2v](designer-v2-plan.md) — закрыт; продолжение в game-ui-implementation-plan.

## Правила работы
- [Сборка и коммиты](build-and-commit-workflow.md) — debug, свежий exe, полный suite перед коммитом; гейт — локальные скрипты, `--bin graphon_app`.
- [Cargo не на PATH](rust-toolchain-path-quirk.md) — explicit stable toolchain PATH; известные clippy all-targets ошибки.
- [Exit codes](check-exit-codes-not-just-grep.md) — код до pipe, лог в файл, свежие артефакты.
- [CWD/temp tests](test-infra-cwd-and-temp.md) — CWD_LOCK, уникальные temp, AV retries, точные test filters.
- [Живой редактор](running-editor-dirties-meta.md) — проверка process/diff, uid refs, scenedump.
- [CRLF в .gsg](gsg-crlf-autocrlf-trap.md) — LF/eol, канонизация после stash.
- [CRLF в memory](write-tool-crlf-memory-files.md) — после Write снять `\r` перед grep-ссылками.
- [Python NUL trap](python-write-nul-trap.md) — после batch writes проверять первые байты; скрипты в target.
- [Split large files](split-large-file-traps.md) — целые fn+attrs/docs, include depth, состав по именам.
- [PNG без PIL](png-measure-gdi-plus.md) — PowerShell GDI+ и его quoting/Dispose ловушки.
- [Live UI/CUA](live-ui-testing-cua-traps.md) — ограничения synthetic input, фоновые окна, headless guards.
- [egui layout guard](egui-layout-guard-skill.md) — dock+floating, опоры ниже сгиба, рост окна и ppp.
- [egui popup/transform](egui-popup-transform-layer.md) — popup lifecycle, MenuState, screen vs local rects.
- [egui modifiers](egui-modifiers-changed-only.md) — ModifiersChanged, PhysicalKey, Ctrl+wheel=zoom_delta, ScrollArea consumption после content.
- [GPU final image](verify-render-bugs-on-final-image.md) — не debug view; BGL mismatch = тихий fallback.
- [GPU readback](gpu-buffer-readback-debug.md) — staging buffers, cull word 1 = live instances.
- [ETW/tracerpt](etw-tracerpt-parsing-traps.md) — PID/TID bases, Opcode/EventName, payload offsets.
- [Code review после этапа](code-review-after-stage.md) — каждый этап плана закрывать прогоном code-reviewer и фиксом находок.
- [RouterAI/subagents](routerai-subagent-balance.md) — баланс, daily Spend cap и месячный лимит токена; после сбоя проверять файлы.
- [Тёртые follow-up](user-terse-followups.md) — короткие ссылки на контекст разворачивать самостоятельно.
- [Полный фикс](user-proper-fix-over-minimal.md) — признанный дефект чинить полноценно, не band-aid.
- [Жёсткий запрет темы](user-forbidden-topic-hard-stop.md) — «забудь про X» означает не возобновлять.
- [Проверенные утверждения](no-unverified-side-effect-claims.md) — перед kill tasklist, итог по факту.
- [Русский язык](user-language-russian.md) — отвечать по-русски; хоткеи PhysicalKey.
- [Память ZCode](zcode-memory-system-facts.md) — индекс в репо — `memory/PROJECT_MEMORY.md`; авто-сжатия нет, консолидация ручная.
- [Автозагрузка skills](zcode-skill-autoload.md) — нет `autoLoad`; обязательный `Skill` через AGENTS.md, ситуативный через description/when_to_use.
- [Краткость субагентов](subagent-thinking-brevity.md) — в каждом prompt явно указывать «Думай меньше».

## Общие справочные исследования
- [Graph layout](graph-layout-research.md) — Sugiyama/sifting/Delaunay/libavoid, Crossref API.
- [Game UI engines](game-ui-engines-research.md) — UE/Unity/Godot; выбранный retained overlay.
- [HDRP reflections](hdrp-reflections-research.md) — SSR→probes→sky, Hi-Z/VNDF/capture.
- [MT/async в движках](gamedev-mt-async-research.md) — job graphs/fibers/schedulers и точки роста GE.
- [Упаковка X-Ray](xray-packaging-reference.md) — SoC: `gamedata.db*` + loose `gamedata/` + `fsgame.ltx`; моды без перепаковки, но нет манифеста/апдейтера.
- [Тестовые сцены растительности](vegetation-test-scenes.md) — San Miguel, CC0-паки Poly Haven/Quaternius, Bistro-зеркала и лицензии; Draco/meshopt/KTX2 не проверены.
