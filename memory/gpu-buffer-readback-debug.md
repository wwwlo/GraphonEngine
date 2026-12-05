---
name: gpu-buffer-readback-debug
description: Методика readback GPU storage-буферов (cull/instances) в
  GraphonEngine — staging+map_async, COPY_SRC, раскладка кулл-буфера (слово1 =
  live instances); зонды из репо удалены, приём существует только здесь
metadata:
  node_type: memory
  type: project
  originSessionId: sess_408506a7-7d1c-41b6-a33e-89630a856c38
---

Методика GPU-дебага через чтение storage-буферов назад (проверена 2026-09-28 на «Fox невидим», этап 13):

- **Паттерн readback**: staging-буфер (MAP_READ|COPY_DST) → `encoder.copy_buffer_to_buffer(src → staging)` → `slice.map_async(Read, move |r| tx.send(r))` через mpsc-канал → `device.poll(wait_indefinitely)` → `rx.recv()` → `get_mapped_range()` → chunks_exact(4) → u32/f32 → `unmap()`. Копировать СВОИМ encoder'ом ПОСЛЕ submit кадра (очередь гарантирует порядок) либо дописать в encoder кадра до return.
- **Ловушки**: (1) источник обязан иметь `COPY_SRC` — cull-буфер и instances-буфер создавались без него (validation error «do not contain required usage flags»); COPY_SRC добавлен в resources.rs навсегда (включая ветку пересоздания в `ensure_cull_capacity`). (2) Размер чтения — ЗАГОЛОВОК+АРГУМЕНТЫ НЕДОСТАТОЧЕН: списки видимых лежат дальше; читать до `cull_list_base(n) + (n-1)*MAX_INSTANCES + 4` слов, иначе panic «range out of slice». (3) `frame_mesh_count` — приватное поле FrameResources; нужен pub-геттер (после удаления зонда геттер тоже удалён — при следующем зонде вернуть).
- **Раскладка cull-буфера (слова u32, зеркалит cull.wgsl/resources.rs)**: [0]=mesh_count, **[1]=живое число инстансов кадра** (добавлено фиксом 2026-09-28), opaque-args с слова 4, stride 8 слов {indexCount, instanceCount, firstIndex, baseVertex, firstInstance, пад×3}, затем transparent-args, затем списки: `cull_list_base(n)` (align 64 слов) + m×MAX_INSTANCES(4096). `INSTANCE_RECORD_SIZE = 272 байта (68 f32)` — НЕ 256, комментарий «256 байт» в stage.rs устарел; bounds = floats 60..64, info = 64..68 записи.
- **Диагноз «Fox невидим» этим зондом**: instanceCount=63 у плоскости при 2 инстансах = cs_cull охранялся `arrayLength` (ёмкость пула 4096), протухшие записи прошлой сцены заполняли списки → фикс: слово 1 = live count, шейдер отсекает по нему. GPU-запись лисы совпала с CPU байт-в-байт → виноват фрустум-тест: fox.glb авторски ~90 ед., сфера bounds отсекалась TOP-плоскостью (не хватило 0.7!) — **репликация Gribb-Hartmann (row(3)±row(0..2) по view_proj из лога extract) на CPU даёт точный вердикт без повторных GPU-прогонов**. Лечение гигантских ассетов — скейл в сцене, не в движке.

**Why:** зонды `debug_readback_cull` и GRAPHON_DBG_SNAPSHOT удалены из репо после фикса — приём и раскладка существуют только в этой памяти; следующие GPU-баги «объект невидим/фантомы» решаются час, а не вечер.
**How to apply:** при подозрении на кулл/инстансы вернуть временный readback-метод на Renderer (шаблон выше), сверить GPU-записи с CPU-логом extract, при совпадении — реплицировать шейдерную математику на CPU. Связано: [[verify-render-bugs-on-final-image]], [[render-core-topic]], [[editor-ui-topic]].
