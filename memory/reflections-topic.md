---
name: reflections-topic
description: SSR/planar/probes — текущая архитектура, денойз, режимы temporal и
  нерешённые дефекты
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Отражения

Сжато 2026-11-29. Старые численные журналы этапов — в резервной копии памяти.

## Архитектура и реализованное
- Иерархия и план HDRP: Hi-Z SSR, VNDF (`alpha=rough²`), temporal accumulation и probes реализованы (`3341134`); Э5 открыт, см. [[hdrp-reflections-analog-plan]] и [[hdrp-reflections-research]].
- Planar reflection capture выполняется до GBuffer из CPU draw buckets; лаг в 1 кадр закрыт. Ограничения Э1–Э6 сняты; частицы в зеркале и graph-specific SG glass остаются отдельными хвостами.
- Temporal SSR читает reflect + ping-pong history, репроецирует velocity/prev_view_proj, имеет speed rejection и reset по scene/debug/size/SSR settings. Камеру в reset key не включать.
- Предыдущая skin palette для velocity исправлена (`437480d`): `prev_skin_blocks` по object id, prev pose на geometry b25. Длину блока брать из `skin.skeleton.num_joints()`, не по следующему `skin_base` — hidden joints входят в palette, но не в instances.
- Roughness fallback использует VNDF, а не идеальный ray; miss/подповерхностные samples падают в prefiltered environment. Основной и fallback SSR переключаются согласованно `GRAPHON_SSR_VNDF`.
- Лёгкий denoise без отдельного pass: temporal 5-tap current delta с depth/normal/roughness/id weights, local μ/σ history clamp и blue-noise fallback. Polished roughness <0.2 сохраняет raw. OOB taps пропускать, не дублировать центр.
- `World.ssr_roughness_threshold`, default 0.5, идёт через `RenderPrefs→RenderSnapshot→frame.output.z`. Выше порога только env/probes; 1.0 трассирует всё. A/B: `GRAPHON_SSR_ROUGHNESS`.
- Состояние 11-28: temporal ограничен 3 кадрами; выключенный «Накопление» означает single-frame 3×3 denoise, не raw copy. Delta history `RGBA16F` ради sample count в alpha; composite history остаётся light format. Firefly clamp — медиана яркости валидных taps, затем масштабирование RGB. `GRAPHON_SSR_SPATIAL=0` отключает spatial filter.
- `ssr_accumulate.wgsl` обязательно держать в ручном списке `wgsl_shaders_parse`; `active` — reserved WGSL keyword.

## Открыто
- Живая проверка пользовательской сцены для roughness fallback, spatial/temporal/single-frame и threshold.
- Надёжный perf denoise не установлен: GPU timers противоречивы; замерять в спокойной системе профилировщиком. Tile classification/quarter-res не реализованы.
- На 11-28 коммит последних SSR-изменений не был подтверждён; при возврате сверить git, не считать старые «uncommitted» текущим состоянием.
- Пункт «нужен отдельный MAX buffer» закрыт: независимая MAX Hi-Z из opaque depth уже есть для SSR и occlusion, MIN-пирамида AO не тронута (docs/OCCLUSION_CULLING.md stages 1–2, docs/RENDER_PIPELINE.md); глобально min→max менять нельзя.
- Полный пространственный SVGF/NRD/PT À-Trous на SSR не переносить без отдельного обоснования; усиление history вместо denoise даёт ghosting.
