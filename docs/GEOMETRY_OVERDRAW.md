# Depth prepass: устранение повторной работы GPU

## Что меняется

1. Однофазный culling уже использовал историю до начала Depth. Если штатный `depth_pyramid` дальше перепишет тот же набор mip-уровней `rt.occlusion_hiz`, промежуточный MAX Hi-Z не строится. Это отдельная приватная текстура culling, не основная depth pyramid для GTAO/композита. В two-phase текущий Hi-Z нужен позднему culling и сохраняется. Если история не запланирована (например, `GRAPHON_SG_SKIP=depth_pyramid`), сохраняется прежняя запись. Не меняются очистка/Load depth, MIN/MAX bounds и история G-buffer.
2. Камерный depth-only shader заведомо делает `discard` для положительного `Object.params6.z` (mesh fade). У CPU-owned SG/default section draw хранится доказательство для **всей** структурной группы, независимо от camera culling и LOD. Количество подходящих членов бакета обновляется по существующему журналу изменений: неподвижная сцена не сканируется заново. Полностью пустой по глубине draw не кодируется. Ни один shading draw не исчезает.

| Случай | Камерный depth draw |
|---|---|
| Opaque/Forward, встроенная или generated SG depth-геометрия; все члены source bucket имеют положительное конечное нормальное fade distance | Пропускается до обработки вершин |
| В бакете есть хотя бы один не-fade член, NaN, infinity, subnormal, отрицательное значение или ноль | Не пропускается. WGSL может округлить subnormal к нулю |
| Raw WGSL, неизвестный graph/params, GPU-generated scatter или обычный PBR indirect region | Прежний путь; нет достаточного доказательства для всего draw |
| Glass, refraction, MaterialPass, shadow, motion | Прежние списки и условия. Depth, нужная другим материалам, не отключается |
| Смена материала, удаление, смена схемы, пропуск ревизии | Пересчёт затронутого членства, либо полное перестроение по существующей политике |

**Почему остались G-buffer и Forward:** в первом проходе Forward-геометрия создаёт маску материала, depth, velocity и данные для следующих экранных проходов. Во втором считается освещение и записывается цвет. Их одинаковая геометрия не означает одинаковый результат. Не менялись LOD, alpha hash, качество, разрешение, шейдинг, порядок draw и пользовательские параметры.

## Измерения

Исходный `master`: `0733d151`. Windows, RTX 4070 Ti / Vulkan, обычный Debug editor; `test_terrain.ges`, сохранённая камера №1 `[94.540215, 3.331926, -41.794415]`, 2560×1440, scale 1, GI/VSync off, один encoder. Каждый запуск начинался с отдельной копии одинаковых prefs. Два запуска на вариант по 600 кадров после прогрева; timestamp-запуски отдельно от throughput, только строки с реальным GPU sample. A = только Hi-Z, B = только depth discard. Контроль/варианты измерены на одном бинарнике; тестовые переключатели и автоэкспорт не входят в обычную поставку.

| Метрика (мс) | Контроль, запуск 1 / 2 | A+B, запуск 1 / 2 |
|---|---:|---:|
| Present p50, без timestamps | 8.748 / 8.758 | 8.448 / 8.535 |
| Present p95, без timestamps | 9.461 / 9.505 | 9.134 / 9.139 |
| CPU encode p50, без timestamps | 4.475 / 4.456 | 4.914 / 4.677 |
| GPU total p50 | 7.672 / 7.557 | 7.236 / 7.175 |
| GPU total p95 | 8.051 / 7.791 | 7.806 / 7.409 |
| Depth GPU p50 | 0.397 / 0.404 | 0.019 / 0.019 |
| G-buffer GPU p50 | 1.380 / 1.379 | 1.377 / 1.375 |
| Forward opaque GPU p50 | 0.809 / 0.806 | 0.806 / 0.808 |

Изолированный Depth p50: A = **0.282 / 0.280 мс**, B = **0.137 / 0.136 мс**. Ускорение всего кадра меньше: ~114→117–118 FPS по обратному медианному интервалу Present. CPU encode не ускорился; 140 FPS не достигнуты.

| GPU-счётчик, Depth | До | После |
|---|---:|---:|
| Direct indexed draws / instance count | 48 / 10 069 | 6 / 6 |
| Обработанные по командам индексные ссылки | 1 456 698 | 81 786 |
| Аппаратные vertex shader invocations | 506 599 | 39 682 |
| Аппаратные fragment shader invocations | 20 252 547 | 2 912 108 |
| Clipper invocations | 485 566 | 27 262 |
| MAX Hi-Z dispatch / workgroups, за кадр | 24 / 153 692 | 12 / 76 846 |

