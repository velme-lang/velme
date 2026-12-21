import * as b from "./bindings.mjs";
// P9d2 arch F1 / D-348
// @ts-expect-error registration is reserved for the generator subpath
import { defineBindings as publicRegistration } from "@velme/runtime";
import { defineBindings } from "@velme/runtime/generated";
import { createRuntime, decimal, type Snapshot } from "@velme/runtime";

const amount = decimal("2.5");
if (!amount.ok) throw Error();
const entry = b.c_456e747279({ constructor: "hello", ["__proto__"]: "safe", amount: amount.value });
if (!entry.ok) throw Error();
const step = b.c_53746570({ state: entry.value, intents: [] });
if (!step.ok) throw Error();
const event: b.Event = { kind: "__proto__", payload: step.value };
b.e_5f5f70726f746f5f5f(event);
b.e_7265736574({ kind: "reset" });
// @ts-expect-error wrong nominal type
b.c_53746570({ state: {} as b.t_5477696e, intents: [] });
// @ts-expect-error unknown kind
const unknown: b.Event = { kind: "missing" };
// @ts-expect-error payload required
b.e_5f5f70726f746f5f5f({ kind: "__proto__" });
// @ts-expect-error payload forbidden
b.e_7265736574({ kind: "reset", payload: step.value });
declare const snapshot: Snapshot;
const result = await createRuntime(new Uint8Array(), "").loadLocked(snapshot, b.bindings, { roots: ["Reset"] }, {});
result.trust.map(t => t.examples_rerun);
if (result.ok) {
  const input: b.i_5265736574 = { state: entry.value };
  const reply = await result.value.goals.g_5265736574(input);
  reply.trust.compiler_version;
  // @ts-expect-error no dispatch by name
  result.value.call("Reset", input);
  // @ts-expect-error immutable
  input.state = entry.value;
}

// P9d2 review: reject explicit undefined even without exactOptionalPropertyTypes.
// @ts-expect-error a payload-free literal must omit payload
b.e_7265736574({ kind: "reset", payload: undefined });
defineBindings({ ...b.bindings });

// P9d2 arch B1
import type { Failure, HostReason } from "@velme/runtime";
function explain(f: Failure): string | undefined {
  switch (f.kind) {
    case "stale_binding": return f.identities.expected + f.identities.actual;
    case "limit": return f.trace?.goal.failure.code ?? f.diagnostics?.[0].code;
    case "runtime_error": return f.diagnostics?.[0].span.line.toString();
    case "refused": {
      const d = f.diagnostics?.[0];
      return d && ("path" in d ? d.path : d.file);
    }
    default: return f satisfies never;
  }
}
// @ts-expect-error closed failure kinds
explain({ kind: "other" });
// @ts-expect-error closed host reasons
const reason: HostReason = "other";

// P9d2 arch F3
const surplus = { kind: "reset" as const, payload: "unexpected" };
// @ts-expect-error no payload through a variable
const badEvent: b.Event = surplus;
// @ts-expect-error no payload through a variable
b.e_7265736574(surplus);
b.i_5a65726f({});
// @ts-expect-error empty inputs reject extra properties
b.i_5a65726f(surplus);
// @ts-expect-error empty inputs reject primitives
b.i_5a65726f(1);

// P9d2 arch2 N1
// @ts-expect-error limits require evidence
explain({ kind: "limit" });
// @ts-expect-error runtime errors require evidence
explain({ kind: "runtime_error" });
// @ts-expect-error empty native diagnostics
explain({ kind: "refused", diagnostics: [] });
// @ts-expect-error lifecycle failures cannot carry value diagnostics
explain({ kind: "refused", reason: "busy", diagnostics: [{ code: "VL0902", message: "", path: "$" }] });

b.e_636c656172({ kind: "clear", payload: [amount.value, null] });
b.e_636c656172({ kind: "clear", payload: null });
// @ts-expect-error nullable payload is required
b.e_636c656172({ kind: "clear" });
// @ts-expect-error undefined is not absence
b.e_636c656172({ kind: "clear", payload: undefined });

const a = b.c_41(amount.value);
const c = b.c_43("outside");
if (!a.ok || !c.ok) throw Error();
b.base_41(a.value);
// @ts-expect-error Number domains require Decimal
b.c_41("19");
// @ts-expect-error identical predicates still have distinct types
b.base_42(a.value);
// @ts-expect-error identical choices still have distinct types
b.encode_t_44(c.value);
// @ts-expect-error scalar brands survive optional lists
b.encode_g_56616c756573([null, c.value]);
