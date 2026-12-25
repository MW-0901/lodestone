// 3D pose view: the field, every tag, and a standard FRC robot (frame, bumpers,
// camera and its field of view) drawn where Lodestone thinks it is, next to the
// robot's own fused pose. Meant for cross-checking against the real robot.
//
// Libraries (vendored in web/vendor, no internet needed): three.js and
// yomotsu/camera-controls. World axes are WPILib field axes: +X down the field
// from the blue wall, +Y left, +Z up, meters.
//
// Laptop controls (no mouse needed):
//   two-finger scroll        orbit           pinch            zoom
//   shift + two-finger       pan             click-drag       orbit (right-drag: pan)
//   arrows / WASD            orbit           shift + arrows   pan
//   Q / E  or  - / =         zoom            1-4              views
//   F follow robot   Z set zero   X clear zero   R smoothing   H help
import * as THREE from "./vendor/three.module.min.js";
import CameraControls from "./vendor/camera-controls.module.min.js";

CameraControls.install({ THREE });
THREE.Object3D.DEFAULT_UP.set(0, 0, 1);

const C = {
  bg: 0x101215, floor: 0x15181c, grid: 0x23282e, border: 0x4a5058,
  blue: 0x3d6fd1, red: 0xc8483f,
  lode: 0x9e8d74, lodeFront: 0xe6dccb, lodeBack: 0x5d5446,
  fused: 0x7fa37a, zero: 0x8a9099, tagBack: 0x2a2e33,
};
const IN = 0.0254;

let root, renderer, scene, camera, controls, clock, raf = 0, visible = false;
let field = null, world = null, lodeBot = null, fusedBot = null, zeroBot = null;
let lastStatus = null, zero = null;
// mode: "free" | "follow" (target tracks the robot) | "chase" (camera behind it) | "camera"
let mode = "free";
const held = new Set();
// Display smoothing: poses arrive at ~10 Hz, the view draws at 60. Ease the drawn
// robot meshes toward the latest pose so they glide instead of stepping. Only the
// meshes are smoothed: the HUD numbers, zero, follow/chase and the through-camera
// view all use the raw pose, so the drawn robots trail them by ~tau while moving.
// R toggles it to see the raw jitter.
let smooth = true;
const SMOOTH_TAU = 0.07;           // s; settling lag is ~tau + half the ~0.1 s update period
const SNAP_M = 1.0;                // position jumps bigger than this (re-localizing) snap
const SNAP_RAD = 0.5;              // heading jumps bigger than this (~30°, e.g. a flip) snap
const shown = { lode: null, fused: null };
function ease(cur, t, dt) {
  if (!smooth || !cur || Math.hypot(t.x - cur.x, t.y - cur.y) > SNAP_M ||
      Math.abs(wrap(t.theta - cur.theta)) > SNAP_RAD) return { x: t.x, y: t.y, theta: t.theta };
  const a = 1 - Math.exp(-dt / SMOOTH_TAU);
  return { x: cur.x + (t.x - cur.x) * a, y: cur.y + (t.y - cur.y) * a,
           theta: wrap(cur.theta + wrap(t.theta - cur.theta) * a) };
}

// ------------------------------------------------------------------ helpers
function textTexture(lines, { fg = "#e8e4dc", bg = null, w = 512, h = 128, font = 64, border = null } = {}) {
  const c = document.createElement("canvas");
  c.width = w; c.height = h;
  const g = c.getContext("2d");
  if (bg) { g.fillStyle = bg; g.fillRect(0, 0, w, h); }
  if (border) { g.strokeStyle = border; g.lineWidth = 6; g.strokeRect(3, 3, w - 6, h - 6); }
  g.fillStyle = fg;
  g.textAlign = "center"; g.textBaseline = "middle";
  g.font = `600 ${font}px "JetBrains Mono", ui-monospace, monospace`;
  const ls = Array.isArray(lines) ? lines : [lines];
  ls.forEach((l, i) => g.fillText(l, w / 2, h / 2 + (i - (ls.length - 1) / 2) * font * 1.1));
  const t = new THREE.CanvasTexture(c);
  t.colorSpace = THREE.SRGBColorSpace;
  t.anisotropy = 4;
  return t;
}

