# SSRTGI: test_terrain, камера 1, 2560×1440

Цель: **140 FPS полной отрисовки редактора, то есть 7.143 мс на кадр**. Цель не достигнута: в парном editor A/B — **39.88 → 45.16 FPS** при тех же настройках. Не считать FPS как обратное времени GI или суммы GPU-pass; не уменьшать G-buffer/output, не выключать тени, SSR, fog или GI. Штатный RGB SSRTGI-буфер — 640×360; размер сохранён.

## Контрольная сцена

- NVIDIA GeForce RTX 4070 Ti, Vulkan, NVIDIA 581.80, Debug.
- `assets/scenes/test_terrain.ges`, сохранённая закладка редактора **1**, а не ракурс прежнего WebRay probe. Камера свободная: `[94.540215, 3.331926, -41.794415]`, yaw `-57.726143`, pitch `-0.2419492`, FOV 50°, near/far 0.1/500.
- SSRTGI RGB + Proxy BVH + accumulation, render scale 1.0, SSR/temporal SSR и fog остаются активны; TAA off согласно сохранённому профилю. Headless воспроизводит первый ракурс и те же render prefs, фиксирует demo time 1.15 и начало STBN с кадра 0. Он не включает desktop UI/Present.
- Живой baseline: редактор borderless на нативном 2560×1440, Immediate, 600 кадров, 149 пар GPU-замеров. <code>target/ssrtgi-first-camera/editor-baseline/artifacts/profiler_history.csv</code>. Обычный оконный CSV 2560×1397 не считается acceptance.

| Baseline редактора | p50, мс | p95, мс |
|---|---:|---:|
| Present interval | 24.782 | 26.049 |
| Сумма GPU-pass | 22.691 | 23.746 |
| GI Trace | 14.984 | 16.043 |
| GI Apply | 0.316 | 0.336 |
| Сумма GPU-pass за вычетом GI Trace+Apply | 7.368 | 7.692 |
| CPU encode | 8.207 | 9.059 |
| CPU prepare | 4.822 | 5.040 |

Wall FPS = **41.74** (обратное среднему Present interval 23.957 мс). Не прибавлять вложенные CPU-таймеры, а ожидание acquire не считать независимой CPU-работой. `7.368/7.696` — арифметика по тем же кадрам, не рендер с выключенным GI. Остальные крупные GPU-pass p50: G-buffer 1.373 мс, CSM 1.119, SSR 1.089, opaque 0.803, fog 0.743, shadow TAA 0.626. CPU `cull_data` 3.336 мс, включает `graph_bucket` 1.285 мс. Вложенный `encoder_finish` 2.95/3.74 мс. Отдельная cull-диагностика (не timed series), p50: graph buckets 1.30, forward/shadow planning 0.84, graph draw prep 0.31, shader setup 0.30 мс.

## Где тратится GI Trace

Специализации диагностики записывают счётчики в RGBA16Float, не подменяют тайминги production-pass. Кадр 24, 230400 texels:

| Метрика | Packed median | 16-bin SAH |
|---|---:|---:|
| Валидные GI receivers | 175938 | 175938 |
| Screen hits | 5988 (3.40%) | 5988 |
| Proxy fallback calls | 169950 (96.60%) | 169950 |
| Sky после промаха BVH | 59 | 59 |
| NEE visibility calls | 98744 | 98744 |
| Closest AABB tests/ray, p50 / p95 | 95 / 115 | 61 / 77 |
| Closest primitive tests/ray, p50 / p95 | 27 / 35 | 25 / 33 |
| Shadow AABB tests/call, mean | 30.31 | 4.04 |
| Shadow primitive tests/call, mean | 3.16 | 2.01 |

Median: около 16.76 млн closest AABB, 5.50 млн closest primitive и 2.99 млн shadow AABB tests в этом кадре. Screen march: в среднем 6.76 coarse depth taps и 0.14 bisection taps на receiver; это счётчики работы, не миллисекунды. Малый процент screen hits сам по себе не разрешает пропустить screen march.

## Первое A/B: только topology

В каждом режиме 3×96 timed frames после 24 прогревочных, один renderer/GPU workload одновременно, порядок ротировался, диагностика и readback в измерениях выключены. Ниже медиана p50/p95 трёх запусков; GPU span включает промежутки между outer timestamps, serial host включает явный `Device::poll`, оба **не** desktop Present.

