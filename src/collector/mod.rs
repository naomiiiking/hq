//! Reads metrics once a second on a background thread.
//!
//! Platform code sits behind [`Platform`], which returns raw counters. Everything
//! here (rates, grouping, history, recording) is platform neutral.

pub mod engine;
#[cfg(target_os = "macos")]
pub mod mac;
#[cfg(target_os = "macos")]
mod smc;
pub mod worker;

use std::collections::HashMap;
use std::sync::Arc;

/// A PID can be reused, so a process is identified by PID and start time together.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProcKey {
    pub pid: u32,
    /// Seconds since the Unix epoch.
    pub start: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GroupKey {
    /// Everything belonging to one app bundle, by path.
    App(Arc<str>),
    /// A process outside any bundle, together with its children.
    Root(ProcKey),
}

/// What a profile run or the detail panel points at.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Process(ProcKey),
    Group(GroupKey),
}

/// Raw per-process counters. `None` means macOS would not tell us, never zero.
#[derive(Clone, Debug)]
pub struct RawProc {
    pub key: ProcKey,
    pub ppid: Option<u32>,
    pub name: Arc<str>,
    /// Path of the outermost `.app` the executable lives in.
    pub bundle: Option<Arc<str>>,
    pub user: Arc<str>,
    pub mine: bool,
    /// The shell that a terminal started, as opposed to one running a script.
    pub session_shell: bool,
    pub cpu_ns: Option<u64>,
    pub footprint: Option<u64>,
    pub rss: Option<u64>,
    pub read_total: Option<u64>,
    pub write_total: Option<u64>,
    pub threads: Option<u32>,
    /// `None` when the process has no connection to the GPU.
    pub gpu_ns: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressure {
    Normal,
    Warning,
    Critical,
}

impl Pressure {
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }

    pub fn level(self) -> i64 {
        match self {
            Self::Normal => 1,
            Self::Warning => 2,
            Self::Critical => 4,
        }
    }

    pub fn from_level(level: i64) -> Option<Self> {
        match level {
            1 => Some(Self::Normal),
            2 => Some(Self::Warning),
            4 => Some(Self::Critical),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Memory {
    pub total: u64,
    pub used: u64,
    pub wired: u64,
    pub compressed: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct Gpu {
    pub percent: f32,
    pub memory: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
pub struct Space {
    pub free: u64,
    pub total: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Sensors {
    /// Degrees Celsius, averaged over the chip's sensors.
    pub cpu_temperature: Option<f32>,
    pub gpu_temperature: Option<f32>,
    /// The fastest fan. Zero when they are all still, `None` without any.
    pub fan_rpm: Option<f32>,
    /// What the whole Mac is drawing.
    pub watts: Option<f32>,
}

#[derive(Clone, Debug, Default)]
pub struct RawSystem {
    /// 0 to 100 across the whole machine.
    pub cpu: Option<f32>,
    pub cores: Vec<f32>,
    pub memory: Option<Memory>,
    pub swap_used: Option<u64>,
    pub pressure: Option<Pressure>,
    pub gpu: Option<Gpu>,
    /// Bytes read and written since boot.
    pub disk_total: Option<(u64, u64)>,
    pub space: Option<Space>,
    pub sensors: Sensors,
}

#[derive(Clone, Debug, Default)]
pub struct Reading {
    pub system: RawSystem,
    pub procs: Vec<RawProc>,
}

/// Implement this to support another operating system.
pub trait Platform: Send {
    fn read(&mut self) -> Reading;
}

/// Figures shared by a process and a group of them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    /// 100 is one full core.
    pub cpu: Option<f32>,
    pub footprint: Option<u64>,
    pub rss: Option<u64>,
    pub read_rate: Option<f64>,
    pub write_rate: Option<f64>,
    /// Bytes since the previous snapshot.
    pub read_delta: Option<u64>,
    pub write_delta: Option<u64>,
    pub read_total: Option<u64>,
    pub write_total: Option<u64>,
    pub threads: Option<u32>,
    /// Share of the GPU. `None` when the process is not using it.
    pub gpu: Option<f32>,
}

#[derive(Clone, Debug)]
pub struct Proc {
    pub key: ProcKey,
    pub ppid: Option<u32>,
    pub name: Arc<str>,
    pub user: Arc<str>,
    pub mine: bool,
    pub group: GroupKey,
    pub usage: Usage,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub key: GroupKey,
    pub name: Arc<str>,
    /// Indexes into [`Snapshot::procs`].
    pub members: Vec<usize>,
    /// Members whose figures macOS withheld, so the totals leave them out.
    pub hidden: usize,
    pub usage: Usage,
}

#[derive(Clone, Debug)]
pub struct System {
    pub cpu: Option<f32>,
    pub cores: Vec<f32>,
    pub memory: Option<Memory>,
    pub swap_used: Option<u64>,
    pub pressure: Option<Pressure>,
    pub gpu: Option<Gpu>,
    pub read_rate: Option<f64>,
    pub write_rate: Option<f64>,
    pub space: Option<Space>,
    pub sensors: Sensors,
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    /// Milliseconds since the Unix epoch.
    pub at: i64,
    pub system: System,
    pub procs: Vec<Proc>,
    pub groups: Vec<Group>,
    pub group_index: HashMap<GroupKey, usize>,
}

impl Snapshot {
    pub fn group(&self, key: &GroupKey) -> Option<&Group> {
        self.group_index.get(key).map(|&i| &self.groups[i])
    }

    pub fn process(&self, key: ProcKey) -> Option<&Proc> {
        self.procs.iter().find(|p| p.key == key)
    }

    /// Current figures for a target, or `None` once it has exited.
    pub fn usage(&self, target: &Target) -> Option<Usage> {
        match target {
            Target::Process(key) => self.process(*key).map(|p| p.usage),
            Target::Group(key) => self.group(key).map(|g| g.usage),
        }
    }
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
