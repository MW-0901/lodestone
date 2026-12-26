package lodestone.lib;

import org.wpilib.math.geometry.Pose2d;
import org.wpilib.math.linalg.Matrix;
import org.wpilib.math.numbers.N1;
import org.wpilib.math.numbers.N3;

/**
 * Where a camera saw the robot, from one picture.
 *
 * <p>{@code pose}, {@code timestamp} and {@code stdDevs} are what {@code addVisionMeasurement}
 * takes, in the same order.
 *
 * @param camera the camera's name
 * @param pose the robot's pose, in WPILib 2027's field coordinates
 * @param timestamp when the picture was taken, in seconds of the robot's clock
 * @param stdDevs [x, y, theta] in meters and radians, made for WPILib's pose estimators: larger
 *     than {@code frameStdDevs}, by an amount that depends on the time since the last measurement
 *     you were given. Pass them on as they are. x and y are equal, because WPILib applies them
 *     along the robot's axes and not the field's.
 * @param frameStdDevs [x, y, theta] exactly as the camera sent them: how far off this one picture
 *     may be. Far too small for WPILib's pose estimators; use them for logging or your own filter.
 * @param tagCount how many tags the pose came from
 */
public record LodestoneMeasurement(
    String camera,
    Pose2d pose,
    double timestamp,
    Matrix<N3, N1> stdDevs,
    Matrix<N3, N1> frameStdDevs,
    int tagCount) {}
