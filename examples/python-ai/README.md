# Pocket Transformer

There’s a key in the red pocket, a leaf in the blue pocket and a star in the gold pocket. What’s in the blue pocket?

Train a 2,404-parameter Transformer to look up the answer. U builds the dataset, defines the model and runs training and inference. PyTorch supplies tensors, layers and automatic differentiation through the [Python bridge](../../stdlib/python/README.md). Everything runs offline on one CPU thread.

## Try it

Start at the repository root with the Python-enabled U 0.2 CLI (`ulang`) on `PATH`. Activate the virtual environment containing PyTorch so that `python` and `ulang` use the same packages. The [PyTorch setup instructions](../python-pytorch/README.md#set-up-pytorch) cover both. This example only needs `torch` and the Python standard library. Run `ulang python-info` to check the linked CPython version. Use a virtual environment with that same Python minor version (3.13 or 3.14).

```sh
ulang run examples/python-ai/main.u
```

Here’s a run with seed 7 and PyTorch 2.16 on Linux. Small numerical differences across builds are normal.

```text
Cross entropy    1.4348 → 0.0004
Held out         48 / 48 correct

What is in the blue pocket?

  Token      Object    Attention
  red        key            0.0%
  blue       leaf          99.1%
  gold       star           0.0%
  question   ?              0.9%

Prediction       leaf (99.98%)
```

The two percentages answer different questions. The attention column shows how much weight the question token gave each input when mixing values. It can also attend to itself. The final percentage is the model’s softmax probability for the predicted object.

## Change the question

Save a checkpoint, change just the requested color, then try a new arrangement with a repeated object.

```sh
ulang run examples/python-ai/main.u -- --save target/pockets.pt
ulang run examples/python-ai/main.u -- --load target/pockets.pt --ask gold
ulang run examples/python-ai/main.u -- --load target/pockets.pt --pockets shell leaf leaf --ask red
```

Watch the attention move to gold and then red. The expected answers are **star** and **shell**. Supply objects in red, blue, gold order. Each can be `star`, `leaf`, `shell` or `key`.

`--save` writes the model’s state dictionary to a new file. Both `--save` and `--export` refuse to overwrite an existing path. On a second run, use `--load` to reuse your checkpoint or choose fresh output names. `--load` loads weights on the CPU with `weights_only: true` and skips training. Use checkpoints you trust. Add `--json` for the loss per training step and the numerical results. Probabilities follow the object order above. Attention follows red, blue, gold, question.

## Run the trained model in plain PyTorch

Use `--export` to write a new graph file from a checkpoint or directly after training. The graph includes the learned weights. The example below uses the checkpoint from the previous section. The destination must be a new `.pt2` path.

```sh
ulang run examples/python-ai/main.u -- --load target/pockets.pt --export target/pockets.pt2
```

Copy only `pockets.pt2` to a machine with a compatible PyTorch installation. The following Python program needs no U runtime, source files or callbacks.

```python
import torch

model = torch.export.load("pockets.pt2").module()
tokens = torch.tensor([
    [[0, 3], [1, 1], [2, 0], [1, 4]],
    [[0, 2], [1, 1], [2, 1], [0, 4]],
], dtype=torch.int64)
with torch.inference_mode():
    logits, attention = model(tokens)

objects = ["star", "leaf", "shell", "key"]
print([objects[i] for i in logits.argmax(dim=1).tolist()])  # ['leaf', 'shell']
```

The CPU input shape is `[batch, 4, 2]` for 1–192 questions. Each pair holds a color ID and an object ID. Colors are red, blue and gold in that order, starting at zero. Object IDs follow the list in the Python example. The final token uses the requested color and the special object ID 4. Both output tensors have shape `[batch, 4]`. Logits follow the object order and attention follows the input token order.

This route uses PyTorch’s `torch.export` API with `strict=False`. It records the tensor operations that execute through the U forward callback. The model has no input-dependent branches. Changing that logic, the vocabulary or the token layout requires a fresh export and verification. Use trusted files and matching PyTorch versions. The graph format can change across releases. Export requires a PyTorch build with `torch.export.Dim`, non-strict tracing, and graph saving and loading. Export and standalone inference were verified on Linux with CPU PyTorch 2.16.0, using the CPython 3.13.5 CLI and the CPython 3.14.10 U wheel. Earlier builds suitable for ordinary training may lack these features.

Run the optional test with a Python interpreter that has the same PyTorch version as U. The test trains and saves weights, reloads them for export, then runs an isolated Python process. Install PyTorch directly in the selected environment because isolated mode ignores `PYTHONPATH` and user-site packages. The test compares every logit and attention weight with direct U inference at batch sizes 1, 2, 4, 7, 48 and 192, including all 192 distinct questions.

```sh
python scripts/test-ai.py --ulang "$(command -v ulang)" --with-export
```

## Follow one question through the model

1. [pockets.u](pockets.u) represents each token as a pair of integers. The default example is `[[0, 3], [1, 1], [2, 0], [1, 4]]`. The last pair means “blue, unknown”. The target is object 1, the leaf.
2. [transformer.u](transformer.u) adds the color and object embeddings to make four 16-dimensional vectors. A linear layer produces three vectors per token. Tuple unpacking names them `query`, `key` and `value`. Multiplying queries by transposed keys gives a 4 × 4 score matrix per example. Dividing by √16 and applying softmax turns each row into attention weights.
3. The block mixes the values using those weights, then applies a feed-forward network. Both stages include a residual connection. A classifier reads the final token to predict one of the four objects.
4. [main.u](main.u) minimizes cross entropy using 40 full-batch AdamW steps. For evaluation, `with torch.inference_mode()` turns off gradient tracking. The program checks that gradients are enabled again after the block. It also reorders the first three tokens. Because each token carries its color and the model has no positional embeddings, the scores should stay the same within floating-point tolerance.

## Verify generalization

There are 4³ = 64 arrangements. We hold out the 16 whose object IDs sum to a multiple of four. Each split has every object equally often in each pocket. Asking all three questions per arrangement yields 144 training examples and 48 held-out examples. No held-out arrangement occurs in training, even with a different question.

```sh
ulang check examples/python-ai
ulang fmt --check examples/python-ai
python scripts/test-ai.py --ulang "$(command -v ulang)"
```

The [test](../../scripts/test-ai.py) checks for at least a 100-fold drop in loss, all 48 held-out answers, normalized probabilities and attention, overwrite protection, exact checkpoint replay in a fresh process, and a changed prompt. Its temporary checkpoint is removed when the test finishes.
