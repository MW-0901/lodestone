"use strict";
const { invoke } = window.__TAURI__.core;

// Sidebar: [page, name, icon path, built yet?]
const NAV = [
  ["All devices", [
    ["devices", "Devices", "M2 2H14V7H2ZM2 9H14V14H2ZM4.5 4.5H4.6M4.5 11.5H4.6", 1],
    ["add", "Add over the network", "M2 6C5 3 11 3 14 6M4.5 9C6.5 7 9.5 7 11.5 9M8 12.5V12.6", 1],
    ["usb", "Flash a camera", "M9 1L3 9H7.5L7 15L13 7H8.5Z", 1],
    ["config", "Config", "M4 2V10M4 14A2 2 0 1 0 4 10A2 2 0 1 0 4 14M12 6A2 2 0 1 0 12 2A2 2 0 1 0 12 6M12 6C12 9 8 9 4 10", 1],
    ["match", "Ready for a match?", "M2 8.5L6 12.5L14 4", 1],
    ["file", "Open a recording", "M2 4V13H14V5.5H8L6.5 4ZM6.5 7.5V11L10 9.25Z", 1],
    ["results", "Bench results", "M2 3H14V13H2ZM2 6.5H14M6 3V13", 1],
    ["about", "About", "M2 8A6 6 0 1 0 14 8A6 6 0 1 0 2 8M8 7.5V11.5M8 4.8V4.9", 1]]],
  ["Bench tests", [
    ["health", "Health", "M1 8H4L6 3L9 13L11 8H15", 1],
    ["capture", "Capture speed", "M2 12A6.5 6.5 0 1 1 14 12M8 10L11 6", 1],
    ["latch", "Strip timing", "M8 4V8L11 10M2 8A6 6 0 1 0 14 8A6 6 0 1 0 2 8", 1],
    ["fov", "Field of view", "M8 14L2 3M8 14L14 3M4 6C6 5 10 5 12 6", 1],
    ["recovery", "Tag recovery", "M13 5A6 6 0 1 0 14 9M13 1V5H9", 1],
    ["nt", "Robot connection", "M6 10L10 6M7 4L9 2A3 3 0 0 1 14 7L12 9M9 12L7 14A3 3 0 0 1 2 9L4 7", 1]]],
  ["Manage", [
    ["guide", "Setup guide", "M3 14V2L13 5L3 8", 1],
    ["page", "Camera page", "M1 3H15V13H1ZM1 6H15M3 4.5H3.1", 1],
    ["software", "Software", "M8 2V10M5 7L8 10L11 7M2 13H14", 1],
    ["recordings", "Recordings", "M2 8A6 6 0 1 0 14 8A6 6 0 1 0 2 8M6 8A2 2 0 1 0 10 8A2 2 0 1 0 6 8", 1],
    ["logs", "Logs", "M3 2H13V14H3ZM5.5 5H10.5M5.5 8H10.5M5.5 11H8.5", 1]]],
  ["Misc tools", [
    ["mounts", "Mount chooser", "M2 5H11V13H2ZM11 7L15 4V14L11 11M6.5 9H6.6", 1]]],
];
const HELP = {
  devices: "The Lodestone devices you've added, and others found on your network.",
  add: "For a Raspberry Pi 5 running stock Pi OS with SSH turned on.",
  usb: "Writes Lodestone onto a Luma P2 or a Limelight 4 over USB-C.",
  config: "Keeps the settings of all your cameras the same as a git repository, such as your robot code.",
  match: "What to look at before the robot goes on the field.",
  file: "Plays back a downloaded recording, with no camera connected.",
  results: "Every test you've run on every device, newest first.",
  mounts: "Finds where to put your cameras, so that they see tags where your autos start and over the rest of the field.",
  about: "Lodestar and Lodestone are free software.",
  health: "Checks the board, camera driver, camera, processor and temperature.",
  capture: "Reads frames as fast as the camera can while moving the strip, and counts any that go missing.",
  latch: "Moves the strip back and forth, and checks that Lodestone knows where it was for every frame.",
  fov: "Roughly measures how wide the camera sees, and compares it with the lens calibration.",
  recovery: "Times how long a lost tag takes to be found again.",
  nt: "Stands in for the robot over NetworkTables, and checks every pose that arrives.",
  guide: "From a new camera to poses in your robot code. Steps check themselves off as Lodestar sees them done.",
  page: "The page this camera hosts itself: live view, calibration and tuning.",
  software: "The Lodestone program on this device.",
  recordings: "Every run of Lodestone that this device has kept.",
  logs: "What this device has been doing. This works even if Lodestone doesn't start.",
};
const TESTS = {
  health: { steps: ["Nothing to set up. Press Run."] },
  capture: { steps: ["Nothing to set up. Press Run.", "It takes about 5 seconds."] },
  latch: { steps: ["Point the camera at something still with some detail, such as a tag, in decent light.", "Press Run, and don't touch the camera for about 10 seconds."] },
  fov: { steps: ["Hold a flat AprilTag in front of the camera, about half a meter away.", "Press Run. Slowly tilt the tag about 45° left, right, up and down. You have 25 seconds.", "This is a rough check. It doesn't replace calibrating the lens."] },
  recovery: { steps: ["Put an AprilTag where the camera can see it, in normal light. Any number will do.", "Press Run, and keep it still for about 10 seconds.", "You don't have to cover the tag. The camera goes dark by itself 40 times."] },
  nt: { steps: ["Put an AprilTag where the camera can see it. Any number will do.", "Press Run. For 10 seconds, this computer stands in for the robot.", "This doesn't check your team number or the robot's own network."] },
};
const DELAY_LIMIT = 25; // MAX_DELAY_MS in lodestar-core
const ITEMS = NAV.flatMap(([, items]) => items);
const nameOf = (page) => ITEMS.find((i) => i[0] === page)[1];

