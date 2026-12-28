import { readFile } from "node:fs/promises";
import { join } from "node:path";

export const workshopPath = "registration.velme";

// The cache can also contain artifacts from earlier builds of the same goals.
export async function workshopSnapshot(project) {
  const read = file => readFile(join(project, file), "utf8");
  const path = workshopPath;
  const lock = await read("velme.lock");
  const digests = new Set();
  for (const [, digest] of lock.matchAll(/^artifact\s*=\s*"(b3:[0-9a-f]{64})"/gm)) {
    digests.add(digest);
  }
  if (!digests.size) throw new Error("No workshop artifacts listed in velme.lock");
  const artifacts = [];
  for (const digest of [...digests].sort()) {
    try {
      artifacts.push([digest, await read(".velme/artifacts/" + digest.replace(":", "-") + ".json")]);
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
      throw new Error("Missing workshop artifact from velme.lock: " + digest);
    }
  }
  return { path, source: await read(path), lock, artifacts, policy: JSON.parse(await read("policy.json")) };
}
