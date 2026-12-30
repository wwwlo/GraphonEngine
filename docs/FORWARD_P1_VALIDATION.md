# Forward P1: реализация и приёмка 30.12.2026

## Итог и ограничения

- **Однократная геометрия/материал:** реализован сертифицированный путь Forward Fill Reuse для экранно-независимых generated Custom Lighting/Unlit. Полноточный цвет `emissive+customDiffuse` пишется во время обязательного Fill, а отдельный Forward Lit не выполняется. Новый полноэкранный буфер не создаётся. Режим `GRAPHON_FORWARD_FILL_REUSE=1` — эксперимент *выключен по умолчанию*: дополнительный HDR MRT на перекрывающихся поверхностях увеличил GPU p50 на 0,23–0,32 мс в изолированном активном контрольном сценарии. Общий PBR/CSM/HalfLambert/SSS, поздние экранные источники, Free и неоднозначное покрытие остаются штатными двухпроходными. Полное устранение повторной обработки всех Forward-материалов не завершено: простая переадресация на квантованный G-buffer меняет точность материала и освещения.
- **HDR mip-пирамиды:** для доказанно экранно-независимого Weighted OIT (включая анализ reachable WGSL entrypoints через Naga) пропускаются обе цепочки старших mip, 20 downsample render passes на 1080p и 1440p. Обязательная копия mip0 сохранена. При переходе в Sorted/Hybrid задолженность достраивается до первого раннего чтения предыдущего кадра, включая GlassDepth. Неизвестный порядок стадий и пользовательские Particle Graph оставляют eager режим. `GRAPHON_OIT_DEFER_HDR_MIPS` после приёмки включён по умолчанию; выключение после перезапуска возвращает старый путь. Экономия не освобождает выделения mip-ресурсов.
- **K8:** точная f32 device depth сохранена; u32 идентификаторы упаковываются lossless в 8/16/32 бит по гарантированному диапазону реально подготовленных draw/primitive IDs. Не пересортировываются n≤1 и уже упорядоченные записи; физический валидный префикс и логические rank сохранены. Независимые атомарные lanes, повышение ширины немедленно; снижение после 120 стабильных кадров. При невозможности размещения K8 — K4, затем Sorted; переполнение по-прежнему включает Sorted в том же кадре. Ограничения storage binding сохраняются, например устройство с максимальным binding 128 МиБ может выбрать K4 при 1440p. Compact ID включён по умолчанию; API для A/B `Renderer::set_hybrid_refraction_compact_ids`.

## GPU замеры

Полный A/B — [FORWARD_P1_BENCHMARK.md](FORWARD_P1_BENCHMARK.md). 16 560 измеренных кадров (3 600 исходных + 10 800 final main + 1 440 certified + 720 повтор). RTX 4070 Ti Vulkan 581.80, Debug; offscreen production `Renderer::render_batched`, 60 warmup + 360 измеренных кадров на arm, 1440p ABBA, 1080p AB и повтор actual. Это время GPU, не частота представления и не native frame pacing.

| 1440p | GPU p50/p95/p99 OFF → ON, среднее двух arms (мс) |
|---|---|
| test_terrain камера 1 | 16.399/16.873/17.198 → 16.380/16.897/17.163 |
| Forward HalfLambert камера 1 | 17.168/17.598/17.741 → 17.137/17.633/17.829 |
| Hybrid камера 3, 5 слоёв | 12.905/13.618/13.865 → 12.989/13.592/13.804 |
| OIT | 7.290/7.457/7.520 → 7.419/7.635/7.832 (нестабильный G-buffer/фон) |

