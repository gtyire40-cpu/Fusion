#!/bin/sh
# Network battery (docs/fusion-pulso.md, order steps 2 and 3): the same
# distributed builds over Wi-Fi and over cable, launched on a Worker that
# may launch builds (`fusion nodes allow-build`). POSIX sh.
#
#   bench/net-battery.sh <label> <ssh destination> [ssh options...]
#   e.g. bench/net-battery.sh cable markel@10.10.10.2 -i ~/.ssh/fusion_x280
#
# Runs on the Master's machine, which must also run a Worker (it is the one
# slowed down in step 4). On the other machine (git, make, gcc, iproute2):
#   1. link: interface and route to the Master, 20 pings, Wi-Fi link if any;
#   2. radio: one `iw survey dump` and `station dump` a second on both
#      machines while the battery runs (Wi-Fi only; what the driver gives);
#   3. bench/bench.sh git there: times without Fusion and distributed, and
#      where the time of each unit went (E1);
#   4. a Worker slowed mid-build: the distributed build of Git with every
#      processor of this machine busy from second BUSY_AT for BUSY_FOR
#      seconds (its owner starts using it), against the same build without;
#      RUNS of each, alternating, and their medians;
#   5. bytes over the interface in each build of step 4;
#   6. only if ROAM_CMD is set: that command runs there at second BUSY_AT of
#      a build (for example, to switch to another access point).
# Results in OUT (default ~/fusion-net-<label>-<date>); summary.md has them all.
#
# Environment: RUNS (3, for bench.sh), JOBS (20, the -j of the distributed
# builds), REMOTE_FUSION (the fusion binary there, absolute path; fusion),
# BUSY_AT (5), BUSY_FOR (15), ROAM_CMD (unset), SKIP_BENCH (set: no step 3).
set -eu

label=${1:?usage: net-battery.sh <label> <ssh destination> [ssh options...]}
dest=${2:?usage: net-battery.sh <label> <ssh destination> [ssh options...]}
shift 2
runs=${RUNS:-3}
jobs=${JOBS:-20}
remote_fusion=${REMOTE_FUSION:-fusion}
busy_at=${BUSY_AT:-5}
busy_for=${BUSY_FOR:-15}
out=${OUT:-$HOME/fusion-net-$label-$(date +%Y%m%d-%H%M)}
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$out"

ssh_options=$*
# Runs the other machine's half (worker.sh, below) with arguments "$@".
run() { ssh -o BatchMode=yes $ssh_options "$dest" "sh ~/.cache/fusion-net/worker.sh $*"; }
say() { printf '%s\n' "$*" | tee -a "$out/summary.md"; }

# The other machine's half: written there, so nothing has to be installed.
ssh -o BatchMode=yes $ssh_options "$dest" 'mkdir -p ~/.cache/fusion-net && cat > ~/.cache/fusion-net/worker.sh' <<'WORKER'
#!/bin/sh
set -eu
cmd=$1; shift
master=$(echo "${SSH_CLIENT:-}" | cut -d' ' -f1)
iface=$(ip route get "$master" | sed -n 's/.* dev \([^ ]*\).*/\1/p' | head -1)
git_dir=$HOME/.cache/fusion-bench/git-2.47.1
case $cmd in
link)
    echo "Master: $master, interface: $iface"
    if [ -d "/sys/class/net/$iface/wireless" ]; then
        iw dev "$iface" link 2>/dev/null | sed -n 's/^\s*\(SSID\|freq\|signal\|tx bitrate\|rx bitrate\):/  \1:/p'
    else
        echo "  wired, $(cat "/sys/class/net/$iface/speed" 2>/dev/null || echo '?') Mbit/s"
    fi
    ping -c 20 -i 0.2 -q "$master" | tail -2
    ;;
radio-start)
    [ -d "/sys/class/net/$iface/wireless" ] || exit 0
    nohup sh -c 'while :; do echo "t $(date +%s.%N)"; iw dev '"$iface"' survey dump | grep -A6 "in use"; iw dev '"$iface"' station dump | grep -E "signal:|tx retries|tx failed|tx bitrate"; sleep 1; done' \
        > "$HOME/.cache/fusion-net/radio.log" 2>&1 < /dev/null &
    echo $! > "$HOME/.cache/fusion-net/radio.pid"
    ;;
radio-stop)
    [ -f "$HOME/.cache/fusion-net/radio.pid" ] && kill "$(cat "$HOME/.cache/fusion-net/radio.pid")" 2>/dev/null || true
    rm -f "$HOME/.cache/fusion-net/radio.pid"
    cat "$HOME/.cache/fusion-net/radio.log" 2>/dev/null || true
    ;;
bench)
    RUNS=$1 JOBS=$2 FUSION=$3 sh "$HOME/.cache/fusion-net/bench.sh" git 2>&1
    ;;
