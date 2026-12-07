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
    (b > 0 && a <= b).then_some((a, b))
}

fn measurement(text: &str) -> Result<(), String> {
    let body = section(text, "AC-QA-13")?;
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
        "Goals",
        "Cost $",
        "P5 cost $",
        "B2 cost $",
        "New-forms share",
    ];
    if rows.len() != 10
        || rows[0] != header
        || rows[1].len() != 10
        || !rows[1]
            .iter()
            .all(|s| s.contains('-') && s.chars().all(|c| c == '-' || c == ':'))
    {
        return Err("expected header, separator and exactly eight rows".into());
    }
    let mut found = std::collections::BTreeSet::new();
    let mut cost = 0.0;
    for row in &rows[2..] {
        if row.len() != 10
            || !["expenses", "gradebook", "renewals", "customer_totals"].contains(&row[0])
            || !["Haiku", "Sonnet"].contains(&row[1])
            || !found.insert((row[0], row[1]))
        {
            return Err("unexpected or duplicate program/model".into());
        }
        let (built, trials) = ratio(row[3]).ok_or("invalid built count")?;
        let (passed, cases) = ratio(row[4]).ok_or("invalid held-out count")?;
        if row[2] != "3"
            || trials != 3
            || cases != 300
            || passed > built * 100
            || number(row[5]).is_err()
            || ratio(row[9]).is_none()
        {
            return Err("invalid trial, built, pass, goals or new-forms count".into());
        }
        for (column, cell) in row.iter().enumerate().take(9).skip(6) {
            // customer_totals is new in P6, so it has no P5 cost.
            if column == 7 && row[0] == "customer_totals" && *cell == "n/a" {
                continue;
            }
            let number = number(cell)?;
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
    let rounding = 8.0 * f64::EPSILON;
    if cost > 3.0 + rounding || (cost - total).abs() > 0.01 + rounding {
        return Err("row costs exceed $3 cap or disagree with total".into());
    }
    Ok(())
}

fn number(text: &str) -> Result<f64, String> {
    let n: f64 = text.parse().map_err(|_| "invalid number")?;
    if n.is_finite() && n >= 0.0 {
        Ok(n)
    } else {
        Err("invalid number".into())
    }
}

fn quality_passes(text: &str, builds: u32, built: u32, cases_per_build: u32) -> Option<u32> {
    let (passed, cases) = ratio(text)?;
    (cases == builds * cases_per_build && passed <= built * cases_per_build).then_some(passed)
}

fn verdict(text: &str) -> Result<(), String> {
    let body = section(text, "AC-QA-14")?;
    let lines: Vec<_> = body.lines().filter(|l| l.starts_with("Verdict:")).collect();
    if lines != ["Verdict: no regression"] {
        return Err("expected Verdict: no regression".into());
    }
    let rows: Vec<Vec<_>> = body
        .lines()
        .filter(|l| l.starts_with('|'))
        .map(|l| l.trim_matches('|').split('|').map(str::trim).collect())
        .collect();
    if rows.len() != 6
        || rows[0]
            != [
                "Set / model",
                "Candidate built",
                "Now built",
                "Candidate pass",
                "Now pass",
                "Candidate $",
                "Now $",
            ]
        || rows[1].len() != 7
        || !rows[1]
            .iter()
            .all(|s| s.contains('-') && s.chars().all(|c| c == '-' || c == ':'))
    {
        return Err("expected quality table header, separator and four rows".into());
    }
    let mut found = std::collections::BTreeSet::new();
    let (mut before, mut after) = (0.0, 0.0);
    for row in &rows[2..] {
        if row.len() != 7
            || !["P5 Haiku", "P5 Sonnet", "P1 Haiku", "P1 Sonnet"].contains(&row[0])
            || !found.insert(row[0])
        {
            return Err("unexpected or duplicate quality set/model".into());
        }
        let (old, n) = ratio(row[1]).ok_or("invalid candidate built")?;
        let (new, m) = ratio(row[2]).ok_or("invalid now built")?;
        let (builds, cases_per_build) = if row[0].starts_with("P5 ") {
            (18, 100)
        } else {
            (24, 200)
        };
        if n != builds || m != builds {
            return Err("incorrect quality set build totals".into());
        }
        let old_pass =
            quality_passes(row[3], builds, old, cases_per_build).ok_or("invalid candidate held-out coverage")?;
        let new_pass = quality_passes(row[4], builds, new, cases_per_build).ok_or("invalid now held-out coverage")?;
        // Three builds per cell are a small sample: a drop needs the owner's recorded judgment.
        if (new < old || new_pass < old_pass) && !body.lines().any(|l| l.starts_with("Owner judgment: ")) {
            return Err("quality regression".into());
        }
        before += number(row[5])?;
        after += number(row[6])?;
    }
    let costs: Vec<_> = body.lines().filter_map(|l| l.strip_prefix("Cost increase: ")).collect();
    if costs.len() != 1 {
        return Err("expected one cost increase percentage".into());
    }
    let increase: f64 = costs[0]
        .strip_suffix('%')
        .ok_or("expected percent")?
        .parse()
        .map_err(|_| "invalid percent")?;
    let cost_ratio = after / before;
    let measured_increase = (cost_ratio - 1.0) * 100.0;
    if !before.is_finite()
        || !after.is_finite()
        || !measured_increase.is_finite()
        || !increase.is_finite()
        || !(-100.0..=10.0).contains(&increase)
        || before <= 0.0
        || cost_ratio > 1.10 + f64::EPSILON
        || (measured_increase - increase).abs() > 0.01
    {
        return Err("cost increase exceeds 10% or disagrees with table".into());
    }
    Ok(())
}

fn report() -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace");
    std::fs::read_to_string(root.join("benchmark/p6/TEXT_REPORT.md"))
        .expect("caller must supply benchmark/p6/TEXT_REPORT.md after live runs")
}

