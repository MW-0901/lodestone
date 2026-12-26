package lodestone.lib;

/**
 * How a camera is doing.
 *
 * @param state what it's doing
 * @param fps camera frames in the last second
 * @param temperature of its processor, in °C
 */
public record LodestoneStatus(State state, double fps, double temperature) {
  /** What a camera is doing. */
  public enum State {
    /** Not looking for tags. */
    IDLE,
    /** Following tags. */
    TRACKING,
    /** Lost the tags a moment ago, and looking where they should be. */
    COASTING,
    /** Looking where the pose from {@code sendRobotPose} says a tag should be. */
    REACQUIRE,
    /** Searching the whole picture. */
    SWEEP,
    /** Something this version of the library doesn't know. */
    UNKNOWN
  }
}
