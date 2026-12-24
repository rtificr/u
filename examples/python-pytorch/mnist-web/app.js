(() => {
  "use strict";
  const byId = id => document.getElementById(id);
  const pad = byId("paper");
  const ctx = pad.getContext("2d", {willReadFrequently: true});
  const side = pad.width;
  const model = globalThis.MNIST_MODEL;
  const digits = Array.from({length: 10}, (_, i) => i);
  const report = byId("report");
  const penButtons = [...byId("pens").children];
  const brush = byId("brush");
  const pressed = (button, on) => button.setAttribute("aria-pressed", String(on));

  function element(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function raster(canvas, pixels, darkInk = false) {
    const context = canvas.getContext("2d");
    const image = context.createImageData(canvas.width, canvas.height);
    const color = darkInk ? [32, 34, 32] : [255, 255, 251];
    for (let i = 0; i < pixels.length; i++) {
      const index = i * 4;
      image.data[index] = color[0];
      image.data[index + 1] = color[1];
      image.data[index + 2] = color[2];
      image.data[index + 3] = pixels[i];
    }
    context.putImageData(image, 0, 0);
  }

  function tile(size) {
    const canvas = element("canvas");
    canvas.width = canvas.height = size;
    canvas.setAttribute("aria-hidden", "true");
    return canvas;
  }

  const rows = digits.map(digit => {
    const row = element("div", "score");
    const track = element("div", "track");
    const fill = element("div", "fill");
    const value = element("span", "value");
    track.append(fill);
    row.append(element("span", "", digit), track, value);
    byId("scores").append(row);
    return {row, fill, value};
  });

  // Keep the same channel positions between frames so a changing drawing
  // can be compared filter by filter. Normalize the brightness per layer.
  const layers = [24, 8, 2].map((size, index) => {
    const group = element("div");
    const label = element("div", "map-title", "Convolution " + (index + 1));
    label.append(element("span", "", size + " × " + size));
    const strip = element("div", "channels");
    const canvases = Array.from({length: 8}, () => tile(size));
    strip.append(...canvases);
    group.append(label, strip);
    byId("maps").append(group);
    return canvases;
  });

  function showLayers() {
    layers.forEach((canvases, index) => {
      const layer = result?.maps[index];
      let peak = 0;
      for (const v of layer?.data ?? []) peak = Math.max(peak, v);
      canvases.forEach((canvas, channel) => {
        const area = canvas.width ** 2;
        const from = channel * area;
        const values = layer?.data.subarray(from, from + area);
        raster(canvas, peak ? values.map(v => 255 * v / peak) : []);
      });
    });
  }

  function setView(showMaps) {
    byId("scores").hidden = showMaps;
    byId("layers").hidden = !showMaps;
    pressed(byId("scores-button"), !showMaps);
    pressed(byId("layers-button"), showMaps);
    if (showMaps) showLayers();
  }
  byId("scores-button").onclick = () => setView(false);
  byId("layers-button").onclick = () => setView(true);

  const undo = [], redo = [];
  let state = {demo: true};
  let pen = Number(penButtons.find(button => button.getAttribute("aria-pressed") === "true").dataset.width);
  let active = null, frame = 0, predict, result;
  let editing = false, pixels = null;
  let cursor = [13, 13];

  function drawDemo() {
    // The opening example takes the same preprocessing path as a user stroke.
    ctx.lineWidth = 37;
    ctx.beginPath();
    ctx.moveTo(123, 163);
    ctx.bezierCurveTo(122, 116, 186, 69, 249, 86);
    ctx.bezierCurveTo(330, 107, 289, 194, 222, 255);
    ctx.bezierCurveTo(180, 294, 126, 332, 107, 349);
    ctx.bezierCurveTo(164, 330, 279, 334, 340, 345);
    ctx.stroke();
  }

  function drawStroke({points, width}) {
    ctx.lineWidth = width;
    const [start, ...rest] = points;
    ctx.beginPath();
    ctx.moveTo(...start);
    if (!rest.length) ctx.lineTo(start[0] + 0.01, start[1]);
    for (let i = 0; i < rest.length; i++) {
      const [x, y] = rest[i];
      const next = rest[i + 1];
      if (next) ctx.quadraticCurveTo(x, y, (x + next[0]) / 2, (y + next[1]) / 2);
      else ctx.lineTo(x, y);
    }
    ctx.stroke();
  }

  function paint() {
    ctx.clearRect(0, 0, side, side);
    if (state.grid) return state.grid.some(Boolean) ? state.grid : null;
    if (state.sample) return Mnist.bytes(state.sample.pixels);
    ctx.strokeStyle = "#fffffb";
    ctx.lineCap = ctx.lineJoin = "round";
    if (state.demo) drawDemo();
    else state.strokes.forEach(drawStroke);
    const minimum = state.demo ? 20 : (state.strokes[0]?.width ?? 0) + 8;
    return Mnist.fromDrawing(ctx.getImageData(0, 0, side, side), minimum);
  }

  function percent(probability) {
    if (probability >= 0.9995) return ">99.9%";
    return (probability * 100).toFixed(1) + "%";
  }

  function render() {
    cancelAnimationFrame(frame);
    frame = 0;
    pixels = paint();
    raster(byId("input"), pixels || []);
    if (editing || state.sample || state.grid) {
      ctx.clearRect(0, 0, side, side);
      ctx.imageSmoothingEnabled = false;
      ctx.drawImage(byId("input"), 0, 0, side, side);
    }
    result = pixels ? predict(pixels) : null;
    const empty = state.strokes?.length === 0 || (state.grid && !pixels);
    byId("empty").hidden = editing || !empty;
    byId("clear").disabled = empty;
    byId("undo").disabled = !undo.length;
    byId("redo").disabled = !redo.length;
    let caption = empty ? "Use a mouse, finger or pen" : pixels ? "Your drawing" : "Keep drawing…";
    if (state.demo) caption = "Draw here to replace the example";
    if (state.sample) caption = "Label " + state.sample.label + " · Test #" + state.sample.id;
    if (state.grid && pixels) caption = "Edited input";
    if (editing) caption = "Drag to fill or erase. Arrows move, Space toggles.";
    byId("pad-status").textContent = caption;
    for (const button of byId("samples").children) {
      pressed(button, state.sample?.id === Number(button.dataset.id));
    }
    const digit = result?.digit;
    const score = result ? percent(result.probabilities[digit]) : "";
    byId("digit").textContent = digit ?? "?";
    byId("confidence").textContent = score;
    byId("confidence-label").textContent = result ? "Confidence" : "Waiting for ink";
    rows.forEach(({row, fill, value}, d) => {
      row.classList.toggle("top", d === digit);
      const probability = result?.probabilities[d] ?? 0;
      fill.style.width = probability * 100 + "%";
      value.textContent = result ? percent(probability) : "–";
      value.title = result ? (probability * 100).toPrecision(8) + "%" : "";
    });
    if (!byId("layers").hidden) showLayers();
    if (!active) {
      byId("live").textContent = caption + ". " + (result
        ? "Predicted " + digit + " with " + score.replace(">", "over ") + " confidence."
        : "No prediction.");
    }
  }

  function remember() {
    undo.push(state);
    if (undo.length > 40) undo.shift();
    redo.length = 0;
  }

  function replace(next) {
    if (active) return;
    remember();
    state = next;
    render();
  }

  function restore(source, destination) {
    if (!source.length || active) return;
    destination.push(state);
    state = source.pop();
    render();
  }
  byId("undo").onclick = () => restore(undo, redo);
  byId("redo").onclick = () => restore(redo, undo);
  byId("clear").onclick = () => replace({strokes: []});
  document.addEventListener("keydown", event => {
    if (report.open || active || event.altKey) return;
    const key = event.key.toLowerCase();
    if ((event.ctrlKey || event.metaKey) && ["z", "y"].includes(key)) {
      event.preventDefault();
      byId(key === "y" || event.shiftKey ? "redo" : "undo").click();
    } else if (key === "delete" || key === "backspace") {
      event.preventDefault();
      byId("clear").click();
    }
  });

  for (const button of penButtons) {
    button.onclick = () => {
      pen = Number(button.dataset.width);
      penButtons.forEach(b => pressed(b, b === button));
    };
  }

  // Edits operate on the exact test or normalized drawing pixels. Running
  // centering a second time would move the image with every modification.
  function moveCursor(x, y) {
    cursor = [x, y].map(n => Math.max(0, Math.min(27, n)));
    brush.hidden = false;
    brush.style.width = 100 / 28 + "%";
    brush.style.left = (cursor[0] + 0.5) * 100 / 28 + "%";
    brush.style.top = (cursor[1] + 0.5) * 100 / 28 + "%";
    const value = pixels?.[cursor[1] * 28 + cursor[0]] || 0;
    pad.setAttribute("aria-label", "Column " + (cursor[0] + 1) + ", row " + (cursor[1] + 1) +
      ", brightness " + Math.round(value * 100 / 255) + "%");
  }

  function editGrid(on) {
    if (active) return;
    editing = on;
    pressed(byId("edit"), on);
    byId("draw-heading").textContent = on ? "Edit pixels" : "Draw a digit";
    byId("pens").hidden = on;
    byId("done").hidden = !on;
    pad.parentElement.classList.toggle("editing", on);
    brush.hidden = true;
    if (on) {
      pad.tabIndex = 0;
      moveCursor(...cursor);
      pad.focus({preventScroll: true});
      if (pad.getBoundingClientRect().top < 0) byId("draw-heading").scrollIntoView({block: "start"});
    } else {
      pad.removeAttribute("tabindex");
      pad.setAttribute("aria-label", "Digit drawing pad");
    }
    render();
  }
  byId("edit").onclick = () => editGrid(!editing);
  byId("done").onclick = () => {
    editGrid(false);
    byId("edit").focus({preventScroll: true});
  };
  const directions = {ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1]};
  pad.onkeydown = event => {
    if (active || !editing) return;
    const delta = directions[event.key];
    if (delta) {
      event.preventDefault();
      moveCursor(cursor[0] + delta[0], cursor[1] + delta[1]);
    } else if (event.key === " " || event.key === "Enter") {
      event.preventDefault();
      if (event.repeat) return;
      const grid = new Uint8ClampedArray(pixels || 784);
      const index = cursor[1] * 28 + cursor[0];
      grid[index] = grid[index] > 127 ? 0 : 255;
      replace({grid});
      moveCursor(...cursor);
    } else if (event.key === "Escape") {
      byId("done").click();
    }
  };

  function position(event) {
    const box = pad.getBoundingClientRect();
    return [(event.clientX - box.left) * side / box.width, (event.clientY - box.top) * side / box.height];
  }
  function gridPoint(event) {
    return position(event).map(value => Math.max(0, Math.min(27, Math.floor(value * 28 / side))));
  }
  function extendGrid(event) {
    const [x, y] = gridPoint(event);
    const [lastX, lastY] = active.last;
    const steps = Math.max(1, Math.abs(x - lastX), Math.abs(y - lastY));
    for (let n = 1; n <= steps; n++) {
      const col = Math.round(lastX + (x - lastX) * n / steps);
      const row = Math.round(lastY + (y - lastY) * n / steps);
      state.grid[row * 28 + col] = active.color;
    }
    active.last = [x, y];
    moveCursor(x, y);
  }
  function extend(event) {
    if (editing) return extendGrid(event);
    const point = position(event);
    const last = active.stroke.points.at(-1);
    if (Math.hypot(last[0] - point[0], last[1] - point[1]) >= 0.8) active.stroke.points.push(point);
  }
  pad.onpointerdown = event => {
    if (active || event.button !== 0 || !event.isPrimary) return;
    event.preventDefault();
    pad.setPointerCapture(event.pointerId);
    brush.hidden = true;
    active = {pointer: event.pointerId, before: state};
    if (editing) {
      pad.focus({preventScroll: true});
      const [x, y] = gridPoint(event);
      active.last = [x, y];
      state = {grid: new Uint8ClampedArray(pixels || 784)};
      active.color = state.grid[y * 28 + x] > 127 ? 0 : 255;
      extendGrid(event);
    } else {
      active.stroke = {width: pen, points: [position(event)]};
      state = {strokes: [...(state.strokes || []), active.stroke]};
    }
    render();
  };
  pad.onpointermove = event => {
    if (!active && event.pointerType === "mouse") {
      if (editing) return moveCursor(...gridPoint(event));
      const [x, y] = position(event);
      brush.hidden = false;
      brush.style.left = x / side * 100 + "%";
      brush.style.top = y / side * 100 + "%";
      brush.style.width = pen / side * 100 + "%";
    }
    if (active?.pointer !== event.pointerId) return;
    const points = event.getCoalescedEvents?.();
    if (points?.length) points.forEach(extend);
    else extend(event);
    if (!frame) frame = requestAnimationFrame(render);
  };
  pad.onpointerleave = () => { brush.hidden = !editing || !pad.matches(":focus-visible"); };
  function finish(event) {
    if (active?.pointer !== event.pointerId) return;
    if (event.type === "pointerup") extend(event);
    const drawing = state;
    state = active.before;
    if (event.type === "pointerup") {
      remember();
      state = drawing;
    }
    active = null;
    render();
  }
  pad.onpointerup = pad.onpointercancel = pad.onlostpointercapture = finish;

  function sampleButton(sample, mistake = false) {
    const button = element("button", "sample");
    const canvas = tile(28);
    raster(canvas, Mnist.bytes(sample.pixels), true);
    const description = "Test #" + sample.id + ", label " + sample.label;
    button.dataset.id = sample.id;
    button.title = description;
    const caption = sample.label + " → " + sample.guess;
    button.setAttribute("aria-label", mistake
      ? caption + ". " + description + ", predicted " + sample.guess : description);
    button.append(canvas);
    if (mistake) button.append(caption);
    button.onclick = () => {
      if (report.open) report.close();
      if (editing) editGrid(false);
      replace({sample});
      if (pad.getBoundingClientRect().top < 0) {
        byId("draw-heading").scrollIntoView({block: "start"});
      }
    };
    return button;
  }

  function gallery() {
    const strip = byId("samples");
    const groups = digits.map(d => {
      const scans = model.samples.filter(s => s.label === d);
      const hits = scans.filter(s => s.guess === d);
      return hits.length ? hits : scans;
    });
    function showSamples() {
      const buttons = groups.map((group, d) => {
        const previous = Number(strip.children[d]?.dataset.id);
        const others = group.filter(s => s.id !== previous);
        const sample = Number.isNaN(previous) || !others.length
          ? group[0] : others[Math.floor(Math.random() * others.length)];
        if (!sample) return element("span");
        const button = sampleButton(sample);
        pressed(button, sample.id === state.sample?.id);
        return button;
      });
      strip.replaceChildren(...buttons);
    }
    byId("shuffle").onclick = showSamples;
    showSamples();
  }

  function testResults() {
    const matrix = model.counts;
    const total = matrix.flat().reduce((a, b) => a + b);
    const correct = matrix.reduce((n, row, d) => n + row[d], 0);
    const format = n => n.toLocaleString("en-US");
    const accuracy = (100 * correct / total).toFixed(2) + "%";
    byId("accuracy").textContent = accuracy;
    byId("summary").textContent = format(correct) + " of " + format(total) + " correct (" + accuracy + ")";
    const table = report.querySelector("table");
    const heading = table.createTHead().insertRow();
    const origin = element("th");
    origin.append(element("span", "sr-only", "True digit by predicted digit"));
    heading.append(origin);
    for (const d of digits) {
      const cell = element("th", "", d);
      cell.scope = "col";
      heading.append(cell);
    }
    const body = table.createTBody();
    matrix.forEach((counts, label) => {
      const row = body.insertRow();
      const title = element("th", "", label);
      title.scope = "row";
      row.append(title);
      counts.forEach((value, guess) => {
        row.append(element("td", label === guess ? "hit" : value ? "miss" : "", value || "·"));
      });
    });
    const misses = model.samples.filter(s => s.label !== s.guess);
    const filter = byId("filter");
    for (const d of digits) {
      if (misses.some(s => s.label === d)) filter.add(new Option("Digit " + d, String(d)));
    }
    function showMisses() {
      const selected = misses.filter(s => !filter.value || s.label === Number(filter.value));
      const errors = filter.value
        ? matrix[filter.value].reduce((n, v, d) => n + (d === Number(filter.value) ? 0 : v), 0)
        : total - correct;
      const count = selected.length === errors ? errors : selected.length + " of " + format(errors);
      byId("miss-heading").textContent = "Mistakes (" + count + ")";
      byId("misses").replaceChildren(...selected.map(s => sampleButton(s, true)));
    }
    filter.onchange = showMisses;
    showMisses();
    byId("results").onclick = () => report.showModal();
    byId("close").onclick = () => report.close();
    report.onclick = event => {
      if (event.target !== report) return;
      const bounds = report.getBoundingClientRect();
      if (event.clientX < bounds.left || event.clientX > bounds.right ||
          event.clientY < bounds.top || event.clientY > bounds.bottom) report.close();
    };
  }

  try {
    predict = Mnist.create(model);
    gallery();
    testResults();
    render();
  } catch (error) {
    byId("error").hidden = false;
    byId("error").textContent = "Could not load the classifier. Open the complete MNIST bundle. " + error.message;
    console.error(error);
  }
})();
