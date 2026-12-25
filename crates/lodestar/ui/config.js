"use strict";
// Keeping cameras the same as a git repository: docs/config-sync.md. Uses what's in app.js.

const C = {
  now: null, // {source, cameras} from config_overview
  error: null,
  fetched: null, // when the remote was last asked
  offline: null, // why that didn't work
  remote: true, // false if the repository has none
  later: {}, // device -> what it looked like when "Not now" was pressed
  form: { folder: "", url: "" },
  checking: false,
};
const CHECK_EVERY = 10_000, FETCH_EVERY = 300_000;

// state -> [color, words, wants the pop-up]
const STATES = {
  "unlinked": ["dim", "Not linked"],
  "new": ["warn", "Not synced yet", 1],
  "in-sync": ["good", "In sync"],
  "outdated": ["warn", "Outdated", 1],
  "changed": ["warn", "Changed on the camera", 1],
  "both-changed": ["warn", "Both changed", 1],
  "on-branch": ["soft", "On a branch"],
  "merged": ["warn", "Branch merged", 1],
  "newer": ["warn", "Newer than this computer", 1],
  "not-in-repository": ["warn", "Not in the repository", 1],
  "other-repository": ["warn", "Uses another repository"],
};
// Sync can fix these without anyone losing something
const SIMPLE = ["new", "outdated", "merged"];

const camera = (device) => C.now?.cameras.find((c) => c.device === device);
const hostOf = (device) => S.devices.find((d) => d.name === device)?.host ?? device;
const stateOf = (c) => c.comparison?.state;
const source = () => C.now?.source;
const plural = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

// ---- values in words
function show(key, value, unit = "") {
  if (key === "field_layout_file") return value ? `file ${String(value).slice(0, 7)}` : "built in";
  if (value === null || value === undefined) return "–";
  if (value === true) return "on";
  if (value === false) return "off";
  if (Array.isArray(value)) return value.length ? value.join(", ") : "none";
  if (value === "") return "empty";
  const n = typeof value === "number" ? Number(value.toFixed(4)) : value;
  return unit ? `${n}${unit === "°" ? "" : " "}${unit}` : String(n);
}
const words = (c, from = "camera", to = "main") => `${c.label} ${show(c.key, c[from], c.unit)} → ${show(c.key, c[to], c.unit)}`;
const inWords = (changes, ...way) => {
  const some = changes.slice(0, 4).map((c) => words(c, ...way)).join(", ");
  return changes.length > 4 ? `${some}, and ${changes.length - 4} more` : some;
};

function branchName(name) {
  const d = new Date();
  const two = (n) => String(n).padStart(2, "0");
  const plain = name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || "camera";
  return `lodestone/${plain}-${two(d.getMonth() + 1)}${two(d.getDate())}`;
}

// ---- looking
async function checkConfig() {
  if (C.checking || S.busy || document.hidden) return;
  C.checking = true;
  const was = JSON.stringify([C.now, C.error]);
  try {
    C.now = await invoke("config_overview");
    for (const c of C.now.cameras) {
      const d = c.report && S.devices.find((x) => x.name === c.device);
      const name = c.report?.name === "lodestone" ? null : c.report?.name; // the name they start with
      if (d && d.camera !== name) { d.camera = name; drawNav(); }
    }
    C.error = null;
  } catch (e) {
    C.error = String(e);
  }
  C.checking = false;
  if (JSON.stringify([C.now, C.error]) !== was && ["config", "match", "devices"].includes(S.page)) draw();
  popUp();
}

async function fetchRemote() {
  if (!source() || source().error) return;
  try {
    C.remote = await invoke("fetch_repository");
    C.fetched = C.remote ? Date.now() : null;
    C.offline = null;
  } catch (e) {
    C.offline = String(e);
  }
}

async function startConfig() {
  await checkConfig();
  await fetchRemote();
  await checkConfig();
  setInterval(() => { if (source()) checkConfig(); }, CHECK_EVERY);
  setInterval(() => fetchRemote().then(checkConfig), FETCH_EVERY);
  window.addEventListener("focus", () => { if (source()) checkConfig(); });
}

