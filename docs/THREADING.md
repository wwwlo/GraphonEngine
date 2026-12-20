# Потоки и асинхронные операции

Документ фиксирует текущие границы владения. Новые режимы concurrency сначала
остаются opt-in; последовательные пути являются рабочим fallback.

## Владельцы

- **Main/UI:** `World`, fixed-step, behavior host, extract, egui/`UiRuntime`,
  редактор и OpenAL. В worker нельзя передавать ссылки на эти объекты.
- **Render:** `wgpu::Device/Queue`, основной encode, submit, acquire/present и
  GPU-readback. Main получает только owned `RenderSnapshot` и слоты результатов.
- **Background:** чистые CPU/IO-задачи над owned входом. Результат применяется
  на потоке-владельце состояния; worker не делает GPU-submit и не пишет `.meta`.

## Телеметрия

`FrameReport` и CSV профайлера разделяют `update_ms`, `extract_ms`, `ui_ms`,
`prep_ms`, `encode_ms`, `acquire_ms`, `submit_ms`, `readback_wait_ms`,
`present_ms`, `post_present_ms` и `present_wait_ms`. `acquire_ms` показывает
ожидание/retries свопчейна, `post_present_ms` — poll/collect и запуск previews;
разность `present_wait_ms - post_present_ms` покрывает преимущественно сон
пейсера. `readback_wait_ms` относится к остающимся редким
синхронным readback (например, bake reflection-пробы), а не к неблокирующим
preview/timer/occlusion. CSV также содержит `EncodeBreakdown` (`encode_setup_ms`,
`encode_csm_ms`, `encode_prepare_uniforms_ms`, `upload_finish_ms`,
`stages_wall_ms`, `encode_tail_ms`) и тайминги `PrepBreakdown`; это тот же
источник, что у scatter-smoke, без второго набора покадровых измерений.
Последовательный stage-path дополнительно разделяет `range_setup_ms`,
`encoder_create_ms`, `stage_loop_ms`, `timer_finish_ms`, `encoder_finish_ms`,
`report_merge_ms` и `gpu_assign_ms`, чтобы отделить API/служебный overhead от
самих `StageReport::cpu_ms`.

GPU timestamp привязан к отчётному пассу через `StageReport::sub_pass_pairs`.
Индекс пары query-слотов хранится рядом с именем пасса, поэтому copy и пассы
без timestamp не сдвигают чужие значения. Данные GPU timer приходят с лагом
в кадр и относятся к предыдущему кадру, а пары текущего кадра выдаёт атомарный
курсор (порядок может отличаться). Поэтому мс подбираются по логическому пассу
`PassKey { стадия, метка, вхождение }` (`FrameReport::assign_gpu_ms_by_key`),
а не по номеру пары: смена гейтов или параллельного порядка не сдвигает чужие
замеры. Пары остаются явными в `sub_pass_pairs` для записи.

### Vulkan Acquire

В «Профайлере» под графиком времени кадра видны общее время Acquire,
режим показа и номер кадра. Наведите курсор на строку Acquire, чтобы увидеть
число попыток и время восстановления. Для нативного Vulkan на Windows и Linux
`FrameReport::acquire_profile` содержит замеры CPU по всем попыткам кадра.
Они доступны и при выключенной галке GPU. CSV сохраняет их в миллисекундах
в трёх последних столбцах.

| Столбец | Что измеряет |
|---|---|
| `acquire_previous_submission_wait_ms` | `wait_for_fence` до повторного использования семафора. Ожидается последняя отправка, использовавшая этот семафор |
| `acquire_next_image_ms` | Вызов `vkAcquireNextImageKHR`, включая попытки с результатом Outdated |
| `acquire_win32_fence_wait_ms` | Ожидание готовности полученного изображения в `vkWaitForFences` на Windows |

Пустая ячейка означает, что этап не выполнялся или замер недоступен.
Нулевое значение означает, что таймер не зарегистрировал задержку.
Все три интервала входят в `acquire_call_ms` вместе со сбросом fence и
остальной работой wgpu. Время вне вызовов, включая переконфигурацию между
попытками, входит в `acquire_recovery_ms`. Их сумма даёт `acquire_ms`
с точностью до округления. Очередь и её callback по-прежнему измеряются
только при включённых GPU-таймстампах.

