// What the two samples have in common: the phases a run goes through, and
// stopping cleanly.

/**
 * Cycles through `steps`, each lasting `seconds`, for as long as the program
 * runs. Conditions that change are what make a limit worth adjusting: the
 * right number of workers in one phase is the wrong one in the next.
 */
export function phases<T>(steps: T[], seconds: number): () => { index: number; step: T } {
  const started = performance.now();
  return () => {
    const index = Math.floor((performance.now() - started) / 1000 / seconds);
    return { index, step: steps[index % steps.length] };
  };
}

/** A positive number from the environment, or `fallback`. */
export function setting(name: string, fallback: number): number {
  const value = Number(process.env[name]);
  return Number.isFinite(value) && value > 0 ? value : fallback;
}

/** Runs `stop` once, on Ctrl-C or when the process is asked to end. */
export function onStop(stop: () => void): void {
  let stopped = false;
  for (const signal of ['SIGINT', 'SIGTERM'] as const) {
    process.on(signal, () => {
      if (stopped) return;
      stopped = true;
      stop();
      // Work in flight gets a moment to finish; nothing waits for it forever.
      setTimeout(() => process.exit(0), 500).unref();
    });
  }
}

const reported = new Set<string>();

/** Describes a failure once, however many events fail the same way. */
export function reportFailure(error: unknown): void {
  let message = error instanceof Error ? error.message : String(error);
  if (error instanceof Error && error.cause instanceof Error) message += `: ${error.cause.message}`;
  if (reported.has(message) || reported.size >= 5) return;
  reported.add(message);
  console.error(`an event failed: ${message}`);
}

/** Says what the sample is doing when it is run on its own. */
export function announce(message: string): void {
  if (!process.env.QUIET) console.log(message);
}
