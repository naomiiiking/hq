//! Drives the whole window without a screen, against a temporary database.
//! Set `HQ_SHOTS=/some/dir` to save pictures along the way.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use eframe::egui::{Key, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use hq::collector::worker::Collector;
use hq::collector::*;
use hq::store::Store;
use hq::ui::App;

/// A small made-up Mac whose Ollama can be told to quit.
struct Fake {
    ticks: u64,
    ollama: Arc<AtomicBool>,
    work: Arc<AtomicU64>,
}

impl Platform for Fake {
    fn read(&mut self) -> Reading {
        self.ticks += 1;
        let t = self.ticks;
        let wave = (t as f64 * 0.7).sin() * 0.5 + 0.5;
        let start = 1_700_000_000;
        let proc =
            |pid: u32, ppid: u32, name: &str, app: Option<&str>, cpu: u64, mb: u64| RawProc {
                key: ProcKey { pid, start },
                ppid: Some(ppid),
                name: name.into(),
                bundle: app.map(Into::into),
                user: "naomi".into(),
                mine: true,
                session_shell: false,
                cpu_ns: Some(cpu * t * 10_000_000),
                footprint: Some(mb << 20),
                rss: Some((mb * 3) << 20),
                read_total: Some(t * cpu * 200_000),
                write_total: Some(t * mb * 1000),
                threads: Some(12),
                gpu_ns: (cpu > 50).then_some(t * 300_000_000),
            };
        let mut procs = vec![];
        if self.ollama.load(Ordering::Relaxed) {
            let app = Some("/Applications/Ollama.app");
            let work = self.work.load(Ordering::Relaxed);
            procs.push(proc(1042, 1, "Ollama", app, 1, 46));
            procs.push(proc(1090, 1042, "ollama", app, 4, 120));
            procs.push(proc(
                1200,
                1090,
                "ollama runner",
                None,
                work,
                5200 + (wave * 900.0) as u64,
            ));
        }
        let mut hidden = proc(300, 1, "rootd", None, 0, 0);
        (hidden.cpu_ns, hidden.footprint, hidden.rss, hidden.threads) = (None, None, None, None);
        (hidden.read_total, hidden.write_total, hidden.mine) = (None, None, false);
        procs.push(hidden);
        for (i, name) in [
            "Finder",
            "Dock",
            "Rex",
            "Dia",
            "Spotify",
            "mds",
            "fseventsd",
            "editor",
        ]
        .iter()
        .enumerate()
        {
            procs.push(proc(
                2000 + i as u32,
                1,
                name,
                None,
                3 * i as u64,
                40 * (i as u64 + 1),
            ));
        }
        Reading {
            system: RawSystem {
                cpu: Some(20.0 + 40.0 * wave as f32),
                cores: (0..10).map(|i| ((i * 37 + t * 11) % 100) as f32).collect(),
                memory: Some(Memory {
                    total: 32 << 30,
                    used: 18 << 30,
                    wired: 2 << 30,
                    compressed: 400 << 20,
                }),
                swap_used: Some((t * 10) << 20),
                pressure: Some(Pressure::Normal),
                gpu: Some(Gpu {
                    percent: 80.0 * wave as f32,
                    memory: Some(300 << 20),
                }),
                disk_total: Some((t * 90_000_000, t * 4_000_000)),
                space: Some(Space {
                    free: 47_000_000_000,
                    total: 494_000_000_000,
                }),
                sensors: Sensors {
                    cpu_temperature: Some(102.4),
                    gpu_temperature: Some(74.0),
                    fan_rpm: Some(4401.8),
                    watts: Some(104.0),
                },
            },
            procs,
        }
    }
}

struct Bench {
    harness: Harness<'static, App>,
    ollama: Arc<AtomicBool>,
    work: Arc<AtomicU64>,
}

fn open(db: &Path) -> Bench {
    open_sized(db, 1280.0, 840.0)
}