// Text label with a constant on-screen size (px tall), drawn over the scene
const labels = [];
function label(text, color = "#c9c4ba", px = 12) {
  const font = 64;
  const m = document.createElement("canvas").getContext("2d");
  m.font = `600 ${font}px "JetBrains Mono", ui-monospace, monospace`;
  const w = Math.ceil(m.measureText(text).width + 24), h = 96;
  const t = textTexture(text, { fg: color, w, h, font });
  const s = new THREE.Sprite(new THREE.SpriteMaterial({ map: t, depthTest: false, transparent: true,
    sizeAttenuation: false }));
  s.renderOrder = 10;
  s.userData.labelPx = px;
  s.userData.aspect = w / h;
  labels.push(s);
  scaleLabel(s);
  return s;
}
function scaleLabel(s) {
  // Without size attenuation a sprite's scale is in view units at distance 1
  const hpx = (root && root.clientHeight) || 800;
  const k = 2 * Math.tan((camera ? camera.fov : 50) * Math.PI / 360) / hpx;
  const y = s.userData.labelPx * k;
  s.scale.set(y * s.userData.aspect, y, 1);
}

// Plane whose texture's right/up/normal map to the given world axes.
function orientedPlane(w, h, right, up, normal, material) {
  const g = new THREE.PlaneGeometry(w, h);
  g.applyMatrix4(new THREE.Matrix4().makeBasis(right, up, normal));
  return new THREE.Mesh(g, material);
}

function box(sx, sy, sz, color, opts = {}) {
  const m = new THREE.Mesh(new THREE.BoxGeometry(sx, sy, sz),
    new THREE.MeshStandardMaterial({ color, roughness: 0.8, metalness: 0.05, ...opts }));
  return m;
}

function edges(mesh, color, opacity = 1) {
  const l = new THREE.LineSegments(new THREE.EdgesGeometry(mesh.geometry),
    new THREE.LineBasicMaterial({ color, transparent: opacity < 1, opacity }));
  l.position.copy(mesh.position);
  return l;
}

function arrowShape(len, wid) {
  // Points along +X, centered on the origin
  const s = new THREE.Shape();
  const sh = wid * 0.32, head = len * 0.42;
  s.moveTo(-len / 2, -sh); s.lineTo(len / 2 - head, -sh); s.lineTo(len / 2 - head, -wid / 2);
  s.lineTo(len / 2, 0); s.lineTo(len / 2 - head, wid / 2); s.lineTo(len / 2 - head, sh);
  s.lineTo(-len / 2, sh); s.closePath();
  return new THREE.ShapeGeometry(s);
}

const V = (x, y, z) => new THREE.Vector3(x, y, z);

// ------------------------------------------------------------------ field
function buildField(f) {
  const g = new THREE.Group();
  const L = f.length, W = f.width;
  const floor = new THREE.Mesh(new THREE.PlaneGeometry(L, W),
    new THREE.MeshStandardMaterial({ color: C.floor, roughness: 1 }));
  floor.position.set(L / 2, W / 2, 0);
  g.add(floor);
  // 1 m grid
  const pts = [];
  for (let x = 0; x <= L + 1e-6; x += 1) pts.push(V(x, 0, 0.001), V(x, W, 0.001));
  for (let y = 0; y <= W + 1e-6; y += 1) pts.push(V(0, y, 0.001), V(L, y, 0.001));
  g.add(new THREE.LineSegments(new THREE.BufferGeometry().setFromPoints(pts),
    new THREE.LineBasicMaterial({ color: C.grid })));
  const border = [V(0, 0, 0.002), V(L, 0, 0.002), V(L, W, 0.002), V(0, W, 0.002), V(0, 0, 0.002)];
  g.add(new THREE.Line(new THREE.BufferGeometry().setFromPoints(border),
    new THREE.LineBasicMaterial({ color: C.border })));
  // Alliance walls (low, translucent, so they don't block the view)
  for (const [x, col, name] of [[-0.05, C.blue, "BLUE"], [L + 0.05, C.red, "RED"]]) {
    const w = box(0.1, W, 0.5, col, { transparent: true, opacity: 0.35 });
    w.position.set(x, W / 2, 0.25);
    g.add(w);
    const l = label(`${name} ALLIANCE WALL`, col === C.blue ? "#6f97e6" : "#e0756c", 14);
    l.position.set(x, W / 2, 0.85);
    g.add(l);
  }
  // Origin axes
  const ax = new THREE.AxesHelper(1.0);
  ax.position.set(0, 0, 0.003);
  g.add(ax);
  const ol = label("origin · +X red · +Y green", "#8a9099", 11);
  ol.position.set(0.9, -0.35, 0.05);
  g.add(ol);

  // Tags
  const size = f.tag_size || 0.1651;
  const outer = size * 10 / 8;             // with the white quiet zone
  const backMat = new THREE.MeshStandardMaterial({ color: C.tagBack, roughness: 0.9 });
  for (const t of f.tags) {
    const m = new THREE.Matrix4().set(...t.m);     // row-major 4x4, field <- tag
    const grp = new THREE.Group();
    grp.matrixAutoUpdate = false;
    grp.matrix.copy(m);
    const c = document.createElement("canvas");
    c.width = c.height = 160;
    const k = c.getContext("2d");
    k.fillStyle = "#f2f0eb"; k.fillRect(0, 0, 160, 160);
    k.fillStyle = "#0c0d0f"; k.fillRect(16, 16, 128, 128);
    k.fillStyle = "#f2f0eb"; k.textAlign = "center"; k.textBaseline = "middle";
    k.font = '700 64px "JetBrains Mono", ui-monospace, monospace';
    k.fillText(String(t.id), 80, 84);
    const tex = new THREE.CanvasTexture(c);
    tex.colorSpace = THREE.SRGBColorSpace;
    // Tag frame: +X out of the face; facing it, right is +Y and up is +Z
    const front = orientedPlane(outer, outer, V(0, 1, 0), V(0, 0, 1), V(1, 0, 0),
      new THREE.MeshBasicMaterial({ map: tex }));
    front.position.x = 0.004;
    const back = orientedPlane(outer, outer, V(0, -1, 0), V(0, 0, 1), V(-1, 0, 0), backMat);
    grp.add(front, back);
    const lb = label(`#${t.id}`, "#d7c9b0", 11);
    lb.position.set(0.25, 0, outer / 2 + 0.08);     // in front of the face: back-to-back tags separate
    grp.add(lb);
    g.add(grp);
  }
  return g;
}