- OIT сумма copy+две mip-цепочки p50: 1440p 0.105472 → 0.035840 мс (обе пары), 1080p 0.071680 → 0.021504 мс. Прямой выигрыш 0.069632/0.050176 мс. Повторяемого выигрыша общего FPS 1440p не утверждаем.
- K8 камера 1 1440p: 250 676 432 → 162 202 832 B, −84.375 МиБ; камера 3, 5 слоёв: 250 680 128 → 191 697 728 B, −56.25 МиБ. 1080p −47.461/−31.641 МиБ. Фактическое резервирование WDDM процесса в этих прогонах не уменьшилось; GPU p50 на видимом Hybrid примерно +0.084 мс, p95/p99 неоднозначны. Повторный 1080p camera1 ON/OFF p95 11.597/11.606 мс; исходное изменение порядка +0.8 мс не воспроизводится.
- Certified Unlit 1440p: Forward Lit 0.043008 мс исчез, но Fill 1.194 → 1.475 мс. GPU p95 4.604→4.815 и 4.582→4.783 мс. Именно поэтому режим не активирован автоматически.
- Все 28 сравнений итогового RGBA8 и TransparencyPath — побайтное совпадение, ноль изменённых пикселей. Стандартная сцена, материалы и камеры не менялись.

## GPU паритет и тесты

21 двухкадровый A/B сценарий (full raw HDR, depth, G0/G1/G2, velocity) — байт-в-байт. Восемь позитивных свидетельств нового пути: Custom, Unlit, CustomHdr (peak 12.53906), CustomAlphaSolid/Clip/Hash, CustomWind, CustomSkinMorph. Alpha solid/clip/hash coverage 1444/722/721. Остальные, включая stock PBR, Metallic, mirrored Back, native/Free, SSS, decal, tess, mixed coplanar — контроль штатного fallback, **не доказательство универсального ускорения**.

OIT Auto→Auto→Sorted→Auto→Sorted: каждый HDR/depth/velocity точный, десять старших уровней двух пирамид точно восстановлены в каждом Sorted кадре. K8 image 8→16→16→16 vs32 точный; диапазон расширен 2→27 draw /72→972 indices; overflow max10, 1374 pixels, затем recovery max4. Независимый GPU-тест packing/rank 3120 записей, K4/K8, coplanar ties, overflow/recovery. 1286 renderer + 11 config зелёные; финальные GPU-группы 15 тестов, отдельно SPOM 2 и compact skin 1 прошли на предыдущем встроенном билде с тем же материалом и K-buffer кодом. Полная матрица всех произвольных Free/custom графов не доказана — вне сертификата используется исходный путь.

Сырые данные и логи: `C:\Users\Lis\GraphonEngine-QA-archive\2026-12-30\forward-p1` (aggregate.json, BENCH_REPORT.md, runs, p1-final-*.log, p1-render-suite-final.log). Первоначальный тест с двумя независимыми Vulkan Device падал при teardown; единый Device/Queue и явное GPU idle устранили это, результаты получены без ошибки. Ошибка импортера Free Light от двух fragment-entry устранена отдельной ленивой специализацией обычного одно-entry WGSL.

## Финальная сборка (после изменения defaults)

`cargo build -p graphon_app --bin graphon_app --bin screenshot --bin hybrid_refraction_bench` Debug exit0, 2m10s. `target/debug/graphon_app.exe` SHA256 `E36555A4C92ED94E09FCD8D589716C9FFFE1514C118A1611EA8D8C23BFB8C8FC`; `screenshot.exe` SHA `8ADC3A734FA801FD723FF6521692B320AF16675BB128C2B84CB1233108CFE40F`, bench SHA `1EE95A27E24D354C6512DCA556FA2B4FB3EBA0850FC2402A0C31460760E1D8F3`. Отдельная финальная проверка `transparency_debug` 6/6, включая деформацию и предыдущий слой. Native application bench с defaults без обеих env-переменных, 1080p 30 кадров/10 warmup, фактический Weighted OIT: присутствуют `scene color copy`, `weighted OIT`, нет `scene color mips`/`gi applied mips`. Это контроль маршрута, не дополнительный A/B. 13/13 защищённых файлов совпали с хешами перед работой (сцена, .gei, материалы, editor_settings.yaml, profiler CSV). Коммит/push не выполнялись.