#[test]
fn ac_qa_13_live_text_report_covers_eight_three_trial_cells_under_three_dollars() {
    measurement(&report()).expect("valid live measurement report");
}

#[test]
fn ac_qa_14_prompt_quality_report_has_no_regression() {
    verdict(&report()).expect("prompt quality has no regression");
}

fn fixture() -> String {
    let mut text = String::from(
        "## AC-QA-13\n| Program | Model | Trials | Built | Held-out pass | Goals | Cost $ | P5 cost $ | B2 cost $ | New-forms share |\n|---|---|---|---|---|---|---|---|---|---|\n",
    );
    for program in ["expenses", "gradebook", "renewals", "customer_totals"] {
        for model in ["Haiku", "Sonnet"] {
            text.push_str(&format!(
                "| {program} | {model} | 3 | 3/3 | 300/300 | 4.5 | 0.10 | 0.20 | 0.30 | 2/4 |\n"
            ));
        }
    }
    text.push_str("Total spend: $0.80\n## AC-QA-14\n| Set / model | Candidate built | Now built | Candidate pass | Now pass | Candidate $ | Now $ |\n|---|---|---|---|---|---|---|\n");
    for group in ["P5 Haiku", "P5 Sonnet", "P1 Haiku", "P1 Sonnet"] {
        let (built, pass) = if group.starts_with("P5") {
            ("18/18", "1800/1800")
        } else {
            ("24/24", "4800/4800")
        };
        text.push_str(&format!(
            "| {group} | {built} | {built} | {pass} | {pass} | 0.10 | 0.11 |\n"
        ));
    }
    text.push_str("Verdict: no regression\nCost increase: 10%\n");
    text
}

#[test]
fn measurement_parser_rejects_missing_duplicate_invalid_and_over_budget_evidence() {
    let text = fixture();
    assert!(measurement(&text).is_ok());
    assert!(measurement(&text.replace("| 0.20 |", "| n/a |")).is_err());
    for invalid in [
        text.replace("$0.80", "$3.01"),
        text.replace("| 0.10 | 0.20 |", "| 0.60 | 0.20 |"),
        text.replace("$0.80", "$0.82"),
        text.replace("Sonnet", "Haiku"),
        text.replace("| 3 |", "| 2 |"),
        text.replace("| 3/3 |", "| 4/3 |"),
        text.replace("Total spend: $0.80", ""),
        text.replace("| 300/300 |", "| 0/0 |"),
        text.replace("| 2/4 |", "| missing |"),
        text.replace("| Cost $ |", "| Bad |"),
        text.replace("| 4.5 |", "| NaN |"),
        text.replace("| 0.30 |", "| -1 |"),
        text.replace("| 0.10 |", "| inf |"),
        text.replace("| expenses | Haiku", "| missing | Haiku"),
        String::new(),
    ] {
        assert!(measurement(&invalid).is_err(), "{invalid}");
    }
}