function emptyForm() {
  return { host: "", user: "pi", password: "", key: "" };
}

const S = {
  page: "devices",
  who: null,
  devices: [],
  status: {}, // name -> {…} | {error}
  runs: [],
  busy: null, // what's going on, as a key such as "front/capture"
  message: {}, // page -> [class, text]
  confirm: null,
  form: emptyForm(),
  nearby: null, // {looking, machines} | {error}, while the Devices page is open
  others: false, // other computers are showing
  frame: null, // the camera's own page, while it's showing
  at: "", // which of its pages to open first
};

// ---- building the page: text always goes in as text, never as HTML
function el(tag, props = {}, ...kids) {
  const svg = tag === "svg" || tag === "path";
  const e = svg ? document.createElementNS("http://www.w3.org/2000/svg", tag) : document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else if (v === true) e.setAttribute(k, "");
    else if (v !== false && v != null) e.setAttribute(k, v);
  }
  e.append(...kids.flat(Infinity).filter((k) => k != null && k !== false));
  return e;
}
const p = (cls, ...text) => el("p", { class: cls }, ...text);
const button = (text, onclick, props = {}) => el("button", { onclick, ...props }, text);

function lookOf(name) {
  const s = S.status[name];
  if (!s) return ["dim", "Checking…"];
  if (s.error) return ["bad", "Can't connect"];
  if (!s.version) return ["warn", "Not installed"];
  if (s.running) return s.bench ? ["warn", "Bench mode"] : ["good", "Running"];
  return ["soft", "Stopped"];
}
// Everything people read says the camera's own name, or its address until it has one. The device's
// `name` in Lodestar's list only tells devices apart in the code.
function nameFor(name) {
  const d = S.devices.find((x) => x.name === name);
  if (!d) return name;
  const own = (x) => x.camera || x.host;
  return S.devices.some((x) => x !== d && own(x) === own(d)) && d.camera ? `${d.camera} (${d.host})` : own(d);
}
const lastRun = (test) => S.runs.find((r) => r.device === S.who && r.test === test);
const when = (ms) => new Date(ms).toLocaleString([], { dateStyle: "medium", timeStyle: "short" });

