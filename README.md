# ValueOS openEuler / Linux Adapter

> Linux kernel policy layer for [ValueOS](https://github.com/jianzhuguo/valueos) — eBPF collection, SCHED_EXT dispatch, and openEuler packaging.

[![CI](https://github.com/jianzhuguo/valueos-openeuler/actions/workflows/ci.yml/badge.svg)](https://github.com/jianzhuguo/valueos-openeuler/actions)
[![License](https://img.shields.io/badge/License-Apache%202.0-blue.svg)](LICENSE)

## What is this repo?

This repository is the **Linux / openEuler adapter** in the ValueOS multi-OS layout:

| Repo | Role |
|------|------|
| [valueos](https://github.com/jianzhuguo/valueos) | Value engine: `D = V / (R + ε)`, ONNX model, decision pipeline |
| **valueos-openeuler** (this repo) | Linux kernel policy: sample tasks, apply decisions |
| valueos-openharmony | OpenHarmony / LiteOS-M kernel policy |

Per the [multi-OS architecture](https://github.com/jianzhuguo/valueos/blob/main/docs/architecture.md):

- **In-kernel**: policy execution (priority, time slice, preemption) via SCHED_EXT / sched-class.
- **Userspace**: ONNX inference stays in core; this repo refreshes in-kernel score tables through `ScheduleBackend::refresh_scores`.

Scoring (`ValueAssessor`, density formula, priority semantics) **must not be reimplemented here**. Adapters only sample → call core → write back to the kernel.

## Crates

| Crate | Description |
|-------|-------------|
| `valueos-ebpf` | eBPF data collection (`TaskSource`) and SCHED_EXT scheduler integration (`ScheduleBackend`) |
| `valueos-userspace` | L2 userspace bypass: `NiceBackend` / `CgroupBackend` actuation (`ScheduleBackend`) |

### valueos-ebpf

| Module | Responsibility |
|--------|----------------|
| `collector` | Task sampling from eBPF / `/proc` into `TaskContext` |
| `sched_ext` | Apply `ScheduleDecision`, refresh BPF score maps |
| `types` | Event / decision wire types shared with BPF maps |

### valueos-userspace

| Module | Responsibility |
|--------|----------------|
| `nice` | Map `Priority` → `nice(2)` per task |
| `cgroup` | Map `Priority` → cgroup v2 `cpu.weight` per task |

## Distro integration

`distro/` contains packaging and image-build material for shipping ValueOS on Linux:

- `packages/valueos-scheduler/` — Debian/Ubuntu package + systemd unit
- `scripts/` — kernel, ValueOS, and ISO build scripts
- `config/` — kernel config (SCHED_EXT), live image config, boot hooks

This layer is **Linux-generic** so other distros (Ubuntu, Debian, …) can reuse the same kernel policy and only add their own packaging.

## Build

```bash
cargo build --workspace
cargo test --workspace
```

Kernel-side SCHED_EXT verification requires **Linux 6.12+**.

## Linux adapter demo

`valueos-linux-demo` wires the full loop through `ValueOSRuntime`:

```text
EbpfCollector → LinuxTaskSource → ValueOSRuntime → SchedExtBackend → BPF maps
```

```bash
# 5 ticks against the real collector (falls back to mock if BPF is absent)
cargo run -p valueos-linux-demo -- --ticks 5

# force the mock event feed
cargo run -p valueos-linux-demo -- --ticks 3 --mock

# L2 userspace bypass: actuate through nice / cgroup cpu.weight instead of BPF
cargo run -p valueos-linux-demo -- --apply nice --ticks 5
cargo run -p valueos-linux-demo -- --apply cgroup --dry-run --ticks 5

# drive real pids through the mock feed (used by the L2 A/B bench)
cargo run -p valueos-linux-demo -- --apply nice --pids 1234,5678 --ticks 5
```

Each tick prints the SCHED_EXT wire table (pid / priority / slice / density) the kernel policy would consume. On a real host, load `valueos_bpf.o` and call `SchedExtBackend::flush_to_bpf` to publish it.

### Sample run (`--mock`, 3 ticks)

Mock workload used by the fallback feed. Wire fields are the raw
`TaskEvent` values (`cpu_usage_x10000` is percent × 100, `io_wait_us`
is microseconds):

| pid | cpu_usage | io_wait_us | io_wait ratio | memory_pages | role |
|-----|-----------|------------|---------------|--------------|------|
| 2101 | 0.85 | 500 | 0.0005 | 1024 | CPU-heavy |
| 2102 | 0.50 | 1000 | 0.0010 | 2048 | balanced |
| 2103 | 0.10 | 8000 | 0.0080 | 512 | low-load |

```text
ValueOS Linux adapter demo
==========================

Assessment engine : rule-based
Task source       : Mock event feed (development)
Schedule backend  : SchedExtBackend (in-memory + BPF flush)

[tick   1] sampled=3   applied=3   scores=3   active_tasks=3 avg_infer=0.01ms
                 ┌──────┬──────────┬────────────┬──────────────┐
                 │ pid  │ priority │ slice_us   │ density      │
                 ├──────┼──────────┼────────────┼──────────────┤
                 │ 2101 │ 1        │ 15000      │ 0.6048       │
                 │ 2102 │ 1        │ 15000      │ 0.7103       │
                 │ 2103 │ 0        │ 20000      │ 0.8998       │
                 └──────┴──────────┴────────────┴──────────────┘
[tick   2] sampled=3   applied=3   scores=3   active_tasks=3 avg_infer=0.01ms
                 ┌──────┬──────────┬────────────┬──────────────┐
                 │ pid  │ priority │ slice_us   │ density      │
                 ├──────┼──────────┼────────────┼──────────────┤
                 │ 2101 │ 1        │ 15000      │ 0.6048       │
                 │ 2102 │ 1        │ 15000      │ 0.7103       │
                 │ 2103 │ 0        │ 20000      │ 0.8998       │
                 └──────┴──────────┴────────────┴──────────────┘

Done. 2 ticks completed.
```

### How to read the densities

All three tasks are labeled `user` (the mock feed has no `/proc` command
names, so `infer_task_type` falls back to `user`). Ranking is therefore
driven almost entirely by **resource cost in the denominator** of
`D = V / (R + ε)`:

| pid | V (≈) | R (≈) | D = V / (R + 0.5) | tier |
|-----|-------|-------|-------------------|------|
| 2103 | 0.49 | 0.04 | 0.90 | Critical (20ms) |
| 2102 | 0.50 | 0.20 | 0.71 | High (15ms) |
| 2101 | 0.51 | 0.34 | 0.60 | High (15ms) |

So in this run the **lowest-load task wins**. That is the current
formula's cost-efficiency behavior, not an IO-vs-CPU preference —
`io_wait` for all three is under 1%, so urgency (`emotion`) is small.
Tuning the value/resource weights is discussed alongside the core
density formula.

## L2 userspace bypass (nice / cgroup)

Before committing policy to the kernel (L3 / SCHED_EXT), `valueos-userspace`
applies the same `ScheduleDecision`s through stock-kernel knobs (`--apply nice`
/ `--apply cgroup` on the demo). `apply` only maps — scoring stays in core:

| Priority | nice | cpu.weight |
|----------|------|------------|
| Critical | -10 | 800 |
| High | -5 | 400 |
| Medium | 0 | 100 |
| Low | 5 | 50 |
| Background | 10 | 10 |

- `NiceBackend` — `setpriority(2)` per task; boosts need root / `CAP_SYS_NICE`.
- `CgroupBackend` — per-task cgroup v2 `cpu.weight` under `<root>/valueos/<pid>`.
- Time slices are recorded for reporting only: CFS has no userspace time-slice
  knob (that is L3's job). Refusals are recorded per task and never abort the tick.

Measure the win on a real Linux host:

```bash
sudo ./scripts/l2-nice-bench.sh
```

The bench competes an "important" task against a noisy background hog and
prints the CPU-share / throughput change once ValueOS nice values are applied.

## Relationship to core

```toml
[dependencies]
valueos-core = { git = "https://github.com/jianzhuguo/valueos" }
```

Core publishes the integration contract (`TaskSource`, `ScheduleBackend`, `BackendError`). This repo implements it for Linux.

## License

Apache License 2.0 — see [LICENSE](LICENSE) for details.
