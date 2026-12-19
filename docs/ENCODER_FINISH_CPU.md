# Encoder finish: CPU-кодирование кадра

Итог обычного редактора (Debug), serial до → после: finish **2.811/3.506 →
2.443/2.881 мс**, encode + submit **5.907/7.126 → 5.288/6.100 мс**, Present
**8.991/9.988 → 8.829/9.442 мс** (p50/p95), средние **110.84 → 113.22 FPS**.
Порог 140 FPS на этой сцене не достигнут.

## Условия и метрики

GraphonEngine Debug, база 0a52cbdf, Ryzen 7 5800X, RTX 4070 Ti / Vulkan 581.80.
Обычный редактор, test_terrain.ges, сохранённая камера №1: [94.540215, 3.331926, -41.794415].
И swapchain, и внутренний кадр 2560×1440, render_scale=1, GI Off, Immediate.
Профилирование в отдельных копиях настроек и рабочих каталогах. На вариант 600 кадров
после прогрева. GPU timestamps OFF для throughput, ON отдельной серией. Невалидные
GPU строки отсутствуют в статистике, а не трактуются как нулевое время.

CPU encode_ms уже включает стадии и их finish. Для encode + submit сложены времена
внутри каждой строки, потом рассчитаны p50/p95. Present — реальные интервалы
render_present_interval_ms; FPS = 1000 / среднее этих интервалов. Сумма GPU стадий,
время отдельных фаз CPU и Present не складываются в одну длительность кадра.

## Измерение finish и модель выполнения

В vendored wgpu-core 30.0.1 CommandEncoder::finish вызывает encode_commands:
воспроизведение записанных команд, проверка и учёт ресурсов, переходы и HAL-кодирование.
Это не только закрытие структуры CommandBuffer. В исходном параллельном CSV время
worker finish не измерялось и попадало туда нулём.

encoder_finish_ms теперь означает сумму elapsed .finish() каждого stage encoder и
отдельного timestamp tail, когда он существует; в parallel интервалы перекрываются.
encoder_finish_max_ms — самый долгий stage encoder (без отдельного timer tail).
encoder_range_I_finish_ms — диапазоны в порядке submit, не в порядке прихода результатов.
encoder_spawn_ms и encoder_join_ms — интервалы на потоке-владельце; stages_wall_ms
измеряет весь параллельный участок, включая сбор результатов/профиля. encode_ranges,
encode_parallel и scene_encoder_count указывают фактический план. Последний включает
stage CB/compute segment/timer tail, но не подготовительные, upload и egui CB.
Новые поля дописаны после существующих колонок CSV.

## Сравнение способов кодирования до удаления лишних команд

GPU timestamps OFF. Числа p50 / p95, миллисекунды; FPS от среднего Present.
При GRAPHON_ENCODE_THREADS>1 без GRAPHON_PARALLEL_ENCODE=1 диапазоны кодирует тот же
поток последовательно. Флаг с N=1 тоже реально остаётся serial1. Во всех обычных
вариантах stage CB отправляются одной graphics queue каноническим порядком.

| Режим | stages wall | encode + submit | Present | FPS |
|---|---:|---:|---:|---:|
| Serial 1 | 3.067 / 3.936 | 5.846 / 6.749 | 9.022 / 9.702 | 110.95 |
| Sequential split 2 | 3.079 / 3.957 | 5.847 / 6.783 | 9.018 / 9.883 | 110.85 |
| Sequential split 4 | 3.105 / 3.956 | 5.909 / 6.849 | 9.027 / 9.571 | 111.17 |
| Parallel 2 | 2.191 / 2.775 | 5.000 / 5.810 | 9.019 / 9.878 | 110.78 |
| Parallel 4 | 1.440 / 1.754 | 4.307 / 4.683 | 8.980 / 9.456 | 111.44 |

Повтор: encode + submit serial/parallel2/parallel4 = 5.817 / 5.023 / 4.291 мс p50,
FPS 110.76 / 110.94 / 111.30. При four-way finish отдельные интервалы в сумме
3.45–3.47 мс p50, самый длинный ~1.17–1.18 мс. Spawn ~0.054 мс, join ~0.073–0.076 мс p50.
При той же камере acquire p50 вырос с примерно 2.4 до 4.0 мс: наблюдаемое ожидание,
не доказательство единственной причины. Стабильного выигрыша сквозного FPS
у parallel/split нет. Parallel 4 даёт запас на render thread, а не снижение суммарной
работы; default остаётся serial. Не добавлен постоянный пул или новая схема
разбиения стадий: замеры не показали, что это необходимо для throughput.

GPU timestamps ON (до оптимизаций; по 149 валидных кадров из каждого прогона):

| Режим | encode + submit | Present | GPU sum пассов | FPS |
|---|---:|---:|---:|---:|
| Serial 1 | 5.755 / 6.689 | 9.010 / 10.239 | 7.453 / 7.854 | 108.81 |
| Parallel 2 | 4.923 / 5.537 | 8.997 / 10.217 | 7.478 / 7.810 | 108.61 |
| Parallel 4 | 4.221 / 4.627 | 8.993 / 10.246 | 7.479 / 7.842 | 108.64 |

