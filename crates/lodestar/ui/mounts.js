"use strict";
// Chooses camera mounts: the robot drawn from above, starts on the field, and what the solver found.
// What connected cameras know about themselves isn't asked for. Uses what's in app.js and player.js. Everything here is in meters and degrees, except headings on
// the field, which are in radians like in WPILib. On the robot, places are from the front left corner.

// What their makers publish: Luma's product pages, and Limelight's quick-start guide
const CAMERAS = { p2: ["Luma P2", 80, 56], p1: ["Luma P1", 80, 56], ll4: ["Limelight 4", 82, 56.2], custom: ["Custom"] };
const UNITS = { in: [0.0254, "in", 2], cm: [0.01, "cm", 1], m: [1, "m", 3] };
const SPOTS = ["#7fb2e5", "#e5a86b", "#a6d189", "#d69ad6", "#e5d06b", "#7fd6cb"];

const M = {
  fields: null, offline: null, listing: false, field: null, opening: false,
  unit: "in", shape: null, drawn: "rectangle", length: 0, width: 0, height: 0.508, lowest: 0.2032, highest: 0.4572,
  areas: [], starts: [], camera: "p2", horizontal: 80, vertical: 56, cameras: null, other: false, known: {}, auto: true, cooler: true, prove: false,
  room: 0.0508, position: 0.0508, heading: 3, pitch: 2, which: null,
  area: null, start: null, mounts: [], options: null, option: null, plan: null, scoring: 0, spot: 0, drag: null, tops: null,
};
const KEPT = ["unit", "shape", "drawn", "length", "width", "height", "lowest", "highest", "areas", "starts", "camera", "horizontal", "vertical", "cameras", "cooler", "prove", "other", "known", "auto", "mounts", "room", "position", "heading", "pitch", "which"];
try { Object.assign(M, JSON.parse(localStorage.getItem("mounts") || "{}")); } catch { /* It starts empty */ }
const keep = () => localStorage.setItem("mounts", JSON.stringify(Object.fromEntries(KEPT.map((k) => [k, M[k]]))));

const robotView = el("canvas", { class: "field", tabindex: "0", role: "img", "aria-label": "Your robot from above, with its front at the top" });
const fieldView = el("canvas", { class: "field", role: "img", "aria-label": "The field from above, with where your autos start" });
new ResizeObserver(() => paint()).observe(robotView);
new ResizeObserver(() => paint()).observe(fieldView);
const paint = () => { if (S.page === "mounts") { paintRobot(); paintField(); } };

const show_length = (m, unit = M.unit) => `${(m / UNITS[unit][0]).toFixed(UNITS[unit][2])} ${UNITS[unit][1]}`;
const turn = (rad) => Math.atan2(Math.sin(rad), Math.cos(rad));
// What was found is only true for what it was asked
function changed() { M.options = null; M.option = null; rescore(); keep(); }

// ---- what the cameras know
const FAVORS = { starts: "Best at starts", both: "Balanced", field: "Best over the field" };
function learn() {
  for (const { name } of S.devices) {
    const set = S.status[name]?.setup;
    if (set) M.known[name] = { lens: set.lens, frame: set.frame, mount: set.mount };
  }
  for (const name of Object.keys(M.known)) if (S.devices.length && !S.devices.some((d) => d.name === name)) delete M.known[name];
  const frame = M.auto && Object.values(M.known).find((k) => k.frame)?.frame;
  if (frame && (!M.shape || M.shape !== "circle" && (M.length !== frame[0] || M.width !== frame[1]))) {
    M.shape = "rectangle"; [M.length, M.width] = frame; changed();
  }
}
const knowing = (what) => Object.keys(M.known).filter((name) => M.known[name][what]);
const names = (all) => all.map(nameFor).join(all.length === 2 ? " and " : ", ");
const measured = () => !M.other && knowing("lens").length > 0;
// The narrowest of several, so that any of the cameras can go in any of the places
function lens() {
  if (measured()) return [0, 1].map((i) => Math.min(...knowing("lens").map((name) => M.known[name].lens[i])));
  return M.camera === "custom" ? [M.horizontal, M.vertical] : CAMERAS[M.camera].slice(1);
}
const count = () => M.cameras ?? limit(S.devices.length || 2, 1, 6);

// ---- asking for numbers
const bare = ({ from_front, from_left, up, roll, pitch, yaw }) => ({ from_front, from_left, up, roll, pitch, yaw });
function request(fixed, cameras) {
  const [horizontal, vertical] = lens();
  const chassis = M.shape === "circle" ? { shape: "circle", radius: M.length / 2 } : { shape: "rectangle", length: M.length, width: M.width };
  return { chassis, areas: M.areas, starts: M.starts, margin: { position: M.position, heading: M.heading, pitch: M.pitch }, lens: { horizontal, vertical },
    cameras, cooler: M.cooler, prove: M.prove, fixed: fixed.map(bare), height: M.height, lowest: M.lowest, highest: M.highest, room: M.room };
}
// Not while someone drags or types, which ends with drawing it anyway
function drawLater() {
  const at = document.activeElement;
  if (S.page === "mounts" && !M.drag && !(at?.tagName === "INPUT" && at.value !== at.defaultValue)) draw();
}
let waiting = null;
function rescore() {
  M.plan = null;
  const mine = ++M.scoring;
  clearTimeout(waiting);
  if (!M.mounts.length || !M.shape || !M.field) return;
  waiting = setTimeout(async () => {
    try {
      const plan = await invoke("score_mounts", { request: request(M.mounts, M.mounts.length) });
      if (mine !== M.scoring) return;
      M.plan = plan;
      delete S.message.mounts;
    } catch (e) {
      if (mine !== M.scoring) return;
      S.message.mounts = ["bad", String(e)];
    }
    drawLater();
  }, 200);
}
function useOption(i) {
  const { mounts, starts, coverage } = M.options[i], kept = M.mounts.filter((m) => m.locked).length;
  M.scoring++;
  M.option = i;
  M.mounts = mounts.map((m, n) => ({ ...m, locked: n < kept }));
  M.plan = { starts, coverage };
  M.spot = Math.min(M.spot, mounts.length - 1);
  keep();
}
// A camera was moved by hand. The options stay, to go back to.
function moved() { M.option = null; rescore(); keep(); }

