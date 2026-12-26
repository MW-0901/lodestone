//! What a camera has kept: its logs and recordings. It's all read over SSH, so it works when
//! Lodestone doesn't start.
use crate::Result;
use crate::device::Device;
use crate::playback::Playback;
use crate::store::Store;
use serde::Serialize;
use serde_json::Value;
use std::fs::{self, File};
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

const LIMIT: Duration = Duration::from_secs(20);
/// How much of the end of each log to get.
const LOG_BYTES: usize = 200_000;

/// Goes to the data folder, which can be somewhere else than usual in the settings.
const DATA: &str = "d=$(sed -n 's/.*\"data_dir\": *\"\\([^\"]*\\)\".*/\\1/p' \
     \"$HOME/.config/lodestone/settings.json\" 2>/dev/null | head -n 1); \
     d=${d:-$HOME/lodestone-data}; case $d in '~'*) d=$HOME${d#?};; esac; ";

#[derive(Debug, PartialEq, Serialize)]
pub struct Log {
    pub name: &'static str,
    pub what: &'static str,
    pub text: String,
}

const LOGS: [(&str, &str, &str); 3] = [
    (
        "Lodestone",
        "$d/pipeline.log",
        "What Lodestone said while it ran, with any errors.",
    ),
    (
        "Changes",
        "$d/web.log",
        "Settings that were changed, and when Lodestone was started and stopped.",
    ),
    (
        "Camera page",
        "$HOME/.lodestar/page.log",
        "Trouble with the camera's own page, since it last started. Usually empty.",
    ),
];

/// The end of each of the camera's logs.
pub async fn logs(store: &Store, device: &Device) -> Result<Vec<Log>> {
    let ssh = device.connect(store).await?;
    let mut all = Vec::new();
    for (name, path, what) in LOGS {
        let command = format!("{DATA} [ ! -e \"{path}\" ] || tail -c {LOG_BYTES} \"{path}\"");
        let out = ssh.run(&command, b"", LIMIT).await;
        let text = out.and_then(|o| o.ok("Reading the logs"));
        all.push(text.map(|text| Log {
            name,
            what,
            text: whole_lines(&text),
        }));
    }
    ssh.close().await;
    all.into_iter().collect()
}

/// Without the line that was cut in the middle, if there's more than what was asked for.
fn whole_lines(text: &str) -> String {
    let cut = text.len() + 3 >= LOG_BYTES;
    let rest = text.split_once('\n').filter(|_| cut);
    rest.map_or(text, |(_, rest)| rest).trim_end().into()
}

/// All the logs in one file, to send to someone.
pub fn save_logs(folder: &Path, device: &Device, logs: &[Log]) -> Result<PathBuf> {
    let path = folder.join(format!("lodestone-{}-logs.txt", file_name(device)));
    let mut text = String::new();
    for log in logs {
        text += &format!("==== {}\n{}\n\n", log.name, log.text);
    }
    fs::write(&path, text).map_err(|e| format!("Can't save {}: {e}", path.display()))?;
    Ok(path)
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Recording {
    /// When it started, such as `20261224-221747`.
    pub id: String,
    pub bytes: u64,
    pub seconds: Option<f64>,
    pub frames: Option<u64>,
    pub poses: Option<u64>,
    /// Matches it was in, such as `Q12`.
    pub matches: Vec<String>,
    /// Still being recorded.
    pub live: bool,
    /// It didn't get to its end, because the power went for example.
    pub cut_short: bool,
}

/// Newest first.
pub async fn recordings(store: &Store, device: &Device) -> Result<Vec<Recording>> {
    let command = format!(
        "{DATA} cd \"$d/sessions\" 2>/dev/null || exit 0; for s in *; do \
         [ -d \"$s\" ] && [ ! -L \"$s\" ] || continue; \
         p=$(sed -n 's/.*\"pid\": *\\([0-9][0-9]*\\).*/\\1/p' \"$s/meta.json\" 2>/dev/null | head -n 1); \
         a=-; [ -n \"$p\" ] && grep -qa lodestone \"/proc/$p/cmdline\" 2>/dev/null && a=live; \
         printf '%s\\t%s\\t%s\\t' \"$s\" \"$(du -sk \"$s\" | cut -f1)\" $a; \
         cat \"$s/summary.json\" 2>/dev/null | tr -d '\\n'; echo; done"
    );
    let ssh = device.connect(store).await?;
    let out = ssh.run(&command, b"", LIMIT).await;
    ssh.close().await;
    Ok(parse_recordings(&out?.ok("Listing the recordings")?))
}

fn parse_recordings(text: &str) -> Vec<Recording> {
    let one = |line: &str| {
        let mut parts = line.splitn(4, '\t');
        let (id, kb, alive) = (parts.next()?, parts.next()?, parts.next()?);
        let about: Value = serde_json::from_str(parts.next()?).unwrap_or_default();
        let ended = about["end_reason"].is_string();
        let live = alive == "live" && !ended;
        let matches = about["matches"].as_array().into_iter().flatten();
        is_id(id).then(|| Recording {
            id: id.into(),
            bytes: kb.trim().parse::<u64>().unwrap_or(0) * 1024,
            seconds: about["duration_s"].as_f64(),
            frames: about["frames"].as_u64(),
            poses: about["published"].as_u64(),
            matches: matches
                .map(|m| m.as_str().map_or_else(|| m.to_string(), Into::into))
                .collect(),
            live,
            cut_short: !live && !ended,
        })
    };
    let mut all: Vec<_> = text.lines().filter_map(one).collect();
    all.sort_unstable_by(|a, b| b.id.cmp(&a.id));
    all
}

/// Safe in a command and in a file's name.
fn is_id(id: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
    !id.is_empty() && !id.starts_with(['.', '-']) && id.bytes().all(plain)
}

/// The camera's name, as part of a file's name.
fn file_name(device: &Device) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
    let name = device.title().chars();
    name.map(|c| if plain(c) { c } else { '_' }).collect()
}

