package loadline.internal;

import java.io.File;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.function.Consumer;
import java.util.function.Function;

/**
 * Used when the service is not started through {@code loadline run} and no
 * agent is running next to it: the SDK starts one for itself. Not part of the
 * SDK's API.
 */
public final class Agent {
  private final Path socket;
  private final Process process;
  private final Thread hook;

  private Agent(Path socket, Process process) {
    this.socket = socket;
    this.process = process;
    this.hook = new Thread(process::destroy, "loadline-agent-stop");
    try {
      Runtime.getRuntime().addShutdownHook(hook);
    } catch (RuntimeException shuttingDown) {
      // The agent watches its parent and stops with it anyway.
    }
  }

  public Path socket() {
    return socket;
  }

  public Process process() {
    return process;
  }

  /** Where the loadline binary is, or {@code null}: {@code LOADLINE_BIN}, then the {@code PATH}. */
  public static String findBinary(Function<String, String> env) {
    String given = env.apply("LOADLINE_BIN");
    if (given != null && !given.isEmpty()) return given;
    String path = env.apply("PATH");
    if (path == null) return null;
    for (String dir : path.split(File.pathSeparator)) {
      if (dir.isEmpty()) continue;
      try {
        Path candidate = Path.of(dir, "loadline");
        if (Files.isRegularFile(candidate) && Files.isExecutable(candidate)) return candidate.toString();
      } catch (RuntimeException unusable) {
        // Keep looking.
      }
    }
    return null;
  }

  /** Starts an agent for this process. Returns {@code null}, after saying why, if that cannot be done. */
  public static Agent spawn(Function<String, String> env, String profile, String name, Consumer<String> log) {
    String binary = findBinary(env);
    if (binary == null) {
      log.accept("no loadline binary found (LOADLINE_BIN, PATH): nothing will be limited");
      return null;
    }
    Path socket = Path.of(System.getProperty("java.io.tmpdir"), "loadline-" + ProcessHandle.current().pid() + ".sock");
    List<String> command = new ArrayList<>(List.of(binary, "agent", "--socket", socket.toString(), "--exit-with-parent"));
    if (profile != null) command.addAll(List.of("--profile", profile));
    if (name != null && !name.isEmpty()) command.addAll(List.of("--name", name));
    try {
      Process process =
          new ProcessBuilder(command)
              .redirectOutput(ProcessBuilder.Redirect.INHERIT)
              .redirectError(ProcessBuilder.Redirect.INHERIT)
              .start();
      // Nothing is ever written to it.
      process.getOutputStream().close();
      return new Agent(socket, process);
    } catch (Exception failed) {
      log.accept("cannot start " + binary + ": " + failed.getMessage());
      return null;
    }
  }

  /** Stops the agent. */
  public void stop() {
    process.destroy();
    try {
      Runtime.getRuntime().removeShutdownHook(hook);
    } catch (RuntimeException shuttingDown) {
      // The hook is running, or has run.
    }
  }
}