// ---- the field
async function listFields() {
  if (M.fields?.length && !M.offline || M.listing) return;
  M.listing = true;
  try {
    const got = await invoke("fields");
    M.fields = got.fields;
    M.offline = got.offline;
  } catch (e) { M.fields = []; M.offline = String(e); }
  M.listing = false;
  if (!M.field && M.fields.length) openField(M.fields.find((f) => f.file === M.which) || M.fields[0]);
  if (S.page === "mounts") draw();
}
async function openField(listed, path = null) {
  if (M.opening) return;
  M.opening = true;
  delete S.message.mounts;
  if (S.page === "mounts") draw();
  try {
    M.field = await invoke("open_field", { listed, path });
    M.tops = drawTops(M.field);
    M.which = listed?.file ?? null;
    M.name = listed ? null : path.split(/[\\/]/).pop();
    changed();
  } catch (e) { S.message.mounts = ["bad", String(e)]; }
  M.opening = false;
  if (S.page === "mounts") draw();
}
async function chooseField() {
  try {
    const path = await invoke("choose_field_file");
    if (path) return openField(null, path);
  } catch (e) { S.message.mounts = ["bad", String(e)]; }
  draw();
}

// What stands on the field, lighter where it's higher. The blue alliance is on the left.
function drawTops({ tops }) {
  const c = document.createElement("canvas"), rows = tops.heights.length / tops.columns;
  c.width = tops.columns; c.height = rows;
  const g = c.getContext("2d"), image = g.createImageData(c.width, c.height);
  tops.heights.forEach((h, i) => {
    if (!h) return;
    const x = c.width - 1 - Math.floor(i / rows), at = 4 * ((i % rows) * c.width + x), light = 48 + Math.min(h, 200) * 0.5;
    image.data.set([light, light + 4, light + 9, 255], at);
  });
  g.putImageData(image, 0, 0);
  return c;
}

// ---- drawing
function text(g, words, x, y, color = COLOR.ink, align = "center") {
  g.font = "500 12px Inter, sans-serif"; g.textAlign = align; g.textBaseline = "middle";
  g.lineWidth = 3; g.strokeStyle = COLOR.ground; g.strokeText(words, x, y);
  g.fillStyle = color; g.fillText(words, x, y);
}
function outline(g, s) {
  // Around the robot's center, with its front toward -y
  g.beginPath();
  if (M.shape === "circle") g.arc(0, 0, M.length / 2 * s, 0, 2 * Math.PI);
  else g.rect(-M.width / 2 * s, -M.length / 2 * s, M.width * s, M.length * s);
}
// Where the corner is on the canvas, and how many pixels a meter is
function robotScale() {
  const wide = robotView.clientWidth, high = Math.min(520, wide);
  let [top, left, bottom, right] = [0, 0, M.length || 0.9, M.width || 0.9];
  for (const a of M.areas) {
    top = Math.min(top, a.from_front); left = Math.min(left, a.from_left);
    bottom = Math.max(bottom, a.from_front + a.length); right = Math.max(right, a.from_left + a.width);
  }
  const s = M.drag?.s ?? Math.min((wide - 170) / (right - left), (high - 170) / (bottom - top));
  return M.drag?.scale ?? { s, high, x: wide / 2 - (left + right) / 2 * s, y: high / 2 - (top + bottom) / 2 * s };
}
function paintRobot() {
  const at = robotScale(), { s, x, y } = at;
  const g = canvas(robotView, at.high);
  if (!g) return;
  const wide = robotView.clientWidth;
  // A line every 10 cm or 4 in
  const step = M.unit === "in" ? 0.1016 : 0.1;
  g.strokeStyle = "#20252a"; g.lineWidth = 1; g.beginPath();
  for (let i = Math.ceil(-x / s / step); x + i * step * s < wide; i++) { g.moveTo(x + i * step * s, 0); g.lineTo(x + i * step * s, at.high); }
  for (let i = Math.ceil(-y / s / step); y + i * step * s < at.high; i++) { g.moveTo(0, y + i * step * s); g.lineTo(wide, y + i * step * s); }
  g.stroke();
  const box = M.drag?.box;
  if (!M.shape) {
    if (box) {
      g.strokeStyle = COLOR.brand; g.lineWidth = 2; g.beginPath();
      if (M.drawn === "circle") g.arc(x + (box.left + box.width / 2) * s, y + (box.top + box.length / 2) * s, box.width / 2 * s, 0, 2 * Math.PI);
      else g.rect(x + box.left * s, y + box.top * s, box.width * s, box.length * s);
      g.stroke();
      text(g, M.drawn === "circle" ? `radius ${show_length(box.width / 2)}` : `${show_length(box.length)} long, ${show_length(box.width)} wide`, x + (box.left + box.width / 2) * s, y + (box.top + box.length / 2) * s);
    } else text(g, `Drag here to draw your frame as a ${M.drawn}, without bumpers`, wide / 2, at.high / 2, COLOR.soft);
    return;
  }
  g.save(); g.translate(x + M.width / 2 * s, y + M.length / 2 * s);
  outline(g, s); g.fillStyle = COLOR.raised; g.fill(); g.strokeStyle = COLOR.ink; g.lineWidth = 2; g.stroke();
  g.restore();
  M.areas.forEach((a, i) => {
    const r = [x + a.from_left * s, y + a.from_front * s, a.width * s, a.length * s];
    g.fillStyle = "rgba(223,160,139,.2)"; g.fillRect(...r);
    g.strokeStyle = COLOR.bad; g.lineWidth = i === M.area ? 2.5 : 1; g.strokeRect(...r);
    text(g, `${i + 1}`, r[0] + r[2] / 2, r[1] + r[3] / 2);
  });
  if (box) {
    g.strokeStyle = COLOR.bad; g.lineWidth = 2; g.strokeRect(x + box.left * s, y + box.top * s, box.width * s, box.length * s);
    text(g, `${show_length(box.length)} × ${show_length(box.width)}`, x + (box.left + box.width / 2) * s, y + (box.top + box.length / 2) * s);
  }
  // Past anything that sticks out
  const top = y + Math.min(0, ...M.areas.map((a) => a.from_front)) * s, right = x + Math.max(M.width, ...M.areas.map((a) => a.from_left + a.width)) * s;
  text(g, "FRONT", x + M.width / 2 * s, top - 34, COLOR.soft);
  text(g, show_length(M.width), x + M.width / 2 * s, top - 14);
  text(g, show_length(M.length), right + 8, y + M.length / 2 * s, COLOR.ink, "left");
  // The corner that everything is measured from
  g.fillStyle = COLOR.brand; g.beginPath(); g.arc(x, y, 5, 0, 2 * Math.PI); g.fill();
  if (M.shape === "circle") {
    g.strokeStyle = COLOR.brand; g.lineWidth = 1; g.setLineDash([4, 4]); g.beginPath();
    g.moveTo(x, y + M.length / 2 * s); g.lineTo(x, y); g.lineTo(x + M.width / 2 * s, y); g.stroke(); g.setLineDash([]);
  }
  M.mounts.forEach((m, i) => {
    const px = x + m.from_left * s, py = y + m.from_front * s, half = lens()[0] / 2 * Math.PI / 180, to = -Math.PI / 2 - m.yaw * Math.PI / 180;
    g.globalAlpha = i === M.spot ? 0.35 : 0.12; g.fillStyle = SPOTS[i]; g.beginPath(); g.moveTo(px, py); g.arc(px, py, 90, to - half, to + half); g.fill(); g.globalAlpha = 1;
    if (i === M.spot) {
      g.strokeStyle = SPOTS[i]; g.lineWidth = 1; g.setLineDash([3, 3]); g.beginPath();
      g.moveTo(px, y); g.lineTo(px, py); g.moveTo(x, py); g.lineTo(px, py); g.stroke(); g.setLineDash([]);
      const [kx, ky] = aim(m, at);
      g.beginPath(); g.moveTo(px, py); g.lineTo(kx, ky); g.stroke(); g.fillStyle = SPOTS[i]; g.beginPath(); g.arc(kx, ky, 6, 0, 2 * Math.PI); g.fill();
    }
  });
  M.mounts.forEach((m, i) => {
    const px = x + m.from_left * s, py = y + m.from_front * s;
    g.fillStyle = SPOTS[i]; g.beginPath(); g.arc(px, py, i === M.spot ? 12 : 10, 0, 2 * Math.PI); g.fill();
    if (i === M.spot) { g.strokeStyle = COLOR.ink; g.lineWidth = 2; g.stroke(); }
    g.font = "600 12px Inter, sans-serif"; g.textAlign = "center"; g.textBaseline = "middle"; g.fillStyle = "#17140f"; g.fillText(i + 1, px, py + 0.5);
  });
}

