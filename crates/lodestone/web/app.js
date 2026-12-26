"use strict";
// Lodestone web UI. Vanilla JS, no build step (Tailwind CSS is prebuilt).

const $ = (id) => document.getElementById(id);
const PAGES = [
  { id: "dash", icon: "dashboard", title: "Dashboard" },
  { id: "pose3d", icon: "deployed_code", title: "3D pose view" },
  { id: "cam", icon: "videocam", title: "Camera", desc: "V4L2 device, exposure and strip timing" },
  { id: "mount", icon: "straighten", title: "Camera mount", desc: "Where the camera sits on the robot, and the mount calibration tool" },
  { id: "field", icon: "view_in_ar", title: "Field & tags", desc: "Field layout and tags to ignore" },
  { id: "net", icon: "lan", title: "Network", desc: "NetworkTables connection to the robot" },
  { id: "calib", icon: "tune", title: "Calibration", desc: "Lens intrinsics and the strip latch-timing test" },
  { id: "tune", icon: "terminal", title: "Pipeline tuning", desc: "Detection, pose solving, outlier gate and tracker" },
  { id: "system", icon: "settings", title: "System", desc: "Pipeline process, logs, settings backup" },
];
// Pages whose settings change the camera image or what's detected in it: they
// show the live strip pinned above the settings (exposure, gain, blanking, hold
// mode, device; detection size/margin decide which tags get outlined)
const FEED_PAGES = new Set(["cam", "tune"]);
const STATE_COLORS = ["#262b31", "#9e8d74", "#616972", "#6b8870", "#c9826b"];
const STATE_LABELS = ["idle", "tracking", "coasting", "re-acquire", "sweep"];

let schema = [], values = {}, defaults = {}, byKey = {};
let pending = {};
let adv = false;
let page = "dash";
let ev = null;          // latest /api/events payload
let field = null;
let lastJob = null;

// ------------------------------------------------------------------ helpers
function icon(name, cls = "") {
  const d = ICONS[name];
  if (!d) return "";
  return `<svg class="icon ${cls}" viewBox="${d[0]}">${d[1]}</svg>`;
}
function fillIcons(root = document) {
  root.querySelectorAll("[data-icon]").forEach((el) => {
    el.outerHTML = icon(el.dataset.icon, el.className);
  });
}
function esc(s) {
  return String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}
function fmt(v, d = 2) { return v == null || Number.isNaN(v) ? "—" : Number(v).toFixed(d); }
function deg(rad) { return (rad * 180) / Math.PI; }
function toast(msg, kind = "info") {
  const t = $("toast");
  t.className = "fixed top-11 right-3 z-[60] max-w-md px-3 py-2 border text-[11px] bg-surface-container-high " +
    (kind === "error" ? "border-rust-500 text-rust-400" : kind === "ok" ? "border-sage-600 text-sage-400" : "border-slate-600 text-silver-300");
  t.textContent = msg;
  clearTimeout(toast._t);
  toast._t = setTimeout(() => t.classList.add("hidden"), kind === "error" ? 7000 : 3500);
}
async function api(path, opts = {}) {
  const r = await fetch(path, { headers: { "Content-Type": "application/json" }, ...opts,
    body: opts.body !== undefined ? JSON.stringify(opts.body) : undefined });
  let data = null;
  try { data = await r.json(); } catch (e) { /* non-JSON */ }
  if (!r.ok) {
    const msg = data && (data.error || (data.errors && Object.values(data.errors).join("; "))) || r.statusText;
    throw new Error(msg);
  }
  return data;
}
function locked() { return values.competition_lock === true; }
// Follows a repository's main: only what belongs to the device itself can be changed here
function readOnly() { return !!(ev && ev.link && ev.link.read_only); }
function fixed(key) { return locked() || (readOnly() && byKey[key].scope !== "device"); }
// Before saving something on a read-only main: false if the person doesn't want a branch
async function needBranch(keys) {
  if (!readOnly() || !keys.some((k) => byKey[k] && byKey[k].scope !== "device")) return true;
  const d = new Date(), two = (n) => String(n).padStart(2, "0");
  const plain = (values.device_name || "camera").toLowerCase().replace(/[^a-z0-9]+/g, "-");
  const name = await askBranch(`lodestone/${plain}-${two(d.getMonth() + 1)}${two(d.getDate())}`);
  if (!name) return false;
  await api("/api/config/branch", { method: "POST", body: { name, create: true } });
  ev.link = { ...ev.link, read_only: false, branch: name };
  return true;
}
// Not prompt(): it doesn't work when this page is shown inside Lodestar
function askBranch(name) {
  return new Promise((done) => {
    const d = document.createElement("dialog");
    d.className = "m-auto w-[min(420px,90vw)] p-4 bg-surface-container-high border border-border text-silver-300 text-[11px]";
    d.innerHTML = `<form method="dialog" class="space-y-3"><div class="sec-title">Make changes on a branch</div>
      <p class="font-sans">This camera follows main of ${esc(ev.link.repository)}, so changes need a branch.</p>
      <label class="block space-y-1"><span class="text-slate-400">Branch</span><input class="fld w-full" value="${esc(name)}" spellcheck="false"/></label>
      <div class="flex gap-2" style="justify-content:flex-end"><button class="btn" value="">Cancel</button><button class="btn btn-primary" value="go">Make changes</button></div></form>`;
    const field = d.querySelector("input");
    // Enter would press the first button, which is Cancel
    field.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); d.close("go"); } });
    d.addEventListener("close", () => { done(d.returnValue === "go" ? field.value.trim() : ""); d.remove(); });
    document.body.append(d);
    d.showModal();
    field.select();
  });
}
async function makeChanges() {
  try { if (await needBranch(schema.map((s) => s.key))) toast(`On ${ev.link.branch}. Save it to the repository from Lodestar.`, "ok"); }
  catch (e) { toast(e.message, "error"); }
  await refreshCfg();
  if (page !== "dash") renderPage();
}
async function linkChanged() {
  try { await loadSettings(); field = await api("/api/field"); } catch (e) { return; }
  await refreshCfg();
  if (page !== "dash") renderPage(); else drawField();
}
function linkBanner() {
  if (locked() || !ev || !ev.link || !ev.link.repository) return "";
  const l = ev.link;
  return `<div class="border border-slate-700 bg-surface-container px-3 py-2 text-[11px] text-silver-300 flex items-center justify-between gap-3"><span>${l.read_only
    ? `This camera follows main of ${esc(l.repository)}. Settings can be changed on a branch.`
    : `On ${esc(l.branch)}. When it works, save it to ${esc(l.repository)} from Lodestar.`}</span>${l.read_only ? `<button class="btn btn-primary shrink-0" onclick="makeChanges()">Make changes</button>` : ""}</div>`;
}
function current(key) { return key in pending ? pending[key] : values[key]; }
function dur(s) {
  if (s == null) return "—";
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), sec = Math.floor(s % 60);
  return `${String(h).padStart(2, "0")}h ${String(m).padStart(2, "0")}m ${String(sec).padStart(2, "0")}s`;
}

// ------------------------------------------------------------------ navigation
function buildNav() {
  $("nav").innerHTML = PAGES.map((p) =>
    `<button class="w-7 h-7 flex items-center justify-center transition-all" id="nav-${p.id}" title="${p.title}" onclick="go('${p.id}')">${icon(p.icon)}</button>`
  ).join("");
}
function go(id) {
  page = id;
  location.hash = id;
  PAGES.forEach((p) => {
    $("nav-" + p.id).className = "w-7 h-7 flex items-center justify-center transition-all " +
      (p.id === id ? "text-silver-200 bg-surface-container-high border-l-2 border-slate-500"
                   : "text-slate-500 hover:text-silver-300 hover:bg-surface-container");
  });
  $("view-dash").classList.toggle("hidden", id !== "dash");
  $("view-3d").classList.toggle("hidden", id !== "pose3d");
  $("view-pages").classList.toggle("hidden", id === "dash" || id === "pose3d");
  if (window.Pose3D) { if (id === "pose3d") window.Pose3D.show(); else window.Pose3D.hide(); }
  setPageFeed(FEED_PAGES.has(id));
  setDashPreview(id === "dash");
  if (id === "pose3d") return;
  if (id !== "dash") renderPage();
  else requestAnimationFrame(drawField);
}

// ------------------------------------------------------------------ settings
async function loadSettings() {
  const d = await api("/api/settings");
  schema = d.schema; values = d.values; defaults = d.defaults;
  byKey = Object.fromEntries(schema.map((s) => [s.key, s]));
  syncHeader();
}
function stage(key, raw) {
  const s = byKey[key];
  let v = raw;
  if (s.type === "float") v = parseFloat(raw);
  else if (s.type === "int") v = parseInt(raw, 10);
  else if (s.type === "bool") v = !!raw;
  else if (s.type === "intlist") v = String(raw).split(/[\s,]+/).filter(Boolean).map(Number);
  else if (s.type === "choice") v = s.choices.find((c) => String(c) === String(raw));
  const bad = (s.type === "float" || s.type === "int") &&
    (Number.isNaN(v) || (s.min != null && v < s.min) || (s.max != null && v > s.max));
  const same = JSON.stringify(v) === JSON.stringify(values[key]);
  if (same) delete pending[key]; else pending[key] = v;
  syncHeader();
  return !bad;
}
function discardPending() { pending = {}; syncHeader(); if (page !== "dash") renderPage(); }
function autoMessage() {          // when the message box is left empty
  const parts = Object.entries(pending).map(([k, v]) => {
    const s = byKey[k], show = (x) => Array.isArray(x) ? `[${x.join(",")}]` : String(x);
    return `${s ? s.label : k} ${show(values[k])}→${show(v)}`;
  });
  if (!parts.length) return (cfg && cfg.summary) || (cfg && cfg.dirty.length ? `Update ${cfg.dirty.join(", ")}` : "Update settings");
  const m = parts.join(", ");
  return m.length > 120 ? `${parts.length} settings: ${Object.keys(pending).join(", ")}`.slice(0, 120) : m;
}
async function commit() {
  const n = Object.keys(pending).length;
  if (!n && !(cfg && cfg.dirty.length)) return;
  const message = $("commit-msg").value.trim() || autoMessage();
  try {
    if (n) {
      if (!(await needBranch(Object.keys(pending)))) return;
      const d = await api("/api/settings", { method: "POST", body: { changes: pending, message } });
      if ("field_layout" in pending) { try { field = await api("/api/field"); layoutMsg = ""; } catch (e) { /* keep old */ } }
      values = d.values; pending = {};
      toast((d.commit ? `Committed "${message}". ` : "Saved. ") +
            (d.restart_keys.length ? `${d.restart_keys.length} setting(s) take effect after a pipeline restart.` : "Applied."), "ok");
    } else {
      const d = await api("/api/config/commit", { method: "POST", body: { message } });
      toast(d.commit ? `Committed "${message}".` : "Nothing to commit.", "ok");
    }
    $("commit-msg").value = "";
  } catch (e) { toast(e.message, "error"); }
  await refreshCfg();
  syncHeader();
  if (page !== "dash") renderPage();
}

