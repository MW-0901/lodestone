# Config sync: specification

**Status: built. Not used at a real event yet.** [Setup](setup.md) has the short version.

How the settings of all your cameras live in one git repository, and how Lodestar keeps the
cameras and the repository the same.

## The idea

1. **`main` is what every camera should be running.** Nobody edits it directly.
2. **Changes are made on a branch**, tried on a real camera, and merged like code.
3. **Lodestar notices any difference and offers to fix it.** It never changes a camera by itself.
4. **Cameras don't need the repository.** Each has its complete settings and runs without Lodestar,
   git or the internet.

A camera that isn't linked to a repository works as it does today, with its own versions and
branches.

In this document, **the camera's page** is the web page that the camera hosts itself. It opens in any
browser, and Lodestar shows the same page in its own window under **Camera page**.

## The folder

Any git repository works, such as your robot code, if it has this at the top:

```
lodestone-config/
  lodestone.json              {"format": 2}
  shared.json                 settings for every camera
  layouts/                    imported field layouts
  cameras/
    comp-front-left.json      one file per camera, named after it
    practice-front-left.json
```

`shared.json`:

```json
{
  "settings": {
    "analog_gain": 32,
    "field_layout": "field_2026_rebuilt_welded.csv",
    "team": "1234"
  }
}
```

`cameras/comp-front-left.json`:

```json
{
  "settings": {
    "exposure_lines": 80,
    "mount_from_front": 0.0929,
    "mount_pitch": 20.0
  },
  "lens": {
    "measured_on": "3f9a1c07",
    "fx": 912.4,
    "fy": 912.1
  }
}
```

- The names are the same as in a camera's `settings.json`.
- Sorted, one setting per line. Two people changing different settings rarely conflict.
- **`shared.json` has every shared setting, also those at their default.** The examples here are
  shortened. A camera's file has its own mount and offsets, and only the shared settings it overrides.
- **Camera names** are the `device_name` setting: 1 to 40 lowercase letters, digits and dashes, and
  unique in the repository. With two robots, put the robot in the name.
- **Never in the folder:** SSH keys, passwords, user names and addresses. They stay on your
  computer, since robot code is often public.

### Where each setting goes

| Kind | Settings | Where |
|---|---|---|
| **Shared** | Team, field, disabled tags, exposure and gain, strip, tuning, outlier gate, UDP port, recording, robot size, ChArUco board | `shared.json`. A camera's file can override any of them |
| **This camera** | Mount, latch offset, timestamp offset | Only the camera's file |
| **Lens** | fx, fy, cx, cy, distortion, "lens calibrated" | Only `lens` in the camera's file |
| **This device** | Video nodes, data folder, CPU core, real-time priority, camera backend, competition lock | Nowhere. They stay on the camera and are never synced or compared |

A camera's settings are `shared.json`, then the camera's file on top.

### When Lodestone's defaults change

Because the values are written out, an update that changes a default changes nothing on your cameras,
and two cameras with different versions of Lodestone still get the same values.

An update can also add a setting that the repository doesn't have yet. Cameras then keep the value they
have, which is normally the default, and Lodestar and `check-config` list what's missing. Lodestar offers to add it on a branch.

### Spares and the lens

`measured_on` is the hardware the lens was measured on: a short hash of the Pi's serial number. If a
camera with other hardware gets the name, **Lodestar doesn't send the lens**. The camera keeps its
own, and Lodestar says so.

It can't tell when only the camera module on a Pi was swapped. Calibrate again after doing that.

### Checks

The whole folder is checked before anything is sent. Any of these is an error that names the file
and the setting, and nothing is sent to any camera:

- broken JSON, an unknown setting, or a value out of range
- a setting in the wrong file, or a bad camera name
- a field layout that isn't there or can't be read
- a `format` newer than this Lodestar knows

`lodestone check-config FOLDER` does the same checks, so a robot repository can run it in CI.

## What a camera remembers

Next to its settings, a linked camera keeps:

- which repository and branch its settings came from, and the commit. The repository is known by its
  first commit, which is the same in every copy, and by its name, but never by its address
- **the settings as they were sent**, to tell later who changed what
- its hardware ID

## Noticing differences

