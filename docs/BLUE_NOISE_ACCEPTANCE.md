# Приёмка Blue Noise Generator · 18 декабря 2026

**Стенд:** Windows, NVIDIA GeForce RTX 4070 Ti, Vulkan, NVIDIA 581.80. Профиль Cargo: Debug (test / optimized + debuginfo), не Release. Без push и без изменения настроек драйвера.

## Исполнение и формат

- В поставочном cooked-кэше сохранены исходные R16 UNORM, mip и слои. Проверены GPU-readback **2048** исходных 16-битных значений и нормализованное чтение восьми разных слоёв в WGSL через тот же резолвер ресурса, который вызывает Shader Graph. Файл открылся без исходника. В двухслойном R8 примере прочитаны значения из второго mip обеих GPU-секций.
- Обработка отличает layerCount=0 от layerCount=1, отклоняет перекрытия и обрезанные уровни, сохраняет младшие биты неквадратного grayscale PNG16. [Khronos KTX-Software 4.4.2](https://github.com/KhronosGroup/KTX-Software/releases/tag/v4.4.2): `ktx validate -e` подтвердил реальный экспорт (код 0). [Проверенный KTX2](blue_noise_acceptance/r16-array.ktx2): 16×16×8, первый texel слоя k = 10001+k (контроль младших битов).
- White/IGN: compute-референсы; Optimized, Perceptual, Multiscale, Anisotropic и STBN: GPU для глобальной Fourier-проекции, CPU для sampling, sparse swaps, рангов и пространственной регуляризации STBN. Classic/Void-and-Cluster: CPU. Отсутствие поддержки R16Unorm не приводит к тихому переходу на RGBA8. Запрашиваемый явно эскиз/совместимый цветной material preview остаётся 8-битным.

## Спектральная проверка

Seed 11, 37, 105. Пространственная энергия: сумма мощности при 0 < |k|/N < 0,1, делённая на всю AC-мощность; контроль White генерируется с тем же seed. Порог для изотропных режимов: < 0,85× White; 2-я угловая гармоника < 0,20. Шов: средний квадрат разности соседей через край относительно среднего внутренних рёбер, допустимо 0,55–1,55. Пространственный N=64, STBN 32×32×16.

| Алгоритм | Низкочастотная доля | Анизотропия | Шов X/Y относительно внутренних рёбер |
|---|---:|---:|---:|
| Classic | 0.00000–0.00000 | 0.00491–0.02291 | 0.75701–1.13262 |
| VoidAndCluster | 0.00000–0.00000 | 0.00504–0.02536 | 0.89721–1.13135 |
| Optimized | 0.00305–0.00330 | 0.00089–0.00114 | 0.77173–1.12372 |
| Perceptual | 0.00308–0.00345 | 0.00106–0.00298 | 0.71714–1.17092 |
| Multiscale | 0.00722–0.00773 | 0.00079–0.00145 | 0.77304–1.14596 |

Для сильной направленной анизотропии измерено 0.44243–0.44344 (порог > 0,20). Доля низкой временной энергии STBN: **0.05231–0.05333** против **0.18473–0.18892** у White (частоты |f|/T < 0,125, включая DC относительно общего среднего). Отношение temporal wrap/interior: 0.96207–1.00223. Также проверено подавление низких пространственных частот в среднем по слоям. Гистограммы всех слоёв совпадают у CPU/GPU. Максимальная абсолютная ошибка комплексного поля GPU vs CPU: 16x16x1 = 0.00000018, 16x16x8 = 0.00000022.

## Производительность

Три измерения на конфигурацию, seed=11, R16, 256 итераций (2 прохода Fourier). Чередуется порядок CPU/GPU. Числа ниже: **медиана end-to-end, миллисекунды**, включая sampling, оптимизацию с upload/readback/перераспределением рангов, FFT-анализ и упаковку значений. Диск, экспорт PNG и рисование UI исключены. Проекция вложена в `optimization_ms`, не складывать их дважды. Устройство уже готово, как в редакторе. Устройство/адаптер в новом процессе: 395.461 мс; отдельные первые два GPU-заказа Optimized 64² на таком устройстве: 39.468 и 37.738 мс. Это не сброс дискового кэша драйвера.

Пары — **CPU / GPU Fourier + CPU ranks**. [Все 186 измерений, включая разбивку](blue_noise_acceptance/benchmark.csv).

| Сторона | Classic CPU | Void-and-Cluster CPU | Optimized | Perceptual | Anisotropic | Multiscale |
|---:|---:|---:|---:|---:|---:|---:|
| 16 | 1.45 | 2.17 | 1.78 / 7.55 | 1.76 / 10.23 | 1.72 / 8.49 | 1.72 / 9.03 |
| 32 | 6.62 | 9.28 | 7.50 / 12.78 | 7.34 / 13.61 | 7.39 / 12.94 | 7.32 / 14.03 |
| 64 | 30.72 | 39.86 | 32.04 / 38.38 | 32.98 / 38.03 | 32.41 / 37.50 | 32.38 / 40.62 |
| 128 | 161.59 | 183.68 | 166.86 / 172.33 | 168.65 / 173.10 | 164.96 / 169.19 | 165.83 / 172.82 |
| 256 | 926.38 | 861.89 | 919.79 / 914.82 | 948.92 / 925.39 | 924.62 / 920.95 | 923.18 / 929.67 |
| 512 | 6341.83 | 4472.01 | 5737.84 / 5738.63 | 6230.02 / 6014.34 | 5878.60 / 5979.93 | 6159.77 / 6229.02 |

**STBN 128×128×64:** 10823.50 / 10674.43 мс end-to-end, проекция 653.41 / 503.17 мс. Для 2D ускорение total (CPU/GPU) от 0.17× до 1.04×; для фазы проекции, включая пересылки и ranking: 0.01×–1.26×. Значение <1 означает замедление. Это один конкретный стенд, не прогноз FPS игры.


**Отдельная Fourier-микропроверка.** Forward + amplitude projection + inverse над одинаковым детерминированным синтетическим полем. Нет CPU sampling, ранжирования или сортировки. CPU f64; GPU f32, включая выгрузку/загрузку и ожидание readback. Setup — отдельно, далее прогрев и медиана трёх проходов на переиспользуемых буферах. Не время одних GPU kernels.

| N×N×T | Setup GPU, мс | CPU, мс | GPU + transfer, мс |
|---|---:|---:|---:|
| 16²×1 | 13.145 | 0.014 | 1.026 |
| 32²×1 | 4.095 | 0.051 | 0.726 |
| 64²×1 | 3.982 | 0.263 | 1.172 |
| 128²×1 | 4.253 | 0.931 | 0.845 |
| 256²×1 | 8.670 | 4.893 | 1.372 |
| 512²×1 | 6.590 | 20.708 | 3.399 |
| 128²×64 | 9.747 | 94.843 | 11.922 |


Один scratch на CPU (max(side, period)), переиспользуемые field/readback/host/биндинги на GPU; нет пересоздания этих буферов между проходами одного заказа. После установки GPU amplitude table не удерживается её дубликат f64. **По умолчанию CPU**: GPU включается явно, один замер на RTX не задаёт универсальный cutoff.

## Editor / воспроизведение

[Проверенный кадр фактического окна генератора](blue_noise_acceptance/editor.png) получен с GPU из production egui window, 1440×900, после кликов по GPU checkbox и Generate через реальный egui input и завершения фоновой задачи. Отдельная проверка видимости на 1280×720 и 3840×2160. Это offscreen-окно, не ручная проверка OS-ввода, диалогов файлов или desktop swapchain. Устранена коллизия идентификаторов трёх ScrollArea.

- `cargo test --locked -p graphon_app --lib blue_noise:: -- --test-threads=1`
- `cargo test --locked -p graphon_app --lib texture_import::tests`
- `cargo test --locked -p graphon_app --lib blue_noise_hardware_spectral_and_runtime -- --ignored --nocapture`
- `cargo test --locked -p graphon_app --lib blue_noise_editor_visual_gpu -- --ignored --nocapture` (опционально `GRAPHON_BLUE_NOISE_CAPTURE` для PNG)
- `cargo test --locked -p graphon_app --lib blue_noise_hardware_bench -- --ignored --nocapture --test-threads=1`

- `cargo test --locked -p graphon_app --lib blue_noise_hardware_projection_bench -- --ignored --nocapture` (чистая Fourier-фаза)

Фактически: suite: 15 passed, 5 ignored; import: 10 passed, 1 ignored; hw: 1 passed, 0 ignored; reference: 1 passed, 0 ignored; visual: 1 passed, 0 ignored. Игнорируемые аппаратные проверки запускаются отдельно. Эта матрица не является сертификацией всех форматов KTX2, устройств и backend.

## Завершение исходного ТЗ: редактор, фактическое A/B и ассеты

**Новый производственный набор**, CPU reference, seed 37. Параметры фиксированы
генератором фикстур; у большинства 256 sparse iterations, Anisotropic использует
пресет. Числа ниже получены на Windows в test/Debug, единица времени — мс.
FFT — CPU анализ готовых пикселей (пространственная статистика среза 0,
временная корреляция всех кадров). Эти одиночные времена описывают эту сборку, а
не новую оценку преимущества над GPU. Повторные сравнительные измерения CPU/GPU
приведены в исторической таблице выше.

| Алгоритм | Форма | Low AC | Пик, cycles/texel | Анизотропия | Sampling | Optimization | FFT+метрики | Export |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Classic | 16²×1 | 0.000006 | 0.437500 | 0.108825 | 1.638 | 0.007 | 0.096 | 0.465 |
| VoidAndCluster | 32²×1 | 0.000005 | 0.406250 | 0.078271 | 9.625 | 0.000 | 0.263 | 0.456 |
| Optimized | 64²×1 | 0.003041 | 0.359375 | 0.000815 | 29.415 | 1.848 | 0.933 | 0.280 |
| Perceptual | 128²×1 | 0.003044 | 0.492188 | 0.000934 | 158.489 | 8.418 | 4.783 | 0.349 |
| Anisotropic | 256²×1 | 0.002995 | 0.363281 | 0.269502 | 943.126 | 107.941 | 15.008 | 2.389 |
| Optimized | 512²×1 | 0.002976 | 0.349609 | 0.000143 | 6743.187 | 153.444 | 62.084 | 9.343 |
| Spatiotemporal | 128²×64 | 0.003038 | 0.328125 | 0.014884 | 10726.233 | 741.475 | 7.818 | 2.004 |
| Multiscale | 64²×1 | 0.007224 | 0.359375 | 0.001300 | 30.980 | 1.884 | 0.970 | 0.618 |
| White | 64²×1 | 0.016718 | 0.468750 | 0.252015 | 0.029 | 0.000 | 0.993 | 0.571 |
| InterleavedGradient | 64²×1 | 0.001554 | 0.500000 | 0.560018 | 0.193 | 0.000 | 0.948 | 0.558 |

[Полный CSV](blue_noise_acceptance/fixture-metrics.csv) включает также гистограмму,
спектральную плоскостность, корреляции, швы, размер файла и чтение с диска.
Каждая текстура экспортирована и прочитана обратно; сравнивались все целые значения
и все слои, не только первые каналы. Срез STBN не считается независимым 2D
алгоритмом. Примеры приёмки:

| № исходного ТЗ | Подтверждение |
|---|---|
| 1–3 | [Classic 16 R8 PNG](blue_noise_acceptance/classic16.png), [Void 32 R16 PNG](blue_noise_acceptance/void32.png), [Optimized 64 R8 KTX2](blue_noise_acceptance/optimized64.ktx2) |
| 4–6 | [Perceptual 128 R16 KTX2](blue_noise_acceptance/perceptual128.ktx2), [Anisotropic 256 R8 PNG](blue_noise_acceptance/directional256.png), [Optimized 512 R8 PNG](blue_noise_acceptance/optimized512.png) |
| 7 | [STBN 128×128×64 R16 KTX2](blue_noise_acceptance/stbn128x64.ktx2), читались все 1 048 576 отсчётов |
| 8–12 | PNG8/PNG16, KTX2 R8/R16 и массив: точный round-trip файла; Save 2D→STBN не перезаписывает исходный PNG, повторный Save KTX2 сохраняет UID |
| 13 | Числовой тест проверяет каждый texel четырёх повторов по обеим осям и выбранный слой; [реальное окно Windows](blue_noise_acceptance/editor-window.png) |
| 14 | FFT/FFT Shift и радиальная мощность получены из пикселей. Измеренный пик 0.203125 → 0.437500 для настроек 0.20 → 0.43 на seed 11, 37, 105 |
| 15 | B использует фиксированный снимок настроек A. Raw не добавляет шум повторно. Проверены среднее двух срезов в синтетическом TAA-preview, чёрная Difference при A=B, зависимость ray-march от jitter и независимость draft-настроек |
| 16 | Повторный запуск с перечитанным рецептом сравнивает целые ранги; отдельный тест проверяет неизменность UID KTX2 и отказ при расхождении layerCount с метаданными |

Дополнительно: [Multi-scale](blue_noise_acceptance/multiscale64.png),
[White](blue_noise_acceptance/white64.png), [IGN](blue_noise_acceptance/ign64.png).
Для запуска `blue_noise_production_artifact_set` укажите абсолютную папку
`GRAPHON_BLUE_NOISE_FIXTURES`. Команда перезаписывает **только** именованные
результаты этой процедуры в выбранной папке. Точные исходные настройки доступны
в `blue_noise/acceptance.rs`.

**Интеграция.** Пример `assets/scenes/blue_noise_material.ges`: видимый объект с
.gmat и Surface Shader Graph, шум вместо белого контроля. Пример
`assets/shader_graphs/examples/blue_noise_stbn.gsg`: реальный free compute
стека сцены, тот же авторский R16 KTX2, проверка всех 4096 пикселей выходного
SSAO 64×64 против исходных значений восьми слоёв (округление конечной
Rgba8Unorm-цели ±1; побитовый R16 GPU-readback проверен отдельно).

**Граница прогона 18 декабря.** Тогда R8 проверялся в обычном Surface, а
нативный R16/array и выбор слоя были подтверждены только в Free Compute.
Более поздняя проверка обычного Surface приведена ниже; она не измеряет
стоимость DMA внутри одновременно исполняемых FFT.

### Воспроизведение последних проверок

В корне рабочего проекта Windows. Переменные ниже указывают выходы только
для намеренно запрошенных тест-артефактов. Без них обычный unit suite не
переписывает эталоны.

```powershell
$env:CARGO_BUILD_JOBS = "16"
$env:GRAPHON_BLUE_NOISE_FIXTURES = (Resolve-Path docs/blue_noise_acceptance).Path
$env:GRAPHON_BLUE_NOISE_CAPTURE = Join-Path $env:GRAPHON_BLUE_NOISE_FIXTURES "editor-ab.png"
cargo fmt --all -- --check
cargo build --locked -j 16 -p graphon_app --bin graphon_app
cargo test --locked -j 16 -p graphon_app --lib blue_noise:: -- --test-threads=1
cargo test --locked -j 16 -p graphon_app --lib texture_import::tests
cargo test --locked -j 16 -p graphon_app --lib editor_settings::tests
cargo test --locked -j 16 -p graphon_app --lib blue_noise_production_artifact_set -- --ignored --nocapture
cargo test --locked -j 16 -p graphon_app --lib blue_noise_isolated_readback -- --ignored --nocapture
cargo test --locked -j 16 -p graphon_app --lib blue_noise_render_graph_samples_8_array_slices -- --ignored --nocapture
cargo test --locked -j 16 -p graphon_app --lib blue_noise_surface_material_albedo -- --ignored --nocapture
cargo test --locked -j 16 -p graphon_app --lib blue_noise_editor_visual_gpu -- --ignored --nocapture
```

[GPU download CSV](blue_noise_acceptance/readback.csv): 21 записи. Перед каждым
набором измерений upload завершён. Далее время включает copy/submit, ожидание
map и распаковку CPU; бенчмарк проверяет каждый байт против исходной текстуры
и не называет это время чистым GPU kernel/DMA. [A/B редактора](blue_noise_acceptance/editor-ab.png)
получен отдельным аппаратным тестом через настоящий egui input, включая кнопки
GPU/Generate/Compare; это offscreen и не проверка глобальной мыши Windows.
Второй снимок, `editor-window.png`, получен у настоящего процесса Debug в
Windows через PrintWindow для его HWND, с временными пользовательскими
настройками. Чужие окна и рабочий стол не захватывались. Дальнейшее сравнение
не выдаётся за проверку всех GPU, драйверов, диалогов или реальных игровых эффектов.

### Итог последнего локального прогона

- Форматирование workspace и сборка Debug-редактора: код 0. Blue Noise unit:
  **20 passed / 0 failed / 9 ignored**; настройки редактора: **15/0**;
  texture import: **10/0**, один ignored. Проверка повторного открытия и UID:
  **1/0** (также входит в Blue Noise, не прибавляется второй раз).
- Отдельно запущены шесть аппаратных тестов: спектр + native runtime, GPU
  parity White/IGN, восемь слоёв в Render Graph, R8 Surface, readback и
  интерактивный offscreen A/B. Все шесть вернули код 0. В финальном кадре
  Surface против белого контроля различались 2104 пикселя, 235 значений
  красного канала. Синтетический preview TAA/volumetric не измеряет настоящие
  TAA/volumetric проходы игрового рендера.
- В readback-CSV медианы трёх повторов: 512² R8 **0.1380 мс**,
  STBN 128²×64 R16 **0.3989 мс**. Все 10 приёмочных файлов прошли точный
  внутренний round-trip. Внешний Khronos проверял ранее опубликованный
  `r16-array.ktx2`; запуск на всех новых файлах не заявляется.
- Полный `graphon_app --lib` в последней итерации не повторялся. Ранее:
  1830 passed / 20 failed / 18 ignored; те же 20 падений были воспроизведены
  на исходной ревизии без предыдущих изменений генератора. Это не зелёный
  full-suite. Все последние команды запускались на существующей рабочей копии
  master, не в отдельном checkout.

## 19 декабря: нативный R16 и выбор STBN-слоя в обычном Surface

Аппаратный тест открыл сцену [blue_noise_surface_stbn.ges](../assets/scenes/blue_noise_surface_stbn.ges),
её материал, Surface-граф и восьмислойный R16 KTX2. На том же logical ID
он один раз заменил текстуру на двухслойный R16 KTX2 с двумя mip-уровнями.
В пяти последовательных кадрах менялись только параметры материала:
`(Frame,Lod) = (0,0), (1,0), (0,1), (1,1), (0,0)`.
Значения 32766 и 32767 неразличимы после округления до R8. Порог между ними
дал 2116 чёрно-белых переходов в readback настоящего G-buffer; уровень
mip 1 (1×1) вернул обратный порядок, повтор первого кадра дал тот же результат.
Соседние слои двух резидентных ассетов проверены отдельным GPU-тестом;
на ограниченном tier проверено отсутствие декодирования в lossy RGBA8.

[Использование и ограничения](BLUE_NOISE_SURFACE_SAMPLING.md). Это не
проверка динамической интеграции с TAA или volumetric, не визуальная
приёмка редактора и не полный прогон тестов движка.