### Indirect validation

`Gfx::create_surface` по умолчанию снимает `VALIDATION_INDIRECT_CALL`, сохраняя
остальные DEBUG/VALIDATION-флаги. Встроенная проверка wgpu создаёт staging-buffer
при `CommandEncoder::finish`; на проверенном NVIDIA/WDDM-пути это вызывало
`DxgkQueryAdapterInfo` и рост live encode с 6,9 до 12,2 мс при открытом Brave.
GE сам формирует indirect-аргументы через cull/compute-стадии. Для диагностики
некорректных indirect-буферов задайте `WGPU_VALIDATION_INDIRECT_CALL=1` до
создания Instance; `0` и отсутствие переменной оставляют проверку выключенной.

### Egui staging

`vendor/egui-wgpu` хранит собственный persistent `StagingBelt` (chunk 4 МиБ) на
render-потоке. `update_buffers` записывает VB/IB в общий overlay-encoder через
belt вместо двух `Queue::write_buffer_with` с новым staging-buffer на каждый
кадр. Порядок остаётся `belt.write → finish_and_recall_on_submit →
encoder.finish → queue.submit`; destination-буферы не дублируются, а chunks
возвращаются штатным `device.poll`. Uniform, texture-delta, LoadOp::Clear и
отдельный overlay-submit не меняются.

### Диагностика внешней interference в scatter-smoke

`GRAPHON_SCATTER_OS_LOG=1` включает компактный покадровый лог без обязательного
дампа всех стадий. `GRAPHON_SCATTER_ENCODE_LOG=full` можно добавить для прежнего
полного `STAGE`/`PASS`-вывода. Оба режима предназначены для диагностики, а не для
чистых benchmark-замеров: печать и WinAPI-счётчики сами вносят небольшой overhead.

- `CPU encode_user_q/encode_kernel_q` — user/kernel-время текущего потока по
  `GetThreadTimes`. На проверенной Windows 10 эти значения квантуются с шагом
  15,625 мс даже после `timeBeginPeriod(1)`, поэтому поля `*_offcpu_coarse` годятся
  только как грубый признак на длинных спайках, а не для анализа обычных кадров.
  `submit_*` и `poll_*` измеряются так же, `encode_cycles` — высокоточный счётчик
  через `QueryThreadCycleTime`. `unsupported` означает недоступность, а не ноль.
  Это время именно текущего render-потока: scoped encode-workers в него не входят.
- `ENCODE_PARTS` раскладывает старый остаток `encode − prep − Σ stage CPU` на
  `setup`, `csm`, `prepare`, `upload_finish`, `stages_wall`, `tail` и небольшой
  `untracked` вне `encode_frame` (построение плана/упаковка CB).
- `PREP_PARTS` разделяет `prepare` на `frame_uniforms`, `scene_assets`, `cull_data`
  и остаток (SMAA/tess/LOD/декали). Старые вложенные GI/instance/custom/graph
  таймеры сохранены и не суммируются с этими внешними интервалами.
- `OS` снимается не чаще чем раз в 250 мс: `system_busy` — занятость всех логических CPU,
  `graphon_cores`/`brave_cores` — CPU-потребление процесса в единицах полностью
  занятого ядра (`1.0` = один логический CPU), `brave_processes` — число процессов
  `brave.exe`. `thread_wall/user/kernel/offcpu` относятся к этому же окну
  текущего потока и усредняют квантование `GetThreadTimes` на длинном интервале.
  Фактическая длительность записана в `thread_wall_ms`: после неудачного сэмпла
  следующее окно может быть длиннее 250 мс, абсолютные мс сравнивать с её учётом.
  В CSV последний сэмпл повторяется с его `os_timestamp_ms`, поэтому соседние
  кадры ссылаются на один и тот же интервал измерения.