Lodestar compares three things, setting by setting: what the repository's `main` says, what was last
sent, and what the camera has now. It compares **settings, not commits**. In a robot repository most
commits are only code, and those must not make every camera look outdated.

| State | Meaning | What Lodestar does |
|---|---|---|
| **In sync** | The camera has what `main` says | Nothing |
| **Outdated** | `main` changed since the last sync | Pop-up: sync |
| **Changed on the camera** | It differs from what was sent, without a branch. Someone edited the file by hand | Pop-up: keep the changes on a branch, or undo them |
| **Both changed** | Both of the above | Pop-up with both sides. Nothing is preselected |
| **On a branch** | Someone is trying something | Badge, and listed in the match check. It also says if there are changes that aren't saved to the repository |
| **Merged** | On a branch, but `main` now says the same | Pop-up: go back to `main` |
| **Newer than this computer** | It came from a commit this computer doesn't have, and its settings differ from `main` | Asks you to pull first, since syncing could undo a teammate's work. See below if you can't |
| **Not synced yet** | The repository has a file with its name, but it was never synced | Pop-up: sync |
| **Another repository** | It's linked to a different one | Badge |
| **Not in the repository** | Linked, but there's no file with its name | Pop-up: add it, or pick its name |

Lodestar checks when a camera connects, when its window gets the focus, and every 10 seconds. It
fetches from the remote when it opens and every 5 minutes. Without internet, it uses what it has and
shows how old that is.

**Which `main`:** the local or the remote one, whichever contains the other. If each has commits the
other lacks, Lodestar says so and syncs nothing until you've merged them. Edits you haven't
committed don't count.

If a camera already has the settings `main` says, it's in sync, even if its commit is unknown here. So
a rebase alone doesn't cause a warning.

### When you can't pull the newer commit

The laptop that has it may be dead or at home. **Replace anyway...** then shows every setting that
would change, with the camera's value and yours, and offers:

- **Keep the camera's version** (preselected): Lodestar saves the camera's settings to a new branch
  here, and changes nothing on the camera. Merge that branch, and nothing is lost.
- **Replace it with my `main`**: Lodestar saves the camera's settings to a branch first anyway, then
  syncs.

It's done one camera at a time, and never from the pop-up's Sync button.

## The match check

**Ready for a match?** in Lodestar checks all cameras and lists what isn't ready:

- on a branch, and which one
- changes that aren't saved to the repository
- out of sync
- not connected, Lodestone not running, or in bench mode
- different versions of Lodestone
- competition lock off

Being on a branch isn't an error: in the pits it's often on purpose. The check says "3 cameras on
`lodestone/match-12-exposure`" and leaves the decision to you. A camera on a different branch from the
others stands out.

**A dead camera shouldn't take its changes with it.** While a camera is on a branch, Lodestar keeps a
copy of its latest settings on the computer. If the camera is gone, you can still save that copy to the
repository or put it on a spare. Changes made while no Lodestar was connected aren't in it.

## The pop-up

One for all cameras together:

```
2 cameras are out of sync with main

[x] comp-front-left    Exposure 100 -> 80, Behind front edge 0.09 -> 0.07 m
[x] comp-back          Exposure 100 -> 80
[ ] practice-front     changed on the camera: Gain 16 -> 64          [Choose...]

Syncing restarts Lodestone on them for a few seconds.

                                            [Not now]   [Sync 2 cameras]
```

It has to be useful without being annoying:

- **"Not now" lasts until something changes** on `main` or on that camera. The Devices list keeps a
  badge, so nothing is hidden.
- **It never appears while the robot is enabled or connected to a match system**, during a bench
  test or calibration, or over another dialog. It waits.
- **It never syncs by itself**, not even after a countdown.
- Cameras with the competition lock on are listed, but can't be ticked.
- Cameras that aren't connected don't cause a pop-up. They're checked when they come back.

## Syncing

For each ticked camera, separately:

1. Check that the robot isn't enabled or in a match, and that the camera's settings are still what
   the pop-up showed. If not, stop and show the new difference.
2. Send settings, layouts and where they came from in one request. The camera checks everything,
   then saves all of it or nothing, as a new version in its own history.
3. If a changed setting needs it and Lodestone was running, restart it, and wait until it runs again.
4. If it doesn't come back within 15 seconds, **put the old settings back** and report why.

