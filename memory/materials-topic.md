---
name: materials-topic
description: Материалы .gmat/.gsm, параметры, текстуры и открытые задачи ассетов
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Материалы и текстуры

Сжато 2026-11-29; старые этапы и повторные диагнозы удалены.

## Действующая модель
- Слои параметров: defaults графа < `.gmat` < object/surface overrides. Extract мержит их; при назначенном `.gmat` UI asset rows меняет общий ассет, а блоки «Локальные оверрайды» — per-renderer значения. «В ассет» переносит override в `.gmat`.
- **Актуальная модель — `.gmat` + `.gsg/.wgsl`**. `material_instance.rs` и упоминания `.gsm` остаются legacy в дереве, но `.gsm` удалён как действующий путь; новые интеграции (включая particles) не строить на нём. Не выполнять старый removal plan без решения пользователя.
- Inline shader graphs в пяти сценах конвертированы в 11 общих `.gmat` (`f8cb577`). Валидные per-object params не считать автоматически мусором.
- Канарейки после сцен/ассетов: `scene::tests::all_scene_files_load_and_validate` и `scene_files_reference_existing_assets`. Пути обычно относительны `assets/`; uid сверять со всеми `.meta`.
- Cloth/two-sided: `front_facing` flip в GBuffer, Charlie sheen и transmission×`sss_gain` (`a471df5`). Glass checkbox отправляет в forward и не использует этот путь; SG читает translucency через порт.
- Fallbacks: инвентарь `514fd67`; куб-заглушка отсутствующего mesh остаётся спорным невидимым fallback. BGL↔WGSL mismatch также даёт молчаливый fallback — проверять финальный кадр.
- Вода — `glass.wgsl`/`water.gsg`, см. [[sg-topic]]. Полная тень прозрачной воды на дне не исправлена.

- `.gmat.surface` (2026-11-30, uncommitted) — опциональная строковая классификация звуковой поверхности из project catalog, не набор клипов. В inspector выбирается combo; sound clips и их uid refs хранятся только в `project.gproj`. При footsteps surface resolve идёт submesh/Vertex paint → object default → `.gmat.surface` → asset surface name → project default. Не путать с `SurfaceMat.surface_mats`: sound-only bindings живут отдельно и не включают sectioned rendering.

## Многопроходные `.gmat` (2026-12-05, `a3f7305`)
- Реализован `.gmat` v2 pass-list с `base_pass`, material-local targets и MaterialPass-шейдерами. Дефекты ревью `base_pass:false`, reorder закэшированных проходов, ресурсных нод и сохранения v1 исправлены; v1 централизованно мигрирует на v2 при загрузке/сохранении. Полные suites и расширенный GPU A/B-smoke зелёные. Коммит `a3f7305` отправлен в `origin/master`; изменённые игровые `.gmat/.meta` сознательно остались локальными. Архитектура, оставшиеся ограничения и проверки — в [[sg-topic]].

## Обновление 2026-12-18
- MaterialPass: стадии `material_passes_pre_light`/`post_light`/`post_fog`, `execution: geometry|fullscreen`, D2-таргеты (rgba16f…r32uint, depth32float_stencil8/depth24plus_stencil8), лимиты 128 pass-draw слотов и 128 значений SG-страниц, только главная камера; raw v1 — geometry-only. Открыто: нет MSAA/storage/3D; stencil-отсечение image-тестом не проверено; pass-only инстанс отсутствует в planar/probe/PT — `docs/MATERIAL_PASSES.md`.
- Прозрачный пайплайн: глобально сортированный per-instance stream при Replace/refraction, Weighted Blended OIT для SG Alpha/Additive; `composite_depth = min(opaque, transparent)` — `docs/RENDER_PIPELINE.md`.
- `.gtex`: коды 6/7/8 = BC6H unsigned/signed и BC7 (16 байт/блок), rustbcx 0.4.0, пресет `high`; нормали BC5, маски BC4, фолбэк RGBA16F; старые версии движка новые коды не читают — новые BC6H/BC7 runtime-файлы пересобрать для нового плеера (`docs/ASSETS.md`).

## Открыто / решения пользователя
- `Новая сцена.ges`, surface `Material VC` (`tile_blend.gmat`): `weight_scale=1.5` отличается от asset 1.0; удалять override только с согласия, картинка изменится.
- `rivers/water_lod/Water_boloto.gmat` — голый PBR без shader на части того же water mesh; не «чинить» молча.
- GPU smoke нового custom-lighting `.gmat` выполнен 2026-12-04 (см. [[sg-topic]]); живые проверки unlit/planar после конвертации и water остаются открытыми.
- Tiling/offset у plain-PBR texture slots не реализованы; picker tests без `.gsm/.wgsl` и stale «Открыть граф →» на один кадр.
- Старый `normaltest.ges` хранит node-level surfaces, текущий loader читает `mesh.surfaces`: старые overrides могут молча теряться.
- Открытые записи, требующие git/code verification: `load_shader_gesref`, ConstantTexture ensure и texture overrides, extract `.gmat` remap, normal-map sRGB, SG backface flip/glass, `.gtex` import pipeline, two_prims meta, GTAO/bloom patches на новом mesh instance.
- Переименование shader внутри редактора retarget `.ges/.gesp` (`3806bcb`); внешний rename по-прежнему не отслеживается.
- `test-opasity-folder` untracked — решение за пользователем; smoke-created `.meta/.runtimes/.gecv` не коммитить автоматически.

## Правила ручной работы с `.meta`
Hash — FNV-1a 64, size и mtime соответствуют файлу; uid не пересоздавать. Проверки должны печатать число обработанных файлов: пустой glob не является успехом. Живой редактор может перезаписывать материалы и `.meta`, см. [[running-editor-dirties-meta]].