Чтение спайка: wall и оконный `thread_offcpu` растут при плоских user+kernel — поток вытесняется
или ждёт; растёт kernel — время проводится в syscall/драйвере; растут user и
cycles — увеличилась собственная CPU-работа; растёт `poll` при плоском encode —
подозрение на GPU/queue back-pressure. Для GPU power-state отдельно полезен
внешний read-only `nvidia-smi --query-gpu=pstate,clocks.sm,utilization.gpu`;
headless GPU-timestamp не заменяет наблюдение за состоянием драйвера.

## Readback

Общий `PreviewReadback` выполняет copy сразу после рендера превью, затем
`map_async` после submit. Staging buffer и receiver остаются in-flight;
следующие кадры делают `poll(Poll)` и `try_recv`. Ошибка map освобождает слот.

- Mesh/material/compute preview: до двух новых задач каждого типа на кадр,
  не более двух in-flight на тип. Запросы хранятся в carry-over очереди и
  дедуплицируются по ключу.
- Миниатюра ресурса рендер-графа: один in-flight, троттлинг 500 мс. `taa_out`
  публикуется и под общим именем, и под именем фактического parity-таргета.
- Фото: copy swapchain выполняется до present, максимум четыре in-flight.
  Дополнительные запросы ждут в bounded backlog (16), а не теряются и не
  отключают editor overlay без самого фото. RGBA передаётся `PngWriter`; PNG encode и файловая запись идут вне
  render-потока. При выходе принятые readback дожидаются, writer завершает
  принятые файловые задачи в FIFO.

Синхронные обёртки остаются для smoke и редких bake/debug-сценариев.

## BackgroundExecutor

`graphon_app::background` — bounded std-only очередь без tokio/rayon.
`TaskKey { kind, id, generation }` дедуплицирует работу; `try_submit_latest`
отменяет предыдущую задачу через cooperative `CancelToken`. `Completion`
старого поколения имеет `is_current() == false` и не применяется. Паника
задачи превращается в `TaskError::Panic` и не останавливает worker.

Обычный `Drop` отменяет и выбрасывает ещё не начатые задачи. Для короткой
файловой записи предусмотрен `shutdown()`: сначала завершить принятую очередь,
затем join. `PngWriter` использует именно его.

Миниатюры Content Browser читают только готовый runtime `.gtex`. Первая
конверсия и запись `.meta` остаются на main; `invalidate_asset` увеличивает
поколение и отсекает поздний результат.

## Behavior Runtime

Behavior больше не передаёт `&mut World` worker-потокам. Компиляция `.geb`
собирает консервативный `BgNodeAccess` для всего плана; неизвестная или
неаудированная нода по умолчанию остаётся `MainThreadOnly`.

