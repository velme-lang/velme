//! The live report is written after the offline slice.
#![allow(clippy::expect_used, clippy::indexing_slicing)]

mod report_support;

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::Path;

use report_support::{number, quality_spend, ratio, section};

const MEASUREMENT: &str = "Date measurement";
const QUALITY: &str = "Prompt-quality comparison";
const TEXT_REPORT: &str = include_str!("../../benchmark/p6/TEXT_REPORT.md");
const CRITERION: &str = "AC-QA-15";
const HEADER: [&str; 15] = [
    "Program",
    "Model",
    "Trials",
    "Built",
    "Held-out pass",
    "Goals",
    "Cost $",
    "P5 built",
    "P5 pass",
    "P5 goals",
    "P5 cost $",
    "B2 built",
    "B2 pass",
    "B2 cost $",
    "Date-forms share",
];

fn counts(built: &str, pass: &str, case_count: u32) -> Result<u32, String> {
    let (built, 3) = ratio(built).ok_or("invalid build count")? else {
        return Err("expected three build trials".into());
    };
    let (passed, cases) = ratio(pass).ok_or("invalid held-out count")?;
    if cases != case_count * 3 || passed > built * case_count {
        return Err("incorrect held-out coverage".into());
    }
    Ok(built)
}

fn dollars(body: &str, label: &str) -> Result<f64, String> {
    let mut entries = body.lines().filter_map(|line| line.strip_prefix(label));
    let value = number(entries.next().ok_or_else(|| format!("missing {label}"))?)?;
    if entries.next().is_some() {
        return Err(format!("duplicate {label}"));
    }
    Ok(value)
}

fn validate(text: &str) -> Result<(), String> {
    let body = section(text, MEASUREMENT)?;
    let rows: Vec<Vec<_>> = body
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('|'))
        .map(|line| line.trim_matches('|').split('|').map(str::trim).collect())
        .collect();
    if rows.len() != 6
        || rows[0] != HEADER
        || rows[1].len() != HEADER.len()
        || !rows[1]
            .iter()
            .all(|cell| cell.contains('-') && cell.chars().all(|c| c == '-' || c == ':'))
    {
        return Err("expected date table header, separator and four rows".into());
    }
    let mut cells = BTreeSet::new();
    let mut cost = 0.0;
    for row in &rows[2..] {
        if row.len() != HEADER.len() {
            return Err("incorrect date table row width".into());
        }
        let case_count = match row[0] {
            "renewals_date" => 100,
            "invoice_due" => 300,
            _ => return Err("unexpected program".into()),
        };
        if !["Haiku", "Sonnet"].contains(&row[1]) || !cells.insert((row[0], row[1])) || row[2] != "3" {
            return Err("expected three trials in each distinct program/model cell".into());
        }
        let built = counts(row[3], row[4], case_count)?;
        if built == 0 {
            if row[5] != "n/a" || row[14] != "n/a" {
                return Err("goals and Date-forms share require a successful build".into());
            }
        } else if number(row[5])? != 6.0 || ratio(row[14]).is_none_or(|(_, goals)| goals != built * 6) {
            return Err("expected six goals per build and one share denominator per locked body".into());
        }
        if row[0] == "invoice_due" {
            if row[7..11] != ["n/a"; 4] {
                return Err("invoice_due has no P5 baseline".into());
            }
        } else {
            // P5's original renewals runs (P5 REPORT.md pass rows, P6 TEXT_REPORT.md cost rows).
            let p5_cost = if row[1] == "Haiku" { 0.0220 } else { 0.2481 };
            if counts(row[7], row[8], case_count)? != 3
                || ratio(row[8]) != Some((300, 300))
                || number(row[10])? != p5_cost
            {
                return Err(format!("incorrect recorded P5 renewals baseline for {}", row[1]));
            }
            if number(row[9])? != 10.0 {
                return Err("expected ten goals in the original P5 renewals probe".into());
            }
        }
        counts(row[11], row[12], case_count)?;
        cost += number(row[6])? + number(row[13])?;
    }
    cost += quality_spend(text, QUALITY, Some((TEXT_REPORT, "AC-QA-14")))?;
    cost += dollars(body, "Other live spend: $")?;
    let total = dollars(body, "Total spend: $")?;
    if total > 3.0 || cost > 3.0 + f64::EPSILON {
        return Err("total exceeds $3 cap".into());
    }
    if (cost - total).abs() > 0.01 + f64::EPSILON {
        return Err("total disagrees with trial and prompt-quality costs".into());
    }
    Ok(())
}

fn check_live(report: std::io::Result<String>, pending: &str) -> Result<bool, String> {
    match report {
        Ok(report) => validate(&report).map(|()| true),
        Err(error)
            if error.kind() == ErrorKind::NotFound
                && pending
                    .lines()
                    .any(|line| line.split_whitespace().next() == Some(CRITERION)) =>
        {
            Ok(false)
        }
        Err(error) => Err(format!("could not read benchmark/p6/DATE_REPORT.md: {error}")),
    }
}

#[test]
fn ac_qa_15_live_date_report_is_required_once_pending_is_removed() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../benchmark/p6/DATE_REPORT.md");
    let pending = include_str!("../ac-pending.txt");
    if !check_live(std::fs::read_to_string(path), pending)
        .expect("valid live date measurement and prompt-quality report")
    {
        eprintln!("skipped: {CRITERION} is pending and benchmark/p6/DATE_REPORT.md is absent");
    }
}

