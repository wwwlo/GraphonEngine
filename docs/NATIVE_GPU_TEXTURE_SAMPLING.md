# Native GPU Texture Sampling — Material / Post / Sky

**GraphonEngine / master · 18.12.2026**

## Схема

`TextureLibrary` хранит логические ID и поколения ассетов. `PhysicalTexturePools` размещает поддерживаемые native/compressed mip chains **и обычные полные RGBA8 mip-цепочки** по роли, формату, разрешению и числу mip-уровней. Общая `GpuTextureDescriptorTable` сопоставляет логические ID с native pool + physical layer либо с *компактным* fallback RGBA layer.

```text
TextureId + generation
    → PhysicalTexturePools
    → GpuTextureDescriptorTable
    → Material Graph [group 0] / Post+Sky Graph [group 1]
    → WGSL native_sample / native_sample_level / native_sample_grad
    → native GPU texture view; fallback only when no usable native descriptor
```

Стабильный логический ID не является физическим индексом fallback. Упаковка пропускает native-резидентов, поэтому RGBA fallback больше не копирует BC-данные. Нативная адресация Material/Post/Sky работает через фиксированные четыре color и четыре data pool views в соответствующей группе даже без `TEXTURE_BINDING_ARRAY`. Опциональная глобальная bindless-группа остаётся доступной на совместимых устройствах. Порог `max_sampled_textures_per_shader_stage >= 48` ограничивает включение полного фиксированного native пути.

Нативные дескрипторы подключены к `bgl_frame`, теневому layout и `bgl_sg_post`; повторное создание post bind groups происходит только при замене view/layout. При смене native↔fallback выполняется повторная упаковка и запись необходимых RGBA-слоёв; полный пересчёт в этом случае происходит **только по событию изменения ассета**, а не при неизменной сцене. При недоступном native пути приложение использует исходный RGBA fallback без дополнительного native texture upload.

## Контракт и совместимость

- Встроенные Material, Post и Sky графы с выборкой material texture array используют один backend и сохраняют логические TextureId при компиляции WGSL. Существующие Shader Graph assets по-прежнему читаются прежним сериализатором.
- `textureNumLayers(material_tex)` и `textureNumLayers(material_data_tex)` для native-конвертированных выражений показывают длину *логической* таблицы, а не число упакованных fallback-слоёв. Это важно для Shader Graph codegen и shadow alpha.
- RGBA fallback views и bindings сохраняются для текстур без подходящего native представления и для устройств, на которых фиксированный native путь недоступен. Их нельзя удалять без дополнительной миграции fallback.
- Depth, render targets, history, cubemap/3D environment и другие Render Graph ресурсы остаются самостоятельными GPU-ресурсами; они не должны ошибочно учитываться как дубликаты материал-текстур.
- GPU memory counters: `legacy_rgba_reserved_bytes()`, `legacy_rgba_compatibility_duplicate_bytes()`, `native_texture_pool_reserved_bytes()`. Все размеры — сумма выделенных текстурных размеров/mip levels, а **не** драйверный показатель занятой VRAM.

## Проверенная экономия памяти

В аппаратном smoke-тесте: две служебные RGBA-текстуры + одна BC1 native texture + одна RGBA fallback texture, с отдельной data библиотекой. На GPU, где доступен fixed native sampling:

| Показатель | Старое выделение | После упаковки |
|---|---:|---:|
| Color RGBA array | 16 слоёв | 3 слоя |
| Data RGBA array | 16 слоёв | 2 слоя |
| Общая RGBA allocation (512×512 RGBA8 + 10 mip) | 44 739 200 B | 6 990 500 B |
| Совместимые RGBA-дубликаты native BC1 | были | 0 |

Экономия в этом **синтетическом сценарии** — 37 748 700 байт выделенной памяти (без учёта размера native BC1 pool). Это расчёт по фактически проверенным GPU allocation capacities; замер общесистемной/драйверной VRAM и пользовательской сцены отдельно не проводился. Упакованный fallback содержит служебные/несжатые RGBA слои, поэтому его расход не равен нулю.

