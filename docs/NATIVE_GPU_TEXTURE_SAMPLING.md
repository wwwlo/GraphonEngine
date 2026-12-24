# Native GPU Texture Sampling — Material / Post / Sky

**GraphonEngine / master · 18.12.2026**

## Действующий контракт физических пулов

Единая таблица адресует Color и Data независимо. В каждой роли нулевой слот принадлежит
индексируемому PhysicalPool с цепочкой RGBA8 512² (sRGB для Color, linear для Data).
В него попадают служебные слои, несовместимые ресурсы и вытесненные кандидаты.
При лимите ниже 48 sampled textures этот пул обслуживает всю роль, физический слой
совпадает с ID. Бюджет слотов одинаков для fixed и bindless. Отдельных массивов
FrameResources, их миграции и повторной загрузки для совместимости больше нет.

Для каждого ID запись после заголовка содержит четыре u32 — номер слота,
слой, код формата и число mip. Положительные слоты выбираются по покрытию.
Для адресов с поколением CPU проверяет владельца слоя перед выдачей view.
Шейдер получает ID и проверяет границы по заголовку. Поколение в WGSL не передаётся.
При reimport меняется поколение, при изменении размещения обновляются дескрипторы
и группы. При сокращении библиотеки освобождается хвост пулов той же роли,
включая форматы, из которых ресурс ушёл при reimport.

| Потребитель | Группа | Слоты 0 Color и Data | Начало таблиц при N дополнительных слотах |
|---|---|---|---|
| Frame | 0 | 8, 9 | 10, 11+N |
| Shadow | 0 | 16, 17 | 18, 19+N |
| Post/Sky | 1 | 7, 8 | 9, 10+N |

После каждой таблицы идут N view. Опциональная отдельная bindless-группа содержит
таблицы 0 и 2, массивы view 1 и 3 (включая слот 0), сэмплер 6.
Тесселяция и RT displacement используют физические адреса материала.
Старые номера в исходном пользовательском WGSL сохраняют совместимость при импорте.
Подробности в [HANDWRITTEN_WGSL.md](HANDWRITTEN_WGSL.md) и [SHADER_GRAPH.md](SHADER_GRAPH.md).

Для оценки резерва материала складываются `native_reserved_bytes`, `rgba_reserved_bytes`
и `graph_assembly_bytes`. Метрика учитывает ёмкость цепочек mip и совместимые сборки
Shader Graph. Накладные расходы драйвера, выравнивание устройств и временные копии
при миграции в неё не входят. Сценарий проверки в `pool_address_probe` использует
`PROBE_RESIDENCY_CYCLE=1` и опциональный `PROBE_STREAM_ASSET`.

---

## Декодирование tangent-space normal map

У нативного BC5 UNORM аппаратная выборка даёт `(R, G, 0, 1)`, а не полную RGB-нормаль.
Только при использовании текстуры **как нормали** шейдер переводит RG в `[-1,1]` и
восстанавливает `z = sqrt(max(0, 1 - dot(xy,xy)))` после аппаратной фильтрации.
Формат проверяется по текущему дескриптору в *выбранном* data-слое. У RGB(A)
используется исходный B (в том числе отрицательный декодированный Z); в индексированном
RGBA-пуле BC5 уже развёрнут CPU-декодером. Сырые каналы, GrassGA, маски, обычные
выборки и векторная математика Shader Graph не вызывают распаковку. Произвольный
вектор после смешивания не считается BC5 по значению синего канала.

Контракт общий для PBR G-buffer/Forward/Forward Fill, decals, частиц с двумя выборками
flow, Sample Normal / Sample Texture типа Normal и triangle ray-hit (PBR и его
поддерживаемые программы Shader Graph). Прямой и запечённый RT-слои передаются вместе
с выборкой. Поколение и физический формат не запекаются в материал.
Регрессия: `cargo test -p graphon_render --lib bc5_normal_semantic_decode_gpu -- --ignored --nocapture`
(требуется аппаратный GPU с BC). Проверяются raw RG, наклон, выход за единичный круг,
RGB с отрицательным Z и hot reload того же логического ID из BC5 в RGBA.

## История миграции

Ниже сохранены промежуточные реализации, ограничения и замеры прежних версий.
Для текущего контракта используйте раздел выше.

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

Стабильный логический ID не является физическим индексом fallback. Упаковка пропускает ID, для которых выбран native-слот. **После P0 residency-aware миграции** не вошедший в адресуемые слоты пул сохраняет metadata-кандидат без GPU allocation; его текстуры обслуживаются RGBA fallback. Временное сосуществование допускается только при смене представления или при независимом действующем потребителе. Число доступных пулов на роль задаётся при создании устройства. Отдельные привязки работают без `TEXTURE_BINDING_ARRAY`. Опциональная bindless-группа использует тот же порядок пулов.

