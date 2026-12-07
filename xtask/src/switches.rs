//! Every `VICTORY_*` switch the documents name is read by the code (#49).
//!
//! A switch is read through a string literal of its whole name
//! (`std::env::var("VICTORY_X")`, `crate::switch::on("VICTORY_X")`,
//! `crate::ab::pick("VICTORY_X")`), so a name the Markdown files give must
//! appear quoted in at least one Rust file. xtask's own files are left out
//! of the search: this module's tests name switches of their own.

use std::collections::BTreeSet;

/// This fork's lab notebook: it keeps what each issue measured and left out
/// (switches held on side branches, other trees' and pull requests' names),
/// so it names many switches no source here reads, by design.
const NOTEBOOK: &str = "docs/linux-wine.md";

/// Trial switches other documents name while saying they are not in the
/// tree (a patch kept outside the repository, or a trial not kept): issue
/// #111's `VICTORY_UNCLAMPED_BUT` and #60's `VICTORY_BUFFER_VIEW_ONCE`, both
/// in `docs/series-x-s.md`.
const HELD: &[&str] = &["VICTORY_BUFFER_VIEW_ONCE", "VICTORY_UNCLAMPED_BUT"];

/// Whether a script of the repository (`.sh`, `.ps1`, `.py`) names `name`
/// as a whole word: the launch scripts read some switches themselves
/// (`VICTORY_SCREEN` in `scripts/play.sh`).
fn in_scripts(name: &str, scripts: &[String]) -> bool {
    scripts.iter().any(|text| {
        text.match_indices(name).any(|(at, _)| {
            let next = text.as_bytes().get(at + name.len());
            !next.is_some_and(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
        })
    })
}

/// The `VICTORY_*` names in `text`, without trailing underscores (a prefix
/// such as `VICTORY_` alone or `VICTORY_...` is not a name).
fn names(text: &str) -> BTreeSet<String> {
    const PREFIX: &str = "VICTORY_";
    let mut found = BTreeSet::new();
    let mut rest = text;
    while let Some(at) = rest.find(PREFIX) {
        let tail = &rest[at + PREFIX.len()..];
        let len = tail
            .bytes()
            .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
            .count();
        let suffix = tail[..len].trim_end_matches('_');
        if !suffix.is_empty() {
            found.insert(format!("{PREFIX}{suffix}"));
        }
        rest = &tail[len..];
    }
    found
}

/// The names of `documented` that no text of `sources` holds in quotes.
fn unread<'a>(documented: &'a BTreeSet<String>, sources: &[String]) -> Vec<&'a str> {
    documented
        .iter()
        .filter(|name| {
            let quoted = format!("\"{name}\"");
            !sources.iter().any(|s| s.contains(&quoted))
        })
        .map(String::as_str)
        .collect()
}

#[test]
fn documented_switches_are_read() {
    let root = crate::workspace_root();
    let files = crate::policy::list_files(&root, false).unwrap();
    let read = |path: &String| std::fs::read_to_string(root.join(path)).ok();
    let mut documented = BTreeSet::new();
    let mut doc_of = Vec::new();
    for path in files.iter().filter(|p| p.ends_with(".md") && p.as_str() != NOTEBOOK) {
        for name in names(&read(path).unwrap_or_default()) {
            doc_of.push((name.clone(), path.clone()));
            documented.insert(name);
        }
    }
    let sources: Vec<String> = files
        .iter()
        .filter(|p| p.ends_with(".rs") && !p.starts_with("xtask/"))
        .filter_map(read)
        .collect();
    assert!(
        !documented.is_empty(),
        "no VICTORY_* names found in the Markdown files"
    );
    let scripts: Vec<String> = files
        .iter()
        .filter(|p| p.ends_with(".sh") || p.ends_with(".ps1") || p.ends_with(".py"))
        .filter_map(read)
        .collect();
    let dead: Vec<&str> = unread(&documented, &sources)
        .into_iter()
        .filter(|name| !in_scripts(name, &scripts) && !HELD.contains(name))
        .collect();
    let report: Vec<String> = dead
        .iter()
        .map(|name| {
            let docs: Vec<&str> = doc_of
                .iter()
                .filter(|(n, _)| n == name)
                .map(|(_, p)| p.as_str())
                .collect();
            format!("{name} (named in {})", docs.join(", "))
        })
        .collect();
    assert!(
        dead.is_empty(),
        "switches the documents name but no Rust source reads: {}",
        report.join("; ")
    );
}

#[test]
fn finds_whole_names_only() {
    let text =
        "`VICTORY_LATE_WAIT=3`, VICTORY_LATE_WAITS, `VICTORY_...`, VICTORY_ alone, VICTORY_X_ end";
    let found: Vec<String> = names(text).into_iter().collect();
    assert_eq!(
        found,
        ["VICTORY_LATE_WAIT", "VICTORY_LATE_WAITS", "VICTORY_X"]
    );
}

#[test]
fn a_longer_name_does_not_read_a_shorter_one() {
    let documented = names("VICTORY_LATE_WAIT and VICTORY_WIDE_BACK");
    let sources = [
        "std::env::var_os(\"VICTORY_LATE_WAITS\")".to_owned(),
        "on(\"VICTORY_WIDE_BACK\")".to_owned(),
    ];
    assert_eq!(unread(&documented, &sources), ["VICTORY_LATE_WAIT"]);
}
