"""Python load T: one call per file. python3 task.py data.csv out.json"""
import sys

import fcmlib

fcmlib.dump(fcmlib.analyse(sys.argv[1]), sys.argv[2])