| Режим | GI Trace p50/p95, мс | Whole headless GPU span p50/p95, мс | Serial host p50/p95, мс |
|---|---:|---:|---:|
| Median + прежний stack | 15.156 / 15.589 | 28.508 / 30.920 | 38.980 / 40.953 |
| 16-bin SAH + прежний stack | 14.716 / 14.966 | 28.038 / 29.761 | 38.598 / 40.336 |

11 700 proxies в обоих режимах, median 1 146 496 B, SAH 1 125 472 B. Cold BVH build ≈2.5/≈10 мс, глубина 12/16; на неподвижной камере нет rebuild. Несмотря на сокращение работы, выгода SAH лишь ~0.44 мс GI median; значение default не переключено. SAH и median дали полное совпадение raw GI, depth и final BGRA на кадрах 39, 40 и 55 при статике и в отдельном camera cut с первой на вторую закладку (18 файлов). Cut поменял 2 934 380 / 3 686 400 экранных depth samples; 120 766 пикселей перешли из sky в geometry. GI history у 181 651 валидного texel сразу после cut = 1, через 15 кадров = 16.

## Второе A/B: точные варианты общего Proxy traversal

Структура median, тот же workload, по 3×96 timed frames. Threaded переходит по preorder escape index без локального стека; порядок обхода и формат/размер arena сохранены, смысл одного link поля меняется только при opt-in. Vector-box оставляет layout прежним, рассчитывает OBB slabs вместе; тот же порог параллельности, интервалы и правила nearest/shadow. Ни одна опция не включена по умолчанию.

| Median topology + | GI Trace p50/p95, мс | Whole headless GPU span p50/p95, мс | Serial host p50/p95, мс |
|---|---:|---:|---:|
| Прежний stack + scalar slabs | 15.091 / 15.780 | 24.612 / 25.519 | 32.688 / 33.833 |
| Threaded + scalar slabs | 13.361 / 13.487 | 22.423 / 23.087 | 30.546 / 31.498 |
| Прежний stack + vector OBB slabs | **13.145 / 13.280** | **22.328 / 22.950** | 30.589 / 31.722 |
| Threaded + vector OBB slabs | 13.239 / 13.427 | 22.252 / 23.762 | 30.191 / 33.158 |

В комбинированном варианте один повтор дал GI p50 7.116 мс, остальные 13.239 и 13.243; все включены, причины режима не установлены. Vector-box отдельно стабилен (GI p50 13.151, 13.145, 13.130): **−12.9% GI Trace p50, −9.3% headless GPU span p50**, лучше tail, без смены node ABI. Это рекомендуемый opt-in, не доказательство 140 FPS.

Проверки: физический GPU fixture, 17 nearest/normal/material/exact-tie/bounded-any-hit лучей в каждом из 8 режимов. Для эквивалентных traversal/slab вариантов совпали и 4 счётчика работы. Обычный renderer suite: 1059 passed, 0 failed, 35 ignored; GPU fixture запущен отдельно. На terrain все 54 сравнения raw GI/Depth32Float/BGRA (статический кадр, cut и settle) совпали побайтно. Новый default против прежнего probe также 18/18 exact.

## Приёмка: реальные Present intervals редактора

Один Debug executable, обычное окно редактора borderless 2560×1440, Immediate, 600 Present intervals и 149 валидных GPU pairs на вариант. Использована копия тех же camera/render prefs; у основного файла SHA не изменился. Для повторного замера временный opt-in auto-export записывал ту же историю профайлера **после** заполнения кольца (не ранее кадра 780); этот код и тестовый бинарник не входят в обычный editor. На захват UI окна полагались только в первом baseline; проверка изображения вариантов — также побайтовые readback и визуальные пары из независимого probe.

| Метрика | Median, scalar | Median, vector-box |
|---|---:|---:|
| Present p50/p95, мс | 26.030 / 27.791 | 23.855 / 25.149 |
| GPU-pass sum p50/p95, мс | 22.992 / 24.034 | 20.845 / 21.615 |
| GI Trace p50/p95, мс | 15.115 / 15.745 | 13.155 / 13.323 |
| GPU-pass sum за вычетом GI p50/p95, мс | 7.546 / 8.297 | 7.388 / 8.190 |
| CPU encode p50/p95, мс | 8.545 / 9.245 | 8.723 / 9.416 |
| Wall FPS (1000 / mean Present interval) | **39.88** | **45.16** |

