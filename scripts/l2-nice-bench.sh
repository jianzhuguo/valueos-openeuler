#!/usr/bin/env bash
# L2 A/B benchmark: default CFS vs ValueOS nice bypass.
#
# Spawns two competing CPU hogs — one "important" (kept/boosted by ValueOS),
# one "noisy background" (demoted) — and measures the important task's CPU
# share before and after `valueos-linux-demo --apply nice` drives the real
# processes through the full sample -> decide -> apply loop.
#
# Usage:
#   sudo ./scripts/l2-nice-bench.sh [--duration 10] [--bin target/release/valueos-linux-demo]
#
# Notes:
#   * Run as root (or grant CAP_SYS_NICE) so negative nice boosts succeed.
#     Without it the noisy task is still demoted and a benefit remains.
#   * Task types come from /proc cmdline inference: "valueos-log-collector"
#     labels background (demoted), "valueos-trading-hog" labels user/system.

set -euo pipefail

cd "$(dirname "$0")/.."

DURATION=10
BIN="target/release/valueos-linux-demo"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --duration) DURATION="$2"; shift 2 ;;
    --bin) BIN="$2"; shift 2 ;;
    *) echo "usage: $0 [--duration SECS] [--bin PATH]" >&2; exit 2 ;;
  esac
done

if [[ ! -x "$BIN" ]]; then
  echo "building $BIN ..."
  cargo build --release -p valueos-linux-demo
fi

# utime+stime in clock ticks; comm may contain spaces, so strip "pid (comm)".
cpu_ticks() {
  awk '{ sub(/^.*\) /, ""); print $12 + $13 }' "/proc/$1/stat"
}

share() { # $1's share of the $1+$2 pair, in percent
  local total=$(( $1 + $2 ))
  if [[ "$total" -eq 0 ]]; then echo "0.0"; return; fi
  awk -v a="$1" -v t="$total" 'BEGIN { printf "%.1f", 100.0 * a / t }'
}

cleanup() {
  kill "$IMPORTANT_PID" "$NOISY_PID" 2>/dev/null || true
  wait "$IMPORTANT_PID" "$NOISY_PID" 2>/dev/null || true
}
trap cleanup EXIT

# exec -a sets argv[0], which is what ValueOS reads from /proc/<pid>/cmdline.
bash -c 'exec -a valueos-trading-hog bash -c "while :; do :; done"' &
IMPORTANT_PID=$!
bash -c 'exec -a valueos-log-collector bash -c "while :; do :; done"' &
NOISY_PID=$!
sleep 1

if [[ "$(id -u)" -ne 0 ]]; then
  echo "warning: not root - negative nice boosts will be refused, demotion still works" >&2
fi

echo "L2 nice A/B - ${DURATION}s per phase (important=$IMPORTANT_PID noisy=$NOISY_PID)"
echo

# Phase 1: default scheduling (both at nice 0).
A0=$(cpu_ticks "$IMPORTANT_PID"); B0=$(cpu_ticks "$NOISY_PID")
sleep "$DURATION"
A1=$(cpu_ticks "$IMPORTANT_PID"); B1=$(cpu_ticks "$NOISY_PID")

echo "== applying ValueOS L2 nice bypass =="
"$BIN" --apply nice --mock --pids "$IMPORTANT_PID,$NOISY_PID" --ticks 2 --interval 1
echo "nice now: important=$(ps -o ni= -p "$IMPORTANT_PID" | tr -d ' ') noisy=$(ps -o ni= -p "$NOISY_PID" | tr -d ' ')"
echo

# Phase 2: ValueOS nice values in effect.
A2=$(cpu_ticks "$IMPORTANT_PID"); B2=$(cpu_ticks "$NOISY_PID")
sleep "$DURATION"
A3=$(cpu_ticks "$IMPORTANT_PID"); B3=$(cpu_ticks "$NOISY_PID")

BASE_A=$((A1 - A0)); BASE_B=$((B1 - B0))
L2_A=$((A3 - A2)); L2_B=$((B3 - B2))

echo "results (CPU-time share of the pair)"
printf "%-24s %10s %10s\n" "" "baseline" "valueos"
printf "%-24s %9s%% %9s%%\n" "important share" "$(share "$BASE_A" "$BASE_B")" "$(share "$L2_A" "$L2_B")"
printf "%-24s %9s%% %9s%%\n" "noisy share" "$(share "$BASE_B" "$BASE_A")" "$(share "$L2_B" "$L2_A")"
awk -v a="$BASE_A" -v b="$L2_A" -v d="$DURATION" 'BEGIN {
  if (a > 0) printf "important throughput x%.2f over %ss phases\n", b / a, d
  else print "important throughput: n/a (no baseline ticks)"
}'
