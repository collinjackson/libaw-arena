"""How many positions a second a network evaluates on a CPU: python bench.py NET [THREADS] [HEIGHT WIDTH]"""
import sys, time

import numpy as np

import net

path, threads, h, w = sys.argv[1], *(int(a) for a in (sys.argv[2:] + ["2", "20", "20"][len(sys.argv) - 2:]))
evaluate = net.Runner(path, threads)
for n in (1, 8, 32):
    x = np.random.default_rng(1).random((n, net.PLANES, h, w), np.float32)
    for _ in range(3):
        evaluate(x)
    began, done = time.perf_counter(), 0
    while time.perf_counter() - began < 4:
        evaluate(x)
        done += n
    print(f"{path}: {done / (time.perf_counter() - began):.0f} positions a second, {n} at a time, {threads} threads, {w}x{h}")
