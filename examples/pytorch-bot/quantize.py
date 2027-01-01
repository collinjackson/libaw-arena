"""The network with 8-bit weights and activations, for ONNX Runtime: python quantize.py net.onnx net-int8.onnx positions.npy

positions.npy: a few hundred positions from real games, as net.encode gives them, [N, PLANES, H, W]. They set the ranges, so random
ones make a bad network. Needs `pip install onnx onnxruntime`."""
import os, sys, tempfile

import numpy as np
from onnxruntime.quantization import CalibrationDataReader, QuantType, quantize_static
from onnxruntime.quantization.shape_inference import quant_pre_process


class Positions(CalibrationDataReader):
    def __init__(self, x, n=8):
        self.batches = iter([{"x": x[i:i + n].astype(np.float32)} for i in range(0, len(x), n)])

    def get_next(self):
        return next(self.batches, None)


source, target, positions = sys.argv[1:]
with tempfile.TemporaryDirectory() as folder:
    ready = os.path.join(folder, "ready.onnx")
    quant_pre_process(source, ready, skip_symbolic_shape=True)
    # Signed weights with a bit to spare: the arena's CPU has no VNNI, and its 8-bit multiply-add can saturate without that.
    quantize_static(ready, target, Positions(np.load(positions)), activation_type=QuantType.QUInt8, weight_type=QuantType.QInt8,
                    per_channel=True, reduce_range=True)
