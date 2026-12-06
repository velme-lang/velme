//! Live evidence is supplied by the caller after the offline slice.
#![allow(clippy::expect_used, clippy::indexing_slicing)]

fn section<'a>(text: &'a str, heading: &str) -> Result<&'a str, String> {
    let marker = format!("## {heading}\n");
    let (_, tail) = text.split_once(&marker).ok_or_else(|| format!("missing {heading}"))?;
    Ok(tail.split("\n## ").next().unwrap_or(tail))
}

fn ratio(text: &str) -> Option<(u32, u32)> {
    let (a, b) = text.split_once('/')?;
    let (a, b) = (a.parse().ok()?, b.parse().ok()?);
    (a <= b).then_some((a, b))
}

fn measurement(text: &str) -> Result<(), String> {
    let body = section(text, "AC-QA-10")?;
    let rows: Vec<Vec<_>> = body
        .lines()
        .filter(|l| l.starts_with('|'))
        .map(|l| l.trim_matches('|').split('|').map(str::trim).collect())
        .collect();
    let header = [
        "Program",
        "Model",
        "Trials",
        "Built",
        "Held-out pass",
        "VL0601",
        "Cost $",
        "P5 cost $",
        "group_by/get share",
    ];
    if rows.len() != 8
        || rows[0] != header
        || rows[1].len() != 9
        || !rows[1]
            .iter()
            .all(|s| s.contains('-') && s.chars().all(|c| c == '-' || c == ':'))
    {
        return Err("expected header, separator and exactly six rows".into());
    }
    let mut found = std::collections::BTreeSet::new();
    let mut cost = 0.0;
    for row in &rows[2..] {
        if row.len() != 9
            || !["bom_rollup", "gradebook", "customer_totals"].contains(&row[0])
            || !["Haiku", "Sonnet"].contains(&row[1])
            || !found.insert((row[0], row[1]))
        {
            return Err("unexpected or duplicate program/model".into());
        }
        if row[2] != "3"
            || ratio(row[3]).is_none_or(|(_, n)| n != 3)
            || ratio(row[4]).is_none()
            || row[5].parse::<u32>().is_err()
            || ratio(row[8]).is_none()
        {
            return Err("invalid trial, built, pass, fuel or map count".into());
        }
        for (column, cell) in row.iter().enumerate().take(8).skip(6) {
            // customer_totals is new in P6, so it has no P5 cost.
            if column == 7 && row[0] == "customer_totals" && *cell == "n/a" {
                continue;
            }
            let number: f64 = cell.parse().map_err(|_| "invalid cost")?;
            if !number.is_finite() || number < 0.0 {
                return Err("invalid cost".into());
            }
            if column == 6 {
                cost += number;
            }
        }
    }
    let totals: Vec<_> = body.lines().filter_map(|l| l.strip_prefix("Total spend: $")).collect();
    if totals.len() != 1 {
        return Err("expected one total spend".into());
    }
    let total: f64 = totals[0].parse().map_err(|_| "invalid total")?;
    if !total.is_finite() || !(0.0..=3.0).contains(&total) {
        return Err("total exceeds $3 cap".into());
    }
    let rounding = 6.0 * f64::EPSILON;
    if cost > 3.0 + rounding || (cost - total).abs() > 0.01 + rounding {
        return Err("row costs exceed $3 cap or disagree with total".into());
    }
    Ok(())
}

fn verdict(text: &str) -> Result<(), String> {
    let body = section(text, "AC-QA-11")?;
    let lines: Vec<_> = body.lines().filter(|l| l.starts_with("Verdict:")).collect();
    if lines != ["Verdict: no regression"] {
        return Err("expected Verdict: no regression".into());
    }
    Ok(())
}

fn report() -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace");
    std::fs::read_to_string(root.join("benchmark/p6/REPORT.md"))
        .expect("caller must supply benchmark/p6/REPORT.md after live runs")
}

#[test]
fn ac_qa_10_live_maps_report_covers_six_three_trial_cells_under_three_dollars() {
    measurement(&report()).expect("valid live measurement report");
}

#[test]
fn ac_qa_11_prompt_quality_report_has_no_regression() {
    verdict(&report()).expect("prompt quality has no regression");
}

#[test]
fn report_validation_rejects_missing_duplicate_over_budget_and_regression_evidence() {
    let mut text = String::from(
        "## AC-QA-10\n| Program | Model | Trials | Built | Held-out pass | VL0601 | Cost $ | P5 cost $ | group_by/get share |\n|---|---|---|---|---|---|---|---|---|\n",
    );
    for program in ["bom_rollup", "gradebook", "customer_totals"] {
        for model in ["Haiku", "Sonnet"] {
            text.push_str(&format!(
                "| {program} | {model} | 3 | 3/3 | 300/300 | 0 | 0.10 | 0.20 | 2/4 |\n"
            ));
        }
    }
    text.push_str("Total spend: $0.60\n## AC-QA-11\nVerdict: no regression\n");
    assert!(measurement(&text).is_ok());
    assert!(measurement(&text.replace("$0.60", "$0.59")).is_ok());
    assert!(verdict(&text).is_ok());
    for invalid in [
        text.replace("$0.60", "$3.01"),
        // Finding 3: a small declared total must not conceal six $0.60 trials.
        text.replace("| 0.10 | 0.20 |", "| 0.60 | 0.20 |"),
        text.replace("$0.60", "$0.62"),
        text.replace("Sonnet", "Haiku"),
        text.replace("| 3 |", "| 2 |"),
        text.replace("| 3/3 |", "| 4/3 |"),
        text.replace("Total spend: $0.60", ""),
        text.replace("| 300/300 |", "| missing |"),
        text.replace("| 2/4 |", "| missing |"),
        text.replace("| Cost $ |", "| Bad |"),
    ] {
        assert!(measurement(&invalid).is_err(), "{invalid}");
    }
    assert!(measurement("").is_err());
    assert!(verdict(&text.replace("no regression", "regression")).is_err());
    assert!(verdict(&format!("{text}Verdict: regression\n")).is_err());
}
