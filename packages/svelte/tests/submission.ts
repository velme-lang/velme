import { createAdapter, type Port, type Submit } from "@velme/svelte";

type Event = { kind: "next"; answer: string } | { kind: "back" };
declare const port: Port<{ step: number }, Event, "ok" | "closed">;
const adapter = createAdapter(port, () => {});
const submit: Submit<Event, "ok" | "closed"> = adapter.submit;
const result: Promise<"ok" | "closed"> = submit({ kind: "next", answer: "yes" }).result;
submit({ kind: "back" }).cancel();

// @ts-expect-error Unknown kind.
submit({ kind: "skip" });
// @ts-expect-error Missing answer.
submit({ kind: "next" });
// @ts-expect-error Back takes no answer.
submit({ kind: "back", answer: "yes" });
