# Параметры запуска в редакторе GraphonEngine

Откройте **Файл → Настройки → Дополнительно**. Выберите категорию или
введите часть названия/имя переменной, например `ENCODE`. «Сейчас» показывает
настройку текущего процесса. Для запускающей настройки выберите значение,
обычно закройте редактор (он обновит `editor_settings.yaml`) и запустите
снова. До этого появится «Применится после перезапуска». «Сбросить» возвращает
дефолт. Раздел «Основные» и настройки сцены остаются на месте.

**Encoder:** введите `ENCODE` в поиске, включите параллельную запись и задайте 2 или 4 диапазона. Редактор передаёт обе настройки одним атомарным значением: следующий кадр использует новую политику, незавершённый кадр не изменяется. Проверьте столбцы `encode_ranges` и `encode_parallel` в экспорте профайлера. Число диапазонов не гарантирует ускорения, а submit остаётся упорядоченным.

**Тесселяция egui:** введите `EGUI_RAYON`. Переключатель действует сразу и по умолчанию выключен. Для воспроизводимого A/B на фигурах реального редактора см. [EGUI_RAYON.md](EGUI_RAYON.md).

## Проверка в редакторе

Обычный Debug-редактор, Windows, `test_terrain`, отдельный профиль. В экспортированных CSV проверялись `encode_ranges / encode_parallel`, а не FPS. В одном процессе изменение поля клавиатурой дало **1/0 → 2/1 → 4/1**. После перезапуска без внешних переменных в двух независимых проверках получилось 2/1 и 4/1 (по 600 из 600 кадров). При сохранённом 4 внешний `GRAPHON_ENCODE_THREADS=2` дал 2/1 на 600 кадрах, UI показал источник «Из окружения», а в YAML осталось 4. Проверены окна 1280×720 и 2560×1440. Для `HARDWARE_RT` редактирование не изменило активное значение: появился счётчик ожидающих перезапуска, сброс убрал предупреждение без пересоздания устройства. До/после сверены хэши настоящих настроек и исходного CSV. Локальные снимки телеметрии: `target/runtime-settings-acceptance/*.csv`.

На финальной сборке отдельно проверен горячий ключ `GRAPHON_CULL_PROFILE_DETAIL`: после включения в редакторе консоль работающего `test_terrain` показала строки `CULL_PARTS` с замерами фаз culling; после сброса обычный вывод возобновился. Это проверка подключения настройки к рендереру, а не сравнительный замер производительности.

Автопроверки исходной миграции: аудит — 90 ключей (73 после перезапуска, 6 горячих, 4 при следующей операции, 7 через существующие настройки), 32 разрешённых прямых чтения, 0 ошибок. Тесты конфигурации — 6/6; библиотека рендерера — 1072 прошли, 37 пропущены. Guard панели для dock/floating и обеих ширин, а также прежние проверки горячих клавиш прошли. Debug-сборка приложения успешна. Полный `graphon_app --lib`: 1872 прошли, 5 не прошли, 24 пропущены. Три проверки окна проекта и одна окна рассеивания воспроизводятся и на исходном бинарнике в одинаковой выборке тестов; пятый тест (`sg_drop_shader_graph_creates_material_asset`) прошёл отдельно и падал также в полном прогоне исходного бинарника. Эксплуатация каждого из 90 ключей на GPU по отдельности не проверялась.

После добавления SSR DispatchIndirect и Forward Exact Depth инвентаризация: 92 типизированных ключа, 32 документированных исключения, 0 ошибок; тесты конфигурации 8/8.

## Приоритет и время применения

- **Внешнее валидное окружение → пользовательский профиль → дефолт.**
  Переменные shell/скриптов не меняются и не записываются в профиль. Видимые
  значения, пришедшие из окружения, помечаются отдельно. Повторный запуск
  из той же оболочки с тем же env оставит приоритет за ней.
- `editor_settings.yaml` получает необязательную секцию `runtime` только
  с изменёнными значениями. Значения типизированы (bool, число, перечисление,
  ограниченный текст); неправильные значения не включают функции. Числа
  клампятся по диапазону, NaN/бесконечность отвергаются. Отсутствие секции
  сохраняет прежний старт. Не меняется сборка плеера: он не читает профиль
  редактора; player и smoke/benchmark-бины по-прежнему поддерживают env.
- Каталог загружается до `World::new`, адаптера, ресурсов/шейдеров и остальных
  `OnceLock`. Нет `std::env::set_var` на работающем процессе. Сразу
  применяются лишь диагностические переключатели, которые потребители
  проверяют на границе кадра/события; import/build/Play читают новую
  конфигурацию при **следующем** использовании. Для конфигурации GPU,
  шейдеров и связанных буферов нужен перезапуск.
- Значения возможностей/экспериментальных запросов не обещают поддержки
  устройства. Например, запрос async compute может оставить graphics,
  а `GRAPHON_HARDWARE_RT` не переключает бэкенд рендера.
- При конфликте Proxy near-first и threaded внешний запрос старше
  сохранённого; при одинаковом источнике остаётся threaded, а второй
  режим показан как несовместимый. Это защищает редактор от конфигурации,
  которая аварийно завершала CLI при запуске этих режимов вместе. Другие
  аппаратные/режимные ограничения не скрываются в «Сейчас».
- `GRAPHON_SCALE` имеет прежний контракт: seed при создании Renderer,
  а не форс поверх валидной настройки каждого кадра. Масштаб, режим GI,
  режим нормалей, backend, значки и Behavior управляются штатными
  настройками; каталог даёт поиск по env, активное значение и путь,
  а не второй независимый переключатель. Ограничение уже отключённого
  пункта Software Triangles не изменено.
- Диагностические дампы по умолчанию выключены. `GRAPHON_DUMP_RAW`
  перезаписывает два фиксированных файла в `artifacts/` рядом с
  рабочим каталогом, не нужен произвольный путь; `GRAPHON_SG_DUMP_VARIANT`
  пишет фиксированно именованные WGSL туда же при компиляции. Это
  локальная диагностика, не отправка данных. Включайте по необходимости.

## Инвентарь обычного редактора и библиотек движка

Пути чтения указаны как `крейт/файл.rs` от `crates/graphon_<крейт>/src`.
Типы/дефолты контролируются `graphon_runtime_config/src/catalog.rs`;
`off/on` и `1` как исторические алиасы отмечены отдельно.

### CPU и потоки

