//! Turns raw counters into rates, groups processes and keeps 60 seconds of history.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use super::*;

pub const HISTORY: usize = 60;

/// One second of a live graph.
#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub at: i64,
    pub cpu: Option<f32>,
    pub footprint: Option<u64>,
    pub read_rate: Option<f32>,
    pub write_rate: Option<f32>,
}

#[derive(Default)]
pub struct History(HashMap<Target, VecDeque<Point>>);

impl History {
    pub fn get(&self, target: &Target) -> Vec<Point> {
        self.0
            .get(target)
            .map(|points| points.iter().copied().collect())
            .unwrap_or_default()
    }

    pub fn push(&mut self, snapshot: &Snapshot) {
        let mut live = HashSet::with_capacity(snapshot.procs.len() + snapshot.groups.len());
        let procs = snapshot
            .procs
            .iter()
            .map(|p| (Target::Process(p.key), p.usage));
        // A group of one is the same as its process, but the target differs.
        let groups = snapshot
            .groups
            .iter()
            .map(|g| (Target::Group(g.key.clone()), g.usage));
        for (target, usage) in procs.chain(groups) {
            let points = self.0.entry(target.clone()).or_default();
            if points.len() == HISTORY {
                points.pop_front();
            }
            points.push_back(Point {
                at: snapshot.at,
                cpu: usage.cpu,
                footprint: usage.footprint,
                read_rate: usage.read_rate.map(|v| v as f32),
                write_rate: usage.write_rate.map(|v| v as f32),
            });
            live.insert(target);
        }
        self.0.retain(|target, _| live.contains(target));
    }
}

#[derive(Clone, Copy)]
struct Counters {
    cpu_ns: Option<u64>,
    read: Option<u64>,
    write: Option<u64>,
    gpu_ns: Option<u64>,
}

#[derive(Default)]
pub struct Engine {
    last_at: Option<Instant>,
    last_procs: HashMap<ProcKey, Counters>,
    last_disk: Option<(u64, u64)>,
}

impl Engine {
    /// Rates need two readings, so the first call returns `None`.
    pub fn tick(&mut self, now: Instant, at: i64, reading: Reading) -> Option<Snapshot> {
        let elapsed = self
            .last_at
            .map(|last| now.duration_since(last).as_secs_f64());
        self.last_at = Some(now);

        let counters = reading
            .procs
            .iter()
            .map(|p| {
                let counters = Counters {
                    cpu_ns: p.cpu_ns,
                    read: p.read_total,
                    write: p.write_total,
                    gpu_ns: p.gpu_ns,
                };
                (p.key, counters)
            })
            .collect();
        let last_procs = std::mem::replace(&mut self.last_procs, counters);
        let last_disk = std::mem::replace(&mut self.last_disk, reading.system.disk_total);
        let elapsed = elapsed.filter(|&s| s > 0.0)?;

        let groups = group_keys(&reading.procs);
        // `start` has one-second resolution, so allow for rounding down.
        let window_start = at / 1000 - elapsed.ceil() as i64 - 1;
        let procs: Vec<Proc> = reading
            .procs
            .into_iter()
            .zip(groups)
            .map(|(raw, group)| {
                let last = last_procs.get(&raw.key).copied().or_else(|| {
                    // A process born since the last reading started from zero.
                    (raw.key.start as i64 >= window_start).then_some(Counters {
                        cpu_ns: Some(0),
                        read: Some(0),
                        write: Some(0),
                        gpu_ns: Some(0),
                    })
                });
                let delta = |now: Option<u64>, then: fn(&Counters) -> Option<u64>| {
                    Some(now?.saturating_sub(last.as_ref().and_then(then)?))
                };
                let cpu = delta(raw.cpu_ns, |c| c.cpu_ns);
                let read = delta(raw.read_total, |c| c.read);
                let gpu = delta(raw.gpu_ns, |c| c.gpu_ns);
                let write = delta(raw.write_total, |c| c.write);
                Proc {
                    key: raw.key,
                    ppid: raw.ppid,
                    name: raw.name,
                    user: raw.user,
                    mine: raw.mine,
                    group,
                    usage: Usage {
                        cpu: cpu.map(|ns| (ns as f64 / 1e9 / elapsed * 100.0) as f32),
                        footprint: raw.footprint,
                        rss: raw.rss,
                        read_rate: read.map(|b| b as f64 / elapsed),
                        write_rate: write.map(|b| b as f64 / elapsed),
                        read_delta: read,
                        write_delta: write,
                        read_total: raw.read_total,
                        write_total: raw.write_total,
                        threads: raw.threads,
                        gpu: gpu.map(|ns| (ns as f64 / 1e9 / elapsed * 100.0) as f32),
                    },
                }
            })
            .collect();

        let (groups, group_index) = build_groups(&procs);
        let sys = reading.system;
        let disk_rate = |pick: fn((u64, u64)) -> u64| {
            let (now, then) = (pick(sys.disk_total?), pick(last_disk?));
            Some(now.saturating_sub(then) as f64 / elapsed)
        };
        Some(Snapshot {
            at,
            system: System {
                read_rate: disk_rate(|d| d.0),
                write_rate: disk_rate(|d| d.1),
                cpu: sys.cpu,
                cores: sys.cores,
                memory: sys.memory,
                swap_used: sys.swap_used,
                pressure: sys.pressure,
                gpu: sys.gpu,
                space: sys.space,
                sensors: sys.sensors,
            },
            procs,
            groups,
            group_index,
        })
    }
}