## Выполненные проверки

- Debug `cargo test -p graphon_render --lib`: 1020 passed, 0 failed, 16 ignored.
- Debug hardware GPU `native_material_stock_pipeline_gpu_smoke --ignored`: Material, Post и Sky native pipelines, non-bindless device features, BC1/fallback memory compaction, hot reload native→fallback→native — passed.
- Debug hardware GPU `gpu_bindless_bc_sampling_and_fallback --ignored`: BC1+BC5 descriptor sampling, fallback, descriptor retirement — passed.
- Debug `cargo build -p graphon_app`: success; 17.12.2026.

## Проверка lifetime физических пулов (18.12.2026)

- Ключ `PhysicalTexturePools::PoolKey` включает `TextureRole` помимо формата, размера и числа mip levels: linear Color и Data больше не совместно используют allocator.
- При освобождении слоёв allocator возвращает хвостовые индексы в free-list и может уменьшать выделенную ёмкость пула, когда оставшиеся активные слои помещаются в не более чем 25% текущей ёмкости. Миграция resident mip chain выполняется GPU copy, logical IDs и physical layer indices оставшихся текстур не меняются.
- Замена `TextureView` при сжатии инкрементирует `view_revision` для корректного обновления bind groups. Проверка возможности сжатия выполняется только после освобождения слоёв (`pending_shrink`), а не на каждом неизменном кадре.
- Unit regression проверяет разделение Color/Data. Hardware GPU regression `native_pool_shrink_preserves_live_layers_and_invalidates_views` подтвердил сокращение оценки allocated bytes, сохранение location и увеличение `view_revision` для BC1.
- Проверки 18.12.2026: Debug `cargo test -p graphon_render --lib` — 1020 passed, 0 failed, 17 ignored; аппаратные тесты `native_pool_shrink_preserves_live_layers_and_invalidates_views`, `native_bc_pools_gpu_upload_and_reimport`, `native_material_stock_pipeline_gpu_smoke` и `gpu_bindless_bc_sampling_and_fallback` — все passed с `hardware_gpu=true`. Debug `cargo build -p graphon_app` завершил сборку профиля `dev` без ошибок компиляции.
- Это **не** завершение удаления legacy GPU texture architecture. RGBA fallback arrays и их bindings пока используются активными consumers; до переключения всех Shader Graph, редактора и ограниченных GPU devices удалять их небезопасно. Профиль FPS и VRAM по сцене `test_terrain` для этой доработки не измерен.

## Этап Native RGBA8 Residency (18.12.2026)