// ------------------------------------------------------------------ config history (git)
// The camera has its own main until it's synced, which isn't the repository's
const linkedTo = () => (ev && ev.link && ev.link.repository) || "";
function branchLabel() {
  if (cfg.branch !== "main") return cfg.branch;
  return linkedTo() ? `main of ${linkedTo()}` : cfg.branches.length > 1 ? "main" : "";
}
let cfg = null, cfgOpen = false, cfgDiff = null;     // cfgDiff: {title, text}
async function refreshCfg() {
  try { cfg = await api("/api/config"); } catch (e) { cfg = null; }
  syncHeader();
  if (cfgOpen) renderCfg();
}
function toggleCfg() {
  cfgOpen = !cfgOpen; cfgDiff = null;
  $("cfg-panel").classList.toggle("hidden", !cfgOpen);
  if (cfgOpen) { renderCfg(); refreshCfg(); }
}
function ago(t) {
  const s = Date.now() / 1000 - t;
  return s < 60 ? "just now" : s < 3600 ? `${Math.floor(s / 60)} min ago` : s < 86400 ? `${Math.floor(s / 3600)} h ago`
    : new Date(t * 1000).toLocaleDateString();
}
function renderCfg() {
  const el = $("cfg-panel");
  if (!cfg) { el.innerHTML = `<div class="p-3 text-slate-500">Config history unavailable (is git installed?).</div>`; return; }
  const L = locked(), dis = L ? "disabled" : "", fixedMain = readOnly() ? "disabled" : dis;
  const sec = (title, body) => `<div class="p-3 border-b border-border space-y-1.5"><div class="text-[10px] text-slate-400 uppercase tracking-wider">${title}</div>${body}</div>`;
  const dirty = cfg.dirty.length
    ? `<div class="text-taupe-300">${cfg.dirty.length} uncommitted: <span class="text-silver-300">${cfg.dirty.map(esc).join(", ")}</span></div>
       <div class="text-[10px] text-slate-500">Live changes are applied already; commit them to keep them in the history, or discard to go back to the last commit.</div>
       <div class="flex gap-2"><button class="btn" onclick="cfgShow(null)">View diff</button><button class="btn" onclick="cfgDiscard()" ${dis}>Discard</button></div>`
    : `<div class="text-slate-500">Everything is committed.</div>`;
  const others = cfg.branches.filter((b) => b !== cfg.branch);
  const branches = `${branchLabel() ? `<div>On <span class="text-silver-200 font-medium">${esc(branchLabel())}</span></div>` : ""}
    ${linkedTo() ? "" : `<div class="text-slate-500">Saved on this camera only.</div>`}
    ${others.length ? `<div class="flex flex-wrap gap-1.5">${others.map((b) => `<button class="btn" onclick="cfgSwitch('${esc(b)}')" ${dis}>⑂ ${esc(b)}</button>`).join("")}</div>` : ""}
    <div class="flex gap-1.5 pt-1"><input id="cfg-new" class="flex-1 h-6 bg-surface-container-lowest border border-border px-2 text-[10.5px] text-silver-300 placeholder:text-slate-600" placeholder="new branch from current, e.g. week1-event" onkeydown="if (event.key === 'Enter') cfgNew()" ${dis}/><button class="btn" onclick="cfgNew()" ${dis}>Create</button></div>
    <div class="text-[10px] text-slate-500">A branch is a whole setup: settings and field layouts. Switching applies it; settings that need a restart will ask for one.</div>`;
  const hist = cfg.log.map((c, i) => `<div class="flex items-start justify-between gap-2 py-1 border-t border-border-subtle first:border-t-0">
      <div class="min-w-0"><div class="text-silver-300 break-words">${esc(c.message)}</div><div class="text-[10px] text-slate-500">${c.short} · ${ago(c.t)}${i === 0 ? " · current" : ""}</div></div>
      <div class="flex gap-1 shrink-0"><button class="btn !px-1.5" onclick="cfgShow('${c.sha}')">diff</button>${i ? `<button class="btn !px-1.5" onclick="cfgRestore('${c.sha}')" ${fixedMain}>restore</button>` : ""}</div></div>`).join("");
  const diff = cfgDiff ? `<div class="p-3 border-b border-border space-y-1.5"><div class="flex justify-between items-center"><span class="text-[10px] text-slate-400 uppercase tracking-wider">${esc(cfgDiff.title)}</span><button class="text-slate-500 hover:text-silver-300" onclick="cfgDiff = null; renderCfg()">✕</button></div>
      <pre class="bg-surface-container-lowest border border-border p-2 text-[10px] text-slate-300 max-h-72 overflow-auto custom-scrollbar whitespace-pre">${esc(cfgDiff.text).replace(/^(\+(?!\+\+).*)$/gm, '<span class="text-sage-400">$1</span>').replace(/^(-(?!--).*)$/gm, '<span class="text-rust-400">$1</span>')}</pre></div>` : "";
  el.innerHTML = `<div class="px-3 py-2 border-b border-border flex justify-between items-center"><span class="text-silver-200 font-medium">Config history</span><span class="text-[10px] text-slate-500 truncate ml-2" title="${esc(cfg.dir)}">${esc(cfg.dir)}</span></div>
    ${L ? `<div class="px-3 py-2 border-b border-border text-taupe-300 text-[10.5px]">Competition lock is on: switching, restoring and discarding are disabled.</div>` : ""}
    ${diff}${sec("Uncommitted changes", dirty)}${sec("Branches", branches)}${sec("History", hist)}`;
}
async function cfgShow(sha) {
  try {
    const d = await api("/api/config/diff" + (sha ? `?sha=${sha}` : ""));
    cfgDiff = { title: sha ? `Commit ${sha.slice(0, 7)}` : "Uncommitted changes", text: d.text };
  } catch (e) { toast(e.message, "error"); }
  renderCfg();
}
async function cfgApply(path, body, done) {     // restore / switch / discard: files change under us
  if (Object.keys(pending).length && !confirm("Discard your pending (unsaved) edits?")) return;
  try {
    const d = await api(path, { method: "POST", body });
    pending = {};
    if (d.values) { schema = d.schema; values = d.values; defaults = d.defaults; byKey = Object.fromEntries(schema.map((s) => [s.key, s])); }
    try { field = await api("/api/field"); } catch (e) { /* keep old */ }
    cfg = { ...cfg, ...d }; cfgDiff = null;
    toast(done, "ok");
  } catch (e) { toast(e.message, "error"); }
  await refreshCfg();
  syncHeader();
  if (page !== "dash") renderPage(); else drawField();
}
function cfgSwitch(name) { cfgApply("/api/config/branch", { name }, `Switched to ${name}.`); }
function cfgNew() {
  const name = $("cfg-new").value.trim();
  if (name) cfgApply("/api/config/branch", { name, create: true }, `Created branch ${name}.`);
}
function cfgRestore(sha) {
  const c = cfg.log.find((x) => x.sha === sha);
  if (confirm(`Restore the settings and layouts from "${c ? c.message : sha.slice(0, 7)}"? This is added as a new commit; nothing is lost.`))
    cfgApply("/api/config/restore", { sha }, `Restored ${sha.slice(0, 7)} (as a new commit).`);
}
function cfgDiscard() {
  if (confirm("Throw away all uncommitted changes (including live changes and layouts imported since the last commit)?"))
    cfgApply("/api/config/discard", {}, "Uncommitted changes discarded.");
}
async function setNow(changes) {   // immediate (live) settings, e.g. the Pin strip button
  try {
    const d = await api("/api/settings", { method: "POST", body: { changes } });
    values = d.values;
    for (const k of Object.keys(changes)) delete pending[k];
  } catch (e) { toast(e.message, "error"); }
  refreshCfg();                    // now an uncommitted change
  syncHeader();
}
async function resetKey(key) {
  if (JSON.stringify(values[key]) === JSON.stringify(defaults[key])) delete pending[key];
  else pending[key] = defaults[key];
  syncHeader(); renderPage();
}
function toggleAdv() {
  adv = !adv;
  $("adv-indicator").className = "dot " + (adv ? "bg-taupe-400" : "bg-slate-600");
  if (page !== "dash") renderPage();
}
async function toggleLock() {
  const on = !locked();
  if (on && Object.keys(pending).length && !confirm("Discard pending changes and lock?")) return;
  if (on) pending = {};
  await setNow({ competition_lock: on });
  if (page !== "dash") renderPage();
}
function syncHeader() {
  const n = Object.keys(pending).length;
  $("hd-pending").classList.toggle("hidden", n === 0);
  $("hd-pending").classList.toggle("lg:flex", n > 0);
  $("hd-pending-n").textContent = n;
  const dirty = cfg ? cfg.dirty.length : 0;
  $("btn-commit").disabled = (n === 0 && dirty === 0) || locked();
  setText("cfg-branch", cfg ? branchLabel() : "—");
  $("cfg-dirty-dot").style.display = dirty ? "inline-block" : "none";   // .dot overrides .hidden
  $("commit-msg").placeholder = n || dirty ? autoMessage().slice(0, 60) : "Commit message (optional)";
  const L = locked();
  $("lock-btn").querySelector("svg").outerHTML = icon(L ? "lock" : "lock_open", "icon-sm");
  $("lock-label").textContent = L ? "Locked" : "Unlocked";
  $("lock-btn").classList.toggle("!border-taupe-500", L);
  $("lock-btn").classList.toggle("!text-taupe-300", L);
  const cal = values.intrinsics_calibrated;
  $("hd-calib").classList.toggle("hidden", !!cal || cal === undefined);
  $("hd-calib").classList.toggle("flex", !cal && cal !== undefined);
}

const MOUNT_KEYS = ["mount_from_front", "mount_from_left", "mount_up", "mount_roll", "mount_pitch", "mount_yaw"];