### Бюджет физических пулов

По умолчанию движок запрашивает до 24 слотов отдельно для Color и Data. Переменная `GRAPHON_NATIVE_POOL_SLOTS` меняет запрос при старте (минимум 4). Из лимита sampled textures резервируются 32 привязки. Каждый дополнительный слот требует четырёх привязок для двух ролей в Frame и Post/Sky. При лимите меньше 48 остаётся RGBA-путь. Дополнительно учитывается предел привязок группы теней. Размеры layout, WGSL и таблицы слотов согласованы на весь срок жизни устройства.

В предыдущем этапе, **до устранения двойной native residency**, на RTX 4070 Ti (Vulkan) были зафиксированы показатели RGBA-совместимости при 25 цветовых пулах: 29 360 100 байт при 4 слотах, 1 398 100 при 24 и 0 при 32. Это исторические показатели прежней реализации, не новые измерения VRAM. Текущая P0-регрессия при переполнении показывает **0 Б постоянных compatibility-дубликатов**; адресация по покрытию и компактный fallback сохранены.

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
| `native_resident_texture_count` / `fallback_resident_texture_count` | Количество логических текстур по действующему маршруту выборки |
| `native_pool_count` / `unresident_pool_candidate_count` | Resident allocations и виртуальные кандидаты без VRAM |
| `evicted_pool_count_total` / `promoted_pool_count_total` | Накопленные события eviction и возврата из fallback (без холодных аллокаций) |
| `unused_native_pool_capacity_bytes` | Оценка неиспользуемой ёмкости resident native array pools |
| `unaddressable_native_pool_bytes` | Резидентная память пулов, отсутствующих в текущих descriptor slots; после синхронизации должна быть 0 |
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
- **Историческая граница указанного этапа:** до P0 residency-aware переработки все пять пулов могли оставаться в VRAM при overflow. В текущем этапе неиспользуемая native allocation освобождается. Расширение аппаратных лимитов fixed views и полное удаление необходимых legacy bindings остаются отдельными задачами.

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
- Hardware GPU regression (18.12.2026): `material_memory_pool_overflow_gpu` — PASS при `slots=4` и `slots=24`; при 24 слотаx на роль добавление 25-го кандидата создаёт два **fallback-only**, а не compatibility-дублирующих RGBA-слоя (2 796 200 Б в двух ролях). `Compatibility Duplicate Bytes = 0`. `gpu_bindless_bc_sampling_and_fallback`, `native_rgba8_stock_pipeline_gpu_smoke`, `native_material_stock_pipeline_gpu_smoke`, перераспределение, dirty upload, shrink и reimport — PASS.
- Финальные проверки: Debug `cargo test -j 16 -p graphon_render --lib` — **1 026 passed, 0 failed, 23 ignored**; Debug `cargo build -j 16 -p graphon_app` — PASS (`exit code 0`); `cargo fmt --all -- --check`, `git diff --check`, `cargo clippy -j 16 -p graphon_render --lib` — PASS (clippy выдаёт существующие предупреждения). Release не запускался. Профиль FPS и VRAM для сцены `test_terrain` не измерялся.
- Историческое ограничение этапа расширения слотов — неадресуемые native pools оставались в VRAM — устранено следующим P0 residency-aware этапом. Специальные виды текстур (cube/3D/depth) и все legacy bindings этим исправлением не мигрируются.

## Подтверждённые границы покрытия

- Fallback bindings по-прежнему нужны двум служебным RGBA-слоям, неполным/несовместимым mip-цепочкам, принудительно совместимым asset entries, превышению бюджета native pools на роль и устройствам без fixed native sampling. Обычные полноценные RGBA8 mip chains теперь получают native residency. Полностью убрать legacy RGBA declarations из Post/Sky без нового универсального fallback-resource path ещё нельзя.
- При первом обращении к CPU-пикселям их кэш остаётся до освобождения последней копии ассета. Для импорта с невыровненной BC-базой и для явных CPU-потребителей декодирование сохраняется.
- Аппаратный тест `cargo test -p graphon_app --lib native_bc67_gpu -- --ignored --nocapture` читает из физических пулов через WGSL `textureLoad`. На RTX 4070 Ti получены одинаковые значения BC7 RGBA (1, 0, 0, 0.5019608) и BC6H unsigned на mip 3 (4, 2, 0.5, 1) при включённом и отключённом BC. Signed проверен программным round-trip. Тест не проверяет все материалы и графы.
- GPU-проверки BC6H signed, SNORM, 3D/cubemap/depth nodes, render-target resize/device loss, комплексные Render Graph hazards и визуальный регресс на сцене не входят в выполненные аппаратные тесты.
- Сопоставимое профилирование FPS и CPU/GPU времени до/после на одной сцене не проведено; отсутствие регрессии производительности поэтому не доказано.