// Work that changes something. Looks again afterwards, whatever happened.
const configTask = (key, work) => task(key, work).then(checkConfig);

// ---- dialogs: one at a time, and closing it is always "no"
const dialog = () => document.getElementById("dialog");
function ask(title, body, buttons) {
  const d = dialog();
  if (d.open) d.close();
  const form = el("form", { method: "dialog" }, el("h1", {}, title), body, el("div", { class: "row end" }, buttons));
  d.replaceChildren(form);
  d.showModal();
}
const cancel = (text = "Cancel") => el("button", { type: "submit" }, text);
const act = (text, work, props = {}) => el("button", { type: "button", class: "go", onclick: () => { dialog().close(); work(); }, ...props }, text);
const failed = (title, list) => ask(title, el("div", {}, list.map((line) => p("bad", line))), [cancel("Close")]);

function changeTable(changes, heads, columns) {
  return el("div", { style: "overflow-x:auto" }, el("table", {},
    el("thead", {}, el("tr", {}, ["Setting", ...heads].map((h) => el("th", {}, h)))),
    el("tbody", {}, changes.map((c) => el("tr", {}, el("td", {}, c.label), columns.map((k) => el("td", {}, show(c.key, c[k], c.unit))))))));
}

// ---- syncing
const looks = (c) => JSON.stringify([stateOf(c), c.report.branch, c.comparison.changes]);
const order = (c, anyway = false) => ({ device: c.device, commit: source().main.commit, expect: c.report.values, anyway });

// Each camera by itself: one that fails doesn't stop the others.
async function syncAll(cameras) {
  const trouble = [];
  await Promise.all(cameras.map((c) => invoke("sync_camera", { order: order(c) }).catch((e) => trouble.push(`${nameFor(c.device)}: ${e}`))));
  await Promise.all(cameras.map((c) => check(c.device)));
  const good = cameras.length - trouble.length;
  // Failed ones stay in the lists, but the pop-up leaves them alone until something changes
  for (const c of cameras) if (trouble.some((t) => t.startsWith(`${nameFor(c.device)}: `))) C.later[c.device] = looks(c);
  if (trouble.length) failed(good ? `Synced ${good} of ${plural(cameras.length, "camera")}` : "Nothing was synced", trouble);
}

function popUp() {
  if (!source()?.main || dialog().open || S.busy || document.hidden) return;
  const here = C.now.cameras.filter((c) => c.report);
  // Never while a robot drives or someone is measuring something
  if (here.some((c) => c.report.in_match || c.report.busy)) return;
  const wants = here.filter((c) => c.comparison && STATES[stateOf(c)][2]);
  if (!wants.some((c) => C.later[c.device] !== looks(c))) return;
  showDifferences(wants);
}

function showDifferences(wants) {
  const picked = new Set(wants.filter((c) => SIMPLE.includes(stateOf(c)) && !c.report.locked).map((c) => c.device));
  const go = el("button", { type: "button", class: "go", onclick: () => {
    const cameras = wants.filter((c) => picked.has(c.device));
    dialog().close();
    configTask("sync", () => syncAll(cameras));
  } });
  const count = () => {
    go.textContent = picked.size ? `Sync ${plural(picked.size, "camera")}` : "Sync";
    go.disabled = !picked.size;
  };
  count();
  const row = (c) => {
    const simple = SIMPLE.includes(stateOf(c));
    const tick = el("input", { type: "checkbox", checked: picked.has(c.device), disabled: !picked.has(c.device), "aria-label": `Sync ${nameFor(c.device)}`,
      onchange: (e) => { if (e.target.checked) picked.add(c.device); else picked.delete(c.device); count(); } });
    const why = c.report.locked ? "The competition lock is on." : stateOf(c) === "merged" ? `${c.report.branch} was merged. Goes back to main.`
      : simple ? inWords(c.comparison.changes) || "Has the same settings already, and follows main from now on." : `${STATES[stateOf(c)][1]}. ${inWords(c.comparison.changes.filter((x) => c.comparison.unsaved.includes(x.key)), "sent", "camera")}`;
    return el("div", { class: "pick" }, tick, el("div", {}, el("strong", {}, c.report.name), p("soft", why)),
      simple || c.report.locked ? null : el("button", { type: "button", onclick: () => choose(c) }, "Choose…"));
  };
  ask(`${plural(wants.length, "camera")} ${wants.length === 1 ? "is" : "are"} out of sync with main`,
    [el("div", {}, wants.map(row)), p("dim small", "Lodestone restarts for a few seconds on cameras where a changed setting needs it.")],
    [el("button", { type: "button", onclick: () => { for (const c of wants) C.later[c.device] = looks(c); dialog().close(); } }, "Not now"), go]);
}