function inputFor(s) {
  const v = current(s.key);
  const dis = fixed(s.key) ? "disabled" : "";
  const on = `onchange="onField(this,'${s.key}')"`;
  if (s.type === "bool")
    return `<label class="inline-flex items-center gap-2 cursor-pointer"><input type="checkbox" class="form-checkbox bg-surface-container-lowest border-border text-taupe-400 rounded-none w-3.5 h-3.5 focus:ring-0 focus:ring-offset-0" ${v ? "checked" : ""} ${dis} onchange="onField(this,'${s.key}',this.checked)"/><span class="text-[10px] text-slate-400">${v ? "On" : "Off"}</span></label>`;
  if (s.type === "choice")
    return `<select class="fld" ${dis} ${on}>${s.choices.map((c) => `<option ${String(c) === String(v) ? "selected" : ""}>${esc(c)}</option>`).join("")}</select>`;
  if (s.type === "intlist")
    return `<input class="fld" type="text" value="${esc((v || []).join(", "))}" ${dis} ${on} placeholder="none"/>`;
  if (s.type === "str")
    return `<input class="fld" type="text" value="${esc(v)}" ${dis} ${on}/>`;
  return `<div class="flex items-center gap-1.5"><input class="fld" type="number" value="${v}" ${s.min != null ? `min="${s.min}"` : ""} ${s.max != null ? `max="${s.max}"` : ""} step="${s.step || "any"}" ${dis} ${on}/>${s.unit ? `<span class="text-slate-500 text-[10px] w-8 shrink-0">${esc(s.unit)}</span>` : ""}</div>`;
}
function onField(el, key, val) {
  const ok = stage(key, val !== undefined ? val : el.value);
  el.classList.toggle("bad", !ok);
  const card = el.closest("[data-key]");
  if (card) card.outerHTML = settingCard(byKey[key]);
}
function settingCard(s) {
  const v = current(s.key);
  const modified = JSON.stringify(v) !== JSON.stringify(defaults[s.key]);
  const isPending = s.key in pending;
  const badge = s.apply === "live"
    ? `<span class="chip text-sage-400 border-sage-600/60 bg-[#151b17]">LIVE</span>`
    : `<span class="chip text-taupe-400 border-slate-700 bg-[#1e2329]">RESTART</span>`;
  const def = s.type === "intlist" ? (defaults[s.key] || []).join(", ") || "none" : defaults[s.key];
  let extra = "";
  if (s.key === "exposure_lines") extra = ` = ${(v * 7.991).toFixed(0)} µs`;
  if (s.key === "analog_gain") extra = ` = ${(v / 16).toFixed(2)}×`;
  return `<div class="card p-2.5 space-y-1.5 ${isPending ? "!border-taupe-500/70" : ""}" data-key="${s.key}">
    <div class="flex justify-between items-center gap-2">
      <span class="font-medium text-silver-300 font-sans text-[12px] truncate">${esc(s.label)}${s.adv ? ` <span class="text-slate-600 font-mono text-[9px]">ADV</span>` : ""}</span>
      <span class="flex items-center gap-1.5 shrink-0">
        ${modified ? `<button class="text-slate-500 hover:text-silver-200" title="Reset to default (${esc(def)})" onclick="resetKey('${s.key}')" ${fixed(s.key) ? "disabled" : ""}>${icon("restart_alt", "icon-sm")}</button>` : ""}
        ${isPending ? `<span class="chip text-taupe-300 border-taupe-500/50">PENDING</span>` : ""}${badge}
      </span>
    </div>
    ${s.help ? `<p class="text-slate-500 text-[10px] font-sans leading-snug">${esc(s.help)}</p>` : ""}
    ${inputFor(s)}
    <div class="text-[9px] text-slate-600">default ${esc(def)}${s.unit && s.type !== "intlist" ? " " + esc(s.unit) : ""}${extra ? ` · now${extra}` : ""}</div>
  </div>`;
}
function settingsSections(pageId, filter = () => true) {
  const items = schema.filter((s) => s.page === pageId && (adv || !s.adv) && filter(s));
  const sections = [...new Set(items.map((s) => s.section))];
  const hidden = schema.filter((s) => s.page === pageId && s.adv && !adv && filter(s)).length;
  return sections.map((sec) => `
    <div class="space-y-2">
      <div class="text-[10px] text-slate-400 uppercase tracking-wider">${esc(sec)}</div>
      <div class="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-2">${items.filter((s) => s.section === sec).map(settingCard).join("")}</div>
    </div>`).join("") +
    (hidden ? `<div class="text-[10px] text-slate-600">${hidden} advanced setting(s) hidden · <button class="underline hover:text-silver-300" onclick="toggleAdv()">show</button></div>` : "");
}
function pageHeader(p, actions = "") {
  return `<div class="border-b border-border pb-2 flex justify-between items-end gap-3">
    <div><div class="sec-title">${esc(p.title)}</div><div class="text-[10px] text-slate-500 font-sans">${esc(p.desc || "")}</div></div>
    <div class="flex gap-2 shrink-0">${actions}</div></div>`;
}
function renderPage() {
  if (page === "pose3d") return;
  const p = PAGES.find((x) => x.id === page);
  const el = $("pages-content");
  const scroll = el.scrollTop;
  let html = "";
  if (page === "mount") html = pageHeader(p, `<button class="btn" onclick="copyMount()">${icon("content_copy", "icon-sm")} Copy for Java</button>`) + mountNote() + settingsSections("mount") + mountTool();
  else if (page === "field") html = pageHeader(p, `<button class="btn" onclick="$('layout-file').click()" ${locked() || readOnly() ? "disabled" : ""}>${icon("upload", "icon-sm")} Import layout (.fmap / .json / .csv)</button><input type="file" id="layout-file" class="hidden" accept=".fmap,.json,.csv" onchange="importLayout(this)"/>`) + settingsSections("field", (s) => s.key !== "disabled_tags") + layoutNote() + tagGrid();
  else if (page === "calib") html = pageHeader(p) + settingsSections("calib") + lensTool() + latchTool();
  else if (page === "system") html = pageHeader(p) + systemPanel() + settingsSections("system", (s) => s.key !== "competition_lock");
  else html = pageHeader(p) + settingsSections(page);
  el.innerHTML = `<div class="p-4 space-y-4 max-w-[1500px]">${locked() ? `<div class="border border-taupe-500/60 bg-[#1b1915] px-3 py-2 text-[11px] text-taupe-300 flex items-center gap-2">${icon("lock", "icon-sm")} Competition lock is on. Settings are read-only until it's unlocked.</div>` : ""}${linkBanner()}${html}</div>`;
  el.scrollTop = scroll;
  if (page === "system") refreshSystem();
  if (page === "field") drawFieldPreview();
}

// ------------------------------------------------------------------ field & tags page
function tagGrid() {
  if (!field) return "";
  const dis = new Set(current("disabled_tags") || []);
  const s = byKey.disabled_tags;
  return `<div class="space-y-2" data-key="disabled_tags">
    <div class="flex items-center justify-between"><div class="text-[10px] text-slate-400 uppercase tracking-wider">Tags</div>
      <span class="flex items-center gap-2"><span class="text-sage-400 text-[10px]">${field.tags.length - dis.size} / ${field.tags.length} active</span>
      ${"disabled_tags" in pending ? `<span class="chip text-taupe-300 border-taupe-500/50">PENDING</span>` : ""}<span class="chip text-sage-400 border-sage-600/60 bg-[#151b17]">LIVE</span></span></div>
    <p class="text-slate-500 text-[10px] font-sans">${esc(s.help)} Click a tag to toggle it.</p>
    <div class="grid grid-cols-8 sm:grid-cols-12 xl:grid-cols-[repeat(16,minmax(0,1fr))] gap-1">
      ${field.tags.map((t) => `<button class="p-1.5 border text-center ${dis.has(t.id) ? "border-slate-800 opacity-60" : "border-slate-700 hover:border-slate-500"} bg-surface-container-lowest" onclick="toggleTag(${t.id})" ${fixed("disabled_tags") ? "disabled" : ""}>
        <div class="text-xs font-medium ${dis.has(t.id) ? "text-slate-500" : "text-silver-300"}">#${t.id}</div>
        <div class="text-[8px] ${dis.has(t.id) ? "text-slate-500" : "text-sage-400"}">${dis.has(t.id) ? "OFF" : "ON"}</div></button>`).join("")}
    </div>
    <div class="card p-2"><canvas id="field-preview" class="w-full block" style="height:300px"></canvas></div>
  </div>`;
}
let layoutMsg = "";
function layoutNote() {
  return layoutMsg ? `<div class="card p-2.5 text-[10px] text-slate-400 font-sans">${layoutMsg}</div>` : "";
}
async function importLayout(input) {
  const f = input.files && input.files[0];
  input.value = "";
  if (!f) return;
  if (f.size > 2e6) { toast("Layout file too large (max 2 MB)", "error"); return; }
  try {
    const d = await api("/api/layouts", { method: "POST", body: { name: f.name, content: await f.text() } });
    const i = d.info;
    await loadSettings();
    stage("field_layout", d.name);
    layoutMsg = `Imported <span class="text-silver-300">${esc(d.name)}</span>: ${esc(i.format)}, ${i.tags} tags (${i.ids.length > 12 ? i.ids.slice(0, 12).join(", ") + ", …" : i.ids.join(", ")}), origin ${esc(i.origin)}` +
      (i.tag_sizes_mm && i.tag_sizes_mm.length ? `, tag size ${i.tag_sizes_mm.join(" / ")} mm` : "") +
      (i.tag_sizes_mm && i.tag_sizes_mm.length && i.tag_sizes_mm.some((m) => Math.abs(m / 1000 - current("tag_size_m")) > 0.0005)
        ? ` <span class="text-rust-400">(differs from the Tag size setting, ${(current("tag_size_m") * 1000).toFixed(1)} mm)</span>` : "") +
      `. It's selected as the field layout: <span class="text-taupe-300">Commit</span>, then restart the pipeline.`;
    toast(`Imported ${d.name} (${i.tags} tags)`, "ok");
  } catch (e) { toast(e.message, "error"); }
  renderPage();
}
function toggleTag(id) {
  const dis = new Set(current("disabled_tags") || []);
  dis.has(id) ? dis.delete(id) : dis.add(id);
  stage("disabled_tags", [...dis].sort((a, b) => a - b).join(","));
  renderPage();
}

