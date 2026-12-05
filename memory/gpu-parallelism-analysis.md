---
name: gpu-parallelism-analysis
description: GPU concurrency GE — Vulkan async opt-in, измеренный результат и
  дешёвые резервы
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# GPU-параллелизм

Актуализация 2026-11-28: vendor fork поддерживает dedicated Vulkan compute queue, timeline semaphores и concurrent shared resources; SSAO D0/C0/D1/D2 реализованы `5cffec5`. Hash/resize parity зелёные, но p50 10.466 против sync 10.398 мс — ускорения нет, `GRAPHON_ASYNC_COMPUTE` default OFF. Контракт — `docs/THREADING.md`. Старый вывод «async невозможен» не использовать.

## Выводы
- CPU parallel encode не включает GPU concurrency. Отдельный CB/ComputePass на той же queue не является native async; больше submits/CB может замедлить.
- Полноэкранный dispatch, заполняющий SM, от дополнительной ветки не ускорится. Сначала уменьшать работу и false hazards.
- Дешёвые резервы: SSR gate при disabled; glass scene copy/mips только при transparent draws; depth/PT history copies и occlusion readback по потребителям; объединение shadow passes; decals read-only depth; single-target `custom_indirect`.
- Доказывать concurrency фактическими begin/end intervals и overlap, не суммой `gpu_ms`. Pass→query mapping должен быть явным (`PassKey`), позиционные timestamps смещаются.

Новые native ветки только при измеренном critical path и недозагруженных GPU units, с image/temporal parity и p50/p95 win.
