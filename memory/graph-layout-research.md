---
name: graph-layout-research
description: Библиография 11-16 по авто-раскладке графов (устранение пересечений
  рёбер / перекрытий нод / роутинг рёбер) под Sugiyama-ядро «Упорядочить»
  behavior-графов
metadata:
  node_type: memory
  type: reference
  originSessionId: sess_b578c511-b7c2-49be-84d3-9c27238d3959
---

Исследование 11-16 по запросу «устранение пересечений нод для автоупорядочивания» (связано с [[behavior-graph-v2-topic]] — Sugiyama-ядро «Упорядочить», network-simplex ранкинг).

## Пересечения рёбер (crossing minimization, layered)
- Sugiyama, Tagawa, Toda 1981 — основа фреймворка, doi:10.1109/tsmc.1981.4308636
- Gutwenger, Mutzel «An Experimental Study of Crossing Minimization Heuristics» GD 2004, doi:10.1007/978-3-540-24595-7_2 — методичка: выигрыш эвристик убывает после 2–3 проходов вверх-вниз
- Jünger, Mutzel «Exact and heuristic algorithms for 2-layer…» GD 1996, doi:10.1007/bfb0021817 — базовая линия ILP против эвристик
- Matuszewski et al. «Using Sifting…» GD 1999, doi:10.1007/3-540-46648-7_22 + ускорение Günther 2001, doi:10.1007/3-540-44541-2_24 — sifting бьёт barycenter на плотных графах (хабы нод)
- Domrös, von Hanxleden 2022 «Preserving Order…», doi:10.5220/0010833800003124 — стабильная раскладка между запусками
- Wilson et al. TVCG 2024, doi:10.1109/tvcg.2024.3456349 — ускорение exact-метода до интерактива
- Muñoz, Unger 2002 — one-sided NP-hard даже для sparse

## Перекрытие нод (node overlap removal, пост-процессинг)
- Gansner, Hu JGAA 2010, doi:10.7155/jgaa.00198 — Delaunay triangulation, O(n log n), свободный PDF — самый практичный
- Dwyer, Marriott GD 2005, doi:10.1007/11618058_15 + Correction doi:10.1007/978-3-540-70904-6_44
- Nachmanson, Nocaj JGAA 2017, doi:10.7155/jgaa.00442 — growing tree, сохраняет форму
- Chen, Piccinini JGAA 2020, doi:10.7155/jgaa.00532 — сравнительное исследование всех методов
- FORBID GD 2023, doi:10.1007/978-3-031-22203-0_6 — SGD, интерактивно

## Рёбра сквозь ноды (edge routing / obstacle avoidance)
- Wybrow, Marriott, Stuckey «Orthogonal Connector Routing» GD 2010, doi:10.1007/978-3-642-11805-0_22 + «Incremental Connector Routing» 2006, doi:10.1007/11618058_40 — библиотека adaptagrams/libavoid (github.com/mjwybrow/adaptagrams)
- Dwyer et al. «Integrating Edge Routing into Force-Directed Layout» GD 2006, doi:10.1007/978-3-540-70904-6_3
- Pupyrev, Nachmanson «Edge Routing with Ordered Bundles» GD 2012, doi:10.1007/978-3-642-25878-7_14

## Практические системы
ELK (github.com/eclipse-elk/elk — стратегии BARYCENTER/MEDIAN/LAYER_SWEEP/INTERACTIVE), OGDF (ogdf.net), Graphviz dot (Gansner-North-Vo 1993, doi:10.1002/spe.4380231103), MSAGL (github.com/Microsoft/automatic-graph-layout), cola.js (github.com/tgdwyer/WebCola; Kieffer/Dwyer GD 2013, doi:10.1007/978-3-319-03841-4_39).

## Приоритет внедрения (выдано пользователю)
1. ~~Sifting в фазу crossing minimization~~ — РЕАЛИЗОВАНО 11-16 (arrange.rs, см. [[behavior-graph-v2-topic]], на момент сессии не закоммичено)
2. ~~Gansner–Hu как пост-процессинг после x-координат~~ — РЕАЛИЗОВАНО 11-16 (remove_overlaps; all-pairs вместо Delaunay — shortcut)
3. ~~2–3 свипа по Gutwenger–Mutzel~~ — РЕАЛИЗОВАНО 11-16 (stall≥2 → break)
4. ~~libavoid-идеи для Безье: обход препятствий~~ — РЕАЛИЗОВАНО 11-16 (vendor/egui-snarl wire.rs route_wire: L+U углы bbox, proper-intersection тесты)

## Ловушки веб-поиска 11-16
В сессии WebSearch возвращал синтез по памяти без реальных ссылок; dblp — антибот Anubis; Semantic Scholar API — 403; eclipse.dev/elk/reference/... → 404 (домен переехал). Работал api.crossref.org/works?query=...&rows=N — библиография выше из него, DOI проверены.

Дополнение (вечер 11-16, см. [[game-ui-engines-research]]): Bing через WebFetch — локализованный мусор вместо выдачи; DuckDuckGo html — капча-антибот; Medium — таймауты; **WebFetch не поддерживает PDF (application/pdf)** — живость PDF проверять `curl -s -o /dev/null -w "%{http_code}" -I <url>`; удалённые статьи — Wayback Machine (web.archive.org/web/2023/<url>, через WebFetch отдаётся); статьи мигрируют между доменами — гонять редиректы (mollyrocket.com → caseymuratori.com, sol.gfxile.net → solhsa.com).
