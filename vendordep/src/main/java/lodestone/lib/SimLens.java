package lodestone.lib;

import java.util.ArrayList;
import java.util.List;
import org.wpilib.fields.FieldTag;
import org.wpilib.math.geometry.Pose3d;
import org.wpilib.math.geometry.Transform3d;
import org.wpilib.math.geometry.Translation3d;

/**
 * Works out which tags a simulated camera sees, by the same rules as Lodestone's own.
 *
 * @param focalLength in pixels
 */
record SimLens(double focalLength) {
  private static final double WIDTH = 1280;
  private static final double HEIGHT = 800;

  /** Lodestone reads only this many rows of each picture, and moves them to follow the tags. */
  static final double STRIP_HEIGHT = 300;

  private static final double HALF_TAG = 0.1651 / 2;
  private static final double MIN_DISTANCE = 0.15;
  static final double MAX_DISTANCE = 6;
  private static final double MIN_FACING = Math.cos(Math.toRadians(75));

  /** A tag in the picture: its distance in meters, and its rows with the white border around it. */
  record Seen(FieldTag tag, double distance, double top, double bottom) {}

  /** What one frame has: where its strip starts, and the tags that are fully inside. */
  record Frame(double stripTop, List<Seen> tags) {}

  static SimLens fromHorizontalFov(double radians) {
    return new SimLens(WIDTH / 2 / Math.tan(radians / 2));
  }

  /** The strip with the most tags; of those, the one with the nearest. */
  Frame look(Pose3d camera, List<FieldTag> tags) {
    List<Seen> inPicture = inPicture(camera, tags);
    Frame best = new Frame((HEIGHT - STRIP_HEIGHT) / 2, List.of());
    for (Seen first : inPicture) {
      double top = Math.min(first.top, HEIGHT - STRIP_HEIGHT);
      List<Seen> inStrip =
          inPicture.stream()
              .filter(t -> t.top >= top && t.bottom <= top + STRIP_HEIGHT)
              .toList();
      if (inStrip.size() > best.tags.size()
          || (inStrip.size() == best.tags.size() && nearest(inStrip) < nearest(best.tags))) {
        best = new Frame(top, inStrip);
      }
    }
    return best;
  }

  /** Every tag that is fully in the picture, whichever rows the strip has. */
  List<Seen> inPicture(Pose3d camera, List<FieldTag> tags) {
    List<Seen> found = new ArrayList<>();
    for (FieldTag tag : tags) {
      Seen seen = see(camera, tag);
      if (seen != null) {
        found.add(seen);
      }
    }
    return found;
  }

  private static double nearest(List<Seen> tags) {
    return tags.stream().mapToDouble(Seen::distance).min().orElse(Double.POSITIVE_INFINITY);
  }

  /** Null if the camera can't use this tag. */
  private Seen see(Pose3d camera, FieldTag tag) {
    Pose3d pose = tag.getPose();
    Translation3d fromTag = new Transform3d(pose, camera).getTranslation();
    double distance = fromTag.getNorm();
    // Tags face along their own +X
    if (distance < MIN_DISTANCE
        || distance > MAX_DISTANCE
        || fromTag.getX() / distance < MIN_FACING) {
      return null;
    }
    Transform3d toTag = new Transform3d(camera, pose);
    // The middle of the picture, as pixels are counted from their centers
    double middleU = (WIDTH - 1) / 2;
    double middleV = (HEIGHT - 1) / 2;
    double[] u = new double[4];
    double[] v = new double[4];
    for (int i = 0; i < 4; i++) {
      double y = i == 0 || i == 3 ? HALF_TAG : -HALF_TAG;
      double z = i < 2 ? HALF_TAG : -HALF_TAG;
      Translation3d corner =
          new Translation3d(0, y, z).rotateBy(toTag.getRotation()).plus(toTag.getTranslation());
      if (corner.getX() < 0.1) {
        return null; // behind the camera
      }
      u[i] = middleU - focalLength * corner.getY() / corner.getX();
      v[i] = middleV - focalLength * corner.getZ() / corner.getX();
    }
    double side = 0;
    for (int i = 0; i < 4; i++) {
      int next = (i + 1) % 4;
      side += Math.hypot(u[next] - u[i], v[next] - v[i]) / 4;
    }
    double border = side / 8 + 2;
    double top = min(v) - border;
    double bottom = max(v) + border;
    boolean inside =
        min(u) - border >= 0 && max(u) + border < WIDTH && top >= 0 && bottom < HEIGHT;
    return inside ? new Seen(tag, distance, top, bottom) : null;
  }

  private static double min(double[] values) {
    return Math.min(Math.min(values[0], values[1]), Math.min(values[2], values[3]));
  }

  private static double max(double[] values) {
    return Math.max(Math.max(values[0], values[1]), Math.max(values[2], values[3]));
  }
}