// ------------------------------------------------------------------ robot
function buildRobot(f, style) {
  // style: "lode" (solid), "fused" (ghost) or "zero" (ghost)
  const r = f.robot || {};
  const L = r.robot_length_m || 27 * IN, W = r.robot_width_m || 27 * IN;
  const b = r.bumper_thickness_m ?? 3.25 * IN, bh = r.bumper_height_m || 5 * IN;
  const H = r.robot_height_m || 0.6;
  const z0 = 0.75 * IN;                       // bumper bottom above the carpet
  const g = new THREE.Group();
  const solid = style === "lode";
  const col = style === "lode" ? C.lode : style === "fused" ? C.fused : C.zero;

  if (solid) {
    const parts = [
      [b, W + 2 * b, bh, L / 2 + b / 2, 0, C.lodeFront],     // front
      [b, W + 2 * b, bh, -L / 2 - b / 2, 0, C.lodeBack],     // back
      [L, b, bh, 0, W / 2 + b / 2, C.lode],                  // left
      [L, b, bh, 0, -W / 2 - b / 2, C.lode],                 // right
    ];
    for (const [sx, sy, sz, x, y, c] of parts) {
      const m = box(sx, sy, sz, c);
      m.position.set(x, y, z0 + bh / 2);
      g.add(m, edges(m, 0x0c0d0f, 0.6));
    }
    // FRONT / BACK lettering on the bumper faces
    const fw = (W + 2 * b) * 0.85, fh = bh * 0.8;
    const front = orientedPlane(fw, fh, V(0, 1, 0), V(0, 0, 1), V(1, 0, 0),
      new THREE.MeshBasicMaterial({ map: textTexture("FRONT", { fg: "#15181c", w: 512, h: 96, font: 80 }), transparent: true }));
    front.position.set(L / 2 + b + 0.003, 0, z0 + bh / 2);
    const back = orientedPlane(fw, fh, V(0, -1, 0), V(0, 0, 1), V(-1, 0, 0),
      new THREE.MeshBasicMaterial({ map: textTexture("BACK", { fg: "#c9c4ba", w: 512, h: 96, font: 80 }), transparent: true }));
    back.position.set(-L / 2 - b - 0.003, 0, z0 + bh / 2);
    g.add(front, back);
    // Frame / mechanisms: translucent box
    const body = box(L, W, H - z0 - bh, col, { transparent: true, opacity: 0.16, depthWrite: false });
    body.position.set(0, 0, z0 + bh + (H - z0 - bh) / 2);
    g.add(body, edges(body, col, 0.7));
  } else {
    const out = box(L + 2 * b, W + 2 * b, bh, col);
    out.position.set(0, 0, z0 + bh / 2);
    g.add(edges(out, col, 0.95));
    const body = box(L, W, H - z0 - bh, col);
    body.position.set(0, 0, z0 + bh + (H - z0 - bh) / 2);
    g.add(edges(body, col, style === "zero" ? 0.35 : 0.6));
  }
  // Big arrow on top, pointing forward
  const arrow = new THREE.Mesh(arrowShape(L * 0.8, W * 0.6),
    new THREE.MeshBasicMaterial({ color: solid ? C.lodeFront : col, transparent: !solid, opacity: solid ? 1 : 0.6, side: THREE.DoubleSide }));
  arrow.position.z = (solid ? H : z0 + bh) + 0.004;
  g.add(arrow);
  // Robot-relative axes at the center on the floor (forward = red X)
  if (solid) {
    const ax = new THREE.AxesHelper(0.25);
    ax.position.z = 0.004;
    g.add(ax);
  }
  if (style !== "zero") {
    const lb = label(style === "lode" ? "LODESTONE" : "ROBOT (FUSED)", style === "lode" ? "#d7c9b0" : "#9cc496", 12);
    lb.position.set(0, 0, H + (style === "lode" ? 0.25 : 0.5));
    g.add(lb);
    g.userData.label = lb;
  } else {
    const lb = label("ZERO", "#a7adb6", 11);
    lb.position.set(0, 0, z0 + bh + 0.25);
    g.add(lb);
  }
  if (solid) g.add(buildCamera(f));
  g.userData.dims = { L, W, b, H };
  return g;
}

