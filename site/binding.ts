// The shared Stage 1 binding is created once (its instance and event counters must never restart). It needs neither
// Worker, so a restart of the build Worker (`blocked`) must not hide one that already exists.
export async function sharedBinding<T>(existing: T | undefined, blocked: boolean, make: () => Promise<T>): Promise<T> {
  if (existing) return existing;
  if (blocked) throw Error("unavailable");
  return make();
}
