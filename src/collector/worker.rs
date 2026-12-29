//! The background thread: samples, records profile runs and wakes the interface.
//!
//! Recording happens here rather than in the interface, so a run carries on at one
//! sample a second while the window is hidden or busy.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::engine::{Engine, History, Point};
use super::{Platform, Snapshot, Target, now_ms};
use crate::store::Store;

pub const INTERVAL: Duration = Duration::from_secs(1);
/// A short first gap, so figures appear soon after launch.
const FIRST_GAP: Duration = Duration::from_millis(400);

#[derive(Clone, Debug)]
pub struct Recording {
    pub run_id: i64,
    pub name: String,
    pub target: Target,
    pub started: i64,
}

#[derive(Default)]
struct Shared {
    snapshot: Option<Arc<Snapshot>>,
    history: History,
    recording: Option<Recording>,
    error: Option<String>,
}

enum Command {
    Start(Recording),
    Stop,
    Quit,
}

/// The interface's handle on the background thread.
pub struct Collector {
    shared: Arc<Mutex<Shared>>,
    commands: Sender<Command>,
    thread: Option<JoinHandle<()>>,
}

impl Collector {
    /// `wake` is called after every snapshot.
    pub fn start(
        platform: Box<dyn Platform>,
        store: Store,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (commands, receiver) = channel();
        let worker = Worker {
            platform,
            store,
            shared: shared.clone(),
            engine: Engine::default(),
        };
        let thread = std::thread::Builder::new()
            .name("collector".into())
            .spawn(move || worker.run(&receiver, wake))
            .expect("could not start the collector thread");
        Self {
            shared,
            commands,
            thread: Some(thread),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        lock(&self.shared)
    }

    pub fn snapshot(&self) -> Option<Arc<Snapshot>> {
        self.lock().snapshot.clone()
    }

    pub fn history(&self, target: &Target) -> Vec<Point> {
        self.lock().history.get(target)
    }

    pub fn recording(&self) -> Option<Recording> {
        self.lock().recording.clone()
    }

    pub fn take_error(&self) -> Option<String> {
        self.lock().error.take()
    }

    pub fn start_recording(&self, recording: Recording) {
        self.lock().recording = Some(recording.clone());
        let _ = self.commands.send(Command::Start(recording));
    }

    pub fn stop_recording(&self) {
        let _ = self.commands.send(Command::Stop);
    }
}

impl Drop for Collector {
    /// Waits for the thread, so a run in progress is closed properly.
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Worker {
    platform: Box<dyn Platform>,
    store: Store,
    shared: Arc<Mutex<Shared>>,
    engine: Engine,
}

impl Worker {
    fn run(mut self, commands: &Receiver<Command>, wake: impl Fn()) {
        self.sample();
        let mut next = Instant::now() + FIRST_GAP;
        // Lives here because the token cannot move between threads.
        let mut _awake = None;
        loop {
            if lock(&self.shared).recording.is_none() {
                _awake = None;
            }
            match commands.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(Command::Start(recording)) => {
                    _awake = Awake::begin();
                    // The opening sample is a baseline: its CPU and bytes predate the run.
                    let snapshot = lock(&self.shared).snapshot.clone();
                    if let Some(snapshot) = snapshot {
                        self.record(&recording, &snapshot, true);
                    }
                }
                Ok(Command::Stop) => {
                    self.finish("stopped");
                    wake();
                }
                Ok(Command::Quit) | Err(RecvTimeoutError::Disconnected) => {
                    self.finish("app quit");
                    return;
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.sample();
                    wake();
                    // After sleep or a slow reading, carry on from now instead of catching up.
                    next = (next + INTERVAL).max(Instant::now() + INTERVAL / 2);
                }
            }
        }
    }

    fn sample(&mut self) {
        let reading = self.platform.read();
        let Some(snapshot) = self.engine.tick(Instant::now(), now_ms(), reading) else {
            return;
        };
        let snapshot = Arc::new(snapshot);
        let recording = {
            let mut shared = lock(&self.shared);
            shared.history.push(&snapshot);
            shared.snapshot = Some(snapshot.clone());
            shared.recording.clone()
        };
        if let Some(recording) = recording {
            self.record(&recording, &snapshot, false);
        }
    }

    fn record(&mut self, recording: &Recording, snapshot: &Snapshot, baseline: bool) {
        let Some(mut usage) = snapshot.usage(&recording.target) else {
            self.finish("process exited");
            return;
        };
        let at = if baseline {
            usage.cpu = None;
            usage.read_delta = usage.read_delta.map(|_| 0);
            usage.write_delta = usage.write_delta.map(|_| 0);
            recording.started
        } else {
            snapshot.at
        };
        let saved = self
            .store
            .add_sample(recording.run_id, at, &usage, &snapshot.system);
        if let Err(error) = saved {
            lock(&self.shared).error = Some(format!("Could not save a profile sample: {error}"));
        }
    }

    fn finish(&mut self, reason: &str) {
        let Some(recording) = lock(&self.shared).recording.take() else {
            return;
        };
        if let Err(error) = self.store.finish_run(recording.run_id, now_ms(), reason) {
            lock(&self.shared).error = Some(format!("Could not save the profile: {error}"));
        }
    }
}

/// Stops macOS slowing this app's timers while a run is recording in a hidden window.
struct Awake {
    #[cfg(target_os = "macos")]
    token: objc2::rc::Retained<
        objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>,
    >,
}

impl Awake {
    #[cfg(target_os = "macos")]
    #[allow(clippy::unnecessary_wraps)]
    fn begin() -> Option<Self> {
        use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
        let token = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
            NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
            &NSString::from_str("Recording a profile"),
        );
        Some(Self { token })
    }

    #[cfg(not(target_os = "macos"))]
    fn begin() -> Option<Self> {
        None
    }
}

#[cfg(target_os = "macos")]
impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: the token came from `beginActivityWithOptions_reason`.
        unsafe { objc2_foundation::NSProcessInfo::processInfo().endActivity(&self.token) };
    }
}
