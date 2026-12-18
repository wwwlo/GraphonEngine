# Native GPU Texture Sampling — Material / Post / Sky

**GraphonEngine / master · 17.12.2026**

## Схема

`TextureLibrary` хранит логические ID и поколения ассетов. `PhysicalTexturePools` размещает поддерживаемые native/compressed mip chains по роли, формату, разрешению и числу mip-уровней. Общая `GpuTextureDescriptorTable` сопоставляет логические ID с native pool + physical layer либо с *компактным* fallback RGBA layer.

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

## Подтверждённые границы покрытия

- Пока сохраняется fallback binding для реально несжатых или неподдерживаемых текстур. Полностью убрать legacy RGBA declarations из Post/Sky без нового универсального fallback-resource path ещё нельзя.
- Постоянное CPU-представление `TextureAsset.rgba` и импортная CPU-декомпрессия для некоторых `.gtex` путей ещё существуют; удаление GPU-дубликатов не означает отмену всей CPU-подготовки.
- Прямое GPU-тестирование BC6H/BC7, SNORM, 3D/cubemap/depth nodes, render-target resize/device loss, комплексные Render Graph hazards и визуальный регресс на сцене не входят в выполненные аппаратные тесты.
- Сопоставимое профилирование FPS и CPU/GPU времени до/после на одной сцене не проведено; отсутствие регрессии производительности поэтому не доказано.

Документ описывает фактический поддерживаемый runtime-путь и ограничения, а не объявляет полную миграцию всех видов Shader Graph ресурсов завершённой.
