"""Test the U DLPack example from Python, including both owners' lifetimes."""

import gc
from pathlib import Path
import unittest

import numpy as np
import torch
import ulang


SOURCE = Path(__file__).resolve().parents[1] / "examples/python-pytorch/array_views.u"


class SharedViews(unittest.TestCase):
    def test_two_way_mutation_and_storage_after_owner_close(self):
        with ulang.load(SOURCE) as ops:
            source = np.arange(60, dtype=np.float32).reshape(10, 6)
            batch = ops.features(source[1:9])
            self.assertEqual(batch.stride(), (6, 2))
            self.assertEqual(batch.data_ptr(), source[1:, 1:].ctypes.data)
            batch[2, 1] = 540.5
            self.assertEqual(source[3, 3], 540.5)
            source[2, 5] = -153.0
            self.assertEqual(batch[1, 2].item(), -153.0)

            view = ops.scores_view(batch)
            self.assertTrue(np.shares_memory(source, view))
            self.assertEqual(view.strides, (24, 8))
            self.assertFalse(view.flags.writeable)
            with self.assertRaises(ValueError):
                view[0, 0] = 0.0
            expected = source[1:9, 1::2].copy()

        del source, ops
        gc.collect()
        np.testing.assert_array_equal(batch.numpy(), expected)
        batch[0, 0] = 11.5
        expected[0, 0] = 11.5
        del batch
        gc.collect()
        np.testing.assert_array_equal(view, expected)

    def test_backward_after_module_close(self):
        with ulang.load(SOURCE) as ops:
            x = np.arange(20, dtype=np.float32).reshape(5, 4)
            weights = torch.tensor([0.25, -1.0], requires_grad=True)
            scores = ops.predict(ops.features(x), weights)
            view = ops.scores_view(scores)
            expected = x[:, 1::2].copy()

        del x, ops
        gc.collect()
        scores.square().mean().backward()
        prediction = expected @ weights.detach().numpy()
        reference = 2.0 * (expected.T @ prediction) / len(expected)
        np.testing.assert_array_equal(view, prediction)
        np.testing.assert_allclose(weights.grad.numpy(), reference, rtol=1e-6)

    def test_rejects_unsupported_layout_before_exchange(self):
        x = np.arange(20, dtype=np.float32).reshape(5, 4)
        readonly = x.view()
        readonly.setflags(write=False)
        with ulang.load(SOURCE) as ops:
            for invalid, reason in [
                (x[0], "matrix"),
                (x[:0], "matrix"),
                (x[:, :1], "matrix"),
                (x.astype(np.float64), "float32"),
                (x.T, "C-order"),
                (x[::-1], "C-order"),
                (x[:1][::-1], "positive strides"),
                (readonly, "writable"),
                (np.broadcast_to(x[0], x.shape), "writable"),
            ]:
                with self.subTest(shape=invalid.shape, reason=reason):
                    with self.assertRaisesRegex(ulang.RuntimeError, reason):
                        ops.features(invalid)
            np.testing.assert_array_equal(ops.features(x).numpy(), x[:, 1::2])


if __name__ == "__main__":
    unittest.main()