## P0: Residency-aware physical pools, eviction и promotion (18.12.2026)

- **Phase A / Plan:** `PhysicalTexturePools::plan` и `plan_dirty` формируют виртуальные pool candidates, `GpuTextureDescriptorTable::plan_slots` выбирает физически адресуемые пулы по действующим лимитам GPU, покрытию ассетов и sticky slots. До принятия решения ни один новый native pool не требует VRAM.
- **Phase B / Commit:** `commit_selected` выделяет только выбранные native GPU pools, загружает исходные `NativeTexturePayload` mip chains и изменённые слои. При неизменных поколениях повторных uploads нет. При активации ранее вытесненного пула все его живые слои восстанавливаются из исходного payload, без CPU readback текстуры.
- **Eviction:** после публикации fallback pixels и GPU descriptors `retire_unselected` освобождает backing allocation и `TextureView` неадресуемых пулов. Metadata, логические TextureId и generations сохраняются; wgpu удерживает ресурсы незавершённых GPU submissions. Снятие внешних ссылок и release выполняются после обновления bind groups, а не до появления fallback data.
- **Dirty reimport:** выбранные resident pools обновляют только dirty IDs. `plan_slots_dirty` корректирует кэш coverage по уникальным dirty TextureId, поэтому выбор native slots не сканирует всю библиотеку при одиночном реимпорте. Полный обход для upload выполняется только при новой активации пула или структурном remap. Виртуальный кандидат на overflow не выполняет native upload и не накапливает постоянные копии GPU data. При освобождении хвостовых слоёв виртуальные пулы также сокращают зарезервированную metadata-capacity до следующего promotion.
- **Bindless-only:** даже если fixed Material native sampling недоступен, но standalone native descriptors включены, выполняется arbitration до native allocation. В совместимом режиме сохраняются RGBA bindings для действующих legacy consumers.
- **Memory accounting:** `material_texture_memory()` дополнен числом native/fallback textures, числом resident/virtual pools, накопительными eviction/promotion, неиспользуемой ёмкостью native pools и неадресуемыми native bytes. Эти показатели вычисляются только по запросу; полный обход не добавлен в горячий цикл рендеринга. Первичная аллокация не считается promotion.

### Проверенный GPU overflow

RTX 4070 Ti, Vulkan, `max_sampled_textures_per_shader_stage=128`, бюджет **24 слота на роль**, 25 уникальных BC1-пулов на каждую роль:

| Метрика | Eager native allocation (предыдущий принцип) | Residency-aware |
|---|---:|---:|
| Native pool allocated bytes | 5 200 Б | **4 800 Б** |
| RGBA compatibility allocated bytes | 8 388 600 Б | 8 388 600 Б |
| Сумма учтённых allocations | 8 393 800 Б | **8 393 400 Б** |
| Неадресуемые native bytes после синхронизации | 400 Б | **0 Б** |
| Постоянная пересекающаяся native+RGBA residency | имелась | **0 Б** |

Малый размер экономии в данном тесте обусловлен специально крошечными однострочными BC1-пулами; нельзя выдавать логически переименованные 2 796 200 Б fallback слоёв за физически освобождённую память. Данные выше — подсчёт выделенных движком allocations, **не** измерение полной драйверной VRAM.

- `cargo test -j16 -p graphon_render --lib`: **1026 passed, 0 failed, 24 ignored**.
- `pool_overflow -- --ignored`: **2 passed**, включая pixel readback и fallback→native promotion с сохранением ID.
- `native_ -- --ignored`: **10 passed**; `gpu_bindless_bc_sampling_and_fallback -- --ignored`: **1 passed**.
- `cargo clippy -j16 -p graphon_render --lib`: PASS с предупреждениями, `cargo fmt --all -- --check`: PASS.
- Release не запускался. Сопоставимый A/B профиль `test_terrain` по FPS, CPU/GPU timings и полная драйверная VRAM этим синтетическим GPU-тестом **не подтверждены**.

## Universal Native Texture Addressing — Naga-typed IR corrections (18.12.2026)

