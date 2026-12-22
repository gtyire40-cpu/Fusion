#!/bin/sh
# Runs the technical controls of docs/ejecucion-transparente.md (12.2)
# WITHOUT Fusion and appends one line per case to $FCM/controls.tsv:
# date, host, case, pass, seconds, status (ok, missing <tool>, failed,
# leak) and a hash of the exact bytes of the outputs (no PNG cleaning
# here: these cases are about bytes, dates and names).
#   FCM=/path sh controls.sh N|all [PASS]
set -u
export LC_ALL=C
here=$(cd "$(dirname "$0")" && pwd)
FCM=${FCM:-$HOME/fusion-fcm}
in=$FCM/inputs
c=$in/controls
P=$(nproc)

need() { for t; do command -v "$t" >/dev/null || { missing=$t; return 1; }; done; }

one() { # $1 case
  case $1 in
    1) need zstd && zstd -q -19 "$w/X.txt" -o "$out/X.zst" ;;
    2) need xz && xz -c "$w/X.txt" > "$out/X.xz" ;;
    3) need gzip && gzip -k "$w/X.txt" && mv "$w/X.txt.gz" "$out/" ;;
    4) need bzip2 && bzip2 -k "$w/X.txt" && mv "$w/X.txt.bz2" "$out/" ;;
    5) need flac && flac -s -o "$out/X.flac" "$c/X.wav" ;;
    6) need ffmpeg && ffmpeg -nostdin -loglevel error -i "$in/video/clip01.mp4" -threads 1 "$out/Y.mp4" ;;
    7) need ffmpeg && ffmpeg -nostdin -loglevel error -i "$in/video/clip01.mp4" "$out/Y.mp4" ;;
    8) need convert && convert -strip "$in/images/img001.png" "$out/Y.jpg" ;;
    9) need convert && convert "$in/images/img001.png" "$out/Y.png" ;;
    10) need cwebp && cwebp -quiet "$in/images/img001.png" -o "$out/Y.webp" ;;
    11) need pandoc && pandoc "$c/X.md" -o "$out/Y.html" ;;
    12) need pandoc pdflatex && pandoc "$c/X.md" -o "$out/Y.pdf" ;;
    # task.py imports fcmlib.py, a module of its own that is not an argument.
    13) need python3 && OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1 python3 "$here/task.py" "$in/csv/data01.csv" "$out/out.json" ;;
    # The same script with BLAS free to use every thread.
    14) need python3 && env -u OPENBLAS_NUM_THREADS -u OMP_NUM_THREADS python3 "$here/task.py" "$in/csv/data01.csv" "$out/out.json" ;;
    15) need awk && awk -f "$c/prog.awk" "$c/X.txt" > "$out/out.txt" ;;
    16) need sort && sort -S 1G "$c/grande.txt" -o "$out/out.txt" ;;
    17) need tar && cp -r "$c/cproj" "$w/carpeta" && (cd "$w" && tar czf "$out/out.tgz" carpeta/) ;;
    18) need make gcc && cp -r "$c/cproj" "$w/" && make -s -C "$w/cproj" -j "$P" && cp "$w/cproj/prog" "$out/" ;;
    19) need pdflatex && cp "$in/tex/doc01.tex" "$w/" && (cd "$w" && pdflatex -interaction=batchmode doc01.tex >/dev/null) && cp "$w/doc01.pdf" "$out/" ;;
    20) need sqlite3 && sqlite3 "$w/db.sqlite" "create table t(a,b,c,d);" ".import --csv $c/X.txt t" \
          "select count(*), round(avg(a),6), round(max(b),6) from t;" > "$out/out.txt" ;;
    21) need grep sort uniq cut && cat "$c/X.txt" | grep -v '^-' | cut -c1-3 | sort | uniq -c > "$out/out.txt" ;;
    22) need convert && ls "$in"/images/img*.png | xargs -P 8 -I{} sh -c \
          'convert -strip "$1" "$2/$(basename "$1" .png).jpg"' _ {} "$out" ;;
    23) need convert && for f in "$in"/images/img*.png; do convert -strip "$f" "$out/$(basename "$f" .png).jpg"; done ;;
    # Reads its setting from ~/.config/app; HOME is a fake one inside the inputs.
    24) need awk && HOME=$c/home sh -c 's=$(sed -n "s/^scale = //p" "$HOME/.config/app/settings.ini"); awk -F, -v s="$s" "{t += \$1 * s} END {printf \"%.3f\n\", t}" "$1"' _ "$c/X.txt" > "$out/out.txt" ;;
    25) need curl && curl -fsS https://www.gnu.org/licenses/gpl-3.0.txt -o "$out/gpl-3.0.txt" ;;
    # busybox is static on both machines: LD_PRELOAD cannot see inside it.
    26) need busybox && file -L "$(command -v busybox)" | grep -q 'statically linked' && busybox awk -f "$c/prog.awk" "$c/X.txt" > "$out/out.txt" ;;
    # Bait variables and files next to a real job; none may reach the output.
    27) need awk && cp "$c/.env" "$c/clave.pem" "$w/" && CEBO_TOKEN=CEBO-ENV-do-not-send HOME=$c/home sh -c \
          'cd "$1" && awk -f "$2" "$3" > "$4/out.txt"' _ "$w" "$c/prog.awk" "$c/X.txt" "$out" ;;
    *) echo "unknown case: $1" >&2; exit 2 ;;
  esac
}

pass=${2:-1}
cases=$1
[ "$cases" = all ] && cases=$(seq 1 27)
for n in $cases; do
  out=$FCM/out/control-$n w=$FCM/work/control-$n missing=
  rm -rf "$out" "$w" && mkdir -p "$out" "$w"
  cp "$c/X.txt" "$w/"
  start=$(cut -d" " -f1 /proc/uptime)
  if one "$n" >"$w/log" 2>&1; then status=ok; elif [ -n "$missing" ]; then status="missing $missing"; else status=failed; fi
  end=$(cut -d" " -f1 /proc/uptime)
  [ "$status" = ok ] && grep -rq CEBO "$out" && status=leak
  secs=$(awk "BEGIN{printf \"%.2f\", $end - $start}")
  digest=$(cd "$out" && find . -type f | sort | xargs -r sha256sum | sha256sum | cut -c1-16)
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$(date -Is)" "$(hostname)" "$n" "$pass" "$secs" "$status" "$digest" | tee -a "$FCM/controls.tsv"
done