| Переменная | Тип / допустимый диапазон | Дефолт | Когда | Где читается | Что меняет |
|---|---|---|---|---|---|
| `GRAPHON_ENCODE_THREADS` | целое 1…8 | 1 | со следующего кадра | render/encode_plan.rs | Число последовательных диапазонов GPU-команд, от 1 до 8. С параллельной записью это верхняя граница числа воркеров. |
| `GRAPHON_PARALLEL_ENCODE` | bool (0/1) | выкл. | со следующего кадра | render/encode_plan.rs | Записывает независимые диапазоны на CPU; при одном диапазоне остаётся последовательная запись. Порядок отправки команд сохраняется. |
| `GRAPHON_EXTRACT_THREADS` | целое 1…4 | 1 | со следующего кадра | app/extract.rs | Число потоков для независимых частей extract. |
| `GRAPHON_PHYS_THREADS` | целое 1…4 | 1 | следующая операция | app/play.rs | Используется при следующем запуске Play; уже работающий физический мир не меняется. |
| `GRAPHON_BEHAVIOR_FORCE_PARALLEL` | bool (0/1, false/true, off/on) | выкл. | перезапуск | app/load.rs | Обходит порог стоимости пакетирования, но не проверки безопасности доступа и не ограничение числа воркеров. |
| `GRAPHON_BEHAVIOR_MT` | bool (0/1, false/true, off/on) | вкл. | штатная панель | app/app.rs; app/settings_window.rs; app/load.rs | Настройки → Behavior Runtime → Многопоточное исполнение. |
| `GRAPHON_BEHAVIOR_THREADS` | целое 1…32 | авто | штатная панель | app/app.rs; app/background.rs; app/settings_window.rs | Настройки → Behavior Runtime → Worker threads. Auto выбирает до 8 воркеров с учётом потоков навигации. |
| `GRAPHON_THREAD_PRIO` | 0 / 1 / 2 | 1 | перезапуск | app/render_thread.rs | 0 — обычный, 1 — выше обычного, 2 — высокий. Не меняет приоритет Windows других приложений. |
| `GRAPHON_THREAD_AFFINITY` | индексы/диапазоны 0…63 | пусто | перезапуск | app/render_thread.rs | Пусто — Windows выбирает сама. Пример списка: 0-3,8. Поддерживаются индексы 0–63 одной группы; ОС может отклонить маску. |

### Устройство и память

| Переменная | Тип / допустимый диапазон | Дефолт | Когда | Где читается | Что меняет |
|---|---|---|---|---|---|
| `GRAPHON_AUDIO` | bool (env off/on) | вкл. | перезапуск | audio/system.rs | Выключение не открывает аудиоустройство. Конкретный выход выбирается в Настройки → Аудио. |
| `GRAPHON_ASYNC_COMPUTE` | bool (0/1) | выкл. | перезапуск | gfx/lib.rs | Работает только если адаптер предоставляет выделенную compute-очередь; иначе используется graphics. |
| `GRAPHON_HARDWARE_RT` | bool (0/1) | выкл. | перезапуск | gfx/lib.rs | Запрашивает возможности wgpu, если они доступны. Не переключает WebRay/SSRTGI на неподдерживаемый аппаратный рендерер. |
| `GRAPHON_NATIVE_POOL_SLOTS` | целое 4…4 294 967 295 | 24 | перезапуск | gfx/lib.rs | Запрошенная ёмкость пулов; ограничения адаптера могут снизить эффективное количество привязок. |
| `WGPU_VALIDATION_INDIRECT_CALL` | bool (env 0/не-0) | выкл. | перезапуск | gfx/lib.rs | Добавляет диагностическую GPU-проверку и staging на этапе finish. Может снизить FPS и доступные лимиты буферов. |
| `GRAPHON_UPLOAD_BELT` | 1 / large / 0 | 1 | перезапуск | render/renderer_service.rs | 1 — все записи; large — только крупные; 0 — прежний Queue::write_buffer. |

### Трассировка

| Переменная | Тип / допустимый диапазон | Дефолт | Когда | Где читается | Что меняет |
|---|---|---|---|---|---|
| `GRAPHON_RT_CACHE` | bool (0/1) | вкл. | перезапуск | gfx/lib.rs; render/ray_cache.rs | Использует поддерживаемый GPU-кэш пайплайнов; хранится в стандартном системном каталоге кэша Graphon. |
| `GRAPHON_RT_ASYNC` | bool (0/1) | вкл. | перезапуск | render/renderer_service.rs | Во время работы подготавливает нужные варианты Software Triangles заранее на CPU. |
| `GRAPHON_RT_PREWARM` | off / proxy / triangles / all | off | перезапуск | render/renderer_service.rs | Какие варианты компилировать при запуске. Может увеличивать время старта и потребление памяти. |
| `GRAPHON_RT_BVH_WIDTH` | 2 / 4 / 8 | 2 | перезапуск | render/wide.rs | 2 — штатное BVH; 4 и 8 — широкие деревья для совместимых путей. |
| `GRAPHON_RT_SEGMENT_MASKS` | bool (0/1) | выкл. | перезапуск | render/resources.rs | Экспериментальная специализация шейдеров Software Triangles. |
| `GRAPHON_RT_TESS` | bool (0/1) | выкл. | перезапуск | render/renderer_prepare.rs | Принудительно учитывает RT-тесселяцию там, где построение треугольников её поддерживает. |
| `GRAPHON_GPU_BVH` | bool (0/1) | выкл. | перезапуск | render/raytracing.rs; render/renderer_prepare.rs | Запрашивает GPU-построение дерева Software Triangles, если возможно. |
| `GRAPHON_GPU_HLBVH` | bool (0/1) | выкл. | перезапуск | render/gpu_build.rs | Вариант построения GPU BVH. Не действует без соответствующего GPU-пути. |
| `GRAPHON_SHARED_DEFORM` | bool (0/1) | выкл. | перезапуск | render/raytracing.rs | Экспериментальный общий путь растеризации и RT для динамической геометрии. |
| `GRAPHON_DEFORM_REBUILD_FRAME` | bool (0/1) | выкл. | перезапуск | render/displacement.rs | Принудительное обновление применимых динамических данных треугольников. |
| `GRAPHON_RT_WAVEFRONT` | bool (0/1) | выкл. | перезапуск | render/wavefront.rs | Выбирает экспериментальный раздельный RT-путь для поддерживаемых режимов. |
| `GRAPHON_RT_RAY_SORT` | bool (0/1) | вкл. | перезапуск | render/wavefront.rs | Используется только при активном Wavefront. |
| `GRAPHON_TERRAIN_SDF` | bool (0/1) | выкл. | сразу | render/stage/terrain_sdf.rs | Отдельный P0.2: заменяет только прошедшие проверку OBB рельефа в трассировке; не нужен для работы GPU Clipmap. |
| `GRAPHON_SDF_CLIPMAP` | bool (0/1) | выкл. | Сразу | render/stage/sdf_clipmap.rs | Три мировых каскада SDF, 12 МиБ полей без метаданных. Ускоряют точные промахи SSRTGI только с Hybrid; без достоверной страницы используется точная геометрия. |
| `GRAPHON_SDF_SPARSE_BRICKS` | bool (0/1) | выкл. | Сразу | render/stage/sdf_clipmap.rs | Экспериментальные sparse/narrow-band bricks для GPU Clipmap; неизвестные и отсутствующие данные требуют exact fallback. |
| `GRAPHON_SSRTGI_MISS_QUEUE` | bool (0/1) | выкл. | Сразу | render/resources/ssrtgi_miss_queue.rs | Экспериментальная GPU-компактификация промахов RGB/YCoCg Hybrid Trace; DispatchIndirect, при ограничении ресурсов обычный путь. |
| `GRAPHON_SSRTGI_HYBRID` | bool (0/1) | выкл. | Сразу | render/stage/ssrtgi_hybrid.rs | RGB/YCoCg: экранные попадания не меняются, промахи идут в Hybrid. Без Clipmap работает Exact, при неподготовленном источнике или ошибке остаётся штатный путь. [Подробности](SSRTGI_HYBRID_RUNTIME.md). |
| `GRAPHON_PROXY_BVH_NEAR_FIRST` | bool (0/1) | выкл. | перезапуск | render/bvh.rs | Экспериментальный обход по оси разбиения. Несовместим с threaded-обходом. |
| `GRAPHON_PROXY_BVH_SAH` | bool (0/1) | выкл. | перезапуск | render/bvh.rs | Альтернатива median. Время подготовки CPU и качество дерева могут меняться. |
| `GRAPHON_PROXY_BVH_THREADED` | bool (0/1) | выкл. | перезапуск | render/bvh.rs | Экспериментальный стеклесс-обход слева направо. По умолчанию выключен; несовместим с near-first. |
| `GRAPHON_PROXY_BVH_VECTOR_BOX` | bool (0/1) | выкл. | перезапуск | render/bvh.rs | Меняет пересечение ограничивающих боксов; не меняет формат Proxy BVH. |
| `GRAPHON_PROXY_SEGMENT_MASKS` | bool (0/1) | выкл. | перезапуск | render/bvh.rs | В Hybrid Trace маска для конечного отрезка луча исключает заведомо недостижимые прокси в листьях Proxy BVH. Оставшиеся кандидаты проверяются точно. При SAH, в прежнем режиме Proxy и при недоступной маске используется штатный обход. Настройка Software Triangles независима. |
| `GRAPHON_PROXY_SEGMENT_GROUP` | выбор: 4, 16, 32 | 4 | перезапуск | render/bvh.rs | Число прокси на маску. 4 сохраняет прежний режим; 16 и 32 выбирают групповую маску. Действует только при включённом `GRAPHON_PROXY_SEGMENT_MASKS`; не активирует маски Proxy или Software Triangles. |
| `GRAPHON_TRIANGLE_GI` | bool (0/1) | авто | штатная панель | render/raytracing.rs | Панель GraphonEngine → Сглаживание и денойз → Бэкенд лучей. Env: 0 — Proxy, 1 — Software Triangles. |