Этап проверен на существующем `master`, без новых worktree и второй таблицы дескрипторов. Миграция **не объявлена полной**: ниже отдельно перечислены реализованные исправления и остающиеся системные задачи.

### Реализовано

- `native_material_source` больше не распознаёт engine-owned material textures по точным строковым декларациям `@group/@binding/var material_tex`: декларации читаются парсером Naga и сопоставляются с существующим layout-контрактом Frame/Shadow/PostSky по типу (`texture_2d_array<f32>`) и допустимым binding slots. Имена переменных и переносы строк не имеют значения. Неизвестные texture resources не маршрутизируются как material pools.
- `shader_graph_universal::lower`: Naga `ImageLoad` сохраняет отдельно mip level, array layer и MSAA sample index; storage load не получает фиктивный mip. `ImageQuery` импортирует `textureDimensions` с mip, `textureNumLevels`, `textureNumLayers`, `textureNumSamples`. `ImageSample` импортирует gradient sampling, explicit LOD, bias и сравнение глубины с корректным порядком layer/reference.
- Типы возвращаемых значений image operations берутся из `naga::Expression` и `naga::TypeInner::Image`, а не из текстового имени первой переменной. Integer `vecNi/vecNu` constructors и splats сохраняют тип при WGSL round-trip вместо принудительного `vecNf`.
- Naga type serializer сохраняет `texture_depth_2d_array`, depth cube arrays и `texture_storage_*<format, read/write/read_write>`; `sg_runtime::view_dimension` отличает D1/D2/D2Array/D3/Cube/CubeArray.
- Добавлены unit-regressions нестандартного WGSL formatting и renamed globals, gradient/mip/layer/MSAA operations, cube/3D/depth/integer samples, depth-array comparisons.

### Проверено на Debug

- `cargo fmt -p graphon_render -- --check` и `git diff --check` — PASS.
- `cargo test -p graphon_render --lib -j 16 --quiet`: **1032 passed, 0 failed, 24 ignored**.
- `cargo build -p graphon_app --lib -j 16`: PASS, `dev` profile.
- Отдельно запущены с `hardware_gpu=true` и `--ignored`: `native_material_stock_pipeline_gpu_smoke`, `native_rgba8_stock_pipeline_gpu_smoke`, `gpu_bindless_bc_sampling_and_fallback`, `material_memory_pool_overflow_gpu`, `native_dirty_fallback_upload_and_membership_remap_gpu`, `native_pool_oversubscription_rebalances_without_view_reallocation_gpu`: **6 PASS**.
- Полный `cargo build -p graphon_app -j 16` отменён во время одновременной линковки восьми крупных Debug-бинарников; успешный полный build всех binaries не подтверждён. Release не запускался.

### Оставшиеся архитектурные ограничения

1. **WGSL source-rewriting всё ещё существует**: `replace_sampling_calls_with_bindings` и дополнительные `source.replace` выполняют текстовую трансформацию после Naga-based declaration resolution. Полное Naga IR image-operation lowering и semantic binding allocation для произвольных slots пока не завершены; текущий material path всё ещё опирается на конкретные *engine layout slots*.
2. **PhysicalTexturePools/GpuTextureDescriptorTable** остаются основным native path для совместимых material textures; произвольные 3D/cube/depth/MSAA/storage/user Render Graph resources не имеют универсального typed physical view → descriptor → bind-group runtime mapping. Успешный Naga round-trip этих типов нельзя считать работающим native binding в Post/Sky.
3. `sg_runtime::resolve_resources` по-прежнему принимает библиотечные UserTexture только в 2D и 2DArray f32; остальные пользовательские texture types требуют отдельной типизированной source resolution, совместимых `TextureView` и sampler constraints.
4. Аппаратные readback-тесты для новых операций 3D/cube/depth/MSAA/integer, полное hazard/resize/hot-reload/device-loss покрытие и A/B измерения FPS/CPU/GPU/VRAM на одной сцене не выполнялись. Отсутствие runtime- или performance-регрессий за пределами перечисленных тестов **не доказано**.
5. Нужна единая система нормализованного ресурсного IR, поддержка семантического binding allocation, перенос post/sky на direct views и удаление оставшихся legacy compatibility transformations только после hardware parity.

Документ описывает фактический поддерживаемый runtime-путь и ограничения, а не объявляет полную миграцию всех видов Shader Graph ресурсов завершённой.

### Direct Native Physical Texture Views for Free Shader Graph (18.12.2026)

Следующий этап использует **существующие**, а не новые PhysicalTexturePools и TextureLibrary:

