"""Run with the U wheel and PyTorch installed in this Python environment."""

import argparse
from itertools import product
from pathlib import Path

import torch
from torch import nn
from torch.nn.functional import cross_entropy
from torch.utils.data import DataLoader, RandomSampler
import ulang

TAGS = ("mic", "audio", "screen", "video")
TEAMS = ("audio", "video")


def tickets(lengths):
    """Every ordered tag sequence of these lengths, excluding tied votes."""
    for length in lengths:
        for tags in product(TAGS, repeat=length):
            video = sum(tag in ("screen", "video") for tag in tags)
            if video * 2 != length:
                yield " ".join(tags), int(video * 2 > length)


def train(pipeline, workers=0):
    # The pad row would overwhelm shorter tickets if it leaked into the mean.
    weights = torch.zeros(len(TAGS) + 1, len(TEAMS))
    weights[0] = torch.tensor([9.0, -9.0])
    model = nn.Embedding.from_pretrained(weights, freeze=False)
    optimizer = torch.optim.SGD(model.parameters(), lr=2.0)

    # A live export belongs to this thread. A spawned worker loads its own owner.
    options = {}
    if workers:
        options.update(multiprocessing_context="spawn", persistent_workers=True)
    samples = list(tickets([1, 2, 3]))
    # Worker startup consumes loader seeds. Keep the sample order independent.
    sampler = RandomSampler(samples, generator=torch.Generator().manual_seed(42))
    loader = DataLoader(
        samples,
        batch_size=19,
        sampler=sampler,
        generator=torch.Generator().manual_seed(42),
        collate_fn=ulang.WorkerFunction(pipeline.__file__, "collate") if workers else pipeline.collate,
        num_workers=workers,
        **options,
    )
    losses = []
    for _ in range(8):
        total = 0.0
        for ids, mask, labels in loader:
            optimizer.zero_grad()
            logits = pipeline.pool(model(ids), mask)
            loss = cross_entropy(logits, labels)
            loss.backward()
            optimizer.step()
            total += loss.item() * len(labels)
        losses.append(total / len(loader.dataset))
    assert losses[-1] < losses[0] / 2
    print(f"Training loss per ticket fell from {losses[0]:.4f} to {losses[-1]:.4f}")
    return model


def reference(weights, texts):
    """An independent unpadded computation, one ticket at a time."""
    rows = []
    for text in texts:
        ids = [TAGS.index(word) + 1 for word in text.lower().split()]
        rows.append(weights[ids].mean(dim=0))
    return torch.stack(rows)


def check_gradients(pipeline, model):
    texts = ["screen", "MIC  audio video", "screen video mic screen"]
    targets = [1, 0, 1]
    ids, mask, labels = pipeline.collate(list(zip(texts, targets)))
    torch.testing.assert_close(labels, torch.tensor(targets))
    logits = pipeline.pool(model(ids), mask)
    expected = reference(model.weight, texts)
    loss = cross_entropy(logits, labels)
    baseline = cross_entropy(expected, labels)
    grad = torch.autograd.grad(loss, model.weight)[0]
    target = torch.autograd.grad(baseline, model.weight)[0]
    torch.testing.assert_close(logits, expected)
    torch.testing.assert_close(loss, baseline)
    torch.testing.assert_close(grad, target)
    assert grad[0].count_nonzero() == 0


def check_masking(pipeline):
    # Interior gaps and non-finite padding must disappear in both directions.
    scores = torch.tensor([
        [[1., 3.], [torch.nan, torch.inf], [3., 5.]],
        [[-torch.inf, torch.nan], [5., 7.], [torch.inf, torch.nan]],
    ], requires_grad=True)
    mask = torch.tensor([[True, False, True], [False, True, False]])
    pooled = pipeline.pool(scores, mask)
    expected = torch.stack([row[keep].mean(0) for row, keep in zip(scores, mask)])
    torch.testing.assert_close(pooled, expected)
    grad = torch.autograd.grad(pooled.sum(), scores)[0]
    torch.testing.assert_close(grad, torch.autograd.grad(expected.sum(), scores)[0])
    assert grad[~mask].count_nonzero() == 0

    for dtype in (torch.float16, torch.bfloat16):
        large = torch.full_like(scores, 40_000, dtype=dtype)
        torch.testing.assert_close(pipeline.pool(large, mask), large[:, 0])

    for values, keep, reason in [
        (scores[0], mask, "nonempty scores"),
        (scores[:0], mask[:0], "nonempty scores"),
        (scores[:, :0], mask[:, :0], "nonempty scores"),
        (scores[:, :, :0], mask, "nonempty scores"),
        (scores, mask[:1], "boolean mask"),
        (scores, mask[:, :1], "boolean mask"),
        (scores, mask.unsqueeze(-1), "boolean mask"),
        (scores, mask.int(), "boolean mask"),
        (scores, mask.to("meta"), "same device"),
        (scores, torch.stack([mask[0], torch.zeros_like(mask[0])]), "unmasked score"),
    ]:
        try:
            pipeline.pool(values, keep)
        except ValueError as error:
            assert reason in str(error), error
        else:
            raise AssertionError(f"Missing pooling check for {reason}")


def check_replacement_batch(pipeline):
    # Sampling one index twice passes the same tuple object to U twice.
    records = [("mic", 0), ("screen video", 1)]
    loader = DataLoader(
        records, batch_size=3, sampler=[0, 0, 1], collate_fn=pipeline.collate, num_workers=0,
    )
    ids, mask, labels = next(iter(loader))
    expected = torch.tensor([[1, 0], [1, 0], [3, 4]])
    torch.testing.assert_close(ids, expected)
    torch.testing.assert_close(mask, expected.ne(0))
    torch.testing.assert_close(labels, torch.tensor([0, 0, 1]))


@torch.no_grad()
def validate(pipeline, model):
    held_out = list(tickets([4, 5]))
    loader = DataLoader(held_out, batch_size=64, collate_fn=pipeline.collate, num_workers=0)
    scores = torch.cat([pipeline.pool(model(ids), mask) for ids, mask, _ in loader])
    texts, labels = zip(*held_out)
    torch.testing.assert_close(scores, reference(model.weight, texts))
    hits = (scores.argmax(dim=1) == torch.tensor(labels)).sum().item()
    assert hits == len(held_out)
    print(f"Routed {hits}/{len(held_out)} longer tickets correctly")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workers", type=int, default=0, help="number of spawned data workers")
    args = parser.parse_args()
    if args.workers < 0:
        parser.error("--workers must be nonnegative")
    torch.set_num_threads(1)
    with ulang.load(Path(__file__).with_name("tickets.u")) as pipeline:
        model = train(pipeline, args.workers)
        check_gradients(pipeline, model)
        check_masking(pipeline)
        check_replacement_batch(pipeline)
        validate(pipeline, model)
