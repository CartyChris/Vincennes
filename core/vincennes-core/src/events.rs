//! Delivers events to the shell, in order, on a thread of their own.
//!
//! A separate thread means that a slow or re-entrant callback can never block a run or
//! deadlock on a lock that the sender holds.

use serde_json::Value;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{mpsc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::util::lock;

pub struct Bus {
    queue: mpsc::Sender<Option<String>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Bus {
    pub fn new(on_event: impl Fn(&str) + Send + Sync + 'static) -> std::io::Result<Self> {
        let (queue, events) = mpsc::channel::<Option<String>>();
        let thread = std::thread::Builder::new().name("vincennes-events".into()).spawn(move || {
            while let Ok(Some(event)) = events.recv() {
                let _ = catch_unwind(AssertUnwindSafe(|| on_event(&event)));
            }
        })?;
        Ok(Self { queue, thread: Mutex::new(Some(thread)) })
    }

    pub fn emit(&self, event: Value) {
        let _ = self.queue.send(Some(event.to_string()));
    }

    /// Delivers what is queued, then ends the thread. Gives up waiting after `limit`.
    pub fn stop(&self, limit: Duration) {
        let _ = self.queue.send(None);
        let Some(thread) = lock(&self.thread).take() else { return };
        let end = Instant::now() + limit;
        while !thread.is_finished() {
            if Instant::now() > end {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = thread.join();
    }
}