- `PhysicalTexturePools::sampled_layer_view(role, logical_id, D2|D2Array)` создаёт GPU `TextureView` одной физической array slice с исходным BC/HDR `TextureFormat` и полной mip-chain. Логический ID и физический пул сохраняются; новой `Texture` и CPU RGBA conversion нет. Texture3D/Cube/MSAA/storage не маскируются под эту 2D view.
- `FrameResources::user_texture_view` переиспользует совместимый резидентный view. Для перестановки слоёв сборка сохраняет исходный формат и mip. Ошибочные назначения, неподдерживаемые форматы и смешивание sRGB с linear отклоняются до создания bind group.
- Invalidation Free Light/Compute учитывает поколение **только назначенных графу asset IDs** (`TextureLibrary::generation`) и `PhysicalTexturePools::view_revision` вместе с asset assignment. Изменение посторонней текстуры не инвалидирует bind groups данного графа. При перемещении/удалении physical pool и hot-reimport bind groups создаются заново, но неизменные WGSL pipelines и идентичные `BindGroupLayout` **переиспользуются**. Неизменные кадры не пересоздают views/bind groups.
- GPU-проверка `native_bc_pools_gpu_upload_and_reimport`: direct D2 slice и исходный D2Array view читают одинаковые BC1 texels. Проверка выполняется в compute на аппаратной видеокарте с readback, дополнительно сравнивает ожидаемый RGB565→sRGB→linear результат с допуском.
- Это оптимизация **совместимых resident 2D textures**, не замена `GpuTextureDescriptorTable` и не обещание универсального runtime access для 3D/cube/depth/MSAA/storage. Требуются отдельные типизированные resource providers, capability checks, view/layout mappings и GPU-тесты для остальных форматов.

Предыдущее замечание о полной зависимости от legacy WGSL rewriting остаётся актуальным; этот этап не отменяет её для native material sampler helper calls.

## P0: Naga-typed native material call routing (18.12.2026)

В текущем этапе устранено **текстовое распознавание вызовов** sampling и triplanar. Это именно Naga-типизированные правки исходных WGSL source spans, а не окончательный IR-to-IR rewriter.

- `rewrite_typed_material_calls` парсит разрешённый WGSL **один раз** и определяет роль `Color`/`Data` по `naga::GlobalVariable` и существующему контракту binding slots. Он обрабатывает `naga::Expression::ImageSample` для `textureSample`, `textureSampleLevel`, `textureSampleBias`, `textureSampleGrad`, а также `naga::Expression::ImageQuery::NumLayers`. Правки применяются по `Naga Span` справа налево; именованные builtin-вызовы больше не ищутся подстрокой по всему файлу.
- Для `sg_triplanar`, `sg_triplanar_lod`, `sg_triplanar_bias`, `sg_triplanar_grad` используется обход `naga::Statement::Call` и `Expression::CallResult`. Меняются только вызовы, у которых первый аргумент является engine-owned GPU texture global соответствующей роли. Сторонние texture globals, объявления функций и комментарии не преобразуются.
- WGSL trivia между callee и `(` обрабатывается с поддержкой вложенных блочных комментариев. Поиск `)` для `textureNumLayers` не считает скобки в однострочных и вложенных блочных комментариях. Незнакомые overloads (включая explicit offset), gather и depth compare не маршрутизируются насильно в несовместимые native helpers.
- Удалены старые `replace_sampling_calls_with_bindings`, `rewrite_triplanar_calls`, `split_arguments` и повторные текстовые циклы для обычных выборок. Вспомогательные методы `native_triplanar()`, генерация fixed native pool bindings и **специальные** замены размеров текстур в RT/hashed alpha по-прежнему используют подготовленные WGSL шаблоны и `source.replace`. Их полное устранение требует отдельного типизированного semantic lowering.

**Проверки:** `cargo fmt -p graphon_render -- --check` — PASS; `cargo test -p graphon_render --lib -j 16 --quiet` — **1033 passed / 0 failed / 24 ignored**; `cargo build -p graphon_app --lib -j 16` в профиле Debug — PASS. Три принудительно запущенных `--ignored` hardware tests (`native_material_stock_pipeline_gpu_smoke`, `native_rgba8_stock_pipeline_gpu_smoke`, `native_dirty_fallback_upload_and_membership_remap_gpu`) — **3 PASS**. Release не запускался; аппаратный A/B FPS/CPU/GPU/VRAM и визуальные регрессии не выполнялись.

**Не закрыто:** полная IR-native генерация шейдеров без текстовых fallback-трансформаций, произвольные slots и universal runtime bindings для 3D/Cube/Depth/MSAA/Storage, typed Post/Sky providers для этих классов, все виды device-loss/hot reload и perf parity.

