---
name: subagent-thinking-brevity
description: В запросах субагентам явно указывать «Думай меньше»
metadata:
  node_type: memory
  type: feedback
  originSessionId: sess_54b53f4d-7a8d-4b9e-8157-d9af3de621bd
---

2026-11-30 пользователь попросил добавить в skill `brevity` правило: при отправке запроса субагенту явно указывать «Думай меньше».

**Why:** Пользователь хочет сокращать рассуждения субагентов.

**How to apply:** В prompt каждого субагента включать явную инструкцию «Думай меньше». Правило записано в `C:\Users\Lis\.agents\skills\deepseek-brevity\SKILL.md`.