fn open_sized(db: &Path, width: f32, height: f32) -> Bench {
    let store = Store::open(db).unwrap();
    let ollama = Arc::new(AtomicBool::new(true));
    let work = Arc::new(AtomicU64::new(180));
    let fake = Fake {
        ticks: 0,
        ollama: ollama.clone(),
        work: work.clone(),
    };
    let collector = Collector::start(Box::new(fake), store.reopen().unwrap(), || {});
    let mut app = None;
    let mut parts = Some((store, collector));
    let ctx = eframe::egui::Context::default();
    if let Some((store, collector)) = parts.take() {
        app = Some(App::new(&ctx, store, collector).unwrap());
    }
    let harness = Harness::builder()
        .with_size(vec2(width, height))
        .with_pixels_per_point(2.0)
        .with_context_setup(hq::ui::theme::install)
        .wgpu()
        .build_ui_state(|ui, app: &mut App| app.show(ui), app.unwrap());
    let mut bench = Bench {
        harness,
        ollama,
        work,
    };
    bench.wait("10 cores");
    bench
}

impl Bench {
    /// Runs frames until some text shows up.
    fn wait(&mut self, text: &str) {
        let limit = Instant::now() + Duration::from_secs(8);
        while self
            .harness
            .query_all_by_label_contains(text)
            .next()
            .is_none()
        {
            assert!(Instant::now() < limit, "never saw {text:?}");
            std::thread::sleep(Duration::from_millis(50));
            self.harness.run_ok();
        }
    }

    fn click(&mut self, label: &str) {
        self.harness.get_by_label(label).click();
        self.harness.run_ok();
    }

    fn has(&self, label: &str) -> bool {
        self.harness.query_all_by_label(label).next().is_some()
    }

    fn typing(&mut self, text: &str) {
        self.harness.event(eframe::egui::Event::Text(text.into()));
        self.harness.run_ok();
    }

    fn press(&mut self, key: Key) {
        self.harness.key_press(key);
        self.harness.run_ok();
    }

    fn add_card(&mut self, column: usize, text: &str) {
        let links: Vec<_> = self.harness.get_all_by_label("Add card").collect();
        links[column].click();
        self.harness.run_ok();
        self.typing(text);
        self.press(Key::Enter);
        assert!(self.has(text), "{text:?} was not added");
    }

    fn seconds(&mut self, seconds: f32) {
        let end = Instant::now() + Duration::from_secs_f32(seconds);
        while Instant::now() < end {
            std::thread::sleep(Duration::from_millis(100));
            self.harness.run_ok();
        }
    }

    fn shot(&mut self, name: &str) {
        if let Some(dir) = std::env::var_os("HQ_SHOTS") {
            self.harness.run_ok();
            let image = self.harness.render().unwrap();
            image
                .save(PathBuf::from(dir).join(format!("{name}.png")))
                .unwrap();
        }
    }
}

fn texts(db: &Path, column: usize) -> Vec<String> {
    let cards = Store::open(db).unwrap().cards().unwrap();
    let cards = cards.into_iter().filter(|c| c.column == column);
    cards.map(|c| c.text).collect()
}

#[test]
fn board_adds_drags_deletes_undoes_and_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.sqlite3");
    let mut b = open(&db);
    b.shot("board-empty");
    for text in ["102 °C", "74 °C", "fans 4402 rpm", "104 W"] {
        assert!(b.has(text), "{text} is missing");
    }
    b.add_card(0, "Compare llama3.2 3b and 8b on the same prompt");
    b.add_card(0, "Write up results");
    b.add_card(1, "Build hq v0");
    assert_eq!(texts(&db, 0).len(), 2);

    // Drag "Write up results" to the top of Doing.
    let from = b.harness.get_by_label("Write up results").rect().center();
    let onto = b.harness.get_by_label("Build hq v0").rect();
    b.harness.drag_at(from);
    b.harness.run_ok();
    for step in 1..=5 {
        let to = onto.center_top() + vec2(0.0, 4.0);
        b.harness.hover_at(from + (to - from) * (step as f32 / 5.0));
        b.harness.run_ok();
    }
    b.shot("board-drag");
    b.harness.drop_at(onto.center_top() + vec2(0.0, 4.0));
    b.harness.run_ok();
    assert_eq!(texts(&db, 1), ["Write up results", "Build hq v0"]);

    // Delete and undo.
    b.harness.get_by_label("Build hq v0").hover();
    b.harness.run_ok();
    b.click("Delete card");
    assert_eq!(texts(&db, 1), ["Write up results"]);
    b.shot("board-undo");
    b.click("Undo");
    assert_eq!(texts(&db, 1), ["Write up results", "Build hq v0"]);

    // Edit in place.
    b.click("Build hq v0");
    b.press(Key::End);
    b.typing(", then use it");
    b.press(Key::Enter);
    assert!(texts(&db, 1)[1].ends_with("then use it"));

    // Rename a column.
    b.click("Rename column Done");
    b.harness
        .key_press_modifiers(eframe::egui::Modifiers::COMMAND, Key::A);
    b.harness.run_ok();
    b.typing("Shipped");
    b.press(Key::Enter);
    drop(b);

    let mut b = open(&db);
    assert!(b.has("Rename column Shipped"));
    assert!(b.has("Write up results"));
    b.shot("board");
}