/// How far a download is.
#[derive(Default)]
pub struct Download {
    bytes: AtomicU64,
    stop: AtomicBool,
}

impl Download {
    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Saves a recording as a `.tar` in `folder`. It only gets its name once all of it is there.
pub async fn download(
    store: &Store,
    device: &Device,
    id: &str,
    folder: &Path,
    progress: &Download,
) -> Result<PathBuf> {
    if !is_id(id) {
        return Err("There's no such recording.".into());
    }
    let path = folder.join(format!("lodestone-{}-{id}.tar", file_name(device)));
    let command = format!("{DATA} tar -C \"$d/sessions\" -cf - {id}");
    fetch(store, device, &command, &path, progress).await?;
    Ok(path)
}

/// Saves what a command prints. The file only gets its name once all of it is there.
async fn fetch(
    store: &Store,
    device: &Device,
    command: &str,
    path: &Path,
    progress: &Download,
) -> Result<()> {
    progress.bytes.store(0, Ordering::Relaxed);
    progress.stop.store(false, Ordering::Relaxed);
    let part = path.with_extension("tar.part");
    let failed = |e| format!("Can't save {}: {e}", path.display());

    let ssh = device.connect(store).await?;
    let mut file = File::create(&part).map_err(failed)?;
    let result = ssh
        .stream(command, LIMIT, |data| {
            if progress.stop.load(Ordering::Relaxed) {
                return Err("Stopped.".into());
            }
            file.write_all(data).map_err(failed)?;
            progress
                .bytes
                .fetch_add(data.len() as u64, Ordering::Relaxed);
            Ok(())
        })
        .await;
    ssh.close().await;
    let result = result
        .and_then(|out| out.ok("Downloading the recording"))
        .and_then(|_| file.sync_all().map_err(failed));
    drop(file);
    let result = result.and_then(|()| fs::rename(&part, path).map_err(failed));
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

/// A recording to look through, with the text of its field layout if Lodestar doesn't have that.
/// Leaves out the corners of each tag, which are most of it, and the pictures. `folder` is where
/// it's kept while it's read.
pub async fn open(
    store: &Store,
    device: &Device,
    id: &str,
    folder: &Path,
    progress: &Download,
) -> Result<(Playback, Option<String>)> {
    if !is_id(id) {
        return Err("There's no such recording.".into());
    }
    let path = folder.join("opening.tar");
    let command =
        format!("{DATA} tar -C \"$d/sessions\" --exclude='dets*' --exclude=snapshots -cf - {id}");
    fetch(store, device, &command, &path, progress).await?;
    let file = File::open(&path).map_err(|e| format!("Can't read {}: {e}", path.display()));
    let read = file.and_then(|f| Playback::read(BufReader::new(f)));
    let _ = fs::remove_file(&path);
    let read = read?;
    let layout = match read.missing_layout() {
        Some(name) if is_id(name) => {
            let command = format!("cat \"$HOME/.config/lodestone/layouts/{name}\"");
            let ssh = device.connect(store).await?;
            let out = ssh.run(&command, b"", LIMIT).await;
            ssh.close().await;
            // Without it, there's still everything but the tags
            out.and_then(|o| o.ok("Reading the field layout")).ok()
        }
        _ => None,
    };
    Ok((read, layout))
}

/// One of a recording's pictures, as a PNG file. `file` is its place in the recording's folder.
pub async fn picture(store: &Store, device: &Device, id: &str, file: &str) -> Result<Vec<u8>> {
    let name = file.strip_prefix("snapshots/").filter(|n| is_id(n));
    let Some(name) = name.filter(|_| is_id(id)) else {
        return Err("There's no such picture.".into());
    };
    let ssh = device.connect(store).await?;
    let mut data = Vec::new();
    let command = format!("{DATA} cat \"$d/sessions/{id}/snapshots/{name}\"");
    let out = ssh
        .stream(&command, LIMIT, |more| {
            data.extend_from_slice(more);
            Ok(())
        })
        .await;
    ssh.close().await;
    out?.ok("Reading the picture")?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_list() {
        let all = parse_recordings(
            "20261224-133023\t272\t-\t{\"duration_s\": 4.5, \"frames\": 1590, \"published\": 12, \
             \"matches\": [\"Q12\"], \"end_reason\": \"SIGTERM\"}\n\
             20261112-182228\t116\t-\t\n\
             20261225-155320\t448\tlive\t{\"end_reason\": null}\n\
             bad name\t1\t-\t{}\nnonsense\n",
        );
        let ids: Vec<_> = all.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            ["20261225-155320", "20261224-133023", "20261112-182228"]
        );
        assert!(all[0].live && !all[0].cut_short);
        assert_eq!((all[1].bytes, all[1].frames), (272 * 1024, Some(1590)));
        assert_eq!(all[1].matches, ["Q12"]);
        assert!(!all[1].cut_short && all[2].cut_short && all[2].frames.is_none());
    }

    #[test]
    fn cuts_no_line_in_half() {
        assert_eq!(whole_lines("a\nb\n"), "a\nb");
        let long = format!("half\n{}\nend\n", "x".repeat(LOG_BYTES - 9));
        assert!(whole_lines(&long).starts_with("xxx"));
    }

    #[test]
    fn only_takes_plain_names() {
        assert!(is_id("20261106-155836-sim"));
        for bad in ["", "..", "-rf", "a b", "a;b", "$(x)", "a/b"] {
            assert!(!is_id(bad), "{bad}");
        }
    }
}