// The handle that turns a camera
const aim = (m, { s, x, y }) => [x + m.from_left * s - Math.sin(m.yaw * Math.PI / 180) * 90, y + m.from_front * s - Math.cos(m.yaw * Math.PI / 180) * 90];

function fieldScale() {
  const [L, W] = M.field.size, s = fieldView.clientWidth / (L + 0.4);
  return { s, X: (x) => (L / 2 + 0.2 - x) * s, Y: (y) => (W / 2 + 0.2 + y) * s, x: (px) => L / 2 + 0.2 - px / s, y: (py) => py / s - W / 2 - 0.2 };
}
// The robot's corners on the field, or points around it
function corners(p) {
  const c = Math.cos(p.theta), n = Math.sin(p.theta);
  if (M.shape === "circle") return [[1, 0], [-1, 0], [0, 1], [0, -1]].map(([x, y]) => [p.x + x * M.length / 2, p.y + y * M.length / 2]);
  return [[1, 1], [1, -1], [-1, -1], [-1, 1]].map(([a, b]) => [a * M.length / 2, b * M.width / 2]).map(([a, b]) => [p.x + c * a - n * b, p.y + n * a + c * b]);
}
const knob = (p) => { const r = M.length / 2 + 0.45; return [p.x + r * Math.cos(p.theta), p.y + r * Math.sin(p.theta)]; };
function paintField() {
  if (!M.field) return;
  const [L, W] = M.field.size, { s, X, Y } = fieldScale();
  const g = canvas(fieldView, Math.round((W + 0.4) * s));
  if (!g) return;
  g.fillStyle = COLOR.well; g.fillRect(X(L / 2), Y(-W / 2), L * s, W * s);
  // Where no camera sees a tag, for how many of the headings
  for (const [x, y, share] of M.plan?.coverage.map ?? []) {
    if (share >= 1) continue;
    g.fillStyle = `rgba(223,120,95,${0.1 + 0.8 * (1 - share)})`; g.fillRect(X(x) - 0.13 * s, Y(y) - 0.13 * s, 0.26 * s, 0.26 * s);
  }
  const { cell, columns, heights } = M.field.tops;
  g.imageSmoothingEnabled = true;
  g.drawImage(M.tops, X(columns * cell - L / 2), Y(-W / 2), columns * cell * s, heights.length / columns * cell * s);
  g.fillStyle = "rgba(90,120,170,.8)"; g.fillRect(X(L / 2) - 4, Y(-W / 2), 4, W * s);
  g.fillStyle = "rgba(170,90,80,.8)"; g.fillRect(X(-L / 2), Y(-W / 2), 4, W * s);
  for (const t of M.field.tags) {
    const x = X(t.x), y = Y(t.y), dx = Math.sin(t.yaw) * 0.13 * s, dy = Math.cos(t.yaw) * 0.13 * s;
    g.strokeStyle = COLOR.brand; g.lineWidth = 3; g.beginPath(); g.moveTo(x - dx, y - dy); g.lineTo(x + dx, y + dy); g.stroke();
  }
  if (!M.shape) return;
  M.starts.forEach((p, i) => {
    const on = i === M.start, x = X(p.x), y = Y(p.y), good = M.plan?.starts[i]?.dependable;
    const color = good == null ? (on ? COLOR.brand : COLOR.soft) : good ? COLOR.good : COLOR.bad;
    g.save(); g.translate(x, y); g.rotate(-Math.PI / 2 - p.theta);
    outline(g, s); g.fillStyle = "rgba(20,23,27,.75)"; g.fill(); g.strokeStyle = color; g.lineWidth = on ? 2.5 : 1.5; g.stroke();
    g.beginPath(); g.moveTo(0, -M.length * 0.42 * s); g.lineTo(-0.09 * s, -M.length * 0.22 * s); g.lineTo(0.09 * s, -M.length * 0.22 * s); g.fillStyle = color; g.fill();
    g.restore();
    text(g, `${i + 1}`, x, y);
    if (!on) return;
    const [kx, ky] = knob(p);
    g.strokeStyle = color; g.lineWidth = 1; g.beginPath(); g.moveTo(x, y); g.lineTo(X(kx), Y(ky)); g.stroke();
    g.fillStyle = color; g.beginPath(); g.arc(X(kx), Y(ky), 7, 0, 2 * Math.PI); g.fill();
    // To the closest walls
    g.setLineDash([4, 4]); g.beginPath();
    const w = walls(p);
    const ex = X(w.end * L / 2), sy = Y(w.side * W / 2);
    g.moveTo(X(w.alongX), y); g.lineTo(ex, y); g.moveTo(x, Y(w.alongY)); g.lineTo(x, sy); g.stroke(); g.setLineDash([]);
    text(g, show_length(w.toEnd), (X(w.alongX) + ex) / 2, y - 9); text(g, show_length(w.toSide), x + 6, (Y(w.alongY) + sy) / 2, COLOR.ink, "left");
  });
}
// From the frame to the closest alliance wall, and to the closest side
function walls(p) {
  const [L, W] = M.field.size, all = corners(p), end = p.x < 0 ? -1 : 1, side = p.y < 0 ? -1 : 1;
  const alongX = end * Math.max(...all.map((c) => end * c[0])), alongY = side * Math.max(...all.map((c) => side * c[1]));
  return { end, side, alongX, alongY, toEnd: L / 2 - end * alongX, toSide: W / 2 - side * alongY };
}

