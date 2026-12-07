//! Names and clean-up rules for the files in the plugin's log folder
//! (`w2r\logs\w2r-custom-scenario-plus\`). Pure,
//! so it is tested everywhere; `debuglog` does the writing.
//!
//! - A launch log per game launch, named by its start time: `2026-12-06_00-01.log`.
//! - A match log per match: `match_2026-12-06_00-15.log`. Never deleted automatically.
//! - A file that reaches `CAP` bytes goes on in `..._2.log`, `..._3.log` and so on.
//! - At each launch, launch logs are kept if they are among the last `KEEP_LAUNCHES` launches or
//!   younger than `KEEP_DAYS` days, whichever keeps more; the rest are deleted.

/// About 10 MB per file.
pub const CAP: u64 = 10 * 1024 * 1024;
pub const KEEP_LAUNCHES: usize = 50;
pub const KEEP_DAYS: u64 = 14;
pub const MATCH_PREFIX: &str = "match_";

/// `YYYY-MM-DD_HH-MM`, and `-SS` when `seconds` is given (two launches in the same minute).
pub fn stamp(y: u16, mo: u16, d: u16, h: u16, mi: u16, seconds: Option<u16>) -> String {
    let mut s = format!("{y:04}-{mo:02}-{d:02}_{h:02}-{mi:02}");
    if let Some(sec) = seconds {
        s.push_str(&format!("-{sec:02}"));
    }
    s
}

/// The file name of part `part` (1 = the first) of the log `base`.
pub fn part_name(base: &str, part: u32) -> String {
    if part <= 1 { format!("{base}.log") } else { format!("{base}_{part}.log") }
}

fn is_stamp(s: &str) -> bool {
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| r.into_iter().all(|i| b[i].is_ascii_digit());
    let base = b.len() >= 16
        && digits(0..4)
        && b[4] == b'-'
        && digits(5..7)
        && b[7] == b'-'
        && digits(8..10)
        && b[10] == b'_'
        && digits(11..13)
        && b[13] == b'-'
        && digits(14..16);
    match b.len() {
        16 => base,
        19 => base && b[16] == b'-' && digits(17..19),
        _ => false,
    }
}

/// The base of a launch log's file name (`2026-12-06_00-01` for `2026-12-06_00-01_2.log`), or
/// None for any other file (match logs included).
pub fn launch_base(name: &str) -> Option<&str> {
    let stem = name.strip_suffix(".log")?;
    if is_stamp(stem) {
        return Some(stem);
    }
    let (base, part) = stem.rsplit_once('_')?;
    (is_stamp(base) && !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit())).then_some(base)
}

/// Whether `name` is a match log (`match_<stamp>.log` or one of its parts).
pub fn is_match_log(name: &str) -> bool {
    name.strip_prefix(MATCH_PREFIX).and_then(launch_base).is_some()
}

/// The launch logs to delete, from the folder's files as (name, seconds since last written).
/// A launch's parts go together and count as one launch, as young as its newest part.
pub fn launch_logs_to_delete(files: &[(String, u64)]) -> Vec<String> {
    let mut launches: Vec<(&str, u64)> = Vec::new();
    for (name, age) in files {
        let Some(base) = launch_base(name) else { continue };
        match launches.iter_mut().find(|(b, _)| *b == base) {
            Some(l) => l.1 = l.1.min(*age),
            None => launches.push((base, *age)),
        }
    }
    // Newest first; the same age falls back to the name, which is the start time.
    launches.sort_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(a.0)));
    let old: Vec<&str> = launches
        .iter()
        .enumerate()
        .filter(|(i, (_, age))| *i >= KEEP_LAUNCHES && *age > KEEP_DAYS * 86_400)
        .map(|(_, (b, _))| *b)
        .collect();
    files.iter().filter(|(n, _)| launch_base(n).is_some_and(|b| old.contains(&b))).map(|(n, _)| n.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(stamp(2026, 12, 6, 0, 1, None), "2026-12-06_00-01");
        assert_eq!(stamp(2026, 12, 6, 0, 1, Some(7)), "2026-12-06_00-01-07");
        assert_eq!(part_name("2026-12-06_00-01", 1), "2026-12-06_00-01.log");
        assert_eq!(part_name("2026-12-06_00-01", 2), "2026-12-06_00-01_2.log");
        assert_eq!(launch_base("2026-12-06_00-01.log"), Some("2026-12-06_00-01"));
        assert_eq!(launch_base("2026-12-06_00-01_12.log"), Some("2026-12-06_00-01"));
        assert_eq!(launch_base("2026-12-06_00-01-07_2.log"), Some("2026-12-06_00-01-07"));
        for other in ["diag.log", "debug.log", "match_2026-12-06_00-01.log", "2026-12-06_00-01.txt", "2026-12-06_00-01_.log"] {
            assert_eq!(launch_base(other), None, "{other}");
        }
        assert!(is_match_log("match_2026-12-06_00-15.log"));
        assert!(is_match_log("match_2026-12-06_00-15_3.log"));
        assert!(!is_match_log("2026-12-06_00-15.log"));
        assert!(!is_match_log("match_notes.log"));
    }

    fn launch(i: usize) -> String {
        stamp(2026, 1 + (i / 28 / 24) as u16 % 12, 1 + (i / 24) as u16 % 28, (i % 24) as u16, 0, None)
    }

    #[test]
    fn keeps_last_fifty_when_old() {
        // 60 launches, all older than 14 days: the newest 50 stay.
        let files: Vec<(String, u64)> = (0..60).map(|i| (part_name(&launch(i), 1), 30 * 86_400 + (60 - i as u64) * 60)).collect();
        let gone = launch_logs_to_delete(&files);
        assert_eq!(gone.len(), 10);
        assert!(gone.iter().all(|n| files[..10].iter().any(|(f, _)| f == n)));
    }

    #[test]
    fn keeps_everything_young() {
        // 80 launches within 14 days: all stay, more than 50.
        let files: Vec<(String, u64)> = (0..80).map(|i| (part_name(&launch(i), 1), (80 - i as u64) * 3600)).collect();
        assert!(launch_logs_to_delete(&files).is_empty());
    }

    #[test]
    fn parts_go_together_and_others_stay() {
        let mut files: Vec<(String, u64)> = (0..55).map(|i| (part_name(&launch(i), 1), 20 * 86_400 + (55 - i as u64) * 60)).collect();
        // The oldest launch has a second part written later; it still goes, as one launch.
        files.push((part_name(&launch(0), 2), 20 * 86_400 + 54 * 60 + 30));
        files.push(("match_2025-01-01_00-00.log".into(), 400 * 86_400));
        files.push(("diag.log".into(), 400 * 86_400));
        let gone = launch_logs_to_delete(&files);
        assert_eq!(gone.len(), 6);
        assert!(gone.contains(&part_name(&launch(0), 2)));
        assert!(!gone.iter().any(|n| n.starts_with("match_") || n == "diag.log"));
    }
}
