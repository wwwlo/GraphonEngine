---
name: sg-topic
description: Shader Graph GE — действующие возможности, вода/стекло, важные
  ограничения и открытые задачи
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Shader Graph

Сжато 2026-11-29. Подробный журнал старых этапов — в `memory-backup-2026-11-29-pre-compress.zip`.

## Текущее состояние и правила
- Runtime `Branch` закоммичен `5cffec5`: lazy regions, scopes, вложенность с `Repeat`, UI/YAML round-trip и собственный консервативный uniformity validator. Non-uniform condition запрещает exclusive implicit `textureSample`, derivatives и зависимые ноды; `Lod/Grad/Load` разрешены. GPU branch не гарантирует ускорение.
- `.gsg/.gsf` остаются основным форматом. Удаление WGSL-storage отменено пользователем 2026-10-06 — не предлагать повторно.
- Канон `.gsg`: сортировка edges по `(to_node,to_port,from_node,from_port)`, params по имени; `render_state` в конце. LF обязателен, см. [[gsg-crlf-autocrlf-trap]]. Проверки: `wgsl_shaders_parse`, `repo_examples_validate`, `round_trip_all_repo_gsg_assets`.
- Reverse WGSL import строится поверх expr-веток codegen; `#import` ограничен `common/objects/proxies`. Raw-WGSL node не нужна по решению пользователя: невыразимое — ошибка с номером строки.
- Custom Lighting: spot attenuation и point shadows добавлены волной SG12-v3; конвенция `dir_kind.xyz` — направление fragment→light, pitch +90 вниз. Fragment sampler budget был 16/16: point-shadow depth сравнивается вручную через `material_sampler`, новый comparison sampler не добавлять без перераскладки.
- 2026-12-04 ЗАКОММИЧЕНО `e29343c` (6 файлов): `assets/shader_graphs/functions/oren_nayar_cook_torrance.gsf`, одноимённые Surface `.gsg` и `.gmat` + `.meta`. Oren–Nayar + Cook–Torrance (GGX/Smith/Schlick) только обычными нодами, без CustomExpr; один output `contrib = diffuse + specular` (оба с `N·L`), sun + Repeat point/spot + hemispheric ambient, `custom_lighting=2`. Полный `cargo test` и GPU `custom_lighting_smoke` зелёные; готовый `.gmat` проверен на контрольной сфере, кадры/лог — `artifacts/oren_nayar_cook_torrance_*`. Для legacy smoke в изолированной target-копии point accumulator умножался на π ради старых порогов Lambert; в committed-ассете компенсации НЕТ. SSR добавляется поверх ручного specular.
- **Repeat scope:** любой узел-предок тела попадает в region; если он также читается снаружи, будет `LoopBodyLeak`. Для BRDF в цикле нельзя просто переиспользовать внешние `Normal/WorldPos/ViewDirection/albedo`: дублировать входы в теле. Автоhoist работает для источников `count/init/cont`, поэтому предложение reviewer «подать общий albedo и удалить дубли» невалидно.
- Критический shadow fix 2026-12-02 (закоммичено): `ShadowAtten` использует `csm_splits.w` для четвёртого split и клампит UV в свой tile; point SG пишет точную дистанцию через отдельный `fs_sg_point_shadow`/`@frag_depth`, а общий alpha-cutout helper сохраняет единственный блок кодогена. Golden `surface_custom_lighting.wgsl` и `sg_shadow_min.wgsl` обновлены точечно; подробности и проверки — [[shadows-topic]].
- Glass поддерживает vertex stage, alpha output, ScreenProbe settings и `DepthFade` (`e93b970`). Импорт-матчер `DepthFade` не сделан. Для WGSL sampling соблюдать uniformity; `textureLoad` depth mip 0 безусловный.
- При пустом SG-холсте проверить свежесть exe: старый редактор молча оставлял пустой холст при ошибке десериализации новых нод. `cargo test` app exe не пересобирает.
- Spawn-menu/snarl исправлены GE-патчем: popup render нельзя гейтить hover-предикатом, `node_rects` должны быть экранными. Подробности в [[egui-popup-transform-layer]] и [[build-and-commit-workflow]].
- `tex_out` CSE отсутствует: повторные output pins могут повторять texture samples.
- Подтверждённый order/parallel-dependent флейк 2026-12-03:
  `shader_graph_panel::tests::arrange_undo_redo_refreshes_graph_and_function`
  дважды упал в полном параллельном `graphon_app --lib` (undo вернул исходные
  позиции вместо arranged), но прошёл изолированно; полный прогон с
  `--test-threads=1` зелёный (1505/8 ignored). Это unrelated к navmesh/AI,
  не считать признаком их регресса и не выдавать параллельный suite за чистый.

