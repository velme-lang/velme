// Retain the tables' wording and code spans without their editorial cross-references.
export function wording(text) {
  return text
    .replace(/\[RFC \d+\]\([^)]+\)/g, "")
    .replace(/the totals of R-SYNTH-67/g, "the aggregate limits")
    .replace(/`(?:language|compiler|runtime|tooling)\/\d+`(?: §[\d.]+)?/g, "")
    .replace(/(?:D-\d+|R-[A-Z]+-\d+(?:–\d+)?|§\d+(?:\.\d+)?)(?:[:;,] *)?/g, "")
    .replace(/\(,? *as every row to [^)]*\)|\(,? *`velme\/0.4`, as every row to [^)]*\)/g, "")
    .replace(/ *\( *,? *\)/g, "")
    .replace(/[,;] +\)/g, ")")
    .replace(/[,;] *$/, "")
    .replace(/\\\|/g, "|")
    .replaceAll("**", "")
    .trim();
}