// ------------------------------------------------------------------ mount page
function mountVals() {
  return MOUNT_KEYS.map(current);
}
// From the frame's edges to the robot's center and back: it's the same both ways
function acrossFrame([a, b, ...rest], out) {
  const l = current("robot_length_m") / 2, w = current("robot_width_m") / 2;
  return [l - a, out ? b - w : b + w, ...rest];
}
function mountNote() {
  const [f, r] = acrossFrame(mountVals(), true);
  const at = (v, plus, minus) => `${Math.abs(v).toFixed(3)} m ${v >= 0 ? plus : minus}`;
  return `<div class="card p-2.5 text-[11px] font-sans">
    <div>Measure from the front left corner of the frame, without bumpers. That puts the lens ${at(f, "ahead of", "behind")} the robot's center and ${at(r, "to the right", "to the left")} of it.</div>
    ${current("robot_size_measured") ? "" : `<div class="text-taupe-300 mt-1">The frame's length and width aren't set yet, so the center may be somewhere else. Enter them below, and turn on <i>Frame size is measured</i>.</div>`}</div>`;
}
function copyMount() {
  const [f, r, u, ro, p, y] = acrossFrame(mountVals(), true);
  const txt = `new Transform3d(\n        new Translation3d(${f.toFixed(4)}, ${r.toFixed(4)}, ${u.toFixed(4)}),\n        new Rotation3d(Degrees.of(${ro.toFixed(2)}), Degrees.of(${p.toFixed(2)}), Degrees.of(${y.toFixed(2)})))`;
  (navigator.clipboard ? navigator.clipboard.writeText(txt) : Promise.reject()).then(
    () => toast("Copied the camera mount as Java", "ok"),
    () => prompt("Copy:", txt));
}
let rig = null;
function mountTool() {
  if (!rig) { api("/api/rig").then((r) => { rig = r; if (page === "mount") renderPage(); }).catch(() => {}); return ""; }
  const dis = locked() ? "disabled" : "";
  const num = (i, k, v) => `<input class="fld !py-0.5" type="number" step="0.001" value="${v}" ${dis} onchange="rig.tags[${i}].${k}=parseFloat(this.value)"/>`;
  const job = lastJob && lastJob.name === "mount" ? lastJob : null;
  return `<div class="space-y-2">
    <div class="text-[10px] text-slate-400 uppercase tracking-wider">Mount calibration tool</div>
    <div class="card p-3 space-y-3">
      <p class="text-slate-500 text-[10px] font-sans leading-snug max-w-4xl">Put the robot square against fixed stops in front of a board with 3–4 tags at measured positions
        (${rig.origin === "front-left" ? "ahead of the frame's front edge, right of its left edge, and up from the floor" : "robot frame: origin at robot center on the floor, +X forward, +Y left, +Z up"}; yaw = direction the tag face points). The tool sweeps the strip, averages the
        corners and solves for the camera pose. Tag-to-tag accuracy matters most (3 mm ≈ 0.4°); robot squareness to the rig goes straight into the result and can't be detected.
        The pipeline is paused while it runs.</p>
      <table class="w-full max-w-3xl grid-t text-[10.5px]"><thead><tr><th>Tag ID</th>${rig.origin === "front-left" ? "<th>Ahead m</th><th>From left m</th><th>Up m</th>" : "<th>X m</th><th>Y m</th><th>Z m</th>"}<th>Yaw °</th><th>Pitch °</th><th></th></tr></thead><tbody>
        ${rig.tags.map((t, i) => `<tr><td>${num(i, "id", t.id)}</td><td>${num(i, "x", t.x)}</td><td>${rig.origin === "front-left" ? `<input class="fld !py-0.5" type="number" step="0.001" value="${-t.y || 0}" ${dis} onchange="rig.tags[${i}].y=-parseFloat(this.value)"/>` : num(i, "y", t.y)}</td><td>${num(i, "z", t.z)}</td><td>${num(i, "yaw_deg", t.yaw_deg)}</td><td>${num(i, "pitch_deg", t.pitch_deg || 0)}</td>
        <td><button class="text-slate-500 hover:text-rust-400" ${dis} onclick="rig.tags.splice(${i},1);renderPage()">${icon("delete", "icon-sm")}</button></td></tr>`).join("")}
      </tbody></table>
      <div class="flex flex-wrap items-end gap-3">
        <button class="btn" ${dis} onclick="rig.tags.push({id:rig.tags.length+1,x:0,y:0,z:0.5,yaw_deg:180,pitch_deg:0});renderPage()">+ Add tag</button>
        <label class="text-[10px] text-slate-500">Tag size m<input class="fld w-24" type="number" step="0.0001" value="${rig.tag_size_m}" ${dis} onchange="rig.tag_size_m=parseFloat(this.value)"/></label>
        <label class="text-[10px] text-slate-500">Position error m<input class="fld w-24" type="number" step="0.001" value="${rig.tag_position_error_m}" ${dis} onchange="rig.tag_position_error_m=parseFloat(this.value)"/></label>
        <label class="text-[10px] text-slate-500">Angle error °<input class="fld w-24" type="number" step="0.1" value="${rig.tag_angle_error_deg}" ${dis} onchange="rig.tag_angle_error_deg=parseFloat(this.value)"/></label>
        <label class="text-[10px] text-slate-500">Frames per strip<input class="fld w-24" type="number" id="mount-frames" value="150"/></label>
        <button class="btn btn-primary" ${dis || (ev && ev.job) ? "disabled" : ""} onclick="runMount()">${icon("play_arrow", "icon-sm")} Run calibration</button>
      </div>
      ${job ? jobView(job) + mountResult(job.result) : ""}
    </div></div>`;
}
async function runMount() {
  try {
    const d = await api("/api/jobs/mount", { method: "POST", body: { rig, frames: parseInt($("mount-frames").value, 10) || 150 } });
    lastJob = d.job; renderPage(); pollJob();
  } catch (e) { toast(e.message, "error"); }
}
function mountResult(r) {
  if (!r || !r.ok) return r && r.error ? `<div class="text-rust-400 text-[11px]">${esc(r.error)}</div>` : "";
  const names = ["Behind front edge m", "From left edge m", "Up m", "Roll °", "Pitch up °", "Yaw °"];
  const cur = mountVals();
  const measured = acrossFrame(r.measured, false);
  const warn = r.reproj > 0.5;
  return `<div class="space-y-2">
    <div class="text-[11px] ${warn ? "text-rust-400" : "text-sage-400"}">Reprojection RMS ${fmt(r.reproj)} px ${warn ? "— too high: a tag position or ID in the rig is probably wrong" : ""}${r.missing && r.missing.length ? ` · never saw tags ${r.missing.join(", ")}` : ""}</div>
    ${r.note ? `<div class="text-taupe-300 text-[10px]">${esc(r.note)}</div>` : ""}
    <table class="grid-t text-[10.5px] max-w-2xl w-full"><thead><tr><th></th><th>Measured</th><th>Current</th><th>Change</th><th>± (rig)</th></tr></thead><tbody>
      ${names.map((n, i) => `<tr><td class="text-slate-400">${n}</td><td class="text-silver-200">${fmt(measured[i], i < 3 ? 4 : 2)}</td><td>${fmt(cur[i], i < 3 ? 4 : 2)}</td><td>${(measured[i] - cur[i] >= 0 ? "+" : "") + fmt(measured[i] - cur[i], i < 3 ? 4 : 2)}</td><td class="text-slate-500">${fmt(r.sigma[i], i < 3 ? 4 : 2)}</td></tr>`).join("")}
    </tbody></table>
    ${r.leave_one_out && r.leave_one_out.length ? `<table class="grid-t text-[10px] max-w-2xl w-full"><thead><tr><th>Without tag</th><th>Δ pitch °</th><th>Δ yaw °</th><th>Δ roll °</th><th>Δ up cm</th><th>Reproj px</th></tr></thead><tbody>
      ${r.leave_one_out.map((l) => `<tr class="${l.flagged ? "text-rust-400" : ""}"><td>#${l.tag}${l.flagged ? " ← check this tag" : ""}</td><td>${fmt(l.pitch)}</td><td>${fmt(l.yaw)}</td><td>${fmt(l.roll)}</td><td>${fmt(l.up_cm, 1)}</td><td>${fmt(l.reproj)}</td></tr>`).join("")}</tbody></table>` : ""}
    <button class="btn btn-primary" ${locked() ? "disabled" : ""} onclick="applyMount()">Stage these values</button>
  </div>`;
}
function applyMount() {
  const measured = acrossFrame(lastJob.result.measured, false);
  MOUNT_KEYS.forEach((k, i) =>
    stage(k, Number(measured[i].toFixed(i < 3 ? 4 : 2))));
  toast("Mount values staged. Commit, then restart the pipeline.", "ok");
  renderPage();
}

// ------------------------------------------------------------------ calibration page
function latchTool() {
  const job = lastJob && lastJob.name === "latch" ? lastJob : null;
  return `<div class="space-y-2"><div class="text-[10px] text-slate-400 uppercase tracking-wider">Strip timing</div>
    <div class="card p-3 space-y-2">
      <p class="text-slate-500 text-[10px] font-sans max-w-4xl">Moves the strip back and forth, and checks that Lodestone knows where it was for every frame.
        Point the camera at something still with some detail, in good light. Takes about 20 s; the pipeline is paused while it runs.</p>
      <button class="btn btn-primary" ${locked() || (ev && ev.job) ? "disabled" : ""} onclick="runLatch()">${icon("play_arrow", "icon-sm")} Run strip timing</button>
      ${job ? jobView(job) + latchResult(job.result) : ""}
    </div></div>`;
}
function latchResult(r) {
  if (!r || r.checked == null) return "";
  const bad = r.wrong + r.torn + r.unclear;
  const effect = Math.round((r.old_us + r.new_us) / 2);
  const off = Math.abs(effect - r.used_us) > r.guard_us;
  return `<div class="text-[11px] ${bad ? "text-rust-400" : "text-sage-400"}">${bad} of ${r.checked} frames misplaced</div>
    <div class="text-[11px] ${off ? "text-rust-400" : "text-slate-400"}">Moves take effect ${effect} µs after they're sent; Lodestone uses ${r.used_us} ± ${r.guard_us} µs</div>
    ${off ? `<button class="btn btn-primary" ${locked() ? "disabled" : ""} onclick="stage('latch_offset_us', ${effect}); toast('Staged. Commit, then restart.', 'ok')">Stage ${effect} µs</button>` : ""}`;
}
async function runLatch() {
  try { const d = await api("/api/jobs/latch", { method: "POST", body: {} }); lastJob = d.job; renderPage(); pollJob(); }
  catch (e) { toast(e.message, "error"); }
}
// ChArUco lens calibration: live frame + progress are updated in place while it runs,
// so the page (and any field being edited) isn't rebuilt every poll.
const LENS_KEYS = [["fx", "fx", 2], ["fy", "fy", 2], ["cx", "cx", 2], ["cy", "cy", 2], ["k1", "dist_k1", 5],
  ["k2", "dist_k2", 5], ["p1", "dist_p1", 6], ["p2", "dist_p2", 6], ["k3", "dist_k3", 5]];
