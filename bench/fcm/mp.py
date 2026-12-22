"""Python load I: one script that analyses every file with multiprocessing.
python3 mp.py out.json data1.csv data2.csv ..."""
import multiprocessing
import sys

import fcmlib

if __name__ == "__main__":
    with multiprocessing.Pool() as pool:
        results = pool.map(fcmlib.analyse, sys.argv[2:])
    fcmlib.dump(dict(zip(sys.argv[2:], results)), sys.argv[1])
