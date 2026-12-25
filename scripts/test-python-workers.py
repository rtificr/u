"""Exercise fresh U interpreters in threads and spawn-based Python workers."""

from concurrent.futures import ProcessPoolExecutor, ThreadPoolExecutor
from contextlib import chdir
from itertools import batched
from multiprocessing import get_context
import os
from pathlib import Path
import pickle
import runpy
import sys
import tempfile
from threading import Barrier
import unittest
from unittest.mock import patch

import ulang


SCIENTIFIC = "--scientific" in sys.argv
EXAMPLE = Path(__file__).resolve().parents[1] / "examples/python-host"

SOURCE = """use os
let count = 0

pub fn add(self: int = 1, *, scale: int = 1) -> (int, int) {
    count += self * scale
    (os.getpid(), count)
}

pub fn* rows(n: int) -> Iterator<(int, int)> {
    for i in range(n) {
        count += 1
        yield i, count
    }
}

pub fn close(n: int) -> int: n + 1
pub fn wrap() -> fn(int) -> int: close
pub fn call(f: any) -> any: f()
pub const value = 5
fn hidden() -> int: 2
"""


def run_twice(fn):
    return fn(), fn(2, scale=3)


def identify_batch(batch):
    from torch.utils.data import default_collate, get_worker_info

    worker = get_worker_info()
    return worker.id if worker else 0, os.getpid(), default_collate(batch)