function go(page) {
  S.page = page;
  S.confirm = null;
  draw();
  document.getElementById("main").scrollTop = 0;
  if (page === "devices") { refresh(); look(); }
  else if (page === "file") readKept();
  else if (page === "mounts") { listFields(); refresh(); }
  else if (S.who && ["page", "capture", "nt", "software", "guide"].includes(page) && !S.busy) check(S.who).then(draw);
}

// Start and Stop, wherever they're shown. Start installs whatever is missing first.
function startStop(name, look = {}) {
  const s = S.status[name];
  const busy = S.busy === `${name}/start` ? "Starting…" : S.busy === `${name}/stop` ? "Stopping…" : null;
  if (!s || s.error) return null;
  return button(busy || (s.running ? "Stop" : "Start"), () => s.running ? stop(name) : start(name),
    { disabled: !!S.busy, "aria-label": `${s.running ? "Stop" : "Start"} Lodestone on ${nameFor(name)}`, ...(s.running ? {} : look) });
}
function benchStart(name) {
  const s = S.status[name];
  if (!s || s.error || s.running) return null;
  return button("Start in bench mode", () => start(name, true), { disabled: !!S.busy, "aria-label": `Start Lodestone on ${nameFor(name)} in bench mode` });
}
const BENCH_HELP = "Bench mode is for a loose tag: it follows any tag, whatever its number and wherever you hold it. It ends by itself when Lodestar closes or the robot joins a match.";
const BENCH_ENDED = { match: "Bench mode ended because the robot is connected to a match system. Lodestone is running normally.",
  alone: "Bench mode ended because the device lost touch with Lodestar. Lodestone is running normally." };
// A camera that works is only changed when someone says so, such as between matches.
function start(name, bench = false) {
  const s = S.status[name];
  if (!s.installs || !s.version || s.version === s.ours) { startNow(name, bench, true); return; }
  ask(`Update ${nameFor(name)} first?`,
    [p("", `It has Lodestone ${s.version}, and this Lodestar comes with ${s.ours}.`), p("soft", "Its settings stay as they are.")],
    [cancel(), act("Start without updating", () => startNow(name, bench, false), { class: null }), act("Update and start", () => startNow(name, bench, true))]);
}
const startNow = (name, bench, install) => task(`${name}/start`, async (page) => {
  try {
    const s = S.status[name];
    if (s.installs && install) {
      S.message[page] = ["soft", s.package ? `Updating ${nameFor(name)} to this Lodestar's version…` : `Installing what ${nameFor(name)} needs. The first time takes a few minutes, and the device has to be online.`];
      draw();
      await invoke("install", { name });
      delete S.message[page];
    }
    await invoke("start", { name, bench });
  } finally {
    await check(name);
  }
});
const stop = (name) => task(`${name}/stop`, async () => {
  try {
    await invoke("stop", { name });
  } finally {
    await check(name);
  }
});

function drawNav() {
  document.getElementById("nav").replaceChildren(...NAV.map(([group, items]) => {
    const title = group === "All devices" || group === "Misc tools" || !S.who ? group : group === "Manage" ? `Manage ${nameFor(S.who)}` : `Bench tests on ${nameFor(S.who)}`;
    return el("div", {}, el("h3", {}, title), items.map(([page, name, icon, built]) => {
      const run = TESTS[page] && lastRun(page);
      const mark = !built ? ["dim", "Soon"] : page === "usb" ? ["warn", "Untested"] : run ? (run.passed ? ["good", "Passed"] : ["bad", "Failed"]) : ["", ""];
      return el("button", { onclick: () => { S.at = ""; go(page); }, "aria-current": S.page === page ? "page" : null },
        el("svg", { viewBox: "0 0 16 16", "aria-hidden": "true" }, el("path", { d: icon })),
        el("span", {}, name), el("span", { class: `small ${mark[0]}` }, mark[1]));
    }));
  }));
  document.getElementById("picker").replaceChildren(...S.devices.map((d) => {
    const [cls, text] = lookOf(d.name);
    return el("button", { "aria-pressed": String(d.name === S.who), onclick: () => { S.who = d.name; draw(); } },
      el("span", { class: `dot ${cls}` }), nameFor(d.name), el("span", { class: "dim" }, text));
  }));
}

