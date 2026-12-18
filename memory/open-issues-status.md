---
name: open-issues-status
description: Актуальные perf/hardware расследования — Brave stalls, видео и
  отдельный 1 Гц фриз; плюс статус приёмки P0/A-Life/GPU Visibility и
  устаревшие AGENTS.md/GETTING_STARTED (2026-12-18)
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Perf и железо

Сжато 2026-11-29. Закрытые staging-расследования сведены к выводам.

## Brave / NVIDIA — установленные пути
1. Per-write prepare `Queue::write_buffer → StagingBuffer::new → DxgkQueryAdapterInfo` устранён persistent belt `d00ec61`; full p50 ~32→9 мс.
2. Indirect draw validation создавал staging внутри `CommandEncoder::finish → inject_validation_pass`. GE снимает `WGPU_VALIDATION_INDIRECT_CALL`, если пользовательская WGPU-переменная не задана; `=1` возвращает debug validation.
3. При активном видео после validation off WPR нашёл `egui_wgpu::update_buffers → write_buffer_with → StagingBuffer::new`. В vendor `egui-wgpu` добавлен persistent 4 MiB belt для VB/IB; encoder обязан finish+submit. Тесты/build/clippy были зелёные, live-проверка на момент записи ждала новый экспорт.

Это три разных staging-пути; не использовать старый ETL для объяснения новых stalls. Здоровый baseline — `artifacts/profiler_history_brave_open_validation_off.csv`; video regression — `..._brave_video_validation_off.csv`. Не вычитать render timers из main dt как slack: потоки перекрываются.

## Отдельный старый 1 Гц фриз — ОТКРЫТО
- Сигнатура: каждые ~1 с пачка 2–3 кадров, UI/encode/prep/submit растут синхронно; GPU busy почти не меняется, DWM чист. Task Manager и NetLimiter A/B оправданы; LatencyMon чист, вероятен blocking syscall.
- Внутренние fps log/occl stats/watcher исключены. Прежняя WPR не поймала активный фриз.
- Нужна WPR именно во время подтверждённых PresentMon пачек; трассу проверять на target PID и наличие симптома. Разбор — [[etw-tracerpt-parsing-traps]].

## Обновление 2026-12-18
- AGENTS.md устарел по составу: карта перечисляет 8 крейтов, в `Cargo.toml` 13 — нет `graphon_deform`, `graphon_simulation`, `graphon_simulation_gpu`, `graphon_navigation`, `graphon_alife`.
- `docs/GETTING_STARTED.md` пишет «16 стадий кадра», фактически `default_stages()` — 67 стадий.
- Forward P0 не принят (`docs/FORWARD_P0_VALIDATION.md` §2, §5, §8).
- A-Life M6 Production Readiness: NOT RELEASE APPROVED.
- Milestone GPU Visibility не принят (`docs/GPU_VISIBILITY_AUDIT_2026-12-16.md`).
- В рабочем дереве 2026-12-18 идёт чужой незакоммиченный WIP в `crates/graphon_render/src/resources/` (на момент записи — `ensure.rs`, `physical_texture_pools.rs`, `texture_descriptor_table.rs`, `getters.rs`; набор файлов растёт, сверять `git status`). Не откатывать и не перезаписывать.

## Другие открытые симптомы
- Периодические CPU 100%/~20 FPS: сначала установить процесс и поток через profiler; полупериод limiter/VSync тоже проверить. Прежний face-writes bug исправлен и не является текущим объяснением.
- NVIDIA DVFS P5/низкие MHz при длинном кадре: DRS profile исправлен `1d46a1a`; ручной fallback — NVCP maximum performance. Сначала `nvidia-smi` pstate/clocks, затем CPU profiling.
- Остаток при Brave/video после трёх fixes требует новой live WPR с активным симптомом; остановка только видео ранее не заменяла закрытие Brave, поэтому причину не сводить к NVDEC без данных.
