//! Static reference data for velme.dev (R-REL-18).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use velme_builtins::{CATALOG, ROUND_MODES, Shape, Signature, capabilities, effect_operations, send};
use velme_diagnostics::Code;

// Both tables contain literal pipes, escaped in pow and inside a code span in VL0803.
fn cells(line: &str) -> Vec<&str> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let line = line.strip_suffix('|').unwrap_or(line);
    let mut code = false;
    let mut escaped = false;
    line.split(|ch| {
        if ch == '`' {
            code = !code;
        }
        let delimiter = ch == '|' && !code && !escaped;
        escaped = ch == '\\' && !escaped;
        delimiter
    })
    .map(str::trim)
    .collect()
}

fn diagnostics(codes: &[Code], glossary: &str) -> Result<Vec<Value>> {
    let section = glossary
        .split_once("## 2. Diagnostic codes")
        .context("missing diagnostic table")?
        .1;
    let mut rows = BTreeMap::new();
    let mut table = section.lines().map(str::trim).skip_while(|line| line.is_empty());
    let header = table.next().context("missing diagnostic table header")?;
    let divider = table.next().context("missing diagnostic table divider")?;
    ensure!(
        cells(header).first() == Some(&"Code") && cells(divider).iter().all(|cell| cell.starts_with("---")),
        "malformed diagnostic table header"
    );
    for line in table.take_while(|line| !line.is_empty() && !line.starts_with("## ")) {
        let cells = cells(line);
        let [id, _, _, meaning, sample, _] = cells.as_slice() else {
            anyhow::bail!("malformed glossary row: {line}");
        };
        ensure!(
            !meaning.is_empty() && !sample.is_empty(),
            "incomplete glossary row for {id}"
        );
        let retired = line.to_ascii_lowercase().contains("retired");
        ensure!(
            rows.insert(*id, (*meaning, *sample, retired)).is_none(),
            "duplicate glossary row for {id}"
        );
    }
    let mut result = Vec::new();
    for &code in codes {
        let id = code.as_str();
        let (meaning, sample, retired) = rows
            .remove(id)
            .with_context(|| format!("missing glossary row or duplicate code for {id}"))?;
        result.push(json!({
            "code": id, "name": code.name(), "severity": code.severity(),
            "meaning": meaning, "sample": sample, "retired": retired
        }));
    }
    ensure!(rows.is_empty(), "unknown glossary codes: {:?}", rows.keys());
    Ok(result)
}

fn types(params: &[Shape]) -> String {
    params.iter().map(shape).collect::<Vec<_>>().join(", ")
}

fn shape(ty: &Shape) -> String {
    match ty {
        Shape::Number => "Number".into(),
        Shape::Text => "Text".into(),
        Shape::Date => "Date".into(),
        Shape::Boolean => "Boolean".into(),
        Shape::T => "T".into(),
        Shape::U => "U".into(),
        Shape::V => "V".into(),
        Shape::Record(name) => name.to_string(),
        Shape::List(item) => format!("List<{}>", shape(item)),
        Shape::Optional(item) => format!("{}?", shape(item)),
        Shape::Map(k, v) => format!("Map<{}, {}>", shape(k), shape(v)),
        Shape::Entry(k, v) => format!("Entry<{}, {}>", shape(k), shape(v)),
        Shape::Lambda(params, out) => format!("({}) -> {}", types(params), shape(out)),
        Shape::MapLambda(param, k, v) => format!("{{param: {}, key: {}, value: {}}}", shape(param), shape(k), shape(v)),
    }
}

fn signature(name: &str, sig: &Signature, capability: Option<&str>, note: &str) -> Value {
    let since = if capability == Some(send::CAPABILITY) {
        "velme/0.5"
    } else if sig.available(false) {
        "velme/0.3"
    } else {
        "velme/0.4"
    };
    json!({
        "text": format!("{name}({}) -> {}", types(sig.params), shape(&sig.output)),
        "note": note.replace("\\|", "|"),
        "checks": capability.is_none() && sig.in_checks, "ir": sig.in_ir, "since": since
    })
}

// The value, map and collection tables share a Name column and end with Behaviour.
fn descriptions(spec: &str) -> BTreeMap<&str, Vec<(&str, &str)>> {
    let mut notes = BTreeMap::<_, Vec<_>>::new();
    let mut table = false;
    for line in spec.lines() {
        if !line.starts_with('|') {
            table = false;
        } else if line.starts_with("| Name | Signature |") {
            table = line.contains("| Behaviour");
        } else if table && line.starts_with("| `") {
            let row = cells(line);
            if let [names, signatures, .., note] = row.as_slice() {
                for name in names.split(", ") {
                    notes
                        .entry(name.trim_matches('`'))
                        .or_default()
                        .push((*signatures, *note));
                }
            }
        }
    }
    notes
}

