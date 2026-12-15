import type { Writable } from "svelte/store";
declare const s: Writable<number>;
const w = s.set;
s.set.call(s, 1);
const u = s.update;
