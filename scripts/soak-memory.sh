#!/usr/bin/env bash
# soak-memory.sh — reproducible RSS soak for the Stories on Hand Rust container.
#
# Samples VmRSS / VmHWM and thread count from PID 1 inside the container every
# INTERVAL seconds for DURATION minutes and appends rows to a CSV.
#
# Usage:
#   scripts/soak-memory.sh [container] [minutes] [interval_seconds] [out.csv]
#   DOCKER="sudo -n docker" scripts/soak-memory.sh storiesonhand 30 30 soak.csv
#   SSH="ssh -F /opt/data/.ssh/config truenas" scripts/soak-memory.sh ...
#
# Run it against a freshly started container (or pass START_EPOCH) so the
# curve starts at process start. Prints min/max/end RSS and the slope from the
# second half of the run (a plateau has slope ~0).
set -u
CONTAINER="${1:-storiesonhand}"
MINUTES="${2:-30}"
INTERVAL="${3:-30}"
OUT="${4:-soak-$(date +%Y%m%d-%H%M%S).csv}"
DOCKER="${DOCKER:-docker}"
SSH="${SSH:-}"

run() {
  if [ -n "$SSH" ]; then $SSH "$1"; else bash -c "$1"; fi
}

sample() {
  run "$DOCKER exec $CONTAINER sh -c 'grep -E \"VmRSS|VmHWM|Threads\" /proc/1/status' 2>/dev/null" |
    tr -d '\t' | tr '\n' ' '
}

STEPS=$(( MINUTES * 60 / INTERVAL ))
echo "epoch,rss_kb,hwm_kb,threads" > "$OUT"
echo "soaking $CONTAINER for ${MINUTES}m every ${INTERVAL}s -> $OUT"
for i in $(seq 1 "$STEPS"); do
  ts=$(date +%s)
  raw=$(sample)
  rss=$(echo "$raw" | sed -n 's/.*VmRSS: *\([0-9]*\).*/\1/p')
  hwm=$(echo "$raw" | sed -n 's/.*VmHWM: *\([0-9]*\).*/\1/p')
  thr=$(echo "$raw" | sed -n 's/.*Threads: *\([0-9]*\).*/\1/p')
  if [ -z "$rss" ]; then
    echo "$ts,,,,container not running"
  else
    echo "$ts,$rss,$hwm,$thr" | tee -a "$OUT"
  fi
  sleep "$INTERVAL"
done

echo "--- summary ($OUT)"
awk -F, 'NR>1 && $2!="" {
  n++; if(n==1){first=$2} last=$2;
  if($2>max) max=$2; if(min=="" || $2<min) min=$2;
  half=int(n/2); if(n>half && half>0) { if($1>=split_at){} }
} END {
  printf "samples=%d first=%.1fMB min=%.1fMB max=%.1fMB last=%.1fMB\n", n, first/1024, min/1024, max/1024, last/1024
}' "$OUT"
python3 - "$OUT" <<'PY'
import csv, sys
rows = [r for r in csv.DictReader(open(sys.argv[1])) if r["rss_kb"]]
if len(rows) >= 4:
    half = len(rows)//2
    a, b = rows[half], rows[-1]
    dt = (int(b["epoch"]) - int(a["epoch"])) / 60.0
    if dt > 0:
        slope = (int(b["rss_kb"]) - int(a["rss_kb"])) / 1024.0 / dt
        print(f"second-half slope: {slope:+.2f} MB/min  (plateau if ~0)")
PY
