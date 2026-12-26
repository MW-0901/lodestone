package lodestone.lib;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.Comparator;
import java.util.List;
import org.junit.jupiter.api.Test;
import org.wpilib.fields.Field;
import org.wpilib.fields.FieldTag;
import org.wpilib.fields.Fields;
import org.wpilib.math.geometry.Pose2d;
import org.wpilib.math.geometry.Pose3d;
import org.wpilib.math.geometry.Rotation2d;
import org.wpilib.math.geometry.Rotation3d;
import org.wpilib.math.geometry.Transform3d;

class SimLensTest {
  private static final SimLens LENS = SimLens.fromHorizontalFov(Math.toRadians(80));
  private static final List<FieldTag> TAGS =
      Field.loadField(Fields.FRC_2026_REBUILT_WELDED).getTags();

  /** visible-tags.txt has random poses, and what {@code visible_tags} in crates/common gives. */
  @Test
  void seesTheSameTagsAsLodestone() throws IOException {
    int seen = 0;
    for (String line : lines()) {
      String[] parts = line.split("\\|", -1);
      double[] robot = numbers(parts[0]);
      double[] m = numbers(parts[1]);
      Pose3d camera =
          new Pose3d(new Pose2d(robot[0], robot[1], new Rotation2d(robot[2])))
              .transformBy(new Transform3d(m[0], m[1], m[2], new Rotation3d(m[3], m[4], m[5])));
      List<SimLens.Seen> got =
          LENS.inPicture(camera, TAGS).stream()
              .sorted(Comparator.comparing(t -> t.tag().getID()))
              .toList();
      String[] want = parts[2].isBlank() ? new String[0] : parts[2].trim().split(" ");
      assertEquals(want.length, got.size(), line);
      for (int i = 0; i < want.length; i++) {
        double[] tag = numbers(want[i].replace(':', ' '));
        assertEquals(tag[0], got.get(i).tag().getID(), line);
        assertEquals(tag[1], got.get(i).distance(), 0.001, line);
        assertEquals(tag[2], got.get(i).top(), 0.1, line);
        assertEquals(tag[3], got.get(i).bottom(), 0.1, line);
        seen++;
      }

      SimLens.Frame frame = LENS.look(camera, TAGS);
      assertEquals(got.isEmpty(), frame.tags().isEmpty(), line);
      assertTrue(frame.stripTop() >= 0 && frame.stripTop() <= 500, line);
      for (SimLens.Seen tag : frame.tags()) {
        assertTrue(tag.top() >= frame.stripTop(), line);
        assertTrue(tag.bottom() <= frame.stripTop() + SimLens.STRIP_HEIGHT, line);
      }
    }
    assertTrue(seen > 300, seen + " tags");
  }

  private static List<String> lines() throws IOException {
    try (var in = SimLensTest.class.getResourceAsStream("/visible-tags.txt")) {
      return new String(in.readAllBytes(), StandardCharsets.UTF_8)
          .lines()
          .filter(line -> !line.startsWith("#"))
          .toList();
    }
  }

  private static double[] numbers(String text) {
    return Arrays.stream(text.trim().split(" +")).mapToDouble(Double::parseDouble).toArray();
  }
}