One camera failing doesn't stop the others. The result lists each one. If a camera's Lodestone is too
old for one of the settings, Lodestar offers to update it first.

## Read-only main

On a linked camera on `main`, the page shows all settings but refuses to change them, except the ones
that belong to the device. The camera itself refuses, not just the page. This prevents mistakes. It
isn't a security feature.

**Make changes** starts a branch in one click. The name is filled in, like
`lodestone/comp-front-left-1224`, and can be edited. Calibrating the lens or mount asks for a branch
before it saves.

The **competition lock** is stronger and separate: no changes, no branches, no syncing until it's
turned off.

## In the pits: use this on all cameras now

For a change you've tried on one camera and want everywhere before the next match. It has to be faster
than changing each camera by hand, or people will do that instead.

**Use on other cameras...** is offered on any camera that's on a branch:

1. It lists the changes and the other cameras. All connected cameras that are on `main` are ticked.
   Mount, offsets and lens belong to one camera and are never offered.
2. One button saves the changes to the branch as "all cameras", and puts the ticked cameras on that
   branch. It uses the same steps as syncing, with the same way back if a camera doesn't return.

No merge, no internet, and one dialog. The cameras stay on the branch until you've merged it, after
which one pop-up takes them all back to `main`.

If a camera is out of date with `main`, it gets those changes too, and the dialog shows them. A camera
that's on another branch isn't ticked, since that would replace what's being tried there.

## Saving to the repository

On a branch, Lodestar shows what's different from `main`, and **Save to repository**:

1. For each changed setting of the shared kind, choose **all cameras** or **only this one**. Team and
   field layout start on "all", the rest on "only this one".
2. **If another camera's file has its own value** for something you save for all cameras, that camera
   wouldn't change. Lodestar lists it, like "comp-back has its own exposure, 60", and lets you keep it
   or remove it. Keeping is preselected, because someone probably chose it for a reason. "Use on other
   cameras" asks the same.
3. Lodestar commits to that branch, with your git name. The message lists the changes and can be
   edited.
4. **Push** sends the branch to the remote, and offers a link to open a pull request.

After it's merged, the other cameras show up as outdated and the first one as merged. One pop-up
handles them all.

### Rules for your repository

Lodestar works on the copy you already have, or clones one for you. It uses your own git, so your
usual sign-in works. It:

- only changes files in `lodestone-config/`
- **never touches your checked-out files or branch.** It reads `main` and writes branches directly in
  git. If the branch it needs to write is the one you have checked out, it asks you to switch first
- never commits to `main`, force-pushes, merges, rebases or deletes a branch

## Walkthroughs

**First time.** In Lodestar, open **Config**, and pick your repository. If it has no
`lodestone-config/`, Lodestar makes one from the cameras you have: settings they all share go in
`shared.json`, the rest in each camera's file. You look it over, and it's saved on a branch. Merging
that branch links the cameras.

**Changing a setting.** Make changes, try it, Save to repository, Push, merge. Lodestar offers to sync
the rest.

**In the pits, without internet.** Make changes on one camera and try it. Press **Use on other
cameras**. Before the match, press **Ready for a match?**. Back home, push the branch and merge it, and
Lodestar offers to take all cameras back to `main`.

**A camera breaks.** Give the spare the broken one's name. It gets the mount and all other settings,
and keeps its own lens. Then save, so that the file has the spare's lens.

**Undoing a bad change.** Revert it in git, like any commit. The cameras become outdated, and
syncing brings the old settings back.

**Two laptops.** The one that's behind says that the camera is newer and asks you to pull. If the other
laptop is gone, save the camera's version to a branch and go on from there.

## Not included

- Cameras pulling from a remote. They'd need internet and a sign-in, and could change between
  matches.
- Syncing Lodestone itself. Updating the program stays a separate button.
- Recordings and bench test results.

## Build order

1. The folder format, its checks, and `check-config`
2. Linking a camera, comparing, the states in the Devices list, and the match check
3. Syncing, with putting the old settings back, and "Replace anyway"
4. The pop-up
5. Read-only `main`, branches on the camera's page, and the copy Lodestar keeps
6. Save to repository, "Use on other cameras", and Push
7. First-time setup from existing cameras, and cloning