class Workers(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="U worker λ ")
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "batch.u"
        self.path.write_text(SOURCE, encoding="utf-8")
        self.add = ulang.WorkerFunction(self.path, "add")
        self.addCleanup(self.add.reset)

    def test_lazy_relative_file_and_reload(self):
        with chdir(self.path.parent):
            fn = ulang.WorkerFunction("later.u", "add")
        self.addCleanup(fn.reset)
        self.assertEqual(fn.path, self.path.parent.resolve() / "later.u")
        self.assertEqual(fn.export, "add")
        self.assertIn("later.u", repr(fn))
        copy = pickle.loads(pickle.dumps(fn))
        self.addCleanup(copy.reset)
        with self.assertRaises(FileNotFoundError):
            fn()
        fn.path.write_text("pub let failure =", encoding="utf-8")
        with self.assertRaises(ulang.CompileError):
            fn()
        fn.path.write_text(SOURCE, encoding="utf-8")
        self.assertEqual(fn(self=3, scale=2), (os.getpid(), 6))
        fn.path.write_text(SOURCE.replace("count = 0", "count = 100"), encoding="utf-8")
        self.assertEqual(fn()[1], 7)
        self.assertEqual(copy()[1], 101)
        fn.reset()
        fn.reset()
        self.assertEqual(fn()[1], 101)

    def test_export_checks_and_retries(self):
        with self.assertRaises(ValueError):
            ulang.WorkerFunction("model.py", "add")
        with self.assertRaises(TypeError):
            ulang.WorkerFunction(self.path, None)
        for name in ("", "2", "net.eval", "a()", "é"):
            with self.assertRaises(ValueError):
                ulang.WorkerFunction(self.path, name)
        for name, error in (("missing", KeyError), ("hidden", KeyError), ("value", TypeError)):
            fn = ulang.WorkerFunction(self.path, name)
            with self.assertRaises(error):
                fn()
            self.path.write_text(f"pub fn {name}() -> int: 9", encoding="utf-8")
            self.assertEqual(fn(), 9)
            fn.reset()
            self.path.write_text(SOURCE, encoding="utf-8")
        self.assertEqual(ulang.WorkerFunction(self.path, "close")(2), 3)

    def test_lifetime_and_reentry(self):
        wrap = ulang.WorkerFunction(self.path, "wrap")
        self.addCleanup(wrap.reset)
        callback = wrap()
        self.assertEqual(callback(8), 9)
        wrap.reset()
        with self.assertRaises(RuntimeError):
            callback(8)
        call = ulang.WorkerFunction(self.path, "call")
        self.addCleanup(call.reset)
        self.assertEqual(call(lambda: call(lambda: 5)), 5)
        with self.assertRaisesRegex(ulang.RuntimeError, "during a call"):
            call(call.reset)
        marker = ValueError("bad input")

        def fail():
            raise marker

        with self.assertRaises(ValueError) as raised:
            call(fail)
        self.assertIs(raised.exception, marker)
        self.assertEqual(call(lambda: 8), 8)

    def test_generator_cursors_stay_in_their_worker(self):
        rows = ulang.WorkerFunction(self.path, "rows")
        self.addCleanup(rows.reset)
        first = rows(2)
        second = rows(3)
        self.assertEqual(next(second), (0, 1))
        with self.assertRaises(TypeError):
            pickle.dumps(second)
        with ThreadPoolExecutor(max_workers=1) as pool:
            with self.assertRaisesRegex(ulang.RuntimeError, "thread"):
                pool.submit(next, second).result(timeout=10)
        self.assertEqual(list(first), [(0, 2), (1, 3)])
        self.assertEqual(next(second), (1, 4))
        rows.reset()
        with self.assertRaises(ulang.RuntimeError):
            next(second)
        self.assertEqual(list(rows(2)), [(0, 1), (1, 2)])

    def test_recursive_initialization_is_rejected(self):
        with patch("ulang._worker.load", side_effect=lambda path: self.add()):
            with self.assertRaisesRegex(ulang.RuntimeError, "recursive"):
                self.add()
        self.assertEqual(self.add()[1], 1)

    def test_thread_local_state_and_reset(self):
        barrier = Barrier(2, timeout=20)

        def check(step):
            first = self.add(step)[1]
            barrier.wait()
            second = self.add(step)[1]
            self.add.reset()
            last = self.add()[1]
            return first, second, last

        self.assertEqual(self.add(10)[1], 10)
        with ThreadPoolExecutor(max_workers=2) as pool:
            self.assertEqual(list(pool.map(check, [2, 5])), [(2, 4, 1), (5, 10, 1)])
        self.assertEqual(self.add()[1], 11)

    def test_process_reconstruction(self):
        self.assertEqual(self.add(10)[1], 10)
        with ProcessPoolExecutor(max_workers=1, mp_context=get_context("spawn")) as pool:
            first, second = pool.submit(run_twice, self.add).result(timeout=45)
            self.assertNotEqual(first[0], os.getpid())
            self.assertEqual(first[1], 1)
            self.assertEqual(second, (first[0], 7))
        self.assertEqual(self.add()[1], 11)

    def test_inherited_state_never_dispatches(self):
        self.assertEqual(self.add()[1], 1)
        with patch("ulang._worker.getpid", return_value=-1):
            with self.assertRaisesRegex(ulang.RuntimeError, "spawn"):
                self.add()
            with self.assertRaisesRegex(ulang.RuntimeError, "spawn"):
                self.add.reset()
        self.assertEqual(self.add()[1], 2)

    @unittest.skipUnless(SCIENTIFIC, "requires --scientific and CPU PyTorch")
    def test_torch_persistent_workers(self):
        import torch
        from torch.utils.data import DataLoader

        torch.set_num_threads(1)
        # The same source runs in the parent and in each independent worker.
        # Counter values distinguish an actual persistent owner from a reload.
        source = EXAMPLE / "tickets.u"
        self.path.write_text(
            "use os\n" + source.read_text(encoding="utf-8") + """
let batches = 0
pub fn prepare(records: [(str, int)]) -> any {
    batches += 1
    (os.getpid(), batches, collate(records))
}
""", encoding="utf-8")
        prepare = ulang.WorkerFunction(self.path, "prepare")
        self.addCleanup(prepare.reset)
        records = [("MIC", 0), ("screen video", 1), ("audio mic video", 0), ("video", 1)]
        indices = [0, 0, 1, 2, 2, 3, 3, 0, 1, 2]
        loader = DataLoader(
            records, batch_size=3, sampler=indices, collate_fn=prepare,
            num_workers=2, multiprocessing_context="spawn", persistent_workers=True, timeout=60,
        )
        parent, count, _ = prepare(records)
        self.assertEqual((parent, count), (os.getpid(), 1))
        calls = {}
        with ulang.load(source) as reference:
            for epoch in range(2):
                observed = 0
                for i, (pid, step, batch) in enumerate(loader):
                    self.assertNotEqual(pid, parent)
                    calls[pid] = calls.get(pid, 0) + 1
                    self.assertEqual(step, calls[pid])
                    samples = [records[j] for j in indices[i * 3:i * 3 + 3]]
                    expected = reference.collate(samples)
                    for actual, target in zip(batch, expected, strict=True):
                        torch.testing.assert_close(actual, target, rtol=0, atol=0)
                    observed += len(samples)
                self.assertEqual(observed, len(indices))
                self.assertEqual(sorted(calls.values()), [2 * (epoch + 1)] * 2)
        self.assertEqual(prepare(records)[:2], (parent, 2))

    @unittest.skipUnless(SCIENTIFIC, "requires --scientific and CPU PyTorch")
    def test_stream_pulls_documents_only_as_needed(self):
        windows = runpy.run_path(str(EXAMPLE / "stream.py"))["TokenWindows"]
        reads = []

        class Documents:
            def __len__(self):
                return 10**9

            def __getitem__(self, index):
                reads.append(index)
                return ([0, 1], [], range(2, 10))[index]

        data = windows(Documents(), width=4)
        self.addCleanup(data.pack.reset)
        cursor = iter(data)
        self.assertEqual(reads, [])
        self.assertEqual(next(cursor)[0].tolist(), [0, 1, 2, 3])
        self.assertEqual(reads, [0, 1, 2])
        self.assertEqual(next(cursor)[0].tolist(), [4, 5, 6, 7])
        self.assertEqual(reads, [0, 1, 2])
        cursor.close()
        self.assertEqual(next(iter(data))[0].tolist(), [0, 1, 2, 3])
        self.assertEqual(reads, [0, 1, 2] * 2)
        self.assertEqual(list(windows([], width=4)), [])

    @unittest.skipUnless(SCIENTIFIC, "requires --scientific and CPU PyTorch")
    def test_stream_shards_keep_their_own_tail_across_epochs(self):
        import torch
        from torch.utils.data import DataLoader

        torch.set_num_threads(1)
        # Unique tokens reveal skipped or duplicated positions. A genuine zero
        # also tests masking when the padding ID is part of the vocabulary.
        documents = ([0], [], range(1, 10), range(10, 13), [13],
                     range(14, 20), [], range(20, 30), [30, 31])
        width = 6
        # Give spawned interpreters the importable module containing the dataset.
        with patch.object(sys, "path", [str(EXAMPLE), *sys.path]):
            from stream import TokenWindows

            for workers, shards in [(0, [range(32)]), (2, [range(13), range(13, 32)])]:
                options = {}
                if workers:
                    options.update(multiprocessing_context="spawn", persistent_workers=True, timeout=60)
                dataset = TokenWindows(documents, width)
                self.addCleanup(dataset.pack.reset)
                loader = DataLoader(dataset, num_workers=workers, batch_size=2,
                                    collate_fn=identify_batch, **options)
                owners = {}
                for _ in range(2):
                    observed = [[] for _ in shards]
                    for rank, pid, (ids, keep) in loader:
                        self.assertEqual(pid == os.getpid(), workers == 0)
                        self.assertEqual(owners.setdefault(rank, pid), pid)
                        self.assertEqual(ids.shape, keep.shape)
                        self.assertEqual(ids.dtype, torch.long)
                        self.assertEqual(keep.dtype, torch.bool)
                        observed[rank].extend(zip(ids.tolist(), keep.tolist(), strict=True))
                    self.assertEqual(len(set(owners.values())), len(shards))
                    for received, shard in zip(observed, shards, strict=True):
                        expected = []
                        for batch in batched(shard, width):
                            pad = width - len(batch)
                            expected.append((list(batch) + [0] * pad, [True] * len(batch) + [False] * pad))
                        self.assertEqual(received, expected)

    @unittest.skipUnless(SCIENTIFIC, "requires --scientific and CPU PyTorch")
    def test_identical_training_updates(self):
        import torch

        torch.set_num_threads(1)
        example = runpy.run_path(str(EXAMPLE / "route.py"))
        with ulang.load(EXAMPLE / "tickets.u") as pipeline:
            direct = example["train"](pipeline)
            spawned = example["train"](pipeline, workers=2)
            torch.testing.assert_close(direct.weight, spawned.weight, atol=0, rtol=0)
            example["check_gradients"](pipeline, spawned)
            example["validate"](pipeline, spawned)


if __name__ == "__main__":
    if SCIENTIFIC:
        sys.argv.remove("--scientific")
    unittest.main(verbosity=2)