// Match overloaded rows by parameter types, ignoring parameter names and the spec's K,V map variables.
fn matches_params(row: &str, params: &[Shape]) -> bool {
    let expected = types(params).replace(' ', "");
    row.split('`').any(|span| {
        let Some((args, _)) = span.strip_prefix('(').and_then(|s| s.split_once(") ->")) else {
            return false;
        };
        let args = args
            .split(',')
            .map(|p| p.rsplit_once(':').map_or(p, |(_, ty)| ty).trim())
            .collect::<Vec<_>>()
            .join(",");
        args.replace('K', "T").replace('V', "U") == expected
    })
}

fn builtins(spec: &str) -> Result<Value> {
    let notes = descriptions(spec);
    let mut catalog = Vec::new();
    for b in CATALOG {
        let rows = notes
            .get(b.name)
            .with_context(|| format!("missing builtin table row for {}", b.name))?;
        let mut signatures = Vec::new();
        for sig in b.signatures {
            let (_, note) = rows
                .iter()
                .find(|(row, _)| rows.len() == 1 || matches_params(row, sig.params))
                .with_context(|| format!("missing builtin note for {}({})", b.name, types(sig.params)))?;
            signatures.push(signature(b.name, sig, None, note));
        }
        catalog.push(json!({"name": b.name, "signatures": signatures}));
    }
    let effects = effect_operations(true, true)
        .map(|op| {
            json!({
                "name": op.name, "capability": op.capability,
                "signature": signature(op.name, &op.signature, Some(op.capability), "")
            })
        })
        .collect::<Vec<_>>();
    Ok(
        json!({"catalog": catalog, "effects": effects, "capabilities": capabilities(true).collect::<Vec<_>>(), "modes": ROUND_MODES}),
    )
}

/// Write the static site's builtin and diagnostic data, rejecting glossary drift (R-REL-18).
pub fn generate(root: &Path, out: &Path) -> Result<()> {
    let spec = root.join("docs/spec");
    let codes = diagnostics(
        Code::ALL,
        &fs::read_to_string(spec.join("reference/90-errors-glossary.md"))?,
    )?;
    let functions = builtins(&fs::read_to_string(spec.join("language/14-builtins.md"))?)?;
    fs::create_dir_all(out)?;
    fs::write(out.join("diagnostics.json"), serde_json::to_vec(&codes)?)?;
    fs::write(out.join("builtins.json"), serde_json::to_vec(&functions)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_glossary_rows_cannot_hide_duplicates_or_unknown_codes() {
        let table = "## 2. Diagnostic codes\n|Code|Name|Raised in|Meaning|Sample|Was|\n|---|---|---|---|---|---|\n";
        let row = "| VL0204 | name | checks | meaning | message | — |\n";
        for (code, error) in [
            ("VL0204", "duplicate glossary row"),
            ("VL0999", "unknown glossary codes"),
        ] {
            let spec = format!("{table}{row}|{code}|name|checks|new|sample|—|");
            assert!(
                diagnostics(&[Code::TypeMismatch], &spec)
                    .unwrap_err()
                    .to_string()
                    .contains(error)
            );
        }
    }

    #[test]
    fn escaped_pipes_preserve_pow_and_round_notes_belong_to_their_overload() {
        let data = builtins(include_str!("../../docs/spec/language/14-builtins.md")).unwrap();
        let signatures = |name: &str| {
            &data["catalog"]
                .as_array()
                .unwrap()
                .iter()
                .find(|b| b["name"] == name)
                .unwrap()["signatures"]
        };
        assert_eq!(
            signatures("pow")[0]["note"],
            "`n` integer-valued, |n| ≤ 1000; rounded once half-to-even (R-BLT-03); 0^-k and overflow `VL0602`; `pow(0, 0) == 1`"
        );
        let round = signatures("round").as_array().unwrap();
        for sig in round {
            assert_eq!(
                sig["note"].as_str().unwrap().contains("ties away from zero"),
                sig["text"] == "round(Number) -> Number"
            );
        }
    }

    #[test]
    fn glossary_join_rejects_drift_in_both_directions_and_duplicates() {
        let code = Code::TypeMismatch;
        let id = code.as_str();
        let header = "## 2. Diagnostic codes\n|Code|Name|Raised in|Meaning|Sample|Was|\n|---|---|---|---|---|---|\n";
        let row = format!("| {id} | name | retired | meaning | message | — |\n");
        let spec = format!("{header}{row}");
        let missing = diagnostics(&[code], header).unwrap_err();
        assert!(missing.to_string().contains(id));
        assert!(diagnostics(&[], &spec).is_err());
        assert!(diagnostics(&[code, code], &spec).is_err());
        assert!(diagnostics(&[code], &format!("{spec}{row}")).is_err());
        assert_eq!(diagnostics(&[code], &spec).unwrap()[0]["retired"], true);
    }
}
