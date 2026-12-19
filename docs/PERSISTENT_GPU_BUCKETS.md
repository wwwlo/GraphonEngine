# Persistent GPU draw buckets

Топология draw membership не зависит от камеры. Она отвечает на вопрос, **может ли** инстанс участвовать в конкретном проходе, а не будет ли он виден именно сейчас.

- Mesh PBR использует существующие resident Object records, per-mesh группы и indirect args. Shader Graph, секции, opaque Forward, Geometry/Fullscreen MaterialPass и SG-тени используют общие типизированные группы: роль, вариант, меш/секция и ключ параметров.
- Изменения берутся из авторитетного `InstanceChangeBatch`. При непрерывной ревизии обновляются только затронутые группы; чистое движение не меняет membership. Разрыв журнала, смена сцены/шейдера/схемы, неавторитетный snapshot или неправильный индекс заставляют пересобрать состояние. Замена/удаление не сохраняют старый object ID в занятом слоте.
- Cull arena хранит списки на GPU. CPU пишет только изменённые активные префиксы; не сравнивает содержимое того же неизменяемого source chunk. Заброшенные слоты не участвуют в draw. Создание нового cull buffer и переход GPU-procedural слота назад к CPU инвалидируют подтверждённое содержимое. Предельные размеры draw regions и защита их границ не изменены.
- Камера/LoD и видимость теней пересчитываются. Существующий GPU compactor использован без изменения режима two-phase; GPU-procedural списки по-прежнему генерирует действующий compute path. Для one-phase, ordered transparent/refraction, смешиваемых MaterialPass, выбора fullscreen representative и особых камер/теней остаются необходимые динамические CPU-проекции; они не пересобирают топологию. Caster не исчезает из теней, если вышел из основного кадра. Replace MaterialPass не разворачивает постоянные списки ради сортировки глубины.
- Статический cull eligibility обновляется по тем же журналам с учётом ревизий mesh/material и layout. Это не кеш видимости. Двухфазный, GPU-deformation, skinned и tessellation пути сохраняют проверку актуальных границ каждый кадр. `GRAPHON_INSTANCE_CHANGE_CACHE` не возвращён.

## Как повторить сравнение

Запуск из мастер-репозитория, Debug, RTX 4070 Ti / Vulkan 581.80. Сцена `test_terrain.ges`, закладка 1 ([94.540215, 3.331926, -41.794415]), выход и внутренняя отрисовка 2560×1440, scale 1, GI Off. Настройки редактора скопированы; оригинал и ассеты не изменены.

Для независимого headless-сравнения одинаковых настроек:

```powershell
$env:GRAPHON_SETTINGS = '<копия editor_settings.yaml с GI Off и закладками сцены>'
$env:TRANSPORT_WARM = '40'
$env:TRANSPORT_FRAMES = '64'
$env:GRAPHON_CULL_PROFILE_DETAIL = '1'
.\target\debug\transport_scene_probe.exe terrain-raster-first static target\unused-cull-detail
```

Производительность без eprintln измеряйте при выключенном `GRAPHON_CULL_PROFILE_DETAIL`. Для readback-кадров сравнивайте `static` и `cut` при `GRAPHON_TRANSPORT_DIAGNOSTICS=1`, не смешивая это с timed run. Для отдельных структурных правок запускается `material_pass_smoke` с `GRAPHON_BUCKET_MEMBERSHIP_SMOKE=1`. Метрика полного редактора — интервал Present в обычном профайлере, не serial wall time probe и не сумма GPU-pass.

## Проверенная первая ступень

Новый baseline редактора без GPU-таймстампов: 600 кадров, Present p50/p95 9.126/10.302 мс, 109.66 FPS; cull_data p50/p95 2.946/3.100 мс. С таймстампами: 600 кадров, 189 валидных GPU; Present 9.527/11.026 мс, GPU сумма 7.635/8.060 мс.

Первый headless A/B с diagnostic timing: cull_data 2.984/3.098 → 1.548/1.658 мс, graph bucket 1.299/1.337 → 0.278/0.320 мс. В трёх чередовавшихся повторах без диагностического лога диапазоны медиан: cull_data 2.929–3.058 → 1.476–1.493 мс; общий CPU encode 10.672–11.710 → 9.782–9.915 мс. Хвост общего serial encode менялся между повторами; это не измерение Present.