function buildCamera(f) {
  // Camera body + view frustum (full sensor, and the current 300-row strip)
  const g = new THREE.Group();
  const m = new THREE.Matrix4().set(...f.robot_to_camera);
  g.matrixAutoUpdate = false;
  g.matrix.copy(m);
  const body = box(0.05, 0.06, 0.04, 0x2a2e33);
  body.position.x = -0.025;
  g.add(body, edges(body, 0xe6dccb));
  const K = f.intrinsics;
  // Pixel -> ray in WPILib camera axes (x forward, y left, z up)
  const ray = (u, v) => V(1, -(u - K.cx) / K.fx, -(v - K.cy) / K.fy);
  const D = 2.0;
  const corners = [ray(0, 0), ray(K.w, 0), ray(K.w, K.h), ray(0, K.h)].map((p) => p.multiplyScalar(D));
  const pts = [];
  for (const c of corners) pts.push(V(0, 0, 0), c);
  for (let i = 0; i < 4; i++) pts.push(corners[i], corners[(i + 1) % 4]);
  g.add(new THREE.LineSegments(new THREE.BufferGeometry().setFromPoints(pts),
    new THREE.LineBasicMaterial({ color: 0xe6dccb, transparent: true, opacity: 0.45 })));
  const geo = new THREE.BufferGeometry();
  geo.setAttribute("position", new THREE.Float32BufferAttribute(new Array(12).fill(0), 3));
  geo.setIndex([0, 1, 2, 0, 2, 3]);
  const strip = new THREE.Mesh(geo, new THREE.MeshBasicMaterial({
    color: 0xe6dccb, transparent: true, opacity: 0.16, side: THREE.DoubleSide, depthWrite: false }));
  strip.visible = false;
  g.add(strip);
  g.userData = { strip, ray, D, K };
  const lb = label("CAMERA", "#e6dccb", 10);
  lb.position.set(0, 0, 0.1);
  g.add(lb);
  return g;
}

function setStrip(cam, y) {
  const { strip, ray, D, K } = cam.userData;
  if (y == null) { strip.visible = false; return; }
  const h = K.strip_h || 300;
  const p = [ray(0, y), ray(K.w, y), ray(K.w, y + h), ray(0, y + h)].map((q) => q.multiplyScalar(D));
  const a = strip.geometry.attributes.position;
  p.forEach((q, i) => a.setXYZ(i, q.x, q.y, q.z));
  a.needsUpdate = true;
  strip.geometry.computeBoundingSphere();
  strip.visible = true;
}

function place(obj, p) {
  obj.position.set(p.x, p.y, 0);
  obj.rotation.set(0, 0, p.theta);
}

// ------------------------------------------------------------------ HUD
const HELP = `
<div class="text-silver-300 font-medium mb-1">Controls (trackpad + keyboard)</div>
<div class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-0.5">
<span class="text-taupe-300">two-finger scroll</span><span>orbit</span>
<span class="text-taupe-300">pinch</span><span>zoom</span>
<span class="text-taupe-300">shift + two-finger</span><span>pan</span>
<span class="text-taupe-300">drag / right-drag</span><span>orbit / pan</span>
<span class="text-taupe-300">arrows · WASD</span><span>orbit (shift: pan)</span>
<span class="text-taupe-300">Q E · − =</span><span>zoom</span>
<span class="text-taupe-300">1 2 3 4</span><span>overview · top · chase · through camera</span>
<span class="text-taupe-300">F</span><span>follow the robot</span>
<span class="text-taupe-300">Z · X</span><span>set · clear zero</span>
<span class="text-taupe-300">R</span><span>smoothing on/off (off: raw ~10 Hz poses)</span>
<span class="text-taupe-300">H</span><span>hide this</span>
</div>`;