- `LOCAL`-планы работают только с `BgRuntime/BgFrame` и исполняются
  persistent `BatchExecutor` workers.
  `BatchExecutor::run_batch` планирует owned-графы чанками
  (в `Shared` — обычно два чанка на worker, при более чем 8192
  графах — четыре; в `Steal` — четыре с пределом 64 графа на чанк).
  По умолчанию используется `BatchScheduling::Auto`: singleton выполняется
  inline без пробуждения worker (исключения по-прежнему перехватываются),
  короткая или ровная многозадачная нагрузка отправляется
  **одним захватом блокировки** в общую FIFO-очередь (injector).
  Для batch до 64 заданий на worker не снимаются времена чанков:
  на этом размере overhead самой телеметрии заметен относительно работы.
  Если предыдущий более крупный batch имел сильный перекос по длительности чанков
  (max > 3× среднего и > 250 мкс), следующий batch достаточно большого
  размера распределяется по локальным очередям с **Work Stealing**.
  Возврат к ровной нагрузке переключает следующий batch обратно на injector.
  Такой прогноз не меняет корректность: он только выбирает способ выдачи
  задач; при смене формы нагрузки адаптация запаздывает на один batch.
  Для воспроизводимых A/B-тестов есть
  `BatchExecutor::with_scheduling(worker_count, BatchScheduling::{Shared,Steal})`.

  В режиме stealing размер чанка дополнительно ограничен 64 графами:
  тяжёлую группу можно распределить по нескольким worker, не дробя
  короткие и ровные batch на сотни сообщений.
  Публикация предварительно группирует чанки по worker:
  максимум один `Mutex` на локальную очередь при отправке batch.
  Worker берёт свои задачи с начала FIFO, при простое похищает чанк
  с конца чужой очереди. Атомарные счётчики пустых очередей позволяют
  не захватывать соответствующие mutex. `Condvar` будит ожидающие потоки.
  Результаты поступают по одному пакету на чанк, слияние результатов
  и `BgCommand` строго в исходном порядке. Panic каждого графа изолирован.
  `Drop` отменяет незабранные чанки и дожидается исполняющихся.
  После оптимизации 2026-12-07 `run_jobs_into` принимает contiguous `Vec<BgLocalJob>`
  и переиспользуемый `Vec<Result<...>>` без boxing на каждый граф.
  Завершения чанков агрегируются в одном per-batch completion collector:
  один сигнал после завершения всех чанков, вместо отдельных MPSC
  сообщений. Перемещённые чанки сохраняют исходные диапазоны индексов,
  а shutdown возвращает `BatchError::Shutdown` для отброшенных работ.
  Scratch-ёмкости meta, job list, result list и отдельных `BgCommand`
  сохраняются между fixed/frame проходами. Stealing использует
  переиспользуемые групповые очереди.

  Adaptive Serial/Parallel оценивает сумму средних CPU nanoseconds из
  `BgRuntime::perf`. При стоимости менее 120 мкс, одном графе или одном
  worker выполняется inline без wakeups; до первого измерения принимается
  консервативная стоимость 25 мкс/граф. Для профилирования,
  проверки RAW-барьеров и A/B существует `GRAPHON_BEHAVIOR_FORCE_PARALLEL=1`:
  допустимые worker-графы будут отправляться в поток даже в одиночку
  (при `GRAPHON_BEHAVIOR_MT=1` и числе workers > 1). Это принудительный
  диагностический режим, не default. Контрактные проверки, изоляция panic
  и порядок deferred-команд остаются теми же, что у worker-пути.

  `BgWorldSnapshot` сохраняет один `Arc` и map-ёмкости между барьерами.
  Состав и порядок сущностей сравниваются с предыдущим состоянием;
  хеш-таблицы очищаются при смене набора полей, при удалении сущностей
  устаревшие ключи удаляются. Неизменившиеся теги не клонируются,
  неизменившиеся позиции/матрицы/parent не перезаписываются.
  Пока нет универсальных dirty-bit для всех world mutation paths, поэтому
  обнаружение изменений всё ещё требует обхода запрошенных сущностей;
  это инкрементальное обновление данных, но не O(changed) обход.

  Chunk scheduling и Work Stealing не отменяют RAW/WAR/WAW барьеры,
  не делают запись в `World` параллельной; выигрыш нужно проверять
  на реальных Behavior-графах.
- `WORLD_READ`-планы получают owned immutable `BgWorldSnapshot`. Snapshot
  строится owner-thread на batch-барьере; ссылок на `World` в worker нет.
- `SELF_WRITE` (`Translate/Rotate`) и `DEFERRED_WRITE` (`SetPosition`,
  `SetEnabled`, `CameraLookAt`, `AddTag`, `RemoveTag`) возвращают `BgCommand`;
  команды применяются owner-thread строго в submission order. План с world-read
  и write остаётся serial; чтение runtime-переменных (`GetHealth`,
  `GetEntityVar`) также serial для сохранения same-pass видимости.
  Команды аварийного worker job не воспроизводятся.
- Переход deferred-write → world-read автоматически завершает batch и строит
  новый snapshot (RAW barrier). Перед любым serial/main-thread планом batch
  также полностью merge-ится. Публикация событий остаётся serial, поэтому
  прежняя same-pass видимость событий не меняется.
- Нарушение access-контракта или panic worker'а fail-closed отключает Behavior
  MT для текущего мира вместо продолжения с потенциально неверной семантикой.
