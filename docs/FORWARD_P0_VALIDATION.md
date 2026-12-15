# Forward Rendering P0 — матрица реализации и проверок

Обновлено: **14.12.2026**. Статус: **Sorted Transparency / Weighted Blended OIT работают в Debug GPU smoke, полная аппаратная и производственная приёмка ещё не выполнена**. Тесты, Vulkan GPU A/B и открытые ограничения приведены в §5; результаты до фиксации коммита относятся к рабочей копии `master`.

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
| 2 — Forward Transparent | Единый global back-to-front stream для смешанных Alpha/Additive/Replace, Weighted Blended OIT для чистых Alpha/Additive, отдельный HDR + weighted MV resolve | GPU A/B перекрывающихся слоёв и multilayer physical refraction; аппаратная приёмка текущего кода |
| 3 — Shader Graph | Same-vertex для Glass Depth/Color, Naga-контракт проверки .gsg, инспекция stage/resources, тестовая матрица PBR/SG | Неполная GPU матрица Skinned/Morph/Cloth/Tearing/Tessellation/Shadow/MV; не доказан alpha-depth parity |
| 4 — Hazards | Статическая `Topology::concurrent_hazards`: RAW/WAR/WAW; тесты SameFrame и `FrameSchedule::canonical` для независимых AO/graphics; skip guards | Реальный barrier/ownership overlap, PrevFrame ping-pong и subresource alias, GPU validation и queue waits |
| 5 — Интеграция | Комплексная сцена, GSG Alpha/Additive, golden-check, Debug smoke двух режимов | Остались полный workspace test, реальное GPU A/B в движении, визуальная приёмка эталонов и профилирование |

## 3. Сцена

`assets/scenes/forward_p0_integration.ges`: пол и Deferred opaque, Forward metal, rough, emissive GI/SSR-источник, Forward hashed-alpha, перекрывающиеся dielectric refraction тела, SG Glass Replace, SG Glass Alpha и SG Glass Additive. Графы: `assets/shader_graphs/forward_p0_alpha.gsg` и `forward_p0_additive.gsg`.

Сцена дополнена skinned fox с клипом `Run`, прозрачным tessellated glass, Glass Shader Graph water с вершинным смещением и тремя типами частиц (Alpha/Additive/Distortion), заимствованными из существующих работающих .ges без новых asset-путей. Однако GPU deformable/cloth tearing и все виды multipass требуют отдельных smoke-сцен; одна сцена всё ещё не покрывает абсолютно все варианты.

## 4. Воспроизводимая проверка

