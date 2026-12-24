"""Train and replay the offline Pocket Transformer using the U CLI."""

import argparse
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
EXAMPLE = ROOT / "examples/python-ai"
COLORS = ["red", "blue", "gold"]
OBJECTS = ["star", "leaf", "shell", "key"]


def invoke(binary, *args):
    return subprocess.run(
        [binary, "run", EXAMPLE / "main.u", "--", "--json", *args],
        cwd=ROOT, text=True, capture_output=True, timeout=90,
        env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1", "OMP_NUM_THREADS": "1",
             "MKL_NUM_THREADS": "1", "OPENBLAS_NUM_THREADS": "1"},
    )


def run(binary, *args):
    process = invoke(binary, *args)
    if process.returncode:
        raise RuntimeError(process.stderr or f"U exited with status {process.returncode}")
    report = json.loads(process.stdout)
    return report["losses"], report["result"]


def check_protected(binary, option, destination):
    before = destination.read_bytes()
    process = invoke(binary, option, destination)
    if destination.read_bytes() != before:
        raise AssertionError(f"{option} changed an existing file")
    if process.returncode == 0 or f"{option} requires a new" not in process.stderr:
        raise AssertionError(f"Expected {option} to reject an existing file: {process.stderr}")


def check_answer(result, pockets, ask):
    if (result["correct"], result["tested"]) != (48, 48):
        raise AssertionError(f"Expected all 48 held-out questions correct: {result}")
    if result["pockets"] != pockets or result["ask"] != ask:
        raise AssertionError(f"Unexpected question: {result}")
    for name in ("probabilities", "attention"):
        values = result[name]
        if (len(values) != 4 or not all(0 <= p <= 1 for p in values)
                or not math.isclose(sum(values), 1, abs_tol=1e-6)):
            raise AssertionError(f"Invalid {name}: {values}")
    index = COLORS.index(ask)
    expected = pockets[index]
    if result["answer"] != expected or result["probabilities"][OBJECTS.index(expected)] < 0.9:
        raise AssertionError(f"Expected {expected} with high probability: {result}")
    attention = result["attention"]
    if attention[index] <= max(w for i, w in enumerate(attention[:3]) if i != index):
        raise AssertionError(f"Expected strongest pocket attention on {ask}: {attention}")


# Record direct U inference using the existing model and data definitions.
# The graph consumer gets only tensor inputs and expected outputs.
REFERENCE = """
use sys
use torch
use pockets.{dataset, colors, objects}
use transformer.PocketTransformer

torch.set_num_threads(1)
let model = PocketTransformer(len(colors), len(objects))
model.load_state_dict(torch.load(sys.argv[1], map_location: "cpu", weights_only: true))
model.eval()
let (seen, _) = dataset(held_out: false)
let (unseen, _) = dataset(held_out: true)
let questions = torch.cat([seen, unseen])
let batches = []
with torch.inference_mode() {
    for size in [1, 2, 4, 7, 48, 192] {
        let tokens = questions.roll(size, dims: 0)[:size]
        batches.append((tokens, model(tokens)))
    }
}
torch.save(batches, sys.argv[2])
"""

# -I excludes the project, user site and PYTHONPATH from the fresh process.
CONSUMER = """
import sys
import torch

torch.set_num_threads(1)
model = torch.export.load(sys.argv[1]).module()
batches = torch.load(sys.argv[2], map_location="cpu", weights_only=True)
if [len(tokens) for tokens, _ in batches] != [1, 2, 4, 7, 48, 192]:
    raise AssertionError("Missing reference batch")
with torch.inference_mode():
    for tokens, expected in batches:
        scores, attention = model(tokens)
        torch.testing.assert_close((scores, attention), expected, atol=0, rtol=0)
        target = tokens[torch.arange(len(tokens)), tokens[:, -1, 0], 1]
        if not torch.equal(scores.argmax(dim=1), target):
            raise AssertionError("Wrong answer in exported graph")
    if len(torch.unique(tokens.flatten(1), dim=0)) != 192:
        raise AssertionError("The full batch must cover all 192 distinct questions")
print("Standalone PyTorch matched U logits and attention exactly across six batch sizes")
"""


def check_export(binary, checkpoint, graph):
    folder = graph.parent / "reference"
    folder.mkdir()
    for source in ("transformer.u", "pockets.u"):
        shutil.copyfile(EXAMPLE / source, folder / source)
    reference = folder / "reference.u"
    reference.write_text(REFERENCE, encoding="utf-8")
    batches = folder / "batches.pt"
    subprocess.run(
        [binary, "run", reference, "--", checkpoint, batches],
        cwd=ROOT, check=True, timeout=90,
        env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"},
    )
    subprocess.run(
        [sys.executable, "-I", "-B", "-c", CONSUMER, graph, batches],
        cwd=graph.parent, check=True, timeout=90,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ulang", type=Path, default=ROOT / "target/debug/ulang")
    parser.add_argument("--with-export", action="store_true",
                        help="verify a .pt2 graph in a fresh Python environment with PyTorch")
    options = parser.parse_args()
    binary = options.ulang.resolve(strict=True)
    with tempfile.TemporaryDirectory() as temp:
        path = Path(temp) / "saved weights/pockets.pt"
        losses, trained = run(binary, "--save", path)
        if (len(losses) != 40 or not all(math.isfinite(x) and x >= 0 for x in losses)
                or losses[-1] >= losses[0] * 0.01):
            raise AssertionError(f"Expected a 100-fold loss reduction: {losses}")
        check_answer(trained, ["key", "leaf", "star"], "blue")
        print(f"Loss {losses[0]:.5f} -> {losses[-1]:.5f}, 48/48 held-out answers correct")

        check_protected(binary, "--save", path)
        graph = Path(temp) / "inference/pockets.pt2"
        export = ["--export", graph] if options.with_export else []
        losses, replay = run(binary, "--load", path, *export)
        if losses or replay != trained:
            raise AssertionError(f"Checkpoint replay mismatch: {replay} vs {trained}")
        pockets = ["shell", "leaf", "leaf"]
        _, changed = run(binary, "--load", path, "--pockets", *pockets, "--ask", "red")
        check_answer(changed, pockets, "red")
        print("Checkpoint replay matched exactly and the new question passed", flush=True)
        if options.with_export:
            check_protected(binary, "--export", graph)
            check_export(binary, path, graph)


if __name__ == "__main__":
    main()
