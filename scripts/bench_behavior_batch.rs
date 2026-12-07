//! Standalone (std-only) A/B microbenchmark for Behavior batch dispatch.
//! Compile with: rustc --edition=2021 -O scripts/bench_behavior_batch.rs -o batch-bench
//! Run: batch-bench old|chunk|shared|auto|steal|typed [jobs] [workers] [work] [samples] [uniform|skewed]
//!
//! Measures run_batch wall-time only (job construction is outside the timer).
//! Results are microbenchmark diagnostics, not representative frame-time wins.

#[path = "../crates/graphon_app/src/background.rs"]
mod background;

use background::{BatchExecutor, BatchScheduling};
use std::collections::VecDeque;
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

type Job = Box<dyn FnOnce() -> u64 + Send + 'static>;
type LegacyTask = Box<dyn FnOnce() + Send + 'static>;

#[derive(Default)]
struct LegacyQueue {
    tasks: VecDeque<LegacyTask>,
    shutdown: bool,
}

#[derive(Default)]
struct LegacyShared {
    queue: Mutex<LegacyQueue>,
    wake: Condvar,
}

struct LegacyExecutor {
    shared: Arc<LegacyShared>,
    workers: Vec<JoinHandle<()>>,
}

impl LegacyExecutor {
    fn new(worker_count: usize) -> Self {
        let shared = Arc::new(LegacyShared::default());
        let workers = (0..worker_count.max(1))
            .map(|_| {
                let shared = Arc::clone(&shared);
                thread::spawn(move || loop {
                    let task = {
                        let mut state = shared.queue.lock().unwrap();
                        loop {
                            if let Some(task) = state.tasks.pop_front() {
                                break task;
                            }
                            if state.shutdown {
                                return;
                            }
                            state = shared.wake.wait(state).unwrap();
                        }
                    };
                    task();
                })
            })
            .collect();
        Self { shared, workers }
    }

    // Mirrors the former BatchExecutor: one queue entry and one channel
    // message per graph, with results reassembled by submission index.
    fn run_batch(&self, jobs: Vec<Job>) -> Vec<Result<u64, ()>> {
        let count = jobs.len();
        if count == 0 {
            return Vec::new();
        }
        let (tx, rx) = mpsc::channel::<(usize, Result<u64, ()>)>();
        {
            let mut queue = self.shared.queue.lock().unwrap();
            for (index, job) in jobs.into_iter().enumerate() {
                let tx = tx.clone();
                queue.tasks.push_back(Box::new(move || {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
                        .map_err(|_| ());
                    let _ = tx.send((index, result));
                }));
            }
            self.shared.wake.notify_all();
        }
        drop(tx);
        let mut ordered: Vec<Option<Result<u64, ()>>> =
            std::iter::repeat_with(|| None).take(count).collect();
        for _ in 0..count {
            let (index, result) = rx.recv().unwrap();
            ordered[index] = Some(result);
        }
        ordered.into_iter().map(Option::unwrap).collect()
    }
    // Previous BatchExecutor implementation: global chunk FIFO, no stealing.
    fn run_chunk_batch(&self, jobs: Vec<Job>, workers: usize) -> Vec<Result<u64, ()>> {
        let count = jobs.len();
        if count == 0 {
            return Vec::new();
        }
        let target_chunks = workers.saturating_mul(4).max(1);
        let chunk_size = count.div_ceil(target_chunks).max(1);
        let chunk_count = count.div_ceil(chunk_size);
        let (tx, rx) = mpsc::channel::<Vec<(usize, Result<u64, ()>)>>();
        let mut queued = VecDeque::with_capacity(chunk_count);
        let mut remaining = jobs.into_iter().enumerate();
        loop {
            let chunk: Vec<_> = remaining.by_ref().take(chunk_size).collect();
            if chunk.is_empty() {
                break;
            }
            let tx = tx.clone();
            queued.push_back(Box::new(move || {
                let mut completed = Vec::with_capacity(chunk.len());
                for (index, job) in chunk {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
                        .map_err(|_| ());
                    completed.push((index, result));
                }
                let _ = tx.send(completed);
            }) as LegacyTask);
        }
        drop(tx);
        {
            let mut queue = self.shared.queue.lock().unwrap();
            queue.tasks.extend(queued);
            self.shared.wake.notify_all();
        }
        let mut ordered: Vec<Option<Result<u64, ()>>> =
            std::iter::repeat_with(|| None).take(count).collect();
        for _ in 0..chunk_count {
            for (index, result) in rx.recv().unwrap() {
                ordered[index] = Some(result);
            }
        }
        ordered.into_iter().map(Option::unwrap).collect()
    }
}