fn is_shell(name: &str) -> bool {
    matches!(
        name.trim_start_matches('-'),
        "zsh" | "bash" | "fish" | "sh" | "nu" | "login"
    )
}

/// Finds the group for each process.
///
/// A process joins the app bundle it lives in, or the nearest ancestor's bundle.
/// Commands typed into a terminal start their own group, otherwise everything run
/// from a shell would count towards the terminal app.
fn group_keys(procs: &[RawProc]) -> Vec<GroupKey> {
    let by_pid: HashMap<u32, usize> = procs
        .iter()
        .enumerate()
        .map(|(i, p)| (p.key.pid, i))
        .collect();
    procs
        .iter()
        .map(|start| {
            let mut current = start;
            // The depth limit guards against a cycle made by a reused PID.
            for _ in 0..64 {
                if let Some(bundle) = &current.bundle {
                    return GroupKey::App(bundle.clone());
                }
                let parent = current
                    .ppid
                    .filter(|&pid| pid > 1)
                    .and_then(|pid| by_pid.get(&pid))
                    .map(|&i| &procs[i])
                    .filter(|parent| parent.key.start <= current.key.start);
                match parent {
                    Some(p) if p.session_shell && !is_shell(&current.name) => break,
                    Some(p) => current = p,
                    None => break,
                }
            }
            GroupKey::Root(current.key)
        })
        .collect()
}

fn build_groups(procs: &[Proc]) -> (Vec<Group>, HashMap<GroupKey, usize>) {
    let mut groups: Vec<Group> = Vec::new();
    let mut index: HashMap<GroupKey, usize> = HashMap::new();
    for (i, proc) in procs.iter().enumerate() {
        let slot = *index.entry(proc.group.clone()).or_insert_with(|| {
            let name = match &proc.group {
                GroupKey::App(path) => std::path::Path::new(&**path)
                    .file_stem()
                    .map_or_else(|| path.clone(), |s| Arc::from(s.to_string_lossy())),
                GroupKey::Root(key) => procs
                    .iter()
                    .find(|p| p.key == *key)
                    .map_or_else(|| proc.name.clone(), |p| p.name.clone()),
            };
            groups.push(Group {
                key: proc.group.clone(),
                name,
                members: Vec::new(),
                hidden: 0,
                usage: Usage::default(),
            });
            groups.len() - 1
        });
        let group = &mut groups[slot];
        group.members.push(i);
        if proc.usage.footprint.is_none() {
            group.hidden += 1;
        }
        group.usage = add(group.usage, proc.usage);
    }
    (groups, index)
}

