# Offline ML validation and CPU benchmarks

Run these commands at the repository root. The MNIST and tensor checks use a Python-enabled release build. The [stream benchmark](#compare-token-stream-packing) uses the installed U wheel. The [PyTorch setup guide](../examples/python-pytorch/README.md#set-up-pytorch) explains how to select an environment. The two CLI checks use temporary working directories and honor `TMPDIR`. All three scripts run offline. Collect timings on an idle CPU after builds and other benchmarks finish.

```sh
cargo build --locked --release -p u-cli
target/release/ulang python-info
```

## Check the full MNIST model

This optional check requires Node.js, PyTorch, torchvision, NumPy, a trusted checkpoint matching [Digit Lab](../examples/python-pytorch/README.md#try-digit-lab) and extracted MNIST files. The source archive excludes the checkpoint and dataset. Use the synthetic offline fixture in `python3 scripts/test-python.py --only torch` when the full inputs are absent.

```sh
python3 scripts/test-mnist-full.py --ulang target/release/ulang
```

The defaults are `--root data` and `--checkpoint target/dist/mnist.pt`. Use `--root` for the directory containing `MNIST/raw`. It must have all four uncompressed IDX files, since torchvision checks for both splits. The script checks their headers and lengths before launching U. It rejects legacy processed files that would take priority over the raw inputs.

The script runs [mnist.u](../examples/python-pytorch/mnist.u) with `--offline --device cpu --load` and saves ten float32 logits per test image in a temporary directory. It checks all scores for finiteness and recomputes accuracy directly from the test labels. [The Node verifier](../scripts/test-mnist.cjs) compares every winning digit, all 100,000 logits and the full confusion matrix against the bundled browser network. It requires a maximum absolute logit difference below 0.0001.

On Linux with CPython 3.13.5 and CPU PyTorch 2.16.0, the existing checkpoint classified **9,953 of 10,000** test images correctly. All 10,000 winning digits matched the browser model. The largest absolute logit difference was **0.00000763**. This accuracy applies to the MNIST test split.

## Compare warm tensor loops

The [benchmark](../scripts/bench-ml.py) needs PyTorch alone. Start with the short correctness run. Use the full run to collect paired timings, or add `--json` for raw elapsed nanoseconds per block and runtime versions.

```sh
python3 scripts/bench-ml.py --quick
python3 scripts/bench-ml.py --ulang target/release/ulang
python3 scripts/bench-ml.py --ulang target/release/ulang --json
```

The U and Python loops run in one embedded CPython process using the same CPU PyTorch build and float32 inputs. The driver seeds PyTorch with 71 and sets both intra-op and inter-op thread counts to one. It also limits OpenMP, MKL and OpenBLAS to one thread.

| Workload | One step | Agreement required |
| --- | --- | --- |
| Projection, 16 × 128 | Multiply by a 128 × 128 matrix, add a bias, apply GELU and project to 32 outputs per row | Every output element |
| Projection, 256 × 512 | Same operations with a 512 × 512 matrix | Every output element |
| Training, 128 × 128 | A batch of 128 examples, two linear layers with 256 hidden units and 16 classes, GELU, cross entropy, backpropagation and one SGD update at learning rate 0.05 | Last training loss, loss after the last update and every final parameter |

Projection runs under inference mode. Every training block starts from a fresh copy of the same weights and a new optimizer, with identical inputs and labels. The driver requires exact numerical agreement after the warmup and each measured pair. Projection outputs must be finite and nonzero, and training must reduce loss. There is no timing threshold.

Each implementation first runs five untimed steps for each workload to warm up the libraries and kernels. A full run then measures **12 pairs of 100 steps**, alternating which language runs first. The quick run uses two pairs of eight steps. Each loop reads `time.perf_counter_ns()` around its own steps. Imports, initial setup, the outer callback, weight resets and output comparisons fall outside the interval. The U loop includes the cost of its calls into PyTorch.

The table reports median microseconds per step and the median of the paired U/Python time ratios. A ratio of 1.2 means U took 20% longer in the median pair. The interquartile range shows the middle half of observed ratios. It is a measure of variability. The quick run is too short for a speed claim. Repeat full runs under similar load before drawing conclusions. These measurements describe warm CPU loops only and exclude startup time, data loading and GPU work.

## Compare token stream packing

Run the [stream benchmark](../scripts/bench-stream.py) with CPython 3.13 or 3.14 and a matching [U wheel](../crates/u-python-ext/README.md) built from the current sources. It needs only the wheel and Python’s standard library.

```sh
python3 scripts/bench-stream.py --quick
python3 scripts/bench-stream.py
python3 scripts/bench-stream.py --json
python3 scripts/bench-stream.py --extra-functions 96 --seed 71
```

Use `--extra-functions` to measure how module size affects the same packer. Each U module gains that many unused public functions immediately after its packer. These declarations increase the number of live closures the collector can encounter. They do not change the names visible to either packer. The timer excludes compilation. Use the same `--seed` when comparing builds.

Each implementation packs the same sequence of integer IDs into windows of 8, 64 and 512 tokens. A window can cross document boundaries. Only the final short window gets padding. The script runs three implementations in one Python process.

* **Original U** appends one token and one mask flag at a time. The script includes the previous U source so both implementations use the same runtime.
* **Batched U** loads [windows.u](../examples/python-host/windows.u), which delegates each document with `yield from`, groups tokens with `batched` and uses sequence repetition to create masks and padding.
* **Python** uses a streaming loop over ordinary lists. Its IDs and boolean masks serve as the reference for each warmup and timed pass.

Both U implementations must propagate a source failure, reject invalid widths and tokens, and keep returned lists independent. For width `2**63 - 1` both implementations accept an empty stream without allocating a full window. The batched version also rejects an oversized padding request for a single token before allocating the padding. The benchmark checks that a token equal to the padding ID remains visible to the model.

A full run generates 8,191 tokens in 85 documents of up to 97 tokens using seed 71. After one warmup per width, 12 rounds use each of the six execution orders twice. The quick check uses 1,023 tokens and one measured round. It checks correctness only.

The timer reads `time.process_time_ns()` around cursor creation and consumption into a list. This includes the Python/U conversions and the returned lists. Input generation, loading the modules and comparing outputs happen outside the timed region. The measurement covers single-process preprocessing before tensor creation or DataLoader workers.

The table reports median CPU microseconds per real input token. **Original/Batched** above one means the batching version was faster than the explicit loop on this build. Both benefit from runtime improvements. To compare releases, run the same script with each wheel. **Batched/Python** above one means the U example took longer than the Python loop. Each ratio is the median of paired observations with its interquartile range. There is no timing threshold. Use `--json` for runtime versions, input sizes and raw CPU nanoseconds per pass.
