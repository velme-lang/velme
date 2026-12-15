import { writable as create } from "svelte/store";
const store = create(false);
store.set(true);
store.update(value => !value);
