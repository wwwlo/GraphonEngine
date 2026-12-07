//! Небольшая фоновая очередь для owned CPU/IO-задач.
//!
//! Результат появляется только через [`BackgroundExecutor::drain_ready`]: применять
//! его должен поток-владелец состояния. Очередь ограничена, повторный ключ
//! дедуплицируется, latest-wins отменяет предыдущую работу и помечает её ответ
//! устаревшим. GPU-объекты и ссылки на `World` сюда не передаются.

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
    if let Ok(value) = std::env::var("GRAPHON_BEHAVIOR_THREADS") {
        if let Ok(count) = value.parse::<usize>() {
            return count.clamp(1, 32);
        }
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
        self.submit(key, work, false)
    }

    /// Заменить работу по ключу. Уже запущенная задача получает cancel token;
    /// её результат будет возвращён с `is_current() == false`.
    pub fn try_submit_latest<F, T>(&self, key: TaskKey, work: F) -> Result<TaskId, SubmitError>
    where
        F: FnOnce(CancelToken) -> T + Send + 'static,
        T: Any + Send,
    {
        self.submit(key, work, true)
    }

    fn submit<F, T>(&self, key: TaskKey, work: F, replace: bool) -> Result<TaskId, SubmitError>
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

impl Drop for BackgroundExecutor {
    fn drop(&mut self) {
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
    shutdown: bool,
    next_queue: usize,
}

/// Persistent work-stealing pool: every worker owns a FIFO deque and idle
/// workers steal from the opposite end of another worker's deque. Only the
/// short deque operations are locked; a chunk executes without holding locks.
struct BatchShared {
    queues: Vec<Mutex<VecDeque<BatchWork>>>,
    state: Mutex<BatchQueueState>,
    pending: AtomicUsize,
    wake: Condvar,
}

impl BatchShared {
    fn new(worker_count: usize) -> Self {
        Self {
            queues: (0..worker_count)
                .map(|_| Mutex::new(VecDeque::new()))
                .collect(),
            state: Mutex::new(BatchQueueState::default()),
            pending: AtomicUsize::new(0),
            wake: Condvar::new(),
        }
    }

    /// The local owner pops from the front; thieves pop from the back.
    /// Each chunk is removed atomically from exactly one deque.
    fn pop_task(&self, worker: usize) -> Option<BatchWork> {
        {
            let mut queue = self.queues[worker].lock().unwrap();
            if let Some(task) = queue.pop_front() {
                self.pending.fetch_sub(1, Ordering::AcqRel);
                return Some(task);
            }
        }
        // Rotate the victim scan by worker ID to avoid identical first victims.
        for offset in 1..self.queues.len() {
            let victim = (worker + offset) % self.queues.len();
            let mut queue = self.queues[victim].lock().unwrap();
            if let Some(task) = queue.pop_back() {
                self.pending.fetch_sub(1, Ordering::AcqRel);
                return Some(task);
            }
        }
        None
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BatchError {
    Panic,
    Shutdown,
}

pub struct BatchExecutor {
    shared: Arc<BatchShared>,
    workers: Vec<JoinHandle<()>>,
}

// Oversubscribe the work queue (not the OS threads) to mitigate stragglers
// without per-graph mutex acquisitions or channel sends.
const BATCH_CHUNKS_PER_WORKER: usize = 4;

fn batch_chunk_size(job_count: usize, workers: usize) -> usize {
    let target_chunks = workers.saturating_mul(BATCH_CHUNKS_PER_WORKER).max(1);
    job_count.div_ceil(target_chunks).max(1)
}

impl BatchExecutor {
    pub fn new(worker_count: usize) -> Self {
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
        Self { shared, workers }
    }

    pub fn worker_count(&self) -> usize {
        self.workers.len()
    }

    /// Исполнить независимые owned-задачи параллельно и вернуть результаты
    /// в исходном порядке. Main thread ждёт только эту текущую batch-группу;
    /// потоки переиспользуются между кадрами.
    pub fn run_batch<T>(
        &self,
        jobs: Vec<Box<dyn FnOnce() -> T + Send + 'static>>,
    ) -> Vec<Result<T, BatchError>>
    where
        T: Send + 'static,
    {
        if jobs.is_empty() {
            return Vec::new();
        }

        // Divide a batch into more chunks than workers so that the persistent
        // pool can dynamically balance uneven graph costs. The shared queue is
        // locked once per chunk, not once per graph, and results cross the
        // channel once per chunk. A panic affects only its own graph.
        let count = jobs.len();
        let chunk_size = batch_chunk_size(count, self.worker_count());
        let chunk_count = count.div_ceil(chunk_size);
        let (tx, rx) = mpsc::channel::<Vec<(usize, Result<T, BatchError>)>>();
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
                        .map_err(|_| BatchError::Panic);
                    completed.push((index, result));
                }
                let _ = tx.send(completed);
            }) as BatchWork);
        }
        drop(tx);

        {
            // Serialized submission publishes each chunk into a per-worker
            // queue. The pending counter is updated while holding the deque
            // lock, so thieves cannot remove an uncounted task.
            let mut state = self.shared.state.lock().unwrap();
            if state.shutdown {
                return (0..count).map(|_| Err(BatchError::Shutdown)).collect();
            }
            for task in queued {
                let worker = state.next_queue;
                state.next_queue = (worker + 1) % self.worker_count();
                let mut queue = self.shared.queues[worker].lock().unwrap();
                queue.push_back(task);
                self.shared.pending.fetch_add(1, Ordering::Release);
            }
            // All workers must be able to steal newly published work.
            self.shared.wake.notify_all();
        }

        // Workers may finish chunks in any order. Merge strictly by original
        // job index, preserving command-buffer and runtime update semantics.
        let mut ordered: Vec<Option<Result<T, BatchError>>> =
            std::iter::repeat_with(|| None).take(count).collect();
        for _ in 0..chunk_count {
            match rx.recv() {
                Ok(completed) => {
                    for (index, result) in completed {
                        ordered[index] = Some(result);
                    }
                }
                Err(_) => break,
            }
        }
        ordered
            .into_iter()
            .map(|slot| slot.unwrap_or(Err(BatchError::Shutdown)))
            .collect()
    }
}

impl Drop for BatchExecutor {
    fn drop(&mut self) {
        {
            let mut state = self.shared.state.lock().unwrap();
            state.shutdown = true;
            // Do not execute tasks that have not yet been claimed, preserving
            // the old executor's drop contract. In-flight chunks may finish.
            for queue in &self.shared.queues {
                queue.lock().unwrap().clear();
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
        // The condition is checked under the same mutex used by submit to
        // signal new chunks. This prevents a lost wake-up between checking
        // pending and sleeping on the condvar.
        let mut state = shared.state.lock().unwrap();
        while !state.shutdown && shared.pending.load(Ordering::Acquire) == 0 {
            state = shared.wake.wait(state).unwrap();
        }
        if state.shutdown {
            return;
        }
        // Pending work may be in any queue; retry own queue and all victims.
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
            let mut victim = shared.queues[0].lock().unwrap();
            for index in 0..5 {
                let tx = tx.clone();
                victim.push_back(Box::new(move || tx.send(index).unwrap()));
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
    fn batch_stealing_handles_skewed_load_without_duplicate_execution() {
        let executor = BatchExecutor::new(4);
        let counts = Arc::new(
            (0..8193)
                .map(|_| AtomicUsize::new(0))
                .collect::<Vec<_>>(),
        );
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
