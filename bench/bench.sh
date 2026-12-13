#!/bin/sh
# Benchmark of Fusion's distributed compilation (docs/compilacion-distribuida.md,
# section 9; part 4f). POSIX sh, any Linux distribution.
#
#   bench/bench.sh [git|aws-lc] [work directory]
#
# Builds the reference project at a fixed version, RUNS times each, the cases alternated run by run (median):
#   1. without Fusion:                 make clean; make -jLOCAL_JOBS
#   2. Fusion, this machine, empty cache
#   3. Fusion, this machine, full cache (after make clean)
#   4. Fusion distributed, empty caches (also the Master's: each run gets
#      a new define in a common header), if a Master (or a Worker allowed
#      to launch builds) runs on this machine. One more run with
#      FUSION_TIMINGS=1 shows where the time of the units went (E1).
# Prints the machine (CPU, memory, compiler, distribution) with the results.
# Results are published as they are, good or bad.
#
# Environment: RUNS (3), LOCAL_JOBS (the -j of the cases on this machine
# alone: its logical CPUs, the best for a build without Fusion), JOBS (the
# -j of the distributed case: the sum of the slots of all the nodes is
# best; LOCAL_JOBS if unset), FUSION (the fusion binary; a relative path
# is fine).
# Needs git, make and gcc; Git needs the zlib headers, AWS-LC needs cmake.
set -eu

project=${1:-git}
work=${2:-${HOME}/.cache/fusion-bench}
runs=${RUNS:-3}
fusion=${FUSION:-fusion}
# The script changes directory: a relative path to the binary must not
# break (a bare name is looked up in PATH as usual).
case $fusion in
/*) ;;
*/*) fusion=$(cd "$(dirname "$fusion")" && pwd)/$(basename "$fusion") ;;
esac
local_jobs=${LOCAL_JOBS:-$(nproc)}
jobs=${JOBS:-$local_jobs}
# The -j of each build command, set before each case.
J=$local_jobs
export J

say() { printf '%s\n' "$*" >&2; }
now() { cut -d' ' -f1 /proc/uptime; }
# Busy CPU seconds of the whole machine (every process), from /proc/stat.
cpu_busy() { awk '/^cpu / { print ($2 + $3 + $4 + $7 + $8) / 100 }' /proc/stat; }
median() { sort -n | awk '{ v[NR] = $1 } END { print v[int((NR + 1) / 2)] }'; }

mkdir -p "$work"
# Per case: how to build, clean and check, without Fusion (plain_*) and
# with it (fusion_*).
case $project in
git)
    src=$work/git-2.47.1
    [ -d "$src" ] || git clone --quiet --depth 1 --branch v2.47.1 https://github.com/git/git "$src"
    # Git 2.47.1 misses this dependency (clar.c includes clar.suite): with
    # cache hits the build gets fast enough to lose that race.
    rule='t/unit-tests/clar/clar.o: t/unit-tests/clar.suite'
    grep -qxF "$rule" "$src/config.mak" 2>/dev/null || printf '%s\n' "$rule" >>"$src/config.mak"
    plain_build='make -j"$J" NO_CURL=1 NO_OPENSSL=1 NO_EXPAT=1 NO_TCLTK=1 NO_GETTEXT=1 >/dev/null'
    plain_clean="make clean >/dev/null 2>&1 || true"
    plain_check="./git --version >/dev/null"
    fusion_build=$plain_build
    fusion_clean=$plain_clean
    fusion_check=$plain_check
    header=git-compat-util.h
    ;;
aws-lc)
    src=$work/aws-lc-1.41.1
    [ -d "$src" ] || git clone --quiet --depth 1 --branch v1.41.1 https://github.com/aws/aws-lc "$src"
    # CMake keeps the compiler's path, so Fusion goes in as the launcher of
    # a second build directory (it only distributes inside `fusion build`).
    options="-DCMAKE_BUILD_TYPE=Release -DBUILD_TESTING=OFF -DDISABLE_GO=ON -DDISABLE_PERL=ON"
    [ -f "$src/plain/CMakeCache.txt" ] || cmake -S "$src" -B "$src/plain" $options >/dev/null
    [ -f "$src/with-fusion/CMakeCache.txt" ] || cmake -S "$src" -B "$src/with-fusion" $options \
        -DCMAKE_C_COMPILER_LAUNCHER="$fusion;cc" -DCMAKE_CXX_COMPILER_LAUNCHER="$fusion;cc" >/dev/null
    plain_build='cmake --build plain -j "$J" >/dev/null'
    plain_clean="cmake --build plain --target clean >/dev/null 2>&1 || true"
    plain_check="test -f plain/crypto/libcrypto.a"
    fusion_build='cmake --build with-fusion -j "$J" >/dev/null'
    fusion_clean="cmake --build with-fusion --target clean >/dev/null 2>&1 || true"
    fusion_check="test -f with-fusion/crypto/libcrypto.a"
    header=include/openssl/base.h
    ;;