let lensTarget = 40, lensDetect = true, lensSound = true;
let audio = null;            // has to be made while handling a click
function beep(notes) {
  if (!lensSound || !audio) return;
  notes.forEach((hz, i) => {
    const o = audio.createOscillator(), g = audio.createGain(), t = audio.currentTime + 0.14 * i;
    o.frequency.value = hz;
    g.gain.setValueAtTime(0.3, t);
    g.gain.exponentialRampToValueAtTime(0.001, t + 0.13);
    o.connect(g).connect(audio.destination);
    o.start(t); o.stop(t + 0.14);
  });
}
function lensBeeps(prev, job) {
  const a = (prev && prev.progress) || {}, b = job.progress || {};
  if (job.state !== "running") beep(job.state === "done" ? [660, 880, 1320] : [330, 220]);
  else if ((b.views || 0) > (a.views || 0)) beep([1046]);
  else if (b.board && !a.board) beep([660, 990]);
}
function lensTool() {
  const job = lastJob && lastJob.name === "lens" ? lastJob : null;
  const running = job && job.state === "running";
  const boardPending = Object.keys(pending).some((k) => k.startsWith("charuco_"));
  const b = `${current("charuco_cols")}×${current("charuco_rows")} squares, ${current("charuco_square_mm")} / ${current("charuco_marker_mm")} mm, ${current("charuco_dict")}`;
  return `<div class="space-y-2"><div class="text-[10px] text-slate-400 uppercase tracking-wider">Lens calibration (ChArUco)</div>
    <div class="card p-3 space-y-3">
      <div class="text-slate-500 text-[10px] font-sans max-w-4xl leading-snug space-y-1">
        <p>1. Use any ChArUco board with 4x4, 5x5 or 6x6 markers, or print this one (<span class="text-silver-300">${esc(b)}</span>). Fix it to something <span class="text-silver-300">flat and stiff</span>. Its size in mm doesn't matter for the lens.</p>
        <p>2. Press Start and show the whole board. Two beeps mean it was recognized.</p>
        <p>3. Hold the board in the yellow frame, tilted as it says. Once it's <span class="text-silver-300">still for a moment</span>, it takes the picture by itself and beeps. Then move to the next spot.
          It stops at the target number of views, or press Compute now once coverage and tilt look good. The pipeline is paused while it runs.</p>
      </div>
      <div class="flex flex-wrap items-end gap-2">
        <a class="btn" href="/api/charuco.png" target="_blank" rel="noopener">${icon("download", "icon-sm")} Board PNG</a>
        <label class="text-[10px] text-slate-500">Target views<input class="fld w-20" type="number" id="lens-views" min="12" max="80" value="${lensTarget}" ${running ? "disabled" : ""} onchange="lensTarget=parseInt(this.value,10)||40"/></label>
        <label class="text-[10px] text-slate-500"><input type="checkbox" ${lensDetect ? "checked" : ""} ${running ? "disabled" : ""} onchange="lensDetect=this.checked"/> Recognize the board</label>
        <label class="text-[10px] text-slate-500"><input type="checkbox" ${lensSound ? "checked" : ""} onchange="lensSound=this.checked"/> Beep</label>
        <button class="btn btn-primary" ${locked() || boardPending || (ev && ev.job) || running ? "disabled" : ""} onclick="runLens()">${icon("play_arrow", "icon-sm")} Start</button>
        <button class="btn" ${running ? "" : "disabled"} onclick="finishLens()">Compute now</button>
        <button class="btn" ${running ? "" : "disabled"} onclick="cancelLens()">${icon("stop", "icon-sm")} Stop</button>
        ${boardPending ? `<span class="text-[10px] text-taupe-300">Commit the board settings first.</span>` : ""}
      </div>
      ${job ? `<div class="grid grid-cols-1 xl:grid-cols-[minmax(0,3fr)_minmax(0,2fr)] gap-3">
        <div class="bg-surface-container-lowest border border-border aspect-[8/5] flex items-center justify-center overflow-hidden">
          <img id="lens-frame" class="w-full h-full object-contain hidden" alt="Lens calibration frame" ${running ? "" : `src="/api/lens/frame.jpg?t=${job.finished || 0}" onload="this.classList.remove('hidden');$('lens-frame-none').classList.add('hidden')"`}/>
          <span id="lens-frame-none" class="text-[10px] text-slate-600">${running ? "waiting for the first frame…" : "no frame"}</span></div>
        <div class="space-y-2" id="lens-progress">${lensProgress(job)}</div></div>
        ${jobView(job)}${lensResult(job.result)}` : ""}
    </div></div>`;
}
function lensProgress(job) {
  const p = job.progress;
  if (!p) return `<div class="text-[10px] text-slate-500">${job.state === "running" ? "starting…" : ""}</div>`;
  const g = p.coverage || [];
  const cells = g.map((row) => row.map((n) => `<div class="h-4 border border-border ${n >= 2 ? "bg-sage-600/70" : n ? "bg-sage-600/35" : "bg-transparent"}" title="${n} view(s)"></div>`).join("")).join("");
  const ok = (c) => c ? "text-sage-400" : "text-taupe-300";
  const big = (text, size, color) => `<div class="${color}" style="font-size:${size}px;line-height:1.25">${esc(text)}</div>`;
  return `${big(p.msg || "", 28, "text-silver-200")}${p.next && job.state === "running" ? big(p.next, 20, "text-taupe-300") : ""}
    <table class="grid-t text-[10.5px] w-full"><tbody>
      <tr><td class="text-slate-400">Views</td><td class="${ok(p.views >= 20)}">${p.views} / ${p.target}</td></tr>
      <tr><td class="text-slate-400">Coverage</td><td class="${ok(p.coverage_frac >= 0.7)}">${Math.round(100 * p.coverage_frac)}% of the image</td></tr>
      <tr><td class="text-slate-400">Tilted ≥ 15°</td><td class="${ok(p.tilted >= 6)}">${p.tilted} view(s)${p.views < 8 ? " <span class='text-slate-600'>(rough until 8 views)</span>" : ""}</td></tr>
      ${p.board ? `<tr><td class="text-slate-400">Board</td><td>${esc(p.board)}</td></tr>` : ""}
    </tbody></table>
    <div class="text-[10px] text-slate-500">Image coverage (views per cell)</div>
    <div class="grid gap-px" style="grid-template-columns:repeat(${g[0] ? g[0].length : 8},minmax(0,1fr))">${cells}</div>`;
}
function lensResult(r) {
  if (!r) return "";
  if (!r.ok) return `<div class="text-rust-400 text-[11px]">${esc(r.error || "calibration failed")}</div>`;
  const std = r.std || {};
  const bad = r.warnings && r.warnings.length;
  return `<div class="space-y-2">
    <div class="text-[11px] ${r.rms > 0.6 ? "text-rust-400" : "text-sage-400"}">Reprojection RMS ${fmt(r.rms, 3)} px from ${r.views} views${r.dropped ? ` (${r.dropped} outlier view(s) dropped)` : ""} · HFOV ${fmt(r.hfov_deg, 1)}° · k3 ${r.k3_fitted ? "fitted" : "held at 0 (edges not covered enough)"}</div>
    ${bad ? `<ul class="text-[10.5px] text-taupe-300 list-disc pl-4 space-y-0.5">${r.warnings.map((w) => `<li>${esc(w)}</li>`).join("")}</ul>` : ""}
    <table class="grid-t text-[10.5px] max-w-2xl w-full"><thead><tr><th></th><th>Measured</th><th>±</th><th>Current</th></tr></thead><tbody>
      ${LENS_KEYS.map(([k, key, d]) => `<tr><td class="text-slate-400">${esc(byKey[key].label)}</td><td class="text-silver-200">${fmt(r[k], d)}</td><td class="text-slate-500">${std[k] != null ? fmt(std[k], 2) : ""}</td><td>${fmt(current(key), d)}</td></tr>`).join("")}
    </tbody></table>
    <button class="btn btn-primary" ${locked() ? "disabled" : ""} onclick="applyLens()">Stage these values</button>
  </div>`;
}
const LENS_MIN_VIEWS = 12;   // = MIN_VIEWS in lens_calibration
async function runLens() {
  try {
    const n = lensTarget = parseInt($("lens-views").value, 10) || 40;
    audio = audio || new (window.AudioContext || window.webkitAudioContext)();
    audio.resume();
    const d = await api("/api/jobs/lens", { method: "POST", body: { views: n, detect: lensDetect } });
    lastJob = d.job; renderPage(); pollJob();
  } catch (e) { toast(e.message, "error"); }
}
async function finishLens() {
  const v = lastJob && lastJob.progress ? lastJob.progress.views : 0;
  if (v < LENS_MIN_VIEWS) { toast(`${v} view(s) so far; Compute needs at least ${LENS_MIN_VIEWS}. Keep going, or press Stop.`, "error"); return; }
  try { const d = await api("/api/jobs/finish", { method: "POST", body: {} }); lastJob = d.job; }
  catch (e) { toast(e.message, "error"); }
}
async function cancelLens() {
  try { const d = await api("/api/jobs/cancel", { method: "POST", body: {} }); lastJob = d.job; }
  catch (e) { toast(e.message, "error"); }
}
function applyLens() {
  const r = lastJob.result;
  LENS_KEYS.forEach(([k, key, d]) => stage(key, Number(r[k].toFixed(d + 2))));
  stage("intrinsics_calibrated", true);
  Object.entries(r.board || {}).forEach(([key, v]) => { if (v !== current(key)) stage(key, v); });
  toast("Lens values staged. Commit, then restart the pipeline.", "ok");
  renderPage();
}
let lensImgBusy = false;
function updateLensLive() {           // in-place refresh while the lens tool runs
  const p = $("lens-progress");
  if (p) p.innerHTML = lensProgress(lastJob);
  const log = $("job-log");
  if (log) { const atEnd = log.scrollHeight - log.scrollTop - log.clientHeight < 8; log.textContent = (lastJob.log || []).slice(-120).join("\n"); if (atEnd) log.scrollTop = log.scrollHeight; }
  const img = $("lens-frame");
  if (!img || lensImgBusy || !lastJob.progress) return;
  lensImgBusy = true;
  const pre = new Image();            // swap only once loaded: no flicker, no broken-image icon
  pre.onload = () => { lensImgBusy = false; const el = $("lens-frame"); if (el) { el.src = pre.src; el.classList.remove("hidden"); const n = $("lens-frame-none"); if (n) n.classList.add("hidden"); } };
  pre.onerror = () => { lensImgBusy = false; };
  pre.src = "/api/lens/frame.jpg?t=" + Date.now();
}
function jobView(job) {
  const st = job.state === "running" ? "text-taupe-300" : job.state === "done" ? "text-sage-400" : job.state === "cancelled" ? "text-slate-400" : "text-rust-400";
  return `<div class="space-y-1"><div class="text-[10px]"><span class="${st}">${job.state.toUpperCase()}</span> <span class="text-slate-600">${esc(job.cmd || "")}</span></div>
    <pre class="bg-surface-container-lowest border border-border p-2 text-[10px] text-slate-400 max-h-56 overflow-auto custom-scrollbar whitespace-pre-wrap" id="job-log">${esc((job.log || []).slice(-120).join("\n"))}</pre></div>`;
}
async function pollJob() {
  try {
    const d = await api("/api/jobs");
    const prev = lastJob;
    lastJob = d.job;
    if (lastJob && lastJob.name === "lens" && prev && prev.state === "running") lensBeeps(prev, lastJob);
    const live = page === "calib" && lastJob && lastJob.name === "lens" && lastJob.state === "running" &&
      prev && prev.state === "running" && $("lens-progress");
    if (live) updateLensLive();
    else if (["mount", "calib"].includes(page)) renderPage();
    if (lastJob && lastJob.state === "running") setTimeout(pollJob, lastJob.name === "lens" ? 300 : 700);
    else if (lastJob && prev && prev.state === "running")
      toast(lastJob.state === "failed" && lastJob.result && lastJob.result.error ? `${lastJob.name} failed: ${lastJob.result.error}`
            : `${lastJob.name} ${lastJob.state}`, lastJob.state === "done" ? "ok" : lastJob.state === "cancelled" ? "info" : "error");
  } catch (e) { setTimeout(pollJob, 2000); }
}

