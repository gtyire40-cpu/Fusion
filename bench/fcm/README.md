# Main battery of transparent execution (F0)

The six applications of [docs/ejecucion-transparente.md](../../docs/ejecucion-transparente.md) (section 12.1), each with a load of independent tasks (T) and one internal operation (I), run **without Fusion** to get the reference times.

| App | T | I |
| --- | --- | --- |
| FFmpeg | 24 clips of 60 s, one `ffmpeg -threads 1` each | one clip of 10 min, all threads |
| GIMP | 100 images 1280x720, one `gimp -i -b` each (unsharp + blur) | one image 6000x4000, blur of radius 60 |
| Blender | 24 frames of `orbita.blend`, one `blender -b -f N -t 1` each (the generic path, not `fusion render`) | one frame at 300 %, all threads |
| Python | 24 CSV files, one `python3 task.py` each (with its own module and numpy, one BLAS thread) | one `mp.py` with `multiprocessing` |
| LaTeX | 10 documents of 30 TikZ pages, one `latexmk -pdf` each | one book of 120 pages with figures and a bibliography |
| Git | 10 repositories of 8000 commits: `fsck`, `archive`, `gc --aggressive` each | `repack -a -d -f` of a synthetic repository of 60 000 commits |

T commands run at once with `xargs -P` (one per CPU). Each machine prints its versions with `sh run.sh versions`.

```sh
FCM=~/fusion-fcm BLENDER=/path/blender sh make-inputs.sh   # once, on one machine
rsync -a ~/fusion-fcm/inputs other:fusion-fcm/                                 # same inputs everywhere
FCM=~/fusion-fcm BLENDER=/path/blender sh run.sh ffmpeg T 1                     # one load, pass 1
```

Every input is generated, nothing is downloaded: clips and images from FFmpeg's `life` and `mandelbrot` sources, the scene from `make_scene.py`, CSV files from numpy with fixed seeds, LaTeX documents and synthetic Git repositories (`make_git.py`) written by the script. Their SHA-256 go to `$FCM/inputs.sha256`.

`run.sh` appends to `$FCM/results.tsv`: date, machine, app, load, pass, seconds, output files and a hash of all outputs. Two passes with the same hash and times within ±5 % make the battery reproducible (the F0 GO). Dates inside PDFs and archives are fixed with `SOURCE_DATE_EPOCH`; PNG files count only their image (header and pixels; `digest.py`), because Blender and GIMP write times and dates in their metadata.

## Technical controls (12.2)

`FCM=~/fusion-fcm sh controls.sh all 1` runs the 27 controls without Fusion (`controls.sh 7 2` runs case 7, pass 2) and appends to `$FCM/controls.tsv`: date, machine, case, pass, seconds, status and a hash of the exact output bytes. Status is `ok`, `missing <tool>`, `failed`, or `leak` when a bait (`CEBO`) reaches the output. Cases 24 and 27 use a fake home folder inside the inputs, never the real one. Case 26 uses `busybox`, which must be statically linked. Case 25 downloads one public text file with `curl`.