function buildHud() {
  root.innerHTML = `
  <div id="p3-wrap" class="absolute inset-0"></div>
  <div class="absolute top-2 left-2 bg-surface/90 border border-border px-2.5 py-2 text-[10px] text-slate-500 space-y-1 min-w-[260px] pointer-events-none">
    <div class="flex items-center justify-between"><span class="text-silver-300 font-medium flex items-center gap-1.5"><span class="w-2 h-2 bg-taupe-400 inline-block"></span>Lodestone</span><span id="p3-lage">—</span></div>
    <div class="mono-num text-silver-300" id="p3-lode">no pose yet</div>
    <div class="flex items-center justify-between pt-1 border-t border-border-subtle"><span class="text-silver-300 font-medium flex items-center gap-1.5"><span class="w-2 h-2 border border-sage-500 inline-block"></span>Robot (fused)</span><span id="p3-rage">—</span></div>
    <div class="mono-num text-silver-300" id="p3-fused">—</div>
    <div class="pt-1 border-t border-border-subtle">Lodestone − robot, in robot frame</div>
    <div class="mono-num text-sage-400" id="p3-diff">—</div>
    <div class="pt-1 border-t border-border-subtle" id="p3-zero-h">Zero: not set (Z)</div>
    <div class="mono-num text-taupe-300" id="p3-zero">—</div>
  </div>
  <div class="absolute top-2 right-2 flex flex-col items-end gap-1.5">
    <div class="flex gap-1">
      <button class="btn" data-view="1" title="1">Overview</button>
      <button class="btn" data-view="2" title="2">Top</button>
      <button class="btn" data-view="3" title="3">Chase</button>
      <button class="btn" data-view="4" title="4">Camera</button>
    </div>
    <div class="flex gap-1">
      <button class="btn" id="p3-follow" title="F">Follow: off</button>
      <button class="btn" id="p3-zero-btn" title="Z">Set zero</button>
      <button class="btn" id="p3-zero-clr" title="X">Clear zero</button>
      <button class="btn" id="p3-smooth" title="R">Smooth: on</button>
      <button class="btn" id="p3-help-btn" title="H">Help</button>
    </div>
  </div>
  <div id="p3-help" class="absolute bottom-2 left-2 bg-surface/90 border border-border px-2.5 py-2 text-[10px] text-slate-400 pointer-events-none">${HELP}</div>
  <div id="p3-strip" class="hidden absolute inset-x-0 border-y border-dashed border-taupe-400 bg-taupe-500/10 pointer-events-none">
    <span class="absolute right-2 -top-4 text-[9px] text-taupe-300" id="p3-strip-l">strip</span></div>
  <div id="p3-camnote" class="hidden absolute bottom-2 right-2 bg-surface/90 border border-border px-2 py-1 text-[10px] text-slate-400 pointer-events-none">Through the camera, from Lodestone's pose and the saved mount and lens. Tags here should line up with what the camera sees.</div>
  <div id="p3-msg" class="hidden absolute inset-0 flex items-center justify-center text-slate-500 text-[11px] pointer-events-none"></div>`;
  root.querySelectorAll("[data-view]").forEach((b) => b.addEventListener("click", () => view(+b.dataset.view)));
  root.querySelector("#p3-follow").addEventListener("click", toggleFollow);
  root.querySelector("#p3-zero-btn").addEventListener("click", setZero);
  root.querySelector("#p3-zero-clr").addEventListener("click", clearZero);
  root.querySelector("#p3-help-btn").addEventListener("click", toggleHelp);
  root.querySelector("#p3-smooth").addEventListener("click", toggleSmooth);
}

const $ = (id) => document.getElementById(id);
const fmt = (p) => `x ${p.x.toFixed(3)}  y ${p.y.toFixed(3)}  θ ${(p.theta * 180 / Math.PI).toFixed(1)}°`;
const wrap = (a) => Math.atan2(Math.sin(a), Math.cos(a));
function rel(a, b) {   // b in a's robot frame
  const c = Math.cos(a.theta), s = Math.sin(a.theta), dx = b.x - a.x, dy = b.y - a.y;
  return { f: c * dx + s * dy, l: -s * dx + c * dy, th: wrap(b.theta - a.theta) };
}
const fmtRel = (d) => `fwd ${(d.f * 100).toFixed(1)} cm  left ${(d.l * 100).toFixed(1)} cm  θ ${(d.th * 180 / Math.PI).toFixed(2)}°`;

