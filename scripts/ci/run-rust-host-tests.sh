#!/usr/bin/env bash
# One full host gate, with bounded resource metadata and its original exit status.
set -euo pipefail

if [[ "${CARGO_BUILD_JOBS:-}" != 1 ]]; then
  echo 'CARGO_BUILD_JOBS must be 1 for this diagnostic host gate.' >&2
  exit 2
fi
mkdir -p "${RUNNER_TEMP:?RUNNER_TEMP is required}/rust-host-gate"
log_dir=$(mktemp -d "$RUNNER_TEMP/rust-host-gate/run.XXXXXX")
resource_log="$log_dir/resources.log"
: > "$resource_log"
{
  printf 'checkout='; git rev-parse HEAD
  printf 'event=%s\n' "${GITHUB_EVENT_NAME:-unknown}"
  printf 'CARGO_BUILD_JOBS=%s\nRUSTFLAGS=%s\n' "$CARGO_BUILD_JOBS" "${RUSTFLAGS:-}"
  rustc -Vv
  cargo --version
  sha256sum Cargo.toml Cargo.lock
} > "$log_dir/identity.log"

snapshot() {
  date -u '+%Y-%m-%dT%H:%M:%SZ'
  timeout 5s df -kP .
  timeout 5s free -m
  # comm omits arguments, which can contain credentials or submitted text.
  timeout 5s ps -eo pid,ppid,etimes,pcpu,rss,comm --sort=-rss | sed -n '1,17p'
}

# Open then unlink an owned control pipe: no PID signalling or artifact FIFO.
mkfifo "$log_dir/control.fifo"
exec 9<> "$log_dir/control.fifo"
rm "$log_dir/control.fifo"
monitor_resources() {
  # At most 720 snapshots, each <=4096 bytes, and <=2 MiB in total.
  for ((sample = 0; sample < 720; sample++)); do
    if (( $(wc -c < "$resource_log") > 2097152 - 4096 )); then
      return
    fi
    { snapshot; } 2>&1 | head -c 4096 >> "$resource_log" || true
    if read -r -t 30 -u 9 stop; then
      return
    fi
  done
}
monitor_resources &
monitor_pid=$!
cleanup() {
  printf 'stop\n' >&9 || true
  wait "$monitor_pid" 2>/dev/null || true
  exec 9>&-
}
trap cleanup EXIT
status=0
cargo test --lib --tests --no-fail-fast --locked --jobs 1 --timings 9>&- || status=$?
exit "$status"