// ---- dragging
function spotAt(e) {
  const r = robotView.getBoundingClientRect(), { s, x, y } = robotScale();
  return { left: (e.clientX - r.left - x) / s, top: (e.clientY - r.top - y) / s, s };
}
// Even steps while dragging: a quarter inch, or half a cm. Typing is exact.
const snap = (v) => { const step = M.unit === "in" ? 0.00635 : 0.005; return Math.round(v / step) * step; };
robotView.addEventListener("pointerdown", (e) => {
  if (e.button || S.busy) return;
  const at = spotAt(e);
  const spot = M.mounts.map((m) => Math.hypot(m.from_left - at.left, m.from_front - at.top) * at.s), hit_spot = spot.indexOf(Math.min(...spot));
  const now = M.mounts[M.spot], fixed = robotScale(), [kx, ky] = now ? aim(now, fixed) : [], r = robotView.getBoundingClientRect();
  const turning = now && Math.hypot(e.clientX - r.left - kx, e.clientY - r.top - ky) < 13;
  if (M.shape && (spot[hit_spot] < 14 || turning)) {
    // Cameras can be above each other: the picked one is on top, and another click gets the next
    const here = [...spot.keys()].filter((i) => spot[i] < 14), again = here.includes(M.spot);
    const next = !turning && again ? here[(here.indexOf(M.spot) + 1) % here.length] : null;
    if (!turning && !again) M.spot = hit_spot;
    robotView.setPointerCapture(e.pointerId);
    M.drag = { on: "camera", scale: fixed, from: at, turning, next, camera: { ...M.mounts[M.spot] } };
    paintRobot();
    return;
  }
  const scale = robotScale();
  const inside = (a) => at.left > a.from_left && at.left < a.from_left + a.width && at.top > a.from_front && at.top < a.from_front + a.length;
  const hit = M.shape ? M.areas.findLastIndex(inside) : -1;
  robotView.setPointerCapture(e.pointerId);
  if (hit >= 0) M.area = hit;
  M.drag = { on: "robot", scale, from: at, area: hit >= 0 ? { ...M.areas[hit] } : null };
  paintRobot();
});
robotView.addEventListener("pointermove", (e) => {
  const d = M.drag;
  if (d?.on === "camera") {
    const at = spotAt(e), m = M.mounts[M.spot];
    if (d.turning) m.yaw = Math.round(Math.atan2(m.from_left - at.left, m.from_front - at.top) * 180 / Math.PI);
    else if (d.moved || Math.hypot(at.left - d.from.left, at.top - d.from.top) * at.s > 4) {
      m.from_left = snap(d.camera.from_left + at.left - d.from.left); m.from_front = snap(d.camera.from_front + at.top - d.from.top);
    } else return;
    d.moved = true;
    M.plan = null;
    paint();
    return;
  }
  if (d?.on !== "robot") return;
  const at = spotAt(e);
  if (d.area) {
    const a = M.areas[M.area];
    a.from_left = snap(d.area.from_left + at.left - d.from.left); a.from_front = snap(d.area.from_front + at.top - d.from.top);
    d.moved = true;
  } else {
    let width = Math.abs(at.left - d.from.left), length = Math.abs(at.top - d.from.top);
    if (!M.shape && M.drawn !== "rectangle") width = length = Math.max(width, length);
    [width, length] = [snap(width), snap(length)];
    d.box = { width, length, left: snap(at.left < d.from.left ? d.from.left - width : d.from.left), top: snap(at.top < d.from.top ? d.from.top - length : d.from.top) };
  }
  paintRobot();
});
function drop() {
  const d = M.drag;
  M.drag = null;
  if (d?.on === "robot") {
    const b = d.box;
    if (d.moved) changed();
    else if (b && !M.shape && b.width >= 0.2 && b.length >= 0.2) { M.shape = M.drawn; M.width = b.width; M.length = b.length; M.auto = false; changed(); }
    else if (b && M.shape && b.width >= 0.02 && b.length >= 0.02) {
      M.areas.push({ from_front: b.top, from_left: b.left, length: b.length, width: b.width, bottom: 0, top: null });
      M.area = M.areas.length - 1; changed();
    }
  } else if (d?.on === "camera") { if (d.moved) moved(); else if (d.next != null) M.spot = d.next; }
  else if (d?.moved) changed();
  if (d) draw();
}
for (const c of [robotView, fieldView]) { c.addEventListener("pointerup", drop); c.addEventListener("pointercancel", drop); }

