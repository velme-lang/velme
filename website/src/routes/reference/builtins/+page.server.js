import builtins from "../../../../generated/builtins.json" with { type: "json" };
import { wording } from "../wording.js";

export function load() {
  const catalog = builtins.catalog.map(({ name, signatures }) => ({
    name, signatures: signatures.map(sig => ({ ...sig, note: wording(sig.note) }))
  }));
  return { ...builtins, catalog };
}
