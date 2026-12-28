//! Небольшая фоновая очередь для owned CPU/IO-задач.
//!
//! Результат появляется только через [`BackgroundExecutor::drain_ready`]: применять
//! его должен поток-владелец состояния. Очередь ограничена, повторный ключ
//! дедуплицируется, latest-wins отменяет предыдущую работу и помечает её ответ
//! устаревшим. GPU-объекты и ссылки на `World` сюда не передаются.

use graphon_runtime_config::Key as RuntimeKey;
use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::JoinHandle;

pub type TaskId = u64;

/// Единый дефолт CPU-бюджета Behavior. Оставляет одно логическое ядро
/// владельцу World/render thread; override нужен для A/B тестов.
pub fn default_nav_worker_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| if n.get() >= 8 { 2 } else { 1 })
        .unwrap_or(1)
}

pub fn default_behavior_worker_count() -> usize {
    if let Some(count) = RuntimeKey::BehaviorThreads.integer() {
        return count as usize;
    }
    let nav = default_nav_worker_count();
    std::thread::available_parallelism()
        .map(|n| {
            // Один логический CPU оставляем owner/render thread, ещё nav
            // workers резервируются отдельно. Явный env/UI override может
            // сознательно выбрать oversubscription.
            n.get().saturating_sub(1 + nav).clamp(1, 8)
        })
        .unwrap_or(1)
}

type TaskResult = Result<Box<dyn Any + Send>, TaskError>;
type Work = Box<dyn FnOnce(CancelToken) -> Box<dyn Any + Send> + Send + 'static>;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct TaskKey {
    pub kind: &'static str,
    pub id: String,
    pub generation: u64,
}

impl TaskKey {
    pub fn new(kind: &'static str, id: impl Into<String>, generation: u64) -> Self {
        Self {
            kind,
            id: id.into(),
            generation,
        }
    }
}

#[derive(Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskError {
    Cancelled,
    Panic,
}

pub struct Completion {
    pub id: TaskId,
    pub key: TaskKey,
    pub result: TaskResult,
    current: bool,
}

impl Completion {
    /// false означает, что для этого ключа уже есть более новая задача.
    pub fn is_current(&self) -> bool {
        self.current
    }