#[test]
fn board_tags_filter_and_keep_hidden_cards_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.sqlite3");
    let mut b = open(&db);
    let tag = |b: &mut Bench, card: &str, tags: &str| {
        b.click(card);
        b.click("Card tags");
        assert!(b.has("Card tags"), "clicking the tags keeps the card open");
        b.typing(tags);
        b.shot("tags-editing");
        b.press(Key::Enter);
        assert!(!b.has("Card tags"));
    };
    for text in ["Fix login", "Buy milk", "Polish icons"] {
        b.add_card(0, text);
    }
    tag(&mut b, "Fix login", "#Bug ui");
    tag(&mut b, "Polish icons", "ui");
    b.shot("tags");

    b.click("Show cards tagged ui");
    assert!(b.has("Fix login, tagged bug, ui") && b.has("Polish icons, tagged ui"));
    assert!(!b.has("Buy milk"));
    b.shot("tags-filtered");

    // Dragging past a hidden card.
    let from = b
        .harness
        .get_by_label("Polish icons, tagged ui")
        .rect()
        .center();
    let onto = b.harness.get_by_label("Fix login, tagged bug, ui").rect();
    let to = onto.center_top() + vec2(0.0, 4.0);
    b.harness.drag_at(from);
    b.harness.run_ok();
    for step in 1..=5 {
        b.harness.hover_at(from + (to - from) * (step as f32 / 5.0));
        b.harness.run_ok();
    }
    b.harness.drop_at(to);
    b.harness.run_ok();
    assert_eq!(texts(&db, 0), ["Polish icons", "Fix login", "Buy milk"]);

    // A card added while filtering stays on show.
    let link = b.harness.get_all_by_label("Add card").nth(1).unwrap();
    link.click();
    b.harness.run_ok();
    b.typing("New idea");
    // Tab reaches the tags too.
    b.press(Key::Tab);
    b.press(Key::End);
    b.typing(" later");
    b.press(Key::Enter);
    assert!(b.has("New idea, tagged ui, later"));

    b.click("Clear filter");
    assert!(b.has("Buy milk"));
    drop(b);

    let mut b = open(&db);
    b.click("Show cards tagged bug");
    assert!(b.has("Fix login, tagged bug, ui") && !b.has("Polish icons, tagged ui"));
}

#[test]
fn processes_group_filter_and_keep_the_selection() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = open(&dir.path().join("t.sqlite3"));
    b.click("RAM: show processes using the most");
    b.click("Open Ollama");
    assert!(b.has("ollama runner"));
    let name = b.harness.get_all_by_label("Ollama").next().unwrap();
    name.click();
    b.harness.run_ok();
    b.seconds(3.0);
    assert!(b.has("Start profiling"));
    assert!(
        b.has("RSS (approx.)"),
        "group RSS is labelled as approximate"
    );
    b.shot("processes");

    b.click("Filter by name or PID");
    b.typing("editor");
    b.seconds(1.2);
    assert!(!b.has("Finder"), "filtered out");
    // The selection survives being filtered out of the list.
    assert!(b.has("RSS (approx.)"));
    b.shot("processes-filtered");
}

