import { ShellLane } from "../shell";
declare const adapter: ReturnType<typeof import("../adapter").settingsAdapter>;
adapter.set({});
adapter.status.update(() => ({}));
adapter.dispatch({});
new ShellLane();
declare function dispatch(event: unknown): boolean;
dispatch({ kind: "settings" });
dispatch({ kind: "split", split: "55" } as const);