// A camera that has something main doesn't. Nothing is chosen for the person.
function choose(c) {
  const state = stateOf(c);
  const name = c.report.name;
  if (state === "newer" || state === "other-repository") return replaceAnyway(c);
  if (state === "not-in-repository") {
    return ask(`${name} isn't in the repository`,
      [p("soft", "Add this camera, or change its name on the camera's page (Network, Device name) to one that is there:"), p("", source().cameras.join(", ") || "There are none.")],
      [cancel(), act(`Add ${name} to the repository…`, () => saveDialog(c))]);
  }
  const field = el("input", { value: branchName(name), "aria-label": "Branch", spellcheck: "false" });
  ask(`${name} was changed without a branch`,
    [changeTable(c.comparison.changes, ["Last sync", "Camera", "main"], ["sent", "camera", "main"]),
      el("label", {}, "Branch to keep them on", field)],
    [cancel(),
      el("button", { type: "button", onclick: () => { dialog().close(); configTask("sync", () => syncAll([c])); } }, "Undo them, use main"),
      act("Keep them on a branch", () => configTask("branch", () => invoke("start_branch", { device: c.device, branch: field.value.trim() })))]);
}

function replaceAnyway(c) {
  const name = c.report.name;
  const from = c.report.link;
  const other = stateOf(c) === "other-repository";
  const branch = branchName(name);
  let replace = false;
  const option = (value, title, text) => el("label", { class: "pick" },
    el("input", { type: "radio", name: "way", checked: value === replace, onchange: () => { replace = value; } }),
    el("div", {}, title, p("soft small", text)));
  const work = async () => {
    // Its settings are kept either way
    await invoke("save_config", { save: { camera: name, branch, message: `Settings from ${name}` } });
    if (replace) await invoke("sync_camera", { order: order(c, true) });
    S.message.config = ["good", replace ? `${name} has your main now. What it had is on ${branch}.` : `${name}'s settings are on ${branch}. Merge that branch to use them.`];
  };
  ask(other ? `${name} uses another repository` : `${name} has settings from a commit you don't have`,
    [p("soft", other ? `It was last synced with ${from.repository_name}.` : `They came from commit ${from.commit.slice(0, 7)}. If you can, pull that first: syncing now could undo a teammate's work.`),
      changeTable(c.comparison.changes, ["Camera", "Your main"], ["camera", "main"]),
      el("div", {}, option(false, "Keep the camera's version", `Saves it to the branch ${branch}, and changes nothing on the camera.`),
        option(true, "Replace it with my main", `Saves the camera's version to ${branch} first.`))],
    [cancel(), act("Continue", () => configTask("sync", work))]);
}

// ---- saving a camera's branch, and using it on others
const kind = (key) => /^(fx|fy|cx|cy|dist_|intrinsics_)/.test(key) ? "lens" : /^(mount_|latch_offset_us|ts_offset_us)/.test(key) ? "camera" : "shared";
const COMMON = ["team", "field_layout", "field_layout_file"];

