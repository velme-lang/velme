import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { once } from "node:events";
import { extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const types = {
  ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".mjs": "text/javascript",
  ".css": "text/css", ".wasm": "application/wasm", ".json": "application/json",
};

export async function serve(dir, port = 0) {
  const files = JSON.parse(await readFile(join(dir, "manifest.json"), "utf8"));
  const rules = new Map();
  let headers;
  for (const line of (await readFile(join(dir, "_headers"), "utf8")).split(/\r?\n/)) {
    if (line.startsWith("/")) {
      headers = {};
      rules.set(line, headers);
    } else if (line.includes(": ")) {
      const [key, value] = line.trim().split(": ");
      headers[key] = value;
    }
  }
  const server = createServer(async (req, res) => {
    const path = req.url.split("?")[0];
    const name = path === "/" ? "index.html" : path.slice(1);
    try {
      if (Object.hasOwn(files, name) && ["GET", "HEAD"].includes(req.method)) {
        const bytes = await readFile(join(dir, name));
        res.writeHead(200, { ...rules.get("/*"), ...rules.get(path), "Content-Type": types[extname(name)] });
        res.end(bytes);
        return;
      }
    } catch {
      // An incomplete build must not fall back to another file.
    }
    res.writeHead(404).end();
  });
  server.listen(port, "127.0.0.1");
  await once(server, "listening");
  return server;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const server = await serve(fileURLToPath(new URL("../dist", import.meta.url)), 4173);
  console.log(`Workshop sign-up at http://127.0.0.1:${server.address().port}/`);
}
