"""Serialize the U classifier for the offline browser application."""

import base64
import json
from pathlib import Path
import webbrowser

ASSETS = Path(__file__).resolve().with_name("mnist-web")
MODEL = ASSETS / "model.js"


def b64(tensor, dtype):
    array = tensor.detach().cpu().numpy().astype(dtype, copy=False)
    return base64.b64encode(array.tobytes()).decode("ascii")


def weights(layer):
    return {
        "shape": list(layer.weight.shape),
        "weights": b64(layer.weight, "<f4"),
        "bias": b64(layer.bias, "<f4"),
    }


def layers(model):
    # The small JS runtime supports this precise topology. Refuse unknown
    # architectures rather than silently dropping an operation at export.
    import torch.nn as nn
    from torch.nn.utils.fusion import fuse_conv_bn_eval

    block = (nn.Conv2d, nn.BatchNorm2d, nn.ReLU)
    expected = (
        *block, nn.MaxPool2d, *block, nn.MaxPool2d, *block, nn.Flatten,
        nn.Dropout, nn.Linear, nn.ReLU, nn.Dropout, nn.Linear,
    )
    if model.training or tuple(map(type, model)) != expected:
        raise ValueError("Expected the mnist_net classifier in evaluation mode")
    for index in (3, 7):
        pool = model[index]
        if (pool.kernel_size, pool.stride, pool.padding) != (2, 2, 0):
            raise ValueError("The browser expects 2×2 max pooling")
    for index in (0, 4, 8):
        conv = model[index]
        if (conv.stride, conv.padding, conv.dilation, conv.groups) != ((1, 1), (0, 0), (1, 1), 1):
            raise ValueError("The browser expects unpadded unit-stride convolutions")
        yield weights(fuse_conv_bn_eval(conv, model[index + 1]))
    yield weights(model[13])
    yield weights(model[16])


def encode(model, mean, deviation, images, labels, guesses):
    """Keep class counts for the whole test set and representative raw images."""
    counts = [[0] * 10 for _ in range(10)]
    samples = []
    for index, (label, guess) in enumerate(zip(labels.tolist(), guesses.tolist(), strict=True)):
        counts[label][guess] += 1
        # Bound the file size for weak or partly trained custom checkpoints.
        # Keep up to six hits per digit and eight misses per confusion pair.
        if counts[label][guess] <= (6 if label == guess else 8):
            samples.append({
                "id": index, "label": label, "guess": guess,
                "pixels": b64(images[index], "u1"),
            })
    data = {
        "version": 1, "mean": mean, "deviation": deviation,
        "layers": list(layers(model)), "counts": counts, "samples": samples,
    }
    return "globalThis.MNIST_MODEL = " + json.dumps(data, separators=(",", ":")) + ";\n"


def prepare(output, payload, update_model):
    """Use the adjacent app directly, or inline all its assets for sharing."""
    index = ASSETS / "index.html"
    if output is None:
        path = index
    else:
        path = Path(output).expanduser().resolve()
        if path.suffix.lower() not in {".htm", ".html"} or path == index:
            raise ValueError("Choose a new HTML output path outside the source index")
        html = index.read_text(encoding="utf-8")
        style = (ASSETS / "style.css").read_text(encoding="utf-8")
        html = html.replace('<link rel="stylesheet" href="style.css">', f"<style>{style}</style>")
        for name in ("model.js", "network.js", "app.js"):
            script = payload if name == "model.js" and payload else (ASSETS / name).read_text(encoding="utf-8")
            tag = f'<script src="{name}"></script>'
            if tag not in html or "</script" in script.lower():
                raise ValueError(f"Cannot inline {name}")
            html = html.replace(tag, f"<script>{script}</script>")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(html, encoding="utf-8")
    if update_model:
        MODEL.write_text(payload, encoding="utf-8")
    return str(path)


def open_page(path):
    return webbrowser.open(Path(path).as_uri())
