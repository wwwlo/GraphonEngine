//! Бенчмарк-пайплайн физики (В2-12): три сцены (стопка ящиков,
//! пирамида рэгдоллов, паркур персонажа) × (1 поток | N потоков),
//! метрики ms/шаг (медиана серий + p95) и разбивка по фазам шага.
//!
//! usage:
//!   bench                  — прогон и печать таблицы
//!   bench --json           — машиночитаемый вывод
//!   bench --save-baseline  — обновить crates/graphon_jolt/benches/baseline.json
//!                            (ключ scene/threads/host) + append history.jsonl
//!   bench --check          — сравнить с базлайном; +25% к медиане → exit 1
//!   bench --stress         — дополнительно 6 stress-сцен (может быть долго)
//!
//! Абсолютные допуски — только внутри одной машины (dev-профиль opt-level 1
//! для своего кода; уровень цифр зависит от железа). Кросс-машинные
//! инварианты — относительные тесты (MT vs single) в lib-тестах ядра.

use graphon_jolt::baseline::{self, BaselineEntry};
use graphon_jolt::scenes;
use graphon_jolt::{PhysicsSystem, StepStats};

/// Прогрев до замера (шаги).
const WARMUP: usize = 60;
/// Замеряемых шагов в серии.
const MEASURE: usize = 300;
/// Число серий (медиана по сериям — устойчивость к шуму машины).
const SERIES: usize = 3;
/// Допуск регресс-гейта при --check (доля).
const TOLERANCE: f64 = 0.25;

const DT: f32 = scenes::DT;

/// Результат замера одной сцены в одном режиме потоков.
struct Measurement {
    entry: BaselineEntry,
    /// Средние фазы/счётчики по всем замеренным шагам.
    avg: StepStats,
    bodies: usize,
}

/// Каркас замера: прогрев, серии; медиана и p95 — по покадровому
/// wall-time тика (включая запросные вызовы сцены, напр. ход капсулы
/// в parkour), фазы step — справочные средние.
fn measure_scene(
    name: &str,
    threads: usize,
    bodies: usize,
    mut step_one: impl FnMut() -> StepStats,
) -> Measurement {
    for _ in 0..WARMUP {
        step_one();
    }
    // Медиана/p95 — по покадровому wall-time тика (для parkour тик —
    // drive+step: мир статичен, шаг frozen-путём, стоимость — в запросах
    // капсулы). Фазы step — справочно (средние за замер).
    let mut times: Vec<f64> = Vec::new();
    let mut acc = StepStats::default();
    let mut n = 0u64;
    for _ in 0..SERIES {
        for _ in 0..MEASURE {
            let t0 = std::time::Instant::now();
            let s = step_one();
            times.push(t0.elapsed().as_secs_f64() * 1000.0);
            acc.add_assign(&s);
            n += 1;
        }
    }
    times.sort_by(|a, b| a.total_cmp(b));
    let median_ms = times[times.len() / 2];
    let p95_ms = times[((times.len() as f64 * 0.95) as usize).min(times.len() - 1)];
    acc.scale(1.0 / n as f64);
    Measurement {
        entry: BaselineEntry {
            host: baseline::host_name(),
            commit: baseline::git_commit(),
            date: baseline::today(),
            scene: name.to_string(),
            threads,
            median_ms,
            p95_ms,
            method: "bench".to_string(),
        },
        avg: acc,
        bodies,
    }
}

fn set_threads(sys: &mut PhysicsSystem, threads: usize) {
    if threads > 1 {
        sys.set_threads(threads);
    }
}

fn bench_box_stack(threads: usize) -> Measurement {
    let mut sys = scenes::box_stack(8, 7);
    set_threads(&mut sys, threads);
    let bodies = sys.body_count() as usize;
    measure_scene("box_stack", threads, bodies, move || sys.step_profile(DT))
}

fn bench_ragdoll(threads: usize) -> Measurement {
    let mut sys = scenes::ragdoll_row(6);
    set_threads(&mut sys, threads);
    let bodies = sys.body_count() as usize;
    measure_scene("ragdoll_row", threads, bodies, move || sys.step_profile(DT))
}

fn bench_parkour(threads: usize) -> Measurement {
    let mut track = scenes::parkour_track();
    set_threads(&mut track.sys, threads);
    let bodies = track.sys.body_count() as usize;
    let mut pos = track.character_start;
    let mut step = 0usize;
    measure_scene("parkour", threads, bodies, move || {
        let (delta, _) = track.drive(pos, step);
        pos += delta;
        step += 1;
        track.sys.step_profile(DT)
    })
}

