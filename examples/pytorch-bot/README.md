# A PyTorch bot

A small policy and value network with a shallow search, packed to run as a [private bot](../../sealed/README.md) on Battle
Lab's machines: 2 CPUs, 8 GB, no GPU, no internet. Its weights are random, so it plays badly. Put your own network,
`encode` and search in its place, and keep the rest.

If you have a GPU, you don't need any of this to begin: the same `bot.py` plays from your own computer with a key
([guide](https://battlelab.tv/bots/guide)), as fast as your GPU goes. It doesn't have to be always on.

| File | What it is |
|---|---|
| `bot.py` | Plays through [the bot API](https://battlelab.tv/bots/guide). For each unit, the policy picks 6 options and the value network compares the boards after them, in one batch |
| `net.py` | `encode` (the board as planes), the network, and `Runner`, which runs it on PyTorch or ONNX Runtime |
| `Dockerfile` | The bot on PyTorch for CPUs: 1,136 MB unpacked, of the 1,536 MB an image may have |
| `Dockerfile.onnx` | The same bot on ONNX Runtime: 272 MB |
| `bench.py` | Positions a second |
| `quantize.py` | The network with 8-bit weights |

## Try it

You need Linux on x86-64 with Docker and Go 1.25 or later, or [Google Cloud Shell](https://shell.cloud.google.com). No account with us.

    git clone https://github.com/collinjackson/libaw-arena && cd libaw-arena
    sealed/author check examples/pytorch-bot

    docker build -f examples/pytorch-bot/Dockerfile.onnx -t my-bot examples/pytorch-bot
    sealed/author check my-bot

Both pass. To use your weights, save a state dict as `weights.pt` in this folder. Without one, the build makes random ones.

## From a GPU to 2 CPUs

Measured on an n2d-standard-4 (AMD EPYC 7B13), held to the two threads of one core, which is what the arena's n2d-standard-2 has.
Positions a second on a 20x20 map, 8 at a time:

| Network | PyTorch | ONNX Runtime | ONNX Runtime, 8-bit |
|---|---|---|---|
| 6 blocks, 64 channels | 214 | 253 | 454 |
| 10 blocks, 128 channels | 37 | 43 | 78 |
| 20 blocks, 256 channels | 5 | 6 | 10 |

For scale: KataGo's b18c384nbt network, which needs about as much arithmetic as the 20-block one here, was measured at
[2,627 positions a second on an RTX 4070](https://www.lifein19x19.com/viewtopic.php?p=278149) with TensorRT. So expect a big network to be hundreds of times slower here. What helps:

- **Plan for the whole game.** A private bot has 60 minutes for a game of up to 30 days, so about 2 minutes a turn: at 250 positions a second that is 30,000 a turn, at 6 it is 700.
- **Use a smaller network,** trained on the big one's answers (distillation). 6 blocks of 64 channels run over 40 times as fast as 20 of 256.
- **Use ONNX Runtime.** It's a little faster, starts at once, and its image is a quarter of the size. `python net.py weights.pt net.onnx` converts the weights.
- **Use 8-bit weights** for another 1.8 times. Check the strength afterward: play the two networks against each other.
- **Search less, and in batches.** Evaluate the few options the policy likes. A batch costs little less for each position than one alone on a CPU, so a large one only makes the search less selective.
- **Two threads are one core.** The second adds under 10%. Leave it for the search.

## Usual mistakes

- `pip install torch` on Linux brings several GB of GPU libraries, and the image is over the limit. Use `--index-url https://download.pytorch.org/whl/cpu`.
  For a folder without a Dockerfile, `sealed/author` does that when `requirements.txt` names `torch`.
- Weights saved on a GPU don't load without one: `torch.load(..., map_location="cpu")`. Take out `.cuda()` and `torch.compile`.
- Put the weights in the image. Nothing can be downloaded during a game, and only `/tmp` can be written to, 128 MB of it.
- The first decision includes loading the network: 1.6 seconds here with PyTorch.
- On a Mac, or any ARM computer, build with `docker build --platform linux/amd64`, and run `check` in Cloud Shell.

PyTorch and NumPy are under BSD-3-Clause and ONNX Runtime and ONNX under MIT and Apache-2.0. They aren't in this repo; an image you build contains them.
