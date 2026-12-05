---
name: hdrp-reflections-research
description: Разбор 11-24 отражений в Unity HDRP по исходникам пакета
  (Graphics-репо) — иерархия SSR→пробы→небо с накоплением веса, Hi-Z SSR_TRACE,
  capture проб/planar, динамическая GGX-конволюция неба
metadata:
  node_type: memory
  type: reference
  originSessionId: sess_31eda22b-3d01-41a1-a7c2-d31897eb03bb
---

Исследование 2026-11-24 по вопросу пользователя «как в Unity HDRP реализовано отражение в сцене». Контекст — [[reflections-topic]] (в GE своя система отражений; сравнение ниже). Источники — первичные: репо Unity-Technologies/Graphics, пакет `Packages/com.unity.render-pipelines.high-definition` (master на 11-24). Получение: `api.github.com/repos/…/git/trees/master?recursive=1` (16,8 МБ, grep путей) + raw.githubusercontent.com. WebSearch в этой среде выдачи не дал (сводка «no capabilities»); угадывание slug'ов docs.unity3d.com давало 404.

## Ядро: иерархия с накоплением веса (LightLoop.hlsl, Runtime/Lighting/LightLoop/)
- Отражение собирается **кumulative весом** `reflectionHierarchyWeight` (0→1), не выбором одного источника. Комментарий в коде фиксирует порядок: «1. Screen Space Refraction/Reflection, 2. Environment Reflection/Refraction, 3. Sky Reflection/Refraction».
- **SSR первым**: `EvaluateBSDF_ScreenSpaceReflection` пишет вклад и МУТИРУЕТ вес (валидность × roughness-fade); материал-функция, fade-математика в ней, не в LightLoop.
- **Reflection probes**: сортировка по возрастанию объёма влияния; каждая оценивается только `if (reflectionHierarchyWeight < 1.0)`; `EvaluateBSDF_Env` + EVALUATE_BSDF_ENV, light layers; parallax-correction через proxy/influence volumes (`ReflectionVolumeProjection.hlsl`). APV может скалировать `specularReflected`.
- **Sky**: `InitSkyEnvLightData(0)` добивает остаток веса (EVALUATE_BSDF_ENV_SKY). Тот же набор — для преломления (color pyramid вместо SSR-хита; refraction стартует с веса 0 только при `_EnableSSRefraction`).

## SSR = Hi-Z марч (Runtime/Lighting/ScreenSpaceLighting/ScreenSpaceReflections.compute)
3 кернела: **SSR_TRACE → SSR_REPROJECT → SSR_ACCUMULATE** (актуальный master 11-27: 18 вариантов accumulate — NoWorld/Hard/Smooth speed rejection × Both/SourceOnly/TargetOnly × debug).
- TRACE: луч в screen-space (origin positionSS+0.5, deviceDepth). Направление — GGX **VNDF**-сэмпл (blue-noise Xi, bias `_SsrPBRBias/roughness`, отсев NdotL<0.001/вес<0.001); упрощённый режим — `reflect(-V,N)`. Марч по **depth pyramid** (max mip ≤14, офсеты мипов в `_DepthPyramidMipLevelOffsets`): у ячейки пол `bounds.z` и потолок `bounds.z·_SsrThicknessScale + _SsrThicknessBias` (попадания «за объект»). Правило: удар о стенку ячейки → на грубый мип + шаг на размер ячейки; проход под полом → спуск на мип; точный тест на mip 0. `SSR_TRACE_EPS = 2^-11` (старт со следующего текселя). Отсечки: far-clip, grazing нормали, rough за `_SsrRoughnessFadeEnd`, опц. лучи «к глазу». Выход — `_SsrHitPointTexture` (NDC).
- REPROJECT: попадание сэмплит **прошлую color pyramid**; approx LOD=`lerp(0, _SsrColorPyramidMaxMip, perceptualRoughness)`; фейды края экрана/roughness; полный PBR-путь — **5-tap plus-shaped 3×3** (центр ±X ±Y, без углов) с GGX-весами, mip 0; отсев NaN/негативной истории. Отдельного variance/SVGF-денойзера нет.
- ACCUMULATE: темпоральное накопление, **speed rejection** по source/hit-target (world/local, hard/smooth), NaN-guard `asuint(rgb) & 0x7F800000`.

## Reflection probes (Runtime/Lighting/Reflection/)
- HDProbeSystem: режимы **baked** (лайтмапер) / **custom** / **realtime** (рендер HDRP). Реалтайм культятся раз в кадр (CullingGroup по bounding sphere; TickRealtimeProbes). Захват — `HDRenderUtilities.Render` + `ProbeCapturePositionSettings.ComputeFrom(probe, viewerTransform)` (fov 90°, aspect 1, flipY). Разрешение: `probe.cubeResolution` (куб) / `probe.resolution` (planar). Формат кэша `reflectionProbeFormat`; baked/custom — R16G16B16A16_SFloat. Бюджеты `maxActiveEnvReflectionProbe` / `maxActivePlanarReflectionProbe`. Реестры делятся на view-independent (кубмапы) и view-dependent (planar). Текстуры — `ReflectionProbeTextureCache` (атлас/массив с префильтрованными мипами).
- **Planar probes** (PlanarReflectionProbe.cs): позиция захвата зависит от зрителя; полный рендер HDRP в таргет + `PlanarReflectionFiltering.compute` (сепарабельный фильтр + мипы под roughness); сэмпл проекцией в экранное пространство.

## Sky IBL (Runtime/Sky/SkyManager.cs)
- Небо → кубмапа → `GenerateMipmaps` → `RenderCubemapGGXConvolution`: **полная GGX/BSDF-конволюция** в кэш cubemap array `_SkyTexture` (слой на BSDF, `FilterCubemap`), не progressive-побайт.
- Пересчёт по **хэшу** `ComputeSkyHash` (солнце, sky/cloud/туман, ambient mode…): режимы OnChanged / OnDemand / Realtime(период). Ambient-проба (SH) — `AmbientProbeConvolution.compute` + async readback. Static lighting sky — отдельный флаг для запеченного освещения.

## Прочее
- Общие ресурсы кадра: `ColorPyramid.compute` (радианс для SSR-репроекции и преломлений), `DepthPyramid.compute` (Hi-Z для марча).
- DXR: ray-traced reflections (`Raytracing/Shaders/Reflections/RaytracingReflections.raytrace` + `ReflectionDenoiser.compute`) занимают слот SSR в иерархии.
- Transparent: SSR отдельным флагом `_DISABLE_SSR_TRANSPARENT`, иначе пробы/небо.

## Сравнение с GraphonEngine (актуально на 11-24)
- Иерархия «SSR → пробы → небо» с весом ≈ GE-мост «env_spec гасится при SSR + NEE-фолбэк промахов» (у GE нет накопления веса между пробами — проб нет вообще, есть один env-куб).
- Динамическая GGX-конволюция неба по хэшу ≈ GE `env_spec`-бейк (паритет идеи).
- Planar у HDRP — тоже полный второй рендер со своим разрешением и пост-фильтром (у GE — мип-цепочка planar_mips + нода «Шероховатость»).
- Различия/кандидаты для GE: **Hi-Z марч** (GE — квадратичный шаг; пирамида глубины уже строится и ждёт), **VNDF-джиттер** (GE — cone_jitter по rough⁴ из env_spec_bake), **speed rejection в темпорале** (GE — золотая фаза + кламп TAA), reflection probes с весовым накоплением (в GE нет), RT-отражения (в GE нет DXR).
