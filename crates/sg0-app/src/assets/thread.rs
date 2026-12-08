//! Background loading threads (PC and Android): read and decode while the render loop goes on.

use std::sync::{Arc, Mutex, mpsc};

use anyhow::Result;

use super::{Loaded, Loader, Request, RgbaImage, Source, load};

/// Cap on recycled pixel buffers kept in the pool so memory stays bounded under parallel loads.
const MAX_RECYCLED_PER_WORKER: usize = 2;

/// Sends requests to one or more worker threads, which hand each result to `deliver`
/// (typically a winit event loop proxy, which wakes the event loop). Workers stop when this is
/// dropped.
pub struct ThreadLoader {
    jobs: mpsc::Sender<Request>,
    /// Recycled RGBA buffers shared with workers to avoid reallocating 8 MB full-screen images.
    recycled: Arc<Mutex<Vec<RgbaImage>>>,
    max_recycled: usize,
}

impl ThreadLoader {
    /// Spawns a single loading thread for sources that are `Send` (such as local `.mpk` files).
    ///
    /// # Errors
    /// The thread cannot be started.
    pub fn spawn<S>(source: S, deliver: impl Fn(Loaded) + Send + 'static) -> Result<Self>
    where
        S: Source + Send + 'static,
    {
        let (jobs, queue) = mpsc::channel::<Request>();
        let recycled: Arc<Mutex<Vec<RgbaImage>>> = Arc::new(Mutex::new(Vec::new()));
        let recycled_bg = Arc::clone(&recycled);
        std::thread::Builder::new()
            .name("loader".into())
            .spawn(move || {
                // Reused from one file to the next: file bytes.
                let mut buf = Vec::new();
                for request in queue {
                    let image = pop_recycled(&recycled_bg);
                    // Local file futures are ready at once: no executor needed.
                    deliver(pollster::block_on(load(&source, request, &mut buf, image)));
                }
            })?;
        Ok(Self {
            jobs,
            recycled,
            max_recycled: MAX_RECYCLED_PER_WORKER,
        })
    }

    /// Spawns a pool of `workers` threads sharing `source` (such as HTTP pack streaming), so
    /// network latency overlaps across concurrent requests while keeping memory flat.
    ///
    /// # Errors
    /// A worker thread cannot be started.
    pub fn spawn_pool<S>(
        source: S,
        workers: usize,
        deliver: impl Fn(Loaded) + Send + Sync + 'static,
    ) -> Result<Self>
    where
        S: Source + Send + Sync + 'static,
    {
        let workers = workers.max(1);
        let (jobs, queue) = mpsc::channel::<Request>();
        // Arc: shared across the worker pool so each worker pulls the next job without holding
        // the lock during I/O or decoding.
        let source = Arc::new(source);
        let queue = Arc::new(Mutex::new(queue));
        let deliver = Arc::new(deliver);
        let recycled: Arc<Mutex<Vec<RgbaImage>>> = Arc::new(Mutex::new(Vec::new()));
        for i in 0..workers {
            let source = Arc::clone(&source);
            let queue = Arc::clone(&queue);
            let deliver = Arc::clone(&deliver);
            let recycled = Arc::clone(&recycled);
            std::thread::Builder::new()
                .name(format!("loader-{i}"))
                .spawn(move || {
                    let mut buf = Vec::new();
                    loop {
                        let request = {
                            let guard = queue
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            match guard.recv() {
                                Ok(req) => req,
                                Err(_) => break,
                            }
                        };
                        let image = pop_recycled(&recycled);
                        deliver(pollster::block_on(load(&*source, request, &mut buf, image)));
                    }
                })?;
        }
        Ok(Self {
            jobs,
            recycled,
            max_recycled: workers * MAX_RECYCLED_PER_WORKER,
        })
    }
}

fn pop_recycled(recycled: &Mutex<Vec<RgbaImage>>) -> RgbaImage {
    recycled
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .pop()
        .unwrap_or_default()
}

impl Loader for ThreadLoader {
    fn request(&mut self, request: Request) {
        if self.jobs.send(request).is_err() {
            tracing::error!(?request, "the loading thread is gone");
        }
    }

    fn recycle(&mut self, image: RgbaImage) {
        let mut pool = self
            .recycled
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if pool.len() < self.max_recycled {
            pool.push(image);
        }
    }
}