**+13.2% wall FPS, но до цели не хватает 94.84 FPS / 16.71 мс Present p50.** Это по одному парному desktop-прогону; устойчивость направления подтверждает независимый 3×96 GPU A/B. Нулевые rebuilds в обоих desktop-прогонах.

Исходные CSV: `target/ssrtgi-first-camera/editor-acceptance-median/artifacts/profiler_history.csv` и `target/ssrtgi-first-camera/editor-acceptance-vector-box/artifacts/profiler_history.csv`; сводка `target/ssrtgi-first-camera/editor-ab-stats.json`. Raw terrain work parity: 27/27 exact между median и тремя кандидатами (paths, closest, shadow; 3 кадра × 3 страницы на вариант). Визуальные пары — `target/ssrtgi-first-camera/candidate-quality-comparison.png` и `target/ssrtgi-first-camera/candidate-cut-comparison.png`.

## Что требуется для 140 FPS

Для полного кадра 7.143 мс недостаточно оптимизации одного GI. В старом профиле даже арифметический остаток GPU-pass без GI — 7.368 мс p50, а CPU encode — 8.207 мс p50 отдельно. Для внесения хотя бы 3 мс GI потребуется уложить остальной GPU critical path примерно в 4.1 мс, затем подтвердить CPU/Present; это бюджет, не оценка достигнутого FPS.

1. Проверить cache **геометрического** Proxy hit/t/ID по 64-фазному STBN на стабильной карте. Принимать только совпадающие camera/scene generation и точный receiver depth/normal; всегда повторять screen march, не кэшировать динамический свет/материал. Экранные и Shadow NEE решения проверять отдельно. Один payload RG32Uint для 640×360×64 — около 118 MB до метаданных; измерить реальный hit rate, лимиты и VRAM до принятия layout. Такой cache здесь **не реализован**.
2. Отдельно сокращать CPU encode/cull-graph draw preparation и GPU G-buffer, CSM и SSR по измерённым этапам. CPU visibility и draw setup должны видеть текущую камеру; не возвращать пропуск обновления инстансов при движении/неподвижности.
3. Повторить editor Present A/B на 1440p, больше одного ракурса, с движением камеры и объектами/ветром. Не подменять позиционную/визуальную корректность checkerboard: текущий RGB history не репроецируется, пропуск лучей меняет STBN sampling и сходимость.

## Запуск оптимизированного профиля

`.\scripts\run_ssrtgi_proxy_exact.ps1` включает только проверенный preset median + vector-box для процесса редактора. В движке выбрать SSRTGI RGB и Proxy BVH; для замера `test_terrain` нажать `1`, оставить 2560×1440 и scale 1.0, открыть профайлер и включить GPU. Обычный запуск остаётся без экспериментов. Флаг `GRAPHON_PROXY_BVH_VECTOR_BOX=1` действует на общий Proxy shader в этом процессе, поэтому не считать его новым default любого другого GI-режима.

## Повторение

Из корня репозитория, после Debug-сборки `transport_scene_probe`. Передать явную **копию** editor settings с реальными scene bookmarks; команды не изменяют оригинальные prefs и не открывают редактор. Для Present нужен отдельный обычный запуск редактора и полный profiler CSV.

```powershell
scripts/ssrtgi_first_camera.ps1 -Settings <editor-settings-copy.yaml> -Out <new-dir>
scripts/ssrtgi_first_camera.ps1 -Settings <editor-settings-copy.yaml> -Out <new-audit-dir> -Warmup 16 -Frames 16 -Trials 1 -Audit
scripts/ssrtgi_first_camera.ps1 -Settings <editor-settings-copy.yaml> -Out <new-static-dir> -Frames 32 -Trials 1 -Capture
scripts/ssrtgi_first_camera.ps1 -Settings <editor-settings-copy.yaml> -Out <new-cut-dir> -Frames 32 -Trials 1 -Capture -Cut
py -3.12 scripts/ssrtgi_first_camera_report.py <new-dir> --out <report.json>
```
