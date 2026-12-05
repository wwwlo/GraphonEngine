---
name: parallel-encode-plan
description: Параллельный CPU encode реализован 2026-11-28 с ordered single-submit и логическими GPU PassKey; детали в docs/THREADING.md
metadata:
  node_type: memory
  type: project
  originSessionId: sess_055d30ef-e455-4fc0-b1f3-e67f142a13ab
---

# План: параллельный encode по стадиям render graph

Статус 2026-11-28: **реализовано и закоммичено `a4031f3`**. Актуальный контракт — `docs/THREADING.md`, артефакты — `artifacts/threading/stage0..5/`.

- 55 стадий режутся на непрерывные диапазоны `EncodePlan`; `GRAPHON_ENCODE_THREADS=1..8`, `GRAPHON_PARALLEL_ENCODE=1` (default OFF), один ordered `queue.submit`. `Renderer::render` всегда legacy один CB и не submit'ит; live/`profiler_smoke` — `render_batched`.
- `FrameResources` read-only в encode; tess/env/ui side effects применяются после join в каноническом порядке. GPU query pairs атомарны, переполнение не двигает cursor; resolve/copy только tail-CB. Мс readback прошлого кадра сопоставляются по `PassKey {стадия, метка, вхождение}`, не по текущему номеру пары.
- Проверено: полный `cargo test` зелёный (render 717/app 1300/physics 36), DEBUG `cargo build`, parallel/serial GPU smoke, PNG parity threads=1/4 serial/4 parallel. Encode-only speedup НЕ доказан, поэтому parallel остаётся opt-in.
- Этапы 0–3 того же плана тоже в дереве: кадровые метрики, неблокирующие preview/photo/RT preview, `BackgroundExecutor` + read-only thumbnails + `PngWriter`, opt-in `GRAPHON_PHYS_THREADS` и `GRAPHON_EXTRACT_THREADS`.
- Этап 5 частично: SSR compute gate, decals read-only depth, occlusion start gate + stale flags clear. `custom_indirect` MRT не сокращён: нужен отдельный WGSL entry с одним output.
- Этапы 6–8 НЕ реализованы: нет begin/end GPU intervals и доказанного critical path/простоя; ring и native async compute по критериям плана не оправданы.

Связано: [[gamedev-mt-async-research]], [[open-issues-status]].
