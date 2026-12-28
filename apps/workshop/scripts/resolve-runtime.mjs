// The committed bindings live outside this npm package. Resolve their bare import here.
import { registerHooks } from "node:module";

const generated = import.meta.resolve("@velme/runtime/generated");
registerHooks({
  resolve(specifier, context, next) {
    if (specifier === "@velme/runtime/generated") {
      return { shortCircuit: true, url: generated };
    }
    return next(specifier, context);
  },
});