function fieldAt(e) {
  const r = fieldView.getBoundingClientRect(), f = fieldScale();
  return [f.x(e.clientX - r.left), f.y(e.clientY - r.top), f.s];
}
const limited = (p) => { const [L, W] = M.field.size; p.x = limit(p.x, -L / 2, L / 2); p.y = limit(p.y, -W / 2, W / 2); };
fieldView.addEventListener("pointerdown", (e) => {
  if (e.button || S.busy || !M.shape || !M.field) return;
  const [x, y, s] = fieldAt(e), on = M.starts[M.start];
  if (on) {
    const [kx, ky] = knob(on);
    if (Math.hypot(kx - x, ky - y) * s < 14) M.drag = { on: "turn" };
  }
  if (!M.drag) {
    const hit = M.starts.findLastIndex((p) => Math.hypot(p.x - x, p.y - y) < Math.min(M.length, M.width) / 2);
    M.start = hit >= 0 ? hit : null;
    if (hit >= 0) M.drag = { on: "start", x: M.starts[hit].x - x, y: M.starts[hit].y - y };
  }
  if (M.drag) fieldView.setPointerCapture(e.pointerId); else draw();
  paintField();
});
fieldView.addEventListener("pointermove", (e) => {
  const d = M.drag, p = M.starts[M.start];
  if (!p || (d?.on !== "start" && d?.on !== "turn")) return;
  const [x, y] = fieldAt(e);
  if (d.on === "start") { p.x = snap(x + d.x); p.y = snap(y + d.y); limited(p); }
  else {
    const to = Math.atan2(y - p.y, x - p.x) * 180 / Math.PI, right = Math.round(to / 90) * 90;
    p.theta = (Math.abs(to - right) < 4 ? right : Math.round(to)) * Math.PI / 180;
  }
  d.moved = true;
  M.plan = null;
  paint();
});
// Drags a new robot onto the field. A click puts it in the middle.
function newStart(e) {
  if (S.busy || !M.field) return;
  const p = { x: M.field.size[0] / 4, y: 0, theta: Math.PI };
  let added = false;
  const add = () => { M.starts.push(p); M.start = M.starts.length - 1; M.plan = null; added = true; };
  const move = (e) => {
    const [x, y] = fieldAt(e), [L, W] = M.field.size;
    if (!added && (Math.abs(x) > L / 2 || Math.abs(y) > W / 2)) return;
    if (!added) add();
    p.x = snap(x); p.y = snap(y); limited(p); paint();
  };
  const up = () => {
    window.removeEventListener("pointermove", move); window.removeEventListener("pointerup", up); window.removeEventListener("pointercancel", up);
    if (added) { newStart.dropped = true; setTimeout(() => { newStart.dropped = false; }); changed(); draw(); }
  };
  if (e.type === "click") { if (!newStart.dropped) { add(); changed(); draw(); } return; }
  e.preventDefault();
  window.addEventListener("pointermove", move); window.addEventListener("pointerup", up); window.addEventListener("pointercancel", up);
}

// ---- the page
// A number that's shown in some unit. An empty one is null, if that means something.
function number(id, label, get, set, [size, unit, digits] = UNITS[M.unit], empty = null, after = changed) {
  const v = get();
  return el("label", { class: "number" }, `${label}, ${unit}`, el("input", {
    id: `m-${id}`, inputmode: "decimal", autocomplete: "off", value: v == null ? "" : +(v / size).toFixed(digits), placeholder: empty, disabled: !!S.busy,
    onchange: (e) => {
      const words = e.target.value.trim().replace(",", "."), n = Number(words);
      if (words === "" && empty) set(null);
      else if (words !== "" && Number.isFinite(n)) set(n * size);
      else { e.target.value = v == null ? "" : +(v / size).toFixed(digits); return; }
      after(); draw();
    } }));
}
const DEGREES = [1, "°", 1];
const of = (o, k) => [() => o[k], (v) => { o[k] = v; }];
const choice = (label, value, options, set) => el("label", { class: "number" }, label, el("select", { id: `m-${label}`, disabled: !!S.busy, onchange: (e) => { set(e.target.value); draw(); } },
  options.map(([v, name]) => el("option", { value: v, selected: v === value }, name))));