function draw() {
  drawNav();
  drawUpdate();
  const main = document.getElementById("main");
  // Redrawing must not steal the field someone is typing in.
  const focus = document.activeElement?.id;
  const caret = document.activeElement?.selectionStart;
  const built = ITEMS.find((i) => i[0] === S.page)[3];
  const needsDevice = !["devices", "add", "results", "usb", "config", "match", "about", "guide", "file", "mounts"].includes(S.page);
  let body;
  if (!built) body = p("note", "Not built yet.");
  else if (needsDevice && !S.who) body = el("div", { class: "row" }, p("soft", "Add a device first."), button("Add over the network", () => go("add"), { class: "go" }));
  else body = (PAGES[S.page] || testPage)();
  let msg = S.message[S.page];
  if (needsDevice && msg && msg[1] === S.status[S.who]?.error) msg = null; // the page says it already
  const kids = [el("div", {}, el("h1", {}, nameOf(S.page)), p("help", HELP[S.page])),
    msg ? el("p", { class: msg[0], role: "status" }, msg[1]) : "", ...[body].flat()].filter(Boolean);
  // The camera's page loads again if its frame is moved at all, so the rest changes around it.
  const at = kids.indexOf(S.frame);
  if (S.frame && at >= 0 && S.frame.parentNode === main) {
    for (const old of [...main.childNodes]) if (old !== S.frame) old.remove();
    S.frame.before(...kids.slice(0, at));
    S.frame.after(...kids.slice(at + 1));
  } else main.replaceChildren(...kids);
  if (focus) {
    const e = document.getElementById(focus);
    e?.focus();
    if (caret != null && e?.setSelectionRange) e.setSelectionRange(caret, caret);
  }
}

// Runs one thing at a time, and shows what went wrong on the page it started from.
async function task(key, work) {
  if (S.busy) return;
  const page = S.page;
  S.busy = key;
  delete S.message[page];
  draw();
  try {
    await work(page);
  } catch (e) {
    S.message[page] = ["bad", String(e)];
  }
  S.busy = null;
  draw();
}

async function check(name) {
  try {
    const s = S.status[name] = await invoke("status", { name });
    const d = S.devices.find((x) => x.name === name);
    if (d) d.camera = s.camera;
  } catch (e) {
    S.status[name] = { error: String(e) };
  }
}

let refreshing = false;
async function refresh() {
  if (refreshing || S.busy) return;
  refreshing = true;
  await Promise.all(S.devices.map((d) => check(d.name)));
  refreshing = false;
  draw();
}

// Searches the network while the Devices page is showing, and stops when it isn't.
const canLook = () => S.page === "devices" && !document.hidden;
let looking = false;
async function look() {
  if (looking) return;
  looking = true;
  while (canLook()) {
    const was = JSON.stringify(S.nearby);
    try {
      const now = await invoke("nearby");
      // A new search starts empty: keep the last list until this one has something.
      if (now.machines.length || !now.looking || !S.nearby?.machines) S.nearby = now;
    } catch (e) {
      S.nearby = { error: String(e) };
    }
    if (S.page === "devices" && JSON.stringify(S.nearby) !== was) draw();
    await new Promise((done) => setTimeout(done, 1000));
  }
  await invoke("stop_looking").catch(() => {});
  looking = false;
  if (canLook()) look();
}