- A* `MoveTo/Chase` выполняется отдельным bounded `BackgroundExecutor`;
  результат применяется только owner-thread. `nav_epoch` отбрасывает ответы
  прошлой Play-сессии, а TTL готового пути остаётся совместим с AI LOD.
- `BgRuntime::perf` хранит ticks/last/avg/max CPU time и число шагов.
  Behavior Debug показывает эти значения для выбранного runtime-инстанса.
  Настройки редактора → **Behavior Runtime** показывают worker count,
  parallel/serial jobs, batches, parallel/serial wall-time и nav queue/in-flight,
  а также позволяют A/B отключить MT/async navigation.
  `GRAPHON_BEHAVIOR_MT=0` — serial fallback;
  `GRAPHON_BEHAVIOR_THREADS=N` задаёт worker count до 32.

По умолчанию CPU-бюджет не oversubscribe-ит машину: один логический CPU
резервируется owner/render thread, 1–2 — async navigation, Behavior получает
остаток (не более 8). Ручной override может сознательно выбрать больше.

## CPU workers

- `GRAPHON_PHYS_THREADS=1` — прежняя однопоточная физика (default). Значения
  2–4 включают существующий scoped Jolt `JobPool` при входе в Play. Настройка
  не записывается в replay op-log; ST/MT `state_hash` проверен на 300 шагах.
- `GRAPHON_EXTRACT_THREADS=1` — прежний последовательный extract (default).
  Значения 2–4 включают scoped map для grass/scatter чанков от 2048
  точек при cache miss. Каждая точка пишется в слот исходного индекса, а snapshot
  и custom параметры собираются последовательно, поэтому порядок и значения ST/MT
  совпадают. Модели, world-bounds и пространственные 2-м чанки кэшируются между
  кадрами;
  ключ включает точки, настройки типа, transform хоста и поколения мешей.
  Чанковый frustum/far-cull заполняет отдельную camera-visibility маску,
  не удаляя инстансы из общего snapshot: тени и GI сохраняют полный набор.

Параллельный prepare instance records не внедрён: A/B 2026-11-28 на
`test_terrain.ges` не показал устойчивого p50/p95 выигрыша ни для двух, ни для
четырёх ежекадровых scoped workers. Последовательный путь пишет записи прямо
в переиспользуемые срезы без промежуточных Vec и лишнего зануления; повторять
эксперимент стоит только с persistent workers или иным доказанным hotspot.

## Параллельный encode (этап 4)

- `GRAPHON_ENCODE_THREADS=N` (1..8, default 1) — кадр кодируется в N
  непрерывных диапазонов канонического списка стадий (`partition_stages`).
  `1` — прежний один `CommandBuffer`; `N>1` — по буферу на диапазон.
- `GRAPHON_PARALLEL_ENCODE=1` (default off) — диапазоны кодируются
  scoped-воркерами (`std::thread::scope`, первый диапазон — на самом
  render-потоке). Без флага N>1 остаётся последовательным multi-CB.
- Вызывающий отправляет ВСЕ буферы ОДНИМ `queue.submit` в каноническом
  порядке: GPU исполняет их так же, как один буфер, включая переходы
  состояний ресурсов. `Renderer::render` всегда сохраняет legacy-режим одного
  CB и ничего не отправляет сам. Живой цикл и `profiler_smoke` используют
  `Renderer::render_batched` и отправляют сами.
- `FrameResources` в энкоде доступен пассам только по `&`: мутации собираются
  в `RangeSideEffects` диапазона (tess `pending`, `env_spec_hash`,
  `ui_overlay_content`) и применяются после join в каноническом порядке.
  `queue.write_buffer/write_texture` пассов остаются на месте (разные
  регионы, порядок относительно единственного submit сохраняется).
- Per-range `FrameReport` сливается по абсолютному индексу стадии; CPU-гейты
  (debug-режимы, `GRAPHON_SG_SKIP`) вычисляются один раз в `EncodePlan`.
- GPU-timer: пары раздаёт `AtomicU32`-курсор, resolve/copy — только в
  последнем буфере кадра, `begin_map` — после submit. Паника воркера
  всплывает до submit: частичный кадр не отправляется.

