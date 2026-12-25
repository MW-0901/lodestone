//! Reads recordings back, also incomplete ones and those the Python made.
use flate2::read::GzDecoder;
use serde_json::Value;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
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

/// Calls `each` with the wanted columns of every row of `NAME-*.csv.gz`, or `NAME.csv.gz`.
/// Columns the recording doesn't have are empty.
pub(super) fn rows<const N: usize>(
    run: &Path,
    name: &str,
    columns: [&str; N],
    mut each: impl FnMut([&str; N]),
) {
    let (prefix, single) = (format!("{name}-"), format!("{name}.csv.gz"));
    let files = fs::read_dir(run).into_iter().flatten().flatten();
    let mut parts: Vec<_> = files
        .filter(|f| {
            let file = f.file_name();
            let file = file.to_string_lossy();
            file == *single || (file.starts_with(&prefix) && file.ends_with(".csv.gz"))
        })
        .map(|f| f.path())
        .collect();
    parts.sort_unstable();
    for part in parts {
        let Ok(file) = File::open(part) else { continue };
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
}

pub(super) fn events(run: &Path, mut each: impl FnMut(Value)) {
    let Ok(file) = File::open(run.join("events.jsonl")) else {
        return;
    };
    lines(BufReader::new(file), |line| {
        if let Ok(event) = serde_json::from_str(line) {
            each(event);
        }
    });
}

pub(super) fn json(path: &Path) -> Value {
    let text = fs::read(path).unwrap_or_default();
    serde_json::from_slice(&text).unwrap_or_default()
}
