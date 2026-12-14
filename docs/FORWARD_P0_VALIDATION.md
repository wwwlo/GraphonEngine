# Forward Rendering P0 — матрица реализации и проверок

Обновлено: **14.12.2026**. Статус: **код опубликован, полная аппаратная приёмка НЕ выполнена**. Подтверждена проверка структуры удалённого Git; нет результатов сборки и GPU-кадров именно с новыми P0-коммитами.

## 1. Контракт ресурсов

| Этап | Ресурс | Владелец и содержимое |
|---|---|---|
| Opaque | `rt.depth` | `depth_prepass` / `gbuffer`, GBuffer-паритет; AO, SSR, GI, glass probe используют только его |
| Transparent | `rt.depth_transparent` | `glass_depth` с clear=1, после `particles` — cutout глубина прозрачных |
| Particle color | `rt.particle_depth_test` | Копия opaque в начале particle-color; depth-write частиц не меняет `rt.depth` |
| Composite | `rt.depth_merged` | `composite_depth.wgsl` = min(opaque, transparent), поздний resolve после cutout частиц |
| Scene capture | `rt.scene_color` + мипы | HDR grab до прозрачности, ни один glass draw не пишет в источник |
| Transparent HDR | `rt.transparency_color` | Сначала immutable background copy, далее SG Alpha/Additive и затем Refraction/Replace; результат fullscreen передаётся в `fogged` |
| Temporal | `rt.velocity` | Прозрачный deformable weighted resolve строго после color resolve и до TAA |

Расположение: `glass_depth → composite_depth → depth_pyramid → SSR/GI → particles → composite_depth_late → volumetric_fog → forward_scene_color_pyramid → forward_transparent → forward_refraction → forward_transparency_resolve → TAA`. Между этапами выполняются и другие существующие проходы; это относительный порядок ключевых зависимостей.

## 2. P0 acceptance matrix

| P0 | Сделано в коде | Что ещё необходимо доказать |
|---|---|---|
| 1 — Transparent Depth | Три разных D32F, fullscreen min-resolve, поздняя глубина частиц | Alpha-discard SG, корректность всех depth readers и отсутствие stale pixels при GPU-исполнении |
| 2 — Forward Transparent | Разделены alpha/additive, refraction и отдельный HDR + weighted MV resolve | Правильное перекрытие смешанных Alpha/Replace слоёв; глобальный GPU-sort/OIT и multilayer refraction |
| 3 — Shader Graph | Same-vertex для Glass Depth/Color, Naga-контракт проверки .gsg, инспекция stage/resources, тестовая матрица PBR/SG | Неполная GPU матрица Skinned/Morph/Cloth/Tearing/Tessellation/Shadow/MV; не доказан alpha-depth parity |
| 4 — Hazards | Статическая `Topology::concurrent_hazards`: RAW/WAR/WAW; тесты SameFrame и `FrameSchedule::canonical` для независимых AO/graphics; skip guards | Реальный barrier/ownership overlap, PrevFrame ping-pong и subresource alias, GPU validation и queue waits |
| 5 — Интеграция | Комплексная сцена, GSG Alpha/Additive, тесты, PowerShell-валидатор, A/B-кадры и golden-check | **Не запускалось**: fmt, Debug/Release, все тесты, GPU A/B, визуальная проверка эталонов |

## 3. Сцена

`assets/scenes/forward_p0_integration.ges`: пол и Deferred opaque, Forward metal, rough, emissive GI/SSR-источник, Forward hashed-alpha, перекрывающиеся dielectric refraction тела, SG Glass Replace, SG Glass Alpha и SG Glass Additive. Графы: `assets/shader_graphs/forward_p0_alpha.gsg` и `forward_p0_additive.gsg`.

Сцена дополнена skinned fox с клипом `Run`, прозрачным tessellated glass, Glass Shader Graph water с вершинным смещением и тремя типами частиц (Alpha/Additive/Distortion), заимствованными из существующих работающих .ges без новых asset-путей. Однако GPU deformable/cloth tearing и все виды multipass требуют отдельных smoke-сцен; одна сцена всё ещё не покрывает абсолютно все варианты.

## 4. Воспроизводимая проверка

Запуск **через Desktop Commander**, на доступном существующем рабочем каталоге `GraphonEngine`, в ветке `master`, после штатного обновления локального HEAD. Скрипт НЕ создаёт worktree, не переключает ветку, не делает checkout/pull/reset, отклоняет незакоммиченные tracked изменения и фиксирует точный SHA.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/forward_p0_validate.ps1 -Jobs 16
```

Команды внутри: `cargo fmt --all -- --check`; `cargo build --locked --workspace --jobs 16`; `cargo build --locked --release --workspace --jobs 16`; `cargo test --locked --workspace --jobs 16`; `cargo test --locked --release --workspace --jobs 16`; GPU `ssr_temporal_smoke`, `gi_accum_smoke` (матрица `GRAPHON_GI_MATRIX=1`), `async_compute_smoke` (one queue и native Vulkan `GRAPHON_ASYNC_COMPUTE=1`), `screen_indirect_smoke`, `tess_smoke`, `simulation_mesh_lod_gpu_smoke`, `nla_smoke`, `hashed_alpha_smoke`, `sg_two_sided_smoke`, `cloth_two_sided_smoke`, `material_pass_smoke`, `depth_fade_smoke` и `vfx_smoke` (также `GRAPHON_PARTICLE_SG=2`); затем `screenshot` с `GRAPHON_VIEWS=0,2,4,5,6,9,47` и тремя A/B вариантами Glass/GlassDepth. Любой ненулевой exit code — отказ приёмки.

A/B инварианты: Glass On/Off **должны** различаться в Final, GlassDepth On/Off — в Depth, а opaque `LightBuffer` **не должен** зависеть от Glass toggle. Скрипт вычисляет sampled-pixel differences, исключает устаревшие снимки и сохраняет stderr/stdout, SHA и PNG в `artifacts/forward_p0_validation/<run_id>/`.

Необязательный ключ `-GoldenDir путь` проверяет против *заранее утверждённого* эталонного набора PNG с порогом mean-RGB-difference 2.0. Эталоны не создаются автоматически. A/B-взаимодействия не заменяют просмотр оригинальных изображений человеком и тестирование динамической камеры.

## 5. Отчёт и блокирующие пункты

**Отчёт ещё пуст по аппаратным результатам.** Предыдущие пользовательские логи `master_2026-12-14_13-29-21-063_debug.log` и `master_2026-12-14_13-40-13-528_debug.log` подтверждали успешную Debug-сборку **предшествующего кода**, без зафиксированного SHA P0. В этой задаче через Desktop Commander выполнить новую сборку, тесты и аппаратную GPU A/B было невозможно из-за месячного лимита. Нельзя писать `P0=PASS` до новых успешных логов.

Дополнительные критерии: Vulkan/D3D12 validation без ошибок, нет неинициализированных ресурсов или двойного GI, реальная GPU-производительность и VRAM с одинаковыми сценами/драйверами/масштабами, визуальное отсутствие шлейфов и ошибочной прозрачной глубины; целевой бюджет 60 FPS = 16,67 мс, **не измеренный результат**.
