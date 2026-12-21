import { session } from "../state";
const kind = "settings" as const;
const fields = { theme: "dark", font: "Menlo", size: "20" } as const;
session().dispatch({ kind, ...fields });
const event = { kind, ...fields } as const;
const send = session().dispatch;
send(event);
send({ ...fields, kind: "set" + "tings" });
send({ kind: "reset" });