function progress() {
  const all = Math.floor((Date.now() - M.began) / 1000), time = `${Math.floor(all / 60)}:${String(all % 60).padStart(2, "0")}`;
  const { option = 0, options = 0, gap = null } = M.progress ?? {};
  const now = M.stopping ? "Finishing up" : !option ? "Working out what cameras see from everywhere"
    : `Set ${option} of ${options}: ${gap == null ? "looking for good mounts" : gap < 0.0005 ? "nearly proven to be the best" : `nothing can beat the best one yet by more than ${(gap * 100).toFixed(1)}%`}`;
  return `${now}. ${time}`;
}
const solve = () => task("mounts", async () => {
  const kept = M.mounts.filter((m) => m.locked);
  M.began = Date.now(); M.progress = null; M.stopping = false;
  // Only this line changes, so that the page stays still meanwhile
  const timer = setInterval(async () => {
    M.progress = await invoke("mounts_progress").catch(() => null);
    document.getElementById("m-progress")?.replaceChildren(progress());
  }, 500);
  try {
    M.options = await invoke("solve_mounts", { request: request(kept, Math.max(count(), kept.length)) });
  } finally { clearInterval(timer); }
  M.spot = 0;
  useOption(Math.max(0, M.options.findIndex((o) => o.favors === "both")));
});
function placeOne(mount) {
  M.mounts.push({ from_front: M.room, from_left: M.width / 2, up: (M.lowest + M.highest) / 2, roll: 0, pitch: 20, yaw: 0, ...mount, locked: false });
  M.spot = M.mounts.length - 1;
}

function robotPart() {
  if (!M.shape) {
    return [el("div", { class: "row choice" }, ["rectangle", "square", "circle"].map((k) => button(k[0].toUpperCase() + k.slice(1), () => { M.drawn = k; draw(); }, { "aria-pressed": String(M.drawn === k) })),
      button("Use typical 27 in", () => { M.shape = M.drawn; M.length = M.width = 0.6858; M.auto = false; changed(); draw(); })),
      p("soft", "Draw it roughly. You can type its exact size next.")];
  }
  const both = (v) => { M.length = M.width = v; M.auto = false; }, side = (k) => [() => M[k], (v) => { M[k] = v; M.auto = false; }];
  const sized = knowing("frame"), from = M.auto && sized, own = sized.length && M.known[sized[0]].frame;
  const differs = !M.auto && own && (M.shape === "circle" || Math.abs(M.length - own[0]) > 0.001 || Math.abs(M.width - own[1]) > 0.001);
  const size = M.shape === "circle" ? [number("radius", "Radius", () => M.length / 2, (v) => both(v * 2))]
    : M.shape === "square" ? [number("side", "Side", () => M.length, both)]
    : [number("length", "Length", ...side("length")), number("width", "Width", ...side("width"))];
  return [
    el("div", { class: "row numbers" }, size, number("height", "Robot's height", ...of(M, "height"))),
    from?.length ? p("dim small", `The size comes from ${names(from)}.`) : null,
    differs ? el("div", { class: "row" }, p("warn small", `${names(sized.slice(0, 1))} has ${show_length(own[0])} by ${show_length(own[1])}.`),
      button("Use that size", () => { M.auto = true; draw(); }, { disabled: !!S.busy })) : null,
    el("div", { class: "row numbers" }, number("lowest", "Lowest lens", ...of(M, "lowest")), number("highest", "Highest lens", ...of(M, "highest")), number("room", "Room at a lens", ...of(M, "room"))),
    p("dim small", "Heights are from the floor, when the robot drives. Lenses stay at least that room away from the frame's edge and from every area."),
    el("h3", { class: "plain" }, "Where cameras can't go"),
    M.areas.length ? null : p("soft", "Drag on the robot to draw an area, such as your intake."),
    M.areas.map((a, i) => el("div", { class: `area${i === M.area ? " on" : ""}`, onfocusin: () => { if (M.area !== i) { M.area = i; paintRobot(); } } },
      el("div", { class: "row" }, el("strong", {}, `Area ${i + 1}`), button("Remove", () => { M.areas.splice(i, 1); M.area = null; changed(); draw(); }, { "aria-label": `Remove area ${i + 1}`, disabled: !!S.busy })),
      el("div", { class: "row numbers" },
        number(`a${i}f`, "Behind front", ...of(a, "from_front")), number(`a${i}l`, "From left", ...of(a, "from_left")), number(`a${i}n`, "Length", ...of(a, "length")),
        number(`a${i}w`, "Width", ...of(a, "width")), number(`a${i}b`, "Bottom", ...of(a, "bottom")), number(`a${i}t`, "Top", ...of(a, "top"), UNITS[M.unit], "robot's top")))),
    S.confirm === "robot"
      ? el("div", { class: "row" }, button("Keep it", () => { S.confirm = null; draw(); }), button("Delete the robot and its areas", () => { S.confirm = null; M.shape = null; M.areas = []; M.area = null; M.mounts = []; M.auto = false; changed(); draw(); }))
      : el("div", { class: "row" }, button("Draw another robot…", () => { S.confirm = "robot"; draw(); }, { disabled: !!S.busy }))];
}

