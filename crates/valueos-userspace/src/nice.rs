//! L2 actuation via `nice(2)`: map [`Priority`] onto Unix nice values.
//!
//! Higher nice = less CPU. Boosting above the default nice 0 requires
//! `CAP_SYS_NICE` (or root); demotion never does. A refused boost is recorded
//! as [`ApplyOutcome::Failed`] per task instead of aborting the scheduling
//! tick — L2 runs best-effort so one unprivileged task cannot stall the rest.

use std::collections::HashMap;

use valueos_core::backend::{BackendError, ScheduleBackend, TaskId};
use valueos_core::types::{Priority, ScheduleDecision};

use crate::ApplyOutcome;

/// Map core [`Priority`] to a Unix nice value (-20..=19).
///
/// Pure mapping — the priority itself comes from core's density formula.
pub fn nice_for(priority: Priority) -> i32 {
    match priority {
        Priority::Critical => -10,
        Priority::High => -5,
        Priority::Medium => 0,
        Priority::Low => 5,
        Priority::Background => 10,
    }
}

/// Latest nice adjustment recorded for one task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NiceRecord {
    pub pid: u32,
    pub priority: Priority,
    pub nice: i32,
    /// Recorded for reporting only; L2 cannot actuate time slices.
    pub time_slice_ms: Option<u64>,
    pub outcome: ApplyOutcome,
}

/// Applies decisions as nice values on live processes.
#[derive(Debug)]
pub struct NiceBackend {
    dry_run: bool,
    records: HashMap<u32, NiceRecord>,
    scores: HashMap<TaskId, f64>,
}

impl Default for NiceBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl NiceBackend {
    /// System mode on Linux; dry-run on any other host so development builds
    /// still exercise the full loop without touching processes.
    pub fn new() -> Self {
        let dry_run = !cfg!(target_os = "linux");
        if dry_run {
            tracing::warn!("nice actuation requires Linux; running in dry-run mode");
        }
        Self::empty(dry_run)
    }

    /// Record decisions without ever calling `setpriority`.
    pub fn dry_run() -> Self {
        Self::empty(true)
    }

    fn empty(dry_run: bool) -> Self {
        Self {
            dry_run,
            records: HashMap::new(),
            scores: HashMap::new(),
        }
    }

    pub fn is_dry_run(&self) -> bool {
        self.dry_run
    }

    /// Latest record for `pid`, if any.
    pub fn record_for(&self, pid: u32) -> Option<&NiceRecord> {
        self.records.get(&pid)
    }

    /// All records currently held (one per pid), for display and tests.
    pub fn records(&self) -> impl Iterator<Item = &NiceRecord> {
        self.records.values()
    }

    /// Score pairs recorded by [`ScheduleBackend::refresh_scores`].
    pub fn scores(&self) -> &HashMap<TaskId, f64> {
        &self.scores
    }

    /// Number of tasks whose nice change was refused by the OS.
    pub fn failed_count(&self) -> usize {
        self.records
            .values()
            .filter(|r| matches!(r.outcome, ApplyOutcome::Failed(_)))
            .count()
    }
}

impl ScheduleBackend for NiceBackend {
    fn apply(&mut self, decision: &ScheduleDecision) -> Result<(), BackendError> {
        let pid = parse_pid(&decision.task_id)?;
        let nice = nice_for(decision.priority);

        let outcome = if self.dry_run {
            ApplyOutcome::DryRun
        } else {
            match set_nice(pid, nice) {
                Ok(()) => ApplyOutcome::Applied,
                Err(err) => {
                    tracing::warn!("setnice pid={pid} nice={nice} refused: {err}");
                    ApplyOutcome::Failed(err)
                }
            }
        };

        self.records.insert(
            pid,
            NiceRecord {
                pid,
                priority: decision.priority,
                nice,
                time_slice_ms: decision.time_slice_ms,
                outcome,
            },
        );
        Ok(())
    }

    fn refresh_scores(&mut self, scores: &[(TaskId, f64)]) -> Result<(), BackendError> {
        // L2 has no in-kernel score table; scores are accounted for reporting.
        for (task_id, score) in scores {
            self.scores.insert(task_id.clone(), *score);
        }
        Ok(())
    }
}

fn parse_pid(task_id: &str) -> Result<u32, BackendError> {
    task_id
        .parse::<u32>()
        .map_err(|_| BackendError::Apply(format!("task_id '{task_id}' is not a pid")))
}

#[cfg(target_os = "linux")]
fn set_nice(pid: u32, nice: i32) -> Result<(), String> {
    let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, nice) };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().to_string())
    }
}

#[cfg(not(target_os = "linux"))]
fn set_nice(_pid: u32, _nice: i32) -> Result<(), String> {
    Err("setpriority requires Linux".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use valueos_core::types::ValueVector;

    fn decision(task_id: &str, priority: Priority) -> ScheduleDecision {
        ScheduleDecision {
            task_id: task_id.into(),
            priority,
            density: 0.5,
            value_vector: ValueVector::new(),
            time_slice_ms: Some(15),
            cpu_affinity: None,
        }
    }

    #[test]
    fn priority_maps_to_spread_nice_values() {
        assert_eq!(nice_for(Priority::Critical), -10);
        assert_eq!(nice_for(Priority::High), -5);
        assert_eq!(nice_for(Priority::Medium), 0);
        assert_eq!(nice_for(Priority::Low), 5);
        assert_eq!(nice_for(Priority::Background), 10);
    }

    #[test]
    fn dry_run_records_without_touching_os() {
        let mut backend = NiceBackend::dry_run();
        assert!(backend.is_dry_run());
        backend.apply(&decision("4242", Priority::High)).unwrap();

        let record = backend.record_for(4242).expect("record kept");
        assert_eq!(record.nice, -5);
        assert_eq!(record.time_slice_ms, Some(15));
        assert_eq!(record.outcome, ApplyOutcome::DryRun);
        assert_eq!(backend.failed_count(), 0);
    }

    #[test]
    fn apply_rejects_non_pid_task_id() {
        let mut backend = NiceBackend::dry_run();
        let err = backend
            .apply(&decision("not-a-pid", Priority::Low))
            .unwrap_err();
        assert!(matches!(err, BackendError::Apply(_)));
    }

    #[test]
    fn refresh_scores_accounts_pairs() {
        let mut backend = NiceBackend::dry_run();
        backend
            .refresh_scores(&[(TaskId::from("7"), 0.25), (TaskId::from("8"), 1.0)])
            .unwrap();
        assert_eq!(backend.scores().get("7"), Some(&0.25));
        assert_eq!(backend.scores().get("8"), Some(&1.0));
    }

    #[test]
    fn last_record_per_pid_wins() {
        let mut backend = NiceBackend::dry_run();
        backend.apply(&decision("9", Priority::Background)).unwrap();
        backend.apply(&decision("9", Priority::Critical)).unwrap();

        let record = backend.record_for(9).expect("record kept");
        assert_eq!(record.priority, Priority::Critical);
        assert_eq!(backend.records().count(), 1);
    }

    #[test]
    fn schedule_backend_is_object_safe() {
        let mut backend: Box<dyn ScheduleBackend> = Box::new(NiceBackend::dry_run());
        backend.apply(&decision("1", Priority::Medium)).unwrap();
        backend
            .refresh_scores(&[(TaskId::from("1"), 0.5)])
            .unwrap();
    }

    #[test]
    fn set_nice_on_missing_pid_reports_failure() {
        // A pid far above /proc/sys/kernel/pid_max cannot exist.
        let err = set_nice(u32::MAX - 1, 0).unwrap_err();
        assert!(!err.is_empty());
    }
}
