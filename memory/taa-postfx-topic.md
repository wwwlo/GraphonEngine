---
name: taa-postfx-topic
description: TAA/SMAA/DLAA/hashed alpha, R8 fog reactive mask и post stack — контракты и открытые улучшения
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# TAA, AA и пост-эффекты

Сжато 2026-11-29; старые этапы и повторные исследования удалены.

## Действующее
- Post chain: TAA → PT → SG post → DoF → bloom → exposure → lens flares → composite (ACES/grade/NV/thermal/grain/vignette) → CAS → blit. Не добавлять промежуточный clamp HDR без контракта.
- SMAA + IGN + texture LOD floor: `57c3f51`; SAO v2: `7fb98c0`.
- Hashed alpha использует mask bit 30; object id занимает биты 1..29. TAA relax validation применяется, когда hashed-флаг есть в current ИЛИ previous mask (`hashed_here || hashed_prev`). История клампится 3×3. См. `taa_validation_relaxed_for_alpha_hash`.
- `alpha_hash.wgsl` — статический мировой scaled two-octave IGN (Wyman'17), без temporal seed; `alpha_cut_lod` сглаживает только альфу среза при магнификации. Mesh/SG view+shadow и Alpha-частицы используют этот helper. Particle hashed реализован 2026-12-04 uncommitted: dedicated depth+motion+mask pipeline, velocity и bit30 только выживших фрагментов, автоматические depth/motion. TAA shader не менялся — current OR previous bit30 уже достаточно. Подробности и smoke — [[particles-topic]].
- TAA: velocity/prev_view_proj reprojection, depth/normal/id validation, 3×3 clamp, 8-phase Halton jitter только при enabled. Depth/id histories копируются после draw; это учитывать при анализе «позапрошлого» кадра.
- Particle `motion_vectors` — opt-in: velocity пишется из prev-clip текущего квада и предыдущих мировых осей с прошлыми size/rotation/stretch/camera basis. Stretch строится по планарной проекции скорости, как VS. Обычные particle pipelines имеют velocity attachment, но write mask NONE; Distortion velocity не пишет. При выключенном флаге прежний TAA ghosting остаётся.
- **Fog reactive:** `fog_apply` пишет отдельный R8 `fog_mask`, TAA читает его binding 10; binding 9 — FogParams с motion metric. При движении и mask >0.9 берётся текущий кадр, иначе обычный TAA. Нельзя заменять маску alpha fogged: R11G11B10 лишён alpha, стекло/outline его перезаписывают. Подробности и метрики — [[fog-sky-topic]].
- GPU smoke не запускать параллельно; проверять свежесть PNG и exit codes. Статичная картинка без мерцания при постоянном history reject не означает качество — прогрев ≥10 кадров.
- Патент US10417813B2 учитывать при изменении hashed/temporal схемы.

## Открыто
- **Perspective TAA jitter фактически нулевой (обнаружено 2026-11-29, не исправлено):** CPU делает `proj_cols[12]/[13] += jitter·proj_cols[15]`, но у glam DirectX perspective `proj[15]=0`; перспективная матрица хранит `-1` в `proj[11]`. Поэтому заявленный 8-phase Halton jitter не попадает в projection; ortho ведёт себя иначе. Нужен отдельный правильный fix и проверка всей reprojection-цепочки, не включать незаметно в fog temporal fix.
- SG graphs не покрыты alpha LOD floor: варианты — bake smoothed alpha в asset или LOD mode у texture nodes. Адаптивный history weight/post-denoise не выбраны.
- Ручные прогоны hashed+TAA+DLAA+SMAA на `test_foliage.ges` и deferred+hashed по bookmarks.
- Coverage-preserving alpha mipmaps в texture import; blue-noise 4D masks для shadow TAA/fade dither.
- SAO: параметры samples/sharpness/fade, quality combo; stale `rt.sao` в debug view после выключения.
- GTAO toggle требует frame flag и kernel, пишущий 1.0 в `rt.ssao`.
- `occlusion_smoke`: заменить нулевой diff epsilon-бюджетом или отключать SMAA в smoke world.
- Сознательно вне текущего scope: 3D LUT, hex bokeh/autofocus, lens dirt, AGX.
