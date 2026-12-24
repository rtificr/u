# Call U from a PyTorch training loop

Route a support ticket to the audio or video team. Each synthetic ticket contains a few tags. `mic` and `audio` vote for audio, `screen` and `video` for video. Each occurrence counts. The team with more votes wins, and the dataset excludes ties.

Python owns the model, optimizer and training loop. A [U module](tickets.u) tokenizes the text, pads each batch and averages scores over the real tags. The model learns two scores per tag. Everything runs on CPU in memory.

## Run from the repository root

Use CPython 3.13 or 3.14 with a matching [U wheel](../../crates/u-python-ext/README.md) and PyTorch installed. With PyTorch already available, you can install a local wheel offline by passing its filename to `python -m pip install --no-index --no-deps`.

```sh
python examples/python-host/route.py
```

The [script](route.py) trains on all 76 untied tickets with one to three tags, using a fixed shuffle seed. On Linux with CPU PyTorch 2.16.0, the CPython 3.13.5 and 3.14.10 wheels gave the same result

```text
Training loss per ticket fell from 0.5972 to 0.1805
Routed 1184/1184 longer tickets correctly
```

The validation set contains every untied sequence of four or five tags. This checks a controlled voting rule. It says nothing about accuracy on real support messages.

## What crosses the boundary?

Run this small batch from the repository root to inspect the shapes before training.

```python
from torch import nn
from torch.utils.data import DataLoader
import ulang

records = [("audio", 0), ("mic video screen", 1)]
with ulang.load("examples/python-host/tickets.u") as pipeline:
    model = nn.Embedding(len(pipeline.tags) + 1, 2)
    loader = DataLoader(records, batch_size=2, collate_fn=pipeline.collate, num_workers=0)
    ids, mask, labels = next(iter(loader))
    logits = pipeline.pool(model(ids), mask)
    assert ids.shape == mask.shape == (2, 3)
    assert logits.shape == (2, 2)
```

* PyTorch calls `collate` with a list of `(text, label)` pairs. Keep the U module open throughout iteration and use `num_workers=0` so callbacks stay on the loading thread.
* U accepts tags separated by Unicode whitespace, skips repeated separators and folds uppercase letters to lowercase. Unknown tags, empty tickets and empty batches raise Python `ValueError`.
* Repeated samples work with a sampler that selects the same row more than once. The `[(str, int)]` parameter requests a by-value snapshot of the batch.
* U returns integer IDs and a boolean mask of shape `[batch, time]`, plus one label per row. The embedding adds a final dimension of size two. U masks and averages over time, leaving `[batch, 2]` logits connected to PyTorch autograd.
* `pool` requires nonempty scores of shape `[batch, time, classes]` and a boolean mask on the same device with exactly those first two axes and at least one real tag in each row. It replaces padded scores before summing, so even NaN or infinite padding contributes zero. Half and bfloat16 scores accumulate in float32 before conversion back.
* To make a masking bug visible, the padding row starts with scores `[9, -9]`. The script compares logits, loss and all weight gradients to an independent Python loop that never pads a ticket. It also checks the padding row gets zero gradient and compares every held-out logit.

## Pack a token stream

[windows.u](windows.u) uses a generator function (`fn*`) to pack token IDs across document boundaries. Use a wheel built from the current sources with support for sequence repetition. This example needs no other Python packages. Pass an **iterator** of integer lists and a positive window width.

```python
import ulang

with ulang.load("examples/python-host/windows.u") as stream:
    documents = iter([[0, 1], [], [2, 3, 4], [5]])
    windows = stream.pack(documents, width=4)
    assert next(windows) == ([0, 1, 2, 3], [True, True, True, True])
    assert list(windows) == [([4, 5, 0, 0], [True, True, False, False])]
```

