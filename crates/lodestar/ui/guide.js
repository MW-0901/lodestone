"use strict";
// The setup guide: what to do, in order, and which of it is done. Uses what's in app.js.

const G = { open: {} }; // step -> opened or closed by hand
const LIBRARY = "https://raw.githubusercontent.com/MW-0901/lodestone/maven/LodestoneLib.json";
const EXAMPLE = `private final LodestoneCamera front = new LodestoneCamera("front");

@Override
public void robotPeriodic() {
  poseEstimator.update(gyroAngle(), modulePositions());

  front.getLatest().ifPresent(m ->
      poseEstimator.addVisionMeasurement(m.pose(), m.timestamp(), m.stdDevs()));
}`;

const toPage = (text, page, props = {}) => button(text, () => go(page), props);
// Opens the camera's own page at one of its pages
const toCamera = (text, at) => button(text, () => { S.at = at; go("page"); });
const buttons = (...all) => el("div", { class: "row" }, all);

// [name, done (null: Lodestar can't tell), what to show]
function guideSteps() {
  const name = S.who;
  const s = S.status[name];
  const ok = s && !s.error;
  const set = ok ? s.setup : {};
  const passed = (test) => !!name && !!lastRun(test)?.passed;
  const off = ok && !s.page ? p("dim small", "The camera's page is off until Lodestone runs. Press Start there.") : null;
  return [
    ["Connect a camera", !!ok, () => [
      s?.error ? p("bad", s.error) : null,
      p("", el("strong", {}, "A Luma P2 or Limelight 4: "), "flash it over USB-C first, then add it."),
      p("", el("strong", {}, "A Raspberry Pi 5 with an OV9281 camera: "), "it needs Lodestone's camera driver, which you build on it. Setup in Lodestone's docs has the steps. Then add it."),
      buttons(toPage("Flash a camera", "usb"), toPage("Add over the network", "add", { class: "go" }))]],
    ["Start Lodestone", !!(ok && s.version), () => [
      p("", "The first start installs Lodestone on the camera. After that, Start asks before updating it."),
      buttons(name ? startStop(name, { class: "go" }) : null)]],
    ["Check the hardware", passed("health") && passed("capture") && passed("latch"), () => [
      p("", "Run Health, Capture speed and Strip timing. Each says what to do if it fails."),
      buttons(...["health", "capture", "latch"].map((t) => toPage(`${nameOf(t)}${passed(t) ? ": passed" : ""}`, t)))]],
    ["Show it a tag", passed("recovery"), () => [
      p("", "Print a 36h11 AprilTag at full size: the black square is 6.5 in (165.1 mm) across. Run Tag recovery with it in view."),
      p("", "To see what the camera sees, start it in bench mode and open its page."),
      buttons(toPage("Tag recovery", "recovery"), name ? benchStart(name) : null, toCamera("Open the camera's page", "dash"))]],
    ["Name it, and enter your team", !!(ok && s.camera && set.team), () => [
      ok ? p("soft", `Name: ${s.camera || "none yet"}. Team or robot address: ${set.team || "none yet"}.`) : null,
      p("", "Your robot code uses the name, such as front. Without a team number, poses go nowhere."),
      buttons(toCamera("Open Network", "net")), off]],
    ["Choose the field", ok && set.field ? true : null, () => [
      ok ? p("soft", `Now: ${set.field || "the 2026 field, welded"}.`) : null,
      p("", "Pick the layout of the field you play on. WPILib and Limelight files can be imported."),
      buttons(toCamera("Open Field & tags", "field")), off]],
    ["Measure where the camera sits", !!(set.frame_measured && set.mounted), () => [
      ok ? p("soft", `Frame size: ${set.frame_measured ? "measured" : "not measured yet"}. Camera: ${set.mounted ? "placed" : "not placed yet"}.`) : null,
      p("", "Measure to the lens from the front left corner of the frame, without bumpers, and up from the floor. If this is wrong, so is every pose."),
      p("", "Round frame? Put a straight board against the front and another against the left side, at a right angle. Measure from the corner where they meet, and enter the frame's diameter as both its length and its width."),
      p("", "Enter the frame's length and width too, and turn on Frame size is measured."),
      buttons(toCamera("Open Camera mount", "mount")), off]],
    ["Calibrate the lens", !!set.lens_calibrated, () => [
      p("", "Every lens is a little different, and distances and angles depend on it. You need a ChArUco board on something flat and stiff."),
      p("", "Calibrate again if you change the lens or touch its focus."),
      buttons(toCamera("Open Calibration", "calib")), off]],
    ["Check that poses arrive", passed("nt"), () => [
      p("", "This computer stands in for the robot and checks every pose."),
      buttons(toPage("Robot connection", "nt"))]],
    ["Read poses in your robot code", null, () => [
      p("", "For Java and WPILib 2027. In VS Code, open WPILib: Manage Vendor Libraries, then Install new libraries (online), and enter:"),
      el("input", { id: "library", readonly: true, value: LIBRARY, "aria-label": "Library address", onfocus: (e) => e.target.select() }),
      p("", `Then give the camera's poses to your pose estimator.${ok && s.camera ? "" : " Use your camera's name instead of front."}`),
      el("pre", { class: "log", tabindex: "0", "aria-label": "Example" }, ok && s.camera ? EXAMPLE.replace('("front")', `(${JSON.stringify(s.camera)})`) : EXAMPLE),
      p("soft", "Poses use WPILib 2027's field coordinates: from the center of the field, with X toward the blue alliance.")]],
    ["Before an event", null, () => [
      p("", "With several cameras, keep their settings in git, so that a spare can take over. Then look at Ready for a match? before each one."),
      buttons(toPage("Config", "config"), toPage("Ready for a match?", "match"))]],
  ];
}

PAGES.guide = () => {
  if (S.who && !S.status[S.who]) { check(S.who).then(draw); return p("dim", "Checking…"); }
  const steps = guideSteps();
  const next = steps.findIndex(([, done]) => done === false);
  const count = steps.filter(([, done]) => done).length;
  return [
    p("soft", `${S.who ? `${nameFor(S.who)}: ` : ""}${count === 1 ? "1 step" : `${count} steps`} done.`),
    el("ol", { class: "guide" }, steps.map(([name, done, body], i) => {
      const open = G.open[name] ?? i === next;
      const [cls, mark] = done ? ["good", "Done"] : i === next ? ["warn", "Next"] : ["dim", ""];
      return el("li", {}, el("details", { open },
        el("summary", { id: `step-${i}`, onclick: () => { G.open[name] = !open; } }, el("span", {}, `${i + 1}. ${name}`), el("span", { class: `small ${cls}` }, mark)),
        el("div", { class: "form" }, body().flat().filter(Boolean))));
    })),
  ];
};