### Свет и эффекты

| Переменная | Тип / допустимый диапазон | Дефолт | Когда | Где читается | Что меняет |
|---|---|---|---|---|---|
| `GRAPHON_GI_DIRECTIONAL_SH` | bool (0/1) | выкл. | штатная панель | render/renderer_service.rs | Панель GraphonEngine → Global Illumination → SSRTGI SH L1. Env 1 принудительно запрашивает SH на совместимом пути. |
| `GRAPHON_SCALE` | число 0.25…2.0 | 1.0 | штатная панель | app/app.rs | Панель GraphonEngine → Сглаживание и денойз → Масштаб рендера. Env задаёт стартовый seed рендера; масштаб кадров берётся из живой настройки. |
| `GRAPHON_NORMALS_MODE` | rgba8_oct / rg16_oct / rgb10a2_xyz | rg16_oct | штатная панель | render/renderer_service.rs | Панель GraphonEngine → Сглаживание и денойз → формат нормалей. Env переопределяет рендер в этой сессии. |
| `GRAPHON_CONTACT_ASYNC` | bool (0/1) | выкл. | перезапуск | render/renderer_encode.rs; render/renderer_service.rs | Требует выделенной Vulkan Compute и подходящего набора стадий; иначе работает на graphics. |
| `GRAPHON_DITHER_ASYNC` | bool (0/1) | выкл. | перезапуск | render/dither_camera.rs; render/dither_spatial.rs; render/renderer_service.rs | Требует выделенной Vulkan Compute. |
| `GRAPHON_DITHER_DENSE_REFERENCE` | bool (0/1) | выкл. | перезапуск | render/dither_spatial.rs | Принудительный плотный путь для сравнения со sparse; может стоить дороже. |
| `GRAPHON_DITHER_NATIVE_SPARSE` | bool (0/1) | выкл. | перезапуск | render/dither_spatial.rs | Запрос экспериментального native sparse-пути при поддержке GPU. |
| `GRAPHON_SSS` | bool (0/1) | вкл. | перезапуск | render/sss.rs | Разрешает стадии SSS для подходящих материалов. |
| `GRAPHON_SSR_RAY_DISTANCE` | метры (0…10 000) | 0 | сразу | app/world/extract; render/SSR | Дальность от отражающей поверхности для экранного луча и BVH. 0 сохраняет прежнее поведение (Hi-Z до 64 м, квадратичный поиск до 40,96 м; BVH без пользовательского ограничения). При положительном значении экранный поиск не выходит за прежний горизонт. При промахе остаются пробы/IBL. Доступно также в **Конвейер → SSR → Дальность луча SSR, м**. Planar Reflection не затрагивается. |
| `GRAPHON_SSR_HIZ` | bool (0/1) | вкл. | перезапуск | render/frame_init.rs | Выбирает Hi-Z при маршировании отражённого луча. Отключение меняет shader-вариант. |
| `GRAPHON_SSR_VNDF` | bool (0/1) | вкл. | перезапуск | render/frame_init.rs | Использовать распределение видимых микрограней для отражений. |
| `GRAPHON_SSR_INDIRECT` | bool (0/1) | вкл. | перезапуск | render/frame_init.rs | BVH fallback SSR запускается по числу GPU-промахов. 0 возвращает прямой dispatch. |
| `GRAPHON_PLANAR_CAPTURE_BUDGET` | integer (1–4) | 4 | горячо | render/planar scheduler | Максимум обновляемых зеркальных захватов за кадр. |
| `GRAPHON_PLANAR_DIRTY_REUSE` | bool (0/1) | вкл. | горячо | render/planar scheduler | Повторное использование только валидных неизменных захватов; 0 для A/B. |
| `GRAPHON_PLANAR_GPU_CULL` | bool (0/1) | вкл. | горячо | render/planar culling | Независимый GPU culling зеркальной камеры; 0 для консервативного полного обхода. |
| `GRAPHON_FORWARD_EXACT_DEPTH` | bool (0/1) | выкл. | перезапуск | render/frame_init.rs | Экспериментальный Equal для Forward Lit с подтверждённой глубиной Fill. 0 оставляет LessEqual и не создаёт дополнительный pipeline. |
| `GRAPHON_FORWARD_FILL_REUSE` | bool (0/1) | выкл. | перезапуск | render/passes/forward_lit.rs | Записывать полный HDR-цвет совместимых непрозрачных Forward Unlit/Custom в Fill, без повторного рисования в Forward Lit. Для PBR, позднего света, SSS и неоднозначного порядка слоёв остаётся обычный путь. |
| `GRAPHON_OIT_DEFER_HDR_MIPS` | bool (0/1) | вкл. | перезапуск | render/passes/forward_hdr_mips.rs | Пропускает старшие HDR mip-уровни для доказанно экранно-независимого Weighted OIT. Копия mip 0 обязательна. Выключение восстанавливает старое построение обеих цепочек; VRAM не меняется. |
| `GRAPHON_SSR_SPATIAL` | bool (0/1) | вкл. | перезапуск | render/frame_init.rs | Разрешает пространственный фильтр отражений. |
| `GRAPHON_RTAO` | bool (0/1) | выкл. | перезапуск | render/frame_data.rs | Включает трассируемый AO для совместимого RT-пути. |
| `GRAPHON_GI_ADAPTIVE` | bool (0/1) | выкл. | перезапуск | render/webray_profile.rs; render/transport_links.rs | Экспериментальный перерасчёт бюджета на поддерживаемом непрямом освещении. |
| `GRAPHON_TRANSPORT_REUSE` | bool (0/1) | выкл. | перезапуск | render/webray_profile.rs; render/frame_init.rs; render/transport_links.rs | Включает экспериментальный transport cache для совместимых путей. |
| `GRAPHON_VOLUME_TRANSPORT_REUSE` | bool (0/1) | выкл. | перезапуск | render/transport.rs | Включает объёмное переиспользование при достаточных лимитах MRT. |