В static/cut попарно совпали 18/18 readbacks: depth, итоговый BGRA и GI buffer (GI намеренно выключен). 64 стабильных кадра без классификации membership, перестроений групп или GPU source index uploads. В кадре cut (72) структурных проверок/изменений также 0; загрузка динамического списка видимых индексов составила 34 332 байт только в этом кадре. Это не нулевой объём всех renderer uploads.

Сырые данные: `target/persistent-gpu-buckets/` (`editor-base-normal`, `probe-base-*`, `probe-roster-*`, `interleaved-*`, `roster-comparison.json`).

## Итоговая проверка

Обычный Debug-редактор, тот же preset и камера. В каждой серии по 600 кадров. Для GPU-строки учитывались только валидные совпавшие таймстампы исходного кадра: 189 до / 150 после.

| Метрика | До, p50 / p95 | После, p50 / p95 |
|---|---:|---:|
| CPU cull_data, без GPU-таймстампов | 2.946 / 3.100 мс | **1.074 / 1.127 мс** |
| CPU graph buckets, без GPU-таймстампов | 1.292 / 1.338 мс | **0.263 / 0.284 мс** |
| CPU encode, без GPU-таймстампов | 7.530 / 8.531 мс | **5.949 / 6.541 мс** |
| Present interval, без GPU-таймстампов | 9.126 / 10.302 мс | 8.994 / 10.203 мс |
| Present interval, с GPU-таймстампами | 9.527 / 11.026 мс | 9.284 / 10.442 мс |
| Сумма GPU-pass, с таймстампами | 7.635 / 8.060 мс | 7.694 / 8.018 мс |

Темп Present без таймстампов **109.66 → 109.88 FPS**: CPU выиграл 1.87 мс на cull_data и 1.58 мс на encode в p50, но FPS заметно не вырос. Acquire p50 увеличился с 0.034 до 2.207 мс; освобождённый CPU теперь чаще доходит до ожидания swapchain. GPU-работа в этих замерах почти такая же. 140 FPS не достигнуты.

В итоговом headless детализационном A/B cull_data **2.984/3.098 → 1.249/1.396 мс**, shader/eligibility **0.295 → 0.006 мс p50**. 64 стабильных кадра без структурных проверок/перестроений и без GPU upload source indices или eligibility. Остаются 11 640 CPU-проверок видимости в one-phase и сравнение префиксов динамически спроецированных списков; это не пересборка статического membership. На cut в кадре 72 структурных проверок/перестроений также 0, eligibility writes 0, а видимый список получил 34 332 байт патчей. Другие ресурсы кадра продолжают загружаться.

- RTX 4070 Ti Vulkan: 18/18 readbacks до/после совпали побайтно при static/cut (depth, финальный BGRA, нулевой GI buffer). Сцена и UI дополнительно проверены в обычном редакторе.
- `material_pass_smoke`, Vulkan, exit 0: на первом и прогретом кадрах remove/add/remap + material/caster, и in-memory shader reload сравнили с отдельным рендерером, принудительно пересобирающим membership из того же snapshot. Изменение инстансов проверило 9 записей и 9 групп без полного rebuild; reload корректно пересоздал binding membership и изменил изображение. Geometry writer → fullscreen reader и `base_pass=false` также прошли.
- `point_shadow_smoke`, Vulkan, exit 0: обычный point-shadow atlas без hybrid/native RT. Отношение яркостей shadow on/off 0.693, контроль 0.995; швы двух граней 0.875 и 0.954. Каскадные солнечные тени входят в фактическое сравнение terrain; отсутствие CPU-отсева кастера основной камерой покрыто отдельным unit-тестом.
- `graphon_render --lib`: 1071 passed, 0 failed, 35 ignored. В том числе journal/remap/gap, перестановка буфера CPU/GPU, статический eligibility, объекты вне камеры, reuse Replace и стабильные back-to-front blended runs.
- Debug build transport_scene_probe, material_pass_smoke, point_shadow_smoke и graphon_app: успешно. Оригинальные prefs, ассеты и пользовательский профиль не изменены.

Итоговые файлы: `target/persistent-gpu-buckets/final-comparison.json`, `probe-final-*`, `editor-final-normal/untimed.csv`, `editor-final-normal/artifacts/profiler_history.csv`, `hardware-*/output.log` и `render-suite-final.log`.
