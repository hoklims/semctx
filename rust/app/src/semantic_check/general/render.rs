use serde_json::Value;

use super::{string, values};
use crate::index_v2_shared::{color_enabled, paint};

pub(super) fn write(report: &Value) {
    let color = color_enabled();
    println!("{}", text(report, color));
    if report["ok"] == true {
        println!("{} semantic model is consistent", paint("OK", 32, color));
    } else {
        eprintln!("{} semantic model has issues", paint("ERROR", 31, color));
    }
}

fn joined(item: &Value, key: &str) -> String {
    values(item, key)
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

fn text(report: &Value, color: bool) -> String {
    let indexed = if report["graphIndexed"] == true {
        "yes".to_owned()
    } else {
        paint("no (run 'semctx index' to check links)", 2, color)
    };
    let mut lines = vec![
        String::new(),
        paint("semantic check", 1, color),
        format!(
            "  nodes: {}  changes: {}  indexed: {indexed}",
            report["counts"]["nodes"], report["counts"]["changes"]
        ),
    ];
    for diagnostic in values(report, "diagnostics") {
        let tag = if diagnostic["severity"] == "error" {
            paint("error", 31, color)
        } else {
            paint("warn ", 33, color)
        };
        lines.push(format!(
            "  {tag} {}:{}:{} {}",
            string(diagnostic, "file"),
            diagnostic["line"],
            diagnostic["column"],
            string(diagnostic, "message")
        ));
    }
    for id in values(report, "duplicateIds").filter_map(Value::as_str) {
        lines.push(format!(
            "  {} duplicate id declared in more than one file: {id}",
            paint("error", 31, color)
        ));
    }
    for item in values(report, "invalidIds") {
        lines.push(format!(
            "  {} id \"{}\" does not match its kind \"{}\"",
            paint("error", 31, color),
            string(item, "id"),
            string(item, "kind")
        ));
    }
    for item in values(report, "danglingReferences") {
        lines.push(format!(
            "  {} {} {} -> {} (not declared)",
            paint("error", 31, color),
            string(item, "ownerId"),
            string(item, "field"),
            string(item, "ref")
        ));
    }
    for item in values(report, "staleLinks") {
        let candidates = joined(item, "candidates");
        let candidates = if candidates.is_empty() {
            String::new()
        } else {
            format!(" candidates=[{candidates}]")
        };
        lines.push(format!(
            "  {} {} link {} [{}] ({}){candidates}",
            paint("stale", 31, color),
            string(item, "ownerId"),
            string(&item["link"], "ref"),
            string(item, "reasonCode"),
            string(item, "reason")
        ));
    }
    for item in values(report, "lifecycleFindings") {
        let subjects = joined(item, "subjectIds");
        let subjects = if subjects.is_empty() {
            String::new()
        } else {
            format!(" [{subjects}]")
        };
        let tag = if item["severity"] == "error" {
            paint("error", 31, color)
        } else {
            paint("warn ", 33, color)
        };
        lines.push(format!(
            "  {tag} {}{subjects}: {}",
            string(item, "code"),
            string(item, "message")
        ));
    }
    for item in values(report, "anchorFindings") {
        lines.push(format!(
            "  {} {}: {}",
            paint("warn ", 33, color),
            string(item, "code"),
            string(item, "message")
        ));
    }
    lines.push(String::new());
    lines.join("\n")
}