## Границы видов материалов (аудит 2026-12-04)
- `SurfaceOutput` v3: 12 портов — base color/roughness/metallic/emissive/normal/custom_lighting/alpha, `subsurface_weight/color/radius/thickness` и `custom_diffuse`; 7-й MRT `sss_profile: vec4u`. `SG_VERSION = 3`, миграция v2→v3 копирует `translucency` → `subsurface_weight`; Custom Diffuse — отдельный порт, не Emissive, и SSS-диффузия не применяется при `custom_lighting=1/2`. `docs/SHADER_GRAPH.md` §8b ошибочно говорит «6 MRT», `docs/ASSETS.md` — `SG_VERSION = 2`; оба расходятся с кодом. Отдельных GBuffer-каналов clearcoat/anisotropy/specular F0/настраиваемого sheen/AO нет. Skin/hair/eye/clearcoat/SSS можно аппроксимировать через `custom_lighting`, но полная интеграция специализированной модели с deferred GI/SSR/PT требует доработки движка; не называть их абсолютно невозможными визуально.
- Vertex chain Surface/Glass смещает только существующие position/normal/tangent. Граф не создаёт топологию и не управляет тесселяцией: factor/height/scale остаются настройками материала. В vertex-стадии текстуры только с явным LOD.
- Нет специализированных классов Terrain/Hair/Skin/Eye/RT, но `SgKind` включает `Volume`, `Decal`, `Sky`, `Free`; FunctionCall кросс-классовый (surface/glass/post/compute/sky). Decal — `.gdm.shader` с Decal Output (Base Color/Opacity/Normal/Strength/Roughness/Metallic/Angle Fade/Depth Fade), `textureSampleGrad` с повторным вычислением графа, фолбэк на градиент проектора; нет AO, Emissive, displacement и отдельных motion vectors, производные UV приближённые, некомпилируемый граф откатывается к фиксированному материалу. Volume host — `shaders/volume_graph.wgsl` (локальный raymarch, 3D-атлас): нода `kind: fog_volume` с `shader`, `texture`, `atlas`, `steps`, `shadow_steps`, `shadow_distance`, формы sphere/box; self-shadowing переиспользует CSM и локальные огни. Terrain — обычные mesh-тайлы, поэтому Surface-граф и splatting возможны, специальных terrain-нод нет.
- RT исполняет SG vertex displacement и ray-hit интерпретатор (base color, roughness, metal, emissive, alpha, normal, custom lighting, custom diffuse): до 512 инструкций на выход, 32 живых регистра, глубина 256; не поддержаны SSS-порты, CustomExpr/raw, screen-ноды и паритет MaterialPass. Произвольные storage/3D-ресурсы, MSAA и свободный render graph одним материалом по-прежнему недоступны; реализованный MaterialPass даёт ограниченный pass-list/MRT/stencil, см. ниже. Glass depth write фиксирован OFF. Raw `.wgsl` расширяет вычисления и vertex/fragment-код, но не снимает ограничения PT.