// Which settings go where, and what to do with other cameras' own values.
function whereForm(c, all) {
  const changes = c.comparison.changes;
  const forAll = new Set(changes.filter((x) => kind(x.key) === "shared" && (all || COMMON.includes(x.key))).map((x) => x.key));
  const drop = new Set();
  const own = el("div", {});
  const look = async () => {
    const keys = [...forAll];
    const list = keys.length ? await invoke("own_values", { camera: c.report.name, keys }).catch(() => []) : [];
    drop.clear();
    own.replaceChildren(...(list.length ? [el("h2", {}, "Cameras with their own value"),
      ...list.map((o) => {
        const id = JSON.stringify([o.camera, o.key]);
        const what = changes.find((x) => x.key === o.key);
        return el("div", { class: "pick" }, el("div", {}, `${o.camera} has its own ${what.label.toLowerCase()}, ${show(o.key, o.value, what.unit)}`),
          el("select", { "aria-label": `${what.label} on ${o.camera}`, onchange: (e) => { if (e.target.value === "drop") drop.add(id); else drop.delete(id); } },
            el("option", { value: "keep" }, "Keep it"), el("option", { value: "drop" }, "Remove it, so it follows")));
      })] : []));
  };
  const place = (x) => {
    if (x.key === "field_layout_file") return "All cameras";
    if (kind(x.key) !== "shared") return "Only this one";
    const pick = el("select", { "aria-label": `Who gets ${x.label}`, onchange: (e) => { if (e.target.value === "all") forAll.add(x.key); else forAll.delete(x.key); look(); } },
      el("option", { value: "one" }, "Only this one"), el("option", { value: "all" }, "All cameras"));
    pick.value = forAll.has(x.key) ? "all" : "one";
    return pick;
  };
  look();
  const table = el("table", {},
    el("thead", {}, el("tr", {}, ["Setting", "main", "Camera", "For"].map((h) => el("th", {}, h)))),
    el("tbody", {}, changes.map((x) => el("tr", {}, el("td", {}, x.label), el("td", { class: "old" }, show(x.key, x.main, x.unit)), el("td", {}, show(x.key, x.camera, x.unit)), el("td", {}, place(x))))));
  return {
    body: [el("div", { style: "overflow-x:auto" }, table), own],
    get: () => ({ for_all: [...forAll], drop_own: [...drop].map((d) => JSON.parse(d)) }),
  };
}

function saveDialog(c) {
  const onBranch = c.report.branch !== "main";
  const where = whereForm(c, false);
  const branch = el("input", { value: onBranch ? c.report.branch : branchName(c.report.name), disabled: onBranch, spellcheck: "false" });
  const summary = c.comparison.changes.length ? inWords(c.comparison.changes, "main", "camera") : "Settings";
  const message = el("textarea", { rows: "3" }, `${c.report.name}: ${summary}`);
  ask(`Save ${c.report.name} to ${source().name}`,
    [...where.body, el("label", {}, "Branch", branch), el("label", {}, "Message", message)],
    [cancel(), act("Save to repository", () => configTask("save", async () => {
      const name = branch.value.trim();
      await invoke("save_config", { save: { camera: c.report.name, branch: name, message: message.value, ...where.get() } });
      saved(name);
    }))]);
}

function saved(branch) {
  if (!C.remote) return ask("Saved", p("soft", `It's a commit on ${branch} on this computer. This repository has no remote, so merge it here.`), [cancel("Close")]);
  ask("Saved", p("soft", `It's a commit on ${branch} on this computer. Push it so your team can see and merge it.`),
    [cancel("Later"), act("Push", () => pushBranch(branch))]);
}
const pushBranch = (branch) => configTask("push", async () => {
  const { pull_request } = await invoke("push_branch", { branch });
  ask("Pushed", pull_request ? [p("soft", "Open this address in your browser to make a pull request:"),
    el("input", { value: pull_request, readonly: true, "aria-label": "Address", onfocus: (e) => e.target.select() })]
    : p("soft", `${branch} is on the remote. Merge it like any other branch.`), [cancel("Close")]);
});

