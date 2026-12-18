---
name: async-multithreading-roadmap
description: CPU/GPU concurrency GE — реализованные механизмы, defaults и
  следующие профильные кандидаты
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# CPU/GPU async roadmap

Сжато 2026-11-29. Актуальный контракт — `docs/THREADING.md`; профильные контракты разделены: `docs/GPU_DYNAMIC_TOPOLOGY.md`, `docs/SIMULATION_GPU_CANDIDATES.md`, `docs/SIMULATION_LOD_MIGRATION.md`.

## Реализовано
- Этапы 0–5 закоммичены `a4031f3`: telemetry, background jobs, parallel encode opt-in, nonblocking previews и первые gates. Подробнее [[parallel-encode-plan]].
- `5cffec5`: upload belt ring, Vulkan-first native async через vendor forks и первый content CPU package. Устойчивого speedup native async/content workers нет, defaults OFF.
- `d00ec61`: persistent `wgpu::util::StagingBelt` принимает по умолчанию все aligned prepare/cull/graph/shadow writes; chunk 4 MiB. При Brave full encode p50 ~32→9 мс, no-scatter ~26→3.7 мс; image/native async parity и полный workspace suite зелёные.
- Belt — защита от staging allocation/driver spikes, не универсальный speedup. Без внешней деградации возможен небольшой проигрыш. Egui VB/IB уже используют собственный persistent belt в vendored `egui-wgpu`; direct там только 16-byte uniform при изменении.
- 2026-11-29, закоммичено `7007fcf4` (2026-11-29): game UI NDC packing/VB/IB перенесены из `ui_overlay` в `Renderer::encode_frame` prepare до `FrameUploads::finish`; это покрывает legacy/split/native/parallel без передачи uploads в `FrameContext`. `UiDesignerBaker` получает собственный persistent belt; copies+bake в одном encoder, `finish_and_recall_on_submit` перед гарантированным submit. Atlas `write_texture` остаётся direct/event-driven.
- `upload_belt_smoke` теперь создаёт реальный UI и проверяет маршрут VB/IB. До/после hash `e07f0c9ab5fe1235bb6b6d05ffa6359a` совпал; first-extra belt/direct 2→4 (две scene first-only + VB/IB), terrain: 85,4 МБ belt, direct=0, chunks stable. Suites: render 763+4 ignored, app 1306+7, ui 86 (устарело: на 2026-12-13 `graphon_app --lib` — 1823 passed / 12 ignored, `graphon_simulation` — 31+ unit); три UI GPU smoke, DEBUG build/clippy/fmt зелёные. Логи `artifacts/ui_staging_belt/`. Внешняя нагрузка сильно меняла timings — ускорение по ним не утверждать.
- Остался fresh `Vec` вершин в game UI prepare. Смежный CPU-мусор кадра: point-shadow `face_vps`/`face_ids` и planar shadow `sel/lists/args`; кандидаты на persistent scratch. Это не wgpu staging.

## Belt invariants
- Destination route только Direct→Belt; Belt→Direct запрещён. Pending direct precedes upload CB, upload CB precedes scene/D0.
- На каждый `Incomplete` upload CB отправляется отдельно, иначе map-on-submit chunks теряются. `StagingBelt::Debug` не видит in-flight callbacks: проверять память двумя drained checkpoints `poll(wait)+recall`, не покадровым count.
- A/B: `GRAPHON_UPLOAD_BELT=0` direct, `large` только >64 KiB, default all. Large-only не устранял мелкие spikes.

## Следующие кандидаты по content stress
Сначала общая stress scene с разными animations/models/materials/effects/behaviors и p50/p95 после warmup.
1. Cache SG variant identity по graph revision: `structure_key_with` сейчас clone+canonicalize+serialize до lookup каждый кадр.
2. Animation: убрать per-frame String/BTreeMap/Vec и линейные поиски; scratch pose/blend/palette, rest/dirty cache, binary search keys. Workers только с deterministic merge; camera frustum нельзя применять к shadow palettes.
3. Behavior: прежнее ограничение «исполнение serial из-за `&mut World`» снято.
   `BgNodeAccess` компилирует консервативный access summary; LOCAL и
   immutable WORLD_READ планы идут на persistent workers, WORLD_READ получает
   owned `BgWorldSnapshot`, а SELF_WRITE (`Translate/Rotate`) возвращает
   `BgCommand` и merge-ится owner-thread в исходном порядке. RAW
   write→read разрывает batch. A* вынесен в отдельный bounded background
   executor. Остались отдельные CPU-кандидаты: fixed schedule slots,
   более дешёвый selective snapshot и reuse временных Vec/HashMap.
4. Particles: pre-sorted curves/LUT, scratch sort, убрать clones; параллельный GPU writer только после CPU cleanup.
5. Scatter/тени — [[scatter-grass-topic]].
6. Кандидаты 12-12/12-13 — GPU-resident cloth topology/multigrid и независимые Simulation LOD-каналы: [[deformable-topic]], [[simulation-topic]].

## Не расширять без новых метрик
Этапы 6–8 (глубокий frame pipeline, универсальный scheduler, новые native async ветки) не оправданы. `render_graph::Topology` не выражает WAR/WAW, Load/Store, subresources и temporal parity. Больше CB или сумма GPU ms не доказывает concurrency; нужны фактические overlap intervals и лучший p50/p95 при image parity.