// ------------------------------------------------------------------ system page
function systemPanel() {
  return `<div class="grid grid-cols-1 xl:grid-cols-2 gap-3">
    <div class="card p-3 space-y-2"><div class="flex justify-between items-center"><span class="text-[10px] text-slate-400 uppercase tracking-wider">Pipeline process</span>
      <span class="flex gap-1.5"><button class="btn" ${locked() ? "disabled" : ""} onclick="pipeline('restart')">${icon("restart_alt", "icon-sm")} Restart</button>
      <button class="btn" ${locked() ? "disabled" : ""} onclick="pipeline('stop')">${icon("stop", "icon-sm")} Stop</button>
      <button class="btn" ${locked() ? "disabled" : ""} onclick="pipeline('start')">${icon("play_arrow", "icon-sm")} Start</button></span></div>
      <div id="sys-proc" class="text-[10px] text-slate-500">—</div>
      <pre id="sys-plog" class="bg-surface-container-lowest border border-border p-2 text-[10px] text-slate-400 h-48 overflow-auto custom-scrollbar whitespace-pre-wrap"></pre></div>
    <div class="card p-3 space-y-2"><span class="text-[10px] text-slate-400 uppercase tracking-wider">Device</span><div id="sys-info" class="text-[10.5px] space-y-1">—</div>
      <div class="flex gap-2 pt-2 border-t border-border-subtle"><a class="btn" href="/api/settings/export">${icon("download", "icon-sm")} Export settings</a>
      <label class="btn cursor-pointer ${locked() || readOnly() ? "pointer-events-none opacity-50" : ""}">${icon("upload", "icon-sm")} Import settings<input type="file" accept=".json" class="hidden" onchange="importSettings(this)"/></label></div></div>
    <div class="card p-3 space-y-2 xl:col-span-2"><div class="flex justify-between items-center"><span class="text-[10px] text-slate-400 uppercase tracking-wider">Telemetry sessions</span><span id="sys-tdir" class="text-[10px] text-slate-500"></span></div><div id="sys-logs" class="text-[10.5px] max-h-80 overflow-auto custom-scrollbar">—</div>
      <pre id="sys-report" class="hidden bg-surface-container-lowest border border-border p-2 text-[10px] text-silver-300 max-h-[32rem] overflow-auto custom-scrollbar whitespace-pre"></pre></div>
  </div>`;
}
async function refreshSystem() {
  try {
    const [s, p, l] = await Promise.all([api("/api/system"), api("/api/pipeline"), api("/api/telemetry")]);
    if (page !== "system") return;
    $("sys-proc").innerHTML = p.supervised
      ? `${p.running ? `<span class="text-sage-400">running</span> · pid ${p.pid}` : `<span class="text-rust-400">stopped</span>`} · restarts ${p.restarts}${p.last_exit != null ? ` · last exit code ${p.last_exit}` : ""}`
      : `<span class="text-taupe-300">attached</span>: the pipeline is started outside the web server, so it can't be restarted from here.`;
    const plog = $("sys-plog"); plog.textContent = (p.log || []).join("\n"); plog.scrollTop = plog.scrollHeight;
    const gb = (b) => (b / 1e9).toFixed(1) + " GB";
    $("sys-info").innerHTML = [
      ["Host", s.hostname], ["Lodestone", `v${s.version}`],
      ["CPU load", (s.cpu || []).map((c, i) => `<span class="${i === (values.cpu_core ?? 3) ? "text-taupe-300" : ""}">c${i} ${c.toFixed(0)}%</span>`).join(" · ")],
      ["Memory", s.mem_total ? `${gb(s.mem_total - s.mem_available)} / ${gb(s.mem_total)}` : "—"],
      ["Disk free", `${gb(s.disk_free)} / ${gb(s.disk_total)}`], ["Settings file", s.settings_path],
      ["Tag detector", "NAPA, by Zachary Wilson"],
      ["Licenses", `<a class="underline" href="/licenses.txt" target="_blank" rel="noopener">GPL-3.0, and others</a>`],
    ].map(([k, v]) => `<div class="kv"><span class="text-slate-500 whitespace-nowrap">${k}</span><span class="text-silver-300 text-right truncate">${v}</span></div>`).join("");
    $("sys-tdir").textContent = l.dir;
    const mb = (b) => (b / 1e6).toFixed(1) + " MB";
    const hms = (s) => s == null ? "—" : s >= 3600 ? `${(s / 3600).toFixed(1)} h` : s >= 60 ? `${(s / 60).toFixed(1)} min` : `${s.toFixed(0)} s`;
    $("sys-logs").innerHTML = l.sessions.length ? `<table class="grid-t w-full"><thead><tr><th>Session</th><th>Length</th><th>Frames</th><th>Published</th><th>Matches</th><th>Ended</th><th>Size</th><th></th></tr></thead><tbody>${l.sessions.map((f) =>
      `<tr><td>${esc(f.id)}${f.camera === "sim" ? ` <span class="text-slate-600">sim</span>` : ""}</td><td>${hms(f.duration_s)}</td><td>${f.frames ?? "—"}</td><td>${f.published ?? "—"}</td>
       <td>${esc((f.matches || []).join(" ")) || "—"}</td>
       <td>${f.live ? `<span class="text-sage-400">recording</span>` : `<span class="${["crash", "camera_closed"].includes(f.end) || f.errors ? "text-rust-400" : ""}">${esc(f.end || "killed")}${f.errors ? ` · ${f.errors} err` : ""}</span>`}</td>
       <td>${mb(f.bytes)}</td>
       <td class="whitespace-nowrap"><button class="text-slate-400 hover:text-silver-200" title="Report" onclick="showReport('${esc(f.id)}')">${icon("terminal", "icon-sm")}</button>
       <a class="text-slate-400 hover:text-silver-200 ml-2" title="Download (.tar)" href="/api/telemetry/${encodeURIComponent(f.id)}.tar">${icon("download", "icon-sm")}</a>
       <button class="text-slate-500 hover:text-rust-400 ml-2" title="Delete" ${locked() || f.live ? "disabled" : ""} onclick="deleteSession('${esc(f.id)}')">${icon("delete", "icon-sm")}</button></td></tr>`).join("")}</tbody></table>`
      : `<span class="text-slate-500">No recordings. Lodestone records each run while <i>Record telemetry</i> is on.</span>`;
  } catch (e) { /* page changed or server down */ }
}
async function pipeline(action) {
  try { await api("/api/pipeline", { method: "POST", body: { action } }); toast(`Pipeline ${action} requested`, "ok"); }
  catch (e) { toast(e.message, "error"); }
  setTimeout(() => page === "system" && refreshSystem(), 800);
}
async function showReport(id) {
  const el = $("sys-report");
  el.classList.remove("hidden");
  el.textContent = `Reading ${id}…`;
  try { const d = await api(`/api/telemetry/${encodeURIComponent(id)}/report`); el.textContent = d.text; }
  catch (e) { el.textContent = "No report: " + e.message; }
}
async function deleteSession(id) {
  if (!confirm(`Delete telemetry session ${id}?`)) return;
  try { await api("/api/telemetry/" + encodeURIComponent(id), { method: "DELETE" }); refreshSystem(); }
  catch (e) { toast(e.message, "error"); }
}
async function importSettings(input) {
  const f = input.files[0];
  if (!f) return;
  try {
    const obj = JSON.parse(await f.text());
    const d = await api("/api/settings/import", { method: "POST", body: { values: obj } });
    values = d.values; pending = {}; toast("Settings imported. Restart the pipeline to apply everything.", "ok"); renderPage();
  } catch (e) { toast("Import failed: " + e.message, "error"); }
}

