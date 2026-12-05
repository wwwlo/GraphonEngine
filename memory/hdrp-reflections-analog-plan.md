---
name: hdrp-reflections-analog-plan
description: HDRP reflections analogue — Э1–Э4 завершены, открыты только planar хвосты Э5
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# HDRP reflections analogue

Э1 Hi-Z SSR, Э2 VNDF jitter, Э3 temporal delta accumulation и Э4 cubemap probes v1 закоммичены `3341134`. Детали текущей реализации — [[reflections-topic]], исследование — [[hdrp-reflections-research]].

- Temporal накапливает только `reflect-light_buffer` delta, не весь reflect: это устранило sky ghosting. Небесная history-ветка не нужна, delta там нулевая.
- Probe v1: realtime sphere, resolution 128, default disabled; custom mode, parallax proxy volume, SG variants, shadows/particles/glass/forward capture — за пределами v1.
- Э5 открыт: particles в planar mirror и graph-specific SG glass в mirror; не блокеры остальной системы.

При продолжении сохранять off==baseline bit parity, WGSL/BGL tests, append-only debug modes и dock+floating UI guards. Исторический demo canonical failure закрыт через `scenedump`, см. [[running-editor-dirties-meta]].