function renderHud() {
  const st = lastStatus;
  const p = st && st.pose, r = st && st.robot;
  $("p3-lode").textContent = p ? fmt(p) + (p.tags && p.tags.length ? `  tags ${p.tags.join(" ")}` : "") : (st ? "no pose yet" : "pipeline offline");
  $("p3-lage").textContent = p ? `${p.age_ms < 1000 ? p.age_ms.toFixed(0) + " ms" : (p.age_ms / 1000).toFixed(1) + " s"} old` : "—";
  $("p3-fused").textContent = r ? fmt(r) : "no robot pose";
  $("p3-rage").textContent = r && r.age_ms != null ? `${r.age_ms.toFixed(0)} ms old` : "—";
  $("p3-diff").textContent = p && r ? fmtRel(rel(r, p)) : "—";
  $("p3-zero-h").textContent = zero ? `Lodestone since zero (zero's frame)` : "Zero: not set (Z)";
  $("p3-zero").textContent = zero && p ? fmtRel(rel(zero, p)) + `  dist ${(Math.hypot(p.x - zero.x, p.y - zero.y) * 100).toFixed(1)} cm` : "—";
  $("p3-smooth").textContent = `Smooth: ${smooth ? "on" : "off"}`;
  $("p3-follow").textContent = `Follow: ${mode === "follow" || mode === "chase" ? "on" : "off"}`;
  root.querySelectorAll("[data-view]").forEach((b) => b.classList.toggle("btn-primary",
    (b.dataset.view === "3" && mode === "chase") || (b.dataset.view === "4" && mode === "camera")));
}

// ------------------------------------------------------------------ views & input
function botPose() {
  const p = lastStatus && lastStatus.pose;
  if (p) return p;
  const r = lastStatus && lastStatus.robot;
  if (r) return r;
  return field ? { x: field.length / 2, y: field.width / 2, theta: 0 } : { x: 8, y: 4, theta: 0 };
}

function cameraWorld() {
  const p = botPose();
  const m = new THREE.Matrix4().makeRotationZ(p.theta).setPosition(p.x, p.y, 0)
    .multiply(new THREE.Matrix4().set(...field.robot_to_camera));
  const pos = V(0, 0, 0).applyMatrix4(m);
  const fwd = V(1, 0, 0).transformDirection(m);
  return { pos, fwd, m };
}

function setMode(m) {
  mode = m;
  const fov = m === "camera" && field ? 2 * Math.atan(field.intrinsics.h / 2 / field.intrinsics.fy) * 180 / Math.PI : 50;
  if (camera.fov !== fov) { camera.fov = fov; camera.updateProjectionMatrix(); labels.forEach(scaleLabel); }
  if (root) renderHud();
}
// The user moved the view: leave camera/chase modes (chase -> follow, so the robot stays centered)
function userMoved() {
  if (mode === "camera") setMode("free");
  else if (mode === "chase") setMode("follow");
}
function chaseLook(p, animate) {
  const c = Math.cos(p.theta), s = Math.sin(p.theta);
  controls.setLookAt(p.x - 2.6 * c, p.y - 2.6 * s, 1.6, p.x + 0.6 * c, p.y + 0.6 * s, 0.3, animate);
}

function view(n) {
  if (!field) return;
  const p = botPose();
  setMode(n === 3 ? "chase" : n === 4 ? "camera" : mode === "follow" ? "follow" : "free");
  if (n === 1) controls.setLookAt(field.length / 2, -6.5, 9, field.length / 2, field.width / 2, 0, true);
  else if (n === 2) controls.setLookAt(field.length / 2, field.width / 2 - 0.01, 16, field.length / 2, field.width / 2, 0, true);
  else if (n === 3) chaseLook(p, true);
  else if (n === 4) {
    const { pos, fwd } = cameraWorld();
    controls.setLookAt(pos.x, pos.y, pos.z, pos.x + fwd.x * 0.05, pos.y + fwd.y * 0.05, pos.z + fwd.z * 0.05, false);
  }
}

function toggleFollow() { setMode(mode === "follow" || mode === "chase" ? "free" : "follow"); }
function toggleSmooth() { smooth = !smooth; renderHud(); }
function toggleHelp() { $("p3-help").classList.toggle("hidden"); }
function setZero() {
  const p = lastStatus && lastStatus.pose;
  if (!p) return;
  zero = { x: p.x, y: p.y, theta: p.theta };
  if (zeroBot) { zeroBot.visible = true; place(zeroBot, zero); }
  renderHud();
}
function clearZero() { zero = null; if (zeroBot) zeroBot.visible = false; renderHud(); }

