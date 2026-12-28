import { mount } from "svelte";
import App from "./App.svelte";

export function mountForm(target: HTMLElement) {
  mount(App, { target });
}
