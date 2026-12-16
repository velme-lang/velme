import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import ts from "typescript";
import { parse } from "svelte/compiler";

function sources(dir = ".") {
  return readdirSync(dir, { withFileTypes: true }).flatMap(file => {
    const path = join(dir, file.name);
    if (file.isDirectory()) return ["tests", "node_modules", "dist", ".git"].includes(file.name) ? [] : sources(path);
    return /\.[cm]?[jt]sx?$|\.svelte$/.test(path) && !/\.test\.mjs$/.test(path) ? [path] : [];
  });
}

const files = process.argv.slice(2);
if (!files.length) files.push(...sources());
if (!files.length) throw Error("No site sources");
const options = { allowJs: true, target: ts.ScriptTarget.ESNext, moduleResolution: ts.ModuleResolutionKind.Bundler };
const compiler = ts.createCompilerHost(options);
const scripts = new Map();
const components = new Map();
for (const path of files.filter(f => f.endsWith(".svelte"))) {
  const source = readFileSync(path, "utf8");
  const tree = parse(source, { modern: true });
  components.set(path, tree);
  const script = [tree.module, tree.instance].filter(Boolean)
    .map(block => source.slice(block.content.start, block.content.end)).join("\n");
  scripts.set(path + ".ts", script);
}
const load = compiler.getSourceFile;
compiler.getSourceFile = (path, ...args) => scripts.has(path)
  ? ts.createSourceFile(path, scripts.get(path), options.target, true)
  : load(path, ...args);
const program = ts.createProgram(files.map(f => components.has(f) ? f + ".ts" : f), options, compiler);
const checker = program.getTypeChecker();
function reject(path, name) {
  console.error(path, "direct store write", name);
  process.exitCode = 1;
}

const writers = ["write", "record", "retain"];
for (const path of files) {
  if (path === "host-tables.ts") continue;
  const component = components.get(path);
  function visit(node) {
    const member = ts.isPropertyAccessExpression(node) || ts.isElementAccessExpression(node);
    if (member) {
      const key = node.name ?? node.argumentExpression;
      const name = key.text;
      if (name === "set" || name === "update") {
        const symbol = checker.getSymbolAtLocation(key) ?? checker.getTypeAtLocation(node.expression).getProperty(name);
        // Exempt only resolved platform collections, buffers, Headers and CodeMirror decorations.
        const source = symbol?.declarations?.[0]?.getSourceFile().fileName ?? "";
        if (!/\/lib\.[^/]+\.d\.ts$|@codemirror\/view\//.test(source)) reject(path, name);
      }
      if (path !== "host.ts" && writers.includes(name) && ts.isCallExpression(node.parent) && node.parent.expression === node) reject(path, name);
    }
    if (ts.isCallExpression(node)) {
      const call = node.expression;
      const name = call.name?.text ?? call.getText();
      const decl = checker.getResolvedSignature(node)?.declaration;
      if (path !== "state.ts" && (name === "writable" || decl?.name?.getText() === "writable")) reject(path, name);
      if (path !== "host.ts" && ts.isIdentifier(call) && writers.includes(name)) reject(path, name);
    }
    ts.forEachChild(node, visit);
  }
  visit(program.getSourceFile(component ? path + ".ts" : path));
  if (!component) continue;
  function assignment(target) {
    while (target?.type === "MemberExpression") target = target.object;
    if (target?.type === "Identifier" && target.name.startsWith("$")) reject(path, target.name);
  }
  function inspect(node, markup) {
    if (!node || typeof node !== "object") return;
    if (node.type === "AssignmentExpression") assignment(node.left);
    if (node.type === "UpdateExpression") assignment(node.argument);
    if (node.type === "BindDirective") assignment(node.expression);
    if (markup && node.type === "MemberExpression") {
      const name = node.property.name ?? node.property.value;
      if (["set", "update", ...writers].includes(name)) reject(path, name);
    }
    if (markup && node.type === "CallExpression" && ["writable", ...writers].includes(node.callee.name)) {
      reject(path, node.callee.name);
    }
    for (const child of Object.values(node)) inspect(child, markup);
  }
  inspect(component.instance, false);
  inspect(component.fragment, true);
}
