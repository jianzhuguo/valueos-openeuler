//! Linux adapter demo: wire ValueOSRuntime to real scheduling backends.
//!
//! Pipeline:
//!
//! ```text
//! EbpfCollector ──events──▶ LinuxTaskSource ──TaskContext──┐
//!                                                           ▼
//!                                              ValueOSRuntime (core)
//!                                                           │
//!                                              ScheduleDecision
//!                                                           ▼
//!               ├─ SchedExtBackend ──BPF maps──▶ kernel policy   (L3)
//!               ├─ NiceBackend ────setnice────▶ per-task nice    (L2)
//!               └─ CgroupBackend ──cpu.weight─▶ per-task cgroup  (L2)
//! ```
//!
//! Select the actuation path with `--apply sched-ext|nice|cgroup`. Runs
//! off-kernel with a mock event feed when the real BPF program is not
//! available, so the same binary works on any host for development.

use std::sync::{Arc, Mutex};

use clap::{Parser, ValueEnum};
use tokio::sync::mpsc;

use valueos_core::backend::{BackendError, ScheduleBackend, TaskId};
use valueos_ebpf::backend::{LinuxTaskSource, SchedExtBackend};
use valueos_ebpf::collector::{CollectorConfig, EbpfCollector};
use valueos_ebpf::types::{EventType, TaskEvent};
use valueos_scheduler::{SchedulerConfig, ValueOSRuntime, ValueOSScheduler};
use valueos_userspace::{CgroupBackend, NiceBackend};

/// How scheduling decisions reach the OS.
#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
enum ApplyKind {
    /// L3 path: SCHED_EXT wire table (in-memory + BPF flush)
    SchedExt,
    /// L2 bypass: per-task nice(2) values
    Nice,
    /// L2 bypass: per-task cgroup v2 cpu.weight
    Cgroup,
}

#[derive(Parser, Debug)]
#[command(
    name = "valueos-linux-demo",
    about = "Linux adapter demo for ValueOS (eBPF + SCHED_EXT + L2 nice/cgroup)",
    long_about = None
)]
struct Cli {
    /// Number of scheduling ticks to run (0 = run until Ctrl+C)
    #[arg(short, long, default_value_t = 5)]
    ticks: u64,

    /// Seconds between ticks
    #[arg(short, long, default_value_t = 1)]
    interval: u64,

    /// Force the mock event feed even on Linux
    #[arg(long, default_value_t = false)]
    mock: bool,

    /// BPF program path used by the real collector on Linux
    #[arg(long, default_value = "/usr/lib/valueos/valueos_bpf.o")]
    bpf_program: String,

    /// How decisions reach the OS: sched-ext (L3), nice or cgroup (L2 bypass)
    #[arg(long, value_enum, default_value_t = ApplyKind::SchedExt)]
    apply: ApplyKind,

    /// Force dry-run for the nice/cgroup backends (record only, no OS calls)
    #[arg(long, default_value_t = false)]
    dry_run: bool,

    /// Comma-separated real pids to drive through the mock feed (implies --mock)
    #[arg(long)]
    pids: Option<String>,
}

/// One of the pluggable schedule backends, shared with the demo printer.
enum BackendKind {
    SchedExt(SchedExtBackend),
    Nice(NiceBackend),
    Cgroup(CgroupBackend),
}

#[derive(Clone)]
struct SharedBackend {
    inner: Arc<Mutex<BackendKind>>,
}

impl SharedBackend {
    fn new(kind: BackendKind) -> Self {
        Self {
            inner: Arc::new(Mutex::new(kind)),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BackendKind> {
        self.inner.lock().expect("backend lock poisoned")
    }

    fn label(&self) -> &'static str {
        match &*self.lock() {
            BackendKind::SchedExt(_) => "SchedExtBackend (in-memory + BPF flush)",
            BackendKind::Nice(b) if b.is_dry_run() => "NiceBackend (dry-run)",
            BackendKind::Nice(_) => "NiceBackend (setnice)",
            BackendKind::Cgroup(b) if b.is_dry_run() => "CgroupBackend (dry-run)",
            BackendKind::Cgroup(_) => "CgroupBackend (cpu.weight)",
        }
    }
}

impl ScheduleBackend for SharedBackend {
    fn apply(
        &mut self,
        decision: &valueos_core::types::ScheduleDecision,
    ) -> Result<(), BackendError> {
        match &mut *self.lock() {
            BackendKind::SchedExt(b) => b.apply(decision),
            BackendKind::Nice(b) => b.apply(decision),
            BackendKind::Cgroup(b) => b.apply(decision),
        }
    }

