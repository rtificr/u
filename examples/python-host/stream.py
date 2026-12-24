"""Stream packed token windows through a CPU PyTorch DataLoader."""

import argparse
from collections import Counter
from pathlib import Path

import torch
from torch.utils.data import DataLoader, IterableDataset, get_worker_info
import ulang


class TokenWindows(IterableDataset):
    """Read an indexable collection of tokenized documents one row at a time."""

    def __init__(self, documents, width):
        self.documents = documents
        self.width = width
        self.pack = ulang.WorkerFunction(Path(__file__).with_name("windows.u"), "pack")

    def __iter__(self):
        # Each worker owns a disjoint, contiguous range of whole documents.
        worker = get_worker_info()
        rank, shards = (worker.id, worker.num_workers) if worker else (0, 1)
        n = len(self.documents)
        start, stop = n * rank // shards, n * (rank + 1) // shards
        source = (list(self.documents[i]) for i in range(start, stop))
        # A new cursor starts every epoch. Consume it on the worker that owns it.
        for ids, keep in self.pack(source, self.width):
            yield torch.tensor(ids, dtype=torch.long), torch.tensor(keep, dtype=torch.bool)


def run(workers):
    # Each byte is a token. Zero marks the end of a ticket and also pads rows.
    tickets = (b"mic\0", b"audio mic\0", b"video\0", b"screen\0", b"\0", b"screen video\0", b"audio\0")
    expected = Counter(token for ticket in tickets for token in ticket)
    options = {}
    if workers:
        options.update(multiprocessing_context="spawn", persistent_workers=True, prefetch_factor=1)
    loader = DataLoader(TokenWindows(tickets, width=8), batch_size=2, num_workers=workers, **options)
    for epoch in range(2):
        counts = torch.zeros(256, dtype=torch.long)
        rows = 0
        for ids, keep in loader:
            counts += torch.bincount(ids[keep], minlength=256)
            assert ids[~keep].count_nonzero() == 0
            rows += len(ids)
        assert counts.tolist() == [expected[k] for k in range(256)]
        print(f"Epoch {epoch + 1} read {counts.sum().item()} real tokens in {rows} windows")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workers", type=int, default=0, help="number of spawned data workers")
    args = parser.parse_args()
    if args.workers < 0:
        parser.error("--workers must be nonnegative")
    torch.set_num_threads(1)
    run(args.workers)
