//! Reads recordings back, also incomplete ones and those the Python made.
use flate2::read::GzDecoder;
use serde_json::Value;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

/// Lines of a file, up to where it was cut off if the run died. An unfinished line is left out.
fn lines(from: impl BufRead, mut each: impl FnMut(&str)) {
    let mut from = from;
    let mut line = Vec::new();
    loop {
        line.clear();
        if from.read_until(b'\n', &mut line).is_err() || line.pop() != Some(b'\n') {
            return;
        }
        if let Ok(line) = str::from_utf8(&line) {
            each(line);
        }
    }
}

/// Calls `each` with the wanted columns of every row of a `.csv.gz` file. Columns it doesn't have
/// are empty.
pub fn table<const N: usize>(file: impl Read, columns: [&str; N], mut each: impl FnMut([&str; N])) {
    let mut header: Option<([Option<usize>; N], usize)> = None;
    lines(BufReader::new(GzDecoder::new(file)), |line| {
        let Some((places, count)) = &header else {
            let names: Vec<_> = line.split(',').collect();
            let places = columns.map(|c| names.iter().position(|n| *n == c));
            header = Some((places, names.len()));
            return;
        };
        let mut row = [""; N];
        let mut found = 0;
        for (i, cell) in line.split(',').enumerate() {
            found += 1;
            for (to, place) in row.iter_mut().zip(places) {
                if *place == Some(i) {
                    *to = cell;
                }
            }
        }
        if found == *count {
            each(row);
        }
    });
}

/// Whether a file is `NAME.csv.gz` or a part of it, `NAME-*.csv.gz`.
pub fn is_part(file: &str, name: &str) -> bool {
    let rest = file.strip_prefix(name);
    let rest = rest.and_then(|r| r.strip_suffix(".csv.gz"));
    rest.is_some_and(|r| r.is_empty() || r.starts_with('-'))
}

/// Calls `each` with the wanted columns of every row of all parts of a table, in order.
pub fn rows<const N: usize>(
    run: &Path,
    name: &str,
    columns: [&str; N],
    mut each: impl FnMut([&str; N]),
) {
    let files = fs::read_dir(run).into_iter().flatten().flatten();
    let mut parts: Vec<_> = files
        .filter(|f| is_part(&f.file_name().to_string_lossy(), name))
        .map(|f| f.path())
        .collect();
    parts.sort_unstable();
    for part in parts {
        let Ok(file) = File::open(part) else { continue };
        table(file, columns, &mut each);
    }
}

pub fn events(run: &Path, each: impl FnMut(Value)) {
    if let Ok(file) = File::open(run.join("events.jsonl")) {
        events_in(file, each);
    }
}

pub fn events_in(file: impl Read, mut each: impl FnMut(Value)) {
    lines(BufReader::new(file), |line| {
        if let Ok(event) = serde_json::from_str(line) {
            each(event);
        }
    });
}

pub fn json(path: &Path) -> Value {
    let text = fs::read(path).unwrap_or_default();
    serde_json::from_slice(&text).unwrap_or_default()
}