function startsPart() {
  if (!M.shape) return p("soft", "Draw your robot first.");
  if (!M.field) return p("soft", M.opening || M.listing || !M.fields ? "Getting the field…" : "Choose a field first.");
  return [
    el("div", { class: "row" }, el("button", { class: "grab", onpointerdown: newStart, onclick: newStart, disabled: !!S.busy }, "Drag your robot onto the field"),
      p("dim small", "Then drag it around, and turn it by its handle.")),
    fieldView,
    M.plan ? p("dim small", "Red spots are where some headings see no tag. The brighter the red, the more of them.") : null,
    M.starts.map((s, i) => {
      const w = walls(s), found = M.plan?.starts[i];
      return el("div", { class: `area${i === M.start ? " on" : ""}`, onfocusin: () => { if (M.start !== i) { M.start = i; paintField(); } } },
        el("div", { class: "row" }, el("strong", {}, `Start ${i + 1}`),
          el("span", { class: "soft small" }, `Frame to the ${w.end > 0 ? "blue" : "red"} wall ${show_length(w.toEnd)}, to the side ${show_length(w.toSide)}`),
          button("Remove", () => { M.starts.splice(i, 1); M.start = null; changed(); draw(); }, { "aria-label": `Remove start ${i + 1}`, disabled: !!S.busy })),
        el("div", { class: "row numbers" }, number(`s${i}x`, "X", () => s.x, (v) => { s.x = v; limited(s); }, UNITS.m), number(`s${i}y`, "Y", () => s.y, (v) => { s.y = v; limited(s); }, UNITS.m),
          number(`s${i}h`, "Heading", () => s.theta * 180 / Math.PI, (v) => { s.theta = turn(v * Math.PI / 180); }, DEGREES)),
        found ? p(found.dependable ? "good" : found.share > 0.5 ? "warn" : "bad", startSays(found)) : null);
    }),
    M.starts.length ? p("dim small", "X and Y are WPILib 2027's: from the center of the field to the center of the robot, with X toward the blue alliance.") : null];
}
const span = ([low, high], show) => show(low) === show(high) ? show(high) : `${show(low)} to ${show(high)}`;
const asLength = (m) => M.unit === "in" ? `${(m / 0.0254).toFixed(1)} in` : `${(m * 100).toFixed(0)} cm`;
const asAngle = (d) => `${d.toFixed(1)}°`;
const shareOf = (v) => `${v >= 0.9995 ? "100" : (Math.floor(v * 1000) / 10).toFixed(1)}%`;
function startSays(f) {
  const seen = [...new Set(f.tags.flat())].sort((a, b) => a - b);
  return `${f.dependable ? "Dependable" : f.share > 0 ? "Not dependable" : "Never sure of its pose"}: a camera sees two tags at once in ${shareOf(f.share)} of cases within the margin. ${f.position ? `Poses should be within ${span(f.position, asLength)} and ${span(f.heading, asAngle)}. ` : ""}${seen.length ? `Tags in view: ${seen.join(", ")}.` : "No tags in view."}`;
}

function camerasPart() {
  const own = knowing("lens"), [across, down] = lens().map((v) => v.toFixed(1).replace(".0", ""));
  const many = choice("How many", String(count()), [1, 2, 3, 4, 5, 6].map((n) => [String(n), String(n)]), (v) => { M.cameras = +v; keep(); });
  const other = (text, on) => button(text, () => { M.other = on; changed(); draw(); }, { disabled: !!S.busy });
  return [
    measured() ? [
      el("div", { class: "row numbers" }, many, el("p", {}, `${names(own)} ${own.length > 1 ? "see" : "sees"} ${across}° across, and ${down}° up and down.`), other("Plan for other cameras", true)),
      p("dim small", own.length > 1 ? "The narrowest of their lens calibrations, so that each camera can go anywhere." : "From its lens calibration."),
    ] : [
      el("div", { class: "row numbers" }, choice("Camera", M.camera, Object.entries(CAMERAS).map(([k, c]) => [k, c[0]]), (v) => { M.camera = v; changed(); }),
        M.camera === "custom" ? [number("fov", "Across", ...of(M, "horizontal"), DEGREES), number("vfov", "Up and down", ...of(M, "vertical"), DEGREES)] : null, many,
        own.length ? other(`Use ${names(own)}`, false) : null),
      M.camera === "custom" ? null : p("dim small", `Sees ${across}° across, and ${down}° up and down, as published by its maker.${S.devices.length && !own.length ? " Once you've calibrated a camera's lens, this uses that instead." : ""}`)],
    el("details", { open: M.margins, ontoggle: (e) => { M.margins = e.target.open; } }, el("summary", { id: "margins" }, "How far off things may be"),
      el("div", { class: "row numbers" }, number("position", "Robot's place", ...of(M, "position")), number("heading", "Its heading", ...of(M, "heading"), DEGREES), number("pitch", "Camera's pitch", ...of(M, "pitch"), DEGREES)),
      p("dim small", "The first two are for starts. The pitch counts everywhere."))];
}

