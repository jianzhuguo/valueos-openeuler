//! Linux implementations of the valueos-core integration contract.
//!
//! These adapters sample tasks and apply decisions only. Scoring stays in
//! core (`ValueAssessor`, density formula); this module converts between
//! kernel-facing types and [`valueos_core`] types.

use std::collections::HashMap;

use tokio::sync::mpsc;

use valueos_core::backend::{BackendError, ScheduleBackend, TaskId, TaskSource};
use valueos_core::types::{ScheduleDecision, TaskContext};

use crate::collector::read_proc_info;
use crate::sched_ext::priority_to_u8;
use crate::types::{SchedDecision, TaskEvent};

/// Samples live task state from eBPF events (and `/proc` enrichment).
///
/// Attach the receiver produced by [`crate::collector::EbpfCollector::start`],
/// then call [`TaskSource::sample`] each scheduling tick. Events already
/// drained are merged into a per-pid cache so `sample` reflects current state.
pub struct LinuxTaskSource {
    rx: Option<mpsc::Receiver<TaskEvent>>,
    cache: HashMap<u32, TaskContext>,
}

impl Default for LinuxTaskSource {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxTaskSource {
    pub fn new() -> Self {
        Self {
            rx: None,
            cache: HashMap::new(),
        }
    }

    /// Attach the event stream from an eBPF collector.
    pub fn attach_events(&mut self, rx: mpsc::Receiver<TaskEvent>) {
        self.rx = Some(rx);
    }

    /// Number of distinct pids currently tracked.
    pub fn tracked_tasks(&self) -> usize {
        self.cache.len()
    }

    /// Merge one kernel event into the cache.
    fn absorb(&mut self, event: TaskEvent) {
        let pid = event.pid;
        let proc_info = read_proc_info(pid);
        let command = proc_info
            .as_ref()
            .map(|p| p.command.clone())
            .unwrap_or_else(|| format!("pid-{}", pid));
        let task_type = infer_task_type(&command, proc_info.as_ref().map(|p| p.uid));

        let mut ctx = event.to_task_context(&task_type, &command);
        if let Some(info) = proc_info {
            ctx.ppid = info.ppid;
            ctx.user_id = Some(info.uid);
        }
        // task_id must stay the string form of pid for ScheduleDecision matching
        ctx.task_id = pid.to_string();
        self.cache.insert(pid, ctx);
    }
}

impl TaskSource for LinuxTaskSource {
    fn sample(&mut self) -> Result<Vec<TaskContext>, BackendError> {
        let mut drained = Vec::new();
        if let Some(rx) = self.rx.as_mut() {
            loop {
                match rx.try_recv() {
                    Ok(event) => drained.push(event),
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        tracing::debug!("task event channel closed");
                        self.rx = None;
                        break;
                    }
                }
            }
        }
        for event in drained {
            self.absorb(event);
        }
        Ok(self.cache.values().cloned().collect())
    }
}

/// Applies core scheduling decisions through SCHED_EXT-facing structures.
///
/// Decisions and scores are accumulated in memory first (always available),
/// then flushed into BPF maps on Linux via [`SchedExtBackend::flush_to_bpf`].
/// This keeps the trait implementation testable off-kernel and avoids
/// blocking scheduling logic on map I/O.
#[derive(Default)]
pub struct SchedExtBackend {
    decisions: HashMap<u32, SchedDecision>,
    scores: HashMap<u32, u64>,
}

