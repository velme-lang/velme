import "./style.css";
import { copy } from "./copy.ts";

async function start(target: HTMLElement) {
  try {
    const { mountForm } = await import("./form.ts");
    target.replaceChildren();
    mountForm(target);
  } catch {
    const alert = document.createElement("p");
    alert.setAttribute("role", "alert");
    alert.textContent = copy.status.loadFailed;
    const retry = document.createElement("button");
    retry.className = "primary";
    retry.textContent = copy.buttons.tryAgain;
    // Failed imports stay in this document's module map.
    retry.onclick = () => location.reload();
    target.replaceChildren(alert, retry);
  }
}

void start(document.querySelector("main")!);