- Для обычных `TextureLibrary::push/push_mips` и procedural RGBA8-текстур разрешён прямой native upload. `PhysicalTexturePools` использует **уже существующие** `TextureAsset.rgba` и `TextureAsset.mips` по ссылке. Временная или постоянная копия CPU mip-chain не создаётся.
- Физические пулы различают `TextureRole::Color` (`Rgba8UnormSrgb`) и `TextureRole::Data` (`Rgba8Unorm`). В оригинальных .gtex payload приоритет сохраняется за родным BC/RGBA16F/другим поддерживаемым форматом. Если native .gtex формат не поддержан, но полная RGBA8 mip-chain есть, она может размещаться в native RGBA8 pool.
- Полнота mip-chain проверяется до загрузки (512×512 через 1×1, формат RGBA8, 10 уровней). Неполные/отключённые цепочки остаются на прежнем compatibility path. Два встроенных слоя `white` и `engine:missing` пока остаются в fallback. `TextureLibrary::set_native_rgba_enabled(id, false)` используется для явного fallback/диагностики и сохраняет прежний `TextureId`.
- Стабильные логические ID и поколения сохраняются при reimport и при переходах `native RGBA8 → fallback → native RGBA8`; dirty upload обновляет только изменённый layer в том же physical pool. Native RGBA8 слои не копируются в legacy RGBA arrays при доступном fixed native descriptor path. При `max_sampled_textures_per_shader_stage < 48` native RGBA8 upload отключён, чтобы устройства с ограниченными возможностями GPU не держали две GPU-копии, когда материалы используют только compatibility path.
- Проверен hardware GPU readback фактических RGBA8 пикселей Color/Data до/после hot reload, `TextureView` и physical layer, переход native↔fallback; штатный `FrameResources` и скомпилированный Surface Shader Graph native pipeline. `native_rgba8_residency_upload_hot_reload_and_retirement_gpu` и `native_rgba8_stock_pipeline_gpu_smoke` — оба PASS.
- Регрессии: существующие GPU-тесты BC pool shrink, BC reimport, Material/Post/Sky native pipelines и BC1/BC5 bindless+fallback — PASS. Новый аппаратный тест `native_rgba8_limited_device_avoids_duplicate_gpu_upload` подтверждает отсутствие избыточной native RGBA8 allocation на low-tier GPU. Новые автоматические unit-тесты проверяют отсутствие второй CPU mip-chain. Все 7 аппаратных проверок завершились успешно (18.12.2026).
- Debug `cargo test -p graphon_render --lib`: 1 021 passed, 0 failed, 20 ignored. Все 7 выбранных hardware GPU regression/smoke-тестов запущены отдельно с `hardware_gpu=true` и прошли.
- Debug `cargo build -j 16 -p graphon_app`: успешно завершён после финальной проверки GPU capability guard, 18.12.2026; Release не собирался.
- **Важное ограничение:** освобождение legacy fallback слоёв экономит их *allocation*, но RGBA8-текстура продолжает занимать память в native physical pool. Не следует трактовать снижение `legacy_rgba_reserved_bytes()` как равное снижение общей VRAM. Числа общей VRAM и FPS на `test_terrain` не измерялись.

## Этап Native Pool Slot Arbitration (18.12.2026)

- При доступных четырёх фиксированных native pool views на роль `Color`/`Data` таблица теперь выбирает пулы по **числу активных логических текстур**, а не по историческому порядку создания или прежней занятости слота. Это увеличивает долю material textures с native sampling при переполнении лимита пулов.
- Если покрытие одинаковое, преимущество получает уже привязанный пул; затем меньший физический pool ID. Сохранившиеся пулы **сохраняют свои прежние индексы слотов**. Освободившиеся слоты отмечаются `VACANT_NATIVE_POOL` и привязываются к безопасному dummy `TextureView`, поэтому нет лишней массовой перенумерации descriptor records.
- `GpuTextureDescriptorTable::sync_dirty` пересчитывает приоритет пулов **при изменении ассетов**, включая реимпорт в уже существующий физический пул, у которого `view_revision` не меняется. При изменении выбранных пулов выполняется полный remap логических дескрипторов, компактная переупаковка legacy fallback и необходимое обновление bind groups. Неизменные кадры не запускают дополнительное перераспределение.
- Unit regression: `popular_native_pools_displace_underused_sticky_pools` и `native_pool_ties_prefer_bound_slots_and_retirement_keeps_holes`.
- Hardware regression `native_pool_oversubscription_rebalances_without_view_reallocation_gpu`: пять BC1/BC3/BC4/BC5/RGBA16F пулов при четырёх слотах, горячий реимпорт без смены `TextureView`, стабильные оставшиеся слоты, корректная переупаковка fallback descriptors. Дополнительно через реальный `FrameResources::ensure_textures` и GPU readback проверены **исходные RGBA-пиксели вытесненной BC5-текстуры**, а не только метаданные.
- Приёмка: `cargo fmt --all -- --check` — PASS; Debug `cargo test -j 16 -p graphon_render --lib` — **1 023 passed, 0 failed, 21 ignored**; восемь отдельно запущенных hardware GPU-тестов (новый и все семь предыдущих) — PASS, включая реальный pixel readback и legacy bindless. Debug `cargo build -j 16 -p graphon_app` — PASS, Release не запускался.
- **Граница реализации:** все пять физических пулов пока могут одновременно оставаться в VRAM, даже если один из них обслуживается через RGBA fallback. Снижение количества fallback-текстур не равно гарантированному снижению общей VRAM. Устранение *неиспользуемой физической residency*, расширение лимита fixed views и полное удаление legacy bindings — отдельные последующие задачи.

