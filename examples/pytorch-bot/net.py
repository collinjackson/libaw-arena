"""A policy and value network for Advance Wars positions, and the two ways to run it on a CPU.

  python net.py weights.pt               random weights, to have something to run
  python net.py weights.pt net.onnx      the same network for ONNX Runtime

Replace `encode`, `Net` and the weights with your own. `Runner` is all that bot.py uses."""
import os, sys

import numpy as np

BLOCKS, CHANNELS = int(os.environ.get("BLOCKS", 6)), int(os.environ.get("CHANNELS", 64))

TILES = "PLAINS WOODS MOUNTAIN ROAD BRIDGE RIVER SEA SHOAL REEF PIPE PIPE_SEAM PIPE_RUBBLE MISSILE_SILO EMPTY_MISSILE_SILO TELEPORTER CITY BASE AIRPORT PORT HQ COM_TOWER LAB MEGABASE".split()
UNITS = "INFANTRY MECH RECON TANK MD_TANK NEOTANK MEGATANK APC ARTILLERY ROCKETS ANTI_AIR MISSILES PIPERUNNER T_COPTER B_COPTER FIGHTER BOMBER STEALTH BLACK_BOMB LANDER CRUISER SUB BATTLESHIP CARRIER BLACK_BOAT".split()
ACTIONS = "WAIT ATTACK ATTACK_STRUCTURE CAPTURE SUPPLY LOAD JOIN UNLOAD LAUNCH_MISSILE DIVE SURFACE CLOAK DECLOAK BLACK_BOAT_REPAIR DELETE_UNIT ACTIVATE_POWER".split()
# Planes in: the tiles, each side's units, then the twelve that `encode` names.
T, U = {t: i for i, t in enumerate(TILES)}, {u: i for i, u in enumerate(UNITS)}
MORE = len(TILES) + 2 * len(UNITS)
PLANES = MORE + 12
# Planes out, added up for an option: the tile it starts from, the tile it ends on, what it does there, and what it builds.
A = {a: 2 + i for i, a in enumerate(ACTIONS)}
B = {u: 2 + len(ACTIONS) + i for i, u in enumerate(UNITS)}
POLICY = 2 + len(ACTIONS) + len(UNITS)


def encode(board, me):
    """The observation's battlefield as planes, float32 [PLANES, height, width], seen by player `me`."""
    grid = board["map"]
    x = np.zeros((PLANES, grid["height"], grid["width"]), np.float32)
    for r, row in enumerate(grid["tiles"]):
        for c, tile in enumerate(row):
            if tile in T:
                x[T[tile], r, c] = 1
    for p in board["properties"]:
        if p["ownerId"]:
            x[MORE + (p["ownerId"] != me), p["y"], p["x"]] = 1
        x[MORE + 2, p["y"], p["x"]] = p["captureProgress"] / 20
    for u in board["units"]:
        if u.get("carriedBy") or u["type"] not in U:        # a passenger doesn't stand on the tile
            continue
        at = u["y"], u["x"]
        x[(len(TILES) + (u["ownerId"] != me) * len(UNITS) + U[u["type"]], *at)] = 1
        x[(MORE + 3, *at)] = (100 if u["hp"] is None else u["hp"]) / 100
        x[(MORE + 4, *at)] = u["hasActed"]
        x[(MORE + 5, *at)] = (u["fuel"] or 0) / 99
        x[(MORE + 6, *at)] = u["ammo"] != 0
    for p in board["players"]:
        i = 2 * (p["id"] != me)
        x[MORE + 7 + i] = p["funds"] / 50_000
        x[MORE + 8 + i] = p["powerMeter"] / 90_000
    x[MORE + 11] = board["day"] / 30
    return x


def make():
    import torch
    from torch import nn

    def conv(i, o, k=3):
        return nn.Sequential(nn.Conv2d(i, o, k, padding=k // 2, bias=False), nn.BatchNorm2d(o))

    class Block(nn.Module):
        def __init__(self, c):
            super().__init__()
            self.a, self.b = conv(c, c), conv(c, c)

        def forward(self, x):
            return torch.relu(x + self.b(torch.relu(self.a(x))))

    class Net(nn.Module):
        def __init__(self, blocks=BLOCKS, c=CHANNELS):
            super().__init__()
            self.stem = conv(PLANES, c)
            self.blocks = nn.Sequential(*[Block(c) for _ in range(blocks)])
            self.policy = nn.Conv2d(c, POLICY, 1)
            self.value = nn.Sequential(nn.Linear(c, c), nn.ReLU(), nn.Linear(c, 1), nn.Tanh())

        def forward(self, x):
            x = self.blocks(torch.relu(self.stem(x)))
            return self.policy(x), self.value(x.mean((2, 3)))[:, 0]

    return Net()


class Runner:
    """Runner(path)(planes [N, PLANES, H, W]) gives the policy planes and each position's value, as numpy arrays.
    A .onnx file runs on ONNX Runtime, and needs no PyTorch. Anything else is a PyTorch state dict."""

    def __init__(self, path, threads=2):
        if path.endswith(".onnx"):
            import onnxruntime as ort
            o = ort.SessionOptions()
            o.intra_op_num_threads = threads
            s = ort.InferenceSession(path, o, providers=["CPUExecutionProvider"])
            self.run = lambda x: s.run(None, {"x": x})
        else:
            import torch
            torch.set_num_threads(threads)
            net = make()
            net.load_state_dict(torch.load(path, map_location="cpu", weights_only=True))     # it was saved on a GPU
            net = net.eval().to(memory_format=torch.channels_last)

            def run(x):
                with torch.inference_mode():
                    p, v = net(torch.from_numpy(x).to(memory_format=torch.channels_last))
                return p.numpy(), v.numpy()
            self.run = run

    def __call__(self, x):
        return self.run(x)


if __name__ == "__main__":
    import torch
    weights, *onnx = sys.argv[1:]
    net = make()
    if os.path.exists(weights):
        net.load_state_dict(torch.load(weights, map_location="cpu", weights_only=True))
    else:
        torch.save(net.state_dict(), weights)
    if onnx:
        size = {0: "n", 2: "h", 3: "w"}     # any number of positions, on a map of any size
        torch.onnx.export(net.eval(), (torch.zeros(2, PLANES, 20, 20),), onnx[0], input_names=["x"], output_names=["policy", "value"],
                          dynamic_axes={"x": size, "policy": size, "value": {0: "n"}}, dynamo=False)
