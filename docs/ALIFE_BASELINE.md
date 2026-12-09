# A-Life — измеренный исходный baseline

Дата: 2026-12-09.
Аудированная ревизия движка: 42c9194911338b42137a339a1b4c338e1edbeaa7.
Изменение только тестовой нагрузки и её измерения: [f2277b5](https://github.com/wwwlo/GraphonEngine/commit/f2277b5190bf085fa5339503b78a84d6d0056a1f).
Ветка: feature/alife-world-simulation-20261209.

## Конфигурация и метод

| Параметр | Фактическое значение |
|---|---|
| CPU | AMD Ryzen 7 5800X, 8 cores / 16 logical processors |
| RAM | 68 621 217 792 bytes (63.91 GiB) |
| OS | Windows 10 Pro 10.0.19045 |
| Toolchain | cargo 1.95.0 (f2d3ce0bd 2026-03-21), rustc 1.95.0 (59807616e 2026-04-14), stable-x86_64-pc-windows-msvc |
| Build | Debug/test profile optimized + debuginfo, locked |
| Test | world::ai_perf_tests::ai_64_agents_budget_and_movement_smoke |
| Behavior MT | enabled, adaptive, force parallel disabled, 8 workers (reported by fixture) |
| Nav | asynchronous, 4 paths/frame |
| Run count | 1 warmup + 5 measured, one test process per run |
| Test ticks | 17 initial + 104 measured = 121; simulated dt=1/60 s |
| Percentiles | nearest rank over 104 individual play_bg_tick wall times, microseconds |
| Process measurement | Windows GetProcessTimes (kernel + user), GetProcessMemoryInfo (PeakWorkingSetSize, sampled PrivateUsage), 5 ms WaitForExit polling plus final sample when available |
| Baseline scope | Existing local AI only; A-Life runtime not yet implemented. No renderer/physics solver in timed play_bg_tick. Process CPU/RAM include test setup and teardown; no compilation included. |

A detached worktree at the exact audit commit was used; no user's checkout or branch was switched. A pre-existing build target cache was reused to avoid rebuilding unrelated dependencies. The only modified source in the baseline worktree is the AI test file. The raw original test failed before the load, reporting 65 graph instances instead of 64. Build succeeded (exit 0, 3m54s); smoke exit 101. The fix clears unrelated demo graph assignments from objects, cameras, lights and groups before creating 64 chase agents; it retains the existing graph-count, nav-budget and movement assertions. No engine runtime code was modified. A second build (exit 0, 1m24s) included the isolated fixture and tick instrumentation.

## Raw measured runs

Units: process wall and CPU in ms, memory in bytes; fixture wall in ms; tick times in µs. Run 0 is warmup, not included in the summaries. Each run executed exactly one test and returned exit 0.

| Run | Process wall | CPU | Peak WS | Sampled private | Memory samples | Fixture wall | p50 | p95 | p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 0 (warmup) | 177.54 | 125.00 | 24117248 | 15904768 | 11 | 64 | 200 | 216 | 320 |
| 1 | 164.16 | 93.75 | 24047616 | 15511552 | 12 | 62 | 195 | 208 | 232 |
| 2 | 164.80 | 62.50 | 24150016 | 15896576 | 12 | 61 | 200 | 216 | 226 |
| 3 | 150.43 | 93.75 | 23760896 | 15470592 | 11 | 60 | 201 | 216 | 239 |
| 4 | 152.73 | 93.75 | 23982080 | 15478784 | 11 | 60 | 201 | 215 | 239 |
| 5 | 150.21 | 93.75 | 23879680 | 15499264 | 10 | 61 | 199 | 216 | 228 |

All six runs: agents=64, budget=4, queue_after_16=0, moved_after_120=64, measured_ticks=104, queue_final=0, nav_async=true, behavior_mt=true, behavior_workers=8, parallel_jobs=0, serial_jobs=6656. The legacy column moved_after_120 retains its name for compatibility although the actual fixture uses 121 ticks; queue_after_16 is now sampled at the initial processing barrier, not after the last tick.

| Run | Behavior serial batch wall, ms (sum over 104 ticks) | Parallel batch wall, ms |
|---:|---:|---:|
| 0 | 18.325 | 0.000 |
| 1 | 17.873 | 0.000 |
| 2 | 18.319 | 0.000 |
| 3 | 18.457 | 0.000 |
| 4 | 18.385 | 0.000 |
| 5 | 18.539 | 0.000 |

## Summary (five measured runs)

| Metric | Median | Range |
|---|---:|---:|
| Whole process wall | 152.73 ms | 150.21–164.80 ms |
| Whole process CPU time | 93.75 ms | 62.50–93.75 ms |
| Peak working set | 22.87 MiB | 22.66–23.03 MiB |
| Sampled private bytes (peak sample) | 14.78 MiB | 14.75–15.16 MiB |
| Test fixture wall (includes setup) | 61 ms | 60–62 ms |
| Tick p50 | 0.200 ms | 0.195–0.201 ms |
| Tick p95 | 0.216 ms | 0.208–0.216 ms |
| Tick p99 | 0.232 ms | 0.226–0.239 ms |
| Serial batch wall (104 ticks) | 18.385 ms | 17.873–18.539 ms |
| Movement | 64/64 | 64/64 |
| Nav queue after initial processing / final | 0 / 0 | 0 / 0 |

Medians for tick percentiles are medians of the five per-run percentile values, not percentiles over concatenated samples. The test process CPU timer has coarse observed granularity (multiples of 31.25 ms here), so do not divide it into per-agent costs or infer a precise CPU utilisation ratio. Peak private memory is a sampled upper observed value, not an OS-recorded absolute peak. Whole-process wall includes process launch/termination and measurement overhead; compare fixture wall and tick latency independently.

## Findings and limitations

- 5/5 measured passes (plus 1/1 warmup). No pending nav queue, all 64 agents moved.
- Although Behavior MT was enabled with eight workers, this particular workload recorded **zero parallel jobs** and 6,656 serial jobs per 104 measured ticks. Therefore it establishes local serial/adaptive behavior cost, not a measured benefit from parallel execution. Asynchronous navigation can still run on its own workers.
- Separate controlled worker-eligible parallel/serial A/B is required at stage 5; do not infer multi-thread speedup from this test. No full workspace suite, release build, GPU smoke, frame FPS or A-Life stress benchmark was run; none is needed for this baseline.
- CPU and RAM include the full test process, including world construction and navmesh bake. Not equivalent to total game memory or the future persistent agent registry.
- This is a fixed 64-agent reference, not a prediction for 1,000 or 100,000 A-Life agents.

## Reproduction and artifacts

Build: `cargo test -p graphon_app --lib --locked --no-run --message-format=json`. Select the test executable from the successful compiler-artifact message for graphon_app, run from the project root:

```text
graphon_app-<hash>.exe ai_64_agents_budget_and_movement_smoke --nocapture --test-threads=1
```

Set GRAPHON_BEHAVIOR_MT=1, GRAPHON_BEHAVIOR_FORCE_PARALLEL=0 and leave GRAPHON_BEHAVIOR_THREADS unset (auto). Test emits artifacts/ai_64_agents_perf.csv; copy it after each run before overwriting. The Windows measurement runner saves per-run stdout/stderr, fixture CSV, measurements.json, build.jsonl and build.stderr.log; the original failed run is retained separately under original-failure. Raw logs remain on the authorized Windows PC in the baseline results directory. This document contains the raw numeric values and exact revision needed to compare later runs without uploading machine-specific absolute paths.

Stage 1 status: static audit and architecture contracts complete; measured CPU/RAM/tick baseline obtained. Stage 1 is closed. Separate parallel A/B and larger-scale A-Life measurements remain future implementation gates (stages 5 and 33).