## GPU-работа и следующие этапы

- При `ssr_enabled=false` fragment-passthrough остаётся, а zero/compact/BVH
  fallback не кодируются. `ssr_accumulate` и его потребители не пропускаются.
- Decals используют read-only depth attachment. Occlusion flags readback
  запускается только при включённой окклюзии; при выключении старый in-flight
  дренируется. Ошибка map освобождает слот вместо вечного ожидания.
- `custom_indirect` использует отдельный `fs_gbuffer_late` с одним output и
  один attachment `gi_applied`; исходный GBuffer в пасс не прикрепляется,
  `StoreOp::Discard` для него по-прежнему запрещён. Объединение теневых
  пассов и reorder fog/AO/path trace/post не внедрены: сначала нужны begin/end
  GPU-интервалы и доказанный выигрыш, сумма `gpu_ms` или число CB его не заменяет.
- `GRAPHON_UPLOAD_BELT` управляет `wgpu::util::StagingBelt`: по умолчанию в него
  идут все выровненные записи `renderer_prepare`, включая
  cull/graph/shadow-данные; `large` оставляет только записи крупнее 64 КиБ для
  A/B, `0` — полный direct-write откат. Базовый chunk 4 МиБ, чтобы типичный кадр
  не дробился
  на отдельные oversized-буферы. Прежнего budget 256 КиБ на кадр больше нет:
  oversized-chunk создаётся под крупную запись и переиспользуется после
  завершения submit, поэтому steady-state не аллоцирует staging заново на каждый
  `write_buffer`. Память кольца определяется high-water набором одновременно
  занятых uploads; невыровненные записи остаются прямыми.
  Записи VB/IB игрового UI вынесены из `ui_overlay` в prepare и тоже проходят
  `FrameUploads`; сама стадия оставляет только дельты атласа через
  `write_texture` и отрисовку. `UiDesignerBaker` использует собственный persistent
  belt: его VB/IB-копии и bake-pass находятся в одном encoder/CB, а
  `finish_and_recall_on_submit` вызывается перед гарантированным submit.
  Дельты UI-атласов и записи отдельного designer-belt не входят в счётчики
  `upload_direct_*`; `upload_direct_large_writes` отдельно считает прямые записи
  prepare крупнее 64 КиБ. Маршрут destination может повышаться Direct → Belt
  при поздней крупной записи, но не наоборот: pending direct предшествуют upload
  CB, поэтому порядок записей одного буфера сохраняется. Upload CB ставится
  перед scene CB одного `queue.submit`; `finish_and_recall_on_submit` вызывается
  до `encoder.finish`, chunks возвращаются штатным `device.poll`; при Incomplete
  upload CB отправляется отдельно, чтобы не потерять chunks вместе с отменённым
  scene/compute кадром. Legacy
  `Renderer::render` остаётся one-CB/direct-write, parallel ranges в belt не
  ходят. Это staging-ring, а не дублирование destination/cull/indirect буферов.
  `upload_belt_smoke` даёт PNG-hash A/B и создаёт реальный `snapshot.ui`: первый
  изменённый UI-кадр обязан добавить VB/IB в выбранный belt/direct-маршрут, а
  последующие неизменные кадры — не писать их повторно. С
  `GRAPHON_UPLOAD_SMOKE_SCENE=assets/scenes/test_terrain.ges` также проверяет
  крупные belt-записи, нулевой large-direct и одинаковое число chunks между
  drained-чекпоинтами до/после steady-кадров.