    pub fn downcast<T: Any>(self) -> Result<T, TaskError> {
        self.result.map(|value| {
            *value
                .downcast::<T>()
                .expect("тип результата соответствует задаче")
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubmitError {
    AlreadyPending(TaskId),
    QueueFull,
    Shutdown,
}

struct Task {
    id: TaskId,
    key: TaskKey,
    cancel: CancelToken,
    work: Work,
    after_publish: Option<Box<dyn FnOnce() + Send>>,
}

#[derive(Default)]
struct QueueState {
    tasks: VecDeque<Task>,
    shutdown: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<QueueState>,
    wake: Condvar,
}

pub struct BackgroundExecutor {
    shared: Arc<Shared>,
    result_rx: mpsc::Receiver<(TaskId, TaskKey, TaskResult)>,
    latest: Mutex<HashMap<TaskKey, TaskId>>,
    active: Mutex<HashMap<TaskId, (TaskKey, CancelToken)>>,
    next_id: AtomicU64,
    capacity: usize,
    workers: Vec<JoinHandle<()>>,
}

impl BackgroundExecutor {
    pub fn new(worker_count: usize, capacity: usize) -> Self {
        let shared = Arc::new(Shared::default());
        let (result_tx, result_rx) = mpsc::channel();
        let mut workers = Vec::with_capacity(worker_count.max(1));
        for index in 0..worker_count.max(1) {
            let shared = Arc::clone(&shared);
            let result_tx = result_tx.clone();
            workers.push(
                std::thread::Builder::new()
                    .name(format!("graphon-bg-{index}"))
                    .spawn(move || worker_loop(shared, result_tx))
                    .expect("запуск фонового worker"),
            );
        }
        Self {
            shared,
            result_rx,
            latest: Mutex::new(HashMap::new()),
            active: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            capacity: capacity.max(1),
            workers,
        }
    }

    /// Одна задача на ключ: повтор возвращает id уже выполняемой работы.
    pub fn try_submit<F, T>(&self, key: TaskKey, work: F) -> Result<TaskId, SubmitError>
    where
        F: FnOnce(CancelToken) -> T + Send + 'static,
        T: Any + Send,
    {
        self.submit(key, work, false, None)
    }

    /// Заменить работу по ключу. Уже запущенная задача получает cancel token;
    /// её результат будет возвращён с `is_current() == false`.
    pub fn try_submit_latest<F, T>(&self, key: TaskKey, work: F) -> Result<TaskId, SubmitError>
    where
        F: FnOnce(CancelToken) -> T + Send + 'static,
        T: Any + Send,
    {
        self.submit(key, work, true, None)
    }

    /// Unlike waking from inside the task, this notification cannot race ahead
    /// of its result. Replaced queued tasks need no wakeup.
    pub fn try_submit_latest_notifying<F, T>(
        &self,
        key: TaskKey,
        work: F,
        after_publish: impl FnOnce() + Send + 'static,
    ) -> Result<TaskId, SubmitError>
    where
        F: FnOnce(CancelToken) -> T + Send + 'static,
        T: Any + Send,
    {
        self.submit(key, work, true, Some(Box::new(after_publish)))
    }

    fn submit<F, T>(
        &self,
        key: TaskKey,
        work: F,
        replace: bool,
        after_publish: Option<Box<dyn FnOnce() + Send>>,
    ) -> Result<TaskId, SubmitError>
    where
        F: FnOnce(CancelToken) -> T + Send + 'static,
        T: Any + Send,
    {
        let mut latest = self.latest.lock().unwrap();
        let mut active = self.active.lock().unwrap();
        let mut state = self.shared.state.lock().unwrap();
        if state.shutdown {
            return Err(SubmitError::Shutdown);
        }
        if !replace {
            if let Some(id) = latest.get(&key) {
                return Err(SubmitError::AlreadyPending(*id));
            }
        }
        let remaining = if replace {
            state.tasks.iter().filter(|task| task.key != key).count()
        } else {
            state.tasks.len()
        };
        if remaining >= self.capacity {
            return Err(SubmitError::QueueFull);
        }
        if replace {
            for (other_key, cancel) in active.values() {
                if *other_key == key {
                    cancel.cancel();
                }
            }
            let mut removed = Vec::new();
            state.tasks.retain(|task| {
                let keep = task.key != key;
                if !keep {
                    removed.push(task.id);
                }
                keep
            });
            for id in removed {
                active.remove(&id);
            }
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let cancel = CancelToken::default();
        latest.insert(key.clone(), id);
        active.insert(id, (key.clone(), cancel.clone()));
        state.tasks.push_back(Task {
            id,
            key,
            cancel: cancel.clone(),
            work: Box::new(move |cancel| Box::new(work(cancel))),
            after_publish,
        });
        self.shared.wake.notify_one();
        Ok(id)
    }

    pub fn cancel(&self, key: &TaskKey) -> bool {
        let active = self.active.lock().unwrap();
        let mut found = false;
        for (other_key, cancel) in active.values() {
            if other_key == key {
                cancel.cancel();
                found = true;
            }
        }
        found
    }

    /// Штатное завершение коротких файловых задач: выполнить уже принятую
    /// очередь до конца и дождаться worker'ов. Новые submit после этого
    /// возвращают `SubmitError::Shutdown`.
    pub fn shutdown(&mut self) {
        {
            let mut state = self.shared.state.lock().unwrap();
            state.shutdown = true;
            self.shared.wake.notify_all();
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }

    /// Забрать готовые ответы без ожидания. Актуальный ключ освобождается для
    /// следующей задачи; устаревший ответ не может снять блокировку нового id.
    pub fn drain_ready(&self) -> Vec<Completion> {
        let mut latest = self.latest.lock().unwrap();
        let mut active = self.active.lock().unwrap();
        let mut ready = Vec::new();
        for (id, key, result) in self.result_rx.try_iter() {
            active.remove(&id);
            let current = latest.get(&key) == Some(&id);
            if current {
                latest.remove(&key);
            }
            ready.push(Completion {
                id,
                key,
                result,
                current,
            });
        }
        ready
    }
}

impl BackgroundExecutor {
    /// UI-owned, read-only work can be disposed while a slow system call is still
    /// outstanding. Cancel queued/running jobs; workers own their data until the OS
    /// returns. Unlike ordinary Drop this deliberately does not join on the UI thread.
    pub fn cancel_and_detach(&mut self) {
        self.cancel_workers();
        self.workers.clear();
    }

    fn cancel_workers(&mut self) {
        for (_, cancel) in self.active.lock().unwrap().values() {
            cancel.cancel();
        }
        {
            let mut state = self.shared.state.lock().unwrap();
            state.shutdown = true;
            for task in &state.tasks {
                task.cancel.cancel();
            }
            state.tasks.clear();
            self.shared.wake.notify_all();
        }
    }
}

impl Drop for BackgroundExecutor {
    fn drop(&mut self) {
        self.cancel_workers();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn worker_loop(shared: Arc<Shared>, result_tx: mpsc::Sender<(TaskId, TaskKey, TaskResult)>) {
    loop {
        let task = {
            let mut state = shared.state.lock().unwrap();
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
        let result = if task.cancel.is_cancelled() {
            Err(TaskError::Cancelled)
        } else {
            let cancel = task.cancel.clone();
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (task.work)(cancel)))
                .map_err(|_| TaskError::Panic)
        };
        if result_tx.send((task.id, task.key.clone(), result)).is_err() {
            return;
        }
        if !task.cancel.is_cancelled() {
            if let Some(notify) = task.after_publish {
                notify();
            }
        }
    }
}

// ─── Синхронный batch поверх persistent workers ─────────────────────────
//
// Behavior scheduler использует этот пул иначе, чем BackgroundExecutor:
// кадр должен дождаться группы независимых графов, но сами графы считаются
// одновременно. Результаты возвращаются строго в порядке submission.

type BatchWork = Box<dyn FnOnce() + Send + 'static>;

#[derive(Default)]
struct BatchQueueState {
    // Shared FIFO is protected by the same mutex used for wake/sleep.
    // The balanced fast path needs just one lock and no atomic RMW.
    injector: VecDeque<BatchWork>,
    shutdown: bool,
    next_queue: usize,
    // Reused grouping buffers for skewed batches.
    steal_groups: Vec<VecDeque<BatchWork>>,
}

#[derive(Default)]
struct WorkerDeque {
    tasks: Mutex<VecDeque<BatchWork>>,
    queued: AtomicUsize,
}

/// Shared injector is the low-contention fast path for short/balanced batches.
/// Per-worker deques remain available for skewed batches. Counts are changed
/// while holding the relevant queue mutex, so no task can be claimed before
/// the count is published (or counted twice).
struct BatchShared {
    queues: Vec<WorkerDeque>,
    state: Mutex<BatchQueueState>,
    pending: AtomicUsize,
    prefer_stealing: AtomicBool,
    wake: Condvar,
}

impl BatchShared {
    fn new(worker_count: usize) -> Self {
        Self {
            queues: (0..worker_count).map(|_| WorkerDeque::default()).collect(),
            state: Mutex::new(BatchQueueState::default()),
            pending: AtomicUsize::new(0),
            prefer_stealing: AtomicBool::new(false),
            wake: Condvar::new(),
        }
    }

    fn pop_task(&self, worker: usize) -> Option<BatchWork> {
        // Same pop path as the original central chunk executor: one mutex
        // covers the FIFO and its condition variable. No atomic counters
        // needed for shared batches.
        if let Some(task) = self.state.lock().unwrap().injector.pop_front() {
            return Some(task);
        }
        let own = &self.queues[worker];
        if own.queued.load(Ordering::Acquire) != 0 {
            let mut queue = own.tasks.lock().unwrap();
            if let Some(task) = queue.pop_front() {
                own.queued.fetch_sub(1, Ordering::Release);
                self.pending.fetch_sub(1, Ordering::Release);
                return Some(task);
            }
        }
        // Owner: FIFO from front. Thief: LIFO from the victim's back.
        for offset in 1..self.queues.len() {
            let victim = &self.queues[(worker + offset) % self.queues.len()];
            if victim.queued.load(Ordering::Acquire) == 0 {
                continue;
            }
            let mut queue = victim.tasks.lock().unwrap();
            if let Some(task) = queue.pop_back() {
                victim.queued.fetch_sub(1, Ordering::Release);
                self.pending.fetch_sub(1, Ordering::Release);
                return Some(task);
            }
        }
        None
    }

    fn enqueue(&self, jobs: VecDeque<BatchWork>, use_stealing: bool) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.shutdown {
            return false;
        }
        if use_stealing {
            // Group chunks by target worker first: at most one lock per deque
            // instead of one mutex acquisition for every submitted chunk.
            let count = self.queues.len();
            let mut groups = std::mem::take(&mut state.steal_groups);
            while groups.len() < count {
                groups.push(VecDeque::new());
            }
            for job in jobs {
                groups[state.next_queue].push_back(job);
                state.next_queue = (state.next_queue + 1) % count;
            }
            for (queue, group) in self.queues.iter().zip(groups.iter_mut()) {
                if group.is_empty() {
                    continue;
                }
                let size = group.len();
                let mut tasks = queue.tasks.lock().unwrap();
                tasks.extend(group.drain(..));
                queue.queued.fetch_add(size, Ordering::Release);
                self.pending.fetch_add(size, Ordering::Release);
            }
            state.steal_groups = groups;
        } else {
            // Already holding state: append the entire batch without another
            // lock or per-chunk atomic bookkeeping.
            state.injector.extend(jobs);
        }
        self.wake.notify_all();
        true
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BatchError {
    Panic,
    Shutdown,
}

/// Auto selects the shared FIFO for low-cost/even work and enables stealing
/// after detecting a strongly skewed batch. Forced variants are useful for
/// repeatable A/B performance testing and diagnosing scheduler regressions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BatchScheduling {
    Auto,
    Shared,
    Steal,
}

// One completion per batch instead of an MPSC message per graph/chunk.
// A permit also completes when its queued task is discarded during shutdown.
struct BatchCompletion<T> {
    packets: Mutex<Vec<(usize, Vec<Result<T, BatchError>>, u128)>>,
    remaining: AtomicUsize,
    wake: Condvar,
}

struct BatchPermit<T> {
    done: Arc<BatchCompletion<T>>,
}

impl<T> Drop for BatchPermit<T> {
    fn drop(&mut self) {
        // Hold the predicate mutex while signalling to avoid a lost wakeup.
        let _packets = self.done.packets.lock().unwrap();
        if self.done.remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.done.wake.notify_one();
        }
    }
}

pub struct BatchExecutor {
    shared: Arc<BatchShared>,
    workers: Vec<JoinHandle<()>>,
    scheduling: BatchScheduling,
}

const BATCH_CHUNKS_PER_WORKER: usize = 4;
const BATCH_SHARED_CHUNKS_PER_WORKER: usize = 2;
const BATCH_SMALL_JOBS_PER_WORKER: usize = 64;
const BATCH_STEAL_MAX_CHUNK_JOBS: usize = 64;
const BATCH_IMBALANCE_MIN_NS: u128 = 250_000;

fn batch_chunk_size(job_count: usize, workers: usize) -> usize {
    let target_chunks = workers.saturating_mul(BATCH_CHUNKS_PER_WORKER).max(1);
    job_count.div_ceil(target_chunks).max(1)
}

fn batch_shared_chunk_size(job_count: usize, workers: usize) -> usize {
    // Large balanced batches benefit from more opportunities to rebalance
    // worker timings; shorter batches minimize synchronization overhead.
    let per_worker = if job_count > 8192 {
        BATCH_CHUNKS_PER_WORKER
    } else {
        BATCH_SHARED_CHUNKS_PER_WORKER
    };
    let target_chunks = workers.saturating_mul(per_worker).max(1);
    job_count.div_ceil(target_chunks).max(1)
}

impl BatchExecutor {
    pub fn new(worker_count: usize) -> Self {
        Self::with_scheduling(worker_count, BatchScheduling::Auto)
    }

    pub fn with_scheduling(worker_count: usize, scheduling: BatchScheduling) -> Self {
        let count = worker_count.max(1);
        let shared = Arc::new(BatchShared::new(count));
        let mut workers = Vec::with_capacity(count);
        for index in 0..count {
            let shared = Arc::clone(&shared);
            workers.push(
                std::thread::Builder::new()
                    .name(format!("graphon-behavior-{index}"))
                    .spawn(move || batch_worker_loop(shared, index))
                    .expect("запуск behavior worker"),
            );
        }
        Self {
            shared,
            workers,
            scheduling,
        }
    }

    pub fn worker_count(&self) -> usize {
        self.workers.len()
    }

    /// Execute owned jobs concurrently; the caller replays deferred writes in
    /// submission order regardless of the chunk's actual worker or queue.
    pub fn run_batch<T>(
        &self,
        mut jobs: Vec<Box<dyn FnOnce() -> T + Send + 'static>>,
    ) -> Vec<Result<T, BatchError>>
    where
        T: Send + 'static,
    {
        let mut output = Vec::new();
        self.run_jobs_into(&mut jobs, |job| job(), &mut output);
        output
    }

    /// Typed, contiguous graph storage and a reusable owner-owned result Vec.
    /// No heap-allocated FnOnce wrapper is needed for each graph. On return
    /// `jobs` keeps its capacity and `output` retains its high-water capacity.
    pub fn run_jobs_into<J, T, F>(
        &self,
        jobs: &mut Vec<J>,
        run: F,
        output: &mut Vec<Result<T, BatchError>>,
    ) where
        J: Send + 'static,
        T: Send + 'static,
        F: Fn(J) -> T + Send + Sync + 'static,
    {
        self.run_jobs_into_mode(jobs, run, output, false);
    }

    /// Use force_workers only when explicitly testing/benchmarking the
    /// worker path. Adaptive singleton batches otherwise execute inline.
    pub fn run_jobs_into_mode<J, T, F>(
        &self,
        jobs: &mut Vec<J>,
        run: F,
        output: &mut Vec<Result<T, BatchError>>,
        force_workers: bool,
    ) where
        J: Send + 'static,
        T: Send + 'static,
        F: Fn(J) -> T + Send + Sync + 'static,
    {
        output.clear();
        let count = jobs.len();
        if count == 0 {
            return;
        }
        if count == 1 && self.scheduling == BatchScheduling::Auto && !force_workers {
            for job in jobs.drain(..) {
                output.push(
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(job)))
                        .map_err(|_| BatchError::Panic),
                );
            }
            return;
        }
        let small_limit = self
            .worker_count()
            .saturating_mul(BATCH_SMALL_JOBS_PER_WORKER);
        let enough_work = count > small_limit;
        let use_stealing = match self.scheduling {
            BatchScheduling::Shared => false,
            BatchScheduling::Steal => true,
            BatchScheduling::Auto => {
                self.worker_count() > 1
                    && enough_work
                    && self.shared.prefer_stealing.load(Ordering::Relaxed)
            }
        };
        let chunk_size = if use_stealing {
            batch_chunk_size(count, self.worker_count()).min(BATCH_STEAL_MAX_CHUNK_JOBS)
        } else {
            batch_shared_chunk_size(count, self.worker_count())
        };
        let chunk_count = count.div_ceil(chunk_size);
        let measure = self.scheduling == BatchScheduling::Auto && enough_work;
        let done = Arc::new(BatchCompletion {
            packets: Mutex::new(Vec::with_capacity(chunk_count)),
            remaining: AtomicUsize::new(chunk_count),
            wake: Condvar::new(),
        });
        let run = Arc::new(run);
        let mut queued = VecDeque::with_capacity(chunk_count);
        let mut remaining = jobs.drain(..);
        let mut offset = 0;
        loop {
            let chunk: Vec<_> = remaining.by_ref().take(chunk_size).collect();
            if chunk.is_empty() {
                break;
            }
            let begin = offset;
            offset += chunk.len();
            let done = Arc::clone(&done);
            let permit = BatchPermit {
                done: Arc::clone(&done),
            };
            let run = Arc::clone(&run);
            queued.push_back(Box::new(move || {
                let _permit = permit;
                let started = measure.then(std::time::Instant::now);
                let mut completed = Vec::with_capacity(chunk.len());
                for job in chunk {
                    completed.push(
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(job)))
                            .map_err(|_| BatchError::Panic),
                    );
                }
                let ns = started.map_or(0, |time| time.elapsed().as_nanos());
                done.packets.lock().unwrap().push((begin, completed, ns));
            }) as BatchWork);
        }
        drop(remaining);
        if !self.shared.enqueue(queued, use_stealing) {
            output.extend((0..count).map(|_| Err(BatchError::Shutdown)));
            return;
        }
        let mut guard = done.packets.lock().unwrap();
        while done.remaining.load(Ordering::Acquire) != 0 {
            guard = done.wake.wait(guard).unwrap();
        }
        let packets = std::mem::take(&mut *guard);
        drop(guard);
        output.extend((0..count).map(|_| Err(BatchError::Shutdown)));
        let mut total_ns = 0u128;
        let mut max_ns = 0u128;
        for (begin, completed, ns) in packets {
            for (index, result) in completed.into_iter().enumerate() {
                output[begin + index] = result;
            }
            total_ns = total_ns.saturating_add(ns);
            max_ns = max_ns.max(ns);
        }
        if measure && chunk_count >= 4 {
            let strongly_skewed = max_ns > BATCH_IMBALANCE_MIN_NS
                && max_ns.saturating_mul(chunk_count as u128) > total_ns.saturating_mul(3);
            self.shared
                .prefer_stealing
                .store(strongly_skewed, Ordering::Relaxed);
        }
    }
}

impl Drop for BatchExecutor {
    fn drop(&mut self) {
        {
            let mut state = self.shared.state.lock().unwrap();
            state.shutdown = true;
            state.injector.clear();
            for queue in &self.shared.queues {
                queue.tasks.lock().unwrap().clear();
                queue.queued.store(0, Ordering::Release);
            }
            self.shared.pending.store(0, Ordering::Release);
            self.shared.wake.notify_all();
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn batch_worker_loop(shared: Arc<BatchShared>, index: usize) {
    loop {
        if let Some(task) = shared.pop_task(index) {
            task();
            continue;
        }
        // Submission holds state while publishing and notifying; the wait
        // predicate cannot miss a concurrent wake-up.
        let mut state = shared.state.lock().unwrap();
        while !state.shutdown
            && state.injector.is_empty()
            && shared.pending.load(Ordering::Acquire) == 0
        {
            state = shared.wake.wait(state).unwrap();
        }
        if state.shutdown {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_ready(executor: &BackgroundExecutor) -> Vec<Completion> {
        wait_ready_n(executor, 1)
    }

    fn wait_ready_n(executor: &BackgroundExecutor, count: usize) -> Vec<Completion> {
        let mut all = Vec::new();
        for _ in 0..1000 {
            all.extend(executor.drain_ready());
            if all.len() >= count {
                return all;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("фоновые задачи не завершились: {}/{}", all.len(), count);
    }

    #[test]
    fn duplicate_key_returns_pending_id() {
        let executor = BackgroundExecutor::new(1, 4);
        let key = TaskKey::new("test", "a", 1);
        let id = executor.try_submit(key.clone(), |_| 7u32).unwrap();
        assert_eq!(
            executor.try_submit(key, |_| 8u32),
            Err(SubmitError::AlreadyPending(id))
        );
        let ready = wait_ready(&executor);
        assert_eq!(ready.len(), 1);
        assert!(ready[0].is_current());
        assert_eq!(ready.into_iter().next().unwrap().downcast::<u32>(), Ok(7));
    }

    #[test]
    fn queue_is_bounded() {
        let executor = BackgroundExecutor::new(1, 1);
        let (release_tx, release_rx) = mpsc::channel();
        let (started_tx, started_rx) = mpsc::channel();
        executor
            .try_submit(TaskKey::new("test", "running", 0), move |_| {
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            })
            .unwrap();
        started_rx.recv().unwrap();
        executor
            .try_submit(TaskKey::new("test", "queued", 0), |_| ())
            .unwrap();
        assert_eq!(
            executor.try_submit(TaskKey::new("test", "overflow", 0), |_| ()),
            Err(SubmitError::QueueFull)
        );
        release_tx.send(()).unwrap();
        wait_ready(&executor);
    }

    #[test]
    fn latest_result_supersedes_running_task() {
        let executor = BackgroundExecutor::new(1, 2);
        let key = TaskKey::new("test", "asset", 3);
        let (started_tx, started_rx) = mpsc::channel();
        let old = executor
            .try_submit(key.clone(), move |cancel| {
                started_tx.send(()).unwrap();
                while !cancel.is_cancelled() {
                    std::thread::yield_now();
                }
                1u32
            })
            .unwrap();
        started_rx.recv().unwrap();
        let new = executor.try_submit_latest(key.clone(), |_| 2u32).unwrap();
        assert_ne!(old, new);
        let ready = wait_ready_n(&executor, 2);
        assert!(ready.iter().any(|c| c.id == old && !c.is_current()));
        assert!(ready.iter().any(|c| c.id == new && c.is_current()));
    }

    #[test]
    fn typed_forced_singleton_runs_on_worker() {
        let executor = BatchExecutor::new(2);
        let owner = std::thread::current().id();
        let mut jobs = vec![1usize];
        let mut output = Vec::new();
        executor.run_jobs_into_mode(
            &mut jobs,
            |_| std::thread::current().id(),
            &mut output,
            true,
        );
        assert_eq!(output.len(), 1);
        assert!(jobs.is_empty());
        assert_ne!(output[0], Ok(owner));
    }

    #[test]
    fn typed_batch_reuses_buffers_and_preserves_order() {
        let executor = BatchExecutor::new(4);
        let mut jobs = Vec::with_capacity(256);
        let mut output = Vec::with_capacity(256);
        let job_capacity = jobs.capacity();
        let result_capacity = output.capacity();
        for round in 0..10 {
            jobs.extend((0..197).map(|i| round * 197 + i));
            executor.run_jobs_into(&mut jobs, |index| index * 2, &mut output);
            assert!(jobs.is_empty());
            assert_eq!(jobs.capacity(), job_capacity);
            assert!(output.capacity() >= result_capacity);
            for (i, result) in output.iter().enumerate() {
                assert_eq!(*result, Ok((round * 197 + i) * 2));
            }
        }
    }

    #[test]
    fn typed_batch_isolates_panics_and_failed_chunks() {
        let executor = BatchExecutor::with_scheduling(4, BatchScheduling::Steal);
        let mut jobs: Vec<usize> = (0..1003).collect();
        let mut results = Vec::new();
        executor.run_jobs_into(
            &mut jobs,
            |i| {
                assert_ne!(i % 79, 0);
                i
            },
            &mut results,
        );
        assert_eq!(results.len(), 1003);
        assert!(jobs.is_empty());
        for (i, result) in results.into_iter().enumerate() {
            assert_eq!(
                result,
                if i % 79 == 0 {
                    Err(BatchError::Panic)
                } else {
                    Ok(i)
                }
            );
        }
    }

    #[test]
    fn batch_results_preserve_submission_order() {
        let executor = BatchExecutor::new(4);
        let jobs: Vec<Box<dyn FnOnce() -> usize + Send>> = (0usize..32)
            .map(|i| {
                Box::new(move || {
                    if i % 3 == 0 {
                        std::thread::yield_now();
                    }
                    i
                }) as Box<dyn FnOnce() -> usize + Send>
            })
            .collect();
        let result = executor.run_batch(jobs);
        assert_eq!(result.len(), 32);
        for (i, value) in result.into_iter().enumerate() {
            assert_eq!(value, Ok(i));
        }
    }

    #[test]
    fn batch_chunk_size_limits_queue_pressure() {
        assert_eq!(batch_chunk_size(1, 4), 1);
        assert_eq!(batch_chunk_size(16, 4), 1);
        assert_eq!(batch_chunk_size(1000, 4), 63);
        assert_eq!(batch_chunk_size(1000, 1), 250);
        assert_eq!(batch_chunk_size(1000, usize::MAX), 1);
    }

    #[test]
    fn batch_chunked_stress_preserves_order_and_isolates_panics() {
        let executor = BatchExecutor::new(4);
        let executed = Arc::new(
            (0..4099)
                .map(|_| std::sync::atomic::AtomicUsize::new(0))
                .collect::<Vec<_>>(),
        );
        let jobs: Vec<Box<dyn FnOnce() -> usize + Send>> = (0..4099)
            .map(|i| {
                let executed = Arc::clone(&executed);
                Box::new(move || {
                    executed[i].fetch_add(1, Ordering::Relaxed);
                    if i % 23 == 0 {
                        std::thread::yield_now();
                    }
                    assert_ne!(i % 257, 0, "intentional job panic");
                    i * 3
                }) as Box<dyn FnOnce() -> usize + Send>
            })
            .collect();
        let results = executor.run_batch(jobs);
        assert_eq!(results.len(), 4099);
        for (i, result) in results.into_iter().enumerate() {
            assert_eq!(executed[i].load(Ordering::Relaxed), 1);
            if i % 257 == 0 {
                assert_eq!(result, Err(BatchError::Panic));
            } else {
                assert_eq!(result, Ok(i * 3));
            }
        }
    }

    #[test]
    fn batch_workers_are_reused_across_frames() {
        let executor = BatchExecutor::new(3);
        assert!(executor.run_batch::<usize>(Vec::new()).is_empty());
        for frame in 0..24 {
            let jobs: Vec<Box<dyn FnOnce() -> usize + Send>> = (0..97)
                .map(|i| Box::new(move || frame * 97 + i) as Box<dyn FnOnce() -> usize + Send>)
                .collect();
            let results = executor.run_batch(jobs);
            assert_eq!(results.len(), 97);
            for (i, result) in results.into_iter().enumerate() {
                assert_eq!(result, Ok(frame * 97 + i));
            }
        }
    }

    #[test]
    fn batch_stealing_takes_opposite_end_of_busy_queue() {
        let shared = BatchShared::new(3);
        let (tx, rx) = mpsc::channel();
        {
            let mut victim = shared.queues[0].tasks.lock().unwrap();
            for index in 0..5 {
                let tx = tx.clone();
                victim.push_back(Box::new(move || tx.send(index).unwrap()));
                shared.queues[0].queued.fetch_add(1, Ordering::Release);
                shared.pending.fetch_add(1, Ordering::Release);
            }
        }
        // Worker 2 has no local work: it must steal from worker 0's back.
        shared.pop_task(2).expect("stolen chunk")();
        assert_eq!(rx.recv().unwrap(), 4);
        // Owner still pops from the front (FIFO).
        shared.pop_task(0).expect("own chunk")();
        assert_eq!(rx.recv().unwrap(), 0);
        assert_eq!(shared.pending.load(Ordering::Acquire), 3);
        for _ in 0..3 {
            shared.pop_task(1).expect("victim still has work")();
        }
        assert_eq!(shared.pending.load(Ordering::Acquire), 0);
        assert!(shared.pop_task(1).is_none());
    }

    #[test]
    fn batch_auto_singleton_executes_without_worker_wakeup() {
        let executor = BatchExecutor::new(4);
        let same_thread = std::thread::current().id();
        let jobs: Vec<Box<dyn FnOnce() -> std::thread::ThreadId + Send>> =
            vec![Box::new(|| std::thread::current().id())];
        assert_eq!(executor.run_batch(jobs), vec![Ok(same_thread)]);
        assert_eq!(executor.shared.pending.load(Ordering::Acquire), 0);
        let panics: Vec<Box<dyn FnOnce() -> usize + Send>> = vec![Box::new(|| panic!("expected"))];
        assert_eq!(executor.run_batch(panics), vec![Err(BatchError::Panic)]);
    }

    #[test]
    fn batch_stealing_grain_exposes_more_workers_for_large_batches() {
        let workers = 4;
        let size = batch_chunk_size(4096, workers).min(BATCH_STEAL_MAX_CHUNK_JOBS);
        assert_eq!(size, 64);
        assert_eq!(4096usize.div_ceil(size), 64);
        assert_eq!(
            batch_chunk_size(16, workers).min(BATCH_STEAL_MAX_CHUNK_JOBS),
            1
        );
    }

    #[test]
    fn batch_shared_chunk_size_halves_queue_pressure() {
        assert_eq!(batch_shared_chunk_size(1, 4), 1);
        assert_eq!(batch_shared_chunk_size(16, 4), 2);
        assert_eq!(batch_shared_chunk_size(1000, 4), 125);
        assert_eq!(batch_shared_chunk_size(1000, 1), 500);
        assert_eq!(batch_shared_chunk_size(16_384, 4), 1024);
    }

    #[test]
    fn batch_auto_balanced_uses_shared_queue() {
        let executor = BatchExecutor::new(4);
        for _ in 0..4 {
            let jobs: Vec<Box<dyn FnOnce() -> usize + Send>> = (0usize..256)
                .map(|i| Box::new(move || i) as Box<dyn FnOnce() -> usize + Send>)
                .collect();
            for (i, result) in executor.run_batch(jobs).into_iter().enumerate() {
                assert_eq!(result, Ok(i));
            }
        }
        assert!(!executor.shared.prefer_stealing.load(Ordering::Relaxed));
        assert_eq!(executor.shared.pending.load(Ordering::Acquire), 0);
        assert!(executor.shared.state.lock().unwrap().injector.is_empty());
    }

    #[test]
    fn batch_auto_detects_skew_then_returns_to_fast_path() {
        let executor = BatchExecutor::new(4);
        let jobs: Vec<Box<dyn FnOnce() -> usize + Send>> = (0usize..320)
            .map(|i| {
                Box::new(move || {
                    if i < 16 {
                        std::thread::sleep(std::time::Duration::from_millis(8));
                    }
                    i
                }) as Box<dyn FnOnce() -> usize + Send>
            })
            .collect();
        assert_eq!(executor.run_batch(jobs).len(), 320);
        assert!(executor.shared.prefer_stealing.load(Ordering::Relaxed));
        // The adaptive decision uses measured wall-clock chunk durations:
        // a single otherwise balanced batch can look skewed when the OS
        // preempts one worker. Require eventual recovery, not an exact
        // decision after a single scheduling sample.
        let mut returned_to_fast_path = false;
        for _ in 0..16 {
            let jobs: Vec<Box<dyn FnOnce() -> usize + Send>> = (0usize..320)
                .map(|i| Box::new(move || i) as Box<dyn FnOnce() -> usize + Send>)
                .collect();
            for (i, result) in executor.run_batch(jobs).into_iter().enumerate() {
                assert_eq!(result, Ok(i));
            }
            if !executor.shared.prefer_stealing.load(Ordering::Relaxed) {
                returned_to_fast_path = true;
                break;
            }
        }
        assert!(
            returned_to_fast_path,
            "balanced batches should restore the shared fast path"
        );
    }

    #[test]
    fn batch_forced_modes_preserve_order_and_panic_isolation() {
        for mode in [BatchScheduling::Shared, BatchScheduling::Steal] {
            let executor = BatchExecutor::with_scheduling(4, mode);
            let tasks: Vec<Box<dyn FnOnce() -> usize + Send>> = (0usize..1025)
                .map(|i| {
                    Box::new(move || {
                        if i % 101 == 0 {
                            panic!("intentional graph failure");
                        }
                        i
                    }) as Box<dyn FnOnce() -> usize + Send>
                })
                .collect();
            for (i, result) in executor.run_batch(tasks).into_iter().enumerate() {
                assert_eq!(
                    result,
                    if i % 101 == 0 {
                        Err(BatchError::Panic)
                    } else {
                        Ok(i)
                    }
                );
            }
        }
    }

    #[test]
    fn batch_stealing_handles_skewed_load_without_duplicate_execution() {
        let executor = BatchExecutor::new(4);
        let counts = Arc::new((0..8193).map(|_| AtomicUsize::new(0)).collect::<Vec<_>>());
        let tasks: Vec<Box<dyn FnOnce() -> usize + Send>> = (0..8193)
            .map(|i| {
                let counts = Arc::clone(&counts);
                Box::new(move || {
                    counts[i].fetch_add(1, Ordering::Relaxed);
                    // Deliberately skew some chunks.
                    if i % 101 == 0 {
                        std::thread::sleep(std::time::Duration::from_micros(20));
                    }
                    i
                }) as Box<dyn FnOnce() -> usize + Send>
            })
            .collect();
        let results = executor.run_batch(tasks);
        for (i, result) in results.into_iter().enumerate() {
            assert_eq!(result, Ok(i));
            assert_eq!(counts[i].load(Ordering::Relaxed), 1);
        }
    }

    #[test]
    fn batch_stealing_concurrent_submitters_remain_isolated() {
        let executor = Arc::new(BatchExecutor::new(4));
        std::thread::scope(|scope| {
            for client in 0..4 {
                let executor = Arc::clone(&executor);
                scope.spawn(move || {
                    for round in 0..12 {
                        let jobs: Vec<Box<dyn FnOnce() -> usize + Send>> = (0..47)
                            .map(|i| {
                                Box::new(move || client * 100_000 + round * 100 + i)
                                    as Box<dyn FnOnce() -> usize + Send>
                            })
                            .collect();
                        for (i, result) in executor.run_batch(jobs).into_iter().enumerate() {
                            assert_eq!(result, Ok(client * 100_000 + round * 100 + i));
                        }
                    }
                });
            }
        });
    }

    #[test]
    fn drop_finishes_running_work() {
        let executor = BackgroundExecutor::new(1, 1);
        let done = Arc::new(AtomicBool::new(false));
        let done_worker = Arc::clone(&done);
        let (started_tx, started_rx) = mpsc::channel();
        executor
            .try_submit(TaskKey::new("test", "write", 0), move |_| {
                started_tx.send(()).unwrap();
                done_worker.store(true, Ordering::Release);
            })
            .unwrap();
        started_rx.recv().unwrap();
        drop(executor);
        assert!(done.load(Ordering::Acquire));
    }
}
