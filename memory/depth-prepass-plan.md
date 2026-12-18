---
name: depth-prepass-plan
description: Z-prepass — реализованный depth-only pass, результат и два открытых хвоста
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Z-prepass — реализован

Закоммичено `dc5b31d`; default ON. Актуальные документы — `docs/RENDER_PIPELINE.md` и `docs/RENDER_GRAPH.md`.

- Depth-only проход по deferred opaque после tessellate, до GBuffer; `fs_prepass` повторяет только alpha discard, targets пусты, depth Less+write. GBuffer использует Load и LessEqual, чтобы равная глубина не исчезала.
- Prepass стоит до `shadow_cull`/CSM; Two-Phase opt-in расширяет его на forward opaque (docs/OCCLUSION_CULLING.md §5, `stage/frame_data.rs::default_stages`).
- Debug override пропускает prepass и сохраняет Clear. Forward region не входит; fill depth остаётся в GBuffer.
- Граф: prepass читает cull/tess geometry и пишет depth; GBuffer читает depth. Старое topology exemption удалено.
- `World.z_prepass_enabled`, UI toggle в render graph panel, A/B `GRAPHON_Z_PREPASS=0`.
- Demo/Sponza/hashed A/B были bit-identical. Замер prepass ~0.001 мс; выигрыш на текущих сценах не доказан, default ON как бесплатный на замере и резерв для PS-bound сцен.
- Методика: тики кадра N приходят в отчёт N+1; interleaved on/off ломает pairing. Использовать стационарные фазы, учитывать boost второй фазы и StageReport без имён.

## Открыто
- `nodepthwrite` variant для alpha-tested draws: отдельный CullRegion, cs_cull и depth_write=false — только по новым замерам foliage-dominated сцен.
- SG procedural alpha вне alpha_cutoff может разойтись с prepass silhouette; проверить воду/листву перед расширением SG coverage.
