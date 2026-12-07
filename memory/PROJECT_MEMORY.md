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
- Игровой `World` не знает о GPU; рендер получает `RenderSnapshot`.
- GPU-цикл выполняется в рендер-потоке, Surface создаётся на главном потоке.
- Игровой UI использует только Screen Space – Overlay.

Подробные правила и границы находятся в `AGENTS.md` и профильных файлах `docs/`.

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

## Открытые вопросы

Пока нет.

## Журнал памяти

### 2026-12-05

- Создан `memory/PROJECT_MEMORY.md`.
- Зафиксировано назначение папки `memory/` как долговременной памяти проекта.
- Зафиксирована текущая default-ветка GitHub: `master`.
- Добавлен fullscreen-режим многопроходных материалов (`execution: fullscreen`).

# Индекс памяти GraphonEngine

## Активные темы и открытые задачи
- [Режимы окна](window-modes-topic.md) — 4 режима `59c8892`; открыт ручной smoke.
- [Игра в отдельном окне](play-in-separate-window-plan.md) — in-process план готов, реализация не начата.
- [HDRP reflections analogue](hdrp-reflections-analog-plan.md) — Э1–Э4 `3341134`; Э5: particles и SG glass в planar.
- [Z-prepass](depth-prepass-plan.md) — реализован `dc5b31d`, default ON; хвосты nodepthwrite и SG procedural alpha.
- [Screen GI/SSR late pass](screen-indirect-late-pass-plan.md) — базовый pass `b0d2dc5`; открыты single-target MRT и live UI.
- [Crossing-aware ranking](crossing-aware-ranking-v6.md) — ILS/пинки, perf-аудит arrange; behavior sparse-id/unsorted-wires дефекты.
- [Behavior graphs v2](behavior-graph-v2-topic.md) — сигнатуры, persistent RunGraph, layout/routers; дальше annealing/ILP.
- [ИИ](ai-topic.md) — AI overlay/waypoints и near-plane clipping; веер navmesh устранён на плоских петлях, склоны ждут detail mesh.
- [Рендер-ядро](render-core-topic.md) — форматы, normals/HDR/overlay; Catmull-Rom заменён FSR 1.0; particle depth_fade/late merged; Oren–Nayar, tessellation, LOD.
- [Система частиц](particles-topic.md) — Particle SG 1–6 и quality hashed alpha реализованы uncommitted; world IGN/mip-floor, auto depth/motion, TAA mask, GPU smoke зелёный.
- [CPU/GPU async](async-multithreading-roadmap.md) — belt `d00ec61` default ON; game-UI/designer uploads закрыты uncommitted; остаток CPU scratch.
- [Shader Graph](sg-topic.md) — Branch/glass/water, Particle host, Oren–Nayar+Cook–Torrance `e29343c`; MaterialPass `.gmat` v2 `a3f7305` опубликован, 4 дефекта ревью исправлены, полные suites и GPU A/B зелёные.
- [TAA/postfx](taa-postfx-topic.md) — R8 fog reactive mask; mesh/particle hashed = world IGN + mask bit30 current OR previous; открыт нулевой perspective jitter.
- [Анимация](animation-topic.md) — `.geam` закрыт `437480d`; animator slots, retargeting, NLA/IK хвосты.
- [UI редактора](editor-ui-topic.md) — окно частиц удалено, настройки в «Параметрах» uncommitted; DnD `3dcd700`; footsteps, live drag, hotkeys 2.
- [Импорт/форматы](import-formats-topic.md) — `_walk` и Import/Export `.genav` в `20636f8`; Survarium/blend/smooth normals сверить с git; stale uid и ImportSettings.
- [Мультисцена](multiscene-topic.md) — один World `977d2f1`; чужие selections при смене сцены.
- [Scatter/трава](scatter-grass-topic.md) — staging fix закрыт; следующий shadows stage 4, transient LOD и per-surface materials.
- [GI/PT](gi-pt-topic.md) — APV реализован; proxy fallback теперь BVH+NEE без screen reprojection; открыт дефект RNG `[0,0.5)` в CPU pathtrace.
- [Материалы](materials-topic.md) — активны `.gmat + .gsg/.wgsl`, `.gsm` legacy; MaterialPass `.gmat` v2 `a3f7305` опубликован, base_pass/reorder/ноды/version исправлены и проверены.
- [Контактные тени](../docs/CONTACT_SHADOWS.md) — этапы 1–6: DDA/Hi-Z, sun/point/spot deferred/forward/SSS, независимая история и bilateral resolve; GPU-проверка не подтверждена.
- [VGSF](../docs/SHADOW_DENOISER.md) — stages 1–8: opt-in CSM, point/spot и contact VGSF, motion reprojection, FP32 moments, penumbra-guided à-trous, GPU tile classification/indirect dispatch, hybrid adaptive ray feedback, contact VGSF на физической compute queue, общий local scratch и half/quarter resolution. Async требует GRAPHON_CONTACT_ASYNC=1 и native compute queue; ускорение не гарантировано.
- [Тени](shadows-topic.md) — аудит 2026-12-02: OOB слотов, point depth/clipping, SG split/planar/fog/alpha дефекты; near_pad и free SG codegen.
- [Туман/небо](fog-sky-topic.md) — R8 mask, local tint/8Z, center reprojection/no speed-reset; точный headless A/B зелёный, нужен живой.
- [Отражения](reflections-topic.md) — SSR denoise/temporal/threshold; live/perf и MIN vs MAX Hi-Z pyramid.
- [Терраин](terrain-topic.md) — mesh terrain `2fb2838`; нет splats/scatter, Vertex paint→footsteps реализован uncommitted, smooth_normals.
- [Gameplay/physics/player](gameplay-topic.md) — fixed-step FPS `6d954a6`; footsteps по submesh/Vertex paint реализованы uncommitted, workspace/perf зелёные; нужен live scene sound check, Hull raycast, pak.
- [Perf/железо](open-issues-status.md) — 3 staging пути закрыты; отдельный 1 Гц фриз и новый Brave/video остаток.
- [Игровой UI](game-ui-implementation-plan.md) — overlay only; live/rfd, видеодекодер и улучшения дизайнера.
- [Моды](mod-support-plan.md) — runtime-плеер реализован 2026-12-03 uncommitted: loose `<exe>/mods/<id>/`, overlay, load order, uid merge, startup_scene, save stamps; редактор/экспорт дальше.
- [Сайт GraphonEngine](website-frutiger-aero-topic.md) — статический `website/`; янтарный Frutiger Aero, Acrylic/liquid glass, pointer-блики, reduced fallbacks; хостинг с оплатой в рублях.
- [Постановочные сцены](cinematic-scenes-topic.md) — in-game постановка; `.geseq` и UI-фиксы в `58ca3d5`; открыт запуск `.geseq` из игры/графа; живой smoke не выполнен.
- [Таймлайн-секвенсор .geseq](sequence-timeline-plan.md) — Э1–Э11, композиция и UI-фиксы в `58ca3d5`, push выполнен; 40 panel/127 sequence, serial app 1654 зелёные.
- [Справочники](references-topic.md) — custom GI/SSR, SSR denoise, WGSL/glam и внешние ссылки.
- [GitHub upload](github-upload-constraints.md) — приватный `wwwlo/GraphonEngine`; `master`=`a3f7305`, MaterialPass и два предшествующих коммита опубликованы, игровые `.gmat/.meta` остались локальными; временная `docs/github-readme` удалена; `gh` по полному пути; `Normal test.blend` на 0,22 МБ ниже лимита 100 МиБ.