    fn refresh_scores(&mut self, scores: &[(TaskId, f64)]) -> Result<(), BackendError> {
        match &mut *self.lock() {
            BackendKind::SchedExt(b) => b.refresh_scores(scores),
            BackendKind::Nice(b) => b.refresh_scores(scores),
            BackendKind::Cgroup(b) => b.refresh_scores(scores),
        }
    }
}

fn build_backend(cli: &Cli) -> BackendKind {
    match (cli.apply, cli.dry_run) {
        (ApplyKind::SchedExt, _) => BackendKind::SchedExt(SchedExtBackend::new()),
        (ApplyKind::Nice, true) => BackendKind::Nice(NiceBackend::dry_run()),
        (ApplyKind::Nice, false) => BackendKind::Nice(NiceBackend::new()),
        (ApplyKind::Cgroup, true) => BackendKind::Cgroup(CgroupBackend::dry_run()),
        (ApplyKind::Cgroup, false) => BackendKind::Cgroup(CgroupBackend::new()),
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    println!("ValueOS Linux adapter demo");
    println!("==========================");
    println!();

    let scheduler = ValueOSScheduler::new(SchedulerConfig::default())?;
    println!("Assessment engine : {}", scheduler.assessor_name());

    let (source, feed_label) = build_task_source(&cli).await?;
    let backend = SharedBackend::new(build_backend(&cli));
    let backend_view = backend.clone();

    println!("Task source       : {feed_label}");
    println!("Schedule backend  : {}", backend.label());
    println!();

    let mut runtime = ValueOSRuntime::new(scheduler, Box::new(source), Box::new(backend));

    let mut remaining = cli.ticks;
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(cli.interval.max(1)));
    interval.tick().await; // immediate first tick

    loop {
        if cli.ticks != 0 && remaining == 0 {
            break;
        }

        let report = runtime.tick()?;
        let status = runtime.status();

        println!(
            "[tick {:>3}] sampled={:<3} applied={:<3} scores={:<3} active_tasks={} avg_infer={:.2}ms",
            report.tick,
            report.sampled,
            report.applied,
            report.scores_refreshed,
            status.active_tasks,
            status.avg_inference_latency_ms
        );

        print_policy_table(&backend_view);

        if cli.ticks != 0 {
            remaining -= 1;
            if remaining == 0 {
                break;
            }
        }

        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                println!();
                println!("Interrupted.");
                break;
            }
            _ = interval.tick() => {}
        }
    }

    println!();
    println!("Done. {} ticks completed.", runtime.ticks_completed());
    match cli.apply {
        ApplyKind::SchedExt => {
            println!(
                "Next step on a real host: load valueos_bpf.o and call SchedExtBackend::flush_to_bpf."
            );
        }
        ApplyKind::Nice | ApplyKind::Cgroup => {
            println!(
                "Next step on a real host: drop --dry-run (boosts need root/CAP_SYS_NICE) and \
                 measure the win with scripts/l2-nice-bench.sh."
            );
        }
    }
    Ok(())
}

/// Build the task source: real eBPF collector if available, otherwise mock feed.
async fn build_task_source(cli: &Cli) -> anyhow::Result<(LinuxTaskSource, String)> {
    let mut source = LinuxTaskSource::new();
    let mock_pids = parse_pids(cli.pids.as_deref())?;

    if !cli.mock && mock_pids.is_none() {
        let config = CollectorConfig {
            bpf_program: cli.bpf_program.clone(),
            ..CollectorConfig::default()
        };
        let mut collector = EbpfCollector::new(config);
        match collector.start().await {
            Ok(rx) => {
                source.attach_events(rx);
                return Ok((source, format!("EbpfCollector ({})", cli.bpf_program)));
            }
            Err(err) => {
                tracing::warn!("eBPF collector unavailable, falling back to mock feed: {err:#}");
                println!("  ! eBPF collector unavailable ({err:#})");
                println!("  ! falling back to mock event feed");
            }
        }
    }

    let (tx, rx) = mpsc::channel::<TaskEvent>(256);
    source.attach_events(rx);
    let pids = mock_pids.unwrap_or_else(|| vec![2101, 2102, 2103]);
    spawn_mock_events(tx, pids.clone());
    let label = if cli.pids.is_some() {
        format!("Mock event feed over real pids {pids:?}")
    } else {
        "Mock event feed (development)".to_string()
    };
    Ok((source, label))
}

fn parse_pids(spec: Option<&str>) -> anyhow::Result<Option<Vec<u32>>> {
    let Some(spec) = spec else {
        return Ok(None);
    };
    let mut pids = Vec::new();
    for part in spec.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let pid: u32 = part
            .parse()
            .map_err(|_| anyhow::anyhow!("--pids expects comma-separated pids, got '{part}'"))?;
        pids.push(pid);
    }
    if pids.is_empty() {
        anyhow::bail!("--pids is empty");
    }
    Ok(Some(pids))
}

