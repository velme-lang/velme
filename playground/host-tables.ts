import { writable } from "svelte/store";
import type { PastePromptView } from "./controller";
import type { LaneView } from "./stage1";
import type { Draft } from "./draft";
import type { BuildDisclosureState, BuildFeedback, Built, Result } from "./host";

function table<T>(initial: T) {
  const { subscribe, set } = writable(initial);
  return { subscribe, write: (value: T) => set(value) };
}

export function hostTables() {
  const results = new Map<string, Result>();
  const buildFeedback = table<BuildFeedback | undefined>(undefined);
  // The latest verified build of this project, until its source, lock or project changes (R-WEB-22).
  const built = table<Built | undefined>(undefined);
  const disclosure = table<BuildDisclosureState | undefined>(undefined);
  const pastePrompt = table<PastePromptView | undefined>(undefined);
  const pasteError = table<string | undefined>(undefined);
  const lockMarks = table<ReadonlyMap<string, "added" | "changed">>(new Map());
  const builtArtifacts = table<ReadonlyMap<string, string>>(new Map());
  // Each `goal artifact` pair that a build in this page verified since the project was opened (R-WEB-14).
  const testedArtifacts = table<ReadonlySet<string>>(new Set());
  // An open draft, and when the drafting request that is running started (R-WEB-19).
  const drafted = table<Draft | undefined>(undefined);
  const drafting = table<number | undefined>(undefined);
  const demoView = table<LaneView | undefined>(undefined);
  return {
    results: results as ReadonlyMap<string, Result>,
    record: (id: string, result: Result) => results.set(id, result),
    retain(ids: string[]) {
      for (const id of results.keys()) if (!ids.includes(id)) results.delete(id);
    },
    buildFeedback, built, disclosure, pastePrompt, pasteError, lockMarks, builtArtifacts, testedArtifacts, drafted, drafting, demoView,
  };
}
