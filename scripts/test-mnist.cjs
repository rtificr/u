// No npm dependencies. Pass an MNIST root to also verify every test prediction.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
require("../examples/python-pytorch/mnist-web/network.js");
require("../examples/python-pytorch/mnist-web/model.js");

const model = globalThis.MNIST_MODEL;
const predict = Mnist.create(model);
const total = model.counts.flat().reduce((a, b) => a + b);
const correct = model.counts.reduce((n, row, i) => n + row[i], 0);
assert.equal(total, 10000);
assert.ok(correct / total >= 0.99, "Bundled model must reach 99% test accuracy");
assert.equal(new Set(model.samples.map(s => s.id)).size, model.samples.length);
const sampleCounts = model.counts.map(row => row.map(() => 0));
for (const sample of model.samples) {
  const {digit, probabilities, maps} = predict(Mnist.bytes(sample.pixels));
  assert.equal(digit, sample.guess, "Mismatch for image " + sample.id);
  assert.ok(Math.abs(probabilities.reduce((a, b) => a + b) - 1) < 1e-10);
  assert.deepEqual(maps.map(m => [m.size, m.channels]), [[24, 24], [8, 48], [2, 64]]);
  sampleCounts[sample.label][sample.guess]++;
}
for (const [i, row] of model.counts.entries()) {
  assert.ok(sampleCounts[i][i] > 0, "Missing gallery digit " + i);
  row.forEach((count, j) => assert.equal(sampleCounts[i][j], Math.min(count, i === j ? 6 : 8)));
}

function stroke(x, y, scale) {
  const width = 160;
  const data = new Uint8ClampedArray(4 * width * width);
  for (let i = 0; i < 40 * scale; i++) {
    for (let j = 0; j < 6 * scale; j++) data[((y + i) * width + x + j) * 4 + 3] = 255;
  }
  return Mnist.fromDrawing({data, width, height: width});
}
assert.equal(stroke(0, 0, 0), null);
const line = stroke(0, 0, 1);
assert.deepEqual(line, stroke(124, 80, 2), "Drawing must be translation and scale invariant");
assert.equal(predict(line).digit, 1);
assert.throws(() => predict(new Uint8Array(10)), /28/);
console.log("Checked " + model.samples.length + " samples, drawing normalization and network outputs.");

if (process.argv[2]) {
  const raw = path.join(process.argv[2], "MNIST", "raw");
  const images = fs.readFileSync(path.join(raw, "t10k-images-idx3-ubyte"));
  const labels = fs.readFileSync(path.join(raw, "t10k-labels-idx1-ubyte"));
  const reference = process.argv[3] ? fs.readFileSync(process.argv[3]) : null;
  assert.equal(images.readUInt32BE(), 2051);
  assert.equal(labels.readUInt32BE(), 2049);
  assert.equal(images.length, 16 + total * 784);
  assert.equal(labels.length, 8 + total);
  if (reference) assert.equal(reference.length, 4 * total * 10);
  const counts = model.counts.map(row => row.map(() => 0));
  let maxError = 0;
  for (let i = 0; i < total; i++) {
    const start = 16 + i * 784;
    const result = predict(images.subarray(start, start + 784));
    counts[labels[i + 8]][result.digit]++;
    if (reference) {
      const logits = Array.from({length: 10}, (_, d) => reference.readFloatLE(4 * (i * 10 + d)));
      assert.equal(result.digit, logits.indexOf(Math.max(...logits)), "Test prediction " + i);
      logits.forEach((v, j) => { maxError = Math.max(maxError, Math.abs(v - result.logits[j])); });
    }
  }
  assert.deepEqual(counts, model.counts);
  console.log("Verified the full confusion matrix (" + correct + "/" + total + ").");
  if (reference) {
    console.log("All winners match PyTorch. Maximum absolute logit error", maxError);
    assert.ok(maxError < 0.0001);
  }
}