## MaterialPass / многопроходные материалы (2026-12-05, `a3f7305`)
- `.gmat` v2 (`base_pass`, `targets`, `passes`), `SgKind::MaterialPass`, `material-pass-output` и `pass-target-read`; MRT, custom D2 color/depth-stencil targets, blend/write mask, depth compare/write/output, stencil, reads через group(2), `after` + автоматические зависимости. `execution: geometry|fullscreen`: fullscreen — один треугольник на активный material/pass, тот же MRT/reads/DAG; inspector переключает режим. Три фиксированные стадии: `material_passes_pre_light`, `post_light`, `post_fog`. Только главная камера; pass-only инстанс отсутствует в planar/probe/PT. Raw `.wgsl` v1 — geometry-only, ровно один vec4 color без reads/MRT. Продвинутые targets/MRT/reads настраиваются YAML. Основная спецификация — `docs/MATERIAL_PASSES.md`.
- Все 4 дефекта ревью исправлены. `base_pass:false` исключает indirect и sectioned CPU-дро, базовые/planar-тени, GI/PT-прокси и лишний Z-prepass. Scheduler использует актуальный snapshot ordinal, обновляемый даже у тёплого variant cache, поэтому ↑/↓ не зависит от старых variant indices. `.gmat` v1 нормализуется до `version:2` в `from_gmat_str` и `to_gmat_string`.
- MaterialPass получил общий `point_lights` frame-binding. Неявные screen-stack ноды `SceneColor`, `SceneDepth`, `TextureLoad`, `SampleTextureLevel`, `TextureDimensions` запрещены и скрыты из палитры: вместо них `reads` + `pass-target-read`. Дополнительно исправлен двойной coerce уже приведённого vec4-входа выходного пина и scalar→`r32uint` через `.x`; тесты покрывают vec3 point-light и scalar uint WGSL.
- Базовая проверка реализации `a3f7305`: render 807 passed/4 ignored, app serial 1660 passed/8 ignored, clippy exit 0 (существующие warnings), fmt/diff-check чистые. После fullscreen-расширения smoke переведён на geometry writer → fullscreen reader; фактический прогон этой новой ветки фиксировать отдельно после локальной debug-сборки. A/B `base_pass:false` остаётся в smoke. Фактическое stencil-отсечение отдельным image-test пока не проверено.

## Particle host (2026-12-01, этапы 1–6 закоммичено `943c25edf`)
- `SgKind::Particle` назначается через `.gmat` в particle-ноде, не через legacy `.gsm` и не Surface pipeline. `Particle Output` сохраняет `color=0`, `alpha=1`, затем append-only `normal`, `lighting`, `distortion`, `coverage`; старые связи не сдвигаются.
- Входы: Particle Color/Lifetime/UV/Flow/World Normal, UV/Time, Screen Position, Sun/Ambient, math, baked/param textures и DepthFade. Flow даёт две управляемые atlas-safe фазы + blend. Неподключённые lighting/distortion следуют итоговой normal; coverage умножается на soft-depth.
- Object/mesh, Scene Color, point-light/probe-ноды, vertex stage и raw particle WGSL запрещены. В shadow-редукции разрешена только alpha-цепочка; `Screen Position` использует отдельный varying позиции основной камеры, а Particle `DepthFade` — main-camera `g_depth` из `bgl_particles` b2. Для DepthFade current-frame depth готовится до теней.
- `ensure_particle_variants` собирает color, Distortion, depth/merged-depth, motion, hashed и CSM/point-shadow pipelines. Color и Distortion используют sorted runs + per-system SG dynamic offsets. Opt-in флаги `depth_write/cast_shadows/motion_vectors` default OFF; подробности — [[particles-topic]], [[shadows-topic]] и `docs/ASSETS.md`.
- NODE_MENU/палитра и blackboard поддерживают новые ноды; inspector имеет `.gmat` picker, диагностику и renderer-флаги. `GRAPHON_PARTICLE_SG=1` — базовый smoke, `=2` — extended. Далее Random/Custom и Scene Color/probe-расширения при явной потребности.
- Particle extract переносит из `.gmat` только shader, texture/normal layers и SG params; общие `alpha_hashed`, `alpha_cutoff`, `fade_distance` материала игнорируются. Реализован отдельный `ParticleParams.alpha_hashed` (2026-12-04, закоммичено `943c25edf`): общий mesh world hash/mip-floor, бинарное покрытие, автоматические depth+motion, mask bit30 и dedicated SG hashed pipeline. `GRAPHON_PARTICLE_HASHED=1 GRAPHON_PARTICLE_SG=1` прогоняет полный SG hashed smoke.