/// Дополнительные stress-сцены не включаются в обычный --check:
/// у них отдельные baseline и большие бюджеты CPU.
fn bench_world(name: &str, threads: usize, mut sys: PhysicsSystem) -> Measurement {
    set_threads(&mut sys, threads);
    let bodies = sys.body_count() as usize;
    measure_scene(name, threads, bodies, move || sys.step_profile(DT))
}

fn bench_character_crowd(threads: usize) -> Measurement {
    let mut crowd = scenes::character_crowd(64);
    set_threads(&mut crowd.sys, threads);
    let bodies = crowd.count();
    let mut frame = 0u32;
    measure_scene("character_crowd", threads, bodies, move || {
        let result = crowd.tick(frame);
        frame += 1;
        result
    })
}

fn print_table(m: &Measurement) {
    let a = &m.avg;
    println!(
        "{:<16} thr={:<2} bodies={:<4} median={:>7.3} ms  p95={:>7.3} ms  \
         active={:<4} pairs={:<5} manif={:<5} pts={:<6} islands={:<4} \
         [solve {:.0}% | narrow {:.0}% | broad {:.0}%]",
        m.entry.scene,
        m.entry.threads,
        m.bodies,
        m.entry.median_ms,
        m.entry.p95_ms,
        a.active_bodies,
        a.pairs,
        a.manifolds,
        a.contact_points,
        a.islands,
        100.0 * a.solve_velocity_us / a.total_us.max(1e-9),
        100.0 * a.narrow_us / a.total_us.max(1e-9),
        100.0 * a.broad_us / a.total_us.max(1e-9),
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let json = args.iter().any(|a| a == "--json");
    let save = args.iter().any(|a| a == "--save-baseline");
    let check = args.iter().any(|a| a == "--check");
    let stress = args.iter().any(|a| a == "--stress");
    let threads_max = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(8);
    let modes: Vec<usize> = if threads_max <= 1 {
        vec![1]
    } else {
        vec![1, threads_max]
    };

    let mut measured = Vec::new();
    for &threads in &modes {
        measured.push(bench_box_stack(threads));
        measured.push(bench_ragdoll(threads));
        measured.push(bench_parkour(threads));
        if stress {
            measured.push(bench_world("hull_stress", threads, scenes::hull_stress(64)));
            measured.push(bench_world(
                "compound_stress",
                threads,
                scenes::compound_stress(64),
            ));
            measured.push(bench_world(
                "dynamic_mesh_stress",
                threads,
                scenes::dynamic_mesh_stress(16),
            ));
            measured.push(bench_world("joint_chain", threads, scenes::joint_chain(64)));
            measured.push(bench_world("ragdoll_64", threads, scenes::ragdoll_64()));
            measured.push(bench_character_crowd(threads));
        }
    }

    if json {
        for m in &measured {
            println!("{}", baseline::entry_jsonl(&m.entry));
        }
    } else {
        for m in &measured {
            print_table(m);
        }
    }

    let baseline_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("benches/baseline.json");

    if save {
        let mut entries = baseline::load(&baseline_path).unwrap_or_else(|e| {
            eprintln!("базлайн не прочитан ({e}) — начинаем с пустого");
            Vec::new()
        });
        for m in &measured {
            baseline::upsert(&mut entries, m.entry.clone());
        }
        match baseline::store(&baseline_path, &entries) {
            Ok(()) => eprintln!("базлайн сохранён: {}", baseline_path.display()),
            Err(e) => eprintln!("базлайн НЕ сохранён: {e}"),
        }
        let history = std::path::Path::new("artifacts/perf/history.jsonl");
        if let Some(dir) = history.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(history)
        {
            use std::io::Write;
            for m in &measured {
                let _ = writeln!(f, "{}", baseline::entry_jsonl(&m.entry));
            }
        }
    }

    if check {
        let entries = match baseline::load(&baseline_path) {
            Ok(e) => e,
            Err(err) => {
                eprintln!("базлайн не прочитан: {err}");
                std::process::exit(2);
            }
        };
        let missing: Vec<String> = measured
            .iter()
            .map(|m| &m.entry)
            .filter(|m| {
                !entries
                    .iter()
                    .any(|b| b.scene == m.scene && b.threads == m.threads && b.host == m.host)
            })
            .map(|m| format!("{} (threads={})", m.scene, m.threads))
            .collect();
        for m in &missing {
            eprintln!(
                "нет базовой записи для host `{}`: {m} — прогоните --save-baseline",
                baseline::host_name()
            );
        }
        let bad = baseline::violations(&entries, measured.iter().map(|m| &m.entry), TOLERANCE);
        for v in &bad {
            eprintln!("РЕГРЕСС: {v}");
        }
        if !bad.is_empty() {
            std::process::exit(1);
        }
        println!("check: OK (допуск +{:.0}%)", TOLERANCE * 100.0);
    }
}