function onWheel(e) {
  e.preventDefault();
  userMoved();
  const k = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? 400 : 1;
  const dx = e.deltaX * k, dy = e.deltaY * k;
  if (e.ctrlKey) {                                   // pinch (and ctrl + wheel)
    controls.dolly(controls.distance * (1 - Math.exp(dy * 0.006)), false);
  } else if (e.shiftKey) {                           // pan
    const s = controls.distance * 0.0016;
    controls.truck((dx || 0) * s, (dy || 0) * s, false);
  } else {                                           // orbit
    controls.rotate(-dx * 0.005, -dy * 0.005, false);
  }
}

function typing(e) {
  const t = e.target;
  return t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.tagName === "SELECT" || t.isContentEditable);
}

function onKey(e) {
  if (!visible || typing(e) || e.metaKey || e.ctrlKey || e.altKey) return;
  const k = e.key.toLowerCase();
  const nav = ["arrowleft", "arrowright", "arrowup", "arrowdown", "w", "a", "s", "d", "q", "e", "-", "=", "+", "_"];
  if (nav.includes(k)) {
    held.add(k);
    userMoved();
    e.preventDefault();
    return;
  }
  if (e.repeat) return;
  if ("1234".includes(k)) view(+k);
  else if (k === "f") toggleFollow();
  else if (k === "z") setZero();
  else if (k === "x") clearZero();
  else if (k === "r") toggleSmooth();
  else if (k === "h" || k === "?") toggleHelp();
  else return;
  e.preventDefault();
}
function onKeyUp(e) { held.delete(e.key.toLowerCase()); if (e.key === "Shift") { /* keep held keys */ } }

function applyKeys(dt, shift) {
  if (!held.size) return;
  const has = (...ks) => ks.some((x) => held.has(x));
  const h = (has("arrowright", "d") ? 1 : 0) - (has("arrowleft", "a") ? 1 : 0);
  const v = (has("arrowup", "w") ? 1 : 0) - (has("arrowdown", "s") ? 1 : 0);
  const z = (has("e", "=", "+") ? 1 : 0) - (has("q", "-", "_") ? 1 : 0);
  if (shift) {
    const s = controls.distance * 0.9 * dt;
    controls.truck(h * s, -v * s, false);
  } else {
    controls.rotate(-h * 1.6 * dt, v * 1.0 * dt, false);
  }
  if (z) controls.dolly(controls.distance * (1 - Math.exp(-z * 1.8 * dt)), false);
}

// ------------------------------------------------------------------ loop
let shiftDown = false;
function frame() {
  raf = requestAnimationFrame(frame);
  const dt = Math.min(clock.getDelta(), 0.1);
  applyKeys(dt, shiftDown);
  const st = lastStatus;
  const thru = mode === "camera";
  $("p3-camnote").classList.toggle("hidden", !thru);
  const sy = st && st.state_name !== "idle" ? st.strip_y : null;
  const stripEl = $("p3-strip");
  stripEl.classList.toggle("hidden", !thru || sy == null || !field);
  if (thru && sy != null && field) {
    // Vertical FOV matches the sensor height, so rows map linearly to the viewport
    const H = field.intrinsics.h, sh = field.intrinsics.strip_h || 300;
    stripEl.style.top = `${100 * sy / H}%`;
    stripEl.style.height = `${100 * sh / H}%`;
    $("p3-strip-l").textContent = `strip rows ${sy}–${sy + sh}`;
  }
  // Ease both first, so the no-Lodestone fallback below sits on this frame's fused pose
  const p = st && st.pose, r = st && st.robot;
  shown.lode = p ? ease(shown.lode, p, dt) : null;
  shown.fused = r ? ease(shown.fused, r, dt) : null;
  if (lodeBot) {
    if (p) {
      place(lodeBot, shown.lode);
      const stale = p.age_ms > 300;      // the 250 ms outage definition, plus slack
      lodeBot.traverse((o) => { if (o.material && o.material.userData.baseOpacity == null) o.material.userData.baseOpacity = o.material.opacity; });
      lodeBot.traverse((o) => {
        if (!o.material) return;
        o.material.transparent = o.material.transparent || stale;
        o.material.opacity = (o.material.userData.baseOpacity ?? 1) * (stale ? 0.35 : 1);
      });
    } else place(lodeBot, shown.fused || botPose());
    lodeBot.visible = !!st && !thru;
    const cam = lodeBot.children.find((c) => c.userData && c.userData.strip);
    if (cam) setStrip(cam, st && st.state_name !== "idle" ? st.strip_y : null);
  }
  if (fusedBot) {
    fusedBot.visible = !!r && !thru;
    if (r) place(fusedBot, shown.fused);
  }
  if (mode === "camera" && field) {
    const { pos, fwd } = cameraWorld();
    controls.setLookAt(pos.x, pos.y, pos.z, pos.x + fwd.x * 0.05, pos.y + fwd.y * 0.05, pos.z + fwd.z * 0.05, false);
  } else if (mode === "chase" && st && (st.pose || st.robot)) {
    chaseLook(botPose(), true);
  } else if (mode === "follow" && st && (st.pose || st.robot)) {
    const p = botPose();
    controls.moveTo(p.x, p.y, 0.3, true);
  }
  controls.update(dt);
  renderer.render(scene, camera);
}