*)
    say "unknown project $project (git or aws-lc)"
    exit 2
    ;;
esac
cd "$src"
# The Master's shared cache outlives the runs: a define with a new value in
# a header every unit includes makes each distributed run compile anew.
# The clone gets the header back at the end.
# Only one at a time: a redefinition is an error with -Werror (AWS-LC).
fresh() {
    sed -i '/^#define FUSION_BENCH_RUN /d' "$header"
    printf '#define FUSION_BENCH_RUN %s\n' "$(date +%s%N)" >>"$header"
}
trap 'git checkout --quiet -- "$header" 2>/dev/null || true' EXIT

# One run of "$@" after a clean: prints "seconds cpu_seconds".
timed() {
    eval "$clean"
    start=$(now)
    busy=$(cpu_busy)
    "$@"
    end=$(now)
    used=$(cpu_busy)
    eval "$check"
    awk -v a="$start" -v b="$end" -v c="$busy" -v d="$used" \
        'BEGIN { printf "%.2f %.1f\n", b - a, d - c }'
}

# One run of a case, after "$prepare", appended to $work/$file.
once() {
    file=$1
    prepare=$2
    shift 2
    eval "$prepare"
    timed "$@" >>"$work/$file"
}

# A table row with the medians of a case's runs.
row() {
    printf '| %s | %s s | %s s |\n' "$1" \
        "$(cut -d' ' -f1 "$work/$2" | median)" "$(cut -d' ' -f2 "$work/$2" | median)"
}

say "Machine:"
say "  CPU: $(awk -F': ' '/^model name/ { print $2; exit }' /proc/cpuinfo) ($(nproc) logical)"
say "  Memory: $(awk '/^MemTotal/ { printf "%.1f GiB", $2 / 1048576 }' /proc/meminfo)"
say "  Compiler: GCC $(gcc -dumpfullversion 2>/dev/null || echo unknown)"
say "  System: $( (. /etc/os-release && echo "$PRETTY_NAME") 2>/dev/null || uname -sr)"
say "  Fusion: $("$fusion" --version 2>/dev/null || echo "$fusion")"
say "Project: $project, $runs runs per case, -j$local_jobs on this machine alone, -j$jobs distributed"

cache=$work/cache
# Distributed only if this machine's Master (or Worker) answers.
distributed=false
if "$fusion" build -- true 2>&1 | grep -q "distributes\|sends the build"; then
    distributed=true
fi
# The cases alternate run by run: a machine that heats up (a laptop slows
# down at 89 °C) makes the later runs slower, and all the runs of one case
# after all of another would charge that to Fusion (+17 % instead of +4 %
# on the T410).
: >"$work/t-plain"
: >"$work/t-empty"
: >"$work/t-full"
: >"$work/t-dist"
run=1
while [ "$run" -le "$runs" ]; do
    J=$local_jobs clean=$plain_clean check=$plain_check
    once t-plain ":" sh -c "$plain_build"
    clean=$fusion_clean check=$fusion_check
    once t-empty "rm -rf '$cache'" \
        env FUSION_CACHE_DIR="$cache" "$fusion" build --local -- sh -c "$fusion_build"
    once t-full ":" \
        env FUSION_CACHE_DIR="$cache" "$fusion" build --local -- sh -c "$fusion_build"
    if $distributed; then
        J=$jobs
        once t-dist "rm -rf '$cache'; fresh" \
            env FUSION_CACHE_DIR="$cache" "$fusion" build -- sh -c "$fusion_build"
    fi
    run=$((run + 1))
done
printf '| Case | Time (median) | CPU of this machine (median) |\n|---|---|---|\n'
row "Without Fusion" t-plain
row "Fusion here, empty cache" t-empty
row "Fusion here, full cache" t-full
if $distributed; then
    row "Fusion distributed, empty cache" t-dist
    say "Where the time went in one more distributed run (E1):"
    rm -rf "$cache"
    fresh
    eval "$clean"
    FUSION_CACHE_DIR="$cache" FUSION_TIMINGS=1 "$fusion" build -- sh -c "$fusion_build" 2>&1 >/dev/null |
        sed -n '/compilations:/,$p' >&2
else
    say "No Master or Worker answers on this machine: no distributed case."
fi