// ------------------------------------------------------------------ field drawing
// WPILib 2027's field: from the center, +X toward the blue wall. Drawn with blue on the left.
function fieldTransform(canvas, pad = 14) {
  const dpr = window.devicePixelRatio || 1;
  const w = canvas.clientWidth, h = canvas.clientHeight;
  if (canvas.width !== Math.round(w * dpr) || canvas.height !== Math.round(h * dpr)) {
    canvas.width = Math.round(w * dpr); canvas.height = Math.round(h * dpr);
  }
  const L = field ? field.length : 16.541, W = field ? field.width : 8.069;
  const s = Math.min((w - 2 * pad) / L, (h - 2 * pad) / W);
  const ox = (w - L * s) / 2, oy = (h - W * s) / 2;
  const ctx = canvas.getContext("2d");
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  return { ctx, s, X: (x) => ox + (L / 2 - x) * s, Y: (y) => oy + (W / 2 + y) * s, L, W, w, h, ox, oy };
}
function drawFieldBase(T, highlight = new Set(), disabled = new Set(), tags = field ? field.tags : []) {
  const { ctx, s, X, Y, L, W, ox, oy } = T;
  ctx.clearRect(0, 0, T.w, T.h);
  ctx.fillStyle = "#121518"; ctx.fillRect(ox, oy, L * s, W * s);
  ctx.strokeStyle = "#1c2025"; ctx.lineWidth = 1;
  const line = (x0, y0, x1, y1) => { ctx.beginPath(); ctx.moveTo(x0, y0); ctx.lineTo(x1, y1); ctx.stroke(); };
  for (let x = -Math.floor(L / 2); x <= L / 2; x++) line(X(x), oy, X(x), oy + W * s);
  for (let y = -Math.floor(W / 2); y <= W / 2; y++) line(ox, Y(y), ox + L * s, Y(y));
  ctx.strokeStyle = "#343c46"; ctx.setLineDash([4, 4]);
  line(X(0), oy, X(0), oy + W * s); ctx.setLineDash([]);
  ctx.strokeStyle = "#262b31"; ctx.strokeRect(ox, oy, L * s, W * s);
  ctx.fillStyle = "rgba(90,120,170,0.10)"; ctx.fillRect(ox, oy, 0.6 * s, W * s);
  ctx.fillStyle = "rgba(170,90,80,0.10)"; ctx.fillRect(ox + (L - 0.6) * s, oy, 0.6 * s, W * s);
  ctx.font = "9px JetBrains Mono"; ctx.textAlign = "center";
  for (const t of tags) {
    const off = disabled.has(t.id), hi = highlight.has(t.id);
    const a = (t.yaw * Math.PI) / 180;
    ctx.strokeStyle = off ? "#343c46" : hi ? "#7d9b82" : "#616972";
    ctx.lineWidth = hi ? 2 : 1.2;
    const hx = Math.sin(a) * 0.12, hy = -Math.cos(a) * 0.12;   // tag face extent (perpendicular to normal)
    ctx.beginPath(); ctx.moveTo(X(t.x - hx), Y(t.y - hy)); ctx.lineTo(X(t.x + hx), Y(t.y + hy)); ctx.stroke();
    ctx.beginPath(); ctx.moveTo(X(t.x), Y(t.y)); ctx.lineTo(X(t.x + Math.cos(a) * 0.18), Y(t.y + Math.sin(a) * 0.18)); ctx.stroke();
    if (s > 30 || hi) { ctx.fillStyle = off ? "#343c46" : hi ? "#7d9b82" : "#495058"; ctx.fillText(t.id, X(t.x + Math.cos(a) * 0.38), Y(t.y + Math.sin(a) * 0.38) + 3); }
  }
}
function drawRobot(T, p, color, dashed, fill) {
  const { ctx, s, X, Y } = T;
  const half = 0.42 * s;
  ctx.save(); ctx.translate(X(p.x), Y(p.y)); ctx.rotate(Math.PI - p.theta);
  ctx.strokeStyle = color; ctx.lineWidth = 1.5; ctx.setLineDash(dashed ? [3, 3] : []);
  if (fill) { ctx.fillStyle = fill; ctx.fillRect(-half, -half, 2 * half, 2 * half); }
  ctx.strokeRect(-half, -half, 2 * half, 2 * half);
  ctx.setLineDash([]); ctx.beginPath(); ctx.moveTo(0, 0); ctx.lineTo(half * 1.25, 0); ctx.stroke();
  ctx.restore();
}
function drawField() {
  const c = $("field");
  if (!c || page !== "dash") return;
  const T = fieldTransform(c);
  const st = ev && ev.status;
  const pose = st && st.pose && st.pose.age_ms < 500 ? st.pose : null;
  // Bench mode measures from the tag as if it were in the middle of the field, facing +x
  // (Layout::any_tag), so the real field's tags would only mislead.
  const bench = !!(st && st.bench);
  const tags = bench ? (pose ? pose.tags : []).map((id) => ({ id, x: 0, y: 0, yaw: 0 })) : field ? field.tags : [];
  $("field-note").textContent = bench ? "· bench mode: your tag is drawn in the middle" : "· measured from the center";
  drawFieldBase(T, new Set(pose ? pose.tags : []), new Set(bench ? [] : values.disabled_tags || []), tags);
  const { ctx, X, Y } = T;
  if (st && st.robot && st.robot.age_ms < 1000) drawRobot(T, st.robot, "#6b8870", true, "rgba(107,136,112,0.10)");
  if (pose) {
    {                     // sight lines to the tags used
      ctx.strokeStyle = "rgba(158,141,116,0.6)"; ctx.setLineDash([3, 3]); ctx.lineWidth = 1;
      for (const id of pose.tags) {
        const t = tags.find((q) => q.id === id);
        if (t) { ctx.beginPath(); ctx.moveTo(X(pose.x), Y(pose.y)); ctx.lineTo(X(t.x), Y(t.y)); ctx.stroke(); }
      }
      ctx.setLineDash([]);
    }
    drawRobot(T, pose, "#9e8d74", false, "rgba(136,121,99,0.25)");
  }
}
function drawFieldPreview() {
  const c = $("field-preview");
  if (!c) return;
  drawFieldBase(fieldTransform(c), new Set(), new Set(current("disabled_tags") || []));
}

// ------------------------------------------------------------------ dashboard
// Integration view: is it running, is it reaching the robot, does it agree
// with the robot's own pose. Each check: [state, label, value, detail, fix page].
function setText(id, v) { const e = $(id); if (e && e.textContent !== String(v)) e.textContent = v; }
function renderTicker() {
  const st = ev && ev.status;
  const on = !!st;
  $("tk-dot").style.background = on ? "#6b8870" : "#495058";
  setText("tk-name", values.device_name || "lodestone");
  setText("tk-state", on ? st.state_name : ev && ev.pipeline && ev.pipeline.running ? "starting" : "offline");
  setText("tk-pps", on && st.pps != null ? st.pps.toFixed(0) : "—");
  setText("tk-lat", on && st.pose_lat_p50 != null ? `${st.pose_lat_p50.toFixed(1)} ms` : "—");
  setText("tk-fps", on ? st.fps.toFixed(0) : "—");
  setText("tk-temp", on ? `${st.temp_c.toFixed(0)}°C` : "—");
  const ntok = on && st.nt.connected;
  $("tk-nt").className = ntok ? "text-sage-500" : "text-rust-400";
  setText("tk-server", on ? st.nt.server : "—");
  setText("tk-offset", ntok ? (st.nt.offset_ms != null ? "(time synced)" : "(no time sync)") : on ? "(no robot)" : "");
  $("hd-restart").classList.toggle("hidden", !(ev && ev.restart_pending));
  $("hd-restart").classList.toggle("flex", !!(ev && ev.restart_pending));
  if (ev && values.competition_lock !== ev.locked) { values.competition_lock = ev.locked; syncHeader(); }
  if (feedOn) renderFeedInfo();
}

// ------------------------------------------------------------------ live feed on settings pages
let feedOn = false, feedTimer = null;
const feedCanvas = document.createElement("canvas");
function setPageFeed(on) {
  if (on === feedOn) return;
  feedOn = on;
  $("page-feed").classList.toggle("hidden", !on);
  const img = $("page-preview");
  clearInterval(feedTimer);
  if (on) {
    img.onerror = () => { if (feedOn) setTimeout(() => { if (feedOn) img.src = "/api/preview.mjpg?t=" + Date.now(); }, 2000); };
    img.src = "/api/preview.mjpg?t=" + Date.now();
    feedTimer = setInterval(feedStats, 1000);
    renderFeedInfo();
  } else {
    img.onerror = null;
    img.src = "data:,";             // closes the MJPEG connection
  }
}
function renderFeedInfo() {
  const st = ev && ev.status;
  const on = !!st;
  $("feed-dot").style.background = on ? STATE_COLORS[st.state] : "#495058";
  $("feed-none").classList.toggle("hidden", on);
  $("page-preview").classList.toggle("invisible", !on);   // don't show a stale frame
  if (!on) setText("feed-none", ev && ev.pipeline && ev.pipeline.running ? "Pipeline starting (waiting for camera)…" : "Waiting for the pipeline…");
  const pinned = !!(st && st.strip_pinned);
  const b = $("feed-pin");
  b.innerHTML = `${icon(pinned ? "lock" : "lock_open", "icon-sm")}<span>${pinned ? "Strip pinned" : "Pin strip"}</span>`;
  b.className = "btn !py-0 !text-[10px]" + (pinned ? " !border-taupe-500/70 !text-taupe-300" : "");
  b.disabled = !on || locked() || readOnly();
  setText("feed-sub", on ? `rows ${st.strip_y}–${st.strip_y + 299}${pinned ? " (pinned)" : ""} · ${st.state_name} · ${st.fps.toFixed(0)} fps → ${(st.pps ?? 0).toFixed(0)} pps · exp ${st.exposure_us.toFixed(0)} µs` : "offline");
}
async function togglePin() {
  const pinned = !!(ev && ev.status && ev.status.strip_pinned);
  const ch = { strip_pin: !pinned };
  if (!pinned && ev && ev.status) ch.strip_pin_y = ev.status.strip_y;   // pin where it is now
  await setNow(ch);
  if (page === "cam") renderPage();
}
function feedStats() {
  const img = $("page-preview");
  if (!feedOn || !(ev && ev.status) || !img.naturalWidth) { setText("feed-mean", "—"); setText("feed-clip", "—"); return; }
  const w = 320, h = Math.max(1, Math.round(320 * img.naturalHeight / img.naturalWidth));
  feedCanvas.width = w; feedCanvas.height = h;
  const g = feedCanvas.getContext("2d", { willReadFrequently: true });
  try {
    g.drawImage(img, 0, 0, w, h);
    const px = g.getImageData(0, 0, w, h).data;
    let sum = 0, clip = 0;
    for (let i = 0; i < px.length; i += 4) { sum += px[i]; if (px[i] >= 250) clip++; }
    const n = px.length / 4;
    setText("feed-mean", (sum / n).toFixed(0));
    setText("feed-clip", `${(100 * clip / n).toFixed(1)}%`);
  } catch (e) { setText("feed-mean", "—"); setText("feed-clip", "—"); }
}
const CHK = { ok: ["#6b8870", "text-sage-400"], warn: ["#9e8d74", "text-taupe-300"],
              bad: ["#c9826b", "text-rust-400"], off: ["#495058", "text-slate-400"] };
