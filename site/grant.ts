/**
 * D-310 / D-312: may a click mint a consent grant now? Where the browser has `userActivation`, only its `isActive`
 * decides and the event is ignored. Where the API is missing, a trusted click or keyboard activation event passed
 * synchronously from its handler stands in; no event or an untrusted one never does.
 */
export function mayGrant(activation: { isActive: boolean } | undefined, event?: Pick<Event, "isTrusted" | "type">): boolean {
  if (activation) return activation.isActive === true;
  return !!event && event.isTrusted === true && ["click", "keydown", "keyup"].includes(event.type);
}
