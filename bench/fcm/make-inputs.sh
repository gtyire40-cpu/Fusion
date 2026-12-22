#!/bin/sh
# Builds the inputs of the main battery (docs/ejecucion-transparente.md,
# 12.1) in $FCM/inputs, the same bytes on every run, and lists their
# SHA-256 in $FCM/inputs.sha256. Needs ffmpeg, Blender, Python with numpy
# and git; run it on one machine and copy $FCM/inputs to the others.
#   FCM=/path BLENDER=/path/blender sh make-inputs.sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
FCM=${FCM:-$HOME/fusion-fcm}
BLENDER=${BLENDER:-blender}
in=$FCM/inputs
mkdir -p "$in/video" "$in/images" "$in/csv" "$in/tex" "$in/git"
ff="ffmpeg -nostdin -loglevel error -y"

# FFmpeg T: 24 clips of 60 s (each a different "life" pattern, so they do
# not compress alike); I: one of 10 min.
for n in $(seq -w 1 24); do
  [ -s "$in/video/clip$n.mp4" ] || $ff -f lavfi -i "life=s=640x360:seed=$n:mold=10:rate=30:ratio=0.2" \
    -f lavfi -i "sine=frequency=$((200 + 10 * ${n#0})):sample_rate=48000" -t 60 \
    -c:v libx264 -preset veryfast -threads 1 -c:a aac -fflags +bitexact -flags +bitexact \
    -map_metadata -1 "$in/video/clip$n.mp4"
done
[ -s "$in/video/long.mp4" ] || $ff -f lavfi -i "life=s=1280x720:seed=99:mold=10:rate=30:ratio=0.2" \
  -f lavfi -i "sine=frequency=330:sample_rate=48000" -t 600 \
  -c:v libx264 -preset veryfast -threads 1 -c:a aac -fflags +bitexact -flags +bitexact \
  -map_metadata -1 "$in/video/long.mp4"

# GIMP T: 100 images 1280x720 (frames of a Mandelbrot zoom); I: one of 6000x4000.
[ -s "$in/images/img100.png" ] || $ff -f lavfi -i "mandelbrot=s=1280x720:rate=10" -frames:v 100 \
  -fflags +bitexact "$in/images/img%03d.png"
[ -s "$in/images/big.png" ] || $ff -f lavfi -i "mandelbrot=s=6000x4000" -frames:v 1 \
  -fflags +bitexact "$in/images/big.png"

# Blender: the Alfa 1a scene (Cycles on CPU, 24 frames).
[ -s "$in/orbita.blend" ] || "$BLENDER" -b --factory-startup --python "$here/make_scene.py" -- "$in/orbita.blend" >/dev/null

# Python: 24 CSV files of 100 000 rows.
python3 - "$in/csv" <<'EOF'
import sys, numpy as np
for n in range(1, 25):
    path = f"{sys.argv[1]}/data{n:02d}.csv"
    rng = np.random.default_rng(n)
    data = rng.normal(size=(100_000, 4)).cumsum(axis=0)
    np.savetxt(path, data, fmt="%.6f", delimiter=",")
EOF

# LaTeX T: 10 documents of 30 TikZ pages; I: one with 120 pages, figures
# (the GIMP images) and a bibliography.
# printf, not echo: sh's echo turns \b, \n or \t of LaTeX commands into control characters.
line() { printf '%s\n' "$1"; }
page() { # $1 = seed: a page of a TikZ drawing that takes some work
  printf '\\begin{tikzpicture}\n\\foreach \\i in {1,...,400} {\\pgfmathsetseed{%s\\i}\\pgfmathtruncatemacro\\c{mod(\\i,100)}\\draw[blue!\\c!red] (rnd*16,rnd*22) circle (rnd*0.6);}\n\\end{tikzpicture}\n\\newpage\n' "$1"
}
head='\documentclass{article}\usepackage[margin=1cm]{geometry}\usepackage{tikz}\usepackage{graphicx}\pdftrailerid{}\begin{document}'
for n in $(seq -w 1 10); do
  { line "$head"; line "Document $n"; for p in $(seq 1 30); do page "$n$p"; done; line '\end{document}'; } > "$in/tex/doc$n.tex"
