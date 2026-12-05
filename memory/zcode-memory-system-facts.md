---
name: zcode-memory-system-facts
description: Память ZCode — контекст сжимается автоматически, memory-файлы
  требуют ручной консолидации
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Память ZCode

- Контекст сессии суммаризируется автоматически; файлы persistent memory автоматически не консолидируются.
- `MEMORY.md` имеет пассивный лимит загрузки около 24.4 КБ: хвост обрезается, а не сжимается. Индекс держать коротким, по одной строке-указателю на файл.
- 2026-12-04: инструмент `WebSearch` в этой конфигурации недоступен — ошибка «Provider API kind openai-compatible does not encode provider-native WebSearch». Вместо него: `WebFetch` по известным URL и `api.github.com` (JSON-поиск репозиториев), `gh` для приватных.
- 2026-11-29 выполнена ручная консолидация всех тем: исходные 1.52 МБ сохранены в `../memory-backup-2026-11-29-pre-compress.zip`; предыдущая консолидация 455→28 файлов имеет архив `../memory-backup-2026-11-14.zip`.

**Why:** новая запись за пределами лимита индекса фактически не загружается, а старые журналы размывают актуальные открытые задачи.

**How to apply:** в `MEMORY.md` писать только короткий hook; актуальное состояние, open items и durable traps хранить в topic-файле. Завершённые этапы не раздувать новыми записями. После Write проверять CRLF по [[write-tool-crlf-memory-files]].
