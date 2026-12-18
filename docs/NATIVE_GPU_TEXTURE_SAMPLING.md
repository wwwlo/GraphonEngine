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

Стабильный логический ID не является физическим индексом fallback. Упаковка пропускает ID, для которых выбран native-слот. Если пул не вошёл в доступные слоты, его текстуры могут одновременно занимать физический пул и RGBA-слои. Число доступных пулов на роль задаётся при создании устройства. Отдельные привязки работают без `TEXTURE_BINDING_ARRAY`. Опциональная bindless-группа использует тот же порядок пулов.

### Бюджет физических пулов

По умолчанию движок запрашивает до 24 слотов отдельно для Color и Data. Переменная `GRAPHON_NATIVE_POOL_SLOTS` меняет запрос при старте (минимум 4). Из лимита sampled textures резервируются 32 привязки. Каждый дополнительный слот требует четырёх привязок для двух ролей в Frame и Post/Sky. При лимите меньше 48 остаётся RGBA-путь. Дополнительно учитывается предел привязок группы теней. Размеры layout, WGSL и таблицы слотов согласованы на весь срок жизни устройства.

На RTX 4070 Ti (Vulkan) при 25 цветовых пулах на `test_terrain.ges` измерено 29 360 100 байт RGBA-дубликатов при 4 слотах, 1 398 100 при 24 и 0 при 32. Кадры совпали. При превышении бюджета выбор пулов по покрытию и компактный fallback сохраняются.

Нативные дескрипторы подключены к `bgl_frame`, `bgl_frame_compute`, теневому layout и `bgl_sg_post`; повторное создание post bind groups происходит только при замене view/layout. При смене native↔fallback выполняется повторная упаковка и запись необходимых RGBA-слоёв; полный пересчёт в этом случае происходит **только по событию изменения ассета**, а не при неизменной сцене. При недоступном native пути приложение использует исходный RGBA fallback без дополнительного native texture upload.

## Контракт и совместимость

- Встроенные Material, Post и Sky графы с выборкой material texture array используют один backend и сохраняют логические TextureId при компиляции WGSL. Существующие Shader Graph assets по-прежнему читаются прежним сериализатором.
- `textureNumLayers(material_tex)` и `textureNumLayers(material_data_tex)` для native-конвертированных выражений показывают длину *логической* таблицы, а не число упакованных fallback-слоёв. Это важно для Shader Graph codegen и shadow alpha.
- RGBA fallback views и bindings сохраняются для текстур без подходящего native представления и для устройств, на которых фиксированный native путь недоступен. Их нельзя удалять без дополнительной миграции fallback.
- Depth, render targets, history, cubemap/3D environment и другие Render Graph ресурсы остаются самостоятельными GPU-ресурсами; они не должны ошибочно учитываться как дубликаты материал-текстур.

## Загрузка материал-текстур

`load_material_asset_at` читает готовый `.gtex` один раз. После проверки контейнера исходные блоки переходят в `NativeTexturePayload` без предварительного декодирования в RGBA8. Этот путь используется при загрузке сцен, префабов, добавлении материалов и реимпорте. При слиянии библиотек разделяются исходные блоки и кэш CPU. При замене ассета меняется поколение, старая копия библиотеки сохраняет свои данные.

Совместимая цепочка 512×512 RGBA8 создаётся при первом чтении `rgba` или `mips` и хранится в общем `OnceLock` данного ассета. Проверка `has_cpu_pixels()` не вызывает декодирование. Миниатюры, обработка атласов и другие явные CPU-потребители могут запрашивать пиксели. Для старых BC с невыровненной базой предусмотрен декодированный путь.

Физические пулы принимают в том числе BC7 и BC6H. Если устройство не включает BC, при доступной адресации через пулы BC6H декодируется в RGBA16F с исходными mip, BC7 использует совместимую цепочку RGBA8. При переполнении слотов, превышении размеров устройства или недоступности фиксированных привязок материал может использовать старую RGBA8-выборку с потерей HDR. Отдельная загрузка панорамы неба не менялась.

## Учёт памяти текстур материалов

После синхронизации вызовите `FrameResources::material_texture_memory()`. Диагностика обходит логические ID Color и Data по запросу. Стоимость пропорциональна числу ID. В цикл рендера вызов не добавлен.

| Поле или метод | Что учитывается |
|---|---|
| `native_reserved_bytes` | Ёмкость физических пулов со всеми mip и запасными слоями |
| `rgba_reserved_bytes` | Ёмкость двух RGBA-массивов |
| `fallback_only_bytes` | RGBA-слои без физического размещения в пуле, включая служебные |
| `compatibility_duplicate_bytes` | RGBA-слои с одновременным размещением того же ID той же роли в пуле |
| `unused_rgba_bytes()` | Свободная ёмкость RGBA-массивов |
| `total_reserved_bytes()` | Сумма ёмкостей пулов и массивов, без повторного сложения подкатегорий |

В компактном режиме учитываются дескрипторы с `slot_plus_one == 0` и допустимым физическим слоем. При прямой адресации RGBA используется логический ID в пределах ёмкости. В обоих случаях наличие копии определяется через `native_texture_location`. Метод `legacy_rgba_compatibility_duplicate_bytes()` возвращает ту же оценку дубликатов. Размер слоя RGBA8 512×512 с 10 mip составляет 1 398 100 байт.

Оценка описывает текущие выделения движка. Драйверное выравнивание, ресурсы незавершённых отправок, render targets и прочие подсистемы сюда не входят. Одинаковое содержимое разных ID учитывается в ёмкости, но отдельно как дубликат совместимости не классифицируется.