build)
    jobs=$1 fusion=$2
    cd "$git_dir"
    make clean > /dev/null 2>&1 || true
    rm -rf "$HOME/.cache/fusion-net/cache"
    # New for the Master's shared cache too (bench.sh does the same).
    printf '#define FUSION_NET_RUN %s\n' "$(date +%s%N)" >> git-compat-util.h
    trap 'git checkout --quiet -- git-compat-util.h' EXIT
    rx=$(cat "/sys/class/net/$iface/statistics/rx_bytes"); tx=$(cat "/sys/class/net/$iface/statistics/tx_bytes")
    start=$(cut -d' ' -f1 /proc/uptime)
    FUSION_CACHE_DIR=$HOME/.cache/fusion-net/cache "$fusion" build -- \
        sh -c "make -j$jobs NO_CURL=1 NO_OPENSSL=1 NO_EXPAT=1 NO_TCLTK=1 NO_GETTEXT=1 > /dev/null" \
        2> "$HOME/.cache/fusion-net/build.err"
    end=$(cut -d' ' -f1 /proc/uptime)
    ./git --version > /dev/null
    rx=$(( $(cat "/sys/class/net/$iface/statistics/rx_bytes") - rx )); tx=$(( $(cat "/sys/class/net/$iface/statistics/tx_bytes") - tx ))
    awk -v a="$start" -v b="$end" -v r="$rx" -v t="$tx" \
        'BEGIN { printf "%.1f s, %.1f MB up, %.1f MB down; ", b - a, t / 1e6, r / 1e6 }'
    grep '^fusion: .*compilations' "$HOME/.cache/fusion-net/build.err" | sed 's/^fusion: //'
    ;;
roam)
    sh -c "$*"
    ;;
esac
WORKER
scp -q $ssh_options "$here/bench.sh" "$dest:.cache/fusion-net/bench.sh"

# This machine's radio, if it talks to the other one over Wi-Fi.
worker_ip=$(echo "$dest" | sed 's/.*@//')
my_iface=$(ip route get "$worker_ip" | sed -n 's/.* dev \([^ ]*\).*/\1/p' | head -1)
radio_pid=
if [ -d "/sys/class/net/$my_iface/wireless" ]; then
    (while :; do echo "t $(date +%s.%N)"; iw dev "$my_iface" survey dump | grep -A6 "in use"
        iw dev "$my_iface" station dump | grep -E "signal:|tx retries|tx failed|tx bitrate"; sleep 1; done) \
        > "$out/radio-master.log" 2>&1 &
    radio_pid=$!
fi
run radio-start
trap 'run radio-stop > "$out/radio-worker.log" || true; [ -n "$radio_pid" ] && kill "$radio_pid" 2>/dev/null || true' EXIT

say "# Network battery: $label ($(date '+%Y-%m-%d %H:%M'))"
say ""
say "## 1. Link"
say '```'
run link | tee -a "$out/summary.md"
say '```'

if [ -z "${SKIP_BENCH:-}" ]; then
    say ""
    say "## 3. bench.sh git ($runs runs, -j$jobs distributed)"
    run bench "$runs" "$jobs" "$remote_fusion" > "$out/bench.txt"
    grep -E '^\||^  [a-z]|^fusion: [0-9]' "$out/bench.txt" | tee -a "$out/summary.md"
fi

# Every processor busy here from second $1 for $busy_for seconds.
busy_after() {
    sleep "$1"
    for _ in $(seq "$(nproc)"); do timeout "$busy_for" sh -c 'while :; do :; done' & done
    wait
}

say ""
say "## 4 and 5. A Worker slowed mid-build (Git, -j$jobs; busy from ${busy_at} s for ${busy_for} s)"
say ""
# Calm and busy builds alternate, $runs of each (Wi-Fi is noisy: one of
# each says little); then the medians.
: > "$out/times-calm"
: > "$out/times-busy"
round=1
while [ "$round" -le "$runs" ]; do
    line=$(run build "$jobs" "$remote_fusion")
    say "- calm $round: $line"
    echo "${line%% s,*}" | tr , . >> "$out/times-calm"
    busy_after "$busy_at" &
    busy=$!
    line=$(run build "$jobs" "$remote_fusion")
    wait "$busy" 2>/dev/null || true
    say "- busy $round: $line"
    echo "${line%% s,*}" | tr , . >> "$out/times-busy"
    round=$((round + 1))
done
median() { sort -n | awk '{ v[NR] = $1 } END { print v[int((NR + 1) / 2)] }'; }
say ""
say "Median: calm $(median < "$out/times-calm") s, busy $(median < "$out/times-busy") s."

if [ -n "${ROAM_CMD:-}" ]; then
    say ""
    say "## 6. Roaming at second $busy_at: \`$ROAM_CMD\`"
    (sleep "$busy_at"; run roam "$ROAM_CMD" > "$out/roam.log" 2>&1 || true) &
    say "- $(run build "$jobs" "$remote_fusion" || echo 'the build failed')"
    wait
fi

say ""
say "Radio samples: radio-worker.log and radio-master.log (Wi-Fi only). All in $out."
