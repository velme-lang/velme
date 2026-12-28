import type { Adapter, Port } from "@velme/svelte";

type Next = { kind: "next" };
type Event = Next | { kind: "back" };
type State = { step: number };

declare const port: Port<State, Next, string>;
declare const adapter: Adapter<State, Next, string>;

// @ts-expect-error A host accepting only next cannot serve a page that can also go back.
const widerPort: Port<State, Event, string> = port;
// @ts-expect-error The same restriction applies to the component-facing adapter.
const widerAdapter: Adapter<State, Event, string> = adapter;
