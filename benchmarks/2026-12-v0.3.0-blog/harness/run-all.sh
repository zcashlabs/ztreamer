#!/usr/bin/env bash
# Every run of the benchmark, one after the other. A step whose directory has DONE is skipped, so
# a stopped run-all resumes at the first unfinished step. The first failure stops run-all.
set -Eeuo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"
mkdir -p "$RUNS"
steps=(
    "main ztreamer-direct" "restart ztreamer-direct" "wallet ztreamer-direct"
    "main lightwalletd" "restart lightwalletd" "wallet lightwalletd"
    "main zingod-direct" "restart zingod-direct" "wallet zingod-direct"
    "main zingod-snapshot" "restart zingod-snapshot"
    "main zinder" "restart zinder" "wallet zinder"
)
for step in "${steps[@]}"; do
    read -r kind label <<< "$step"
    dir=$RUNS/$label; [[ $kind != main ]] && dir=$RUNS/$label-$kind
    [[ -f $dir/DONE ]] && { log "skip $kind $label"; continue; }
    if pgrep -x 'ztreamerd|zakurad|lightwalletd|zingod|zinder' >/dev/null 2>&1; then
        log "ERROR: lingering benchmark process before $kind $label"
        pgrep -af 'ztreamerd|zakurad|lightwalletd|zingod|zinder' >&2 || true
        exit 1
    fi
    log "start $kind $label"
    bash "$HARNESS/run-$kind.sh" "$label"
    touch "$dir/DONE"
    log "done $kind $label"
done
log "all runs done"
