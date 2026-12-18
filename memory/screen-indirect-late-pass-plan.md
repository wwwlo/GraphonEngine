---
name: screen-indirect-late-pass-plan
description: Sample Screen GI/SSR — реализованный late pass и план single-target MRT
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Screen GI/SSR в Shader Graph

Базовые этапы 1–3 закоммичены `b0d2dc5`, APV/probe nodes — `6ea9ce8`.

## Реализованный контракт
- Два варианта графа: early GBuffer эмитит screen nodes как 0/direct-only и force custom lighting 1; late redraw исполняет полный граф и **replace** цвет в `gi_applied`, не additive.
- `Sample Screen GI` — raw irradiance `rt.gi`, albedo умножает граф; depth-only 3×3 upsample без normal/AO/lobe. `Sample SSR` — accumulated SSR delta с engine BRDF, не raw radiance.
- Late pipeline использует `fs_gbuffer_late` с одним attachment `location 0 = gi_applied` (`passes/custom_indirect.rs`, docs/RENDER_PIPELINE.md 8b-late); depth read-only LessEqual+zwrite false. Equal потребовал `@invariant` и изменил обычный MD5 — не возвращать.
- Invariant-clip контракт распространён на mesh/deformable (docs/FORWARD_RENDERING_AUDIT_20261213.md, depth equality).
- Bind layout: `[frame,geometry_sg,fade,sg_screen_indirect]`, screen group 3; GI/SSR resources parity-aware. Не сэмплировать `gi_applied` в late pass (feedback).
- Detection reachable output отделён от declarations для fn bodies; collapsed `.gsf` сканируются рекурсивно. Болтающаяся нода не должна менять вариант.
- Стадия `custom_indirect` использует обычные `draw_indexed`, не GPU indirect. Smoke обязан включать on/off/skip: on==skip означает молчаливый fallback.

## Single-target MRT — реализован
Общий surface code `mesh.wgsl` вынесен в helper с одним `%SG_BEGIN/END%`; `fs_gbuffer` сохраняет 6 outputs, `fs_gbuffer_late` возвращает только `@location(0) vec4f(sg_emissive,1)`. Pipeline и `passes/custom_indirect.rs` используют один `light_buffer_format()` attachment; depth LessEqual/read-only, GBuffer Load сохраняется. Stages/topology/draw list не менялись. Пункт «не реализован» закрыт.

Приёмка выполнена: surface golden diff только helper/entry, WGSL/import tests, screen_indirect smoke on/off/skip и MD5 parity, GPU timing, обновление THREADING/RENDER_PIPELINE/SHADER_GRAPH.

Остальное: live UI; опционально forward path, valid output, APV/probe fallback, отдельный raw SSR radiance target. Известный старый дефект — shadow variant `.gsf`+APV молча использует default template.
