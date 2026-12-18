---
name: raytracing-topic
description: Лучевая трассировка — software/hardware BLAS-TLAS, ray-hit материалы, выбор backend и открытые parity
metadata:
  node_type: memory
  type: project
---

# Лучевая трассировка

Обновлено 2026-12-18 по `docs/RAY_TRACING.md` и `crates/graphon_render/src/raytracing.rs`.

## Что есть
- Backend выбирается в editor prefs (Proxy/Software), `GRAPHON_TRIANGLE_GI` переопределяет выбор; смена backend сбрасывает ключи GI/SSR/PT. Live renderer намеренно остаётся software.
- Software triangle BLAS/TLAS (opt-in), инкрементальный BLAS, GPU posed BLAS, radix BLAS, ray cone LOD, ray-hit материалы; основа hardware-запросов; hybrid contact ray queries на общем RT scene.
- APV RTAO и RT diagnostics; SSR и PT используют triangle tracing.
- Дефект CPU-эталона исправлен: RNG больше не делит диапазон `[0,1)` пополам.

## Открыто
- Произвольные и raw WGSL-графы, vertex displacement и tessellation в трассировке не поддержаны.
- Полный GPU LBVH не сделан.
- Live hardware parity и CPU/GPU PT parity не подтверждены; backend остаётся opt-in.