fn add(a: Usage, b: Usage) -> Usage {
    fn sum<T: std::ops::Add<Output = T>>(a: Option<T>, b: Option<T>) -> Option<T> {
        match (a, b) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        }
    }
    Usage {
        cpu: sum(a.cpu, b.cpu),
        footprint: sum(a.footprint, b.footprint),
        rss: sum(a.rss, b.rss),
        read_rate: sum(a.read_rate, b.read_rate),
        write_rate: sum(a.write_rate, b.write_rate),
        read_delta: sum(a.read_delta, b.read_delta),
        write_delta: sum(a.write_delta, b.write_delta),
        read_total: sum(a.read_total, b.read_total),
        write_total: sum(a.write_total, b.write_total),
        threads: sum(a.threads, b.threads),
        gpu: sum(a.gpu, b.gpu),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn raw(pid: u32, ppid: u32, name: &str, bundle: Option<&str>) -> RawProc {
        RawProc {
            key: ProcKey { pid, start: 100 },
            ppid: Some(ppid),
            name: name.into(),
            bundle: bundle.map(Into::into),
            user: "me".into(),
            mine: true,
            session_shell: false,
            cpu_ns: Some(0),
            footprint: Some(10),
            rss: Some(20),
            read_total: Some(0),
            write_total: Some(0),
            threads: Some(1),
            gpu_ns: None,
        }
    }

    fn reading(procs: Vec<RawProc>) -> Reading {
        Reading {
            procs,
            ..Default::default()
        }
    }

    fn two_ticks(a: Vec<RawProc>, b: Vec<RawProc>) -> Snapshot {
        let mut engine = Engine::default();
        let t0 = Instant::now();
        assert!(engine.tick(t0, 1_000_000, reading(a)).is_none());
        engine
            .tick(t0 + Duration::from_secs(2), 1_002_000, reading(b))
            .unwrap()
    }

    #[test]
    fn rates_use_elapsed_time_and_one_core_is_100() {
        let mut after = raw(5, 1, "a", None);
        after.cpu_ns = Some(3_000_000_000);
        after.read_total = Some(4096);
        let snap = two_ticks(vec![raw(5, 1, "a", None)], vec![after]);
        let usage = snap.procs[0].usage;
        assert_eq!(usage.cpu, Some(150.0));
        assert_eq!(usage.read_rate, Some(2048.0));
        assert_eq!(usage.read_delta, Some(4096));
    }

    #[test]
    fn withheld_figures_stay_unknown() {
        let mut hidden = raw(5, 1, "rootd", None);
        hidden.cpu_ns = None;
        hidden.footprint = None;
        let snap = two_ticks(vec![hidden.clone()], vec![hidden]);
        assert_eq!(snap.procs[0].usage.cpu, None);
        assert_eq!(snap.groups[0].usage.footprint, None);
        assert_eq!(snap.groups[0].hidden, 1);
    }

    #[test]
    fn reused_pid_is_a_new_process() {
        let mut old = raw(5, 1, "old", None);
        old.cpu_ns = Some(9_000_000_000);
        let mut new = raw(5, 1, "new", None);
        new.key.start = 1001;
        new.cpu_ns = Some(1_000_000_000);
        let snap = two_ticks(vec![old], vec![new]);
        assert_eq!(snap.procs[0].usage.cpu, Some(50.0));
    }

    #[test]
    fn long_running_process_seen_late_has_no_rate_yet() {
        let mut late = raw(5, 1, "late", None);
        late.read_total = Some(1 << 40);
        let snap = two_ticks(vec![], vec![late]);
        assert_eq!(snap.procs[0].usage.read_rate, None);
    }

    #[test]
    fn helpers_and_children_join_their_app() {
        let app = "/Applications/Ollama.app";
        let procs = vec![
            raw(10, 1, "Ollama", Some(app)),
            raw(11, 10, "ollama", Some(app)),
            raw(12, 11, "runner", None),
            raw(13, 1, "helper", Some(app)),
        ];
        let snap = two_ticks(procs.clone(), procs);
        assert_eq!(snap.groups.len(), 1);
        assert_eq!(&*snap.groups[0].name, "Ollama");
        assert_eq!(snap.groups[0].members.len(), 4);
        assert_eq!(snap.groups[0].usage.footprint, Some(40));
    }

    #[test]
    fn terminal_commands_get_their_own_group() {
        let mut shell = raw(21, 20, "zsh", None);
        shell.session_shell = true;
        let procs = vec![
            raw(20, 1, "Terminal", Some("/System/Terminal.app")),
            shell,
            raw(22, 21, "cargo", None),
            raw(23, 22, "rustc", None),
        ];
        let snap = two_ticks(procs.clone(), procs);
        let sizes: Vec<_> = snap
            .groups
            .iter()
            .map(|g| (&*g.name, g.members.len()))
            .collect();
        assert_eq!(sizes, [("Terminal", 2), ("cargo", 2)]);
    }

    #[test]
    fn history_keeps_sixty_points_and_forgets_exited() {
        let snap = two_ticks(vec![raw(5, 1, "a", None)], vec![raw(5, 1, "a", None)]);
        let target = Target::Process(snap.procs[0].key);
        let mut history = History::default();
        for _ in 0..70 {
            history.push(&snap);
        }
        assert_eq!(history.get(&target).len(), HISTORY);
        let mut empty = snap;
        empty.procs.clear();
        empty.groups.clear();
        history.push(&empty);
        assert!(history.get(&target).is_empty());
    }
}
