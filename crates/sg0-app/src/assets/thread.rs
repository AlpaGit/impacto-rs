//! A loading thread (PC and Android): reads and decodes while the render loop goes on.

use std::sync::mpsc;

use anyhow::Result;

use super::{Loaded, Loader, Request, RgbaImage, Source, load};

enum Job {
    Load(Request),
    Recycle(RgbaImage),
}

/// Sends requests to its thread, which hands each result to `deliver` (typically a winit
/// event loop proxy, which wakes the event loop). The thread stops when this is dropped.
pub struct ThreadLoader {
    jobs: mpsc::Sender<Job>,
}

impl ThreadLoader {
    /// # Errors
    /// The thread cannot be started.
    pub fn spawn<S>(source: S, deliver: impl Fn(Loaded) + Send + 'static) -> Result<Self>
    where
        S: Source + Send + 'static,
    {
        let (jobs, queue) = mpsc::channel();
        std::thread::Builder::new()
            .name("loader".into())
            .spawn(move || {
                // Reused from one file to the next: the bytes, and the images given back.
                let mut buf = Vec::new();
                let mut images = Vec::new();
                for job in queue {
                    match job {
                        Job::Recycle(image) => images.push(image),
                        Job::Load(request) => {
                            let image = images.pop().unwrap_or_default();
                            // The source's futures are ready at once: no executor needed.
                            deliver(pollster::block_on(load(&source, request, &mut buf, image)));
                        }
                    }
                }
            })?;
        Ok(Self { jobs })
    }
}

impl Loader for ThreadLoader {
    fn request(&mut self, request: Request) {
        if self.jobs.send(Job::Load(request)).is_err() {
            tracing::error!(?request, "the loading thread is gone");
        }
    }

    fn recycle(&mut self, image: RgbaImage) {
        // Fails only if the thread is gone, and then the image is simply dropped.
        let _ = self.jobs.send(Job::Recycle(image));
    }
}