## Завершённые планы и реализованные темы
- [Mesh blend / DepthFade](mesh-blend-depth-fade-plan.md) — закоммичено `e93b970`, A/B smokes зелёные.
- [Иерархия v2](hierarchy-v2.md) — parent-child и HierarchyOrder `613b92f`.
- [Параллельный encode](parallel-encode-plan.md) — `a4031f3`, default OFF, speedup не доказан.
- [GPU parallelism](gpu-parallelism-analysis.md) — Vulkan async `5cffec5`, default OFF, speedup нет.
- [UI fragments](ui-fragments-topic.md) — `.gui` ссылки и params `ff23d12`.
- [Runtime saves](save-system-topic.md) — Э1–Э4 реализованы; test `.meta` gate `cd0d116`.
- [План runtime saves](runtime-saves-plan.md) — архив, актуальное в save-system-topic.
- [Универсальные .gsf](gsf-universal-plan.md) — план закрыт; GPU fn-material smoke выполнен 2026-12-04; multi-output reverse WGSL import пока несовместим с repo round-trip.
- [Reflection probes](unity-reflection-probes-plan.md) — план закрыт `36da669`,`5f98972`,`ce9d1ab`.
- [UI Designer 2v](designer-v2-plan.md) — закрыт; продолжение в game-ui-implementation-plan.

## Правила работы
- [Сборка и коммиты](build-and-commit-workflow.md) — debug, свежий exe, полный suite перед коммитом; release workspace замерен 42 мин.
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
- [Память ZCode](zcode-memory-system-facts.md) — авто-сжатия memory files нет; ручная консолидация 2026-11-29.
- [Автозагрузка skills](zcode-skill-autoload.md) — нет `autoLoad`; обязательный `Skill` через AGENTS.md, ситуативный через description/when_to_use.
- [Краткость субагентов](subagent-thinking-brevity.md) — в каждом prompt явно указывать «Думай меньше».

## Общие справочные исследования
- [Graph layout](graph-layout-research.md) — Sugiyama/sifting/Delaunay/libavoid, Crossref API.
- [Game UI engines](game-ui-engines-research.md) — UE/Unity/Godot; выбранный retained overlay.
- [HDRP reflections](hdrp-reflections-research.md) — SSR→probes→sky, Hi-Z/VNDF/capture.
- [MT/async в движках](gamedev-mt-async-research.md) — job graphs/fibers/schedulers и точки роста GE.
- [Упаковка X-Ray](xray-packaging-reference.md) — SoC: `gamedata.db*` + loose `gamedata/` + `fsgame.ltx`; моды без перепаковки, но нет манифеста/апдейтера.
- [Тестовые сцены растительности](vegetation-test-scenes.md) — San Miguel, CC0-паки Poly Haven/Quaternius, Bistro-зеркала и лицензии; Draco/meshopt/KTX2 не проверены.

- [VGSF](../docs/SHADOW_DENOISER.md) — этапы 9–10: настройки, пресеты, 9 CSM debug modes, 5 поздних SG nodes, GPU timing и тестовый сценарий validate_vgsf.ps1; результаты проверять по логам.