function nearby() {
  const { looking = false, machines = [], error } = S.nearby || { looking: true };
  const add = (m) => () => {
    S.form = { ...emptyForm(), host: m.address };
    delete S.message.add;
    go("add");
    document.getElementById("user").focus();
  };
  const row = (m, what) => el("div", { class: "row" },
    el("div", { class: "cell wide" }, el("h2", {}, m.address), p("soft", what)),
    button("Add", add(m), { id: `add-${m.address}`, "aria-label": `Add ${m.address}`, disabled: !!S.busy }));
  const likely = machines.filter((m) => m.kind !== "other");
  const others = machines.filter((m) => m.kind === "other");
  const none = `No ${S.devices.length ? "other " : ""}Raspberry Pis found. Lodestar keeps looking while this page is open. Some networks hide devices from each other: if you know the address, use Add over the network.`;
  return el("section", { class: "nearby" },
    el("h2", {}, "Found on your network"),
    error ? p("bad", `${error} You can still use Add over the network.`)
      : likely.length ? el("div", { class: "list" }, likely.map((m) => row(m, m.kind === "camera" ? "Lodestone camera" : "Raspberry Pi")))
      : p("soft help", looking ? "Looking for Raspberry Pis…" : none),
    others.length ? el("details", { open: S.others, ontoggle: (e) => { S.others = e.target.open; } },
      el("summary", { id: "others" }, `Show other computers (${others.length})`),
      p("dim small", "These don't look like Raspberry Pis, so they probably can't run Lodestone."),
      el("div", { class: "list" }, others.map((m) => row(m, "Not recognized")))) : null);
}

async function load() {
  S.devices = await invoke("devices");
  S.runs = await invoke("runs");
  if (!S.devices.some((d) => d.name === S.who)) S.who = S.devices[0]?.name ?? null;
}

