// Generator protocol v1 (D-348). Reserved for generated modules.
import type { Bindings, Result } from "./index.mjs";

export function defineBindings(bindings: Pick<Bindings<unknown>, "format" | "body" | "digest" | "slots">):
  Readonly<Record<string, (value: unknown) => Result<unknown>>>;