- Ring per-frame destination buffers по-прежнему не внедрены: необходимый
  critical path находился в staging-аллокациях `Queue::write_buffer`, которые
  закрывает `StagingBelt`, а не в дублировании destination.

  A/B 2026-11-29, DEBUG, `test_terrain.ges`, 100 measured/20 warmup кадров,
  Brave открыт, деградация подтверждена direct-контролем: `full` encode p50 изменился с
  31,9–33,1 до 8,8–9,6 мс, prepare — с 22,8–23,2 до 5,0–5,6 мс;
  `no_scatter` encode p50 — с 26,2–27,0 до 3,6–3,7 мс. Belt переносит около
  5,23 МБ/кадр в `full`, large-direct во всех вариантах равен нулю. Large-only
  оставляет мелкие direct-записи и под внешней деградацией не устраняет спайк,
  поэтому default включает все выровненные записи. Без внешней деградации
  ускорение не обещается: отдельные прогоны показали небольшой проигрыш belt.
  `upload_belt_smoke` on/off дал одинаковый PNG hash
  `452ed20603087fe9adeb283d9284c877` и стабильный набор chunks между drain'ами.

## Native async compute (opt-in)

`GRAPHON_ASYNC_COMPUTE=1` (default **off**) открывает устройство через
`Adapter::request_device_async_compute` и берёт `Device::compute_queue()`.
Требуется Vulkan с **отдельной** compute-only семьёй (`COMPUTE && !GRAPHICS`,
отличной от graphics) и timeline semaphores. Если флаг задан, а семьи нет,
рендер-поток один раз предупреждает и работает прежним sync-путём; глобального
backend-переключателя нет.

- **Вендорный API.** `Adapter::async_compute_supported()`,
  `request_device_async_compute(desc)`, `Device::compute_queue()`,
  `Device::create_buffer_shared`/`create_texture_shared`,
  `ComputeQueue::create_command_encoder/submit/wait_for_idle`,
  `ComputeCommandEncoder/Buffer`, `ComputeSubmit { command_buffers, ... }`.
  Обе очереди автоматически добавляют cross-queue ожидания по shared
  буферам/текстурам и консервативному AS-трекеру; compute также получает
  явный префикс `wait_for`.
- **Shared-набор.** CONCURRENT-ресурсы (только они; остальные таргеты
  остаются EXCLUSIVE): текстуры `depth`, `depth_merged`, `gbuffer1`,
  `depth_pyramid`, `ao_raw`, `ao_hist`, `ssao`, `sg_chain[2]`; буферы
  `frame`, `lights`, `post_params`, `graph_params`. `depth` входит в набор,
  потому что фиксированный стек `compute_graphs` биндит его в compute-пассе.
  На обычном устройстве те же хелперы вызывают `create_texture`/
  `create_buffer` — поведение побайтно прежнее. При ресайзе и смене режима
  нормалей shared-таргеты пересоздаются теми же helper'ами.
- **Сегмент compute.** Канонический split уже делит кадр на
  `graphics_prefix` / `debug` / `compute_ssao` / `graphics_mid` /
  `graphics_tail`. Native-путь кодирует `ssao` в `ComputeCommandEncoder`
  через тот же `passes::sg_compute::run` (built-in GTAO и фиксированный стек
  SG), поэтому пассы не дублируются. `FrameContext<'a, E = CommandEncoder>`
  параметризован трейтом `ComputeEncoder`; все прежние `&mut FrameContext` и
  графические пассы не изменились.
- **Порядок submit.** `FrameCommands::submit`: D0 (upload belt + graphics
  prefix) → **F1**; C0 (compute ssao) `wait_for = [F1]` → **F2**; D1
  (debug + graphics_mid) без ожидания C0; D2 (graphics_tail). Join по shared
  `ssao` выполняет cross-queue tracker graphics-очереди. `wait_for`
  реализован timeline-семафором с консервативным `ALL_COMMANDS` wait-stage —
  более тонкая специализация стадий API не обещает.
- **Contact RT (opt-in).** При `GRAPHON_CONTACT_ASYNC=1` и активных гибридных
  тенях D0 дополнительно строит экранные маски, C0 компактифицирует и
  трассирует лучи indirect dispatch, D1 независимо записывает CSM, D2
  выполняет resolve/combine перед deferred light. Join по shared RT visibility
  выполняется автоматически. BLAS/TLAS поддерживают concurrent sharing;
  межочередной AS-трекер консервативно упорядочивает AS-операции всего
  устройства. Одновременно `GRAPHON_HARDWARE_RT=1` запрашивает аппаратные
  ray queries и dedicated compute на одном устройстве. Подробности и тесты:
  [CONTACT_SHADOWS.md](CONTACT_SHADOWS.md).