#[test]
fn quality_parser_rejects_regression_missing_tables_and_false_cost_claims() {
    let text = fixture();
    assert!(verdict(&text).is_ok());
    for invalid in [
        text.replace("no regression", "regression"),
        format!("{text}Verdict: regression\n"),
        text.replace("Cost increase: 10%", ""),
        text.replace("Cost increase: 10%", "Cost increase: 11%"),
        text.replace("Cost increase: 10%", "Cost increase: NaN%"),
        text.replace("Cost increase: 10%", "Cost increase: 0%"),
        text.replace("| 0.11 |", "| 0.12 |"),
        text.replace("| 4800/4800 | 4800/4800 |", "| 4800/4800 | 4799/4800 |"),
        text.replace("| 24/24 | 24/24 |", "| 24/24 | 23/24 |"),
        text.replace("P1 Sonnet", "P1 Haiku"),
        text.replace("| 4800/4800 |", "| 0/0 |"),
        text.replace("| 0.11 |", "| NaN |"),
        "## AC-QA-14\nVerdict: no regression\nCost increase: 0%\n".into(),
        String::new(),
    ] {
        assert!(verdict(&invalid).is_err(), "{invalid}");
    }
}

#[test]
fn quality_parser_accepts_a_drop_only_with_the_owners_recorded_judgment() {
    let drop = fixture().replacen(
        "| 18/18 | 18/18 | 1800/1800 | 1800/1800 |",
        "| 18/18 | 17/18 | 1800/1800 | 1680/1800 |",
        1,
    );
    assert!(verdict(&drop).is_err());
    let judged = drop.replace(
        "Verdict: no regression\n",
        "Verdict: no regression\nOwner judgment: within variance.\n",
    );
    assert!(verdict(&judged).is_ok());
}

#[test]
fn quality_parser_rejects_single_trial_as_full_set_evidence() {
    let text = fixture();
    let single_trial = text
        .replace("18/18", "1/1")
        .replace("24/24", "1/1")
        .replace("1800/1800", "1/1")
        .replace("4800/4800", "1/1");
    assert!(verdict(&single_trial).is_err());
    assert!(verdict(&text.replace("1800/1800", "1/1")).is_err());
    assert!(verdict(&text.replace("4800/4800", "1/1")).is_err());
    assert!(verdict(&text.replace("4800/4800", "100%")).is_err());
    let impossible = text.replacen("| 18/18 | 18/18 |", "| 17/18 | 18/18 |", 1);
    assert!(verdict(&impossible).is_err());
}

#[test]
fn measurement_parser_caps_held_out_passes_at_successful_builds() {
    let text = fixture();
    for (built, pass) in [("0/3", "300/300"), ("2/3", "201/300"), ("3/3", "1/1")] {
        let invalid = text.replacen("| 3/3 | 300/300 |", &format!("| {built} | {pass} |"), 1);
        assert!(measurement(&invalid).is_err(), "{invalid}");
    }
    let partial = text.replacen("| 3/3 | 300/300 |", "| 2/3 | 200/300 |", 1);
    assert!(measurement(&partial).is_ok());
}

#[test]
fn quality_parser_rejects_cost_total_overflow() {
    let text = fixture()
        .replace("| 0.10 | 0.11 |", "| 1e308 | 1.7e308 |")
        .replace("Cost increase: 10%", "Cost increase: 0%");
    assert!(verdict(&text).is_err());
    let nonfinite_increase = fixture()
        .replace("| 0.10 | 0.11 |", "| 1e-309 | 1.0 |")
        .replace("Cost increase: 10%", "Cost increase: 0%");
    assert!(verdict(&nonfinite_increase).is_err());
}