The first pull stops partway through the third document. The next pull resumes at token `4`. The private `tokens` generator uses `yield from` to read one document at a time. [`batched`](../../docs/collections.md#batching-a-stream) groups consecutive tokens without reading ahead. Empty input yields no windows and allocates no width-sized mask.

Only a final short window needs padding. Set `pad` to your model’s padding ID. U repeats `[pad]` once per missing position and builds the mask from the counts of real and missing tokens. The mask keeps the initial zero when you compute a loss over real tokens. Each window has its own ID and mask lists. A source error propagates to the caller and discards any partial window.

The [stream benchmark](../../docs/benchmarks-ml.md#compare-token-stream-packing) checks this example against the original per-token loop and an independent Python implementation.

### Stream windows through a DataLoader

[stream.py](stream.py) wraps the packer in a PyTorch `IterableDataset`. Try one process, then two persistent workers.

```sh
python examples/python-host/stream.py
python examples/python-host/stream.py --workers 2
```

Seven tickets supply 47 byte tokens. A zero byte marks the end of each ticket and also fills unused positions. Both runs check the frequency of every byte after masking for two epochs. One process emits six windows per epoch. Two workers emit seven because their shards end after 20 and 27 tokens. Each pads its own last window.

To use your own data, pass `TokenWindows` an indexable collection of token sequences and a positive width. Each worker reads a disjoint range of documents, starts a fresh U cursor on every epoch and sends just the ID and mask tensors to the loader. A spawned process gets its own copy of the dataset. For a large corpus, give it a compact index that fetches each document from disk on demand. The packer needs space for the current document and window. The loader also prefetches one batch per worker in this example.

Partition training and validation documents before creating the datasets. Windows can span documents within one shard. The mask identifies padding only. For independent attention across tickets, use separate windows or add a document-aware attention mask. Worker batches can arrive interleaved, so use a single process if the exact global token order matters.

## Spawn data workers

Run the same model with two persistent CPU workers. The original thread runs the optimizer and autograd. Each worker loads the U collator independently.

```sh
python examples/python-host/route.py --workers 2
```

In [route.py](route.py), `collate_fn=ulang.WorkerFunction(pipeline.__file__, "collate")` passes the source path and function name to each worker. `multiprocessing_context="spawn"` starts a new interpreter and `persistent_workers=True` reuses it across epochs. The file must be trusted and available to every worker. To use this pattern in a new Python script, put loader creation and training under `if __name__ == "__main__":`.

The sampler has a separate random generator so allocating worker seeds leaves the training order unchanged. The [worker tests](../../scripts/test-python-workers.py) compare every padded value, mask and label with the direct collator. They also check that both modes produce identical final weights. Separate processes can help for expensive input pipelines. Worker startup costs more than it saves on this small dataset.

See [worker ownership](../../crates/u-python-ext/README.md#run-in-data-workers) for cache lifetime, thread pools and serialization.

## Type-check a batch

Give Python's type checker the U module's public signatures. At the repository root, generate a fresh stub next to your Python script using the name you will import. The CLI leaves existing files intact.

```sh
ulang export-pyi examples/python-host/tickets.u -o ticket_pipeline.pyi
```

Save this client as `batch.py` and try `python -m mypy --strict batch.py` in an environment with mypy installed. The same program runs with `python batch.py`. A type checker can verify the tensor types. The shape and gradient checks also exercise the real computation.

```python
from typing import assert_type

import torch
import ulang

with ulang.imports({"ticket_pipeline": "examples/python-host/tickets.u"}):
    import ticket_pipeline

    try:
        ids, mask = ticket_pipeline.encode(["mic audio", "screen"])
        assert ids.shape == mask.shape == (2, 2)
        scores = torch.randn((2, 2, 3), requires_grad=True)
        pooled = assert_type(ticket_pipeline.pool(scores, mask), torch.Tensor)
        assert pooled.shape == (2, 3)
        torch.autograd.backward(pooled.sum())
        assert scores.grad is not None
        assert scores.grad[1, 1].count_nonzero().item() == 0
    finally:
        ticket_pipeline.__ulang__.close()
```

## Try the notebook

Open [route.ipynb](route.ipynb) with the kernel working directory set to `examples/python-host`. Use the same environment with IPython 9 or newer. The headless checks used IPython 9.19.1 on both CPython versions. The notebook shows the padding mask and uses `%load_ext ulang` and `%%u router` to add a prediction function that takes the trained Python model.

To execute the saved cells headlessly, run this from the repository root. It uses a temporary IPython profile and in-memory history. No notebook server is needed.

```sh
python scripts/test-notebook.py
```