- **Layouts и init.** Перед fan-out D0 в конце graphics prefix переводит
  `depth_merged`/`gbuffer1`/`depth_pyramid`/`depth` в явный `RESOURCE`; C0
  делает тот же переход в начале. Иначе трекер мог бы выбрать GENERAL на
  одной очереди и SHADER_READ_ONLY на другой — невалидный read-read при
  одновременном чтении C0 и D1. RENDER_ATTACHMENT-shared-таргеты (GBuffer,
  depth, AO) один раз инициализируются graphics render-pass clear до энкода
  compute CB: иначе compute CB записал бы init-action, и core отклонил бы
  submit. `depth_pyramid` (R32Float storage, COPY_DST) инициализируется
  BufferCopy-заливкой нулей в том же one-time submit. Init привязан к
  **поколению ресурсов** `FrameResources::rt_shared_generation`, а не к
  возврату `ensure_size`: `overlay_view()` в render-потоке пересоздаёт
  таргеты до encode, и смена поколения должна быть видна. Каждый init
  сбрасывает `pyramid_valid` (пирамида занулена до пересборки стадией
  `depth_pyramid`), поэтому первый кадр после resize/смены normal-режима не
  использует ложную окклюзию.
- **Fallback (v1, консервативно).** Debug/не-Final вид, неканонический
  список стадий и любой `snapshot.free_compute` идут legacy `render_batched`
  одним graphics submit. Встроенный GTAO и фиксированный стек
  `snapshot.compute_graphs` разрешены. Если compute CB есть, но кадр нельзя
  разложить канонически, `submit` возвращает `Incomplete` и НЕ теряет
  compute CB; debug-паники на этом пути нет.
- **Ошибки.** Ошибка C0 после уже отправленного D0 помечает кадр частичным:
  D1/D2 не отправляются, рендер-поток логирует ошибку и пропускает present и
  фото (запрос фото возвращается в очередь). Тот же abort покрывает
  `Incomplete`: `Renderer::abort_frame` откатывает `frame_index`, обнуляет
  `prev_view_proj/prev_csm/prev_cam_*`, reset-ключи PT/GI/SSR/тумана и
  `pyramid_valid`, освобождает взведённый, но не сданный gpu-timer-слот
  (`begin_map` по нему не стартует) и не публикует отчёт несданного кадра;
  recovery не даёт ghosting и stale GPU-мс. GPU-тайминги compute-сегмента в
  v1 выключены (query-set принадлежит graphics-семье); CPU-время стадии и
  абсолютные индексы отчёта сохраняются. На compute-очереди в движке v1 не
  используются map-колбэки. На RTX 4070 Ti (128 кадров DEBUG) native p50
  10.466 мс против sync 10.398 мс: выигрыш не доказан, default остаётся off.

Общий пул пока не вводится: отдельные scoped workers применяются только там,
где вход owned/read-only и результат детерминирован.

### Late native dithering segment (opt-in)

With GRAPHON_ASYNC_COMPUTE=1 and GRAPHON_DITHER_ASYNC=1, a strict camera with
nonzero spatial iterations uses the dedicated Vulkan compute queue for HDR
and coverage À-Trous iterations. Graphics prefix records the raw resolve; native compute performs variance,
coverage seed, tile classification and spatial filtering on shared inputs
and ping-pong textures; graphics tail reads the final texture,
writes TAA, copies raw history and continues post processing. Explicit
graphics-to-compute wait and the existing shared-resource tracker provide
the two GPU dependencies; no CPU wait is inserted per frame.
This initial late schedule replaces the early native SSAO/contact segment;
those effects run on graphics in this mode. Default native filtering uses
full-grid compute with adaptive rejection; GRAPHON_DITHER_NATIVE_SPARSE=1
additionally enables GPU tile compaction and indirect dispatch. The sparse
native variant preserves inactive pixels using a compute copy pass.
It is opt-in because the late dependency chain has little overlap.
