---
name: python-write-nul-trap
description: python-патч однажды занулил undo.rs/frame.rs при записи — после
  каждой записи читать первые байты; детектор NUL через head|od хрупок (ложные
  срабатывания)
metadata:
  node_type: memory
  type: feedback
  originSessionId: sess_a6ac3769-9ded-4d9f-acfc-15f2085009db
---

2026-11-25: python-скрипт массовых правок (io.open "w", newline="\n") занулил `undo.rs` и `frame.rs` целиком (NUL-байты) — причина не установлена (Windows, вероятно гонка записи). Содержимое уцелело в git stash (правила «пред-фейл доказывается stash» чуть не стоили дерева — см. [[build-and-commit-workflow]]).

**Why:** потеря двух часов правок; повторное обнаружение только на cargo check (unclosed/NUL token).

**How to apply:** в скриптах массовых правок после `io.open(p,"w").write(s)` сразу читать `io.open(p,"rb").read(16)` и assert первый байт != 0; скрипт класть в target/ и удалять после; детектор «файл занулён» писать как `od -c` по первым 32 байтам, а не `head -c1|grep NUL` (ложные срабатывания на бинарном вводе). Связано: [[check-exit-codes-not-just-grep]].
