---
name: verify-render-bugs-on-final-image
description: Debug GraphonEngine rendering bugs on the final image, not
  per-pixel verdicts from debug views — fog/GI/occlusion/cascade boundaries
  contaminate them
metadata:
  node_type: memory
  type: feedback
  originSessionId: sess_7fc0dccf-eff4-4173-ad09-5a949c15de61
---

While hunting the shadow-pass bug in the early GE debugging sessions, most of the wasted iterations came from measuring "shadow visibility" per-pixel: the light-pass debug views get tinted by fog/GI/composite passes, sample points get occluded by other geometry depending on camera pose, and points near CSM cascade boundaries flip cascades between poses — all producing false "bug reproduced" signals that sent me chasing non-existent causes (giant lens blockers turned out real, but several "confirmations" of secondary hypotheses were probe artifacts).

Additional contamination found 2026-09-23: shadow_debug=1 output still passes the composite tonemapper — clean white (1.0) reads as ~0.86 in PNGs, which looked like "some unknown partial value" and cost a diagnosis loop. shadow_probe now disables GI/SSR/CAS automatically when GRAPHON_SHADOW_DEBUG=1. Also: GPU-vs-CPU pixel comparisons must use the correct coordinate space — a CPU replay prints ATLAS uv, the PNG is SCREEN space; encode diagnostic values (atlas depth, receiver z) into the march shader color and read them at the pixel's SCREEN uv.

**Why:** screen-space debug outputs of a deferred pipeline are not the raw data; tonemapping transforms even debug channels; and single-pixel world-point sampling ignores visibility/occlusion and cascade switching.

**How to apply:** reproduce render bugs with a purpose-built sweep (`shadow_probe` bin: GRAPHON_TOPDOWN=1 reference view, GRAPHON_SHADOW_DEBUG=1 raw verdict with GI/SSR/CAS off, GRAPHON_TAA=0, atlas dump, CPU replay of the shader math), but judge success on the FINAL composited image from contrasting poses (eyeball the PNGs), and place test receivers as tiny flat pads only if they're visible from all poses and far from cascade boundaries. Sharpest tool: encode intermediate shader values into the march output color and point-read them at known screen pixels vs CPU replay. Since 2026-09-23 there are two CLEAN composite debug modes (uncontaminated by construction — composite is the last word before CAS): Tab → shadow_vis (accumulated shadow field) and shadow_cascades (bands × shadow factor); probe measurement-pixel brightness additionally conflates GI wash and view angle at low sun elevations — brightness spread numbers from different sun heights are not comparable.

**GPU-смок как обязательная проверка после изменений пайплайна (2026-10-04, SG17):** юнит-тесты GPU-пайплайны НЕ создают — расхождение min_binding_size BGL с WGSL-структурой (например, рост uniform-страницы) даёт МОЛЧАЛИВЫЙ фолбэк на дефолтный пайплайн: кадр жив, тесты зелёные, шейдер-графы не работают. Проверка: собрать и запустить `sg_smoke` (`GRAPHON_SETTINGS=off GRAPHON_SHADER_GRAPH=shader_graphs/demo_param.gsg`), grep лога на warn/error фолбэков (шум вулкановского лоадера и procedural-текстуры — норма), затем проверить PNG превью (artifacts/) не-чёрным — python-снипет с ручным PNG-декодером (zlib+unfilter) и средней яркостью; живой кадр ~146/255, чёрный ~0. Термин «смок» пользователь однажды спросил — пояснить, что это его устоявшийся проектный термин для headless-прогонов sg_smoke.

**A/B pixel diff не доказывает корректность (2026-11-30, particles flow/normal review):** он ловит лишь наличие изменения, но не знак normal, ориентацию UV или правильный источник текстуры. Дополнительно проверяй семантику на финальном PNG и валидируй загруженный слой отдельно: `layer > 0` недостаточно, если missing-заглушка сама имеет положительный слой и может создать ложный diff. См. [[particles-topic]].