function answerPart() {
  const going = S.busy === "mounts", ready = M.shape && M.field && !M.opening, kept = M.mounts.filter((m) => m.locked).length;
  const placed = knowing("mount");
  const run = [going ? null : el("div", { class: "row numbers" }, choice("Processor", M.cooler ? "cooler" : "all", [["cooler", "Cooler, uses 80%"], ["all", "Full speed"]], (v) => { M.cooler = v === "cooler"; keep(); }),
      el("label", { class: "check" }, el("input", { id: "m-prove", type: "checkbox", checked: M.prove, disabled: !!S.busy, onchange: (e) => { M.prove = e.target.checked; keep(); draw(); } }), "Prove that they're the best, which can take hours")),
    el("div", { class: "row" }, button(going ? "Looking for mounts…" : "Find mounts", solve, { class: "go", disabled: !!S.busy || !ready || kept >= count() && kept > 0 }),
    button("Place a camera yourself", () => { placeOne(); moved(); draw(); }, { disabled: !!S.busy || !ready || M.mounts.length >= 6 }),
    placed.length ? button("Try the mounts it has now", () => { M.mounts = []; placed.slice(0, 6).forEach((name) => placeOne(M.known[name].mount)); M.spot = 0; moved(); draw(); }, { disabled: !!S.busy || !ready, title: `From the settings of ${names(placed)}` }) : null),
    going ? [el("p", { class: "soft", id: "m-progress" }, progress()),
      el("div", { class: "row" }, button("Stop and use the best so far", () => { M.stopping = true; invoke("stop_mounts"); draw(); }, { disabled: M.stopping })),
      M.prove ? p("dim small", "It goes on until none of the other mounts it tries can be better. With three or more cameras, that can take minutes or hours.") : null] : !ready ? p("soft", "It needs a field and your robot.")
      : kept ? p("soft", kept >= count() ? "Every camera is kept where it is, so there's nothing to look for." : `Looks for ${count() - kept} more, next to the ${kept} you keep.`) : null];
  if (!M.mounts.length) return [run, ready && !M.starts.length ? p("soft", "Without starts, it only looks at the field as a whole.") : null];
  const m = M.mounts[M.spot] ?? M.mounts[M.spot = 0], i = M.spot;
  const at = (id, label, key, unit) => number(`c${id}`, label, ...of(m, key), unit, null, moved);
  const worst = (plan) => { const all = plan.starts.filter((s) => s.position); return all.length ? span([0, 1].map((k) => Math.max(...all.map((s) => s.position[k]))), asLength) : "–"; };
  const good = (plan) => plan.starts.length ? `${plan.starts.filter((s) => s.dependable).length} of ${plan.starts.length}` : "–";
  const rows = (M.options ?? []).map((o, n) => [FAVORS[o.favors], o, n]);
  if (M.option == null && M.plan) rows.push(["Yours", M.plan, null]);
  const gap = M.options?.[M.option]?.gap;
  return [run,
    rows.length ? el("div", { style: "overflow-x:auto" }, el("table", { class: "options" },
      el("thead", {}, el("tr", {}, ["", "Dependable starts", "Poses there within", "Sees a tag", "Sees two or more"].map((h) => el("th", {}, h)))),
      el("tbody", {}, rows.map(([name, plan, n]) => el("tr", {},
        el("td", {}, n == null ? el("strong", {}, name) : button(name, () => { useOption(n); draw(); }, { id: `option${n}`, "aria-pressed": String(M.option === n), disabled: !!S.busy })),
        [good(plan), worst(plan), shareOf(plan.coverage.one), shareOf(plan.coverage.two)].map((t) => el("td", {}, t))))))) : p("soft", "Working it out…"),
    p("dim small", "Estimates, which no robot has confirmed yet. They're for comparing options. The last two are shares of all places where the robot fits, at all headings. Other robots, game pieces, and parts of your robot that you didn't draw can still be in the way."),
    gap > 0.0005 ? p("dim small", `These are the best it found, which isn't proven. Others that it tries can't score more than ${Math.ceil(gap * 100)}% better.`) : null,
    el("div", { class: "row choice" }, M.mounts.map((c, n) => button(`Camera ${n + 1}${c.locked ? ", kept" : ""}`, () => { M.spot = n; draw(); }, { id: `spot${n}`, "aria-pressed": String(n === i), style: `border-left:4px solid ${SPOTS[n]}` }))),
    el("div", { class: "area on" },
      el("div", { class: "row" }, el("strong", {}, `Camera ${i + 1}, from the front left corner of the frame`), button("Remove", () => { M.mounts.splice(i, 1); M.spot = 0; moved(); draw(); }, { "aria-label": `Remove camera ${i + 1}`, disabled: !!S.busy })),
      el("div", { class: "row numbers" }, at("f", "Behind front", "from_front"), at("l", "From left", "from_left"), at("u", "Up from floor", "up"), at("r", "Roll", "roll", DEGREES), at("p", "Pitch up", "pitch", DEGREES), at("y", "Yaw", "yaw", DEGREES)),
      M.unit === "m" ? null : p("dim small", `In meters: ${m.from_front.toFixed(3)} behind the front, ${m.from_left.toFixed(3)} from the left, ${m.up.toFixed(3)} up.`),
      el("label", { class: "check" }, el("input", { id: "m-lock", type: "checkbox", checked: m.locked, disabled: !!S.busy, onchange: (e) => {
        // Those that stay are the first ones, like in what comes back
        m.locked = e.target.checked; M.mounts.sort((a, b) => b.locked - a.locked); M.spot = M.mounts.indexOf(m); M.options = null; M.option = null; keep(); draw(); } }), "Keep it here when finding mounts")),
    p("dim small", "Drag a camera to move it, and its handle to turn it. Yaw is counterclockwise from the robot's front. These have the same names on a camera's Camera mount page. Measure again once it's on the robot.")];
}

PAGES.mounts = () => {
  learn();
  requestAnimationFrame(paint);
  const listed = M.fields ?? [];
  const pick = el("select", { id: "m-field", disabled: M.opening || !!S.busy, onchange: (e) => e.target.value === "file" ? chooseField() : openField(listed.find((f) => f.file === e.target.value)) },
    M.field || listed.length ? null : el("option", { value: "", selected: true }, M.listing || !M.fields ? "Looking for fields…" : "No fields yet"),
    M.name ? el("option", { value: "mine", selected: true }, M.name) : null,
    listed.map((f) => el("option", { value: f.file, selected: f.file === M.which }, f.name)), el("option", { value: "file" }, "Choose a file…"));
  return [
    el("div", { class: "row numbers" }, el("label", { class: "number wide" }, "Field", pick), choice("Units", M.unit, [["in", "Inches"], ["cm", "Centimeters"], ["m", "Meters"]], (v) => { M.unit = v; keep(); }),
      M.opening ? p("soft", "Getting the field…") : null),
    M.offline ? p("warn small", `Only fields that are already on this computer are listed. ${M.offline}`) : null,
    el("div", { class: "split mounts" },
      el("section", {}, el("h2", {}, "Your robot"), robotView),
      el("section", {}, robotPart())),
    el("section", { class: "stack" }, el("h2", {}, "Where your autos start"), startsPart()),
    el("section", { class: "stack" }, el("h2", {}, "Your cameras"), camerasPart()),
    el("section", { class: "stack" }, el("h2", {}, "Mounts"), answerPart())];
};
