package lodestone.lib;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.Arrays;
import java.util.Random;
import org.junit.jupiter.api.Test;
import org.wpilib.math.estimator.SwerveDrivePoseEstimator;
import org.wpilib.math.geometry.Pose2d;
import org.wpilib.math.geometry.Rotation2d;
import org.wpilib.math.geometry.Translation2d;
import org.wpilib.math.kinematics.SwerveDriveKinematics;
import org.wpilib.math.kinematics.SwerveModulePosition;
import org.wpilib.math.linalg.Matrix;
import org.wpilib.math.linalg.VecBuilder;
import org.wpilib.math.numbers.N1;
import org.wpilib.math.numbers.N3;

/**
 * What the library's standard deviations do in WPILib's real pose estimator, in a robot loop of 200
 * Hz that takes the newest measurement each time. It prints the numbers that the README quotes.
 */
class EstimatorTest {
  private static final double LOOP = 0.005;
  private static final double LATENCY = 0.005;
  private static final double[] RATES = {30, 50, 120, 200, 354};

  /** Turns a measurement into the standard deviations to give the estimator. */
  private interface Choice {
    Matrix<N3, N1> of(LodestoneMeasurement m);
  }

  private static final Choice LIBRARY = LodestoneMeasurement::stdDevs;
  private static final Choice UNSCALED = LodestoneMeasurement::frameStdDevs;
  private static final Choice TIMES_100 = m -> m.frameStdDevs().times(100);

  /** A still robot whose wheels slip, watched by one camera. */
  private static final class Run {
    final Random random = new Random(1);
    final double frameStdDev;
    final SwerveDrivePoseEstimator estimator;
    final SwerveModulePosition[] wheels = new SwerveModulePosition[4];
    final Inbox inbox = new Inbox("test");
    final double rate;
    final Choice choice;
    double cameraError;
    int frame;
    int loop;

    Run(double stateStdDev, double frameStdDev, double rate, Choice choice) {
      this.frameStdDev = frameStdDev;
      this.rate = rate;
      this.choice = choice;
      Arrays.setAll(wheels, i -> new SwerveModulePosition());
      estimator =
          new SwerveDrivePoseEstimator(
              new SwerveDriveKinematics(
                  new Translation2d(.3, .3),
                  new Translation2d(.3, -.3),
                  new Translation2d(-.3, .3),
                  new Translation2d(-.3, -.3)),
              Rotation2d.ZERO,
              wheels,
              Pose2d.ZERO,
              VecBuilder.fill(stateStdDev, stateStdDev, stateStdDev),
              VecBuilder.fill(.9, .9, .9));
    }

    /** One robot loop. Returns the estimator's error, as the robot is really at 0. */
    double step(double cameraOffset, double noise, double slip) {
      double now = ++loop * LOOP;
      double moved = slip * Math.sqrt(LOOP) * random.nextGaussian();
      for (SwerveModulePosition wheel : wheels) {
        wheel.distance += moved;
      }
      estimator.updateWithTime(now, Rotation2d.ZERO, wheels);
      for (; frame / rate + LATENCY <= now; frame++) {
        // Errors that stay alike for as long as the library assumes
        double keep = Math.exp(-1 / (rate * StdDevs.CORRELATION));
        cameraError =
            keep * cameraError + Math.sqrt(1 - keep * keep) * noise * random.nextGaussian();
        double x = cameraOffset + cameraError;
        double s = frameStdDev;
        inbox.offer(new double[] {2, frame, frame / rate * 1e6, x, 0, 0, s, s, s, 2, 1}, now);
      }
      LodestoneMeasurement m = inbox.takeNewest(now);
      if (m != null) {
        estimator.addVisionMeasurement(m.pose(), m.timestamp(), choice.of(m));
      }
      return estimator.getEstimatedPosition().getX();
    }
  }

  /** How long the estimate takes to follow 63% of a 10 cm difference, in ms. */
  private static double followMs(double state, double frame, double rate, Choice choice) {
    Run run = new Run(state, frame, rate, choice);
    for (int i = 0; i < 400; i++) {
      run.step(0, 0, 0);
    }
    int loops = 1;
    while (run.step(0.1, 0, 0) < 0.0632) {
      loops++;
    }
    return loops * LOOP * 1000;
  }

  /** RMS error of the estimate over 100 s, in mm, with camera noise and wheel slip. */
  private static double errorMm(double state, double rate, double slip, Choice choice) {
    Run run = new Run(state, 0.01, rate, choice);
    double sum = 0;
    for (int i = 0; i < 20000; i++) {
      double error = run.step(0, 0.01, slip);
      sum += error * error;
    }
    return Math.sqrt(sum / 20000) * 1000;
  }