Аппаратная регрессия `cargo test -p graphon_render --lib material_memory_pool_overflow_gpu -- --ignored --nocapture` проверяет 4, 5, 8 и 16 отдельных BC1-пулов **на каждую роль**, затем переводит лишние ID в обычный fallback без native-размещения.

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

- При ограниченном числе native pool views на роль `Color`/`Data` таблица теперь выбирает пулы по **числу активных логических текстур**, а не по историческому порядку создания или прежней занятости слота. Это увеличивает долю material textures с native sampling при переполнении лимита пулов.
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

## Этап Native Pool Address Budget (18.12.2026)

- Удалён фиксированный `NATIVE_TEXTURE_SLOTS = 4`: `native_pool_slots(device)` рассчитывает число физических `TextureView` **на каждую роль** (`Color`/`Data`) по запрошенным лимитам устройства. Для fixed native material path при `max_sampled_textures_per_shader_stage >= 48` используется бюджет `min((sampled - 32) / 4, (max_bindings_per_bind_group - 18) / 2)`. Это резервирует ресурсы других проходов и не нарушает ограничения GPU.
- `Gfx::desktop_limits` запрашивает расширенный sampled-texture budget у адаптера, если тот его поддерживает. На конфигурации с 48 sampled textures доступны четыре слота на роль; при 128 — 24. Если лимитов не хватает, остаётся совместимый RGBA path, а не невалидный bind group.
- `GpuTextureDescriptorTable`, Frame/Shadow/Post/Sky layouts, runtime `BindGroupEntry` и инлайн WGSL согласованы по одной device-sized раскладке. Для каждой роли генерируются только реально доступные fixed bindings и соответствующие case-ветки sampling/dimensions. Standalone bindless `binding_array` использует размер, разрешённый устройством, и требует аппаратные feature flags.
- Сохранены стабильные логические `TextureId` и физические слоты не вытесненных пулов. При превышении доступного бюджета действует приоритет покрытия логических текстур; переполнение адресуется через компактный RGBA fallback. Это **аппаратно ограниченная адресация**, а не бесконечный bindless heap.
- Регрессия `material_memory_pool_overflow_gpu` проверяет обе роли, распределение native/fallback descriptors, объём физической и legacy VRAM и очистку после retirement по обе стороны фактической границы `slots + 1`. При расширенном бюджете она обязана проверить первое переполнение, а не останавливаться на 16 физических пулах.
- Hardware GPU regression (18.12.2026): `material_memory_pool_overflow_gpu` — PASS при `slots=4` и `slots=24`; в расширенном режиме `24` физических пула на каждую роль не требуют RGBA-дубликатов, а добавление 25-го даёт точно два compatibility-слоя на обе роли (2 796 200 Б). `gpu_bindless_bc_sampling_and_fallback`, `native_rgba8_stock_pipeline_gpu_smoke` и `native_material_stock_pipeline_gpu_smoke` — PASS; проверки перераспределения, dirty uploads, shrink и reimport — PASS.
- Финальные проверки: Debug `cargo test -j 16 -p graphon_render --lib` — **1 026 passed, 0 failed, 23 ignored**; Debug `cargo build -j 16 -p graphon_app` — PASS (`exit code 0`); `cargo fmt --all -- --check`, `git diff --check`, `cargo clippy -j 16 -p graphon_render --lib` — PASS (clippy выдаёт существующие предупреждения). Release не запускался. Профиль FPS и VRAM для сцены `test_terrain` не измерялся.
- Ограничение: пулы, оказавшиеся вне текущего набора native views, могут оставаться в VRAM одновременно с совместимыми RGBA-слоями. Полное устранение такой двойной residency, работа всех специальных текстурных видов (cube/3D/depth) и отказ от legacy bindings требуют отдельных изменений; наличие расширенной адресации само по себе этого не гарантирует.

## Подтверждённые границы покрытия

- Fallback bindings по-прежнему нужны двум служебным RGBA-слоям, неполным/несовместимым mip-цепочкам, принудительно совместимым asset entries, превышению бюджета native pools на роль и устройствам без fixed native sampling. Обычные полноценные RGBA8 mip chains теперь получают native residency. Полностью убрать legacy RGBA declarations из Post/Sky без нового универсального fallback-resource path ещё нельзя.
- При первом обращении к CPU-пикселям их кэш остаётся до освобождения последней копии ассета. Для импорта с невыровненной BC-базой и для явных CPU-потребителей декодирование сохраняется.
- Аппаратный тест `cargo test -p graphon_app --lib native_bc67_gpu -- --ignored --nocapture` читает из физических пулов через WGSL `textureLoad`. На RTX 4070 Ti получены одинаковые значения BC7 RGBA (1, 0, 0, 0.5019608) и BC6H unsigned на mip 3 (4, 2, 0.5, 1) при включённом и отключённом BC. Signed проверен программным round-trip. Тест не проверяет все материалы и графы.
- GPU-проверки BC6H signed, SNORM, 3D/cubemap/depth nodes, render-target resize/device loss, комплексные Render Graph hazards и визуальный регресс на сцене не входят в выполненные аппаратные тесты.
- Сопоставимое профилирование FPS и CPU/GPU времени до/после на одной сцене не проведено; отсутствие регрессии производительности поэтому не доказано.

Документ описывает фактический поддерживаемый runtime-путь и ограничения, а не объявляет полную миграцию всех видов Shader Graph ресурсов завершённой.