const PAGES = {
  about() {
    if (!S.about) {
      S.about = ["", ""];
      invoke("about").then((a) => { S.about = a; draw(); });
    }
    const [version, licenses] = S.about;
    return [
      p("soft", `Lodestar ${version}, from github.com/MW-0901/lodestone`),
      el("div", { class: "row" }, button(N.looking ? "Looking…" : "Check for updates", () => findUpdate(true), { disabled: N.looking || !!S.busy }), N.said ? p(...N.said) : null),
      el("label", { class: "check" }, el("input", { id: "automatic", type: "checkbox", checked: N.automatic, onchange: (e) => setAutomatic(e.target.checked) }), "Update automatically"),
      p("dim small help", "Lodestar downloads new versions by itself, and changes to them when you close it. Turn this off before an event if you don't want anything to change."),
      p("soft", "They come under the GNU General Public License, version 3, with no warranty."),
      p("soft", "Lodestone finds tags with NAPA, by Zachary Wilson: github.com/zwatx/NAPA"),
      el("h2", {}, "Licenses of everything in Lodestar"),
      el("pre", { class: "licenses", tabindex: "0" }, licenses)];
  },
  devices() {
    if (!S.devices.length) {
      return [el("div", { class: "row" }, p("soft", "No devices added yet."), button("Add over the network", () => go("add"), { class: "go" })), nearby()];
    }
    return [
      el("div", { class: "row" }, button("Add over the network", () => go("add"), { class: "go" }), button("Check again", refresh)),
      el("div", { class: "list" }, S.devices.map((d) => {
        const s = S.status[d.name];
        const [cls, text] = lookOf(d.name);
        const cell = (label, value, c = "") => el("div", { class: "cell" }, p("dim small", label), p(c, value));
        return el("div", { class: "row" },
          el("div", { class: "cell wide" }, el("h2", {}, nameFor(d.name)), p("soft", s?.board || d.host),
            s?.version && !s.camera ? p("dim small", "No name yet. Give it one on its Camera page: Network, Device name.") : null),
          cell("Status", text, cls), cell("Lodestone", s?.version || "–"), configCell(d.name),
          startStop(d.name, { class: "go" }), benchStart(d.name),
          s?.error ? el("p", { class: "bad small", style: "flex-basis:100%" }, s.error) : null);
      })),
      S.devices.some((d) => benchStart(d.name)) ? p("dim small", BENCH_HELP) : null,
      nearby(),
    ];
  },

  add() {
    const busy = S.busy === "add";
    const field = (id, label, props = {}) => el("label", {}, label, el("input", {
      id, value: S.form[id], disabled: busy, autocomplete: "off", spellcheck: "false",
      oninput: (e) => { S.form[id] = e.target.value; }, ...props }));
    const submit = (e) => {
      e.preventDefault();
      const f = S.form;
      task("add", async () => {
        const name = await invoke("add_device", { device: {
          host: f.host, user: f.user, password: f.password, key_path: f.key.trim() || null } });
        S.form = emptyForm();
        S.nearby = null;
        await load();
        S.who = name;
        await check(name);
        // Straight to testing if Lodestone is there already, else to installing it.
        const s = S.status[name];
        S.page = s.version || s.error ? "health" : "software";
        S.message[S.page] = s.error ? ["bad", s.error]
          : ["good", s.version ? `Connected to ${nameFor(name)}. Lodestone ${s.version} is already on it.` : `Connected to ${nameFor(name)}.`];
      });
    };
    return el("form", { class: "form", onsubmit: submit },
      field("host", "Address", { placeholder: "raspberrypi.local" }),
      field("user", "Username"),
      field("password", "Password", { type: "password" }),
      el("details", { open: !!S.form.key }, el("summary", {}, "Use a key file instead"), field("key", "", { "aria-label": "Key file", placeholder: "/home/you/.ssh/id_ed25519" })),
      p("dim small", "Lodestar uses the password or key file once, to leave its own key on the device. It doesn't save either."),
      el("button", { class: "go", disabled: busy }, busy ? "Connecting…" : "Connect"));
  },

  usb: () => flashPage(),

  results() {
    if (!S.runs.length) return p("soft", "No results yet. Run a bench test and it shows up here.");
    const tell = (r) => {
      const failed = r.measures.filter((m) => !m.ok);
      if (!failed.length && r.test === "health") return `All ${r.measures.length} checks OK`;
      return (failed.length ? failed : r.measures.slice(0, 1)).map((m) => `${m.name}: ${m.value}`).join(", ");
    };
    return el("div", { style: "overflow-x:auto" }, el("table", {},
      el("thead", {}, el("tr", {}, ["When", "Device", "Lodestone", "Test", "Result", "Measured"].map((h) => el("th", {}, h)))),
      el("tbody", {}, S.runs.slice(0, 200).map((r) => el("tr", {},
        [when(r.when), nameFor(r.device), r.version, nameOf(r.test)].map((t) => el("td", {}, t)),
        el("td", { class: r.passed ? "good" : "bad" }, r.passed ? "Passed" : "Failed"), el("td", { class: "soft" }, tell(r)))))));
  },

  page() {
    const d = S.devices.find((x) => x.name === S.who);
    const s = S.status[S.who];
    if (!s) { check(S.who).then(draw); return p("dim", "Checking…"); }
    if (s.error) return p("bad", s.error);
    const [cls, text] = lookOf(S.who);
    const bar = el("div", { class: "row" }, startStop(S.who, { class: "go" }),
      benchStart(S.who), el("strong", { class: cls, role: "status" }, text));
    const bench = p("dim small", BENCH_HELP);
    if (!s.page) S.frame = null;
    if (!s.page) return [p("soft help", `This page comes from ${nameFor(S.who)} itself, and it's off until you start Lodestone.`), bar, bench];
    const at = d.page_url + (S.at ? `#${S.at}` : "");
    if (S.frame?.src !== at) S.frame = el("iframe", { src: at, title: `${nameFor(S.who)}'s own page` });
    const ended = s.running && BENCH_ENDED[s.bench_ended];
    if (ended) return [bar, p("warn", ended), S.frame];
    return s.running ? [bar, S.frame] : [bar, bench, S.frame];
  },

  software() {
    const s = S.status[S.who];
    if (!s) check(S.who).then(draw);
    const installing = S.busy === "install";
    const newer = s?.newer;
    const name = S.who;
    return [
      p("", !s ? "Checking…" : s.error || (s.version ? `Lodestone ${s.version} is installed.` : "Lodestone isn't on this device yet.")),
      newer ? p("soft help", "That's newer than what this Lodestar comes with, so it stays. Update Lodestar to match.") : el("div", { class: "row" }, button(installing ? "Installing…" : s?.version ? s.installs ? "Update to this Lodestar's version" : "Install it again" : "Install Lodestone", () => task("install", async (page) => {
        const v = await invoke("install", { name });
        await check(name);
        S.message[page] = ["good", `Installed Lodestone ${v}.`];
      }), { class: "go", disabled: !!S.busy })),
      newer ? null : p("dim small", "Your settings stay as they are. If Lodestone is running, it restarts."),
      el("div", { class: "list" }, el("div", { class: "row" },
        el("div", { class: "cell wide" }, el("h2", {}, "Remove from Lodestar"), p("soft", "Forgets this device here. Nothing on the device changes.")),
        S.confirm === name
          ? [button(`Keep ${nameFor(name)}`, () => { S.confirm = null; draw(); }), button(`Remove ${nameFor(name)}`, () => task("remove", async () => {
            await invoke("remove_device", { name });
            delete S.status[name];
            await load();
            S.page = "devices";
          }), { disabled: !!S.busy })]
          : button("Remove…", () => { S.confirm = name; draw(); }))),
    ];
  },
};

