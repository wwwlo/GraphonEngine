//! Only parallelize independent pipeline creation, never queue submission or publication.
use graphon_runtime_config::Key;
use rayon::ThreadPool;
use std::sync::OnceLock;

pub(super) fn pool(device: &wgpu::Device) -> Option<&'static ThreadPool> {
    let requested = Key::PipelineCompileThreads
        .integer()
        .unwrap_or(4)
        .clamp(1, 4) as usize;
    let count = bounded_worker_count(
        requested,
        std::thread::available_parallelism().map_or(1, |n| n.get()),
    );
    if count == 1 || !device.allows_parallel_pipeline_compilation() {
        return None;
    }
    static POOL: OnceLock<Option<ThreadPool>> = OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(count)
            .thread_name(|i| format!("graphon-pso-{i}"))
            .build()
            .ok()
    })
    .as_ref()
}

fn bounded_worker_count(requested: usize, available: usize) -> usize {
    requested.clamp(1, 4).min(available.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compile_pool_stays_within_requested_and_available_threads() {
        assert_eq!(bounded_worker_count(4, 16), 4);
        assert_eq!(bounded_worker_count(4, 2), 2);
        assert_eq!(bounded_worker_count(4, 1), 1);
        assert_eq!(bounded_worker_count(1, 8), 1);
        assert_eq!(bounded_worker_count(3, 8), 3);
        assert_eq!(bounded_worker_count(8, 8), 4);
    }
}
