---
name: gsf-universal-plan
description: Универсальные .gsf — закрытый план, текущие ограничения и правила CustomExpr
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Универсальные `.gsf` — план закрыт

Волны 1–5 и хвосты закоммичены `d7fcaf8…c9cebb6`, `9a65b57`, Texture2D pins `f3851d6`, multi-output CustomExpr `b58e778`. Актуальная документация — `docs/SHADER_GRAPH.md`.

## Контракты
- FunctionCall хранит snapshot сигнатуры; stale args/rets дают WARN/BadFunction и обновляются лениво через «Обновить сигнатуру», без массовой перезаписи callers.
- Dependencies автозагружаются рекурсивно и попадают в pack через refs closure; max call depth 8, cycles запрещены.
- Handle types (sampler/texture) только параметры, не returns; texture handles не заворачиваются в `let`. Неизвестный WGSL type не должен молча становиться Scalar при расширении модели.
- CustomExpr multi-output: код присваивает каждый output через `let {имя}=…;`; placeholders входов/выходов валидируются, outputs уникальны и отличаются от inputs, handle outputs запрещены. Legacy single output мигрируется idempotent.
- Порядок signature inputs = возрастание node id; reorder меняет внутренние ids без потери edge indices. Output swap/remove перецепляет провода.
- Актуально (2026-12-18): снапшот сигнатуры FunctionCall, глубина ≤8, TextureObject/SampleObject, multi-output через return-структуру `SgFnOut_<имя>`; тела функций входят в `structure_key` хэшами. Reverse WGSL multi-output FunctionCall остаётся открытым.

## Осознанно не сделано
- 5.4 mini-render preview функции.
- Slider defaults (нет range source) и reorder CustomExpr inputs.
- `texture_2d<f32>` pin без producer; material textures используют TextureObject/texture_2d_array либо layer i32.
- `sg_params`/NamedConst в `.gsf`, standalone render `.gsf`, geometry gates и vertex FunctionCall не входят в план.
- Standalone render `.gsf` и визуальный CUA-проход multi-output не проводились. 2026-12-04 GPU fn-material smoke выполнен на `oren_nayar_cook_torrance.gsf`, но финальная функция закоммичена с ОДНИМ output `contrib`: reverse WGSL import multi-output вызова не покрыт и падает. Return-структура перед `// Функция` ломает template match, а `let sg{id}_c = sg_fn_*...` не разбирается как нода; для repo round-trip пока использовать single-output FunctionCall либо чинить importer полноценно. См. [[sg-topic]].