impl Drop for LegacyExecutor {
    fn drop(&mut self) {
        {
            let mut state = self.shared.queue.lock().unwrap();
            state.shutdown = true;
            self.shared.wake.notify_all();
        }
        for worker in self.workers.drain(..) {
            worker.join().unwrap();
        }
    }
}

fn jobs(count: usize, work: usize, skewed: bool) -> Vec<Job> {
    (0..count)
        .map(|i| {
            Box::new(move || {
                let mut value = (i as u64).wrapping_add(1);
                // A contiguous hot range models uneven graph costs.
                let steps = if skewed && i < count / 16 {
                    work.saturating_mul(64)
                } else {
                    work
                };
                for _ in 0..steps {
                    value = value
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                }
                std::hint::black_box(value)
            }) as Job
        })
        .collect()
}

fn work_index(i: usize, count: usize, work: usize, skewed: bool) -> u64 {
    let mut value = (i as u64).wrapping_add(1);
    let steps = if skewed && i < count / 16 {
        work.saturating_mul(64)
    } else {
        work
    };
    for _ in 0..steps {
        value = value
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
    }
    std::hint::black_box(value)
}

fn run_typed(count: usize, workers: usize, work: usize, samples: usize, skewed: bool) {
    let executor = BatchExecutor::with_scheduling(workers, BatchScheduling::Auto);
    let mut jobs = Vec::with_capacity(count);
    let mut output = Vec::with_capacity(count);
    let mut timings = Vec::with_capacity(samples);
    let mut checksum = 0u64;
    for iteration in 0..(samples + 3) {
        jobs.extend(0..count);
        let started = Instant::now();
        executor.run_jobs_into(&mut jobs, move |i| work_index(i, count, work, skewed), &mut output);
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        assert!(jobs.is_empty());
        assert_eq!(output.len(), count);
        checksum = output
            .iter()
            .map(|r| *r.as_ref().expect("typed job failed"))
            .fold(0u64, u64::wrapping_add);
        if iteration >= 3 {
            timings.push(ms);
        }
    }
    timings.sort_by(f64::total_cmp);
    let p50 = timings[timings.len() / 2];
    let p95 = timings[(samples * 95).div_ceil(100) - 1];
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let mem = |key: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .map(str::trim)
            .unwrap_or("unavailable")
            .to_owned()
    };
    let workload = if skewed { "skewed" } else { "uniform" };
    println!(
        "mode=typed workload={workload} jobs={count} workers={workers} work={work} samples={samples} p50_ms={p50:.4} p95_ms={p95:.4} VmRSS={} VmHWM={} checksum={checksum}",
        mem("VmRSS:"),
        mem("VmHWM:")
    );
}