impl SchedExtBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// Last decision recorded for `pid`, if any.
    pub fn decision_for(&self, pid: u32) -> Option<&SchedDecision> {
        self.decisions.get(&pid)
    }

    /// All decisions currently pending / recorded, for display and tests.
    pub fn decisions(&self) -> impl Iterator<Item = &SchedDecision> {
        self.decisions.values()
    }

    /// Last score recorded for `pid` (scaled by 10000).
    pub fn score_for(&self, pid: u32) -> Option<u64> {
        self.scores.get(&pid).copied()
    }

    pub fn pending_decisions(&self) -> usize {
        self.decisions.len()
    }

    pub fn pending_scores(&self) -> usize {
        self.scores.len()
    }

    /// Write accumulated decisions and scores into BPF maps.
    #[cfg(target_os = "linux")]
    pub fn flush_to_bpf(&mut self, bpf: &mut aya::Ebpf) -> Result<(), BackendError> {
        use crate::types::{MAP_SCHED_DECISIONS, MAP_TASK_SCORES};
        use aya::maps::HashMap as BpfHashMap;

        let mut map: BpfHashMap<_, u32, SchedDecision> = bpf
            .map_mut(MAP_SCHED_DECISIONS)
            .ok_or_else(|| {
                BackendError::Apply(format!("BPF map '{}' not found", MAP_SCHED_DECISIONS))
            })?
            .try_into()
            .map_err(|e| {
                BackendError::Apply(format!(
                    "map '{}' type mismatch: {}",
                    MAP_SCHED_DECISIONS, e
                ))
            })?;

        for (pid, decision) in &self.decisions {
            map.insert(*pid, *decision, 0)
                .map_err(|e| BackendError::Apply(format!("insert decision pid={}: {}", pid, e)))?;
        }

        let mut scores: BpfHashMap<_, u32, u64> = bpf
            .map_mut(MAP_TASK_SCORES)
            .ok_or_else(|| {
                BackendError::RefreshScores(format!("BPF map '{}' not found", MAP_TASK_SCORES))
            })?
            .try_into()
            .map_err(|e| {
                BackendError::RefreshScores(format!(
                    "map '{}' type mismatch: {}",
                    MAP_TASK_SCORES, e
                ))
            })?;

        for (pid, score) in &self.scores {
            scores.insert(*pid, *score, 0).map_err(|e| {
                BackendError::RefreshScores(format!("insert score pid={}: {}", pid, e))
            })?;
        }

        tracing::debug!(
            "flushed {} decisions and {} scores to BPF maps",
            self.decisions.len(),
            self.scores.len()
        );
        Ok(())
    }

    /// Off-kernel stub so non-Linux builds still compile a flush entry point.
    #[cfg(not(target_os = "linux"))]
    pub fn flush_to_bpf(&mut self) -> Result<(), BackendError> {
        Err(BackendError::Unavailable(
            "BPF maps require Linux; decisions remain in memory".into(),
        ))
    }
}

impl ScheduleBackend for SchedExtBackend {
    fn apply(&mut self, decision: &ScheduleDecision) -> Result<(), BackendError> {
        let pid = parse_pid(&decision.task_id)?;
        let wire = SchedDecision {
            pid,
            priority: priority_to_u8(decision.priority),
            slice_us: decision.time_slice_ms.unwrap_or(10).saturating_mul(1000),
            density_x10000: (decision.density.clamp(0.0, 1.0) * 10000.0) as u32,
        };
        self.decisions.insert(pid, wire);
        Ok(())
    }

    fn refresh_scores(&mut self, scores: &[(TaskId, f64)]) -> Result<(), BackendError> {
        for (task_id, score) in scores {
            let pid = parse_pid(task_id)?;
            let scaled = (score.clamp(0.0, 1.0) * 10000.0) as u64;
            self.scores.insert(pid, scaled);
        }
        Ok(())
    }
}

fn parse_pid(task_id: &str) -> Result<u32, BackendError> {
    task_id
        .parse::<u32>()
        .map_err(|_| BackendError::Apply(format!("task_id '{}' is not a pid", task_id)))
}