## Вода / refraction
- `water.gsg` собран нодами: волны, ScreenProbe refraction/reflection, Fresnel, alpha blend; позднее добавлен one-tap screen distort (`3404c60`) с `distort_mix=0.5`, `distort_strength=0.05`. Ассет пользователя не менять без запроса.
- One-tap вариант уже реализован существующими нодами; отдельная нода `ScreenDistort` не начата и нужна только при возврате к задаче. Новых sampler bindings в glass/geometry не добавлять без проверки бюджета.
- Открыто: живой редактор — картинка/FPS `water.gsg`, ручки distort; нормал-карты со scroll, foam/edge-fade и объёмный цвет по глубине не доведены до Godot-образца. `DepthFade` в `water.gsg` специально не в wired.

## Прочие открытые хвосты (актуальность сверять перед работой)
- SG close guard: ручной smoke крестика; смена ассета при dirty без guard.
- SG20: fn calls в surface, custom uniforms на surface, inspector `GraphOwned.values`, полный import рукописного `fs_gbuffer`.
- SG25: переписать `gtao_graph` на Loop с registers, nested loops, gsgdump demo.
- UX: minimap/copy между графами/align/distribute/drag-edge-on-empty-canvas.
- Unlit: render-state cull/ZWrite в variant hash, alpha blend.
- SG43–45: importer matchers, CPU preview, texture input у `NormalFromHeight`; height slot в `Object.params3` отсутствует.
- SG14: GUI smoke WGSL import и «открыть .wgsl как текст».
- `LocalPosition` в `sg_shadow.wgsl`; визуальный зазор output label SG46.
- Бэклог: i64/u64/f16/inverse ограничены naga; Selection→EntitySlot, generic PanelState, UiPrefs→WindowId.

## Обновление 2026-12-18
- Light nodes: `Contact Shadow Attenuation` — world pos + light index (−1 — солнце), выход 0..1; в раннем G-buffer, shadow caster и capture = 1. `Shadow Attenuation` — полная CSM-видимость (PCF 2×2 / 12 выборок, учёт `csm_splits.w`).
- Directional SH GI: ноды Sample Directional GI, GI Dominant Direction, GI Directionality, GI Confidence, Sample APV GI; E — физический HDR без albedo и деления на π; экранные ноды работают только в late `custom_indirect`, в forward/transparent и early/shadow дают 0. Выбор режима GI в UI — этап 9, пока env `GRAPHON_GI_DIRECTIONAL_SH`.
- Blue noise: `BlueNoiseScreen`/`BlueNoisePosition`; `DitherCoverage` только в Post, swizzle x/y/z/w = coverage/binary/variance/count, без гида (1,1,0,0).
- Прозрачность поверхностей: resolved-материал (включая per-section) задаёт тип независимо от legacy mesh-флага; inline-секция — свой флаг; удаление материала возвращает inline-тип.
- Открыто дополнительно: reverse WGSL multi-output FunctionCall и `let sg{id}_c = sg_fn_*`; matcher `DepthFade`; отдельного дока по Volume-материалам нет; SG20 custom uniforms/`GraphOwned.values`/полный импорт `fs_gbuffer`; SG43–45 matchers, CPU preview и текстура у NormalFromHeight; SG25 — переписать `gtao_graph`; UX minimap/copy/align; SG14 GUI-импорт raw.
