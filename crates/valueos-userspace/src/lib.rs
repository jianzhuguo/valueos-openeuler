//! L2 userspace policy bypass: apply [`valueos_core`] scheduling decisions
//! through `nice(2)` and cgroup v2 `cpu.weight` instead of an in-kernel policy.
//!
//! Production path (L3) executes policy inside the kernel via SCHED_EXT
//! ([`valueos_ebpf`]). L2 is the grey-release stepping stone: no kernel
//! patches, works on any stock kernel, and gives real benefit data before
//! committing to L3.
//!
//! Both backends implement [`ScheduleBackend`] and only *map* core decisions
//! to OS knobs — scoring stays in `valueos-core`. Time slices are recorded
//! for reporting but not actuated: CFS exposes no userspace time-slice knob
//! (that is L3's job).
//!
//! [`valueos_ebpf`]: https://github.com/jianzhuguo/valueos-openeuler

pub mod cgroup;
pub mod nice;

pub use cgroup::{cpu_weight_for, CgroupBackend, CgroupRecord};
pub use nice::{nice_for, NiceBackend, NiceRecord};

/// What actually happened when a decision was mapped onto the OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// The OS accepted the change.
    Applied,
    /// Recorded without touching the OS (dry-run or non-Linux host).
    DryRun,
    /// The OS refused the change; kept for reporting instead of aborting the tick.
    Failed(String),
}

impl ApplyOutcome {
    /// Whether the change reached the OS.
    pub fn is_applied(&self) -> bool {
        matches!(self, ApplyOutcome::Applied)
    }
}

impl std::fmt::Display for ApplyOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApplyOutcome::Applied => write!(f, "applied"),
            ApplyOutcome::DryRun => write!(f, "dry-run"),
            ApplyOutcome::Failed(err) => write!(f, "failed: {err}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcome_display_and_flag() {
        assert_eq!(ApplyOutcome::Applied.to_string(), "applied");
        assert_eq!(ApplyOutcome::DryRun.to_string(), "dry-run");
        assert_eq!(
            ApplyOutcome::Failed("eperm".into()).to_string(),
            "failed: eperm"
        );
        assert!(ApplyOutcome::Applied.is_applied());
        assert!(!ApplyOutcome::DryRun.is_applied());
        assert!(!ApplyOutcome::Failed("x".into()).is_applied());
    }
}
