"""The battery's own module: a Python task depends on it without it being in
the command line (a hidden dependency, on purpose)."""
import json

import numpy as np


def analyse(path):
    """Reads a CSV of 4 columns and returns a few figures, rounded so that
    the output is the same bytes on every machine with one BLAS thread."""
    data = np.loadtxt(path, delimiter=",")
    cov = np.cov(data[:, :3].T)
    big = np.kron(np.eye(400), cov) + np.diag(np.linspace(1, 2, 1200))
    for _ in range(18):
        values = np.linalg.eigvalsh(big)
        big = big + np.outer(values, values) * 1e-9
    spectrum = np.abs(np.fft.rfft(data[:, 3]))[:8]
    return {
        "rows": int(data.shape[0]),
        "eigen_top": [round(float(v), 6) for v in values[-3:]],
        "spectrum": [round(float(v), 3) for v in spectrum],
    }


def dump(result, path):
    with open(path, "w") as out:
        json.dump(result, out, sort_keys=True, indent=1)
