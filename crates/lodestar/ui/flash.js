"use strict";
// Writing Lodestone's image onto a Luma or Limelight 4: docs/luma.md. Uses what's in app.js.

const F = {
  now: null, // {step, done, total, drives, waiting} from flash_status
  picked: null, // the drive to erase, or CAMERA
  form: { file: "" },
  own: false, // use a file instead of the download
  finished: null, // the name of the drive that was written
  looking: false,
};
// One that's connected but has no drive yet: Lodestar starts its storage when it flashes it
const CAMERA = { id: "camera", seq: 0, name: "the camera" };
const STEPS = {
  preparing: "Getting ready…",
  downloading: "Downloading the image…",
  connecting: "Starting the camera's storage…",
  writing: "Writing…",
  checking: "Reading it back to check it…",
};
const inGB = (bytes) => `${(bytes / 1e9).toFixed(1)} GB`;
const sameDrive = (a, b) => a && b && a.id === b.id && a.seq === b.seq;

// Follows what's plugged in and how far along it is, while the page is showing.
async function watchDrives() {
  if (F.looking) return;
  F.looking = true;
  let before;
  while (S.page === "usb" && F.now?.supported !== false) {
    try {
      F.now = await invoke("flash_status");
      if (S.busy !== "flash") {
        const there = F.now.waiting ? [CAMERA, ...F.now.drives] : F.now.drives;
        if (F.picked && !there.some((d) => sameDrive(d, F.picked))) F.picked = S.confirm = null;
        if (F.now.waiting) F.picked ??= CAMERA;
      }
    } catch (e) {
      S.message.usb = ["bad", String(e)];
    }
    const now = JSON.stringify([F.now, S.message.usb]);
    if (now !== before && S.page === "usb") draw();
    before = now;
    await new Promise((done) => setTimeout(done, S.busy === "flash" ? 400 : 1000));
  }
  F.looking = false;
}

const flashNow = () => task("flash", async (page) => {
  const drive = F.picked;
  S.confirm = null;
  F.finished = null;
  await invoke("flash_drive", { drive: drive === CAMERA ? null : drive, file: F.own ? F.form.file : null });
  F.finished = drive.name;
  F.picked = null;
  S.message[page] = ["good", `Lodestone is on ${drive.name}, and it read back correctly.`];
});

function flashProgress() {
  const { step = "preparing", done = 0, total = 0 } = F.now || {};
  const share = total ? Math.min(1, done / total) : 0;
  const words = STEPS[step] || STEPS.preparing;
  return el("div", { class: "form" },
    p("", words, step === "writing" ? " Don't unplug it." : ""),
    el("progress", { max: 1, value: total ? share : null, "aria-label": words }),
    p("soft small", total ? `${inGB(done)} of ${inGB(total)}` : step === "downloading" ? inGB(done) : "Your computer asks for permission before anything is erased."),
    button("Stop", () => invoke("stop_flashing")),
    p("dim small", "If you stop while it's writing, the drive won't start until you flash it again."));
}

const addFlashed = () => button("Add this camera", () => {
  S.form = { ...emptyForm(), host: "lodestone.local", user: "lodestone", password: "lodestone" };
  go("add");
}, { class: "go" });

function flashDone() {
  return [
    el("ol", {},
      el("li", {}, "Unplug USB-C from the camera, then give it power and Ethernet."),
      el("li", {}, "Give it a few minutes. The first start takes longer."),
      el("li", {}, "Add it here. The username and password are both ", el("strong", {}, "lodestone"), ".")),
    el("div", { class: "row" },
      addFlashed(),
      button("Flash another", () => { F.finished = null; delete S.message.usb; draw(); })),
  ];
}

function flashPage() {
  watchDrives();
  const untested = el("p", { class: "note" }, el("strong", { class: "warn" }, "Untested. "),
    "Nobody has flashed a real Luma or Limelight with this yet. Keep the image it came with at hand, so that you can go back: PhotonVision's, or Limelight OS.");
  if (S.busy === "flash") return [untested, flashProgress()];
  if (F.finished) return flashDone();
  if (F.now && !F.now.supported) return [
    el("p", { class: "note" }, "Lodestar can't flash from this system. Use Raspberry Pi's own programs: ",
      el("strong", {}, "docs/luma.md"), " on github.com/MW-0901/lodestone has the steps, under Without Lodestar."),
    p("soft", "Once it's flashed and has power, add it here. The username and password are both lodestone."),
    el("div", { class: "row" }, addFlashed())];
  const drives = F.now?.drives || [];
  const pick = (d) => el("label", { class: "pick" },
    el("input", { type: "radio", name: "drive", id: `drive-${d.id}-${d.seq}`, checked: sameDrive(d, F.picked), onchange: () => { F.picked = d; S.confirm = null; draw(); } }),
    el("div", {}, el("strong", {}, d === CAMERA ? "Luma, Limelight, or another Raspberry Pi" : d.name), p("soft small", d === CAMERA ? "Connected in flash mode" : `USB drive or SD card, ${inGB(d.size)}, ${d.id}`)));
  const ready = F.picked && (!F.own || F.form.file.trim());
  return [
    untested,
    el("section", { class: "part" }, el("h2", {}, "Connect the camera"), el("ol", {},
      el("li", {}, "Back up its settings and calibration if you need them. Flashing erases everything on it."),
      el("li", {}, "Unplug its power, and Ethernet if that powers it."),
      el("li", {}, "Connect this computer to its USB-C port. On a Luma P2, that's the flash port. On a Limelight 4, hold the config button while you connect it, then let go."))),
    el("section", { class: "part" }, el("h2", {}, "What to erase"),
      F.now?.waiting ? pick(CAMERA) : p("soft", "No camera connected yet. It shows up here by itself."),
      drives.map(pick)),
    el("section", { class: "part" }, el("h2", {}, "Image"),
      el("label", { class: "pick" }, el("input", { type: "checkbox", id: "own-image", checked: F.own, onchange: () => { F.own = !F.own; draw(); } }),
        el("div", {}, "Use an image file from this computer", p("soft small", "Otherwise Lodestar downloads the one for its own version from GitHub."))),
      F.own ? el("div", { class: "form" }, el("label", {}, "Image file",
        el("input", { id: "image-file", value: F.form.file, placeholder: "~/Downloads/lodestone-luma.img.xz", spellcheck: "false", oninput: (e) => { F.form.file = e.target.value; document.getElementById("flash-go").disabled = !(F.picked && F.form.file.trim()); } }))) : ""),
    S.confirm === "flash" && F.picked
      ? el("div", { class: "form" }, p("warn", `Everything on ${F.picked.name}${F.picked === CAMERA ? "" : ` (${inGB(F.picked.size)})`} will be erased.`),
        el("div", { class: "row" }, button(`Erase ${F.picked.name} and write Lodestone`, flashNow, { class: "go", id: "flash-go", disabled: !ready || !!S.busy }),
          button("Cancel", () => { S.confirm = null; draw(); })))
      : el("div", { class: "row" }, button("Flash…", () => { S.confirm = "flash"; draw(); }, { class: "go", id: "flash-go", disabled: !ready || !!S.busy })),
  ];
}