/// Emit a small workload continuously so each tick has tasks to schedule.
fn spawn_mock_events(tx: mpsc::Sender<TaskEvent>, pids: Vec<u32>) {
    tokio::spawn(async move {
        // (cpu_usage_x10000, memory_pages, io_wait_us) profiles cycled over pids.
        let profiles = [
            (8500u32, 1024u64, 500u64),
            (5000, 2048, 1_000),
            (1_000, 512, 8_000),
        ];
        let mut tick = 0u64;
        loop {
            let ts = tick * 1_000_000;
            for (i, pid) in pids.iter().enumerate() {
                let (cpu, mem, io) = profiles[i % profiles.len()];
                if tx.send(mock_event(*pid, cpu, mem, io, ts)).await.is_err() {
                    return;
                }
            }
            tick += 1;
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
    });
}

fn mock_event(
    pid: u32,
    cpu_usage_x10000: u32,
    memory_pages: u64,
    io_wait_us: u64,
    timestamp_ns: u64,
) -> TaskEvent {
    TaskEvent {
        pid,
        priority: 120,
        timestamp_ns,
        cpu_usage_x10000,
        memory_pages,
        io_wait_us,
        event_type: EventType::SchedSwitch,
    }
}

/// Print the policy table the selected backend is feeding.
fn print_policy_table(backend: &SharedBackend) {
    match &*backend.lock() {
        BackendKind::SchedExt(b) => print_sched_ext_table(b),
        BackendKind::Nice(b) => print_nice_table(b),
        BackendKind::Cgroup(b) => print_cgroup_table(b),
    }
}

/// Print the SCHED_EXT wire table the kernel policy would consume.
fn print_sched_ext_table(backend: &SchedExtBackend) {
    let mut rows: Vec<_> = backend.decisions().collect();
    if rows.is_empty() {
        return;
    }
    rows.sort_by_key(|d| d.pid);
    println!("                 ┌──────┬──────────┬────────────┬──────────────┐");
    println!("                 │ pid  │ priority │ slice_us   │ density      │");
    println!("                 ├──────┼──────────┼────────────┼──────────────┤");
    for d in rows {
        println!(
            "                 │ {:<4} │ {:<8} │ {:<10} │ {:.4}        │",
            d.pid,
            d.priority,
            d.slice_us,
            d.density_x10000 as f64 / 10000.0
        );
    }
    println!("                 └──────┴──────────┴────────────┴──────────────┘");
}

/// Print the nice values the L2 backend set (or planned to set).
fn print_nice_table(backend: &NiceBackend) {
    let mut rows: Vec<_> = backend.records().collect();
    if rows.is_empty() {
        return;
    }
    rows.sort_by_key(|r| r.pid);
    println!("                 ┌──────┬───────────┬──────┬──────────┬──────────────┐");
    println!("                 │ pid  │ priority  │ nice │ slice_ms │ outcome      │");
    println!("                 ├──────┼───────────┼──────┼──────────┼──────────────┤");
    for r in rows {
        println!(
            "                 │ {:<4} │ {:<9} │ {:>4} │ {:<8} │ {:<12} │",
            r.pid,
            format!("{:?}", r.priority),
            r.nice,
            r.time_slice_ms
                .map(|s| s.to_string())
                .unwrap_or_else(|| "-".into()),
            truncate(&r.outcome.to_string(), 12)
        );
    }
    println!("                 └──────┴───────────┴──────┴──────────┴──────────────┘");
    if backend.failed_count() > 0 {
        println!(
            "                 {} task(s) refused by the OS (see records)",
            backend.failed_count()
        );
    }
}

/// Print the cgroup cpu.weight table the L2 backend set (or planned to set).
fn print_cgroup_table(backend: &CgroupBackend) {
    let mut rows: Vec<_> = backend.records().collect();
    if rows.is_empty() {
        return;
    }
    rows.sort_by_key(|r| r.pid);
    println!("                 ┌──────┬───────────┬────────────┬──────────────┐");
    println!("                 │ pid  │ priority  │ cpu.weight │ outcome      │");
    println!("                 ├──────┼───────────┼────────────┼──────────────┤");
    for r in rows {
        println!(
            "                 │ {:<4} │ {:<9} │ {:<10} │ {:<12} │",
            r.pid,
            format!("{:?}", r.priority),
            r.cpu_weight,
            truncate(&r.outcome.to_string(), 12)
        );
    }
    println!("                 └──────┴───────────┴────────────┴──────────────┘");
    if backend.failed_count() > 0 {
        println!(
            "                 {} task(s) refused by the OS (see records)",
            backend.failed_count()
        );
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}