## P0: Typed Naga physical texture size and mip queries (18.12.2026)

> Исторический этап. Описанная ниже эвристика ближайшего sample удалена; действующий контракт приведён в следующем разделе.

Следующий этап закрывает историческое ограничение по текстовым заменам `textureDimensions`/`textureNumLevels` в Material, RT footprint и hashed-alpha проходах:

- `native_material_shader::rewrite_typed_material_calls` обрабатывает `naga::Expression::ImageQuery::Size` и `NumLevels` наряду с уже поддержанными `ImageSample` и `NumLayers`. Сопоставление `Color`/`Data` выполняется через typed `GlobalVariable`, `@group/@binding` и реальные типы ресурсов, а не названия WGSL-переменных.
- Для размеров native physical pool используется `graphon_native_dimensions(role, texture, logical_layer, mip)`; количество mip-уровней берётся из `graphon_native_levels(role, texture, logical_layer)`. Исходное выражение mip сохраняется через Naga source span, а не подменяется всегда на нулевой.
- Если в текущей функции есть `ImageSample` той же `GlobalVariable`, логический слой выбирается из ближайшей по source span выборки. Это сохраняет различие `layer` (Mesh/Forward), `layer_c` (Shadow), `color_layer` (Particles). Если внутри RT helper нет выборок, используется явно объявленный аргумент `layer`. Без определимого слоя запрос остаётся исходным, без попытки выдать размеры неверной физической текстуры.
- Исправлена идентификация Naga image references: различные `Expression`-handles могут указывать на один `GlobalVariable`. Сравниваются именно глобальные GPU-ресурсы, иначе часть alpha-запросов пропускается.
- Удалены прежние `source.contains("fn rt_texture_lod")`, сравнение с `system.hashing.x` и точные `source.replace("vec2f(textureDimensions(...))")` из runtime-пути. Специальные строки RT/alpha больше не требуются для корректного выбора physical texture dimensions.
- Новый unit regression `typed_physical_dimensions_follow_per_sample_logical_layers` проверяет Color/Data, RT mip-level queries, Mesh, Particles, Shadow, отсутствие ложных преобразований без слоя и вложенные WGSL-комментарии. Аппаратные тесты создают и валидируют реальные native GPU shader pipelines, включая Post/Sky и RT.

**Результаты Debug на Windows / Local Commander:** `cargo fmt -p graphon_render -- --check` — PASS; `cargo test -p graphon_render --lib -j 16 --quiet` — **1034 passed, 0 failed, 24 ignored**; аппаратные тесты `native_material_stock_pipeline_gpu_smoke`, `native_rgba8_stock_pipeline_gpu_smoke`, `native_dirty_fallback_upload_and_membership_remap_gpu` — **3 PASS**; `cargo build -p graphon_app --lib -j 16` — PASS. Release, визуальные сравнения и сопоставимое FPS/VRAM профилирование не запускались.

**Граница этапа:** сопоставление query→layer на основании ближайшего sample корректно для подтверждённых stock material shaders, но неоднозначные пользовательские графы с несколькими независимыми слоями требуют явной semantic association между ImageQuery и логическим TextureId. Также остаются шаблонная генерация `native_triplanar()` и fixed descriptor slots, полноценная IR-to-IR трансформация без source-span edits и общие runtime bind groups для 3D/Cube/Depth/MSAA/Storage.

## Explicit logical texture queries (18.12.2026)

Для размера или числа mip конкретной material texture указывайте logical ID явно:
```wgsl
let size = sg_material_dimensions(material_tex, logical_id, mip);
let levels = sg_material_levels(material_tex, logical_id);
```

Эти функции определены в binding-free `alpha_hash.wgsl`. Naga распознаёт вызовы на глобальном ресурсе соответствующей роли. В режиме native/fixed выбирается physical view; на ограниченном устройстве используется совместимый indexed physical pool. Встроенные array-wide `textureDimensions` и `textureNumLevels` сами по себе не задают ID: они сохраняют смысл запроса о массиве и получают диагностику. Расположение соседних sample, имена локальных переменных и ветка исполнения не выбирают ID. Движковые Mesh/Forward/Shadow, Particles, RT footprint и displacement tessellation передают ID и mip явно.