function check(id, state, label, value, detail, fix) {
  const [dot, cls] = CHK[state];
  const html = `<div class="flex items-center justify-between text-[10px]"><span class="text-slate-400 font-medium flex items-center gap-1.5"><span class="dot" style="background:${dot}"></span>${label}</span>${fix ? `<a class="text-slate-500 hover:text-silver-300 cursor-pointer" onclick="go('${fix[0]}')">${fix[1]} →</a>` : ""}</div>
    <div class="text-[15px] font-medium ${cls} truncate">${value}</div>
    <div class="text-[10px] text-slate-500 leading-snug min-h-[2.5em]">${detail}</div>`;
  const el = $(id);
  if (el.innerHTML !== html) el.innerHTML = html;
}
function pipelineDown() {
  if (!(ev && ev.pipeline && ev.pipeline.supervised)) return "Pipeline not running";
  return ev.pipeline.running ? "Pipeline starting (waiting for the camera)" : "Pipeline stopped";
}
function renderDash() {
  renderTicker();
  const st = ev && ev.status;
  const on = !!st;
  const team = values.team || "?";
  const problems = [];      // [text, fix page, fix label], most basic first

  // camera
  if (!on) {
    check("chk-cam", "bad", "Camera", "Not running", esc(pipelineDown()), ["system", "System"]);
    problems.push([pipelineDown(), "system", "System"]);
  } else if (st.fps < 50) {
    check("chk-cam", "bad", "Camera", `${st.fps.toFixed(0)} fps`, "Too slow: expect ~350 fps. Check the camera cable and driver.", ["cam", "Camera"]);
    problems.push(["Camera is running slowly", "cam", "Camera"]);
  } else {
    check("chk-cam", "ok", "Camera", `${st.fps.toFixed(0)} fps`, st.camera.backend === "sim" ? "Simulated camera" : `OV9281 on ${esc(st.camera.device)}`, null);
  }

  if (on && st.bench) problems.push(["Bench mode: follows any tag and measures from it. Not for a robot.", null, null]);

  if (on && st.bench_ended) problems.push([st.bench_ended === "match" ? "Bench mode ended: the robot is connected to a match system" : "Bench mode ended: Lodestar isn't connected", null, null]);

  // robot connection
  const nt = on ? st.nt : null;
  if (!on) check("chk-robot", "off", "Robot connection", "—", "", null);
  else if (st.bench && !values.team) check("chk-robot", "off", "Robot connection", "Not needed", "Bench mode works without a robot.", null);
  else if (!values.team) {
    check("chk-robot", "bad", "Robot connection", "Team number not set", "Set your team number so the camera can find the robot.", ["net", "Network"]);
    problems.push(["Team number not set", "net", "Network"]);
  }
  else if (!nt.connected) {
    check("chk-robot", "bad", "Robot connection", "Not connected", `Looking for the robot at ${esc(nt.server)} (team ${esc(team)}). Is the robot on and on the same network?`, ["net", "Network"]);
    problems.push([`Not connected to the robot (looking for ${nt.server})`, "net", "Network"]);
  } else if (nt.offset_ms == null) {
    check("chk-robot", "warn", "Robot connection", "Connected", `${esc(nt.server)} · clocks not synced yet, so pose timestamps can't be converted to robot time`, ["net", "Network"]);
    problems.push(["Connected, but the clocks aren't synced yet", "net", "Network"]);
  } else {
    check("chk-robot", "ok", "Robot connection", "Connected", `${esc(nt.server)} · clocks synced${nt.udp ? ` · fast path UDP ${nt.udp.port}` : ""}`, null);
  }

  // poses
  const pps = on && st.pps != null ? st.pps : 0;
  const lat = on && st.pose_lat_p50 != null ? `latency ${st.pose_lat_p50.toFixed(1)} ms` : "";
  if (!on) check("chk-poses", "off", "Poses to the robot", "—", "", null);
  else if (pps > 0) {
    const where = nt.connected ? "sent to the robot" : "computed, but no robot to send them to";
    check("chk-poses", nt.connected ? "ok" : "warn", "Poses to the robot", `${pps.toFixed(0)} / s`, `${where}${lat ? " · " + lat : ""}`, null);
  } else {
    const rejected = st.rejects && st.rejects.no_tag_pose > 0;
    const why = rejected ? "Tags seen, but they put the robot off the floor or off the field. Check the camera mount, or use bench mode for a loose tag."
      : st.state === 4 ? "No tags in view: the strip is sweeping to find one." : "Tags seen but no pose yet (too far, too small, or held for confirmation).";
    check("chk-poses", "warn", "Poses to the robot", "0 / s", why, null);
    problems.push([rejected ? "Tags seen, but their poses don't fit a robot on the field" : st.state === 4 ? "No AprilTags in view" : "Tags in view but no poses yet", null, null]);
  }

  // a mount that's all defaults, the robot's center on the floor, means nobody measured it
  const mountSet = MOUNT_KEYS.some(k => values[k] !== defaults[k]);
  if (on && !mountSet && !st.bench) problems.push(["Camera mount not set: poses will be wrong", "mount", "Mount"]);
  if (on && mountSet && !values.robot_size_measured && !st.bench) problems.push(["Frame size not set: poses may be off", "mount", "Mount"]);

  // agreement with the robot's own pose (catches a wrong camera mount)
  const p = on && st.pose && st.pose.age_ms < 500 ? st.pose : null;
  const r = on && st.robot && st.robot.age_ms < 1000 ? st.robot : null;
  if (!on) check("chk-match", "off", "Matches robot pose", "—", "", null);
  else if (st.bench) check("chk-match", "off", "Matches robot pose", "Not checked", "There's no robot pose to compare with in bench mode.", null);
  else if (!mountSet) check("chk-match", "bad", "Camera mount", "Not set", "Enter where the camera sits on the robot. Until then the poses are wrong.", ["mount", "Mount"]);
  else if (!r) check("chk-match", "off", "Matches robot pose", "No robot pose", "The robot isn't publishing its pose. Optional, but it lets you check the camera mount here.", ["mount", "Mount"]);
  else if (!p) check("chk-match", "off", "Matches robot pose", "Waiting", "Needs a Lodestone pose (a tag in view).", null);
  else {
    const dcm = Math.hypot(p.x - r.x, p.y - r.y) * 100;
    const ddeg = Math.abs(deg(Math.atan2(Math.sin(p.theta - r.theta), Math.cos(p.theta - r.theta))));
    const state = dcm < 15 && ddeg < 3 ? "ok" : dcm < 40 && ddeg < 8 ? "warn" : "bad";
    check("chk-match", state, "Matches robot pose", `${dcm.toFixed(0)} cm · ${ddeg.toFixed(1)}°`,
      state === "ok" ? "Lodestone and the robot agree." : "Off by more than expected: check the camera mount position and angles, and that the robot's own pose is right.",
      state === "ok" ? null : ["mount", "Mount"]);
    if (state === "bad") problems.push(["Lodestone disagrees with the robot's pose: check the camera mount", "mount", "Mount"]);
  }

  // verdict
  const v = problems[0];
  const ok = !v;
  const box = $("dash-verdict");
  box.className = "border px-3 py-2 flex items-center justify-between gap-3 text-[12px] " +
    (ok ? "border-sage-600/60 bg-[#151b17]" : on ? "border-taupe-500/60 bg-[#1b1915]" : "border-rust-500/60 bg-[#1f1a17]");
  $("dash-verdict-dot").style.background = ok ? "#6b8870" : on ? "#9e8d74" : "#c9826b";
  setText("dash-verdict-text", ok ? `Working: sending ${pps.toFixed(0)} poses/s to the robot` : v[0]);
  const act = ok || !v[1] ? "" : `<button class="btn" onclick="go('${v[1]}')">${v[2]} →</button>`;
  if ($("dash-verdict-act").innerHTML !== act) $("dash-verdict-act").innerHTML = act;

  // camera panel
  $("no-preview").classList.toggle("hidden", on);
  $("preview").classList.toggle("invisible", !on || !previewGood);   // no stale frame, no broken-image icon
  $("strip-band").classList.toggle("invisible", !on);
  if (on) {
    $("strip-band").style.top = (st.strip_y / 800) * 100 + "%";
    setText("strip-label", `rows ${st.strip_y}–${st.strip_y + 299}`);
  }
  if (!on) setText("no-preview", pipelineDown() + "…");
  setText("dash-cam-sub", on ? `${STATE_LABELS[st.state]}${st.strip_pinned ? " · strip pinned" : ""}` : "—");
  const dets = ev && ev.frame ? ev.frame.dets : [];
  const tags = dets.length ? "Tags in view: " + dets.map((d) => {
    const c = d.c; const side = (Math.hypot(c[0][0] - c[1][0], c[0][1] - c[1][1]) + Math.hypot(c[1][0] - c[2][0], c[1][1] - c[2][1])) / 2;
    return `<span class="text-silver-300">#${d.id}</span> <span class="text-slate-600">${side.toFixed(0)} px</span>`; }).join(" · ")
    : on ? "No tags in view" : "—";
  if ($("dash-tags").innerHTML !== tags) $("dash-tags").innerHTML = tags;

  const tl = ev ? ev.timeline || [] : [];
  const tlHtml = tl.map((x) => `<div style="flex:1;background:${STATE_COLORS[x]}"></div>`).join("");
  if ($("timeline").innerHTML !== tlHtml) $("timeline").innerHTML = tlHtml;

  // pose readout
  setText("pose-x", p ? p.x.toFixed(3) : "—");
  setText("pose-y", p ? p.y.toFixed(3) : "—");
  setText("pose-th", p ? deg(p.theta).toFixed(1) : "—");
  drawField();
}


// One MJPEG stream per tab at most: the dashboard's is closed on other pages
// (browsers allow 6 connections per host; the event stream holds one more)
let previewOn = false, previewGood = false;   // previewGood: a frame has arrived
function startPreview() {
  if (page !== "dash") return;
  const img = $("preview");
  img.onload = () => { if (!previewGood) { previewGood = true; renderDash(); } };
  img.onerror = () => { previewOn = false; previewGood = false; renderDash(); setTimeout(() => { if (page === "dash" && !previewOn) startPreview(); }, 2000); };
  img.src = "/api/preview.mjpg?t=" + Date.now();
  previewOn = true;
}
function setDashPreview(on) {
  if (on) { if (!previewOn && ev && ev.status) startPreview(); return; }
  if (!previewOn) return;
  const img = $("preview");
  img.onerror = img.onload = null;
  img.src = "data:,";               // closes the MJPEG connection
  previewOn = previewGood = false;
}
function connect() {
  const es = new EventSource("/api/events");
  es.onmessage = (m) => {
    const was = ev && JSON.stringify(ev.link);
    ev = JSON.parse(m.data);
    // Synced, or on another branch: the settings may be others now
    if (JSON.stringify(ev.link) !== was) linkChanged();
    if (window.Pose3D) window.Pose3D.update(ev);
    if (page === "dash") renderDash();
    else renderTicker();
    if (ev.status && !previewOn && page === "dash") startPreview();
  };
  es.onerror = () => { ev = null; if (window.Pose3D) window.Pose3D.update(null); if (page === "dash") renderDash(); else renderTicker(); };
}

// ------------------------------------------------------------------ init
async function init() {
  buildNav(); fillIcons();
  window.addEventListener("resize", () => { drawField(); drawFieldPreview(); });
  window.addEventListener("beforeunload", (e) => { if (Object.keys(pending).length) { e.preventDefault(); e.returnValue = ""; } });
  try { await loadSettings(); } catch (e) { toast("Can't load settings: " + e.message, "error"); }
  await refreshCfg();
  setInterval(refreshCfg, 5000);   // other tabs, live changes
  document.addEventListener("click", (e) => {   // close the history dropdown on outside clicks
    if (cfgOpen && !$("cfg-panel").contains(e.target) && !$("cfg-btn").contains(e.target)) toggleCfg();
  });
  try { field = await api("/api/field"); } catch (e) { /* drawn without tags */ }
  try { const s = await api("/api/system"); setText("nav-version", `v${s.version}`); } catch (e) { /* ignore */ }
  go(PAGES.some((p) => p.id === location.hash.slice(1)) ? location.hash.slice(1) : "dash");
  renderDash();
  connect();
  pollJob();   // pick up a tool already running (started elsewhere, or before a reload)
}
init();
