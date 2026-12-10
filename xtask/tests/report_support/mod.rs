pub fn section<'a>(text: &'a str, heading: &str) -> Result<&'a str, String> {
    let marker = format!("## {heading}\n");
    let (_, tail) = text.split_once(&marker).ok_or_else(|| format!("missing {heading}"))?;
    Ok(tail.split("\n## ").next().unwrap_or(tail))
}

pub fn ratio(text: &str) -> Option<(u32, u32)> {
    let (a, b) = text.split_once('/')?;
    let (a, b) = (a.parse().ok()?, b.parse().ok()?);
    (b > 0 && a <= b).then_some((a, b))
}

pub fn number(text: &str) -> Result<f64, String> {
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

fn quality_rows(body: &str) -> Result<Vec<Vec<&str>>, String> {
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
    if rows[2..].iter().any(|row| row.len() != 7) {
        return Err("incorrect quality table row width".into());
    }
    Ok(rows)
}

pub fn quality_spend(text: &str, heading: &str, baseline: Option<(&str, &str)>) -> Result<f64, String> {
    let body = section(text, heading)?;
    let lines: Vec<_> = body.lines().filter(|l| l.starts_with("Verdict:")).collect();
    if lines != ["Verdict: no regression"] {
        return Err("expected Verdict: no regression".into());
    }
    let rows = quality_rows(body)?;
    let baseline = baseline
        .map(|(text, heading)| quality_rows(section(text, heading)?))
        .transpose()?;
    let judgments: Vec<_> = body
        .lines()
        .filter_map(|line| line.strip_prefix("Owner judgment:"))
        .collect();
    let accepted = matches!(judgments.as_slice(), [judgment]
        if judgment.trim().strip_prefix("accepted: ").is_some_and(|reason| !reason.trim().is_empty()));
    let mut found = std::collections::BTreeSet::new();
    let (mut before, mut after) = (0.0, 0.0);
    for row in &rows[2..] {
        if !["P5 Haiku", "P5 Sonnet", "P1 Haiku", "P1 Sonnet"].contains(&row[0]) || !found.insert(row[0]) {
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
        let old_cost = number(row[5])?;
        if let Some(baseline) = &baseline {
            let recorded = baseline[2..]
                .iter()
                .find(|candidate| candidate[0] == row[0])
                .ok_or_else(|| format!("missing recorded prompt-quality baseline for {}", row[0]))?;
            if ratio(recorded[2]) != Some((old, n))
                || ratio(recorded[4]) != Some((old_pass, builds * cases_per_build))
                || number(recorded[6])? != old_cost
            {
                return Err(format!("incorrect recorded prompt-quality baseline for {}", row[0]));
            }
        }
        // Three builds per cell are a small sample: a drop needs the owner's recorded judgment.
        if (new < old || new_pass < old_pass) && !accepted {
            return Err("quality regression".into());
        }
        before += old_cost;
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
    Ok(after)
}