Трасса команд: G-buffer сохранил 48 indexed draw, Forward 42, transparent depth 2. Аппаратные счётчики сняты отдельным Vulkan pipeline-statistics query; FS invocations включают служебные вызовы и **не являются числом уникальных пикселей**. Forward в обоих вариантах: 466 917 VS, 11 121 115 FS.

## Паритет и воспроизведение

- Неинструментированный GPU probe исходной и новой реализации: побайтовое сравнение девяти дампов final color, depth и GI для каждой из последовательностей static/camera cut (18/18).
- Отдельная диагностическая сборка: контрольные суммы восьми таргетов (GBuffer0/1/2, velocity, material mask, main depth, screen, GI) до, на и после camera cut совпали при 2560×1440 и нечётном 1553×843 (48/48). Отдельно содержимое `depth_fade` не читалось: у частной текстуры нет COPY_SRC.
- Локальные необработанные результаты: `target/geometry-overdraw/` (игнорируется Git): `editor-results.json`, `ab-trace/result.json`, `pipeline-stats/result.json`, `ab-quality/result.json`, `attachments-targets/result.json`, отдельные CSV, бинарные дампы и логи. Из обычного Debug соберите `graphon_app` и `transport_scene_probe`; штатный экспорт панели «Профайлер» и `transport_scene_probe terrain-raster-first static <outdir>` позволяют повторить замеры текущей реализации.

## Проверка итоговой сборки без диагностического кода

- Debug: editor, transport_scene_probe, occlusion_smoke, material_pass_smoke, mesh_blend_smoke и hashed_alpha_smoke собраны. Полный `cargo test --locked -p graphon_render --lib`: **1076 passed, 0 failed, 37 ignored**. Проверены в том числе mixed→all-fade→mixed, переключение материала без перестроения membership, raw shader fail-open, ноль/NaN/inf/subnormal, пропущенная стадия истории.
- Final vs сохранённый исходный probe: 18/18 побайтовых совпадений static/cut. В отдельной копии terrain с `two_phase: true` оба варианта реально выполнили early+late depth и обе Hi-Z цепочки, 9/9 дампов совпали при смене камеры. При `GRAPHON_SG_SKIP=depth_pyramid` в обоих вариантах оставлена ровно одна fallback MAX Hi-Z цепочка (12 dispatch), 9/9 дампов совпали.
- Hardware smokes: Forward SG mesh blend (живая смена fade), motion, late Forward resolve и MaterialPass geometry→fullscreen прошли. Отдельный GRAPHON_STRICT_GRAPH_SMOKE также прошёл (raw history / Post coverage). Прозрачная глубина не потеряла ни одного draw. Тесты совместимых путей не доказывают, что проверена каждая произвольная пользовательская сцена.
- Ручка обычного редактора «Профайлер → Экспорт», без стендовой автозаписи/переключателей: 600 кадров без timestamps, Present p50/p95 **8.158/8.495 мс** (≈122,6 FPS по p50); отдельные 600 с timestamps, 149 валидных замеров, GPU p50/p95 **7.190/7.257 мс**, Depth/G-buffer/Forward p50 **0.019/1.378/0.809 мс**. Эти более долгие прогревы не используются как оценка A/B выигрыша.
- **Полная GPU-приёмка не зелёная.** В `occlusion_smoke.rs:716` sectioned fully opaque hashed core: ожидалось 5 (culled), получено 4 (восстановлен в late). Ошибка одинаково воспроизводится в контроле с A/B выключенными и в итоговой сборке; отдельный бинарник smoke от исходного commit не проверялся. Перед этой ошибкой recovery давала 0 отличавшихся пикселей. В общем `hashed_alpha_smoke.rs:1580` ShadowVis зарегистрировал 4735 тёмных пикселей при 43117 пикселях среза кроны (ожидалось >5389); отдельный A/B на одном Debug бинарнике воспроизвёл те же числа и exit 101 с обеими оптимизациями включёнными и выключенными. Снимки `shadow_vis.png` побайтово совпали (SHA-256 `9da7a274552f2c0be8d79584c70115e4690f23b5aca25a64cf7a8b89f39c59c5`; логи и снимки в `target/geometry-overdraw/hash-triage-*/`). Оба assert сохранены, без изменения порогов или качества.