На GPU отдельно проверяются native BC1/3/4/5/6H (обе знаковости)/7, RGBA8 и RGBA16F; аппаратный тест класса view не равнозначен сквозному тесту произвольного назначения в Post/Sky. На этапе 18.12.2026 свободный граф принимал из библиотеки float 2D/2DArray/Cube/CubeArray; текущая матрица приведена ниже в разделе «Free Graph: типизированные входы». Depth/другие специальные ресурсы требуют настоящего совместимого владельца (например, depth render target), а не преобразования цветового файла в depth/MSAA. Compute-owned storage поддерживает заявленные write-only 2D форматы.

Для диагностики `pool_address_probe` принимает `GRAPHON_UPLOAD_SMOKE_OUTPUT_DIR`, сканирует реестр ассетов без изменения sidecar и печатает `LAST_GPU_PASS` для последних доступных асинхронных таймингов. Итоговые `GPU p50/p95` рассчитаны независимо по парам frame timestamps. Резерв пулов не равен полной VRAM драйвера; ограничение числа sampled textures не является измерением «до/после» миграции.

## Free Graph: типизированные входы из ассета или render target (19.12.2026)

Для внешнего изображения укажите в `resources[]` имя переменной WGSL, группу 1, binding, класс и настоящий источник. `texture` — путь **от каталога assets**, не путь относительно графа. Объявление определяет тип view, а не инструкцию конвертации. Например, входы четырёх *разных* графов:

```yaml
- {name: volume_data, class: sampled-texture, ty: 'texture_3d<f32>', group: 1, binding: 0, texture: textures/free_graph_volume.ktx2}
- {name: labels, class: sampled-texture, ty: 'texture_2d<u32>', group: 1, binding: 0, texture: textures/labels.ktx2}
- {name: density, class: sampled-texture, ty: 'texture_2d<f32>', group: 1, binding: 0, texture: 'load:textures/density32.ktx2'}
- {name: depth_ms, class: depth-texture, ty: texture_depth_multisampled_2d, group: 1, binding: 0, texture: 'target:42:msdepth'}
```

Первый файл входит в репозиторий. Остальные имена иллюстративны: подставьте свой ассет или числовой UID из `.gmat.meta` и имя существующей цели.

| Источник | Объявление и чтение | Что проверяется |
| --- | --- | --- |
| Uncompressed KTX2, 1× | `texture_1d`, `texture_2d`, `texture_2d_array`, `texture_3d`, `texture_cube`, `texture_cube_array` с соответствующим типом скаляра | 3D сохраняет глубину, массив и кубы сохраняют слои/грани. Кубу нужны шесть квадратных граней; 1D поддерживается только без массива, с одним mip. У объёма нет array/cube-режима. |
| UINT/SINT | `texture_2d<u32>`, `texture_3d<i32>` и другие допустимые WGSL формы. Для 2D: `textureLoad(labels, xy, mip).r` | Знак, разрядность и значения сохраняются. Не используйте filtering sampler или `textureSample` для integer. WGSL не предоставляет `textureLoad` для cube/cube_array. |
| FLOAT/UNORM | `textureSampleLevel(volume_data, sampler, uvw, lod)` для фильтруемого типа либо `textureLoad(volume_data, xyz, mip)`. Для float32 без поддержки фильтрации укажите `load:путь` и читайте без фильтрующего sampler. | `load:` создаёт unfilterable-float layout; без него обычный float-вход требует filterable формат на данном устройстве. 16-bit UNORM требует поддержки устройства. |
| Render target 1× | Например, `texture_depth_2d` с `textureLoad(depth, xy, mip)` или depth compare с comparison sampler | Реальный D2 material-local target с соответствующим классом и числом samples, не depth из цветового файла. |
| Render target 4× | `texture_multisampled_2d<f32>` (цвет) или `texture_depth_multisampled_2d`. `textureLoad(ms, xy, sample_index)`, индекс 0…3. | Читается конкретный sample исходной attachment; нет автоматического resolve или размножения одного значения в четыре. |

Поддержанные **некомпрессированные** форматы KTX2: R, RG и RGBA для UINT/SINT 8/16/32, UNORM 8/16, FLOAT 16/32; дополнительно RGBA8 sRGB. Нет автоматического транскодирования Basis/supercompression, упаковки RGB, SNORM или packed форматов. Это ограничение typed KTX2 importer, не прежних BC-путей движка. Графовые типизированные KTX2 хранятся по именам, не получают material descriptor/слой RGBA8 и ребиндятся при смене поколения. Только явный запрос старого API материала может получить 2D-превью; это не нативный 3D/integer Surface. Обычные float 2D/2DArray/Cube/CubeArray назначения из библиотеки продолжают работать. Некорректный typed-файл, класс или форма отклоняются; RGBA8-превью не является заменой shader binding.

