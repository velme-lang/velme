"""Stands in for the person who confirms a draft (D-378): the oracle answers the main goal's examples.

Nothing here reads a held-out case. The same draft always gives the same record.
"""
import pure

CONTRADICTION = "VL0506"
VERDICTS = ("confirmed", "corrected", "rejected", "unjudged")


class Unconfirmable(Exception):
    """A contradiction no rule here settles: a fault of the benchmark."""


def confirm(name, draft, assemble):
    """The record of what was confirmed. `assemble(ids, edits)` is velme-draft-bench's `assemble`.

    - Every goal is confirmed.
    - An example of the main goal gets the oracle's answer: `confirmed` when the draft has the same one, else
      `corrected`; `rejected` when the oracle has none.
    - An example of another goal can't be judged, so it is taken as drafted: `unjudged`.
    - Every check is confirmed until an example contradicts it: `contradicted`. Of two examples of a helper goal that
      contradict each other, the later is `rejected`.
    """
    main, items = draft["root"], {item["id"]: item for item in draft["items"]}
    goals = [id_ for id_, item in items.items() if item["content"]["kind"] == "goal"]
    checks = {id_: "confirmed" for id_, item in items.items() if item["content"]["kind"] == "check"}
    examples, edits = {}, {}
    for id_, item in items.items():
        content = item["content"]
        if content["kind"] != "example":
            continue
        entry = dict(goal=content["goal"], inputs=content["inputs"], drafted=content["expected"], answer=None, why="")
        if content["goal"] == main:
            answer, why = pure.oracle_answer(name, content["inputs"])
            entry.update(answer=answer, why=why or "")
            entry["verdict"] = "rejected" if why else "confirmed" if answer == content["expected"] else "corrected"
            if entry["verdict"] == "corrected":
                edits[id_] = dict(expected=answer)
        else:
            entry["verdict"] = "unjudged"
        examples[id_] = entry

    while True:
        ids = goals + [id_ for id_, verdict in checks.items() if verdict == "confirmed"]
        ids += [id_ for id_, entry in examples.items() if entry["verdict"] != "rejected"]
        assembled = assemble(ids, edits)
        if "errors" in assembled:
            raise Unconfirmable(f"assembling failed: {assembled['errors']}")
        errors = [found for found in assembled["diagnostics"] if found["severity"] == "error"]
        clashes = [found for found in errors if found["code"] == CONTRADICTION]
        if not clashes:
            break
        for found in clashes:
            named = [found["item"]] + [related.get("item") for related in found["related"]]
            named_checks = [id_ for id_ in named if id_ in checks]
            for id_ in named_checks:
                checks[id_] = "contradicted"
            if not named_checks:
                later = examples.get(found["item"])  # R-DRAFT-15: `item` is the later one
                if later is None or later["goal"] == main:
                    raise Unconfirmable(f"{CONTRADICTION} on {found['item']}")
                later.update(verdict="rejected", why="contradicts an earlier example")

    kept = {entry["goal"] for entry in examples.values() if entry["verdict"] != "rejected"}
    cause, detail = None, ""
    if errors:
        cause, detail = "build", "the confirmed source has " + ", ".join(sorted({found["code"] for found in errors}))
    if set(goals) - kept:
        cause, detail = "no-example", ", ".join(sorted(set(goals) - kept))
    verdicts = [entry["verdict"] for entry in examples.values()]
    return dict(main=items[main]["content"]["name"], main_calls=bool(items[main]["content"]["calls"]),
                goals=len(goals), examples=examples, edits=edits, check_verdicts=checks, source=assembled["source"],
                counts=dict(drafted=len(examples)) | {verdict: verdicts.count(verdict) for verdict in VERDICTS},
                checks=dict(drafted=len(checks), contradicted=list(checks.values()).count("contradicted")),
                cause=cause, detail=detail)
