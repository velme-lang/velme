import { reduceSplit, reportSubscriberError, shellEvent, type session } from "./state.ts";
import { ShellLane, fallback, initial, valid, type Layout, type Change, type Outcome, type Panel, type Release, type Selection, type Settings, type Submission } from "./shell.ts";

export type Host = Pick<ReturnType<typeof session>, "dispatch" | "subscribe" | "recordShell">;
type Status = { readonly pending: number; readonly failure?: Outcome };

function readable<T extends object>(value: T) {
  const listeners = new Set<() => void>();
  const queue: T[] = [];
  Object.freeze(value);
  function subscribe(listener: (snapshot: T) => void) {
    const registration = () => {
      try { listener(value); } catch (error) { reportSubscriberError(error); }
    };
    listeners.add(registration);
    registration();
    return () => { listeners.delete(registration); };
  }
  function publish(next: T) {
    if (queue.push(Object.freeze(next)) > 1) return;
    while (queue.length) {
      value = queue[0];
      for (const notify of [...listeners]) notify();
      queue.shift();
    }
  }
  return { subscribe, publish };
}

export function settingsAdapter(release: Release, host: Host, notice: (message: string) => void) {
  const record = readable<Settings>(JSON.parse(initial));
  const layout = readable<Layout>({ split: 55 });
  const panel = readable<Panel>({ selected: "Check" });
  const selection = readable<Selection>({ row: "" });
  const status = readable<Status>({ pending: 0 });
  let pending = 0;
  let failure: Outcome | undefined;
  let dispatched: Settings | undefined;
  let disposed = false;
  // The lane admits only the exact canonical successor and an empty intent list.
  const stores = { settings: record, layout, panel, selection };
  const lane = new ShellLane(release, (_, entry) => host.dispatch(shellEvent(entry.record, entry.projection), entry),
    notice, (bytes, id) => stores[id].publish(JSON.parse(bytes)), host.recordShell);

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
    status.publish({ pending: ++pending, failure });
    const result = request.result.then(outcome => {
      if (outcome !== "cancelled" && outcome !== "superseded") failure = outcome === "committed" ? undefined : outcome;
      if (!disposed) status.publish({ pending: --pending, failure });
      return outcome;
    });
    return { ...request, result };
  }

  // D-357: only a new action on a disabled record uses the announced TypeScript path.
  async function act(id: "layout" | "panel" | "selection", change: Submission, name: string,
    state: Layout | Panel | Selection, fields = {}): Promise<Outcome> {
    if (disposed) return "superseded";
    if (!valid(change)) return "refused";
    if (!lane.inspect(id).disabled) return lane.submit(change).result;
    notice("Using built-in " + name + " until reload.");
    if (!host.dispatch(shellEvent(id, { ...state, ...fields }))) return "refused";
    lane.synchronize(JSON.stringify(state), true, id);
    return "committed";
  }

  return {
    layout: {
      subscribe: layout.subscribe,
      get diagnostics() { return lane.inspect("layout"); },
      submit: (value: number) => act("layout", { kind: "set_split", value }, "layout", { split: reduceSplit(value) }),
    },
    panel: {
      subscribe: panel.subscribe,
      get diagnostics() { return lane.inspect("panel"); },
      submit: (selected: Panel["selected"], requirement: string) =>
        act("panel", { kind: "set_panel", value: selected, requirement }, "tabs", { selected }, { requirement }),
      // Only the page knows whether the unsuccessful selection was still the latest action.
      returned: () => lane.announce("panel"),
      unchanged: () => lane.dismiss("panel"),
    },
    selection: {
      subscribe: selection.subscribe,
      get diagnostics() { return lane.inspect("selection"); },
      submit: (row: string) => act("selection", { kind: "select_row", value: row }, "problem highlighting", { row }),
      returned: () => lane.announce("selection"),
      unchanged: () => lane.dismiss("selection"),
    },
    change(change: Change) {
      if (disposed || !valid(change)) return;
      if (!lane.status.disabled) return void submit(change);
      notice(fallback);
      // Stage 0 may still be delivering an earlier snapshot. Only this adapter writes settings.
      const base: Settings = dispatched ?? JSON.parse(lane.status.bytes);
      dispatched = { ...base, [change.kind.slice(4)]: change.value };
      if (!host.dispatch({ kind: "settings", ...dispatched })) dispatched = base;
    },
    subscribe: record.subscribe, status: { subscribe: status.subscribe }, submit,
    start: () => lane.start(), reset: () => lane.reset(),
    dispose() { disposed = true; unsubscribe(); lane.dispose(); },
    get diagnostics() { return lane.status; },
  };
}