Запуск **через Desktop Commander**, на доступном существующем рабочем каталоге `GraphonEngine`, в ветке `master`, после штатного обновления локального HEAD. Скрипт НЕ создаёт worktree, не переключает ветку, не делает checkout/pull/reset, отклоняет незакоммиченные tracked изменения и фиксирует точный SHA.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/forward_p0_validate.ps1 -Jobs 16
```

Команды внутри (только Debug): `cargo fmt --all -- --check`; `cargo build --locked --workspace --jobs 16`; `cargo test --locked --workspace --jobs 16`; GPU `ssr_temporal_smoke`, `gi_accum_smoke` (матрица `GRAPHON_GI_MATRIX=1`), `async_compute_smoke` (one queue и native Vulkan `GRAPHON_ASYNC_COMPUTE=1`), `screen_indirect_smoke`, `tess_smoke`, `simulation_mesh_lod_gpu_smoke`, `nla_smoke`, `hashed_alpha_smoke`, `sg_two_sided_smoke`, `cloth_two_sided_smoke`, `material_pass_smoke`, `depth_fade_smoke` и `vfx_smoke` (также `GRAPHON_PARTICLE_SG=2`); затем `screenshot` с `GRAPHON_VIEWS=0,2,4,5,6,9,47` и тремя A/B вариантами Glass/GlassDepth. Любой ненулевой exit code — отказ приёмки.

A/B инварианты: Glass On/Off **должны** различаться в Final, GlassDepth On/Off — в Depth, а opaque `LightBuffer` **не должен** зависеть от Glass toggle. Скрипт вычисляет sampled-pixel differences, исключает устаревшие снимки и сохраняет stderr/stdout, SHA и PNG в `artifacts/forward_p0_validation/<run_id>/`.

Необязательный ключ `-GoldenDir путь` проверяет против *заранее утверждённого* эталонного набора PNG с порогом mean-RGB-difference 2.0. Эталоны не создаются автоматически. A/B-взаимодействия не заменяют просмотр оригинальных изображений человеком и тестирование динамической камеры.

## 5. Отчёт и блокирующие пункты

**Частичная приёмка OIT (14.12.2026, текущий рабочий diff `master`):** `cargo check -p graphon_render` и `cargo fmt --all -- --check` завершились с кодом 0. `cargo test -p graphon_render --lib`: 974 passed, 0 failed, 11 ignored (включая регрессионный тест HDR-захвата); `cargo build --locked --workspace --jobs 16` и полный `cargo test --locked --workspace --jobs 16` завершились с кодом 0 после обновления устаревшего FP16 ABI-теста `graphon_deform`. Headless `screenshot` на Vulkan прошёл с кодом 0 на `forward_p0_integration.ges` и на отдельно выделенной сцене из нод 1, 2, 101, 106, 107 (`artifacts/forward_oit_alpha_only.ges`, только Alpha/Additive SG). OIT On/Off — оба с кодом 0, контроль Off/Off повторился побайтно. В выборке с шагом 8 пикселей после исправления HDR-копирования (`scene_color_copy_pipeline`: `fs_blit_linear`, не swapchain `fs_blit`) изменилось 1105 пикселей, а в контрольном углу 160×160 — 0. До исправления изменялось 14190 пикселей, включая фон. Файлы текущего прогона: `artifacts/forward_oit_on_fixed.png`, `forward_oit_off_fixed.png`, логи `forward_oit_fixed_*.log`. Полный workspace/GPU A/B, визуальная оценка динамических кадров, D3D12 и перформанс-метрики всё ещё не завершены; **production P0=PASS не заявляется**.

Дополнительные критерии: Vulkan/D3D12 validation без ошибок, нет неинициализированных ресурсов или двойного GI, реальная GPU-производительность и VRAM с одинаковыми сценами/драйверами/масштабами, визуальное отсутствие шлейфов и ошибочной прозрачной глубины; целевой бюджет 60 FPS = 16,67 мс, **не измеренный результат**.

## 6. Отдельная сцена Weighted Blended OIT

**Ассет:** assets/scenes/weighted_blended_oit_test.ges (42 mesh-ноды, из них 15 прозрачных). Открывается через Content Browser. Исходный ракурс камеры со стороны +X: orbit_radius=13, height=3.8, target=[0,1.2,0].

Три расположенных рядом тестовых стенда:
- **ALPHA ONLY:** пять разноцветных перекрывающихся слоёв (Red/Green/Blue/Cyan) с разной глубиной, геометрией перекрытия и opacity.
- **ALPHA + ADDITIVE:** чередующиеся Alpha и Additive поверхности для проверки совместного накопления.
- **ADDITIVE ONLY:** четыре пересекающихся оранжево-фиолетовых Additive-слоя.

Каждый стенд содержит контрастные непрозрачные квадраты и сплошной передний окклюдер. Все прозрачные материалы — Shader Graph kind: glass с render_state.blend: alpha/additive; здесь нет Replace, refraction или transmission, переключающих кадр на глобальную сортировку. Новые цветовые тестовые графы находятся рядом с forward_p0_* в assets/shader_graphs/weighted_oit_*.gsg.

Для воспроизводимого headless-снимка (только Debug, из корня репозитория):

~~~powershell
$env:GRAPHON_SCENE = 'assets/scenes/weighted_blended_oit_test.ges'
$env:GRAPHON_VIEWS = '0'
$env:GRAPHON_TIME = '0'
$env:GRAPHON_WARMUP = '1'
$env:GRAPHON_TAA = '0'
$env:GRAPHON_GLASS = '1'
.\target\debug\screenshot.exe
Copy-Item artifacts\phase1_final.png artifacts\weighted_oit_on.png
$env:GRAPHON_GLASS = '0'
.\target\debug\screenshot.exe
Copy-Item artifacts\phase1_final.png artifacts\weighted_oit_off.png
~~~

**Первичная GPU-проверка 14.12.2026:** оба запуска завершились с кодом 0, ошибок валидации GPU/загрузки Shader Graph не было. При сравнении снимков OIT On/Off с шагом дискретизации 8 пикселей изменились **1012 из 14400** контрольных пикселей; пиксели вне стендов совпали. При переупорядочивании всех 15 прозрачных нод с изменением их ID изображение отличалось в **13 из 14400** контрольных пикселей (порог разности RGB >= 12); это диагностическая проверка приближённой независимости от порядка, а не утверждение о побитовом тождестве. Дополнительно проверен исходный орбитальный ракурс редактора. Логи и тестовые PNG локально в artifacts/weighted_oit_* (не входят в Git).


## 7. Transparency Mode (Auto / Weighted OIT / Sorted)

Настройка редактора: главное окно «GraphonEngine» -> секция «Прозрачность» -> **Transparency Mode**.

Политика задаётся явно через enum graphon_render::snapshot::TransparencyMode, сохраняется как render.transparency_mode в %APPDATA%/graphon/editor_settings.yaml, восстанавливается после смены сцены и передаётся по цепочке World -> SceneSnapshot -> renderer_encode. Значение по умолчанию (auto) сохраняет прежнюю авто-логику.

| Настройка | Поведение |
|---|---|
| auto | Weighted Blended OIT, если *все* прозрачные draw-варианты имеют совместимые Alpha/Additive-пайплайны; иначе Global Back-to-Front Sorted. |
| weighted_oit | Предпочитать OIT, но при Replace/Refraction, неготовом пайплайне или некорректном Shader Graph безопасно переходить на Sorted всего прозрачного потока (иначе стекло исчезнет). |
| sorted | Всегда Global Back-to-Front Sorted для прозрачного потока, даже когда материалы совместимы с OIT. |

Принудительный Weighted OIT **не** поддерживает Replace/Refraction: при таких материалах результат может быть равен Sorted. Настройка применяется сразу, без перезапуска, и **не является** настройкой непрозрачного Forward/Deferred-пути. Она также **не** меняет флаг glass_enabled: отключение стекла — отдельное действие.

Headless CLI для сравнения без изменения пользовательского YAML:

~~~powershell
$env:GRAPHON_SCENE = 'assets/scenes/weighted_blended_oit_test.ges'
$env:GRAPHON_VIEWS = '0'
$env:GRAPHON_TIME = '0'
$env:GRAPHON_TAA = '0'
$env:GRAPHON_GLASS = '1'
$env:GRAPHON_TRANSPARENCY_MODE = 'weighted_oit' # auto | weighted_oit | sorted
.	arget\debug\screenshot.exe
~~~

**Debug Vulkan A/B, 14.12.2026:** на weighted_blended_oit_test.ges Auto и Weighted OIT выдали идентичные SHA-256 PNG. Weighted OIT против Sorted изменил **505 пикселей** контрольной сетки с шагом 8 пикселей (порог суммарной разности RGB >= 12). На forward_p0_integration.ges с Refraction принудительные Weighted OIT и Sorted выдали одинаковые SHA-256 PNG (проверен fallback). Все пять GPU-запусков выполнились без ошибок wgpu validation и загрузчика Shader Graph. Файлы результатов и логов — локальные artifacts/transparency_*.png и artifacts/transparency_*.err.log (не коммитятся).

## 8. Layered Refraction — реализация 15.12.2026

В `master` добавлен реальный draw в `forward_refraction`: последовательные глобально отсортированные Alpha/Additive/Replace слои; копирование `transparency_color → scene_color` и обновление mip-цепочки перед каждым следующим рефракционным слоем; объединение соседних не зависящих от scene-color draw. Чистый Weighted OIT не выполняет дополнительных копий. Слой, выполняемый первым, использует исходный HDR-снимок из `forward_scene_color_pyramid`.

Рефракционные ноды Shader Graph (включая вызовы функций и дефолтный `GlassOutput`) автоматически переводят несовместимые с OIT материалы в Sorted. При промахе screen-depth ray march преломлённый луч может сэмплировать короткую проекцию из уже скомпозированного HDR; для вышедшего за экран луча сохраняется environment fallback.

Проверки исходников: тесты группировки sorted-сегментов, обнаружения экранных зависимостей SG, контракта ресурсов Render Graph, обновлённый WGSL golden. **Сборка, CPU-тесты и Vulkan/D3D12 GPU A/B этой конкретной ревизии не подтверждены**: Remote Desktop Commander был offline при внесении изменений. Предыдущие результаты из §5–7 не являются проверкой нового пути.

Приёмочные сцены: `assets/scenes/forward_p0_integration.ges` (обычная PBR рефракция и Shader Graph) и `assets/scenes/weighted_blended_oit_test.ges` (регрессия OIT). Проверить перекрытие двух и более стеклянных поверхностей на фоне opaque/sky, режимы `auto`, `weighted_oit`, `sorted`, различие заднего и переднего слоя, GPU validation, частоту кадров, стоимость `scene_color` mip rebuild и temporal-стабильность при движении камеры.
