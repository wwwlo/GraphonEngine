---
name: gsg-crlf-autocrlf-trap
description: repo_demo_gsg падает после любого git checkout/stash-pop —
  autocrlf=true даёт CRLF в .gsg; лечится атрибутом eol=lf (добавлен 2026-11-24)
metadata:
  node_type: memory
  type: project
  originSessionId: sess_3b89d3bd-f514-4e8d-a2c3-f9d7314d11f9
---

Тест `shader_graph::tests::repo::repo_demo_gsg_is_canonical_and_valid` (graphon_render) сравнивает байты файлов в `assets/shader_graphs/*.gsg` с выводом `to_gsg_string()` (LF). В репо `core.autocrlf=true`, а `*.gsg` ДО 2026-11-24 не было в `.gitattributes` с `eol=lf` — поэтому ЛЮБОЙ `git stash pop`/checkout/reset переводил модифицированные .gsg в рабочем дереве в CRLF, и тест молча падал («не каноничен», правый операнд с \r\n).

**Why:** седьмой съезд — ловушка воспроизводилась днями: тест зелёный после ручного `sed -i 's/\r$//'`, красный после следующей git-операции. См. также [[write-tool-crlf-memory-files]].

**How to apply:** атрибут `*.gsg text eol=lf` добавлен в `.gitattributes` 2026-11-24 — после checkout файлы остаются LF. Если тест всё же падает «не каноничен» с CRLF у правого операнда — ищи внешнюю перезапись (git-операции, редакторы с CRLF-default). Починка произвольного .gsg: `GRAPHON_SG_CANON=путь.gsg cargo run --bin gsgdump` (режим добавлен там же). Новым текстовым ассетам с байт-стражами сразу добавляй `eol=lf` в `.gitattributes`.