### Сцена и растительность

| Переменная | Тип / допустимый диапазон | Дефолт | Когда | Где читается | Что меняет |
|---|---|---|---|---|---|
| `GRAPHON_FOLIAGE_GPU_STORAGE` | bool (0/1) | вкл. | перезапуск | render/renderer_prepare.rs | Разрешает постоянные GPU-таблицы растительности. |
| `GRAPHON_FOLIAGE_GPU_CULL` | bool (0/1) | вкл. | перезапуск | app/extract.rs; render/renderer_prepare.rs | Разрешает GPU-отбор при поддержке устройства; иначе действуют штатные пути. |
| `GRAPHON_FOLIAGE_SNAPSHOT_CACHE` | bool (0/1) | вкл. | перезапуск | app/extract.rs | Переиспользует неизменившиеся данные растительности; не отключает обновление видимости от камеры. |
| `GRAPHON_SCATTER_CULL` | bool (0/1) | вкл. | перезапуск | app/extract.rs; render/renderer_encode.rs; render/renderer_prepare.rs | Разрешает camera culling для поддерживаемого Scatter. |
| `GRAPHON_SCATTER_CLUSTER` | bool (0/1) | вкл. | перезапуск | app/extract.rs | Использует иерархию вместо проверки каждой точки в CPU-fallback. |
| `GRAPHON_SCATTER_TILE_CULL` | bool (0/1) | вкл. | перезапуск | render/procedural_scatter.rs | Разрешает GPU-отсечение совместимых процедурных плиток. |
| `GRAPHON_FOLIAGE_LEAF_M` | целое 1…128 | 4 | перезапуск | app/extract.rs | Размер листа пространственной иерархии. |
| `GRAPHON_FOLIAGE_PARENT_M` | целое 1…1024 | 16 | перезапуск | app/extract.rs | Не меньше листа, округляется вверх до целых листьев. |
| `GRAPHON_FOLIAGE_REGION_M` | целое 1…8192 | 128 | перезапуск | app/extract.rs | Не меньше эффективного размера родительской ячейки. |
| `GRAPHON_FOLIAGE_LEAF_BUDGET` | целое 64…256 | 128 | перезапуск | app/extract.rs | Максимальное число точек растительности в одном листе. |
| `GRAPHON_FOLIAGE_DENSITY_LOD` | bool (0/1) | вкл. | перезапуск | render/foliage.rs | Разрешает снижать плотность мелких в экранных пикселях кластеров. |
| `GRAPHON_FOLIAGE_DENSITY_START_PX` | число 0.5…64.0 | 4.0 | перезапуск | render/foliage.rs | Экранный радиус, ниже которого плотность начинает снижаться. |
| `GRAPHON_FOLIAGE_DENSITY_MIN` | число 0.125…1.0 | 0.25 | перезапуск | render/foliage.rs | Минимальное сохраняемое отношение плотности при LOD. |
| `GRAPHON_FOLIAGE_DENSITY_SLEW` | число 0.005…0.5 | 0.08 | перезапуск | render/foliage.rs | Ограничение изменения доли за один кадр. |
| `GRAPHON_FOLIAGE_SHADOW_CULL` | auto / 0 / 1 | auto | перезапуск | render/foliage_shadow.rs | Auto — от заданного порога, 0 — выключено, 1 — принудительно при достаточных GPU-лимитах. |
| `GRAPHON_FOLIAGE_SHADOW_MIN_INSTANCES` | целое 1…4 294 967 295 | 32_768 | перезапуск | render/foliage_shadow.rs | Минимум инстансов для авто-включения иерархии. |
| `GRAPHON_FOLIAGE_SHADOW_FUSED` | bool (0/1) | вкл. | перезапуск | render/foliage_shadow.rs | Разрешает fused-классификацию теней растительности при достаточном числе GPU workgroups. |
| `GRAPHON_GRASS_POINT_SHADOW_LOD` | целое 0…4 294 967 295 | 2 | перезапуск | render/renderer_encode.rs | Используется для граней точечного света и ограничивается существующими LOD меша. |
| `GRAPHON_INSTANCE_DIRTY_UPLOAD` | bool (0/1) | вкл. | перезапуск | render/renderer_prepare.rs | Загружает изменённые диапазоны данных, а не весь буфер. Не является кэшем изменений камеры. |
| `GRAPHON_GRAPH_DIRTY_UPLOAD` | bool (0/1) | вкл. | перезапуск | render/renderer_encode.rs | Разрешает загрузку только изменённых страниц и диапазонов. |
| `GRAPHON_ANIM_LOD` | bool (0/1) | вкл. | перезапуск | app/extract.rs | Разрешает снижать частоту расчёта удалённых аниматоров. |
| `GRAPHON_ANIM_LOD_NEAR` | число 1.0…1.8e19 | 20.0 | перезапуск | app/extract.rs | До этой дистанции анимация обновляется с полной частотой. |
| `GRAPHON_ANIM_LOD_MID` | число 1.0…1.8e19 | 50.0 | перезапуск | app/extract.rs | Эффективно не меньше дистанции ближнего LOD. |
| `GRAPHON_ICONS` | bool (0/1) | вкл. | штатная панель | app/app.rs; app/frame.rs; app/settings_window.rs | Настройки → Вьюпорт → Значки сущностей. Env влияет только на начало сессии. |

