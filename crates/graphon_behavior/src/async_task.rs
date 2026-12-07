//! Owned, cancellable asynchronous Behavior tasks. World mutation belongs to
//! the graph continuation, not the worker. Timeouts use simulation time.
use crate::cx::{EvalCx, ExecCx};
use crate::model::{
    data_in, data_out, exec_port, BgNode, BgParamSpec, BgParamType, BgPort, BgType, BgValue,
    EXEC_IN, EXEC_NEXT,
};
use crate::registry::{BgNodeAccess, BgNodeCategory, BgNodeDef};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BgAsyncError {
    Unavailable,
    QueueFull,
    Cancelled,
    Timeout,
    Panicked,
    Failed(String),
}
pub type BgAsyncResult = Result<BgValue, BgAsyncError>;
pub type BgAsyncWork = Box<dyn FnOnce(BgCancelToken) -> BgAsyncResult + Send + 'static>;

#[derive(Debug, Clone, Default)]
pub struct BgCancelToken(Arc<AtomicBool>);
impl BgCancelToken {
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
}

#[derive(Debug)]
pub struct BgAsyncHandle {
    rx: mpsc::Receiver<BgAsyncResult>,
    cancel: BgCancelToken,
    ready: Arc<AtomicBool>,
}
pub struct BgAsyncSender {
    tx: mpsc::Sender<BgAsyncResult>,
    cancel: BgCancelToken,
    ready: Arc<AtomicBool>,
}
impl BgAsyncHandle {
    pub fn channel() -> (Self, BgAsyncSender) {
        let (tx, rx) = mpsc::channel();
        let cancel = BgCancelToken::default();
        let ready = Arc::new(AtomicBool::new(false));
        (
            Self {
                rx,
                cancel: cancel.clone(),
                ready: ready.clone(),
            },
            BgAsyncSender { tx, cancel, ready },
        )
    }
}
impl Drop for BgAsyncHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
impl BgAsyncSender {
    pub fn token(&self) -> BgCancelToken {
        self.cancel.clone()
    }
    pub fn finish(self, result: BgAsyncResult) {
        let _ = self.tx.send(result);
    }
}
impl Drop for BgAsyncSender {
    fn drop(&mut self) {
        self.ready.store(true, Ordering::Release);
    }
}

#[derive(Debug)]
pub(crate) struct BgPendingTask {
    handle: BgAsyncHandle,
    deadline: f32,
    success: u32,
    failure: u32,
}
impl BgPendingTask {
    pub(crate) fn new(
        handle: BgAsyncHandle,
        now: f32,
        timeout: f32,
        success: u32,
        failure: u32,
    ) -> Self {
        let timeout = if timeout.is_finite() {
            timeout.max(0.0)
        } else {
            5.0
        };
        Self {
            handle,
            deadline: now + timeout,
            success,
            failure,
        }
    }
    pub(crate) fn cancel(&self) {
        self.handle.cancel.cancel();
    }
    pub(crate) fn is_ready(&self, now: f32) -> bool {
        self.handle.cancel.is_cancelled()
            || self.handle.ready.load(Ordering::Acquire)
            || now >= self.deadline
    }
    pub(crate) fn poll(&mut self, now: f32) -> Option<(u32, BgAsyncResult)> {
        let result = if self.handle.cancel.is_cancelled() {
            Err(BgAsyncError::Cancelled)
        } else {
            match self.handle.rx.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Disconnected) => Err(BgAsyncError::Unavailable),
                Err(mpsc::TryRecvError::Empty) if now >= self.deadline => {
                    self.cancel();
                    Err(BgAsyncError::Timeout)
                }
                Err(mpsc::TryRecvError::Empty) => return None,
            }
        };
        Some((
            if result.is_ok() {
                self.success
            } else {
                self.failure
            },
            result,
        ))
    }
}

/// A reference implementation of a latent node using the generic task API.
pub struct AsyncHash;
impl BgNodeDef for AsyncHash {
    fn kind_id(&self) -> &str {
        "async-hash"
    }
    fn title(&self) -> &str {
        "Асинхронный хеш строки"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Flow
    }
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::ASYNC_TASK
    }
    fn is_latent(&self) -> bool {
        true
    }
    fn inputs(&self) -> &'static [BgPort] {
        const P: &[BgPort] = &[
            EXEC_IN,
            data_in("текст", BgValue::Str(String::new())),
            data_in("тайм-аут", BgValue::F32(5.0)),
        ];
        P
    }
    fn outputs(&self) -> &'static [BgPort] {
        const P: &[BgPort] = &[
            exec_port("готово"),
            exec_port("ошибка"),
            data_out("хеш", BgType::Str),
            data_out("причина", BgType::Str),
        ];
        P
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let input = cx.eval_in_str(1);
        let timeout = cx.eval_in_f32(2);
        cx.start_async(
            Box::new(move |token| {
                let mut hash = 0xcbf29ce484222325u64;
                for (i, byte) in input.bytes().enumerate() {
                    if i % 4096 == 0 && token.is_cancelled() {
                        return Err(BgAsyncError::Cancelled);
                    }
                    hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
                }
                Ok(BgValue::Str(format!("{hash:016x}")))
            }),
            timeout,
            0,
            1,
        );
    }
    fn eval_out(&self, node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let value = match (port, cx.rt.payload_ref::<BgAsyncResult>(node.id)) {
            (2, Some(Ok(value))) => value.clone(),
            (3, Some(Err(error))) => BgValue::Str(format!("{error:?}")),
            _ => BgValue::Str(String::new()),
        };
        Some(value)
    }
}
pub struct CancelAsync;
impl BgNodeDef for CancelAsync {
    fn kind_id(&self) -> &str {
        "cancel-async"
    }
    fn title(&self) -> &str {
        "Отменить асинхронную задачу"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Flow
    }
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::ASYNC_TASK
    }
    fn inputs(&self) -> &'static [BgPort] {
        const P: &[BgPort] = &[EXEC_IN];
        P
    }
    fn outputs(&self) -> &'static [BgPort] {
        const P: &[BgPort] = &[EXEC_NEXT];
        P
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required("node", BgParamType::Int)];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let id = node.param_i64("node", 0);
        if id > 0 {
            cx.rt.cancel_async(id as u64);
        }
        cx.next();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn completion_and_cancellation() {
        let (handle, sender) = BgAsyncHandle::channel();
        let mut task = BgPendingTask::new(handle, 0.0, 5.0, 0, 1);
        assert!(task.poll(1.0).is_none());
        sender.finish(Ok(BgValue::F32(42.0)));
        assert_eq!(task.poll(1.0), Some((0, Ok(BgValue::F32(42.0)))));
        let (handle, sender) = BgAsyncHandle::channel();
        let mut task = BgPendingTask::new(handle, 0.0, 5.0, 0, 1);
        task.cancel();
        assert!(sender.token().is_cancelled());
        assert_eq!(task.poll(1.0), Some((1, Err(BgAsyncError::Cancelled))));
    }
    #[test]
    fn timeout_and_runtime_drop_cancel_work() {
        let (handle, sender) = BgAsyncHandle::channel();
        let mut task = BgPendingTask::new(handle, 0.0, 1.0, 0, 1);
        assert_eq!(task.poll(1.0), Some((1, Err(BgAsyncError::Timeout))));
        assert!(sender.token().is_cancelled());
        let (handle, sender) = BgAsyncHandle::channel();
        drop(handle);
        assert!(sender.token().is_cancelled());
    }
}