function useOnOthers(c) {
  const where = whereForm(c, true);
  const branch = c.report.branch;
  const others = C.now.cameras.filter((o) => o.device !== c.device && o.report);
  const can = (o) => !o.report.locked && !["not-in-repository", "unlinked", "newer", "other-repository", "changed", "both-changed"].includes(stateOf(o));
  const picked = new Set(others.filter((o) => can(o) && o.report.branch === "main").map((o) => o.device));
  const row = (o) => {
    const also = SIMPLE.includes(stateOf(o)) ? inWords(o.comparison.changes) : "";
    const note = !can(o) ? (o.report.locked ? "The competition lock is on." : STATES[stateOf(o)][1])
      : o.report.branch !== "main" ? `On ${o.report.branch}. This would replace what's being tried there.`
      : also ? `Also gets what changed on main: ${also}` : "On main";
    return el("label", { class: "pick" }, el("input", { type: "checkbox", checked: picked.has(o.device), disabled: !can(o),
      onchange: (e) => { if (e.target.checked) picked.add(o.device); else picked.delete(o.device); } }), el("div", {}, o.report.name, p("soft small", note)));
  };
  ask(`Use ${c.report.name}'s changes on other cameras`,
    [...where.body, el("div", {}, el("h2", {}, "Cameras"), others.length ? others.map(row) : p("soft", "No other cameras are connected.")),
      p("dim small", `They go on ${branch} until you merge it. Mount, offsets and lens stay with each camera.`)],
    [cancel(), act("Use on these cameras", () => configTask("use", async () => {
      const list = others.filter((o) => picked.has(o.device));
      await invoke("save_config", { save: { camera: c.report.name, branch, message: `${c.report.name}: ${inWords(c.comparison.changes, "main", "camera")}`, ...where.get() } });
      const trouble = [];
      await Promise.all(list.map((o) => invoke("use_branch", { device: o.device, branch, expect: o.report.values }).catch((e) => trouble.push(`${nameFor(o.device)}: ${e}`))));
      if (trouble.length) failed(`Some cameras aren't on ${branch}`, trouble);
      else S.message.config = ["good", `${plural(list.length + 1, "camera")} on ${branch}.`];
    }), { disabled: !others.length })]);
}

// ---- in the Devices list
function configCell(device) {
  const c = camera(device);
  if (!source() || !c?.comparison || stateOf(c) === "unlinked") return null;
  const [cls, text] = STATES[stateOf(c)];
  return el("div", { class: "cell" }, p("dim small", "Config"), p(cls, stateOf(c) === "on-branch" ? c.report.branch : text));
}

// ---- pages
function pickPage() {
  const f = C.form;
  const field = (id, label, placeholder) => el("label", {}, label, el("input", { id: `config-${id}`, value: f[id], placeholder, spellcheck: "false", autocomplete: "off", oninput: (e) => { f[id] = e.target.value; } }));
  const use = (e) => {
    e.preventDefault();
    configTask("pick", async () => {
      if (f.url.trim()) await invoke("clone_repository", { url: f.url, folder: f.folder });
      else await invoke("pick_repository", { folder: f.folder });
    }).then(fetchRemote);
  };
  return el("form", { class: "form", onsubmit: use },
    field("folder", "Folder of the repository on this computer", "~/robot-code"),
    el("details", { open: !!f.url }, el("summary", {}, "Not on this computer yet"), field("url", "Address to copy it from, into that folder", "git@github.com:team/robot-code.git")),
    button(S.busy === "pick" ? "Opening…" : "Use this repository", () => {}, { class: "go", disabled: !!S.busy, type: "submit" }),
    p("dim small", "Lodestar only writes to lodestone-config/, on branches other than main, and never changes the files you have open."));
}

