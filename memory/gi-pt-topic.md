---
name: gi-pt-topic
description: GI/PT/APV — gates, temporal history, актуальный proxy fallback и дефект RNG CPU-эталона
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# GI и Path Tracing

Сжато 2026-11-29; старые исследования и повторные диагнозы удалены. Аудит фазы 4 — 2026-12-03.

## Контракты
- APV этапы 1–4 реализованы; направления — SSRTGI+probe fallback, sky occlusion для day cycle, incremental rebake. Bake фиксирует мгновенный свет: анимированные огни требуют rebake. Вне volume probe contribution = 0 by design.
- `gi_enabled` = SSRTGI|ProbeVolume, `indirect_enabled` только Webray. `path_trace` активен для PT/indirect view/Webray; при выключенном Webray вклад нулевой, но depth/id history copies сохраняются для чистого включения.
- `indirect` в cull buffer означает indirect draws, не Webray GI.
- Ранний выход `fs_gi_trace` по disabled добавлен 11-19, запись была uncommitted; debug views 11–14 сохраняют march, остальные пишут 0. `gi_scene_key` включает enabled, поэтому выключенная history не протекает.
- Temporal stage нельзя просто skip, если downstream читает history: использовать identity/copy или weight. Toggle изменений должен `world.touch()`.
- k-OBB proxies реализованы `cd68fb5`; PT denoise off убирает 6 dispatches.
- Основной GI-апсемпл — `gi_apply.wgsl::gi_filter`: 3×3 cross-bilateral по depth+normal+SSAO, радиус зависит от roughness. SG surface-путь использует упрощённый depth-only фильтр, Webray `indirect_apply` — обычный bilinear. Функционального GPU-теста против протечек через силуэты нет.
- Текущий GI fallback: экранный hit читает scene LightBuffer; screen miss трассирует BVH аналитических ground/sphere/k-OBB proxies и шейдит hit через `proxy_direct_light` (NEE солнца/огней + ambient); полный miss получает процедурное небо. Старое проецирование proxy-hit обратно на экран удалено `474ab1f`, потому что читало радианс чужого пикселя. Формулировка `docs/RENDER_PIPELINE.md` фазы 4 про reprojection — историческая, не текущий контракт.
- CPU `--bin pathtrace` — генератор PNG для захардкоженной сцены 640×360, 16 spp, 4 bounce, а не loader `.ges` и не автоматический parity-harness.

## Открыто
- **Дефект CPU-эталона:** `pathtrace.rs::Rng::next_f32` дополнительно умножает результат на `0.5`, возвращая `[0, 0.5)` вместо `[0, 1)`. Это смещает cosine sampling, metal fuzz и pixel jitter; до полноценного исправления не использовать PNG как количественный эталон GI. Нужен тест распределения и затем parity-проверка.
- Падение после перевода APV bake в thread (11-05): нужны момент и хвост консоли. Гипотеза TDR; кандидат — chunk dispatch ~4k probes + poll. Временный обход: 64 rays/density 1/exclusion. Не объявлять причину без новых данных.
- Shadow acne fix `n·sign(n·l)·2·texel` в `march_cascade` был uncommitted — сверить git.
- Оптимизация/качество APV не начаты без отдельного выбора; probe pulse не считать живым освещением.