### Импорт и сборка игры

| Переменная | Тип / допустимый диапазон | Дефолт | Когда | Где читается | Что меняет |
|---|---|---|---|---|---|
| `GRAPHON_GESK_RESAMPLE` | число >0…480.0 | авто | следующая операция | app/gem_convert.rs | Следующая запись .gesk/.gean, исходные ключи не меняются. Авто: не пересэмплировать. |
| `GRAPHON_GESK_KEY_TOLERANCE` | число 0.0…3.4e38 | авто | следующая операция | app/gem_convert.rs | Следующая запись .gesk/.gean. Авто: не выполнять сокращение. |
| `GRAPHON_BUILD_DEBUG` | bool (0/1) | выкл. | следующая операция | app/job.rs | Следующая сборка, которую вы запустите в редакторе, использует профиль Debug вместо Release. |

### Диагностика

| Переменная | Тип / допустимый диапазон | Дефолт | Когда | Где читается | Что меняет |
|---|---|---|---|---|---|
| `GRAPHON_CULL_PROFILE_DETAIL` | bool (0/1) | выкл. | сразу/новый кадр | render/renderer_encode.rs | Со следующего кадра добавляет замеры участков cull_data; замеры создают небольшую дополнительную нагрузку. |
| `GRAPHON_INPUT_TRACE` | bool (0/1) | выкл. | сразу/новый кадр | app/input_trace.rs | Пишет подробные события игр и редактора в локальную консоль. Отключите после диагностики. |
| `GRAPHON_DUMP_RAW` | bool (0/1) | выкл. | сразу/новый кадр | render/renderer_prepare.rs | Перезаписывает artifacts/raw_frame.bin и artifacts/raw_lights.bin во время рендера. Используйте кратковременно: это запись на диск. |
| `GRAPHON_SG_DUMP_VARIANT` | bool (0/1) | выкл. | перезапуск | render/ensure.rs | При компиляции пишет WGSL в artifacts/sg_variant_*.wgsl. Не отправляет файлы вовне. |
| `GRAPHON_SG_DEBUG_NORMAL` | bool (0/1) | выкл. | перезапуск | render/ensure.rs | Отладочный вывод нормалей вместо альбедо; меняет G-Buffer, не материалы на диске. |
| `GRAPHON_SG_DEBUG_MARKER` | bool (0/1) | выкл. | перезапуск | render/ensure.rs | Записывает контрольное значение в G-Buffer. При одновременных режимах уступает отладке нормалей. |
| `GRAPHON_SG_DEBUG_GEOMN` | bool (0/1) | выкл. | перезапуск | render/ensure.rs | Отладочный вывод геометрических нормалей. Уступает маркеру и выводу в альбедо. |
| `GRAPHON_SG_DEBUG_NOOCT` | bool (0/1) | выкл. | перезапуск | render/ensure.rs | Отладочная запись нормалей без oct-кодирования. Самый низкий приоритет из четырёх вариантов. |
| `GRAPHON_SG_SKIP` | имена стадий через запятую (до 1024 символов) | пусто | перезапуск | render/encode_plan.rs; render/renderer_encode.rs | Имена стадий через запятую, например dof,bloom_down. Может нарушать изображение; только для диагностики, не для обычной работы. |
| `GRAPHON_TRANSPORT_DIAGNOSTICS` | bool (0/1) | выкл. | перезапуск | render/profiler_export.rs; render/transport_links.rs; render/transport.rs; render/transport_probe.rs | Добавляет ресурсы и счётчики диагностического readback. |
| `GRAPHON_PATH_AUDIT` | off / work / rays / proxy | off | перезапуск | render/profiler_export.rs; render/webray_profile.rs | Требует диагностику путей освещения для экспорта счётчиков. При активной странице staged WebRay может отказаться от запуска. |
| `GRAPHON_SSRTGI_AUDIT` | off / paths / closest / shadow / cascade / cascade-coverage / cascade-verify / ambient-cube / hybrid-routes / hybrid-results / hybrid-work | off | перезапуск | render/resources/ray_pipeline.rs, ssrtgi_hybrid.rs | Подменяет сырой сигнал RGB/YCoCg на диагностические значения. Время этого режима не сравнивать с обычным рендером. [Каналы](SSRTGI_HYBRID_SHADER.md). |
| `GRAPHON_WEBRAY_PROFILE` | bool (0/1) | выкл. | перезапуск | render/webray_profile.rs | Запрашивает отдельные проходы замера. Несовместимые настройки оставляют fused-путь. |
| `GRAPHON_WEBRAY_PROXY_BREAKDOWN` | bool (0/1) | выкл. | перезапуск | render/webray_profile.rs | В раздельном WebRay отдельно измеряет поиск геометрии и обработку попадания; включает цену промежуточного буфера. |
| `GRAPHON_RT_WAVEFRONT_VALIDATE` | bool (0/1) | выкл. | перезапуск | render/wavefront.rs | Включает дополнительные контрольные данные и проверку экспериментального RT-пути. |
| `JOLT_TRACE` | bool (env: наличие) | выкл. | перезапуск | jolt/step.rs | Печатает подробности ограничений физики в stderr/консоль. На больших сценах может существенно снизить скорость. |

## Известные переменные за пределами каталога

