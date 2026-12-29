use eframe::egui::{ViewportBuilder, vec2};
use hq::collector::mac::Mac;
use hq::collector::worker::Collector;
use hq::collector::{Platform, engine::Engine, now_ms};
use hq::format::{DASH, fans, percent, rate, size, storage, temperature, watts};
use hq::store::{Store, default_path};
use hq::ui::App;

fn main() -> eframe::Result {
    if std::env::args().any(|a| a == "--probe") {
        probe();
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("hq")
            .with_inner_size(vec2(1280.0, 900.0))
            .with_min_inner_size(vec2(1040.0, 720.0)),
        ..Default::default()
    };
    eframe::run_native(
        "hq",
        options,
        Box::new(|cc| {
            let path = default_path();
            let store = Store::open(&path)
                .map_err(|e| format!("Could not open {}: {e}", path.display()))?;
            store.close_interrupted_runs()?;
            let ctx = cc.egui_ctx.clone();
            let collector = Collector::start(Box::new(Mac::new()?), store.reopen()?, move || {
                // `request_repaint` would draw two frames each time.
                ctx.request_repaint_after(std::time::Duration::from_millis(1));
            });
            Ok(Box::new(App::new(&cc.egui_ctx, store, collector)?))
        }),
    )
}

/// Prints every data source once, to check them without the window.
fn probe() {
    let mut mac = Mac::new().expect("could not read this Mac");
    let mut engine = Engine::default();
    engine.tick(std::time::Instant::now(), now_ms(), mac.read());
    std::thread::sleep(std::time::Duration::from_secs(1));
    let started = std::time::Instant::now();
    let reading = mac.read();
    let took = started.elapsed();
    let snap = engine
        .tick(started, now_ms(), reading)
        .expect("second reading");
    let s = &snap.system;
    println!(
        "CPU    {}  cores {:.0?}",
        percent(s.cpu.map(f64::from)),
        s.cores
    );
    if let Some(m) = s.memory {
        println!(
            "RAM    {} of {}, wired {}, compressed {}",
            size(Some(m.used)),
            size(Some(m.total)),
            size(Some(m.wired)),
            size(Some(m.compressed))
        );
    }
    println!(
        "       swap {}, pressure {}",
        size(s.swap_used),
        s.pressure.map_or(DASH, |p| p.label())
    );
    match s.gpu {
        Some(g) => println!("GPU    {:.0}%, {} in use", g.percent, size(g.memory)),
        None => println!("GPU    unavailable"),
    }
    println!(
        "SSD    read {}, write {}",
        rate(s.read_rate),
        rate(s.write_rate)
    );
    if let Some(space) = s.space {
        println!(
            "       {} free of {}",
            storage(space.free),
            storage(space.total)
        );
    }
    let sensors = s.sensors;
    println!(
        "Heat   CPU {}, GPU {}",
        temperature(sensors.cpu_temperature),
        temperature(sensors.gpu_temperature)
    );
    println!(
        "Power  {}, {}",
        watts(sensors.watts),
        sensors.fan_rpm.map_or("no fans".into(), fans)
    );
    let hidden = snap
        .procs
        .iter()
        .filter(|p| p.usage.footprint.is_none())
        .count();
    println!(
        "Procs  {} in {} groups, {hidden} withheld by macOS, read in {took:.1?}\n",
        snap.procs.len(),
        snap.groups.len()
    );
    let mut groups: Vec<_> = snap.groups.iter().collect();
    groups.sort_by_key(|g| std::cmp::Reverse(g.usage.footprint));
    println!(
        "{:<28}{:>4}{:>9}{:>9}{:>10}{:>10}{:>11}{:>11}",
        "Group", "n", "CPU", "GPU", "RAM", "RSS", "Read", "Write"
    );
    for g in groups.iter().take(20) {
        let u = g.usage;
        println!(
            "{:<28.27}{:>4}{:>9}{:>9}{:>10}{:>10}{:>11}{:>11}",
            g.name,
            g.members.len(),
            percent(u.cpu.map(f64::from)),
            percent(u.gpu.map(f64::from)),
            size(u.footprint),
            size(u.rss),
            rate(u.read_rate),
            rate(u.write_rate)
        );
    }
}