function resize() {
  const w = root.clientWidth, h = root.clientHeight;
  if (!w || !h) return;
  renderer.setSize(w, h, false);
  camera.aspect = w / h;
  camera.updateProjectionMatrix();
  labels.forEach(scaleLabel);
}

function init() {
  root = document.getElementById("view-3d");
  buildHud();
  renderer = new THREE.WebGLRenderer({ antialias: true });
  renderer.setPixelRatio(Math.min(window.devicePixelRatio, 2));
  renderer.domElement.className = "block w-full h-full outline-none";
  renderer.domElement.tabIndex = 0;
  $("p3-wrap").appendChild(renderer.domElement);
  scene = new THREE.Scene();
  scene.background = new THREE.Color(C.bg);
  scene.add(new THREE.HemisphereLight(0xdfe4ea, 0x1a1c1f, 1.6));
  const sun = new THREE.DirectionalLight(0xffffff, 1.4);
  sun.position.set(4, -6, 10);
  scene.add(sun);
  camera = new THREE.PerspectiveCamera(50, 1, 0.02, 200);
  camera.up.set(0, 0, 1);
  controls = new CameraControls(camera, renderer.domElement);
  controls.updateCameraUp();
  controls.mouseButtons.wheel = CameraControls.ACTION.NONE;     // wheel handled below
  controls.minDistance = 0.05;
  controls.maxDistance = 60;
  controls.smoothTime = 0.12;
  controls.draggingSmoothTime = 0.06;
  controls.addEventListener("controlstart", userMoved);
  renderer.domElement.addEventListener("wheel", onWheel, { passive: false });
  // Safari trackpad pinch
  renderer.domElement.addEventListener("gesturestart", (e) => e.preventDefault());
  window.addEventListener("keydown", (e) => { if (e.key === "Shift") shiftDown = true; onKey(e); });
  window.addEventListener("keyup", (e) => { if (e.key === "Shift") shiftDown = false; onKeyUp(e); });
  window.addEventListener("blur", () => { held.clear(); shiftDown = false; });
  clock = new THREE.Clock();
  new ResizeObserver(resize).observe(root);
}

async function loadScene() {
  const r = await fetch("/api/field");
  if (!r.ok) throw new Error(`field: HTTP ${r.status}`);
  const f = await r.json();
  const first = !field;
  field = f;
  if (world) scene.remove(world);
  labels.length = 0;
  world = new THREE.Group();
  world.add(buildField(f));
  lodeBot = buildRobot(f, "lode");
  fusedBot = buildRobot(f, "fused");
  zeroBot = buildRobot(f, "zero");
  zeroBot.visible = !!zero;
  if (zero) place(zeroBot, zero);
  world.add(lodeBot, fusedBot, zeroBot);
  scene.add(world);
  if (first) {
    controls.setLookAt(f.length / 2, -6.5, 9, f.length / 2, f.width / 2, 0, false);
  }
}

window.Pose3D = {
  async show() {
    if (!renderer) init();
    visible = true;
    resize();
    try {
      await loadScene();
      $("p3-msg").classList.add("hidden");
    } catch (e) {
      $("p3-msg").textContent = "Can't load the field: " + e.message;
      $("p3-msg").classList.remove("hidden");
    }
    renderHud();
    if (!raf) { clock.getDelta(); frame(); }
    renderer.domElement.focus({ preventScroll: true });
  },
  hide() {
    visible = false;
    held.clear();
    shown.lode = shown.fused = null;   // reopen snaps to the current pose, no glide from stale
    if (raf) cancelAnimationFrame(raf);
    raf = 0;
  },
  debug() {
    const a = controls.getPosition(new THREE.Vector3()), b = controls.getTarget(new THREE.Vector3());
    return { pos: a.toArray().map((v) => +v.toFixed(2)), target: b.toArray().map((v) => +v.toFixed(2)),
             pose: lastStatus && lastStatus.pose, mode };
  },
  update(ev) {
    lastStatus = ev && ev.status ? ev.status : null;
    if (visible) renderHud();
  },
};
if (location.hash === "#pose3d") window.Pose3D.show();