fn infer_task_type(command: &str, uid: Option<u32>) -> String {
    // Light heuristics only for labeling; scoring is entirely core's job.
    // Specific command keywords come first: a root-owned log shipper is
    // still background, and the uid rule would swallow it whole.
    if command.contains("log") || command.contains("backup") {
        "background".to_string()
    } else if command.starts_with("k") || uid == Some(0) {
        "system".to_string()
    } else {
        "user".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use valueos_core::types::Priority;

    fn event(pid: u32) -> TaskEvent {
        TaskEvent {
            pid,
            priority: 120,
            timestamp_ns: 1,
            cpu_usage_x10000: 4000,
            memory_pages: 256,
            io_wait_us: 1000,
            event_type: crate::types::EventType::SchedSwitch,
        }
    }

    fn decision(task_id: &str, priority: Priority, density: f64) -> ScheduleDecision {
        ScheduleDecision {
            task_id: task_id.into(),
            priority,
            density,
            value_vector: valueos_core::types::ValueVector::new(),
            time_slice_ms: Some(15),
            cpu_affinity: None,
        }
    }

    #[test]
    fn task_source_drains_events_into_contexts() {
        let (tx, rx) = mpsc::channel(8);
        let mut source = LinuxTaskSource::new();
        source.attach_events(rx);

        tx.try_send(event(101)).unwrap();
        tx.try_send(event(102)).unwrap();

        let tasks = source.sample().unwrap();
        assert_eq!(tasks.len(), 2);
        assert_eq!(source.tracked_tasks(), 2);
        assert!(tasks.iter().all(|t| t.cpu_usage > 0.0));
        assert!(tasks.iter().all(|t| t.task_id == t.pid.to_string()));
    }

    #[test]
    fn task_source_is_object_safe() {
        let mut source: Box<dyn TaskSource> = Box::new(LinuxTaskSource::new());
        assert!(source.sample().unwrap().is_empty());
    }

    #[test]
    fn apply_records_wire_decision_without_rescoring() {
        let mut backend = SchedExtBackend::new();
        backend
            .apply(&decision("42", Priority::High, 0.72))
            .unwrap();

        let wire = backend.decision_for(42).expect("decision recorded");
        assert_eq!(wire.pid, 42);
        assert_eq!(wire.priority, priority_to_u8(Priority::High));
        assert_eq!(wire.slice_us, 15_000);
        assert_eq!(wire.density_x10000, 7200);
        assert_eq!(backend.pending_decisions(), 1);
    }

    #[test]
    fn refresh_scores_scales_and_stores() {
        let mut backend = SchedExtBackend::new();
        backend
            .refresh_scores(&[(TaskId::from("7"), 0.5), (TaskId::from("8"), 1.0)])
            .unwrap();

        assert_eq!(backend.score_for(7), Some(5000));
        assert_eq!(backend.score_for(8), Some(10000));
        assert_eq!(backend.pending_scores(), 2);
    }

    #[test]
    fn apply_rejects_non_pid_task_id() {
        let mut backend = SchedExtBackend::new();
        let err = backend
            .apply(&decision("not-a-pid", Priority::Low, 0.3))
            .unwrap_err();
        assert!(matches!(err, BackendError::Apply(_)));
    }

    #[test]
    fn schedule_backend_is_object_safe() {
        let mut backend: Box<dyn ScheduleBackend> = Box::new(SchedExtBackend::new());
        backend
            .apply(&decision("1", Priority::Critical, 0.9))
            .unwrap();
        backend.refresh_scores(&[(TaskId::from("1"), 0.9)]).unwrap();
    }

    #[test]
    fn decision_task_id_round_trips_from_sampled_task() {
        let (tx, rx) = mpsc::channel(4);
        let mut source = LinuxTaskSource::new();
        source.attach_events(rx);
        tx.try_send(event(555)).unwrap();

        let tasks = source.sample().unwrap();
        let mut backend = SchedExtBackend::new();
        for t in &tasks {
            backend
                .apply(&decision(&t.task_id, Priority::Medium, 0.5))
                .unwrap();
        }
        assert!(backend.decision_for(555).is_some());
    }

    #[test]
    fn infer_task_type_prefers_command_keywords_over_uid() {
        assert_eq!(
            infer_task_type("valueos-log-collector -c loop", Some(0)),
            "background"
        );
        assert_eq!(
            infer_task_type("valueos-trading-hog -c loop", Some(0)),
            "system"
        );
        assert_eq!(
            infer_task_type("valueos-trading-hog -c loop", Some(1000)),
            "user"
        );
        assert_eq!(infer_task_type("kworker/0:1", Some(0)), "system");
    }
}
