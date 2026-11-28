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
  Значения 2–4 включают scoped map только для grass/scatter чанков от 2048
  точек. Каждая точка пишется в слот исходного индекса, а snapshot и custom
  параметры собираются последовательно, поэтому порядок и значения ST/MT
  совпадают.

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
- `custom_indirect` пока сохраняет MRT-подпись `fs_gbuffer`: удаление лишних
  attachments требует отдельного WGSL entry с одним output, `StoreOp::Discard`
  для исходного GBuffer запрещён. Объединение теневых пассов и reorder
  fog/AO/path trace/post не внедрены: сначала нужны begin/end GPU-интервалы и
  доказанный выигрыш, сумма `gpu_ms` или число CB его не заменяет.
- Ring per-frame buffers и native async compute не внедрены: замеры не
  показали необходимый простой/critical path. wgpu 30 предоставляет одну
  GPU-очередь; `GRAPHON_ASYNC_COMPUTE` и отдельного native-пути нет.

Общий пул пока не вводится: отдельные scoped workers применяются только там,
где вход owned/read-only и результат детерминирован.
