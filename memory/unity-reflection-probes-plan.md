---
name: unity-reflection-probes-plan
description: Reflection Probe объектами сцены — закрытый план и указатели на коммиты
metadata:
  type: project
---

# Reflection Probe объектами сцены — план закрыт

- Этап А: nodes+scene migration `36da669`.
- Этапы Б+В и crash fix `probe_capture` (fade group b3): `5f98972`.
- Этап Г: `ce9d1ab`.

Все части завершены 2026-11-25. Актуальная архитектура probes/SSR и оставшиеся ограничения — [[reflections-topic]] и [[hdrp-reflections-analog-plan]]. Старый smoke crash bind group 3 был пред-существующим и закрыт отдельным fade_group fix; не считать его открытым.
