---
name: designer-v2-plan
description: Архив завершённого плана UI Designer 2v и указатель на актуальное состояние
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# UI Designer 2v — закрытый план

Все четыре направления завершены: canvas Figma/UMG (`ec215fa`), animation editor (`8081c11`), interactive Preview (`b023d64`), reuse+multidoc (`122a0ba`); guides `71a1bb5`, tabs/undo/dirty `09fe607`. Фрагменты `.gui` реализованы отдельно `ff23d12`.

Актуальное состояние и продолжение 11-25 находятся в [[game-ui-implementation-plan]]. Не использовать старый план как источник текущих ограничений: `anim_snapshot` заменён `preview_runtime`, dirty вычисляется от saved YAML, Preview больше не мутирует authoring document.

Оставшиеся крупные улучшения: curve editor и box-select/copy ключей, data-driven ListView, multiline TextInput, RichText styles, non-rect masks; живой проход и native rfd не проверены.
