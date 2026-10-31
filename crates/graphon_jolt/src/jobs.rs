//! Пул потоков для параллельных секций шага (В2-4).
//!
//! Минимальный JobPool: N рабочих ждут задачи из очереди; run разбивает
//! ntasks на чанки, кладёт в очередь, сам крадёт задачи и дожидается
//! drained. API скоупед, как у rayon/std::thread::scope: замыкание и все
//! захваченные ссылки живут только внутри вызова — единственный unsafe
//! квартирован здесь (подмена времени жизни ссылки; корректность из
//! гарантии «все задачи выполнены и освобождены до возврата»).
//! Вся физика остаётся без unsafe.
//!
//! Детерминизм: порядок обработки задач на результат не влияет — чанки
//! пишут в раздельные слоты, слияние последовательное.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

type Job = Box<dyn FnOnce() + Send + 'static>;

struct Shared {
    queue: Mutex<VecDeque<Job>>,
    cv: Condvar,
    shutdown: Mutex<bool>,
    pending: AtomicUsize,
    done: Mutex<()>,
    done_cv: Condvar,
}

/// Пул рабочих потоков (число = handles.len() + 1 с крадущим вызывающим).
pub struct JobPool {
    shared: Arc<Shared>,
    handles: Vec<std::thread::JoinHandle<()>>,
}

impl JobPool {
    pub fn new(threads: usize) -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
            shutdown: Mutex::new(false),
            pending: AtomicUsize::new(0),
            done: Mutex::new(()),
            done_cv: Condvar::new(),
        });
        // Два потока не нужны для секций с одной задачей.
        let workers = threads.saturating_sub(1).max(1);
        let handles = (0..workers)
            .map(|_| {
                let sh = Arc::clone(&shared);
                std::thread::spawn(move || worker_loop(sh))
            })
            .collect();
        Self { shared, handles }
    }

    /// Выполнить задачи 0..ntasks (чанками по числу рабочих) и дождаться.
    /// Возвращает управление только после завершения всех задач —
    /// поэтому захват стековых ссылок безопасен.
    pub fn run(&self, ntasks: usize, f: &(dyn Fn(usize) + Sync)) {
        if ntasks == 0 {
            return;
        }
        let workers = self.handles.len() + 1;
        let chunks = workers.min(ntasks);
        let per = ntasks.div_ceil(chunks);
        self.shared.pending.store(chunks, Ordering::SeqCst);
        {
            let mut q = self.shared.queue.lock().expect("очередь пула");
            for c in 0..chunks {
                let lo = c * per;
                let hi = ((c + 1) * per).min(ntasks);
                // SAFETY: 'static подмена живёт только внутри run: run
                // дожидается drained (pending == 0) — все боксы из очереди
                // извлечены и исполнены до возврата, ссылки наружу не
                // утекли. Тот же базис, что у rayon::scope.
                let f: &'static (dyn Fn(usize) + Sync) = unsafe { std::mem::transmute(f) };
                q.push_back(Box::new(move || {
                    for i in lo..hi {
                        f(i);
                    }
                }));
            }
        }
        self.shared.cv.notify_all();
        self.steal_and_wait();
    }

    /// Выполнить владеемые задачи и вернуть владеемые результаты (по
    /// индексу исходного Vec). Внутри заданий — только f заимствованный;
    /// контракт тот же, что у run: f живёт до конца вызова.
    pub fn run_collect<J, R>(&self, jobs: Vec<J>, f: &(dyn Fn(J) -> R + Sync)) -> Vec<R>
    where
        J: Send + 'static,
        R: Send + 'static,
    {
        let n = jobs.len();
        let slots: Arc<Vec<Mutex<Option<R>>>> =
            Arc::new((0..n).map(|_| Mutex::new(None)).collect());
        self.shared.pending.store(n, Ordering::SeqCst);
        {
            let mut q = self.shared.queue.lock().expect("очередь пула");
            for (idx, j) in jobs.into_iter().enumerate() {
                let slots = Arc::clone(&slots);
                // SAFETY: как у run — f и слоты живут до drained.
                let f: &'static (dyn Fn(J) -> R + Sync) = unsafe { std::mem::transmute(f) };
                q.push_back(Box::new(move || {
                    let r = f(j);
                    *slots[idx].lock().expect("слот результата") = Some(r);
                }));
            }
        }
        self.shared.cv.notify_all();
        self.steal_and_wait();
        let slots = Arc::into_inner(slots).expect("слоты больше нигде не хранятся");
        slots
            .into_iter()
            .map(|m| {
                m.into_inner()
                    .expect("слот результата не отравлен")
                    .expect("результат записан каждой задачей")
            })
            .collect()
    }

    /// Текущий поток крадёт задачи, пока очередь не пуста, затем ждёт
    /// завершения остальных (pending == 0).
    fn steal_and_wait(&self) {
        loop {
            let job = {
                let mut q = self.shared.queue.lock().expect("очередь пула");
                q.pop_front()
            };
            match job {
                Some(job) => {
                    job();
                    self.task_done();
                }
                None => break,
            }
        }
        let mut done = self.shared.done.lock().expect("done пула");
        while self.shared.pending.load(Ordering::SeqCst) > 0 {
            done = self.shared.done_cv.wait(done).expect("done_cv пула");
        }
    }

    fn task_done(&self) {
        if self.shared.pending.fetch_sub(1, Ordering::SeqCst) == 1 {
            let _g = self.shared.done.lock().expect("done пула");
            self.shared.done_cv.notify_all();
        }
    }
}

impl Drop for JobPool {
    fn drop(&mut self) {
        {
            let mut sh = self.shared.shutdown.lock().expect("shutdown пула");
            *sh = true;
        }
        self.shared.cv.notify_all();
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

fn worker_loop(sh: Arc<Shared>) {
    loop {
        let job = {
            let mut q = sh.queue.lock().expect("очередь пула");
            loop {
                if let Some(job) = q.pop_front() {
                    break Some(job);
                }
                if *sh.shutdown.lock().expect("shutdown пула") {
                    break None;
                }
                q = sh.cv.wait(q).expect("cv пула");
            }
        };
        let Some(job) = job else { return };
        job();
        if sh.pending.fetch_sub(1, Ordering::SeqCst) == 1 {
            let _g = sh.done.lock().expect("done пула");
            sh.done_cv.notify_all();
        }
    }
}
