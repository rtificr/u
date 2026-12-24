// Small CPU implementation of the graph in mnist_net.u. No imports or server.
globalThis.Mnist = (() => {
  "use strict";

  function bytes(base64) {
    const binary = atob(base64);
    return Uint8Array.from(binary, ch => ch.charCodeAt(0));
  }

  function floats(base64) {
    const data = new DataView(bytes(base64).buffer);
    // The exporter always writes little-endian single precision.
    return Float32Array.from({length: data.byteLength / 4}, (_, i) => data.getFloat32(4 * i, true));
  }

  function decode(layer) {
    const weights = floats(layer.weights);
    const bias = floats(layer.bias);
    const shape = layer.shape;
    if (weights.length !== shape.reduce((a, b) => a * b) || bias.length !== shape[0]) {
      throw new Error("Invalid layer dimensions");
    }
    return {weights, bias, shape};
  }

  // PyTorch stores each filter as [input channel, kernel row, kernel column].
  // Every output pixel uses the same offsets from its top left input pixel.
  function convolution(layer, width) {
    const {weights, bias, shape: [channels, inputs, k]} = layer;
    const size = width - k + 1;
    const offsets = new Uint32Array(inputs * k * k);
    for (let i = 0; i < offsets.length; i++) {
      offsets[i] = Math.floor(i / (k * k)) * width * width + (Math.floor(i / k) % k) * width + i % k;
    }
    return input => {
      const data = new Float32Array(channels * size * size);
      let index = 0;
      for (let ch = 0; ch < channels; ch++) {
        const base = ch * offsets.length;
        for (let y = 0; y < size; y++) {
          for (let x = 0; x < size; x++) {
            const p = y * width + x;
            let sum = bias[ch];
            for (let n = 0; n < offsets.length; n++) {
              sum += input[p + offsets[n]] * weights[base + n];
            }
            data[index++] = Math.max(0, sum);
          }
        }
      }
      return {channels, size, data};
    };
  }

  function pool({data, size, channels}) {
    const result = new Float32Array(data.length / 4);
    let dst = 0;
    for (let row = 0; row < size * channels; row += 2) {
      for (let col = 0; col < size; col += 2) {
        const p = row * size + col;
        result[dst++] = Math.max(data[p], data[p + 1], data[p + size], data[p + size + 1]);
      }
    }
    return result;
  }

  function linear({weights, bias}, input, relu) {
    return bias.map((value, i) => {
      for (let j = 0; j < input.length; j++) value += weights[i * input.length + j] * input[j];
      return relu ? Math.max(value, 0) : value;
    });
  }

  function create(model) {
    if (model?.version !== 1 || model.layers.length !== 5) throw new Error("Unsupported digit model");
    const layers = model.layers.map(decode);
    const first = convolution(layers[0], 28);
    const second = convolution(layers[1], 12);
    const third = convolution(layers[2], 4);

    return pixels => {
      if (pixels.length !== 784) throw new Error("Expected a 28 × 28 grayscale image");
      const input = Float32Array.from(pixels, v => (v / 255 - model.mean) / model.deviation);
      const a = first(input);
      const b = second(pool(a));
      const c = third(pool(b));
      const hidden = linear(layers[3], c.data, true);
      const logits = linear(layers[4], hidden, false);
      const peak = Math.max(...logits);
      const scores = Array.from(logits, x => Math.exp(x - peak));
      const total = scores.reduce((a, b) => a + b);
      const probabilities = scores.map(x => x / total);
      return {digit: logits.indexOf(peak), probabilities, logits, maps: [a, b, c]};
    };
  }

  // Resample ink, never the pad's background or grid. MNIST fits the long
  // side of the bounding box to 20 pixels and centers the ink by mass.
  function fromDrawing({data, width, height}, minExtent = 20) {
    let xMin = width, yMin = height, xMax = -1, yMax = -1;
    let sum = 0, cx = 0, cy = 0;
    for (let y = 0; y < height; y++) {
      for (let x = 0; x < width; x++) {
        const alpha = data[4 * (y * width + x) + 3];
        if (!alpha) continue;
        xMin = Math.min(xMin, x);
        xMax = Math.max(xMax, x);
        yMin = Math.min(yMin, y);
        yMax = Math.max(yMax, y);
        cx += (x + 0.5) * alpha;
        cy += (y + 0.5) * alpha;
        sum += alpha;
      }
    }
    const extent = Math.max(xMax - xMin + 1, yMax - yMin + 1);
    if (!sum || extent < Math.max(20, minExtent)) return null;

    const scale = 20 / extent;
    const offset = (center, low, high) =>
      Math.max(1 - low * scale, Math.min(27 - (high + 1) * scale, 14 - center * scale));
    const xOffset = offset(cx / sum, xMin, xMax);
    const yOffset = offset(cy / sum, yMin, yMax);
    const image = new Float32Array(784);
    // An input pixel overlaps at most four output pixels. Split its area
    // between them, preserving narrow, diagonal and curved strokes.
    for (let y = yMin; y <= yMax; y++) {
      const top = y * scale + yOffset;
      const dy = Math.floor(top);
      const upper = Math.min(scale, dy + 1 - top);
      for (let x = xMin; x <= xMax; x++) {
        const alpha = data[4 * (y * width + x) + 3];
        if (!alpha) continue;
        const left = x * scale + xOffset;
        const dx = Math.floor(left);
        const first = Math.min(scale, dx + 1 - left);
        const i = dy * 28 + dx;
        image[i] += alpha * first * upper;
        image[i + 1] += alpha * (scale - first) * upper;
        image[i + 28] += alpha * first * (scale - upper);
        image[i + 29] += alpha * (scale - first) * (scale - upper);
      }
    }
    return new Uint8ClampedArray(image);
  }

  return {create, fromDrawing, bytes};
})();