fn run(mode: &str, count: usize, workers: usize, work: usize, samples: usize, skewed: bool) {
    if mode == "typed" {
        return run_typed(count, workers, work, samples, skewed);
    }
    let legacy = (mode == "old" || mode == "chunk").then(|| LegacyExecutor::new(workers));
    let executor = match mode {
        "auto" => Some(BatchExecutor::with_scheduling(workers, BatchScheduling::Auto)),
        "shared" => Some(BatchExecutor::with_scheduling(workers, BatchScheduling::Shared)),
        "steal" => Some(BatchExecutor::with_scheduling(workers, BatchScheduling::Steal)),
        _ => None,
    };
    assert!(legacy.is_some() || executor.is_some(), "mode must be old, chunk, shared, auto or steal");
    let mut timings = Vec::with_capacity(samples);
    let mut checksum = 0u64;
    for iteration in 0..(samples + 3) {
        let tasks = jobs(count, work, skewed);
        let started = Instant::now();
        let results: Vec<_> = match mode {
            "old" => legacy.as_ref().unwrap().run_batch(tasks),
            "chunk" => legacy.as_ref().unwrap().run_chunk_batch(tasks, workers),
            "shared" | "auto" | "steal" => executor
                .as_ref()
                .unwrap()
                .run_batch(tasks)
                .into_iter()
                .map(|result| result.map_err(|_| ()))
                .collect(),
            _ => unreachable!(),
        };
        let duration = started.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(results.len(), count);
        checksum = results
            .into_iter()
            .map(Result::unwrap)
            .fold(0u64, |sum, value| sum.wrapping_add(value));
        if iteration >= 3 {
            timings.push(duration);
        }
    }
    timings.sort_by(f64::total_cmp);
    let p50 = timings[timings.len() / 2];
    let p95 = timings[(samples * 95).div_ceil(100) - 1];
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let mem = |key: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .map(str::trim)
            .unwrap_or("unavailable")
            .to_owned()
    };
    let workload = if skewed { "skewed" } else { "uniform" };
    println!(
        "mode={mode} workload={workload} jobs={count} workers={workers} work={work} samples={samples} p50_ms={p50:.4} p95_ms={p95:.4} VmRSS={} VmHWM={} checksum={checksum}",
        mem("VmRSS:"),
        mem("VmHWM:")
    );
}

/// Paired A/B: execute both schedulers in the same process, alternating the
/// order each iteration to reduce thermal / runner-interference drift.
/// Per-mode job construction is outside the measured interval.
fn run_paired(count: usize, workers: usize, work: usize, samples: usize, skewed: bool) {
    let chunk = LegacyExecutor::new(workers);
    let auto = BatchExecutor::with_scheduling(workers, BatchScheduling::Auto);
    let steal = BatchExecutor::with_scheduling(workers, BatchScheduling::Steal);
    let mut timings: [Vec<f64>; 3] = std::array::from_fn(|_| Vec::with_capacity(samples));
    let mut expected = None;
    for iteration in 0..(samples + 5) {
        let start_mode = iteration % 3;
        for offset in 0..3 {
            let mode = (start_mode + offset) % 3;
            let tasks = jobs(count, work, skewed);
            let started = Instant::now();
            let results: Vec<_> = match mode {
                0 => chunk.run_chunk_batch(tasks, workers),
                1 => auto
                    .run_batch(tasks)
                    .into_iter()
                    .map(|result| result.map_err(|_| ()))
                    .collect(),
                _ => steal
                    .run_batch(tasks)
                    .into_iter()
                    .map(|result| result.map_err(|_| ()))
                    .collect(),
            };
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            let checksum = results
                .into_iter()
                .map(Result::unwrap)
                .fold(0u64, |sum, value| sum.wrapping_add(value));
            if let Some(expected) = expected {
                assert_eq!(checksum, expected, "different scheduler result");
            } else {
                expected = Some(checksum);
            }
            if iteration >= 5 {
                timings[mode].push(ms);
            }
        }
    }
    for (mode, mut times) in ["chunk", "auto", "steal"].into_iter().zip(timings) {
        times.sort_by(f64::total_cmp);
        let p50 = times[times.len() / 2];
        let p95 = times[(samples * 95).div_ceil(100) - 1];
        let workload = if skewed { "skewed" } else { "uniform" };
        println!(
            "paired_mode={mode} workload={workload} jobs={count} workers={workers} work={work} samples={samples} p50_ms={p50:.4} p95_ms={p95:.4} checksum={}",
            expected.unwrap_or(0)
        );
    }
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let parse = |idx: usize, fallback: usize| {
        args.get(idx)
            .map(|x| x.parse::<usize>().expect("expected positive integer"))
            .unwrap_or(fallback)
            .max(1)
    };
    if args.get(1).map(String::as_str) == Some("paired") {
        run_paired(
            parse(2, 4096),
            parse(3, 4),
            parse(4, 16),
            parse(5, 25),
            args.get(6).map(String::as_str) == Some("skewed"),
        );
    } else {
        run(
            args.get(1).map(String::as_str).unwrap_or("chunk"),
            parse(2, 4096),
            parse(3, 4),
            parse(4, 16),
            parse(5, 25),
            args.get(6).map(String::as_str) == Some("skewed"),
        );
    }
}
