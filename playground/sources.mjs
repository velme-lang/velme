import { readdirSync } from "node:fs";
import { join } from "node:path";

export function sources(dir = ".", readDir = readdirSync, joinPath = join) {
  return [...tree(dir, readDir, joinPath), ...tree(joinPath("..", "packages", "svelte"), readDir, joinPath)];
}

function tree(dir, readDir, joinPath) {
  return readDir(dir, { withFileTypes: true }).flatMap(file => {
    const path = joinPath(dir, file.name);
    if (file.isDirectory()) return ["tests", "node_modules", "dist", ".git"].includes(file.name) ? [] : tree(path, readDir, joinPath);
    return /\.[cm]?[jt]sx?$|\.svelte$/.test(path) && !/\.test\.mjs$/.test(path) ? [path] : [];
  });
}