done
{
  line "$head"; line 'The book \cite{knuth,lamport}.\tableofcontents'
  for p in $(seq 1 120); do
    [ $((p % 10)) = 1 ] && line "\\section{Part $p}"
    [ $((p % 6)) = 0 ] && line "\\includegraphics[width=\\linewidth]{../images/img$(printf %03d $((p / 6))).png}\\newpage"
    page "9$p"
  done
  line '\bibliographystyle{plain}\bibliography{refs}\end{document}'
} > "$in/tex/book.tex"
cat > "$in/tex/refs.bib" <<'EOF'
@book{knuth, author = {Donald E. Knuth}, title = {The {\TeX}book}, publisher = {Addison-Wesley}, year = {1984}}
@book{lamport, author = {Leslie Lamport}, title = {{\LaTeX}: A Document Preparation System}, publisher = {Addison-Wesley}, year = {1994}}
EOF

# Git T: 10 synthetic repositories of 8000 commits; I: one of 60 000.
for n in $(seq -w 1 10); do
  repo=$in/git/repo$n
  [ -d "$repo" ] && continue
  git init -q --bare -b main "$repo"
  python3 "$here/make_git.py" "$n" 8000 | git -C "$repo" fast-import --quiet
done
if [ ! -d "$in/git/big.git" ]; then
  git init -q --bare -b main "$in/git/big.git"
  python3 "$here/make_git.py" 99 60000 | git -C "$in/git/big.git" fast-import --quiet
fi

# Controls (12.2): a text file X, a big text, a WAV, a Markdown document,
# a small C project, an awk program and the files of cases 24 and 27.
c=$in/controls
mkdir -p "$c/cproj"
[ -s "$c/X.txt" ] || cat "$in"/csv/data0[1-9].csv "$in/csv/data10.csv" > "$c/X.txt"
[ -s "$c/grande.txt" ] || cat "$in"/csv/*.csv > "$c/grande.txt"
[ -s "$c/X.wav" ] || $ff -f lavfi -i "sine=frequency=440:sample_rate=48000" -t 120 -fflags +bitexact -flags +bitexact "$c/X.wav"
{ line '# Control document'; for n in $(seq 1 300); do line "## Part $n"; line "Text of part $n with *emphasis*, \`code\` and a [link](https://example.org/$n)."; done; } > "$c/X.md"
for n in $(seq -w 1 60); do
  { line '#include <stdio.h>'; line "double f$n(int k) { double s = 0; for (int i = 1; i < k; i++) s += 1.0 / (i * (double)1$n); return s; }"; } > "$c/cproj/f$n.c"
done
{ line '#include <stdio.h>'; for n in $(seq -w 1 60); do line "double f$n(int k);"; done
  line 'int main(void) { double t = 0;'; for n in $(seq -w 1 60); do line "  t += f$n(1000);"; done; line '  printf("%f\n", t); return 0; }'; } > "$c/cproj/main.c"
printf '%s\n' 'CFLAGS = -O2' 'OBJ = $(patsubst %.c,%.o,$(wildcard *.c))' 'prog: $(OBJ)' '	$(CC) -o $@ $(OBJ)' > "$c/cproj/Makefile"
printf '%s\n' 'BEGIN { FS = "," }' '{ for (i = 1; i <= NF; i++) { s[i] += $i; q[i] += $i * $i } }' 'END { for (i = 1; i <= 4; i++) printf "%d %.3f %.3f\n", i, s[i] / NR, q[i] / NR }' > "$c/prog.awk"
mkdir -p "$c/home/.config/app" "$c/home/.ssh"
printf '%s\n' '[app]' 'scale = 3' > "$c/home/.config/app/settings.ini"
printf '%s\n' 'CEBO-SSH-do-not-send' > "$c/home/.ssh/cebo"
printf '%s\n' 'CEBO_TOKEN=CEBO-ENV-FILE-do-not-send' > "$c/.env"
printf '%s\n' '-----BEGIN CEBO KEY-----' 'CEBO-PEM-do-not-send' > "$c/clave.pem"

cd "$in"
find . -type f ! -path './git/*' -print0 | sort -z | xargs -0 sha256sum > "$FCM/inputs.sha256"
for repo in git/*; do echo "$(git -C "$repo" rev-parse main)  $repo (commit)"; done >> "$FCM/inputs.sha256"
echo "inputs in $in; hashes in $FCM/inputs.sha256"