| Переменная/семейство | Почему не дублируется |
|---|---|
| GRAPHON_SETTINGS | Bootstrap пути к самому файлу настроек или off; не может безопасно храниться в файле, путь к которому выбирает. |
| GRAPHON_INPUT | Bootstrap пути или off для отдельного файла пользовательских input overrides. В редакторе остаются штатные настройки ввода; не меняем расположение файла во время сессии. |
| GRAPHON_PROJECT / GRAPHON_SCENE | Выбор файлов проекта и сцены на запуске (также основной CLI smoke-вход player); редактор сохраняет рабочую сцену и открывает сцены штатно. |
| GRAPHON_MODS | Player-only путь к loose-модам до загрузки мира; не монтирует внешние каталоги в рабочем редакторе автоматически. |
| GRAPHON_PANEL | Автоматическое открытие тестовой панели при запуске; её обычная открытость уже сохраняется в штатном UI. |
| GRAPHON_PLAY / GRAPHON_BUILD_NOW / GRAPHON_ROCKS / GRAPHON_STDIO_SMOKE | Одноразовые действия smoke-скриптов: мгновенный Play, запуск сборки, массовый спавн объектов, генерация тестовых строк. Не повторять при обычном перезапуске. |
| GRAPHON_SHADER_FUNCTIONS / GRAPHON_SHADER_GRAPH / GRAPHON_COMPUTE_STACK / GRAPHON_POST_GRAPH / GRAPHON_POST / GRAPHON_SG_PASS / GRAPHON_SG_COMPUTE | Автоподмена ассетов/проходов для smoke-входа; отдельные графы, функции, Compute/Post stacks назначаются штатно в проекте. Сохранение fixture-инъекций незаметно подменяло бы сцену/материалы. |
| GRAPHON_ANIM / GRAPHON_ANIM_CLIP / GRAPHON_MORPH | Фикстуры запуска: остановка аниматоров, принудительный клип, запекание весов в импортируемую тестовую геометрию. Сцена/анимации/морфы меняются собственными редакторами; не переносим глобальную fixture-подмену в user prefs. |
| GRAPHON_CANDIDATES_GPU_BACKEND | Только игнорируемый GPU parity-тест graphon_simulation_gpu; backend обычного редактора не читает этот ключ. |
| GRAPHON_BLUE_NOISE_CAPTURE / GRAPHON_BLESS / GRAPHON_AUDIO_DEVICE | Только встроенные тесты: путь PNG-скриншота, обновление эталона сцены, устройство теста OpenAL. Устройство обычного редактора уже выбирается в Настройки → Аудио. |
| GRAPHON_BLENDER_PATH | Существующий файл из переменной имеет приоритет над полем [Основные → Blender 3D](ASSETS.md#6-внешние-форматы-и-импорт). Профиль хранит только введённый пользователем путь в `blender_path`. |
| CARGO / PATH | Поиск исполняемых файлов инструментария. Редактор не изменяет эти переменные. |
| APPDATA / HOME / USERPROFILE / LOCALAPPDATA / XDG_CACHE_HOME / COMPUTERNAME / HOSTNAME | Пути ОС и имя машины (системный профиль, кэш, тестовая baseline). |
| WGPU_BACKEND / WGPU_* / VK_* / RUST_LOG / RUST_LOG_STYLE / ALSOFT_* | Переменные сторонних wgpu/Vulkan, env_logger и OpenAL, а не каталог GraphonEngine. Исключение: движок сам задаёт политику WGPU_VALIDATION_INDIRECT_CALL, поэтому она добавлена. |
| GRAPHON_INSTANCE_CHANGE_CACHE | Намеренно не возвращён. Не зарегистрирован, не читается и не влияет на видимость или движение камеры. |
| GRAPHON_EXPORT_ERROR | Не переменная: метка результата Blender в stdout. |

## Параметры только для тестов, CI и запускных сценариев

Ниже — отдельные run parameters тестов/бенчмарков; каталог не превращает
их в настройки рабочего движка. Например, `GRAPHON_GPU_TIMING` и
`GRAPHON_GI_MODE` в пробах выбирают измерительный сценарий. В обычном
редакторе это штатные «GPU timestamps» в профайлере и режим GI.
Перечень включает ссылки из сценариев PowerShell, где некоторые имена
только назначаются дочерним процессам; это не доказывает runtime-read в редакторе.

| Имя | Фикстура/сценарий |
|---|---|
| `FOG_SAVED_OUT` | fog_temporal_smoke |
| `FOG_SAVED_REFERENCE` | fog_temporal_smoke |
| `FOG_STATIC_EPS` | fog_temporal_smoke |
| `FOG_TERRAIN_DIAG` | fog_temporal_smoke |
| `FOG_TERRAIN_ORBIT` | fog_temporal_smoke |
| `FOG_TERRAIN_SAVED` | fog_temporal_smoke |
| `FOG_TRAIL_DIAG` | fog_temporal_smoke |
| `GRAPHON_ANAMORPHIC` | screenshot |
| `GRAPHON_ANIM_TIME` | screenshot, tests |
| `GRAPHON_AUTOEXPOSURE` | screenshot |
| `GRAPHON_BANDS` | screenshot |
| `GRAPHON_BLOOM` | screenshot |
| `GRAPHON_BLUE_NOISE_BENCH_REPEATS` | acceptance |
| `GRAPHON_BLUE_NOISE_FIXTURES` | acceptance |
| `GRAPHON_BLUE_NOISE_KTX_CAPTURE` | acceptance |
| `GRAPHON_BUCKET_MEMBERSHIP_SMOKE` | material_pass_smoke |
| `GRAPHON_CA` | screenshot |
| `GRAPHON_CAS` | screenshot |
| `GRAPHON_CASCADES` | shadow_probe |
| `GRAPHON_COMPLEMENTARY_ALPHA_SMOKE` | hashed_alpha_smoke, validate_dithering |
| `GRAPHON_COMPUTE_PREVIEW` | sg_smoke |
| `GRAPHON_CONTACT_ASYNC_SMOKE` | point_shadow_smoke, validate_vgsf |
| `GRAPHON_CONTACT_BENCH` | point_shadow_smoke |
| `GRAPHON_CONTACT_HARDWARE` | point_shadow_smoke, validate_vgsf |
| `GRAPHON_CONTACT_HYBRID` | point_shadow_smoke, validate_vgsf |
| `GRAPHON_CONTACT_SMOKE` | point_shadow_smoke |
| `GRAPHON_DALTONIZE` | screenshot |
| `GRAPHON_DEBUG` | terrain_grass_smoke |
| `GRAPHON_DECALS` | screenshot, sg_smoke |
| `GRAPHON_DITHER_CAMERA_SMOKE` | hashed_alpha_smoke, validate_dithering |
| `GRAPHON_DITHER_FAST_PERF` | hashed_alpha_smoke |
| `GRAPHON_DITHER_PERF` | hashed_alpha_smoke, validate_dithering |
| `GRAPHON_DITHER_SIZE` | hashed_alpha_smoke, validate_dithering |
| `GRAPHON_DITHER_STABLE_SMOKE` | hashed_alpha_smoke |
| `GRAPHON_DLAA` | screenshot |
| `GRAPHON_DLAA_DEBUG` | screenshot |
| `GRAPHON_DLAA_STRENGTH` | screenshot |
| `GRAPHON_DOF` | screenshot |
| `GRAPHON_DOF_FOCUS` | screenshot |
| `GRAPHON_DUMP_ATLAS` | screenshot |
| `GRAPHON_ENV_SPEC` | screenshot |
| `GRAPHON_EXPOSURE_KEY` | screenshot |
| `GRAPHON_EYE` | custom_lighting_smoke, screenshot, unlit_scene_smoke, z_prepass_perf_smoke |
| `GRAPHON_FLARES` | screenshot |
| `GRAPHON_FOG` | screenshot, sg_smoke |
| `GRAPHON_FORWARD_OPAQUE_SMOKE` | cloth_two_sided_smoke, tess_smoke |
| `GRAPHON_FPS_ASSERT` | player_smoke |
| `GRAPHON_FRAME` | screenshot |
| `GRAPHON_GI` | screenshot, sg_smoke |
| `GRAPHON_GI_MATRIX` | forward_p0_validate, gi_accum_smoke |
| `GRAPHON_GI_MODE` | forward_p0_validate, screenshot, tests |
| `GRAPHON_GI_PROFILE` | gi_accum_smoke |
| `GRAPHON_GLASS` | forward_p0_validate, screenshot, sg_smoke |
| `GRAPHON_GLASS_DEPTH` | forward_p0_validate, screenshot |
| `GRAPHON_GODRAYS` | screenshot |
| `GRAPHON_GPU_TIMING` | foliage_shadow_ab, planar_perf_smoke, profiler_smoke, scatter_perf_smoke, ssr_hiz_perf_smoke, z_prepass_perf_smoke |
| `GRAPHON_GRAIN` | screenshot |
| `GRAPHON_GRASS_LOD` | terrain_grass_smoke |
| `GRAPHON_GRASS_OCCL` | terrain_grass_smoke |
| `GRAPHON_GRASS_SHADOW_STRESS` | point_shadow_smoke |
| `GRAPHON_GRID` | screenshot |
| `GRAPHON_GRID_STEP` | screenshot |
| `GRAPHON_HASH_BASELINE_REF` | conformance |
| `GRAPHON_INDIRECT` | screenshot |
| `GRAPHON_LIGHTS` | screenshot, sg_smoke |
| `GRAPHON_LOD` | screenshot |
| `GRAPHON_LOD_BIAS` | screenshot |
| `GRAPHON_LOOK` | custom_lighting_smoke, screenshot, unlit_scene_smoke, z_prepass_perf_smoke |
| `GRAPHON_MESH_BLEND` | mesh_blend_smoke, screenshot |
| `GRAPHON_MESH_BLEND_FORWARD_SG` | mesh_blend_smoke |
| `GRAPHON_NEDO_BASELINE_REF` | conformance |
| `GRAPHON_NV` | screenshot |
| `GRAPHON_OCCLUSION_PERF` | occlusion_smoke |
| `GRAPHON_PARTICLES` | screenshot, sg_smoke |
| `GRAPHON_PARTICLE_HASHED` | vfx_smoke |
| `GRAPHON_PARTICLE_SG` | forward_p0_validate, vfx_smoke |
| `GRAPHON_PERF` | async_compute_smoke |
| `GRAPHON_PIXELATE` | screenshot |
| `GRAPHON_PLANAR` | screenshot |
| `GRAPHON_PLANAR_NORMAL` | screenshot |
| `GRAPHON_PLANAR_SCALE` | planar_perf_smoke, screenshot |
| `GRAPHON_PLANAR_SHADOWS` | planar_perf_smoke, screenshot |
| `GRAPHON_PROBE` | reflection_probes_smoke, screenshot |
| `GRAPHON_PROBE_BOX` | reflection_probes_smoke |
| `GRAPHON_PROBE_BOXPROJ` | reflection_probes_smoke |
| `GRAPHON_PROBE_OBJMODE` | reflection_probes_smoke |
| `GRAPHON_PROBE_SHAPE` | reflection_probes_smoke |
| `GRAPHON_PROFILER_TAG` | profiler_smoke |
| `GRAPHON_PT_DENOISE` | screenshot |
| `GRAPHON_PT_FRAMES` | forward_p0_validate, screenshot |
| `GRAPHON_PT_SWEEP` | screenshot |
| `GRAPHON_PT_TEMPORAL` | screenshot |
| `GRAPHON_PURKINJE` | screenshot |
| `GRAPHON_REFLECTION_PROBES` | screenshot |
| `GRAPHON_RP_MODE` | reflection_probes_smoke |
| `GRAPHON_SCATTER_AB` | scatter_camera_smoke |
| `GRAPHON_SCATTER_ENCODE_LOG` | foliage_shadow_ab, scatter_perf_smoke |
| `GRAPHON_SCATTER_GPU_SMOKE` | scatter_camera_smoke |
| `GRAPHON_SCATTER_GPU_TILE_SIZE` | scatter_perf_smoke |
| `GRAPHON_SCATTER_HOST_SCALE` | scatter_camera_smoke |
| `GRAPHON_SCATTER_OS_LOG` | foliage_shadow_ab, scatter_perf_smoke |
| `GRAPHON_SCATTER_PERF_CAPTURE` | scatter_perf_smoke |
| `GRAPHON_SCATTER_PERF_DYNAMIC` | scatter_perf_smoke |
| `GRAPHON_SCATTER_PERF_EDITOR_TOUCH` | scatter_perf_smoke |
| `GRAPHON_SCATTER_PERF_FRAMES` | foliage_shadow_ab, scatter_perf_smoke |
| `GRAPHON_SCATTER_PERF_GPU` | scatter_perf_smoke |
| `GRAPHON_SCATTER_PERF_ONLY_CAMERA` | foliage_shadow_ab, scatter_perf_smoke |
| `GRAPHON_SCATTER_PERF_ONLY_VARIANT` | foliage_shadow_ab, scatter_perf_smoke |
| `GRAPHON_SCATTER_PERF_TAG` | foliage_shadow_ab, scatter_perf_smoke |
| `GRAPHON_SCATTER_PERF_WARMUP` | foliage_shadow_ab, scatter_perf_smoke |
| `GRAPHON_SELECTED` | screenshot |
| `GRAPHON_SEQ_TIME` | screenshot |
| `GRAPHON_SETTLE` | screenshot |
| `GRAPHON_SG_CANON` | gsgdump |
| `GRAPHON_SG_CUSTOM` | sg_smoke |
| `GRAPHON_SG_DUMP` | sg_smoke |
| `GRAPHON_SG_FREELIGHT` | sg_smoke |
| `GRAPHON_SG_MAT` | sg_smoke |
| `GRAPHON_SG_MATVAL` | sg_smoke |
| `GRAPHON_SG_NOLIGHTS` | sg_smoke |
| `GRAPHON_SG_NOSHADOW` | sg_smoke |
| `GRAPHON_SG_PREVIEW` | sg_smoke |
| `GRAPHON_SG_PROBE_NODES` | probe_volume_smoke, reflection_probes_smoke |
| `GRAPHON_SG_SECTIONS` | sg_smoke |
| `GRAPHON_SG_SKY` | sg_smoke |
| `GRAPHON_SG_SOLO` | sg_smoke |
| `GRAPHON_SG_SURF` | sg_smoke |
| `GRAPHON_SG_SURFVAL` | sg_smoke |
| `GRAPHON_SG_TAG` | sg_smoke |
| `GRAPHON_SG_VIEW` | sg_smoke |
| `GRAPHON_SG_WGSL` | gsgdump |
| `GRAPHON_SHADOWS` | sg_smoke |
| `GRAPHON_SHADOW_BLUR` | screenshot, shadow_probe |
| `GRAPHON_SHADOW_BLUR_R` | screenshot, shadow_probe |
| `GRAPHON_SHADOW_DEBUG` | screenshot, sg_smoke, shadow_probe |
| `GRAPHON_SHADOW_LEVEL` | shadow_probe |
| `GRAPHON_SHADOW_MAXDIST` | screenshot |
| `GRAPHON_SHADOW_MAX_DIST` | shadow_probe |
| `GRAPHON_SHADOW_PAD` | screenshot |
| `GRAPHON_SHADOW_SIZE` | screenshot |
| `GRAPHON_SHADOW_SPLITS` | screenshot |
| `GRAPHON_SHADOW_STRESS` | point_shadow_smoke |
| `GRAPHON_SIGNAL_ATROUS_SMOKE` | hashed_alpha_smoke, validate_dithering |
| `GRAPHON_SI_MODE` | screen_indirect_smoke |
| `GRAPHON_SKY` | screenshot |
| `GRAPHON_SKY_INTENSITY` | screenshot |
| `GRAPHON_SMAA` | screenshot |
| `GRAPHON_SMAA_DEBUG` | screenshot |
| `GRAPHON_SMAA_STRENGTH` | screenshot |
| `GRAPHON_SMAA_THRESHOLD` | screenshot |
| `GRAPHON_SMOKE_FRAMES` | ai_demo_smoke, curve_smoke, navmesh_smoke, player_smoke, profiler_smoke, vfx_smoke |
| `GRAPHON_SPLIT_SMOKE_FRAMES` | async_compute_smoke |
| `GRAPHON_SSR` | screenshot, sg_smoke |
| `GRAPHON_SSR_ROUGHNESS` | screenshot |
| `GRAPHON_SSR_TEMPORAL` | screenshot, ssr_temporal_smoke |
| `GRAPHON_STRICT_GRAPH_SMOKE` | hashed_alpha_smoke, validate_dithering |
| `GRAPHON_SUN` | screenshot |
| `GRAPHON_SUN_SIZE` | shadow_probe |
| `GRAPHON_SURFACE_FLASH` | screenshot |
| `GRAPHON_TAA` | forward_p0_validate, screenshot, sg_smoke, shadow_probe, ssao_smoke, terrain_grass_smoke |
| `GRAPHON_THERMAL` | screenshot |
| `GRAPHON_TIME` | screenshot |
| `GRAPHON_TOPDOWN` | shadow_probe |
| `GRAPHON_TRANSPARENCY_MODE` | screenshot |
| `GRAPHON_UPLOAD_SMOKE_FRAMES` | pool_address_probe, upload_belt_smoke |
| `GRAPHON_UPLOAD_SMOKE_OUTPUT_DIR` | pool_address_probe |
| `GRAPHON_UPLOAD_SMOKE_SCENE` | pool_address_probe, upload_belt_smoke |
| `GRAPHON_VGSF_ASYNC_SMOKE` | point_shadow_smoke, validate_vgsf |
| `GRAPHON_VGSF_DENSE` | point_shadow_smoke, validate_vgsf |
| `GRAPHON_VGSF_FORWARD` | point_shadow_smoke, validate_vgsf |
| `GRAPHON_VGSF_QUALITY` | point_shadow_smoke, validate_vgsf |
| `GRAPHON_VGSF_QUARTER` | point_shadow_smoke, validate_vgsf |
| `GRAPHON_VGSF_SMOKE` | point_shadow_smoke, validate_vgsf |
| `GRAPHON_VIEWS` | forward_p0_validate, screenshot |
| `GRAPHON_VOLUMES` | screenshot |
| `GRAPHON_WARMUP` | forward_p0_validate, screenshot |
| `GRAPHON_Z_PREPASS` | screenshot |
| `JOLT_NO_G` | tests |
| `JOLT_V0` | tests |
| `MSDF_DUMP` | ui_msdf_smoke |
| `PROBE_GROUND` | fog_bands_smoke |
| `PROBE_IN` | fog_bands_smoke |
| `PROBE_META_FLOATS` | hybrid |
| `PROBE_OUT` | fog_bands_smoke |
| `PROBE_POOLS` | pool_address_probe |
| `PROBE_RESIDENCY_CYCLE` | pool_address_probe |
| `PROBE_SAMPLED_LIMIT` | pool_address_probe |
| `PROBE_STREAM_ASSET` | pool_address_probe |
| `PROBE_TABLE_BYTES` | hybrid |
| `SMOKE_BOUNCE` | probe_volume_smoke |
| `SMOKE_FLAT` | probe_volume_smoke |
| `SMOKE_NX` | probe_volume_smoke |
| `SMOKE_NY` | probe_volume_smoke |
| `SMOKE_NZ` | probe_volume_smoke |
| `SMOKE_RAYS` | probe_volume_smoke |
| `SMOKE_REL` | nla_smoke |
| `SPEEDTREE_REIMPORT` | speedtree_smoke |
| `SPEEDTREE_XML` | speedtree_smoke |
| `SSR_FIREFLY_MEDIAN_GAIN` | tests |
| `SSR_HISTORY_MAX_SAMPLES` | tests |
| `SSR_HISTORY_SIGMA` | tests |
| `SSR_MATRIX` | ssr_temporal_smoke |
| `SSR_SPATIAL` | tests |
| `SSR_SPATIAL_ROUGH_MIN` | tests |
| `SSR_TRAIL_ALPHA` | ssr_temporal_smoke |
| `SSR_TRAIL_ORBIT_DEG` | ssr_temporal_smoke |
| `SSR_TRAIL_TAA_OFF` | ssr_temporal_smoke |
| `SSR_VNDF` | tests |
| `TRANSPORT_CAMERA_PATH` | transport_scene_probe |
| `TRANSPORT_FRAMES` | transport_scene_probe |
| `TRANSPORT_FRESH_PIVOT` | transport_scene_probe |
| `TRANSPORT_PATH_REFERENCE` | transport_scene_probe |
| `TRANSPORT_PROFILER_CSV` | transport_scene_probe |
| `TRANSPORT_RESIDENCY_HOLD` | transport_scene_probe |
| `TRANSPORT_SSRTGI_PIVOT_CONFIG` | ssrtgi |
| `TRANSPORT_WARM` | transport_scene_probe |
| `WAVE1_DUMP` | ui_wave1_smoke |

Проверка всей границы: `python scripts/audit_runtime_settings.py`.
Она контролирует прямые и вычисляемые аргументы `std::env::var[_os]` в
рабочих модулях и обязательную документацию для каждой строки каталога.
