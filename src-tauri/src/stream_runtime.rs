use std::future::Future;
use std::sync::OnceLock;
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::task::JoinHandle;

const WORKERS: usize = 3;

fn runtime() -> &'static Handle {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    static FALLBACK: OnceLock<Handle> = OnceLock::new();
    let own = RUNTIME.get_or_init(|| {
        Builder::new_multi_thread().worker_threads(WORKERS).thread_name("droiddock-stream").enable_all().build().ok()
    });
    match own {
        Some(runtime) => runtime.handle(),
        None => FALLBACK.get_or_init(|| tauri::async_runtime::handle().inner().clone()),
    }
}

pub(crate) fn spawn<F>(future: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    runtime().spawn(future)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn commands_that_block_every_app_worker_do_not_delay_the_stream() {
        tauri::async_runtime::block_on(async {
            let workers = std::thread::available_parallelism().map_or(8, usize::from);
            for _ in 0..workers {
                tauri::async_runtime::spawn(async { std::thread::sleep(Duration::from_millis(600)) });
            }
            let started = Instant::now();
            let late = spawn(async move {
                let mut worst = Duration::ZERO;
                while started.elapsed() < Duration::from_millis(400) {
                    let before = Instant::now();
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    worst = worst.max(before.elapsed());
                }
                worst
            })
            .await
            .unwrap();
            assert!(late < Duration::from_millis(150), "stream stalled for {late:?}");
        });
    }
}
