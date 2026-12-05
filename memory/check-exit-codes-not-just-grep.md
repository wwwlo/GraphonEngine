---
name: check-exit-codes-not-just-grep
description: Rust compile errors print lowercase `error[E…]` — grepping run
  output for uppercase ERROR/panicked misses build failures and yields
  stale-binary results
metadata:
  node_type: memory
  type: feedback
  originSessionId: sess_53e2a130-e57b-4d50-8beb-794f0bc70311
---

During GraphonEngine debugging (2026-09-22), `cargo run` output was filtered with `grep -E "ERROR|panicked"` — this matches wgpu's uppercase log lines but NOT rustc's lowercase `error[E0382]: ...`. A broken build therefore looked like a successful run, and stale-binary screenshots were interpreted as fresh render results, sending debugging in circles for several iterations.

**Why:** rustc diagnostics are lowercase `error[E...]`/`warning:`; wgpu/env_logger lines are uppercase `ERROR`/`WARN`. Case-sensitive greps for one style silently miss the other.

**How to apply:** After any `cargo run/test/build` whose output is filtered, check `echo exit=$?` (or `|| echo FAIL`) and/or grep case-insensitively (`grep -iE "error"` or `grep -E "^error"`). Never interpret program output as fresh unless the build provably succeeded.

**Variant (2026-09-23):** `cargo run --release --bin screenshot` rebuilt only that bin — the main `graphon_app.exe` kept running shaders embedded by `include_str!` at the OLD lib compile (before binding fixes) and crashed with an already-fixed error. After editing shaders/resources, run a full `cargo build --release` before launching any other bin in the workspace.

**Variant (2026-11-22, Э3 отражений):** два сценария подряд дали «успешные» картинки, которые на деле были stale-файлами: (1) невалидный WGSL (`let _ = x` — в WGSL только phony `_ = x;`) падает в `create_shader_module` при старте рендера, а следующий `cp artifacts/phase1_final.png ...` молча копировал кадр ПРОШЛОГО прогона; (2) `cargo run ... | tail -1; echo exit=$?` — `$?` это код ПОСЛЕДНЕЙ КОМАНДЫ ПАЙПА (tail), не cargo, поэтому фейл 101 выглядел как exit=0. **Why:** проверка результата произошла не там, где создаётся результат. **How to apply:** в смок-прогонах с копированием артефактов писать `cargo run ...; ec=$?; [ $ec -eq 0 ] && cp ...` — exit-код брать ДО пайпа (или `set -o pipefail`), а артефакт копировать только после проверки. Диагностический вывод в картинке, не совпадающий с ожиданием, — первый признак stale-артефакта, а не бага рендера.

**Variant (2026-11-23, Э9 отражений): `head` в пайпе обрезает лог прогона.** Фоновый полный прогон `cargo test --workspace 2>&1 | grep -E "FAILED|ok" | sort | uniq -c | head -6` — head закрыл пайп (SIGPIPE → grep убит), в лог попало 6 строк, строки `test result: FAILED` потеряны; exit=101 от cargo остался, но БЕЗ имени упавшего теста — сьют перепрогонялся зря. **How to apply:** в фоновых прогонах писать лог в файл целиком (`cargo test ... > /tmp/x.log 2>&1; echo exit=$?` отдельной строкой) и grep'ить файл ПОСТФАКТУМ; `head`/`tail` на живом пайпе прогона — только для наблюдения, не как способ сбора сводки.
