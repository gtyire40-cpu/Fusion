#!/bin/sh
# What Fusion itself costs (E1; docs/planificador.md, "Sobrecoste"): CPU and
# memory of the Master and one Worker, idle, with 200 short jobs and with
# 10 jobs that print 8 MiB each. POSIX sh, Linux.
#
#   MASTER_PID=… WORKER_PID=… DATA=master-data-dir bench/overhead.sh
#
# Run it on the machine of both processes, with that Worker as the only one
# taking jobs (drain the others), and these two types in its job-types.json:
#   "echo":   { "program": "/bin/echo", "allow_args": true },
#   "chatty": { "program": "/bin/sh", "allow_args": true, "fixed_args":
#               ["-c", "head -c \"$1\" /dev/zero | tr '\\0' a | fold -w 100", "chatty"] }
# FUSION: the fusion binary (default: fusion).
set -eu
F=${FUSION:-fusion}; D="--data-dir ${DATA:?set DATA to the Master data directory}"
M=${MASTER_PID:?}; W=${WORKER_PID:?}
HZ=$(getconf CLK_TCK)
cpu() { awk '{print $14+$15}' "/proc/$1/stat"; }
mem() { awk '/VmRSS|VmHWM/{printf "%s %d MiB ", $1, $2/1024}' "/proc/$1/status"; }
snap() { echo "$(cpu "$M") $(cpu "$W")"; }
report() { # label "before" "after" jobs seconds
  set -- "$1" $2 $3 "$4" "$5"
  echo "$1: Master $(( ($4-$2)*1000/HZ )) ms CPU, Worker $(( ($5-$3)*1000/HZ )) ms CPU;" \
    "per job Master $(( ($4-$2)*1000/HZ/$6 )) ms, Worker $(( ($5-$3)*1000/HZ/$6 )) ms; $7 s"
}
batch() { # args…: queues a batch and waits for it
  # $D first: after the job's arguments it would be one more of them, and
  # the batch would go to the default Master.
  id=$($F job submit $D "$@" </dev/null | grep -o "Batch [0-9a-f-]*" | cut -d" " -f2)
  [ -n "$id" ] || { echo "the batch was not queued" >&2; exit 1; }
  while ! $F batch show "$id" $D </dev/null 2>/dev/null | grep -q "^Done: \([0-9]*\)/\1 "; do sleep 0.2; done
}
echo "Memory at the start: Master $(mem "$M")/ Worker $(mem "$W")"
a=$(snap); sleep 60; b=$(snap); report "Idle 60 s" "$a" "$b" 1 60
s=$(date +%s.%N); a=$(snap); batch --range 1-200 --per 1 echo "{first}"; b=$(snap); e=$(date +%s.%N)
report "200 short jobs" "$a" "$b" 200 "$(echo "$e - $s" | bc)"
s=$(date +%s.%N); a=$(snap); batch --range 1-10 --per 1 chatty 8388608 "{first}"; b=$(snap); e=$(date +%s.%N)
report "10 jobs printing 8 MiB" "$a" "$b" 10 "$(echo "$e - $s" | bc)"
echo "Memory at the end: Master $(mem "$M")/ Worker $(mem "$W")"
