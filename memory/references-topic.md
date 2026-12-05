---
name: references-topic
description: Внешние источники и краткие справочные выводы для SG, GI/SSR, WGSL и UI
metadata:
  node_type: memory
  type: reference
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Справочники

Сжато 2026-11-29; сохранены ссылки и выводы, влияющие на текущие задачи.

## Custom lighting / screen indirect
- Unity Shader Graph docs `Baked-GI-Node`, `Ambient-Node`, `Reflection-Probe-Node`, `Scene-Color-Node` (`docs.unity3d.com/Packages/com.unity.shadergraph@17.0/manual/`). Baked GI официально не работает в Unlit SG; custom HLSL требует pipeline keywords. Не добавлять GI поверх Lit — double-add.
- Unreal material inputs/Lumen/Volumetric Lightmaps docs: GI/reflection captures применяются renderer после material output; runtime sampling nodes для полного custom GI нет.
- Для GE custom mode 1 = direct в emissive, затем engine GI; mode 2 подходит для явных Sample Irradiance/Reflection nodes. `Final=CustomDirect+BaseColor*IndirectDiffuse+IndirectSpecular`.
- Current-frame SSGI/SSR нельзя читать из исходного GBuffer pass из-за dependency cycle; варианты — validated history или late redraw/pass. WebGPU запрещает sampled+writable attachment в одном usage scope. Реализация — [[screen-indirect-late-pass-plan]].

## SSR denoise
- HDRP `ScreenSpaceReflections.compute` (Unity-Technologies/Graphics): temporal speed rejection + 5-tap cross spatial, без полного SVGF.
- AMD FidelityFX Reflections Denoiser/classifier docs (`gpuopen.com`): тяжёлый 15-tap/9×9 statistics/tile classification/quarter-rate вариант. Для GE выбран лёгкий 5/9-tap, см. [[reflections-topic]].

## WGSL / glam
- WGSL запрещает mutable function params и swizzle assignment (`v.xy=...`); мутировать local copy. `ptr<function,T>` легален, `ptr<storage>` в fn params нет.
- Reserved keywords встречались: `mut`, `smooth`, `target`, `set`, `meta`, `active`. Проверки по exit code, не только тексту.
- GE `#import`: include-once `common/objects/proxies`; shared structs не переобъявлять, Rust instance layouts зеркалить. См. `docs/HANDWRITTEN_WGSL.md`.
- `glam::Mat4::from_cols_array_2d` — column-major rows массива; `transform_point3` affine-only, для projective — `project_point3`.

## Recast / Detour navmesh
- Официальные первоисточники: `github.com/recastnavigation/recastnavigation` —
  `Recast/Source/RecastContour.cpp` (RDP-like `simplifyContour`, wall/area edge
  tessellation, `removeDegenerateSegments`), `RecastMesh.cpp` (ear clipping с
  минимальной диагональю, loose diagonal fallback, выпуклое слияние ≤6 с score
  длины общего ребра), `RecastMeshDetail.cpp` (Delaunay только detail mesh и
  sliver guard). Конфиг: `recastnav.com/structrcConfig.html` (`maxEdgeLen`,
  `maxSimplificationError` обычно 1.1–1.5, старт 1.3).
- Базовый пайплайн: rasterize static geometry → slope/headroom/ledge filters →
  agent-radius erosion → distance field/watershed → contours/simplification →
  ear clipping → convex polygon merge/adjacency → отдельная detail mesh.
  Не заменять базовый полимеш глобальным Delaunay и не удалять тонкие ненулевые
  треугольники после запекания (появятся дыры). Godot mapping/дефолты:
  `docs.godotengine.org/en/stable/classes/class_navigationmesh.html`.
- Ограничения и высотно-безопасный выбор алгоритма в GE — [[ai-topic]].

## Инструменты и исследования
- Скиллы: `wgsl-shader-dev`, `yaml-syntax`, `design-motion-principles`, `transitions-dev`, `transitions-egui`, `ui-ux-pro-max` в `~/.agents/skills`.
- Motion GFX: `github.com/rshest/motiongfx`; Ponytail: `github.com/RedWarp/ponytail` — справочные реализации, не зависимости GE.
- Bevy RenderApp Extract→Prepare→Queue→Render и bindless StandardMaterial 0.16; CryEngine CryFX/permutation cache — только архитектурные сравнения.
- Security pipeline clippy→audit/deny→miri→fuzz предложен, не внедрён; не заявлять как существующий.
