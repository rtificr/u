# PyTorch from U

## Try Digit Lab

Open [mnist-web/index.html](mnist-web/index.html) in a modern browser. The network runs locally, including on a phone. No installation, server or dataset download is needed to draw.

* Draw one digit with a mouse, pen or finger. The first stroke replaces the demo or selected scan. Use **Clear** between digits. Use the three dots under the pad to change pen width.
* Select **28 × 28 input** to edit the pixels the model actually receives. Drag from a dark pixel to paint or from a bright pixel to erase. With a keyboard, use arrows and Space, then Escape to finish. Undo with Ctrl+Z or Command+Z. Add Shift to redo.
* **Scores** shows the ten softmax probabilities. **Layers** shows the first eight feature maps at each convolution, scaled for visibility within each row.
* Pick a handwritten scan below the pad. Click **test accuracy** to explore the confusion matrix and inspect individual mistakes. Each scan's number is its zero-based index in the MNIST test set.

With the Python-enabled U CLI on your path, you can also launch the app or build a single file for sharing. These commands use the Python standard library.

```sh
ulang run examples/python-pytorch/mnist-play.u
ulang run examples/python-pytorch/mnist-play.u -- --no-open --output target/dist/mnist.html
```

## Python types in the editor

With the [U extension](../../editors/vscode-u/README.md#static-analysis-with-pyright), select the Python environment containing PyTorch and open [protocols.u](protocols.u). Hover `loss` to see `Tensor`. A gradient can be `None` before backpropagation or after clearing gradients. The example checks `grad != ()` before passing the gradient to `torch.equal`. Pyright can follow this check into the right side of `&&`.

## Set up PyTorch

U calls the installed packages directly. The same operator and callback machinery is used by the [NumPy, pandas and SciPy example](../python-scientific/main.u).

From the repository root, use a POSIX shell and CPython 3.13 or 3.14. If you followed the [build instructions](../../README.md#build-and-run), keep that environment active and skip this first block. Otherwise, with stable Rust, a C linker and the CPython development library installed, run the following commands.

```sh
python3 -m venv .venv
. .venv/bin/activate
export PYO3_PYTHON="$VIRTUAL_ENV/bin/python"
cargo build --locked --release -p u-cli -p u-lsp
export PATH="$PWD/target/release:$PATH"
```

On Linux, install the CPU wheels in the active environment.

```sh
python -m pip install --index-url https://download.pytorch.org/whl/cpu -r examples/python-pytorch/requirements.txt
```

On macOS, use `python -m pip install -r examples/python-pytorch/requirements.txt`. If you already have compatible PyTorch and torchvision packages, go straight to the checks below.

```sh
ulang python-info
ulang run -c 'use torch; print(torch.__version__)'
ulang check examples/python-pytorch
```

The active virtual environment takes priority over a local `.venv`. To select another environment with the same CPython minor version, pass `--python-env /path/to/environment` to `ulang run`. The verification commands below use `command -v ulang` to test the executable on `PATH`, including a release build.

## Try the examples

| Program | What it verifies |
| --- | --- |
| [main.u](main.u) | `inputs @ kernel + offset`, ReLU, keyword arguments and conversion to U arrays. The expected rows are `[1, 2.4]` and `[2.8, 4.5]` within float32 tolerance. |
| [protocols.u](protocols.u) | Backpropagation, powers, reflected operations, boolean indexing, multidimensional slices, assignment, iteration and a torchvision normalization transform. |
| [transforms.u](transforms.u) | Vectorize a U gradient over samples and compare two ways to calculate a Hessian-vector product. |
| [train.u](train.u) | Fit `y = 2x + 1`. A Python `DataLoader` reads a U class through `__len__` and `__getitem__`. The script verifies that the loss drops and evaluation leaves gradient tracking restored. |
| [custom-model.u](custom-model.u) | `python.subclass` binds U functions to a Python class derived from `nn.Module`. Python calls its constructor and forward pass. The script checks that all four trainable parameters receive gradients. |
| [mnist.u](mnist.u) | Train the [convolutional model](mnist_net.u), evaluate test images and save or reload weights. |
| [mnist-play.u](mnist-play.u) | Launch Digit Lab, make a standalone copy or export a trained checkpoint. |

```sh
ulang run examples/python-pytorch/main.u
ulang run examples/python-pytorch/train.u
ulang run examples/python-pytorch/custom-model.u
ulang run examples/python-pytorch/protocols.u
```

A U-backed dataset or model needs callbacks on the original interpreter thread. Keep `num_workers: 0` for a loader that accesses U values. For a Python training script with U collation, [spawn independent data workers](../python-host/README.md#spawn-data-workers). Python-native datasets can use the capabilities of their library. For identity, callback and conversion details see the [bridge reference](../../stdlib/python/README.md).

## Share arrays without copying

[dlpack.u](dlpack.u) uses [array_views.u](array_views.u) to pass a view of every other column of a NumPy array to PyTorch. Both libraries exchange memory through DLPack, a standard protocol for sharing tensors. The program compares the addresses, modifies the data from both sides and checks a linear model's scores and gradients against NumPy.

```sh
ulang run examples/python-pytorch/dlpack.u
```

The example uses a writable CPU matrix of native `float32` values in C order. The selected columns form a strided tensor. The reverse direction, `scores_view`, calls `detach()` and makes a read-only NumPy view. It retains the storage after the original tensor goes out of scope. A detached view still shares memory with its source. Keep all aliases unchanged from the forward pass until `backward()` finishes. If another producer can write during this interval, use a private `clone()` before training.

The [Python test](../../scripts/test-dlpack.py) calls the same U functions from an installed `ulang` wheel. It checks offset slices, invalid layouts, shared storage after the U module closes and a backward pass after the input variable is gone. Run `python -I scripts/test-dlpack.py` with NumPy and CPU PyTorch installed. The zero-copy guarantee applies to the shared views. Matrix products and gradients allocate their own outputs.

## Inspect one example’s gradient

[transforms.u](transforms.u) asks which of five synthetic fruit samples produces the largest gradient for a logistic classifier. It runs on CPU with PyTorch 2 or newer and uses fixed inputs. No dataset or checkpoint is needed.

```sh
ulang run examples/python-pytorch/transforms.u
python scripts/test-transforms.py --ulang "$(command -v ulang)"
```

PyTorch differentiates a typed U loss with `torch.func.grad`. Then `vmap` applies it to rows of a transposed tensor without a U loop. In `in_dims: ((), 0, 0)`, the first `()` becomes Python `None`, so the weights are shared across examples.

Sample 4 has the largest gradient norm, **3.0457**. Changing just its label reduces the norm to **0.0365**. This is a reason to inspect the sample. Feature scale and model errors can also produce large gradients.

The example checks one gradient against finite differences with `gradcheck`. It forms the Hessian of the mean loss with `jacrev` and checks its product with a vector against a direct `jvp`. The [test](../../scripts/test-transforms.py) compares every derivative with independent formulas using Python’s standard library. PyTorch 2.16 can print a deprecation warning from its internal JVP implementation during both U and Python runs.

## Trace a U model with PyTorch FX

From the repository root, print the generated Python forward pass and check it on CPU.

```sh
ulang run examples/python-pytorch/custom-model.u -- --fx
```

[custom-model.u](custom-model.u) supplies `python.as_function(predict)` as the network's `forward` method. FX can read its argument list directly from a Python code object. The traced model keeps its `inputs` argument, `hidden` and `output` layer names and original checkpoint keys. The example runs `graph.lint()` and compares outputs and input gradients at batch sizes 1, 3 and 5.

Traceable U callbacks take `any` inputs here because the tracer passes symbolic proxies during capture and the eager model receives actual tensors. For multiple inputs, adapt a function with a separate argument for each value. The same helper works in a Python host as `ulang.as_function`. Use explicit required inputs for a standalone graph. FX records optional U parameters with an `Ellipsis` default because a U default expression runs inside the interpreter. Supply those inputs on every graph call or wrap the desired values in a function with only required parameters.

```u scientific
use python
use torch
use torch.fx.symbolic_trace

fn blend(left: any, right: any) -> any: 0.75 * left + 0.25 * right
let graph = symbolic_trace(python.as_function(blend))
let output = graph(left: torch.ones(4), right: torch.zeros(4))
assert(output.tolist() == [0.75, 0.75, 0.75, 0.75])
```

## Compile and train the model

`--compile` first runs the FX checks above, then asks `torch.compile` to capture the traced model's entire forward pass with a dynamic batch dimension. It uses AOT Autograd to prepare a backward graph. Start with the `aot_eager` backend, which needs no local C++ build.

```sh
ulang run examples/python-pytorch/custom-model.u -- --compile
```

For native CPU kernels, use PyTorch's Inductor backend with a compatible C++ compiler, OpenMP and the development headers for your Python interpreter installed. The first call builds and caches kernels. Run this only on trusted code.

```sh
ulang run examples/python-pytorch/custom-model.u -- --compile inductor
```

Both backends passed on Linux x86-64 with CPU PyTorch 2.16.0 and CPython 3.13.5 and 3.14.10. The test copies the starting weights into an independent eager network and performs five SGD steps with momentum at batch sizes 4, 2, 7, 1 and 4. It checks outputs, losses, input gradients, all parameter gradients and every updated parameter against the eager network. A counter verifies that training the captured graph does not call back into the U forward method.

Tracing works here because the forward pass consists of tensor operations with fixed control flow. A branch on a tensor's value or a side effect in U may require restructuring. FX can run side effects during tracing. The optimizer and the outer training loop stay in U. `fullgraph: true` makes a graph break in the model an error. PyTorch can still specialize or recompile for a different shape. Benchmark the warmed model on your own shapes before relying on a speedup.

## Train and evaluate MNIST

The default run downloads missing files into `./data` with `torchvision.datasets.MNIST`, trains for one full epoch and evaluates the held-out split. Use `--offline` to prohibit downloads. The first command below trains the same architecture and schedule as the bundled model. The second evaluates the checkpoint on the CPU without further training. The third builds a separate copy of the app from those weights and the local test set.

```sh
ulang run examples/python-pytorch/mnist.u -- --epochs 14 --batch-size 256 --seed 42 --save target/dist/mnist.pt
ulang run examples/python-pytorch/mnist.u -- --offline --device cpu --load target/dist/mnist.pt
ulang run examples/python-pytorch/mnist-play.u -- --checkpoint target/dist/mnist.pt --output target/dist/my-digits.html
```

Use `--root DIR` on both scripts to select a different dataset directory. The trainer selects CUDA, then Apple MPS, then CPU in order of availability. Override with `--device cpu`, `--device mps` or `--device cuda`. For a quick pipeline check use `--train-batches 10 --test-batches 2 --batch-size 32`. Only `--update-model` with `--checkpoint` replaces [the bundled model](mnist-web/model.js).

The bundled checkpoint trained on the 60,000 training images for 14 epochs with seed 42 on Apple MPS. It classified **9,953 of 10,000 test images correctly (99.53%)**. The gallery includes six correctly classified scans for each digit plus all 47 misses. Results can vary across training runs, devices and library versions. The test accuracy applies to MNIST scans. Drawings with different shapes or stroke widths can be harder, even when the network gives a high score.

### How it works

[mnist.u](mnist.u) shifts, slants and varies the thickness of training digits. It uses cross-entropy loss and AdamW with cosine learning-rate decay. [mnist_net.u](mnist_net.u) defines three convolutional stages, two pooling operations and two linear layers. Its batch inference function is shared by evaluation and export. Test images bypass training augmentation.

[mnist_web.py](mnist_web.py) folds batch normalization into each convolution for evaluation and packs little-endian float32 weights, test counts and selected scans. [network.js](mnist-web/network.js) applies the same operations in the browser. It fits freehand strokes inside a 20 × 20 area, centers the ink by mass and converts it to a 28 × 28 grayscale image. The test scans and pixel editor feed the model directly. All three paths use the same mean and standard deviation.

### Verify the results

Run these offline checks from the repository root. The Python harness uses real packages with tiny synthetic IDX files. It checks training, exact checkpoint replay and export. The Node check uses the bundled weights and samples and needs no npm dependencies.

```sh
python scripts/test-python.py --ulang "$(command -v ulang)" --only torch
python scripts/test-python.py --ulang "$(command -v ulang)" --only torch --with-stubs
node scripts/test-mnist.cjs
```

With the full dataset, `node scripts/test-mnist.cjs data` checks every entry of the test confusion matrix. For an image-by-image comparison with PyTorch, use the **same weights** for the browser and checkpoint. The commands below assume the checkpoint that produced the current `model.js`. The score file contains ten little-endian float32 logits per test image.

```sh
ulang run examples/python-pytorch/mnist.u -- --offline --device cpu --load target/dist/mnist.pt --save-logits target/dist/mnist.f32
node scripts/test-mnist.cjs data target/dist/mnist.f32
```

To check the interface, the optional browser suite draws ten stylized digits, tests touch input, inspects an error, edits pixels and checks undo and redo. Run it with Playwright's Chromium and WebKit installed. The following setup keeps its dependencies under `target`.

```sh
npm install --prefix target/mnist-tests --no-save playwright-core
target/mnist-tests/node_modules/.bin/playwright-core install chromium webkit
ulang run examples/python-pytorch/mnist-play.u -- --no-open --output target/dist/mnist.html
NODE_PATH="$PWD/target/mnist-tests/node_modules" node scripts/test-mnist-browser.cjs target/dist/mnist.html
```

## Editor support

Install the [VS Code extension](../../editors/vscode-u/README.md). In a trusted workspace, use **U: Inspect Python Module** to inspect the imported packages, or enable `u.python.autoInspectImports`. The inspector can infer tensor members and call signatures from the installed package. It never requires a PyTorch `.ui` file.
