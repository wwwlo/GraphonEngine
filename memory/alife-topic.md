---
name: alife-topic
description: graphon_alife и graphon_navigation — opt-in A-Life, living world, навигация, production-гейт
metadata:
  node_type: memory
  type: project
---

# A-Life и навигация

Обновлено 2026-12-18 по `docs/ALIFE_*.md`, `crates/graphon_alife`, `crates/graphon_navigation`. Раньше память считала, что отдельного AI-модуля в движке нет.

## Что есть
- `graphon_alife`: `goap`, `cognition`, `needs`, `utility`, `knowledge`, `behavior`, `terrain`, `performance`. Крейт зависит от `graphon_behavior`, `graphon_navigation`, `graphon_simulation` — это не изолированное serde-ядро.
- Persistent squads, фракции, экономика, торговля, территории, население и квесты реализованы; сейв-схемы версионированы.
- Opt-in: секция `alife: {enabled: true}` в `.gproj`, по умолчанию и в legacy-файлах выключено (`crates/graphon_app/src/project.rs`). Конфиги — `alife_world.yaml`, `alife_cognition.yaml`, `alife_strategic.yaml`, `alife_quests.yaml`; в `.ges` — `settings.alife_authoring` v1.
- Интеграция в Play: `World::alife_start` → `alife_frame` до Frame Behavior → `alife_after_gameplay` до save/load; `stop_play` освобождает сессию.
- Схемы: `LivingWorldCheckpoint.schema=2`, A-Life save `schema=2`, внешний `.gesave` — 1; новые схемы отклоняются, пустой и legacy A-Life валиден.
- Smart Terrain: `JobLease` — логическая аренда, а не World-entity; эксклюзивные leases с capacity и priority.
- Лут отделён от corpse: `LootRecord` владеет `ItemInstanceId`, revision guards, `take_loot_item` в радиусе 2 м с единственным владельцем.
- Производительность: `AdaptiveBudget`, `BudgetHistory` (p50/p95/p99), `PerformanceGate`; headless 100 и 1000 агентов — p95 около 2 мкс, 100k — p95 3058 мкс.

## Навигация
- `graphon_navigation` — отдельный крейт (в `app/src/nav` остался только фасад): Recast-стиль запекания, полимеш, A*/partial/funnel, off-mesh links, направленный граф регионов и порталов, `TransitScheduler`, `PortalAdmission`. Формат `.genav` — версия 4.
- Порталы несут `allowed_classes`, `danger_cost`, `travel_ticks`, `open`; `portal_capacity` на тик, ожидание с приоритетом старых агентов и стабильным AgentId.
- LOD-решения диагностируются причинами Visible/Audible/Hysteresis/Dwell/Budget/ChangeBudget; camera gate по дистанции и конусу; cooldown неудачной материализации.

## Behavior-графы (связанные изменения)
- Есть троттлинг и LOD: `tick_interval` (кламп 0..=10), `lod_distance`/`lod_interval`; Fixed-графы не троттлятся, пропущенные события и `dt` накапливаются. Для локомоции — `on-fixed-update`.
- Portable Behavior: `PortableActionPlan`, глубина вызовов 8, лимит зависимостей 64, while/for/delay/wait и вложенные RunGraph, failure-ветки, suspension-checkpoint с переносом через LOD.
- Доменные A-Life ноды (`alife-agent-id`, `get-need`, `get-intent`, `execution-state`, `get-goal`, `resolve-target`, `get-squad/faction/wallet`, `request-goal`, `claim-job`, `complete-action`, `fail-action`, `advance-action`) лежат в `graphon_behavior/src/simulation_nodes.rs`. Ядро — 149 видов нод, домен app — 11 групп.
- Crossing-aware ranking реализован: `rerank_by_crossings` и `crossings_with_budget` в `graphon_behavior/src/arrange.rs`.

## Открыто
- M6 Production Readiness: **NOT RELEASE APPROVED**. Открыты реальный Play-проход camp→market→factory, editor authoring, save/restore с travel/combat/trade/LOD и битыми mod UID, GPU/player smoke, package/mods, code review.
- Целевой p95 ≤2 мс при 1000 persistent и 30–50 активных NPC не измерен; 100k даёт backlog deferred-задач и не проходит perf-гейт.
- Нет живого Windows gameplay-smoke и замеров latency; `alife-production.yml` — только `workflow_dispatch`.
- Inventory/trade UI и полная экономика сверх pickup/transfer API не закрыты; default World evaluator в ряде путей остаётся `Action::None`.
- `docs/ALIFE_LIVING_WORLD.md` устарел: утверждает, что торговли, экономики и автономных решений нет, хотя модули уже есть.
