//! Небольшая фоновая очередь для owned CPU/IO-задач.
//!
//! Результат появляется только через [`BackgroundExecutor::drain_ready`]: применять
//! его должен поток-владелец состояния. Очередь ограничена, повторный ключ
//! дедуплицируется, latest-wins отменяет предыдущую работу и помечает её ответ
//! устаревшим. GPU-объекты и ссылки на `World` сюда не передаются.

use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::JoinHandle;

pub type TaskId = u64;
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
