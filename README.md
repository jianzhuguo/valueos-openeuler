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

### valueos-ebpf

| Module | Responsibility |
|--------|----------------|
| `collector` | Task sampling from eBPF / `/proc` into `TaskContext` |
| `sched_ext` | Apply `ScheduleDecision`, refresh BPF score maps |
| `types` | Event / decision wire types shared with BPF maps |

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
```

Each tick prints the SCHED_EXT wire table (pid / priority / slice / density) the kernel policy would consume. On a real host, load `valueos_bpf.o` and call `SchedExtBackend::flush_to_bpf` to publish it.

### Sample run (`--mock`, 3 ticks)

Mock workload used by the fallback feed:

| pid | cpu | io_wait | role |
|-----|-----|---------|------|
| 2101 | 85% | 0.05 | CPU-heavy |
| 2102 | 50% | 0.10 | balanced |
| 2103 | 10% | 0.80 | IO-heavy |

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

Density ranking follows `D = V / (R + ε)`: the IO-heavy task (2103) reaches
`Critical` (20ms slice), while the CPU-heavy task (2101) stays `High` (15ms).

## Relationship to core

```toml
[dependencies]
valueos-core = { git = "https://github.com/jianzhuguo/valueos" }
```

Core publishes the integration contract (`TaskSource`, `ScheduleBackend`, `BackendError`). This repo implements it for Linux.

## License

Apache License 2.0 — see [LICENSE](LICENSE) for details.
