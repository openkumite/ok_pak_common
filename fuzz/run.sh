#!/bin/sh
# Fuzz every target for a while (seconds, default 60): `sh fuzz/run.sh [seconds] [target...]`.
# Seeds come from the converted assets (OPENKUMITE_ASSETS, default none).
# Fails when a target does not build, a run fails, or a run leaves a new crash in fuzz/artifacts/<target>/.
set -e
here="$(cd "$(dirname "$0")" && pwd)"
assets="${OPENKUMITE_ASSETS:-$here/none}"
# (a relative OPENKUMITE_ASSETS is the caller's, not this directory's)
case "$assets" in /*) ;; *) assets="$(pwd)/$assets" ;; esac
cd "$here"
secs=${1:-60}
[ $# -gt 0 ] && shift
cargo +nightly fuzz build -O
seed() { mkdir -p "corpus/$1"; }
seed avi
if [ -f "$assets/video/118.avi" ]; then
    { printf '\377'; head -c 200000 "$assets/video/118.avi"; } > corpus/avi/118
fi
seed glb_character
[ -f "$assets/characters/embu_2_01.glb" ] && cp "$assets/characters/embu_2_01.glb" corpus/glb_character/
seed glb_stage
[ -f "$assets/stages/stage_18.glb" ] && cp "$assets/stages/stage_18.glb" corpus/glb_stage/
seed glb_parts
# (a glb as its JSON, a zero byte, its binary data)
for f in "$assets/stages/stage_18.glb" "$here/../assets/tests/bad/"*.glb; do
    [ -f "$f" ] || continue
    j=$(od -An -tu4 -j12 -N4 "$f" | tr -d ' ')   # the JSON chunk's length (little-endian, as the host)
    { head -c $((20 + j)) "$f" | tail -c +21; printf '\0'; tail -c +$((20 + j + 9)) "$f"; } > "corpus/glb_parts/$(basename "$f")"
done
targets=${*:-$(cargo +nightly fuzz list)}
failed=""
for t in $targets; do
    echo "== $t ($secs s)"
    mkdir -p "artifacts/$t"
    before=$(ls "artifacts/$t" | grep -E '^(crash|oom|leak|timeout)-' || true)
    dict=""
    case "$t" in glb_*) dict="-dict=glb.dict" ;; esac
    if ! cargo +nightly fuzz run -O "$t" "corpus/$t" -- -max_total_time="$secs" -rss_limit_mb=2048 -max_len=1048576 $dict > "artifacts/$t.log" 2>&1; then
        failed="$failed $t"
    fi
    grep -E "^Done|ERROR|panicked at|SUMMARY|Test unit written" "artifacts/$t.log" || true
    after=$(ls "artifacts/$t" | grep -E '^(crash|oom|leak|timeout)-' || true)
    if [ "$before" != "$after" ]; then
        failed="$failed $t"
    fi
done
if [ -n "$failed" ]; then
    echo "!! fuzz failed:$failed (logs and crashes: fuzz/artifacts/)"
    exit 1
fi
echo "fuzz: no crashes"
