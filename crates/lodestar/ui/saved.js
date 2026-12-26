"use strict";
// What a camera has kept: its logs and recordings. Uses what's in app.js.

const K = {
  of: {}, // "front/logs" -> what was read, or {error}
  log: "Lodestone", // the one that's showing
  all: false, // every recording, not just the newest
  getting: null, // the recording that's downloading
  bytes: 0,
};
const NEWEST = 25;

// Reads a page's list from the device, the first time and when someone asks for it again.
async function readSaved(what, again = false) {
  const name = S.who;
  const key = `${name}/${what}`;
  if (K.of[key] && !again) return;
  K.of[key] = { reading: true };
  if (again) { delete S.message[what]; draw(); }
  try {
    K.of[key] = { list: await invoke(what, { name }) };
  } catch (e) {
    K.of[key] = { error: String(e) };
  }
  if (S.page === what && S.who === name) draw();
}

const savedAt = (path) => ["good", `Saved as ${path}`];

PAGES.logs = () => {
  const name = S.who;
  readSaved("logs");
  const { list, error } = K.of[`${name}/logs`];
  const again = button("Read again", () => readSaved("logs", true), { disabled: !list && !error });
  if (error) return [p("bad", error), el("div", { class: "row" }, again)];
  if (!list) return p("dim", "Reading…");
  const log = list.find((l) => l.name === K.log) || list[0];
  const text = el("pre", { class: "log", tabindex: "0", "aria-label": log.name }, log.text || "Nothing yet.");
  // The newest lines are at the end
  requestAnimationFrame(() => { text.scrollTop = text.scrollHeight; });
  return [
    el("div", { class: "row" },
      el("div", { class: "row choice" }, list.map((l) => button(l.name, () => { K.log = l.name; draw(); }, { "aria-pressed": String(l === log) }))),
      again,
      button("Save all to Downloads", () => task("save-logs", async (page) => {
        S.message[page] = savedAt(await invoke("save_logs", { name }));
      }), { disabled: !!S.busy })),
    p("soft help", log.what),
    text];
};

const inMB = (bytes) => bytes < 1e6 ? `${Math.max(1, Math.round(bytes / 1e3))} kB` : bytes < 1e9 ? `${(bytes / 1e6).toFixed(1)} MB` : `${(bytes / 1e9).toFixed(2)} GB`;
const lasted = (s) => s == null ? "–" : s < 90 ? `${Math.round(s)} s` : s < 5400 ? `${Math.round(s / 60)} min` : `${(s / 3600).toFixed(1)} h`;
// Recordings are named after when they started, on the camera's own clock
function started(id) {
  const t = id.match(/^(\d{4})(\d\d)(\d\d)-(\d\d)(\d\d)(\d\d)/);
  return t ? when(new Date(+t[1], t[2] - 1, +t[3], +t[4], +t[5], +t[6])) : id;
}

const download = (name, r) => task("download", async (page) => {
  K.getting = r;
  K.bytes = 0;
  const watch = setInterval(async () => {
    K.bytes = await invoke("downloaded");
    if (S.page === page) draw();
  }, 500);
  try {
    draw();
    S.message[page] = savedAt(await invoke("download_recording", { name, id: r.id }));
  } finally {
    clearInterval(watch);
    K.getting = null;
  }
});

PAGES.recordings = () => {
  const name = S.who;
  readSaved("recordings");
  const { list, error } = K.of[`${name}/recordings`];
  if (V && V.name !== name) closeRecording();
  const again = button("Read again", () => readSaved("recordings", true), { disabled: (!list && !error) || !!S.busy });
  if (error) return [p("bad", error), el("div", { class: "row" }, again)];
  if (!list) return p("dim", "Reading…");
  if (!list.length) return [p("soft help", "No recordings. Lodestone records each run while Record telemetry is on, on its Camera page."), el("div", { class: "row" }, again)];
  const getting = K.getting && el("div", { class: "form" },
    p("", `${K.opening ? "Opening" : "Downloading"} the recording from ${started(K.getting.id)}…`),
    // Opening one leaves out most of it, and only the camera knows how much
    el("progress", { max: 1, value: K.bytes && !K.opening ? Math.min(1, K.bytes / K.getting.bytes) : null, "aria-label": "Download" }),
    p("soft small", K.opening ? `${inMB(K.bytes)} so far` : `${inMB(K.bytes)} of about ${inMB(K.getting.bytes)}`),
    button("Stop", () => invoke("stop_download")));
  if (V) return [getting, V.root];
  const total = list.reduce((sum, r) => sum + r.bytes, 0);
  const shown = K.all ? list : list.slice(0, NEWEST);
  const note = (r) => r.live ? ["warn", "Recording now"] : r.cut_short ? ["soft", "Cut short"] : ["", r.matches.join(", ")];
  return [
    getting || el("div", { class: "row" }, again, p("soft", `${list.length} ${list.length === 1 ? "recording" : "recordings"}, ${inMB(total)}`)),
    el("div", { style: "overflow-x:auto;flex:none" }, el("table", {},
      el("thead", {}, el("tr", {}, ["Started", "Length", "Poses", "Size", "Match", ""].map((h) => el("th", {}, h)))),
      el("tbody", {}, shown.map((r) => el("tr", {},
        [started(r.id), lasted(r.seconds), r.poses?.toLocaleString() ?? "–", inMB(r.bytes)].map((t) => el("td", {}, t)),
        el("td", { class: note(r)[0] }, note(r)[1]),
        el("td", {}, el("div", { class: "row choice" },
          button("Open", () => openRecording(name, r), { disabled: !!S.busy || r.live, "aria-label": `Open the recording from ${started(r.id)}` }),
          button("Download", () => download(name, r), { disabled: !!S.busy || r.live, "aria-label": `Download the recording from ${started(r.id)}` })))))))),
    list.length > shown.length ? el("div", { class: "row" }, button(`Show all ${list.length}`, () => { K.all = true; draw(); })) : null,
    p("dim small help", "Open one to look through it here. Downloads are .tar files with everything in it, for your own tools. The Camera page can also show a report of a recording, or delete it.")];
};
