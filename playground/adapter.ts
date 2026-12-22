import { reportSubscriberError, type session } from "./state.ts";
import { ShellLane, fallback, initial, valid, type Change, type Outcome, type Release, type Settings } from "./shell.ts";

export type Host = Pick<ReturnType<typeof session>, "dispatch" | "subscribe" | "recordShell">;
type Status = { readonly pending: number; readonly failure?: Outcome };

function readable<T extends object>(value: T) {
  const listeners = new Set<{ listener: (snapshot: T) => void }>();
  const queue: T[] = [];
  Object.freeze(value);
  function subscribe(listener: (snapshot: T) => void) {
    const registration = { listener };
    listeners.add(registration);
    try { listener(value); } catch (error) { reportSubscriberError(error); }
    return () => { listeners.delete(registration); };
  }
  function publish(next: T) {
    if (queue.push(Object.freeze(next)) > 1) return;
    while (queue.length) {
      value = queue[0];
      for (const { listener } of [...listeners]) {
        try { listener(value); } catch (error) { reportSubscriberError(error); }
      }
      queue.shift();
    }
  }
  return { subscribe, publish };
}

export function settingsAdapter(release: Release, host: Host, notice: (message: string) => void) {
  const record = readable<Settings>(JSON.parse(initial));
  const status = readable<Status>({ pending: 0 });
  let pending = 0;
  let disposed = false;
  // The lane admits only the exact canonical successor and an empty intent list.
  const lane = new ShellLane(release, (bytes, entry) => host.dispatch({ kind: "settings", ...JSON.parse(bytes) }, entry),
    notice, bytes => record.publish(JSON.parse(bytes)), host.recordShell);

  let previous: object | undefined;
  const unsubscribe = host.subscribe(({ settings }) => {
    const { font, size, theme } = settings;
    const fallbackCommit = lane.status.disabled && previous !== settings;
    previous = settings;
    lane.synchronize(JSON.stringify({ font, size: String(size), theme }), fallbackCommit);
  });

  function submit(change: Change) {
    const request = lane.submit(change);
    if (disposed) return request;
    status.publish({ pending: ++pending });
    const result = request.result.then(outcome => {
      const failure = outcome === "committed" || outcome === "cancelled" || outcome === "superseded" ? undefined : outcome;
      if (!disposed) status.publish({ pending: --pending, failure });
      return outcome;
    });
    return { result, sequence: request.sequence, cancel: request.cancel };
  }

  return {
    change(change: Change) {
      if (disposed || !valid(change)) return;
      if (!lane.status.disabled) return void submit(change);
      notice(fallback);
      host.dispatch({ kind: "settings", ...JSON.parse(lane.status.bytes), [change.kind.slice(4)]: change.value });
    },
    subscribe: record.subscribe, status: { subscribe: status.subscribe }, submit,
    start: () => lane.start(), reset: () => lane.reset(),
    dispose() { disposed = true; unsubscribe(); lane.dispose(); },
    get diagnostics() { return lane.status; },
  };
}