#[test]
fn a_missing_date_report_only_skips_with_its_pending_entry() {
    let missing = || Err(std::io::Error::from(ErrorKind::NotFound));
    assert_eq!(check_live(missing(), "# pending\nAC-QA-15 P6d4\n"), Ok(false));
    assert!(check_live(missing(), "# AC-QA-15 P6d4\n").is_err());
    assert!(check_live(missing(), "AC-QA-150 example\n").is_err());
}

fn fixture() -> String {
    let mut report = format!(
        "## {MEASUREMENT}\n| {} |\n|{}|\n",
        HEADER.join(" | "),
        ["---"; HEADER.len()].join("|"),
    );
    for (model, p5_cost) in [("Haiku", "0.0220"), ("Sonnet", "0.2481")] {
        report.push_str(&format!(
            "| renewals_date | {model} | 3 | 2/3 | 200/300 | 6 | 0.10 | 3/3 | 300/300 | 10 | {p5_cost} | 3/3 | 300/300 | 0.05 | 2/12 |\n             | invoice_due | {model} | 3 | 3/3 | 880/900 | 6 | 0.10 | n/a | n/a | n/a | n/a | 2/3 | 600/900 | 0.05 | 5/18 |\n"
        ));
    }
    report.push_str(&format!(
        "Other live spend: $0.00\nTotal spend: $1.953\n\n## {QUALITY}\n\
         | Set / model | Candidate built | Now built | Candidate pass | Now pass | Candidate $ | Now $ |\n\
         |---|---|---|---|---|---|---|\n"
    ));
    for (cell, built, pass, cost) in [
        ("P5 Haiku", "17/18", "1680/1800", "0.069"),
        ("P5 Sonnet", "18/18", "1800/1800", "0.693"),
        ("P1 Haiku", "24/24", "4800/4800", "0.046"),
        ("P1 Sonnet", "24/24", "4800/4800", "0.545"),
    ] {
        report.push_str(&format!(
            "| {cell} | {built} | {built} | {pass} | {pass} | {cost} | {cost} |\n"
        ));
    }
    report.push_str("Verdict: no regression\nCost increase: 0%\n");
    report
}

#[test]
fn date_report_requires_complete_comparable_evidence_and_costs_within_cap() {
    let valid = fixture();
    assert_eq!(validate(&valid), Ok(()));
    for (good, bad, reason) in [
        ("invoice_due | Haiku", "invoice_due | Sonnet", "distinct"),
        ("| 3 | 2/3", "| 2 | 2/3", "three trials"),
        ("880/900", "280/300", "held-out coverage"),
        ("200/300", "201/300", "held-out coverage"),
        ("2/12", "2/18", "share denominator"),
        ("| 10 | 0.0220 ", "| 8 | 0.0220 ", "ten goals"),
        ("600/900", "601/900", "held-out coverage"),
        ("n/a | n/a | n/a | n/a", "3/3 | 900/900 | 6 | 0.01", "no P5"),
        ("Total spend: $1.953", "Total spend: $0.90", "total disagrees"),
        ("Other live spend: $0.00", "Other live spend: $2.01", "exceeds"),
    ] {
        let error = validate(&valid.replacen(good, bad, 1)).expect_err(bad);
        assert!(error.contains(reason), "{bad}: {error}");
    }
}

#[test]
fn date_report_requires_owner_judgment_for_prompt_quality_drop() {
    let valid = fixture();
    let drop = valid.replacen(
        "| 17/18 | 17/18 | 1680/1800 | 1680/1800 |",
        "| 17/18 | 16/18 | 1680/1800 | 1600/1800 |",
        1,
    );
    assert_eq!(validate(&drop), Err("quality regression".into()));
    for judgment in ["", "rejected", "reviewed", "accepted:"] {
        assert_eq!(
            validate(&format!("{drop}Owner judgment: {judgment}\n")),
            Err("quality regression".into())
        );
    }
    assert_eq!(
        validate(&format!(
            "{drop}Owner judgment: accepted: the drop is within known variance.\n"
        )),
        Ok(())
    );
}

#[test]
fn date_report_cannot_hide_a_drop_by_lowering_its_prompt_quality_baseline() {
    let report = fixture();
    let narrower = report.replace("1680/1800", "1600/1800");
    for text in [
        narrower.replace("17/18", "16/18"),
        narrower,
        report.replace("0.069", "0.060"),
    ] {
        assert_eq!(
            validate(&text),
            Err("incorrect recorded prompt-quality baseline for P5 Haiku".into())
        );
    }
}

#[test]
fn date_report_rejects_incorrect_historical_p5_renewals_figures() {
    let report = fixture();
    for figures in [
        "0/3 | 0/300 | 10 | 0",
        "3/3 | 299/300 | 10 | 0.0220",
        "3/3 | 300/300 | 10 | 0.2481",
    ] {
        let text = report.replacen("3/3 | 300/300 | 10 | 0.0220", figures, 1);
        assert_eq!(
            validate(&text),
            Err("incorrect recorded P5 renewals baseline for Haiku".into())
        );
    }
    let swapped_cost = report.replacen("10 | 0.2481", "10 | 0.0220", 1);
    assert_eq!(
        validate(&swapped_cost),
        Err("incorrect recorded P5 renewals baseline for Sonnet".into())
    );
}
