// AC-EMB-18 / ac_emb_18_reject_widened_port. A wider port leaves unused directives.
import type { Answers, FormPort } from "./form-port.ts";

declare const port: FormPort;
declare const draft: Answers;
declare const incomplete: Omit<Answers, "team">;

// @ts-expect-error All draft fields are required, even on attendance.
port.submit({ kind: "advance", draft: incomplete });
// @ts-expect-error Only the three host actions are allowed.
port.submit({ kind: "finish" });
// @ts-expect-error A complete draft cannot make an unknown action valid.
port.submit({ kind: "finish", draft });
// @ts-expect-error Every answer is Text.
port.submit({ kind: "back", draft: { ...draft, kit: 1 } });