**Подключить render target.** В `.gmat` задайте `targets[].name`, `format` (например, `depth32float` или `rgba8unorm`) и `sample_count: 4` (по умолчанию 1). Все attachments одного pass должны иметь одинаковые размер и число samples. Реальный проход с draw **текущего кадра** в `pre_lighting` должен подготовить цель через Clear и сохранить её через Store. Следующие Load/Store допустимы только после текущей инициализации. При отсутствии producer, поздней фазе, Discard или несовместимом формате Free Graph не получает старое содержимое. Не читайте и не записывайте одну attachment в одном проходе. Полный пример объявления: [Material Passes: экспорт typed target](MATERIAL_PASSES.md#экспорт-typed-target-в-free-graph-prelighting).

**Запустить готовый пример.** В PowerShell перед запуском редактора задайте `$env:GRAPHON_SG_COMPUTE = 'shader_graphs/examples/free_graph_volume.gsg'`. Этот Free Compute пишет в AO-выход `chain_out`: чередует каждые 16 пикселей два Z-среза настоящего 4×4×2 R8 KTX2 (значения 32 и 224). Посмотрите AO, а не итоговый tonemapped кадр. Чтобы вернуть обычный путь перед новым запуском: `Remove-Item Env:GRAPHON_SG_COMPUTE`. Через код тот же загрузчик — `World::load_free_compute_asset`. Файлы графа и его именованных изображений загружаются без предварительного ручного заполнения TextureLibrary. Свободный граф — не произвольное расширение фиксированной схемы Post/Sky.

Проверки: `cargo test -p graphon_render --lib free_graph_typed -- --include-ignored --nocapture` (матч типов, повреждения входа, GPU readback 3D/UINT/SINT/load-only float/4× color/4× depth); `cargo test -p graphon_app --lib free_graph_typed_volume_asset_reopens_without_manual_library_seed` (повторное открытие ассета); сквозной проход `.gmat` — `material_target_samples_full_frame_gpu` из [Material Passes](MATERIAL_PASSES.md).

### GrassGA materials: compound native color descriptors

GrassGA12 samples BC1 sRGB (R/B) and BC5 UNORM (R = linear G, G = alpha).
GrassGA24 samples BC7 sRGB (R/B/A) and R16 UNORM (linear G). Alpha is never
gamma-converted. Both images must have identical dimensions and mip counts.
The same UV, sampler, gradients, mip bias, explicit LOD, integer offset or load
coordinate applies to both. Gathering a channel selects its actual source:
a GA12 alpha gather uses the BC5 green component, not BC1 punch-through.

This is a material interpretation, not a new hardware format or a new binding
layout. A Surface albedo node keeps its existing logical texture ID. A
16-byte primary record retains its native format in bits 0..7, stores the
companion's Color logical ID in bits 8..30 and sets bit 31. Both physical
slots and their generations must remain valid; there is no assumption that
the images occupy consecutive layers, pools or logical IDs. Ordinary
textures and scalar array records keep their previous representation.

Unsupported hardware, lack of a fixed slot for either plane, or a stale pair
publishes the missing texture instead of sampling one raw plane or converting
to RGBA8. `Renderer::material_texture_descriptor(role, id, generation)`
rejects that case; inspecting only the primary's physical allocation does not
prove the material is sampleable. A single-view Free Graph resource is not a
compound sampler and explicitly rejects GrassGA. Use the Surface color path.

## Проверка Texture2D в функциях Shader Graph

В Surface и MaterialPass логическая ссылка `SgTexture2DRef` передаётся по
значению как `vec4u(ID, role, generation_lo, generation_hi)`. Роль 0 означает
Color, роль 1 означает Data. Статический ассет получает поколение при подготовке
снимка. Динамический параметр Blackboard получает его из текущей таблицы
при вызове функции. Прямые подключения без функции сохраняют прежний путь.

Адресная запись остаётся 16-байтной. В заголовке `slot_plus_one` задаёт
число логических ID, а `layer` задаёт начало массива поколений в единицах
16-байтных записей. Буфер каждой роли резервирует дополнительно 8 байт
на слот ёмкости. При замене содержимого по прежнему адресу обновляются
только 8 байт поколения для изменённого ID. Метрики `generation_writes`
и `generation_bytes` учитывают этот трафик отдельно от адресных записей.

Naga заменяет вызовы `sg_resource_*` в материальном шейдере. Нулевое
поколение, несовпадение любой его половины, неподдерживаемая роль и ID за
границей таблицы дают мадженту. Проверка повторного использования ID на GPU
выполняется тестом `p0_typed_material_generation_aba_gpu` с `--ignored`.
