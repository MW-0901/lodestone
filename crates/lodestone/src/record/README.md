# Lodestone recordings (format 1)

Lodestone writes this file each time it starts recording.

Each run has a folder in `sessions/`. You can download or delete them on the **System** page.

`*.csv.gz` files are compressed CSV with a header row, in parts of 10 minutes (`-000`, `-001`, ...).
They're written out every 2 s, so if the camera loses power you can still read them up to then,
though `zcat` complains about the end.

`t` is in seconds, on the same clock in all of a run's files. `wall` is Unix time. `cap_us` and
`server_t` are on the robot's clock.

## frames-NNN.csv.gz: one row per camera frame

{FRAMES}

## dets-NNN.csv.gz: one row per tag found

{DETECTIONS}

## robot-NNN.csv.gz: poses from the robot

{ROBOT}

## system.csv.gz: once a second

`t`, `wall`, `uptime`, then:

{SYSTEM}

## events.jsonl: one per line

Each has `t`, `wall` and `kind`.

{EVENTS}

## snapshots/

`<seq>_<reason>.png` is the strip as the camera saw it, and the `.json` next to it says what
Lodestone made of it. The reasons are `no_pose` (tags but no pose), `gate_reject` (the pose was held
back as an outlier), `tag_lost` (a tag vanished though the strip hadn't moved) and `periodic`.

## meta.json and summary.json

`meta.json` has the version, all settings, and the camera's calibration and mount. `code_hash`
identifies the exact program, so check it before comparing two runs. `summary.json` has the totals,
updated every 10 s. `index.jsonl`, next to `sessions/`, has the summary of every finished run.
