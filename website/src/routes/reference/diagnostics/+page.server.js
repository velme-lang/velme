import diagnostics from "../../../../generated/diagnostics.json" with { type: "json" };
import { wording } from "../wording.js";

export function load() {
  return { diagnostics: diagnostics.map(({ meaning, sample, ...entry }) => ({
    ...entry, meaning: wording(meaning), sample: wording(sample)
  })) };
}
