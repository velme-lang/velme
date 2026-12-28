// AC-EMB-18. Each route starts at its stated registration. Subsequent steps use
// the host's preceding result. Expected answers are written out independently.
const answers = (name = "", attendance = "", kit = "", grouping = "", team = "") =>
  ({ name, attendance, kit, grouping, team });
const state = (page, answers, problem = "") => ({ page, answers, problem });
const advance = (draft, expected) => ({ goal: "Advance", draft, expected });
const back = (draft, expected) => ({ goal: "Back", draft, expected });
const empty = state("attendance", answers());
const person = answers("Zoë", "in_person");
const equipped = answers("Zoë", "in_person", "borrow");
const joined = answers("Zoë", "in_person", "borrow", "team", "海");
const remote = answers("李", "online");
const solo = answers("李", "online", "", "solo");
const noise = answers("Other", "online", "own", "solo", "ignored");
const review = state("review", joined);

export const routes = [
  [empty,
    advance(answers(" Zoë ", "in_person", "own", "solo", "ignored"), state("equipment", person)),
    advance(answers("Other", "online", "borrow", "team", "ignored"), state("team", equipped)),
    advance(answers("Other", "online", "own", "team", " 海 "), review),
    advance(noise, review),
    back(noise, state("team", joined)),
    back(answers("", "", "", "team", " Sky "), state("equipment", { ...joined, team: "Sky" })),
    back(noise, state("attendance", answers("Zoë", "in_person", "own", "team", "Sky"))),
    back(answers(), state("attendance", answers("", "", "own", "team", "Sky")))],
  [empty,
    advance(answers("李", "online", "borrow"), state("team", remote)),
    advance(noise, state("review", solo)),
    back(noise, state("team", solo)),
    back(answers(), state("attendance", remote))],
  [empty,
    advance(answers(), state("attendance", answers(), "name")),
    advance(answers("   ", "online"), state("attendance", answers("", "online"), "name")),
    advance(answers(" Ada "), state("attendance", answers("Ada"), "attendance")),
    advance(answers("Ada", "other"), state("attendance", answers("Ada", "other"), "attendance")),
    advance(person, state("equipment", person)),
    advance(answers(), state("equipment", person, "kit")),
    advance(answers("", "", "other"), state("equipment", answers("Zoë", "in_person", "other"), "kit")),
    advance(noise, state("team", answers("Zoë", "in_person", "own")))],
  [state("team", equipped),
    advance(answers(), state("team", equipped, "grouping")),
    advance(answers("", "", "", "other", " A "), state("team", { ...equipped, grouping: "other", team: "A" }, "grouping")),
    advance(answers("", "", "", "team"), state("team", { ...joined, team: "" }, "team")),
    advance(answers("", "", "", "team", "   "), state("team", { ...joined, team: "" }, "team")),
    advance(noise, state("review", { ...equipped, grouping: "solo" }))],
  [state("attendance", joined), advance(remote, state("team", answers("李", "online", "", "team", "海")))],
  [state("team", joined), advance(noise, state("review", { ...equipped, grouping: "solo" }))],
  [state("team", answers()), advance(noise, state("attendance", answers("", "", "", "solo"), "name"))],
  [state("team", person), advance(noise, state("equipment", { ...person, grouping: "solo" }, "kit"))],
  [state("team", person), advance(answers(), state("equipment", person, "kit"))],
  [state("equipment", remote), advance(answers("", "", "own"), state("team", remote))],
  [state("equipment", remote), advance(answers(), state("team", remote))],
  [state("review", answers("  ", "online")), advance(noise, state("attendance", answers("  ", "online"), "name"))],
  [state("review", answers("A", "bad")), advance(noise, state("attendance", answers("A", "bad"), "attendance"))],
  [state("review", { ...joined, kit: "bad" }), advance(noise, state("equipment", { ...joined, kit: "bad" }, "kit"))],
  [state("review", remote), advance(noise, state("team", remote, "grouping"))],
  [state("review", { ...joined, team: " " }), advance(noise, state("team", { ...joined, team: " " }, "team"))],
  [state("review", { ...solo, kit: "own", team: "A" }, "old"), advance(noise, state("review", solo))],
  [state("other", joined), advance(remote, state("team", answers("李", "online", "", "team", "海")))],
  [state("other", joined), back(answers(" 李 ", "online"), state("attendance", answers("李", "online", "", "team", "海")))],
  [state("team", joined, "team"), back(noise, state("equipment", { ...equipped, grouping: "solo" }))],
  [state("equipment", equipped, "kit"), back(answers(), state("attendance", person))],
  [state("team", joined, "team"), { goal: "StartOver", expected: empty }],
];