Parallel 2 и 4: 150 queued и 450 collector_busy из 600. Раньше каждый из 450 busy
кадров всё равно создавал, завершал и отправлял пустой timer tail CB. В финальном
пути недоступность staging проверяется до сбора ключей и создания отдельного CB.
Сброс курсора и привязка timestamp source frame сохранены; невалидные строки
по-прежнему явно помечены, pending readback не теряется.
## Сокращение команд по умолчанию

1. Depth pyramids: цепочка seed → mip 1 → … пишется одним compute-пассом на
   пирамиду; число dispatch, workgroup-размеры, mip-ресурсы и порядок прежние.
   В wgpu область использования ресурсов у compute относится к одному dispatch:
   переход между storage-записью предыдущего mip и чтением следующего mip
   сохраняется. Профайлер сохраняет метку и пару каждого mip через
   TIMESTAMP_QUERY_INSIDE_PASSES. При включённых таймерах и отсутствии этой
   возможности остаются отдельные pass с timestamp_writes, без потери метрик.
2. Depth/GBuffer/Forward: не отправляются canonical PBR indirect draws и связанные
   привязки при нулевой ёмкости конкретного mesh/LOD/region. Это верхняя граница
   membership, не CPU-решение о видимости. Любой потенциально непустой слот
   остаётся за GPU culling/LOD/компактизацией. Графовые, сортированные и shadow
   списки не переделаны.
3. CSM/Shader Graph shadows: одинаковая группа VP устанавливается один раз на
   конкретный каскад/грань; slot/page offsets геометрии не объединяются.
   Повторные полные VB/IB bindings опускаются только внутри отслеживаемого цикла
   одного пасса. Выбор базовой/скин/тесселированной геометрии, pipeline, порядок
   caster draws и перезапись состояния следующими пассами не меняются.

Исходный и изменённый командные потоки проверены по wgpu-core replay trace,
не по предположениям из числа строк. Четыре steady кадра того же terrain, отдельный
headless capture; логирование не участвовало в замере FPS.

| Что | До | После |
|---|---:|---:|
| Depth mip compute passes (OC Hi-Z 24 + main 11 + bounds 13) | 48 | 4 |
| Depth mip dispatches, размеры и порядок | 48 | 48 |
| Все compute passes | 60 | 16 |
| Реальные render passes | 77 | 77 |
| Canonical indirect в GBuffer+Forward, только пустые в этой сцене | 102 | 0 |
| Dynamic SG VP binding в CSM | 178 | 4 |
| CSM VB и CSM IB, каждый | 186 | 41 |
| CSM indexed + indirect caster draws | 186 | 186 |

## A/B сокращения команд в одинаковом serial режиме

GPU timestamps OFF. База одного бинарника с экспериментальными переключателями:
два bracket-прогона 111.73–112.02 FPS, finish p50 2.731–2.737 мс, p95 3.537–3.547 мс.
Отдельный bracket показал больший CPU разброс (2.396–3.579 мс finish p50 при
110.14–111.53 FPS), поэтому сравнение компонентов дополнялось повтором, а не
подавалось как точная сумма эффектов.

| Вариант | finish p50 / p95 | encode + submit p50 / p95 | Present p50 / p95 | FPS |
|---|---:|---:|---:|---:|
| База serial, первый bracket | 2.731 / 3.537 | 5.637 / 6.471 | 8.941 / 9.526 | 112.02 |
| Только mip batching, повторы | 2.320–2.336 / 2.929–2.930 | 5.187–5.198 / 5.805–5.860 | 8.807–8.815 / 9.333–9.336 | 113.68–113.81 |
| Mips + prune, пары вокруг запуска all | 2.269–2.270 / 2.842–2.956 | 5.092–5.124 / 5.746–5.844 | 8.792–8.838 / 9.319–9.401 | 113.13–113.79 |
| Mips + prune + shadow, три запуска | 1.855–1.895 / 2.451–2.549 | 4.646–4.757 / 5.280–5.561 | 8.768–8.834 / 9.326–9.389 | 113.44–114.09 |

Prune отдельно убирает реально нулевые команды, но самостоятельный прирост FPS
не выявлен. Shadow-only OFF/ON имел разный знак CPU результата; в выбранной
комбинации прямое сравнение в bracket показало ещё ~0.4 мс finish p50 без
доказанного отдельного выигрыша Present. Все три сокращения включены; старые
тестовые переключатели и автоматический экспорт из приложения не оставлены.

Отдельная серия ON, serial до/после: finish p50/p95 2.832/3.772 → 1.961/2.635 мс,
encode+submit 5.782/6.899 → 4.848/5.681 мс, Present 9.003/10.216 → 9.025/10.145 мс.
GPU sum p50/p95 7.490/7.848 → 7.577/7.903, без доказанного ускорения GPU.
Изменение места timestamp записи может изменить включённые в отдельный замер
барьеры; это ещё одна причина не заменять измерение Present суммой GPU стадий.

