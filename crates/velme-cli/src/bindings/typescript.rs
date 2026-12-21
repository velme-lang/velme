//! Generate only encoded identifiers. Source strings remain JSON data (RFC 0009 §6).
#![allow(clippy::indexing_slicing)] // Tuple positions in the core-generated descriptor.
use serde_json::Value;
use std::io::{Result, Write};

fn id(name: &Value) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for byte in name.as_str().unwrap_or_default().bytes() {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn ty(value: &Value) -> String {
    match value.as_str() {
        Some("Number") => "Decimal".into(),
        Some("Text" | "Date") => "string".into(),
        Some("Boolean") => "boolean".into(),
        _ if value[0] == "optional" => format!("{} | null", ty(&value[1])),
        _ if value[0] == "list" => format!("ReadonlyArray<{}>", ty(&value[1])),
        _ if value[0] == "ref" => format!("t_{}", id(&value[1])),
        _ => "never".into(),
    }
}

fn literal(value: &Value) -> String {
    value
        .to_string()
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn fields(value: &Value) -> String {
    if list(value).is_empty() {
        return "Readonly<Record<PropertyKey, never>>".into();
    }
    let mut result = String::from("{");
    for field in list(value) {
        result.push_str(&format!(" readonly {}: {};", literal(&field[0]), ty(&field[1])));
    }
    result + " }"
}

struct Generator<'a> {
    js: &'a mut dyn Write,
    ts: &'a mut dyn Write,
}

impl Generator<'_> {
    fn function(&mut self, name: &str, arg: &str, result: &str) -> Result<()> {
        writeln!(self.js, "export const {name} = api.{name};")?;
        writeln!(self.ts, "export function {name}(value: {arg}): Result<{result}>;")
    }
    fn codecs(&mut self, name: &str, ty: &str) -> Result<()> {
        self.function(&format!("encode_{name}"), ty, "Uint8Array")?;
        self.function(&format!("decode_{name}"), "Uint8Array", ty)
    }
}

pub(super) fn emit(js: &mut dyn Write, ts: &mut dyn Write, body: &str, digest: &str) -> Result<()> {
    let doc: Value = serde_json::from_str(body)?;
    writeln!(
        js,
        "import {{ defineBindings }} from '@velme/runtime/generated';\nconst api = defineBindings(bindings);"
    )?;
    writeln!(
        ts,
        "import type {{ Bindings, Call, Decimal, Options, Result }} from '@velme/runtime';"
    )?;
    writeln!(
        ts,
        "export const bindings: Bindings<Program> & {{ readonly digest: {digest:?} }};"
    )?;
    let mut g = Generator { js, ts };
    for node in list(&doc[7]) {
        let key = id(&node[0]);
        let name = format!("t_{key}");
        let record = node[1] == "record";
        let scalar = !record && !node[2].is_array() || node[1] == "oneOf";
        let base = if record {
            fields(&node[2])
        } else if node[1] == "oneOf" {
            "string".into()
        } else if scalar {
            ty(&node[2])
        } else {
            fields(&node[2][1])
        };
        let shape = if scalar { String::new() } else { format!("{base} & ") };
        writeln!(g.ts, "declare const brand_{key}: unique symbol;")?;
        writeln!(g.ts, "export type {name} = {shape}{{ readonly [brand_{key}]: true }};")?;
        g.function(&format!("c_{key}"), &base, &name)?;
        if !record {
            g.function(&format!("base_{key}"), &name, &base)?;
        }
        g.codecs(&name, &name)?;
    }
    let mut events = String::from("never");
    for event in list(&doc[8]) {
        let name = format!("e_{}", id(&event[0]));
        let payload = if event[3].is_null() {
            " readonly payload?: never;".to_owned()
        } else {
            format!(" readonly payload: {};", ty(&event[3]))
        };
        writeln!(
            g.ts,
            "export type {name} = {{ readonly kind: {};{payload} }};",
            literal(&event[0])
        )?;
        if event[3].is_null() {
            // Reject explicit undefined on literals even without exactOptionalPropertyTypes.
            writeln!(g.js, "export const {name} = api.{name};")?;
            writeln!(
                g.ts,
                "export function {name}<T extends {name}>(value: T & (T extends {{ payload: unknown }} ? never : unknown)): Result<{name}>;"
            )?;
        } else {
            g.function(&name, &name, &name)?;
        }
        g.codecs(&name, &name)?;
        events.push_str(&format!(" | {name}"));
    }
    writeln!(g.ts, "export type Event = {events};")?;
    for root in list(&doc[6]) {
        let key = id(&root[0]);
        let input = format!("i_{key}");
        writeln!(g.ts, "export type {input} = {};", fields(&root[1]))?;
        g.function(&input, &input, &input)?;
        g.codecs(&input, &input)?;
        g.codecs(&format!("g_{key}"), &ty(&root[2]))?;
    }
    writeln!(
        g.ts,
        "export interface Program {{ readonly digest: {digest:?}; dispose(): void; readonly goals: {{"
    )?;
    for root in list(&doc[6]) {
        let key = id(&root[0]);
        writeln!(
            g.ts,
            "  readonly g_{key}: (input: i_{key}, options?: Options) => Call<{}>;",
            ty(&root[2])
        )?;
    }
    writeln!(g.ts, "}} }}")
}
