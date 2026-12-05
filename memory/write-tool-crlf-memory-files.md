---
name: write-tool-crlf-memory-files
description: Write/Edit инструменты на Windows пишут CRLF в MEMORY.md —
  grep-извлечение ссылок ломается; снимать \r sed'ом после правок индекса
metadata:
  node_type: memory
  type: project
  originSessionId: session_fca74680bb340d78144e9403791cbb34
---

Инструменты Write/Edit в этой сессии на Windows пишут файлы с переводами строк CRLF (проверено od -c: `\r\n`), даже если в content передавались чистые `\n`.

**Почему это ломает проверки памяти:** `grep -oP '\]\(\K[a-z0-9-]+\.md(?=\))' MEMORY.md` выдаёт имена с хвостовым `\r` → `[ -f "$f" ]` падает для ВСЕХ файлов, `grep -q "]($f)"` не находит. Выглядит как «все ссылки битые» — ложная тревога. Проверка «какие файлы не в индексе» при этом работает (имена из `ls *.md` чистые) — по ней и сверять.

**How to apply:** после любой правки MEMORY.md через Edit/Write гонять `sed -i 's/\r$//' MEMORY.md`, затем уже верифицировать. Проверку покрытия делать diff'ом списков ссылок до/после (`grep -oP ... | sort -u > before.txt` → переписать → diff) — полный rewrite индекса легко теряет строки.

ВАРИАНТ 2026-11-19 (вставка строк python-скриптом): чтение через `io.open(newline='')` + `readlines()` сохраняет оригинальные CRLF, но ВСТАВЛЯЕМЫЕ строки со `\n` получают LF → смешанные окончания в .rs-файле (`file` ругается «CRLF, LF line terminators», git diff при этом чистый, git warning «LF will be replaced by CRLF»). Не критично для компиляции, но шумно. **How to apply:** вставляемую строку собирать с тем же окончанием, что у соседних (`indent + 'text,\r\n'` для CRLF-файлов), либо нормализовать `sed -i 's/\r$//'` + отдать git autocrlf. Паттерн «заменить по строке X → вставить после» надёжнее через line-loop с `ln.strip() == '...'`, не через exact multi-line match (концы строк могут отличаться).