## Этап Native Dirty Texture Updates (18.12.2026)

- `FrameResources::upload_texture_layers_subset` больше не вызывает безусловный `ensure_textures` при включённом fixed native material sampling. Для hot reload с неизменными физическими слотами он выполняет `PhysicalTexturePools::sync_dirty`, `GpuTextureDescriptorTable::sync_dirty` и запись только изменённых RGBA fallback-слоёв. Уже native-resident mip-chain не загружается повторно в legacy RGBA array.
- `GpuTextureDescriptorTable` теперь сохраняет `TextureId → physical pool ID` и счётчики coverage по `Color`/`Data`. `sync_dirty` корректирует coverage по **уникальным dirty IDs** и сравнивает приоритет пулов, не выполняя полный обход логических текстур на обычном hot reload; стоимость выбора ограничена числом физических пулов. `fallback_layer_count` возвращает кэшированный счётчик за O(1).
- При изменении logical counts, выбора native pool views, native↔fallback membership, назначения compact fallback layer, ёмкости legacy array или ревизии `TextureView` остаётся полный remap. Поскольку dirty path мог уже опубликовать новые дескрипторы, перед повторным `ensure_textures` принудительно инвалидируются все fallback upload generations; это защищает **неизменённые** логические текстуры от чтения устаревших пикселей по новым physical layers.
- Hardware regression `native_dirty_fallback_upload_and_membership_remap_gpu`: hot reload одного Color и одного Data compatibility mip-chain, повторный dirty ID без двойного upload, неизменность чужого поколения, проверка фактических пикселей обеих текстур через GPU readback, последующая native promotion и повторный readback untouched fallback после перемещения в другой слой. `native_rgba8_stock_pipeline_gpu_smoke` дополнен проверкой отсутствия избыточных RGBA fallback uploads и descriptor writes при стабильной native residency.
- Приёмка 18.12.2026: `cargo fmt --all -- --check` и `git diff --check` — PASS; Debug `cargo test -j 16 -p graphon_render --lib` — **1 023 passed, 0 failed, 22 ignored**; **9 аппаратных GPU-тестов** (включая все 8 прежних и новый fallback-remap test) — PASS; Debug `cargo build -j 16 -p graphon_app` — PASS с повторным инкрементальным запуском и явным `exit code 0`. Release не запускался.
- Точки ограничений не изменились: legacy material texture arrays и некоторые Post/Sky/Shadow consumers пока нужны на неподдерживаемых GPU и для неохваченных ресурсов. Полное удаление legacy architecture **не** объявлено завершённым.

## Подтверждённые границы покрытия

- Fallback bindings по-прежнему нужны двум служебным RGBA-слоям, неполным/несовместимым mip-цепочкам, принудительно совместимым asset entries, превышению лимита четырёх выбранных native pools на роль и устройствам без fixed native sampling. Обычные полноценные RGBA8 mip chains теперь получают native residency. Полностью убрать legacy RGBA declarations из Post/Sky без нового универсального fallback-resource path ещё нельзя.
- Постоянное CPU-представление `TextureAsset.rgba` и импортная CPU-декомпрессия для некоторых `.gtex` путей ещё существуют; новый RGBA8 native upload **не создаёт вторую CPU mip chain**, но пока также не отменяет существующую CPU-подготовку.
- Прямое GPU-тестирование BC6H/BC7, SNORM, 3D/cubemap/depth nodes, render-target resize/device loss, комплексные Render Graph hazards и визуальный регресс на сцене не входят в выполненные аппаратные тесты.
- Сопоставимое профилирование FPS и CPU/GPU времени до/после на одной сцене не проведено; отсутствие регрессии производительности поэтому не доказано.

Документ описывает фактический поддерживаемый runtime-путь и ограничения, а не объявляет полную миграцию всех видов Shader Graph ресурсов завершённой.