  @Test
  void followsAtTheSameSpeedWhateverTheRate() {
    System.out.println("Time to follow 63% of a 10 cm difference, in ms, in a 5 ms loop");
    System.out.println("state  frame  camera Hz  unscaled  x100  library");
    for (double state : new double[] {0.1, 0.35}) {
      for (double frame : new double[] {0.01, 0.03}) {
        double[] library = new double[RATES.length];
        for (int i = 0; i < RATES.length; i++) {
          library[i] = followMs(state, frame, RATES[i], LIBRARY);
          System.out.printf(
              "%5.2f  %5.2f  %9.0f  %8.0f  %4.0f  %7.0f%n",
              state,
              frame,
              RATES[i],
              followMs(state, frame, RATES[i], UNSCALED),
              followMs(state, frame, RATES[i], TIMES_100),
              library[i]);
        }
        // From 50 Hz up, to within a frame of the slowest camera
        double expected = Math.sqrt(2 * StdDevs.CORRELATION) * frame / state * 1000;
        for (int i = 1; i < RATES.length; i++) {
          assertEquals(expected, library[i], 22, RATES[i] + " Hz");
        }
      }
    }
  }

  @Test
  void staysCloseToTheBetterFixedFactor() {
    System.out.println("RMS error in mm: 1 cm camera noise, and wheels that slip this much a second");
    System.out.println("state  slip  camera Hz  unscaled  x100  library");
    for (double state : new double[] {0.1, 0.35}) {
      for (double slip : new double[] {0.02, 0.1}) {
        for (double rate : new double[] {50, 200, 354}) {
          double library = errorMm(state, rate, slip, LIBRARY);
          double unscaled = errorMm(state, rate, slip, UNSCALED);
          double times100 = errorMm(state, rate, slip, TIMES_100);
          System.out.printf(
              "%5.2f  %4.2f  %9.0f  %8.1f  %4.1f  %7.1f%n",
              state, slip, rate, unscaled, times100, library);
          assertTrue(library < 1.5 * Math.min(unscaled, times100));
        }
      }
    }
  }

  @Test
  void oneBadPictureAfterAGapCannotTakeOver() {
    System.out.println("Share of a difference that one picture corrects after a gap, 1 cm std dev");
    for (double state : new double[] {0.1, 0.35}) {
      Run run = new Run(state, 0.01, 200, LIBRARY);
      for (int i = 0; i < 400; i++) {
        run.step(0, 0, 0);
      }
      run.frame += 200; // no tags for a second
      double moved = 0;
      while (moved == 0) {
        moved = run.step(0.1, 0, 0) / 0.1;
      }
      System.out.printf("state %.2f: %.0f%%%n", state, moved * 100);
      assertTrue(moved < 0.7);
    }
  }

  /** WPILib drops corrections newer than the one being added, which the library can't prevent. */
  @Test
  void showsWhatASlowSecondCameraCosts() {
    System.out.println("Following 63% of a 10 cm difference with two cameras, in ms");
    for (double delay : new double[] {0.005, 0.03}) {
      for (boolean slowFirst : new boolean[] {true, false}) {
        System.out.printf(
            "second camera %2.0f ms old, added %s: %.0f%n",
            delay * 1000, slowFirst ? "first" : "last", followWithTwo(delay, slowFirst));
      }
    }
  }

  private static double followWithTwo(double secondDelay, boolean secondFirst) {
    Run run = new Run(0.1, 0.01, 200, LIBRARY); // only its estimator
    double frame = 0.01 * StdDevs.scale(LOOP);
    var stdDevs = VecBuilder.fill(frame, frame, frame);
    for (int i = 1; ; i++) {
      double now = i * LOOP;
      run.estimator.updateWithTime(now, Rotation2d.ZERO, run.wheels);
      double first = secondFirst ? secondDelay : LATENCY;
      double second = secondFirst ? LATENCY : secondDelay;
      for (double delay : new double[] {first, second}) {
        double capture = now - delay;
        double x = capture > 1 ? 0.1 : 0;
        run.estimator.addVisionMeasurement(new Pose2d(x, 0, Rotation2d.ZERO), capture, stdDevs);
      }
      if (run.estimator.getEstimatedPosition().getX() > 0.0632) {
        return (now - 1) * 1000;
      }
    }
  }
}