К 140 FPS нужен p50/p95 Present около 7.143 мс или лучше. На этой сцене после
изменений типичный зазор всё ещё ~1.6–1.7 мс по p50 и ~2.2 мс по p95. Наибольшие
GPU стадии в диагностике остались GBuffer (~1.38 мс), SSR (~1.07 мс) и CSM
(~1.05 мс). Это следующие кандидаты для аппаратного анализа, не прогноз FPS.

## Проверки и артефакты

Опытные CSV: target/encoder-finish/mode-*, repeat-*, timed-*, opt-* и decide-*;
сводка editor-comparison.json. Сырой WGPU replay: trace-legacy.log,
trace-candidate-mp.log и trace-candidate-all.log; command-replay-counts.json.
CPU статистика не собиралась под trace-логированием. Repro: тот же Debug
редактор и сохранённая камера №1, full screen native 2560×1440, GI Off;
GPU галка профайлера выключена для сравнения throughput, потом отдельно ON;
экспорт из панели «Профайлер» после прогрева и полного окна 600 кадров.
Для контрольного parallel запуска только перед запуском процесса поставить
GRAPHON_ENCODE_PARALLEL_ENCODE=1 и GRAPHON_ENCODE_THREADS=2 или 4.


### Приёмка итогового exe без временных хуков

Оба запуска — настоящий редактор, ручной экспорт штатной кнопкой; по 600 кадров.
Без GPU timestamps сравнивается serial с serial. GPU ON сравнивает parallel4 с
parallel4 из опытной серии до сокращения команд. Это не сравнение производительности
serial OFF с parallel ON.

| Вариант | finish p50/p95 | encode + submit p50/p95 | Present p50/p95 | FPS |
|---|---:|---:|---:|---:|
| Базовый обычный exe, serial OFF | 2.811 / 3.506 | 5.907 / 7.126 | 8.991 / 9.988 | 110.84 |
| Итоговый обычный exe, serial OFF | 2.443 / 2.881 | 5.288 / 6.100 | 8.829 / 9.442 | 113.22 |
| Старый parallel4 ON, 149 GPU samples | 3.615 / 4.608 | 4.221 / 4.627 | 8.993 / 10.246 | 108.64 |
| Итоговый parallel4 ON, 149 GPU samples | 2.602 / 3.353 | 4.109 / 4.509 | 9.133 / 10.249 | 107.79 |

Для parallel finish — сумма перекрывающихся интервалов. Итоговый stages_wall_ms
в parallel4 ON 1.443/1.768 мс против 1.535/1.868; ускорение FPS не заявляется.
Финальный CSV показывает 4 stage CB на всех 450 collector_busy и 5 на 150 queued;
раньше было 5 для всех 600. Все 149 полученных GPU записей относятся к исходному
кадру. Контроль GPU checkbox выполнен в UI итогового exe, не тестовым путём.
Файлы: target/encoder-finish/shipping-live-serial1-off/artifacts/profiler_history.csv,
target/encoder-finish/shipping-live-parallel4-on/artifacts/profiler_history.csv.

### Корректность

- Shipping renderer unit suite: 1072 passed / 0 failed / 37 ignored. Из ignored
  отдельно выполнены 2 Vulkan hardware tests (PASS): 11 R32 MAX mip на 1553×843
  и 12 RG32 min/max mip с padding, 29 347 316 байт побайтно + пары timestamp
  каждого mip. Отдельный аппаратный device, запрошенный только с TIMESTAMP_QUERY
  без inside-pass feature: 4 mip fallback побайтно равны.
- И исходный расчёт, и batching дали строго одинаковые размеры и порядок
  всех mip-dispatches в 4 steady trace кадрах.
- Итоговая production сборка: 36/36 raw readback совпали побайтно с базой.
  Final BGRA, Depth32F и GI buffer при fixed camera и реальном cut bookmark1→2;
  перед cut, на кадре cut и после стабилизации, в serial и parallel4.
  Файл: target/encoder-finish/quality-comparison.json (каталоги quality-shipping-*).
- Shader Graph/MaterialPass: add/remove, remap, смена материала/кастера и горячая
  перезагрузка графа совпали с full rebuild. Point shadow: 1161 section slot,
  66 SG buckets; в двух реальных гранях трасса показала подряд рабочий вариант
  uid32, default fallback для специально битого uid33, рабочий uid34. Геометрия
  не исчезла (shadow sample on/off 0.693; освещённый контроль 0.995).
- App profiler: 20 targeted tests passed, включая CSV и source-frame alignment;
  весь app suite не запускался. Debug, Windows/Vulkan; DX12 отдельно не проверялся.

Настройки пользователя, исходный artifacts/profiler_history.csv и assets не менялись.
Работа осталась в существующем master без commit/push.