// How long poses took to arrive, one chart per way they came, on the same scale. One column
// per ms, and the last one for everything slower.
function delayCharts(all) {
  const count = (bins) => bins.reduce((a, b) => a + b, 0);
  const last = all[0].bins.length - 1;
  // Stop after the slowest pose, but always show past the limit.
  const end = Math.max(30, ...all.map((d) => d.bins.findLastIndex((n) => n > 0) + 1));
  const highest = Math.max(...all.flatMap((d) => d.bins.map((n) => (100 * n) / count(d.bins))));
  const top = [10, 20, 40, 60, 80, 100].find((t) => t >= highest);
  const at = (ms) => `left:${(100 * ms) / end}%`;
  const one = ({ path, bins }, first) => {
    const share = (n) => (100 * n) / count(bins);
    const column = (n, ms) => {
      const range = ms === last ? `${ms} ms or more` : `${ms} to ${ms + 1} ms`;
      return el("div", { class: ms > end * 0.55 ? "column left" : "column", "data-tip": `${range}: ${n} poses (${share(n).toFixed(1)}%)` },
        n ? el("div", { style: `height:${(100 * share(n)) / top}%` }) : null);
    };
    return el("figure", { class: "chart" },
      el("figcaption", {}, path),
      el("div", { class: "plot", role: "img", "aria-label": `Delays of ${count(bins)} poses over ${path}, in columns of 1 ms` },
        [top, top / 2].map((t) => el("div", { class: "grid", style: `bottom:${(100 * t) / top}%` }, el("span", {}, `${t}%`))),
        first ? el("div", { class: "limit", style: at(DELAY_LIMIT) }, el("span", {}, `Limit for the typical pose: ${DELAY_LIMIT} ms`)) : null,
        el("div", { class: "columns" }, bins.slice(0, end).map(column))),
      el("div", { class: "ticks" }, Array.from({ length: Math.floor(end / 5) + 1 }, (_, i) => i * 5)
        .map((ms) => el("span", { style: at(ms) }, ms === last ? `${ms}+` : ms ? String(ms) : "0 ms"))));
  };
  return el("div", { class: "charts" },
    el("h2", {}, "How long poses took to arrive"),
    p("dim small", "Share of poses by delay, from the middle of the exposure. The robot uses whichever copy arrives first."),
    all.map((d, i) => one(d, i === 0)));
}