function createPart() {
  const found = C.now.cameras.filter((c) => c.report);
  const picked = new Set(found.map((c) => c.device));
  const branch = el("input", { value: "lodestone/first-config", spellcheck: "false" });
  if (!found.length) return p("soft", "This repository has no lodestone-config folder yet. Start Lodestone on your cameras, and Lodestar can create one with their settings.");
  return el("div", { class: "form" }, p("soft", "This repository has no lodestone-config folder yet. Lodestar can create one with the settings of these cameras. Each camera needs its own name."),
    el("div", {}, found.map((c) => el("label", { class: "pick" }, el("input", { type: "checkbox", checked: true, onchange: (e) => { if (e.target.checked) picked.add(c.device); else picked.delete(c.device); } }),
      el("div", {}, c.report.name, p("soft small", hostOf(c.device)))))),
    el("label", {}, "New branch to put the folder on", branch),
    button("Create config folder", () => configTask("create", async () => {
      const name = branch.value.trim();
      await invoke("create_config", { branch: name, devices: [...picked] });
      saved(name);
    }), { class: "go", disabled: !!S.busy }));
}

function cameraRow(c) {
  if (!c.report) return el("div", { class: "row" }, el("div", { class: "cell wide" }, el("h2", {}, nameFor(c.device)), p("dim", c.error)));
  if (!c.comparison) return el("div", { class: "row" }, el("div", { class: "cell wide" }, el("h2", {}, c.report.name)));
  const state = stateOf(c);
  const [cls, text] = STATES[state];
  const { changes, unsaved } = c.comparison;
  const free = !S.busy && !c.report.locked;
  const say = state === "on-branch" ? [c.report.branch, changes.length ? `Compared with main: ${inWords(changes, "main", "camera")}` : "Same as main", unsaved.length ? "Not all of it is saved to the repository" : null].filter(Boolean).join(". ")
    : state === "new" && !changes.length ? "Has the same settings already" : state === "unlinked" ? "Its name isn't in the repository, and it was never synced" : inWords(changes);
  const buttons = SIMPLE.includes(state) ? [button("Sync", () => configTask("sync", () => syncAll([c])), { disabled: !free })]
    : state === "on-branch" ? [changes.length ? button("Use on other cameras…", () => useOnOthers(c), { disabled: !free }) : null, unsaved.length ? button("Save to repository…", () => saveDialog(c), { disabled: !!S.busy }) : c.report.link?.branch === c.report.branch && C.remote ? button("Push", () => pushBranch(c.report.branch), { disabled: !!S.busy, "aria-label": `Push ${c.report.branch}` }) : null]
    : state === "unlinked" ? [button("Add to repository…", () => saveDialog(c), { disabled: !!S.busy })]
    : state === "newer" || state === "other-repository" ? [button("Replace anyway…", () => replaceAnyway(c), { disabled: !free })]
    : state === "in-sync" ? [] : [button("Choose…", () => choose(c), { disabled: !free })];
  return el("div", { class: "row" },
    el("div", { class: "cell wide" }, el("h2", {}, c.report.name), p("soft", say), c.lens ? p("dim small", c.lens) : null, c.report.locked ? p("dim small", "The competition lock is on.") : null),
    el("div", { class: "cell" }, p(cls, text)), buttons);
}

