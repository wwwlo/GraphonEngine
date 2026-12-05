---
name: mesh-blend-depth-fade-plan
description: Mesh blend / depth fade (opaque alpha-hash + glass-направление) —
  ЗАКОММИЧЕНО e93b970 11-25 (opaque-вариант полностью + glass-нода
  DepthFade); ловушки self-depth и секционирования; хвост — вайринг в water.gsg
metadata:
  node_type: memory
  type: project
  originSessionId: sess_d15a7913-553f-4e86-a1a0-9e9d23fdd547
---

# Mesh blend / depth fade — РЕАЛИЗОВАН 11-25 (opaque-вариант, в дереве БЕЗ коммита)

Источник: godotshaders.com «Mesh blend alpha blend soft particles» (MIT) — depth fade:
`ALPHA *= clamp(1 - smoothstep(scene_view_z + fade, scene_view_z, frag_view_z))`.

## Что сделано (11-25, тесты 672+1225 зелёные, смок зелёный, A/B md5 бит-в-бит)

- **Материал**: `fade_distance: f32` (метры, 0=выкл, serde default+skip) сквозь .gmat/SceneMaterial/GesMaterial/convert/author/ResolvedMaterialAsset/graphs.rs → `MaterialSnapshot.fade_distance` → `Object.params6.z` (frame_data.rs). Мастер-тогл `world.mesh_blend_enabled` (extract зануляет fade ДО has_fade — единая точка), чекбокс «Mesh blend» в render_graph_panel (стадия fade_depth_copy), env `GRAPHON_MESH_BLEND=0` в screenshot.rs. UI: ряд «Mesh blend, м» в render_path_rows_ui (object.rs) + иглы в mat_hashed_guard + scene-страж.
- **Шейдер (mesh.wgsl)**: `mesh_blend_fade(object, frag_pos)` — линейная рампа `(linear_depth(d) − linear_depth(frag_z)) / fd`, textureLoad безусловный; вызов `alpha_cut(object, sg_alpha * fade, in.pos)`; гейт alpha_cut расширен `|| params6.z > 0` (fade-only hashed без cutoff); бит 30 mask взводится и по params6.z. При fd=0 возврат ровно 1.0 → бит-паритет.
- **Self-depth ловушка** решена БЕЗ нового cull-региона: `fs_prepass` discard по params6.z>0 (fade-меш не пишет prepass-глубину), копия rt.depth → rt.depth_fade стадией `fade_depth_copy` между depth_prepass и gbuffer (гейт `fade_copy_active` = has_fade && prepass_active; `prepass_active` расширен `|| has_fade` — fade форсирует prepass).
- **КЛЮЧЕВАЯ ловушка №2 — секционирование**: `materialize_surface_materials` (load/camera/prefabs/play) делает ВСЕ объекты секционированными → GPU-регион Opaque пуст → prepass рисовал НОЛЬ → копия пуста (d≥1, fade=1). Фикс: при has_fade prepass дорисовывает CPU-бакеты дефолтных секций (graph_draws, DEFAULT_PIPELINE_VARIANT) тем же fs_prepass (fade-инстансы сами discard'ятся). Без has_fade prepass остаётся GPU-region-only (дёшев). SG-варианты с кастомным vertex не prepass'ятся — их глубины в копии нет (принято).
- **Биндинг**: отдельный `bgl_fade` (1 вход depth_tex_entry) + `fade_depth_group` (пересборка при ресайзе в build_rt_groups) — НЕ в bgl_frame (лимит 16 текстур + тест-запрет depth в bgl_frame) и НЕ в bgl_geometry (сотни групп). mesh.wgsl — @group(2); gbuffer/fill/SG-gbuffer пайплайны +3-я группа; бинд в gbuffer-пассе один раз + ПЕРЕбинд каждую дефолтную итерацию CPU-бакетов (live_sg оставляет geometry_sg на группе 2 — та же ловушка, что у группы 1).
- **Forward-путь**: mesh_forward.wgsl — тот же хелпер @group(3); `fs_forward` (с fade) / `fs_forward_planar` (fade=1.0, бит-точно) — обёртки над общим `fs_forward_impl(in, ff, fade) -> vec4f` (НЕ @location(0) — naga: PipelineOutputRegularFunction). planar-пайплайны и SG forward/planar — entry fs_forward_planar (3-групповые layout'ы валидны: неиспользуемый биндинг не требуется); forward_lit пайплайны +4-я группа, бинд в forward_lit.rs. Дефолтная forward-заливка = fs_gbuffer → fade в ней автоматом (fill-пайплайны +bgl_fade).
- **SG gbuffer-варианты**: шаблон mesh.wgsl теперь ссылается на fade_depth → их layout [frame, geometry_sg, fade] (build_surface_pipelines) + бинд в live_sg-ветке graph_draws; expected_binds Surface += (2,0,TexDepth) (shader_code.rs). Golden-эталоны регенерированы zz_bless (surface_min/unlit/custom_lighting).
- **Смок** `mesh_blend_smoke.rs`: красный куб 2м утоплен на 0.5м в земле демо (только «Пол»), fade-only hashed (cutoff=0). Метрики — diff-пиксели по зонам (НЕ красная маска: тёмно-красный штрих hashed'а проходит порог). Зелёный: контакт diff=3969, верх=0, forced↔on=0 (prepass форс бит-в-бит), паритет тоггла 0.055 при шуме 0.19. PNG в artifacts/mesh_blend/. Temporal-источники дрейфа гасить: taa/dlaa/auto_exposure/gi_accum/ssr/fog/shadow_taa off.
- **A/B md5**: demo/test_sponza/test_foliage on==off бит-в-бит (GRAPHON_MESH_BLEND=0/1, warmup 8).

## Ловушки процесса (для будущих смоков)

- **Мутация материала в смоке**: править `surface_mats` (материализованный оверрайд), не `instance.material` — рендер идёт через surface-бакет (как set_leaf в hashed_alpha_smoke).
- **Камера для depth-fade**: при скользящем взгляде полоса фейда сжимается в пиксели (разница глубин ВДОЛЬ ЛУЧА, не перпендикуляр) — снимать сверху ~45°. Свойство самой техники (у Godot так же).
- **include_str! шейдеров**: cargo пересобирает graphon_render при правке .wgsl — проверять «Compiling graphon_render» в выводе, иначе гоняешь старый шейдер.

## Ограничения (задокументированы в RENDER_PIPELINE.md строка 2b)

Тени без фейда (силуэт тени полный); SG-поверхности — только deferred-контур (gbuffer-варианты с bgl_fade фейдятся, тени/forward SG — нет); planar-зеркало — меш целый (fs_forward_planar); cutoff-режим — ползущая жёсткая кромка (UI рекомендует hashed); fade против forward-геометрии (листва) и SG-вариантов не работает (их нет в prepass-копии).

## Не сделано / хвосты

- **Glass-нода DepthFade** — СДЕЛАНА 11-25 (см. [[sg-topic]] блок depthfade-node): нода glass-only, DepthFade→alpha, смок depth_fade_smoke зелёный. Осталось: вайринг в water.gsg (вода–земля) не делался — ассет не тронут.
- Частицы — soft particles были и остаются (particles.wgsl, system.y).
- Коммит — СДЕЛАН 11-25: e93b970 (одним коммитом на всё дерево, 75 файлов +1965/−362, вместе с glass-нодой DepthFade).

Связано: [[sg-topic]] (water.gsg, ScreenDistort), [[depth-prepass-plan]], [[render-core-topic]].