function testPage() {
  const test = S.page;
  const name = S.who;
  const running = S.busy === `${name}/${test}`;
  const run = lastRun(test);
  const start = () => task(`${name}/${test}`, async () => {
    await invoke("run_test", { name, test });
    S.runs = await invoke("runs");
  });
  const taken = test !== "health" && S.status[name]?.running;
  const state = running ? ["", "Running…"] : run ? (run.passed ? ["good", "Passed"] : ["bad", "Failed"]) : ["dim", "Not run yet"];
  return el("div", { class: "split" },
    el("section", {}, el("h2", {}, "What to do"), el("ol", {}, TESTS[test].steps.map((s) => el("li", {}, s))),
      taken ? el("div", { class: "row" }, p("warn", "Lodestone is using the camera. Stop it to run this test."), startStop(name)) : null,
      el("div", { class: "row" }, button(run ? "Run again" : "Run", start, { class: "go", disabled: !!S.busy || taken }), el("strong", { class: state[0], role: "status" }, state[1])),
      run?.delays?.length ? delayCharts(run.delays) : null),
    el("section", {}, el("h2", {}, `Measured on ${name}`),
      !run ? p("dim", "Results show here after a run.") : [
        el("div", { class: "list" }, run.measures.map((m) => el("div", { class: "measure" },
          el("span", {}, m.name), el("span", { class: m.ok ? (m.limit === "Worth a look" ? "warn" : "good") : "bad" }, m.value), el("span", { class: "dim" }, m.limit)))),
        p("dim small", `${when(run.when)}, Lodestone ${run.version}`)]));
}

// ---- newer versions of Lodestar itself
const N = { version: null, ready: null, getting: false, automatic: true, looking: false, said: null, done: 0, total: 0 };
async function findUpdate(asked = false) {
  if (N.looking) return;
  N.looking = true;
  if (asked) { N.said = null; draw(); }
  try {
    N.version = await invoke("check_update");
    if (asked) N.said = N.version ? ["good", `Lodestar ${N.version} is out.`] : ["soft", "This is the newest one."];
  } catch (e) {
    // Without internet, that's nothing to bother anyone with
    if (asked) N.said = ["bad", String(e)];
  }
  N.looking = false;
  drawUpdate();
  if (asked) draw();
  if (N.automatic) getUpdate();
}
// Downloads it in the background. It takes this one's place when Lodestar closes.
async function getUpdate() {
  if (!N.version || N.getting || N.ready === N.version) return;
  const version = N.version;
  N.getting = true;
  try {
    await watchUpdate(() => invoke("prepare_update", { version }));
    N.ready = version;
  } catch { /* The button is still there, and says what's wrong */ }
  N.getting = false;
  drawUpdate();
}
async function watchUpdate(work) {
  N.done = N.total = 0;
  const watch = setInterval(async () => {
    [N.done, N.total] = await invoke("update_progress");
    drawUpdate();
  }, 300);
  try {
    drawUpdate();
    await work();
  } finally {
    clearInterval(watch);
  }
}
function drawUpdate() {
  const going = S.busy === "update", ready = N.automatic && N.ready === N.version;
  const text = going || N.getting ? (N.total ? `Downloading Lodestar ${N.version}, ${Math.floor(100 * N.done / N.total)}%` : `Getting Lodestar ${N.version} ready…`)
    : ready ? `Lodestar ${N.version} is ready for next time` : `Lodestar ${N.version} is out`;
  document.getElementById("update").replaceChildren(...!N.version ? [] : [
    el("span", { class: "soft", role: "status" }, text),
    N.getting ? "" : button(ready ? "Reopen now" : "Update and reopen", updateLodestar, { class: ready ? null : "go", disabled: !!S.busy })]);
}
const updateLodestar = () => task("update", () => watchUpdate(() => invoke("update_lodestar", { version: N.version })));
async function setAutomatic(automatic) {
  try {
    await invoke("set_automatic_updates", { automatic });
    N.automatic = automatic;
    if (automatic) getUpdate();
  } catch (e) {
    S.message.about = ["bad", String(e)];
  }
  draw();
}
async function startUpdates() {
  const { automatic, failed } = await invoke("updates");
  N.automatic = automatic;
  if (failed) { S.message[S.page] = ["warn", `Lodestar couldn't update when it closed. ${failed}`]; draw(); }
  findUpdate();
}
setInterval(() => findUpdate(), 6 * 3600 * 1000);

window.addEventListener("load", () => load().then(() => { draw(); refresh(); look(); startConfig(); startUpdates(); }, (e) => { S.message.devices = ["bad", String(e)]; draw(); }));
setInterval(() => { if (["devices", "page"].includes(S.page) && !document.hidden) refresh(); }, 15000);
document.addEventListener("visibilitychange", look);
