//! Linux adapter demo: wire ValueOSRuntime to eBPF collection + SCHED_EXT policy.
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
//! SchedExtBackend ──BPF maps──▶ kernel policy (sched_ext dispatch)
//! ```
//!
//! Runs off-kernel with a mock event feed when the real BPF program is not
//! available, so the same binary works on any host for development.

use std::sync::{Arc, Mutex};

use clap::Parser;
use tokio::sync::mpsc;

use valueos_core::backend::{BackendError, ScheduleBackend, TaskId};
use valueos_ebpf::backend::{LinuxTaskSource, SchedExtBackend};
use valueos_ebpf::collector::{CollectorConfig, EbpfCollector};
use valueos_ebpf::types::{EventType, TaskEvent};
use valueos_scheduler::{SchedulerConfig, ValueOSRuntime, ValueOSScheduler};

#[derive(Parser, Debug)]
#[command(
    name = "valueos-linux-demo",
    about = "Linux adapter demo for ValueOS (eBPF + SCHED_EXT)",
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
}

/// Shared handle to [`SchedExtBackend`] so the demo can inspect policy
/// traffic after each runtime tick (the runtime owns a `Box<dyn ScheduleBackend>`).
#[derive(Clone)]
struct SharedSchedExtBackend {
    inner: Arc<Mutex<SchedExtBackend>>,
}

impl SharedSchedExtBackend {
    fn new(backend: SchedExtBackend) -> Self {
        Self {
            inner: Arc::new(Mutex::new(backend)),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SchedExtBackend> {
        self.inner.lock().expect("backend lock poisoned")
    }
}

impl ScheduleBackend for SharedSchedExtBackend {
    fn apply(
        &mut self,
        decision: &valueos_core::types::ScheduleDecision,
    ) -> Result<(), BackendError> {
        self.lock().apply(decision)
    }

    fn refresh_scores(&mut self, scores: &[(TaskId, f64)]) -> Result<(), BackendError> {
        self.lock().refresh_scores(scores)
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
    let backend = SharedSchedExtBackend::new(SchedExtBackend::new());
    let backend_view = backend.clone();

    println!("Task source       : {feed_label}");
    println!("Schedule backend  : SchedExtBackend (in-memory + BPF flush)");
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
    println!(
        "Next step on a real host: load valueos_bpf.o and call SchedExtBackend::flush_to_bpf."
    );
    Ok(())
}

/// Build the task source: real eBPF collector if available, otherwise mock feed.
async fn build_task_source(cli: &Cli) -> anyhow::Result<(LinuxTaskSource, String)> {
    let mut source = LinuxTaskSource::new();

    if !cli.mock {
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
    spawn_mock_events(tx);
    Ok((source, "Mock event feed (development)".to_string()))
}

/// Emit a small workload continuously so each tick has tasks to schedule.
fn spawn_mock_events(tx: mpsc::Sender<TaskEvent>) {
    tokio::spawn(async move {
        let mut tick = 0u64;
        loop {
            let ts = tick * 1_000_000;
            let events = [
                mock_event(2101, 8500, 1024, 500, ts),
                mock_event(2102, 5000, 2048, 1_000, ts),
                mock_event(2103, 1_000, 512, 8_000, ts),
            ];
            for event in events {
                if tx.send(event).await.is_err() {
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

/// Print the SCHED_EXT wire table the kernel policy would consume.
fn print_policy_table(backend: &SharedSchedExtBackend) {
    let guard = backend.lock();
    let mut rows: Vec<_> = guard.decisions().collect();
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