PAGES.config = () => {
  if (C.error) return p("bad", C.error);
  if (!C.now) return p("dim", "Looking…");
  const s = source();
  if (!s) return pickPage();
  const age = C.offline ? `Couldn't reach the remote: ${C.offline}` : C.fetched ? `Last checked the remote at ${new Date(C.fetched).toLocaleTimeString([], { timeStyle: "short" })}` : C.remote ? "Remote not checked yet" : "No remote";
  const head = el("div", { class: "row" },
    el("div", { class: "cell wide" }, el("h2", {}, s.name), p("soft", s.path),
      s.main ? p("dim small", `main at ${s.main.commit.slice(0, 7)}${s.main.from_remote ? ", newer on the remote than here" : ""}. ${age}`) : null),
    button("Check now", () => fetchRemote().then(checkConfig), { disabled: !!S.busy }),
    button("Use another repository", () => configTask("forget", () => invoke("forget_repository")), { disabled: !!S.busy }));
  const problems = s.problems.length ? el("div", {}, p("bad", "Nothing is synced until these mistakes on main are fixed:"),
    el("ul", {}, s.problems.map((x) => el("li", {}, `${x.file}: ${x.setting ? `${x.setting}: ` : ""}${x.message}`)))) : null;
  const missing = s.missing.length ? el("details", {}, el("summary", {}, `${plural(s.missing.length, "setting")} not in the repository`),
    p("dim small", "Cameras keep the value they have. Adding these puts their defaults on a new branch."),
    button("Add missing settings", () => configTask("missing", async () => {
      const branch = branchName("new-settings");
      await invoke("add_missing", { branch });
      saved(branch);
    }), { disabled: !!S.busy }),
    el("ul", {}, s.missing.map((x) => el("li", {}, `${x.file}: ${x.setting}`)))) : null;
  const usable = s.main && !s.problems.length && !s.error;
  return [head, s.error ? p("bad", s.error) : null, problems, s.empty ? createPart() : null, missing,
    usable && !s.empty ? el("div", { class: "list" }, C.now.cameras.map(cameraRow)) : null,
    C.now.gone.length ? el("section", { class: "nearby" }, el("h2", {}, "Not connected, with changes that aren't on main"),
      p("soft help", "Lodestar kept what these cameras had when it last saw them. If one broke, save it, and give the spare its name."),
      el("div", { class: "list" }, C.now.gone.map((g) => el("div", { class: "row" },
        el("div", { class: "cell wide" }, el("h2", {}, g.report.name), p("soft", `${g.report.branch}: ${inWords(g.comparison.changes, "main", "camera")}`), p("dim small", `From ${when(g.when)}`)),
        button("Save to repository…", () => saveDialog(g), { disabled: !!S.busy }))))) : null].filter(Boolean);
};

PAGES.match = () => {
  if (!C.now) return p("dim", C.error || "Looking…");
  if (!C.now.cameras.length) return p("soft", "Add a device first.");
  const versions = new Set(C.now.cameras.filter((c) => c.report).map((c) => c.report.version));
  const trouble = (c) => {
    const r = c.report;
    if (!r) return [c.error];
    const state = stateOf(c);
    return [
      r.branch !== "main" ? `On the branch ${r.branch}` : null,
      c.comparison?.unsaved.length ? "Has changes that aren't saved to the repository" : null,
      state && !["in-sync", "on-branch", "unlinked"].includes(state) ? STATES[state][1] : null,
      !r.running ? "Lodestone isn't running" : null,
      r.bench ? "In bench mode" : null,
      r.values.robot_size_measured === false ? "The robot's frame size isn't set, so poses may be off" : null,
      versions.size > 1 ? `Runs Lodestone ${r.version}, and others don't` : null,
      !r.locked ? "The competition lock is off" : null,
    ].filter(Boolean);
  };
  const all = C.now.cameras.map((c) => [c, trouble(c)]);
  const branches = {};
  for (const c of C.now.cameras) if (c.report && c.report.branch !== "main") branches[c.report.branch] = (branches[c.report.branch] || 0) + 1;
  const bad = all.filter(([, t]) => t.length).length;
  return [
    p(bad ? "warn" : "good", bad ? `${bad} of ${plural(all.length, "camera")} ${bad === 1 ? "has" : "have"} something to look at.` : "Everything is ready."),
    ...Object.entries(branches).map(([b, n]) => p("soft", `${plural(n, "camera")} on ${b}. That's fine if it's on purpose.`)),
    el("div", { class: "list" }, all.map(([c, t]) => el("div", { class: "row" },
      el("div", { class: "cell wide" }, el("h2", {}, c.report?.name || nameFor(c.device)), t.length ? t.map((x) => p("soft", x)) : p("soft", "Ready")),
      el("strong", { class: t.length ? "warn" : "good" }, t.length ? "Look at this" : "Ready")))),
    el("div", { class: "row" }, button("Check again", checkConfig)),
  ];
};
