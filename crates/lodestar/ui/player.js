"use strict";
// Looks through a recording: the field, a timeline to scrub and zoom, and numbers for what shows.
// Uses what's in app.js and saved.js. The times here are in seconds since the start.

let V = null; // the open recording
const NARROWEST = 0.05;
const GUTTER = 118; // for the names of the timeline's rows
const ROW = 58;
const MARKS = 30;

const css = (name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
const COLOR = {};
for (const name of ["ground", "well", "raised", "line", "edge", "ink", "soft", "dim", "brand", "good", "warn", "bad"]) COLOR[name] = css(`--${name}`);
const MARK = { gap: "warn", jump: "bad", trouble: "bad", change: "soft", robot: "good" };

const limit = (v, low, high) => Math.min(high, Math.max(low, v));
const percent = (part, of) => !of ? "–" : part === of ? "100%" : `${Math.min(99.9, 100 * part / of).toFixed(1)}%`;
const inMs = (v) => v == null ? "–" : `${v.toFixed(2)} ms`;
const inM = (v) => v == null ? "–" : v < 1 ? `${(v * 100).toFixed(1)} cm` : `${v.toFixed(2)} m`;
const degrees = (rad) => `${(rad * 180 / Math.PI).toFixed(1)}°`;
function clock(s, digits = 2) {
  const step = 10 ** digits;
  s = Math.floor(s * step + 1e-6) / step;
  const h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60, rest = (s % 60).toFixed(digits).padStart(digits ? digits + 3 : 2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${rest}` : `${m}:${rest}`;
}

const openRecording = (name, r) => task("open", async (page) => {
  K.getting = r;
  K.opening = true;
  K.bytes = 0;
  closeRecording(true);
  const watch = setInterval(async () => {
    K.bytes = await invoke("downloaded");
    if (S.page === page) draw();
  }, 500);
  try {
    draw();
    const about = await invoke("open_recording", { name, id: r.id });
    if (S.who === name) V = viewer("recordings", name, r, about);
    else await invoke("close_recording");
  } finally {
    clearInterval(watch);
    K.getting = null;
    K.opening = false;
  }
});

// Opening another one closes it in Rust too
function closeRecording(replaced = false) {
  if (!V) return;
  V.gone = true;
  V.playing = false;
  if (V.picture?.url) URL.revokeObjectURL(V.picture.url);
  V = null;
  if (!replaced) invoke("close_recording");
}

function viewer(page, name, r, about) {
  const v = {
    page, name, r, about, t: 0, from: 0, to: Math.max(about.seconds, NARROWEST), speed: 1, playing: false,
    now: null, part: null, hover: null, picture: null, gone: false,
    field: el("canvas", { class: "field", role: "img", "aria-label": "The field from above, with where the camera put the robot" }),
    line: el("canvas", { class: "timeline", id: "timeline", tabindex: "0", role: "slider", "aria-label": "Time in the recording", "aria-valuemin": 0, "aria-valuemax": about.seconds }),
    facts: el("div", { class: "facts" }),
    numbers: el("section", {}),
    time: el("strong", { class: "clock" }),
    tip: el("p", { class: "tip small", hidden: true }),
    shot: el("div", { class: "shot" }),
  };
  v.play = button("Play", () => play(v), { id: "play", class: "go" });
  v.root = layout(v);
  listen(v);
  new ResizeObserver(() => { if (!v.gone) { drawField(v); range(v); } }).observe(v.root);
  seek(v, 0);
  return v;
}

function layout(v) {
  const { about } = v;
  const zoom = (from, to) => () => look_at(v, from, to);
  const speed = el("select", { "aria-label": "Speed", onchange: (e) => { v.speed = +e.target.value; } },
    [[0.02, "1/50 speed"], [0.1, "1/10 speed"], [0.5, "Half speed"], [1, "Normal speed"], [4, "4x speed"], [20, "20x speed"], [100, "100x speed"]]
      .map(([value, text]) => el("option", { value, selected: value === 1 }, text)));
  const pictures = about.pictures.length > 0;
  return el("div", { class: "viewer" },
    el("div", { class: "row" },
      button("All recordings", () => { closeRecording(); if (v.page === "file") readKept(); draw(); }),
      el("div", { class: "cell" }, el("h2", {}, started(v.r.id)), p("soft small", [!v.name && about.camera, lasted(about.seconds), about.bench && "bench mode", about.version && `Lodestone ${about.version}`].filter(Boolean).join(", "))),
      v.name ? button("Download", () => download(v.name, v.r)) : null),
    about.bench ? p("dim small", "In bench mode, poses are measured from the tag, which is drawn in the middle of the field.") : null,
    about.no_layout != null ? p("warn small", `The tags can't be drawn, because the field layout ${about.no_layout || "it used"} wasn't found.`) : null,
    el("div", { class: "stage" }, el("div", { class: "scene" }, v.field, v.shot), v.facts),
    el("div", { class: "row tools" }, v.play,
      button("Back a frame", () => step(v, -1)), button("Forward a frame", () => step(v, 1)), speed, v.time,
      pictures ? el("div", { class: "row choice" }, button("Previous picture", () => picture(v, -1)), button("Next picture", () => picture(v, 1))) : null),
    el("div", { class: "row tools" },
      button("Whole run", zoom(0, about.seconds)),
      about.matches.map((m) => button(m.name, zoom(m.from, m.to))),
      button("Zoom in", () => zoomBy(v, 0.4)), button("Zoom out", () => zoomBy(v, 2.5)),
      p("dim small", "Drag to move through it. Scroll to zoom, or Shift and scroll to move along.")),
    el("div", { class: "over" }, v.line, v.tip),
    el("div", { class: "split" },
      el("section", {}, el("h2", {}, "Worth a look"),
        about.moments.length ? el("div", { class: "moments" }, about.moments.map((m) => el("button", { onclick: () => moment(v, m) },
          el("span", { class: "dim" }, clock(m.t, 1)), el("span", { class: `dot ${MARK[m.kind]}` }), el("span", {}, m.text))))
          : p("soft", "Nothing stood out.")),
      v.numbers));
}

// ---- where it's looking
function look_at(v, from, to) {
  const all = Math.max(v.about.seconds, NARROWEST);
  const wide = limit(to - from, NARROWEST, all);
  v.from = limit(from, 0, all - wide);
  v.to = v.from + wide;
  range(v);
}
function zoomBy(v, by, at = v.t) {
  if (at < v.from || at > v.to) at = (v.from + v.to) / 2;
  look_at(v, at - (at - v.from) * by, at + (v.to - at) * by);
}
function moment(v, m) {
  stop_playing(v);
  // With some of what came before and after
  const wide = m.seconds == null ? 2 : m.seconds * 0.6 + 0.5;
  look_at(v, m.t - wide, m.t + (m.seconds || 0) + wide);
  seek(v, m.t);
}

// Asks for the newest thing that's wanted, one at a time.
async function latest(v, what, ask, done) {
  const line = (v.asking ??= {});
  if (line[what]) { line[what].next = [ask, done]; return; }
  line[what] = {};
  try {
    const got = await ask();
    if (!v.gone) done(got);
  } catch (e) {
    if (!v.gone) { S.message[v.page] = ["bad", String(e)]; v.playing = false; if (S.page === v.page) draw(); }
  }
  const { next } = line[what];
  line[what] = null;
  if (next && !v.gone) latest(v, what, ...next);
}
function range(v) {
  drawLine(v);
  const wide = Math.floor(v.line.clientWidth - GUTTER);
  if (wide < 10) return;
  latest(v, "part", () => {
    v.asked = [v.from, v.to];
    return invoke("recording_part", { from: v.from, to: v.to, slices: Math.floor((v.line.clientWidth - GUTTER) / 2) });
  }, (part) => { v.part = { ...part, from: v.asked[0], to: v.asked[1] }; drawLine(v); drawNumbers(v); drawField(v); });
}
function show(v, by = 0) {
  latest(v, "now", () => invoke("recording_now", { t: v.t, step: by }), (now) => {
    v.now = now;
    if (!v.playing && !v.dragging) v.t = now.t;
    if (v.picture && Math.abs(v.picture.t - v.t) > 0.05) { v.picture = null; drawPicture(v); }
    drawField(v); drawFacts(v); drawLine(v);
  });
}
function seek(v, t) {
  v.t = limit(t, 0, v.about.seconds);
  show(v);
}
function step(v, by) {
  stop_playing(v);
  show(v, by);
}
function stop_playing(v) {
  v.playing = false;
  v.play.textContent = "Play";
}
function play(v) {
  if (v.playing) { stop_playing(v); show(v); return; }
  if (v.t >= v.about.seconds - 0.01) v.t = 0;
  v.playing = true;
  v.play.textContent = "Pause";
  let last = performance.now();
  const next = (time) => {
    if (!v.playing || v.gone) return;
    if (S.page !== v.page) { stop_playing(v); return; }
    v.t += Math.min(0.25, (time - last) / 1000) * v.speed;
    last = time;
    if (v.t >= v.about.seconds) { v.t = v.about.seconds; stop_playing(v); }
    if (v.t > v.to || v.t < v.from) look_at(v, v.t, v.t + v.to - v.from);
    show(v);
    if (v.playing) requestAnimationFrame(next);
  };
  requestAnimationFrame(next);
}

async function picture(v, way) {
  const all = v.about.pictures;
  const next = way > 0 ? all.find((x) => x.t > v.t + 0.02) : all.findLast((x) => x.t < v.t - 0.02);
  stop_playing(v);
  if (!next) { v.picture = { t: v.t, none: way > 0 ? "There are no later pictures." : "There are no earlier pictures." }; drawPicture(v); return; }
  if (v.picture?.url) URL.revokeObjectURL(v.picture.url);
  const mine = v.picture = { t: next.t };
  if (next.t < v.from || next.t > v.to) { const half = (v.to - v.from) / 2; look_at(v, next.t - half, next.t + half); }
  drawPicture(v);
  seek(v, next.t);
  try {
    const data = await invoke("recording_picture", { file: next.file });
    if (v.gone || v.picture !== mine) return;
    mine.url = URL.createObjectURL(new Blob([data], { type: "image/png" }));
  } catch (e) { mine.none = String(e); }
  if (v.picture === mine) drawPicture(v);
}
function drawPicture(v) {
  const shot = v.picture;
  // It takes the field's place, so that nothing else moves
  if (shot && !v.field.hidden) { v.shot.style.height = `${v.field.clientHeight}px`; v.field.hidden = true; }
  else if (!shot) { v.shot.style.height = ""; v.field.hidden = false; }
  v.shot.replaceChildren(...!shot ? [] : [shot.none ? p("soft", shot.none) : shot.url
    ? el("figure", {}, el("img", { src: shot.url, alt: "What the camera saw" }), el("figcaption", { class: "dim small" }, `What the camera saw at ${clock(shot.t, 1)}`))
    : p("dim", "Getting the picture…")]);
}

// ---- drawing
function canvas(c, high) {
  const wide = c.clientWidth, scale = window.devicePixelRatio || 1;
  if (!wide) return null;
  if (c.width !== Math.round(wide * scale) || c.height !== Math.round(high * scale)) {
    c.width = Math.round(wide * scale); c.height = Math.round(high * scale); c.style.height = `${high}px`;
  }
  const g = c.getContext("2d");
  g.setTransform(scale, 0, 0, scale, 0, 0);
  g.clearRect(0, 0, wide, high);
  return g;
}

function drawField(v) {
  const { about, now } = v;
  const [L, W] = about.field;
  // In bench mode, only what's near the tag
  const box = about.bench ? { x: 2, y: 0, L: 6.4, W: 3.6 } : { x: 0, y: 0, L: L + 0.4, W: W + 0.4 };
  const wide = v.field.clientWidth;
  const g = canvas(v.field, Math.round(wide * box.W / box.L));
  if (!g) return;
  const s = wide / box.L;
  // The blue alliance is on the left, like on the camera's own page
  const X = (x) => (box.x + box.L / 2 - x) * s, Y = (y) => (box.W / 2 - box.y + y) * s;
  const line = (points, color, width = 1, dash = []) => {
    g.strokeStyle = color; g.lineWidth = width; g.setLineDash(dash); g.beginPath();
    let on = false;
    for (const q of points) { if (!q) { on = false; continue; } if (on) g.lineTo(X(q[0]), Y(q[1])); else g.moveTo(X(q[0]), Y(q[1])); on = true; }
    g.stroke(); g.setLineDash([]);
  };
  g.fillStyle = COLOR.well; g.fillRect(X(L / 2), Y(-W / 2), L * s, W * s);
  for (let x = -Math.floor(L / 2); x <= L / 2; x++) line([[x, -W / 2], [x, W / 2]], "#1c2025");
  for (let y = -Math.floor(W / 2); y <= W / 2; y++) line([[-L / 2, y], [L / 2, y]], "#1c2025");
  if (!about.bench) {
    g.fillStyle = "rgba(90,120,170,.16)"; g.fillRect(X(L / 2), Y(-W / 2), 0.6 * s, W * s);
    g.fillStyle = "rgba(170,90,80,.16)"; g.fillRect(X(-L / 2 + 0.6), Y(-W / 2), 0.6 * s, W * s);
    line([[0, -W / 2], [0, W / 2]], COLOR.line, 1, [4, 4]);
  }
  line([[-L / 2, -W / 2], [L / 2, -W / 2], [L / 2, W / 2], [-L / 2, W / 2], [-L / 2, -W / 2]], COLOR.line);
  // All of what the timeline shows, then the last few seconds
  if (v.part) line(v.part.path, "rgba(201,185,159,.22)", 1.5);
  if (now) { line(now.robot_trail, "rgba(143,176,150,.55)", 1.5); line(now.trail, "rgba(201,185,159,.8)", 2); }
  const seen = new Set(now?.tags);
  const tags = about.bench ? about.tags.filter((t) => seen.has(t.id)) : about.tags;
  g.font = "12px Inter"; g.textAlign = "center"; g.textBaseline = "middle";
  for (const t of tags) {
    const c = Math.cos(t.yaw), n = Math.sin(t.yaw), on = seen.has(t.id);
    if (on && now.pose) line([now.pose, [t.x, t.y]], "rgba(201,185,159,.5)", 1, [3, 3]);
    line([[t.x - n * 0.14, t.y + c * 0.14], [t.x + n * 0.14, t.y - c * 0.14]], on ? COLOR.good : "#616972", on ? 4 : 2);
    if (on) { g.fillStyle = COLOR.good; g.fillText(t.id, X(t.x - c * 0.3), Y(t.y - n * 0.3)); }
  }
  const robot = ([x, y, a], color, fill) => {
    const c = Math.cos(a), n = Math.sin(a), h = 0.38, at = (f, l) => [x + c * f - n * l, y + n * f + c * l];
    const all = [at(h, h), at(h, -h), at(-h, -h), at(-h, h), at(h, h)];
    if (fill) { g.fillStyle = fill; g.beginPath(); all.forEach((q) => g.lineTo(X(q[0]), Y(q[1]))); g.fill(); }
    line(all, color, 2, fill ? [] : [5, 3]);
    line([[x, y], at(h, 0)], color, 2);
  };
  if (now?.robot) robot(now.robot, COLOR.good);
  if (now?.pose) robot(now.pose, COLOR.brand, "rgba(201,185,159,.2)");
}

function drawFacts(v) {
  const { now, about } = v;
  v.time.textContent = `${clock(v.t, 3)} of ${clock(about.seconds, 0)}`;
  v.line.setAttribute("aria-valuenow", v.t.toFixed(3));
  v.line.setAttribute("aria-valuetext", `${clock(v.t, 1)}, ${now.published ? "has a pose" : now.why}`);
  const fact = (name, value, cls) => el("div", {}, el("span", { class: "soft" }, name), el("span", { class: cls }, value));
  const place = (q) => q ? `${q[0].toFixed(2)}, ${q[1].toFixed(2)} m, ${degrees(q[2])}` : "–";
  const mode = { auto: "Autonomous", teleop: "Teleop", test: "Test", estop: "Emergency stop" }[now.mode] || "Disabled";
  v.facts.replaceChildren(...[
    p(now.published ? "good" : "warn", now.published ? "Pose found" : now.why),
    fact("Tags in view", now.tags.join(", ") || "None"),
    fact("Tag search", now.state),
    fact("Camera's pose", place(now.pose), "brand-ink"),
    about.has_robot ? fact("Robot's own pose", place(now.robot), "good") : null,
    about.has_robot ? fact("Difference", now.off_m == null ? "–" : `${inM(now.off_m)}, ${degrees(Math.abs(now.turned))}`) : null,
    fact("Stated uncertainty", now.published ? inM(now.std_m) : "–"),
    fact("Tag distance", now.published && now.distance_m != null ? `${now.distance_m.toFixed(2)} m` : "–"),
    fact("Work on this frame", inMs(now.work_ms)),
    fact("Picture to robot", inMs(now.latency_ms)),
    fact("Camera temperature", now.temperature == null ? "–" : `${now.temperature.toFixed(0)} °C`),
    about.has_robot ? fact("Robot", now.in_match ? `${mode}, ${now.in_match}` : mode) : null].filter(Boolean));
}

const rowsOf = (v) => [
  { name: "Tag and pose", unit: "100%" },
  { name: "Most work", unit: "ms", of: "work", mark: v.about.period_ms },
  ...v.about.has_robot ? [{ name: "Off from robot", unit: "m", of: "off" }] : [],
];
function drawLine(v) {
  const rows = rowsOf(v), high = MARKS + rows.length * ROW + 24;
  const g = canvas(v.line, high);
  if (!g) return;
  const wide = v.line.clientWidth - GUTTER, { from, to, part, about } = v;
  const X = (t) => GUTTER + (t - from) / (to - from) * wide;
  const bar = (x, y, w, h, color) => { g.fillStyle = color; g.fillRect(x, y, w, h); };
  g.font = "12px Inter"; g.textBaseline = "middle"; g.textAlign = "left";
  g.fillStyle = COLOR.soft; g.fillText("Worth a look", 0, MARKS / 2);
  g.save(); g.beginPath(); g.rect(GUTTER, 0, wide, high); g.clip();
  for (const m of about.matches) {
    bar(X(m.from), 0, X(m.to) - X(m.from), high - 24, "rgba(143,176,150,.08)");
  }
  for (const m of about.moments) {
    if (m.seconds != null) bar(X(m.t), 9, Math.max(3, m.seconds / (to - from) * wide), 12, COLOR.warn);
    else bar(X(m.t) - 1.5, 5, 3, 20, COLOR[MARK[m.kind]]);
  }
  for (const q of about.pictures) bar(X(q.t) - 1.5, MARKS - 4, 3, 3, COLOR.dim);
  g.restore();
  const step = part && (part.to - part.from) / part.frames.length;
  const span = step && step / (to - from) * wide;
  rows.forEach((row, i) => {
    const bottom = MARKS + (i + 1) * ROW, tall = ROW - 12;
    bar(GUTTER, bottom, wide, 1, COLOR.line);
    const most = row.of && part ? part[row.of].reduce((a, b) => Math.max(a, b ?? 0), 0) : 0;
    const top = row.of ? Math.max(most * 1.1, row.mark && most > row.mark * 0.5 ? row.mark * 1.1 : 0, 1e-3) : 1;
    g.fillStyle = COLOR.soft; g.fillText(row.name, 0, bottom - tall / 2 - 8);
    g.fillStyle = COLOR.dim; g.fillText(row.of ? `up to ${most.toFixed(2)} ${row.unit}` : "of frames", 0, bottom - tall / 2 + 9);
    if (!part) return;
    g.save(); g.beginPath(); g.rect(GUTTER, bottom - tall - 2, wide, tall + 2); g.clip();
    part.frames.forEach((n, j) => {
      const x = X(part.from + j * step), w = Math.max(1, span + 0.3);
      if (row.of) {
        const value = part[row.of][j];
        if (value != null) bar(x, bottom - value / top * tall, w, value / top * tall, row.mark && value > row.mark ? COLOR.warn : "#7f8993");
      } else if (n) {
        bar(x, bottom - part.with_tag[j] / n * tall, w, part.with_tag[j] / n * tall, "#5d5038");
        bar(x, bottom - part.with_pose[j] / n * tall, w, part.with_pose[j] / n * tall, COLOR.brand);
      }
    });
    if (row.mark && row.mark < top) {
      g.strokeStyle = COLOR.dim; g.setLineDash([4, 4]); g.beginPath();
      const y = bottom - row.mark / top * tall; g.moveTo(GUTTER, y); g.lineTo(GUTTER + wide, y); g.stroke(); g.setLineDash([]);
    }
    g.restore();
  });
  // Times, at round steps
  const rough = (to - from) / (wide / 90);
  const every = [0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 1800, 3600, 7200].find((s) => s >= rough) || 14400;
  g.fillStyle = COLOR.dim; g.textAlign = "center";
  for (let n = Math.ceil(from / every); n * every <= to; n++) {
    const x = X(n * every);
    if (x > GUTTER + 16 && x < GUTTER + wide - 20) g.fillText(clock(n * every, every < 0.1 ? 2 : every < 1 ? 1 : 0), x, high - 9);
  }
  if (v.hover != null) bar(X(v.hover), 0, 1, high - 24, COLOR.edge);
  if (v.t >= from && v.t <= to) { bar(X(v.t) - 1, 0, 2, high - 20, COLOR.ink); g.fillStyle = COLOR.ink; g.beginPath(); g.arc(X(v.t), high - 20, 4, 0, 7); g.fill(); }
}

function drawNumbers(v) {
  const n = v.part.numbers;
  const both = (pair, how) => pair ? `${how(pair[0])}, 1 in 100 above ${how(pair[1])}` : "–";
  const all = v.to - v.from >= v.about.seconds - 1e-6;
  const fact = (name, value) => value == null ? null : el("div", {}, el("span", { class: "soft" }, name), el("span", {}, value));
  const list = (items, how) => items.slice(0, 8).map(how).join(", ");
  v.numbers.replaceChildren(
    el("h2", {}, all ? "The whole run" : `From ${clock(v.from, 1)} to ${clock(v.to, 1)}`),
    el("div", { class: "facts plain" }, [
      fact("Frames with a pose", `${percent(n.with_pose, n.frames)} of ${n.frames.toLocaleString()}`),
      fact("Frames with a tag", percent(n.with_tag, n.frames)),
      fact("Longest without a pose", n.longest_gap_s < 1 ? `${Math.round(n.longest_gap_s * 1000)} ms` : n.longest_gap_s < 10 ? `${n.longest_gap_s.toFixed(1)} s` : lasted(n.longest_gap_s)),
      n.reasons.length ? fact("Tag but no pose", list(n.reasons, ([why, count]) => `${why.toLowerCase()} (${percent(count, n.frames)})`)) : null,
      fact("Frames per second", n.fps == null ? "–" : `${n.fps.toFixed(1)}, ${n.skipped.toLocaleString()} dropped`),
      fact("Work on a frame", both(n.work_ms, inMs)),
      n.latency_ms && fact("Picture to robot", both(n.latency_ms, inMs)),
      n.std_m && fact("Stated uncertainty", both(n.std_m, inM)),
      n.off_m && fact("Off from the robot's pose", both(n.off_m, inM)),
      fact("Hottest", n.hottest == null ? "–" : `${n.hottest.toFixed(0)} °C`),
      n.tags.length ? fact("Tags seen", list(n.tags, ([id, count]) => `${id} (${percent(count, n.frames)})`)) : null]));
}

// ---- the timeline under a mouse, a finger or the keyboard
function listen(v) {
  const at = (e) => {
    const x = e.clientX - v.line.getBoundingClientRect().left - GUTTER;
    return v.from + limit(x / (v.line.clientWidth - GUTTER), 0, 1) * (v.to - v.from);
  };
  v.line.addEventListener("pointerdown", (e) => { v.line.setPointerCapture(e.pointerId); stop_playing(v); v.dragging = true; seek(v, at(e)); });
  v.line.addEventListener("pointermove", (e) => {
    v.hover = at(e);
    if (v.dragging) seek(v, v.hover);
    else drawLine(v);
    const part = v.part, i = part && Math.floor((v.hover - part.from) / (part.to - part.from) * part.frames.length);
    const frames = part?.frames[i];
    const near = v.about.moments.find((m) => v.hover >= m.t - (v.to - v.from) / 200 && v.hover <= m.t + (m.seconds || 0) + (v.to - v.from) / 200);
    v.tip.hidden = false;
    v.tip.textContent = [clock(v.hover, v.to - v.from < 20 ? 3 : 1), frames ? `${percent(part.with_pose[i], frames)} with a pose` : null,
      frames && part.off[i] != null ? `up to ${inM(part.off[i])} off` : null,
      v.about.matches.find((m) => v.hover >= m.from && v.hover <= m.to)?.name, near?.text].filter(Boolean).join(" · ");
    const x = e.clientX - v.line.getBoundingClientRect().left, right = x > v.line.clientWidth * 0.6;
    v.tip.style.left = right ? "auto" : `${x + 12}px`;
    v.tip.style.right = right ? `${v.line.clientWidth - x + 12}px` : "auto";
  });
  const up = () => { v.dragging = false; };
  v.line.addEventListener("pointerup", up);
  v.line.addEventListener("pointercancel", up);
  v.line.addEventListener("pointerleave", () => { v.hover = null; v.tip.hidden = true; drawLine(v); });
  v.line.addEventListener("wheel", (e) => {
    e.preventDefault();
    const along = e.shiftKey ? e.deltaY || e.deltaX : e.deltaX;
    if (e.shiftKey || Math.abs(e.deltaX) > Math.abs(e.deltaY)) { const by = Math.sign(along) * (v.to - v.from) * 0.1; look_at(v, v.from + by, v.to + by); }
    else zoomBy(v, e.deltaY > 0 ? 1.25 : 0.8, at(e));
  }, { passive: false });
  v.line.addEventListener("keydown", (e) => {
    const way = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
    if (way && e.shiftKey) { stop_playing(v); seek(v, v.t + way); }
    else if (way) step(v, way);
    else if (e.key === " ") play(v);
    else if (e.key === "Home") seek(v, 0);
    else if (e.key === "End") seek(v, v.about.seconds);
    else if (e.key === "+" || e.key === "=") zoomBy(v, 0.4);
    else if (e.key === "-") zoomBy(v, 2.5);
    else return;
    e.preventDefault();
  });
}
