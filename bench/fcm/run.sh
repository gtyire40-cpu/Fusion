#!/bin/sh
# Runs one load of the main battery WITHOUT Fusion and appends its time and
# a hash of its outputs to $FCM/results.tsv (docs/ejecucion-transparente.md,
# 12.1 and F0). T loads run the independent commands at once (xargs -P,
# one per CPU, one thread each); I loads are one command with every thread.
#   FCM=/path BLENDER=/path/blender sh run.sh APP T|I [PASS]
#   sh run.sh versions
# APP: ffmpeg gimp blender python latex git
set -eu
export LC_ALL=C
here=$(cd "$(dirname "$0")" && pwd)
FCM=${FCM:-$HOME/fusion-fcm}
BLENDER=${BLENDER:-blender}
in=$FCM/inputs
P=$(nproc)

if [ "${1:-}" = versions ]; then
  {
    echo "machine: $(hostname) $(uname -r) $(nproc) CPUs"
    echo "ffmpeg: $(command -v ffmpeg >/dev/null && ffmpeg -version | head -1 || echo missing)"
    echo "gimp: $(gimp --version 2>/dev/null || echo missing)"
    echo "blender: $("$BLENDER" --version 2>/dev/null | head -1 || echo missing)"
    echo "python: $(python3 --version) numpy $(python3 -c 'import numpy; print(numpy.__version__)' 2>/dev/null || echo missing)"
    echo "latexmk: $(latexmk --version 2>/dev/null | grep -o 'Version.*' || echo missing); $(pdflatex --version 2>/dev/null | head -1 || echo 'pdflatex missing')"
    echo "git: $(git --version)"
  }
  exit 0
fi

app=$1 load=$2 pass=${3:-1}
out=$FCM/out/$app-$load
rm -rf "$out" && mkdir -p "$out"
work=$FCM/work/$app-$load
rm -rf "$work" && mkdir -p "$work"
# Same dates inside PDFs and archives on every run.
export SOURCE_DATE_EPOCH=1700000000 FORCE_SOURCE_DATE=1
# One BLAS thread per command in T (I uses its own processes).
export OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1 MKL_NUM_THREADS=1
blender_quiet='import bpy; r=bpy.context.scene.render; r.use_stamp_date=r.use_stamp_time=r.use_stamp_render_time=r.use_stamp_frame=r.use_stamp_memory=r.use_stamp_hostname=r.use_stamp_filename=False'
gimp_filter() { # $1 in, $2 out, $3 blur radius
  printf '(let* ((img (car (gimp-file-load RUN-NONINTERACTIVE "%s" "%s"))) (d (car (gimp-image-get-active-drawable img)))) (plug-in-unsharp-mask RUN-NONINTERACTIVE img d 5 0.5 0) (plug-in-gauss RUN-NONINTERACTIVE img d %s %s 0) (file-png-save2 RUN-NONINTERACTIVE img d "%s" "%s" 0 9 0 0 0 0 0 0 0) (gimp-image-delete img))' "$1" "$1" "$3" "$3" "$2" "$2"
}

# Uptime, not the wall clock: an NTP or RTC correction mid-run gave negative times.
start=$(cut -d" " -f1 /proc/uptime)
case "$app-$load" in
  ffmpeg-T) ls "$in"/video/clip*.mp4 | xargs -P "$P" -I{} sh -c \
    'ffmpeg -nostdin -loglevel error -y -i "$1" -c:v libx264 -preset medium -crf 23 -threads 1 -c:a aac -fflags +bitexact -flags +bitexact -map_metadata -1 "$2/$(basename "$1")"' _ {} "$out" ;;
  ffmpeg-I) ffmpeg -nostdin -loglevel error -y -i "$in/video/long.mp4" -c:v libx264 -preset medium -crf 23 \
    -c:a aac -fflags +bitexact -flags +bitexact -map_metadata -1 "$out/long.mp4" ;;
  # One Script-Fu line per image, each one GIMP call.
  gimp-T) ls "$in"/images/img*.png | while read -r f; do
      gimp_filter "$f" "$out/$(basename "$f")" 4; echo; done | xargs -P "$P" -d '\n' -I{} \
      gimp -i -d -f -b {} -b '(gimp-quit 0)' >/dev/null 2>&1 ;;
  gimp-I) gimp -i -d -f -b "$(gimp_filter "$in/images/big.png" "$out/big.png" 60)" -b '(gimp-quit 0)' >/dev/null 2>&1 ;;
  blender-T) seq 1 24 | xargs -P "$P" -I{} "$BLENDER" -b "$in/orbita.blend" --python-expr "$blender_quiet" \
    -t 1 -o "$out/frame_####" -F PNG -f {} >/dev/null 2>&1 ;;
  blender-I) "$BLENDER" -b "$in/orbita.blend" --python-expr "$blender_quiet; r.resolution_percentage=300" \
    -t 0 -o "$out/frame_####" -F PNG -f 12 >/dev/null 2>&1 ;;
  python-T) ls "$in"/csv/*.csv | xargs -P "$P" -I{} sh -c \
    'python3 "$0/task.py" "$1" "$2/$(basename "$1" .csv).json"' "$here" {} "$out" ;;
  python-I) env -u OPENBLAS_NUM_THREADS -u OMP_NUM_THREADS python3 "$here/mp.py" "$out/all.json" "$in"/csv/*.csv ;;
  latex-T) cp "$in"/tex/doc*.tex "$work/" && ls "$work"/doc*.tex | xargs -P "$P" -I{} sh -c \
    'cd "$(dirname "$1")" && latexmk -pdf -interaction=batchmode -quiet "$(basename "$1")" >/dev/null 2>&1' _ {} \
    && cp "$work"/doc*.pdf "$out/" ;;
  latex-I) mkdir -p "$work/tex" && cp -r "$in/images" "$work/" && cp "$in"/tex/book.tex "$in"/tex/refs.bib "$work/tex/" \
    && (cd "$work/tex" && latexmk -pdf -interaction=batchmode -quiet book.tex >/dev/null 2>&1) && cp "$work/tex/book.pdf" "$out/" ;;
  git-T) cp -r "$in"/git/repo* "$work/" && ls -d "$work"/repo* | xargs -P "$P" -I{} sh -c \
    'git -C "$1" fsck --full --no-progress && git -C "$1" archive -o "$2/$(basename "$1").tar" main && git -C "$1" gc --aggressive --quiet' _ {} "$out" ;;
  git-I) cp -r "$in/git/big.git" "$work/" && git -C "$work/big.git" repack -a -d -f -q --depth=250 --window=250 \
    && git -C "$work/big.git" archive -o "$out/big.tar" main ;;
  *) echo "unknown load: $app $load" >&2; exit 2 ;;
esac
end=$(cut -d" " -f1 /proc/uptime)
secs=$(awk "BEGIN{printf \"%.2f\", $end - $start}")
files=$(find "$out" -type f | wc -l)
digest=$(python3 "$here/digest.py" "$out")
printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$(date -Is)" "$(hostname)" "$app" "$load" "$pass" "$secs" "$files" "$digest" | tee -a "$FCM/results.tsv"
