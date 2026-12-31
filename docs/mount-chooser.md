# How the mount chooser works

**Misc tools → Mount chooser** in Lodestar looks for the best places to put a robot's cameras. This
is how it decides, and how far to trust it. The solver is in
[`mounts.rs`](../crates/lodestar-core/src/mounts.rs), and what blocks the view is in
[`sight.rs`](../crates/lodestar-core/src/sight.rs).

No robot has confirmed its results yet. Use them to compare layouts and to get a starting point.

## In short

1. Work out which tags can be seen from where on the field.
2. Try thousands of rough mounts, and note what each one sees.
3. Find the set of them that scores best together.
4. Fine-tune that set in small steps.
5. Check the result again on a finer grid, and report that.

Steps 3 to 5 run three times, for up to three options: best at your starts, balanced, and best over
the field. Options that end up the same are shown once. Without starts, there's only the last one.

## What it knows

| | From |
|---|---|
| Field and tags | AdvantageScope's 3D field, downloaded when you choose it. Only 2026's says where its tags are |
| Lens | Your cameras' calibration, or a camera model that you pick |
| Robot | Its size and height, and the areas you draw where no camera may go |
| Starts | Where you put the robot on the field |
| Margins | How far off the robot and the cameras may be. 2 in, 3° of heading and 2° of tilt, unless you change them |

It doesn't know about other robots, loose game pieces, or parts of your robot that you didn't draw.

## What a camera sees

A tag counts as seen if all of these are true:

- It's between 0.15 and 6 m away, and turned less than 75° from the camera.
- All of it is in the picture, with its white border, and its sides are at least 24 pixels long.
- Nothing solid on the field is in front of its corners or its middle.
- None of the areas you drew is in front of its corners.

Solid means everything in the field's 3D model except its game pieces and parts that are more than
half see-through, such as polycarbonate. Checking that is slow, so it's done once for the whole
field: for every 5 cm square, at heights up to 6 cm apart. After that it's only looked up.

The same model says where the robot fits. Anything between 20 cm and the robot's height is in its
way, so a short robot can go under things that a tall one can't. For this, the robot is a circle as
wide as its shorter side.

## The mounts it tries

- **Places:** about every 15 cm around the frame, and around each area you drew.
- **Heights:** up to five, evenly spaced from the lowest to the highest you allow. They're at most
  20 cm apart, unless that range is over 80 cm. Also just above and below each area.
- **Directions:** every 10° around, and from 10° down to 50° up in steps of 10°. Never rolled.

It leaves out mounts that are too close to the edge or to an area, and those that would look across
the robot. An area is the exception: its height says what it hides, so a camera can look over a low
intake. Two cameras can't be in the same spot, and cameras that you keep in place are in every set.

## The score

A set's score has two parts.

**The field:** places every 60 cm where the robot fits, each at 16 headings. Each one is worth more
with more different tags in view, but every further tag adds less:

| Tags in view | 0 | 1 | 2 | 3 | 4 |
|---|---|---|---|---|---|
| Worth | 0 | 0.60 | 0.84 | 0.94 | 0.97 |

So a set gains more from seeing one tag in a blind spot than a fourth one elsewhere. The average
over all places is the field's part, from 0 to 1. A third of them have the cameras tilted too low by
the margin, and a third too high.

**The starts:** each one is tried in 81 cases: as you drew it, and with the robot moved, turned and
its cameras tilted by the margins. In each case, what counts is the best pose that any one camera gets
from a single picture. Its worth, from 0 to 1, comes from how exact that pose should be:

- An error of 5 cm or of 1.5° (one standard deviation) halves it.
- A pose from only one tag counts a quarter, because it can be mirrored.
- Lodestone reads a strip of 300 rows at a time, so tags only count together if they fit in 252 of
  them, which leaves some room at the edges.

That assumes corners found to within a pixel. Nobody knows how exactly a field's tags are placed, so
it averages over 0.5, 1 and 1.5 cm.

The three options differ only in how much each start counts next to the whole field:

| Option | Each start counts |
|---|---|
| Best at your starts | 10 times the field |
| Balanced | As much as the field |
| Best over the field | A tenth of the field |

## Finding the best set

This is a *maximum coverage* problem: choose a few of many views so that together they cover the
most. There are far too many sets to try them all.

**The search.** It starts from 48 different mounts. From each, it adds cameras one at a time, always the
one that adds the most. Then it takes each camera out in turn and puts it in the best place next to the
others, until none moves. The best of the 48 results wins. The same request always gives the same
answer.

**The limit.** That doesn't prove there's nothing better, so it also works out the most that any set
of the same rough mounts could score. A camera never adds more to a larger set than to a smaller one, and
that gives a limit without trying every set (a Lagrangian bound). The page says how far the result is
below it, such as "can't score more than 5% better". The real difference is usually smaller: when this
was compared with the proven best in 18 small cases with four cameras, the search had found the best
every time.

**The proof.** **Prove that they're the best** goes on until every other set is ruled out (branch and
bound). It can take hours. It counts sets within 0.002 of the best score as equally good.

**Fine-tuning.** The chosen cameras then move, one at a time, in steps of 8 cm and 5°, then 4 cm and
2°, then 2 cm and 1°, for as long as the score gets better. This uses a finer grid of the field: every
45 cm, at 20 headings. The limit and the proof are about the rough mounts only, not about places in
between.

## What the page reports

The result is checked again on more places and cases than the search used:

- **Sees a tag, two or more:** the share of places every 25 cm, at 36 headings.
- **Dependable start:** in at least 99% of 4,000 cases within the margins, one camera sees two tags at
  once.
- **Poses within:** what the error should stay under, as two standard deviations, leaving out the
  worst 5% of those cases. It's a range, for tags placed to within 0.5 cm and to within 1.5 cm.

Mounts that you drag or type in are checked in the same way, so they can be compared directly.

## Speed

Every step is spread over the processor's cores: 80% of them with **Cooler**, or all of them with
**Full speed**. For a robot with an intake and two starts on the 2026 field, 3 cameras took about
10 seconds, 4 cameras 11, and 6 cameras 19, on a laptop with a Core Ultra 7 155H using 17 threads.

## How far to trust it

- **Solid:** what a camera sees matches Lodestone's own code in the tests, apart from what blocks
  the view. In small tests, the proof found the same best score as trying every set.
- **Rough:** the field is looked at in squares and steps, so small blind spots can be missed.
- **Chosen, not measured:** what further tags are worth, how much starts count, and how exact corners
  and tags are.

Several sets often score nearly the same. If one of them is easier to build, it's a fine choice.
