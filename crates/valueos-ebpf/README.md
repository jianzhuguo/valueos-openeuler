# valueos-ebpf

eBPF data collection and SCHED_EXT scheduler integration for [ValueOS](https://github.com/jianzhuguo/valueos).

## Components

- `types` — BPF shared types (TaskEvent, SchedDecision, EventType)
- `collector` — eBPF data collector (aya-rs on Linux, mock on other platforms)
- `sched_ext` — SCHED_EXT scheduler integration (value assessment → BPF map)

## Platform Support

| Feature | Linux 6.12+ | Other |
|---------|-------------|-------|
| eBPF data collection | Full (aya-rs) | Mock mode |
| SCHED_EXT integration | Full | Types + logic only |
| Value assessment | Full | Full |

## Usage

```rust
use valueos_ebpf::sched_ext::{SchedExtConfig, SchedExtScheduler};
use valueos_core::value::RuleBasedAssessor;

let config = SchedExtConfig::default();
let mut scheduler = SchedExtScheduler::new(config, Box::new(RuleBasedAssessor::new()));

let decision = scheduler.process_event(task);
```

License: Apache-2.0
