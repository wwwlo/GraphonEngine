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
`prep_ms`, `encode_ms`, `submit_ms`, `readback_wait_ms`, `present_ms` и
`present_wait_ms`. `readback_wait_ms` относится к остающимся редким
синхронным readback (например, bake reflection-пробы), а не к неблокирующим
preview/timer/occlusion.

GPU timestamp привязан к отчётному пассу через `StageReport::sub_pass_pairs`.
Индекс пары query-слотов хранится рядом с именем пасса, поэтому copy и пассы
без timestamp не сдвигают чужие значения. Данные GPU timer приходят с лагом
в кадр и относятся к предыдущему кадру, а пары текущего кадра выдаёт атомарный
курсор (порядок может отличаться). Поэтому мс подбираются по логическому пассу
`PassKey { стадия, метка, вхождение }` (`FrameReport::assign_gpu_ms_by_key`),
а не по номеру пары: смена гейтов или параллельного порядка не сдвигает чужие
замеры. Пары остаются явными в `sub_pass_pairs` для записи.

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
- `GRAPHON_UPLOAD_BELT=1` (default off) собирает мелкие выровненные записи
  `renderer_prepare` в `wgpu::util::StagingBelt` (chunk 64 КиБ, до 64 КиБ на
  запись и 256 КиБ на кадр). Крупные/неподходящие записи и превышение budget
  идут через прежний `queue.write_buffer`; записи самих стадий остаются прямыми
  и не входят в счётчики `upload_direct_*` отчёта. Маршрут каждого destination
  фиксируется на кадр, поэтому direct/belt записи одного буфера не переупорядочиваются. Upload CB ставится перед scene CB одного
  `queue.submit`; `finish_and_recall_on_submit` вызывается до `encoder.finish`,
  chunks возвращаются штатным `device.poll`. Legacy `Renderer::render` остаётся
  one-CB/direct-write, parallel ranges в belt не ходят. Это staging-ring, а не
  дублирование destination/cull/indirect буферов; `upload_belt_smoke` даёт A/B.
- Ring per-frame destination buffers по-прежнему не внедрены: замеры не
  показали необходимый простой/critical path. Per-frame `write_buffer`
  остаётся прямым либо через `StagingBelt`.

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
  Graphics `Queue::submit` автоматически добавляет cross-queue ожидания по
  shared-ресурсам; compute их не получает автоматически и передаёт явный
  префикс `wait_for`.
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