#[test]
fn profiles_record_stop_on_exit_and_compare() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.sqlite3");
    let mut b = open(&db);
    b.add_card(0, "Benchmark");
    b.click("Profiles");
    assert!(b.has("No profiles yet"));
    b.shot("profiles-empty");

    b.click("CPU: show processes using the most");
    b.harness.get_all_by_label("Ollama").next().unwrap().click();
    b.harness.run_ok();
    b.seconds(1.5);
    b.click("Start profiling");
    b.shot("dialog");
    b.harness
        .key_press_modifiers(eframe::egui::Modifiers::COMMAND, Key::A);
    b.harness.run_ok();
    b.typing("Baseline");
    b.click("Start");
    b.wait("Recording");
    b.seconds(4.0);
    b.shot("recording");
    b.click("Stop");
    b.wait("Profile saved: Baseline");

    // The second run works harder, and ends because Ollama quits.
    b.work.store(400, Ordering::Relaxed);
    b.seconds(1.5);
    b.click("Start profiling");
    b.harness
        .key_press_modifiers(eframe::egui::Modifiers::COMMAND, Key::A);
    b.harness.run_ok();
    b.typing("Bigger model");
    b.click("Start");
    b.wait("Recording");
    b.seconds(3.0);
    b.ollama.store(false, Ordering::Relaxed);
    b.wait("Profile saved: Bigger model");
    assert!(b.has("Exited"));
    b.click("View");
    b.seconds(0.3);
    b.shot("profile");
    b.click("Run Baseline");
    b.wait("Side by side");
    b.shot("compare");

    let runs = Store::open(&db).unwrap().runs().unwrap();
    assert_eq!(runs[0].end_reason, "process exited");
    assert_eq!(runs[1].end_reason, "stopped");
    let samples = Store::open(&db).unwrap().samples(&runs[1]).unwrap().len();
    assert!((4..=7).contains(&samples), "{samples} samples in about 4 s");
    // Ollama settles at 185% and then 405%. Anything higher leaked in from before the run.
    for (run, expected) in [(&runs[1], 185.0), (&runs[0], 405.0)] {
        let average = run.summary.cpu_avg.unwrap();
        assert!(
            (average - expected).abs() < 25.0,
            "{average} is not about {expected}"
        );
    }
    assert!(runs[1].summary.swap_growth.is_some_and(|v| v > 0));
}

#[test]
fn quitting_while_recording_keeps_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.sqlite3");
    let mut b = open(&db);
    b.click("Processes");
    b.harness.get_all_by_label("Ollama").next().unwrap().click();
    b.harness.run_ok();
    b.click("Start profiling");
    b.click("Start");
    b.wait("Recording");
    b.seconds(1.5);
    drop(b);
    let runs = Store::open(&db).unwrap().runs().unwrap();
    assert_eq!(runs[0].end_reason, "app quit");
}

#[test]
fn smallest_window_still_fits() {
    let dir = tempfile::tempdir().unwrap();
    let mut b = open_sized(&dir.path().join("t.sqlite3"), 1040.0, 720.0);
    b.shot("small-board");
    // The widest figures stay clear of each other in the narrowest panel.
    let fans = b.harness.get_by_label("fans 4402 rpm").rect();
    assert!(fans.right() < b.harness.get_by_label("104 W").rect().left());
    b.click("Processes");
    b.harness.get_all_by_label("Ollama").next().unwrap().click();
    b.harness.run_ok();
    b.shot("small-processes");
    let button = b.harness.get_by_label("Start profiling").rect();
    assert!(button.right() <= 1040.0 && button.bottom() <= 720.0);
    // The list must end above the detail panel. The table also lays out one row past its end,
    // which is clipped, so that one may reach further.
    let limit = button.top() + 36.0;
    for name in ["Finder", "Dock", "Rex", "Dia", "Spotify", "mds"] {
        for row in b.harness.query_all_by_label(name) {
            assert!(row.rect().top() < limit, "{name} runs under the panel");
        }
    }
}
