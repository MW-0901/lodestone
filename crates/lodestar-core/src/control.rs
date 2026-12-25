//! Starting and stopping Lodestone on a device.
//!
//! Lodestar starts the camera's page, and the page runs the pipeline and restarts it if it
//! crashes. Nothing here needs sudo or starts at boot. Stop leaves the page up, so settings
//! can still be changed.
use crate::Result;
use crate::device::{Device, PAGE_PORT, PROGRAM};
use crate::ssh::Session;
use crate::store::Store;
use serde::Deserialize;
use std::time::{Duration, Instant};

const SHORT: Duration = Duration::from_secs(15);
/// A pipeline that can't use its camera quits well before this.
const SETTLED: Duration = Duration::from_secs(3);
const START_LIMIT: Duration = Duration::from_secs(25);

/// Bench mode ends when this hasn't been touched for a while, relative to the home folder.
const LEASE: &str = ".lodestar/bench-lease";
/// Well inside the 20 s that the camera waits.
const RENEW: Duration = Duration::from_secs(4);

/// `alive`: the page Lodestar started is still running. The process id alone could belong
/// to something else after a reboot. Before 0.5 the page was a Python program.
const ALIVE: &str = "cd \"$HOME/.lodestar\" || exit 1; \
     alive() { p=$(cat page.pid 2>/dev/null) && [ -n \"$p\" ] && \
     tr '\\0' ' ' 2>/dev/null < \"/proc/$p/cmdline\" | grep -qE 'lodestone serve|lodestone\\.web'; }; ";

/// What the page says about the pipeline it runs.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct Pipeline {
    #[serde(default)]
    running: bool,
    #[serde(default)]
    pub(crate) bench: bool,
    /// Why bench mode ended by itself.
    #[serde(default)]
    pub(crate) bench_ended: Option<String>,
    pid: Option<u32>,
    #[serde(default)]
    log: Vec<String>,
    error: Option<String>,
}

impl Pipeline {
    /// The last thing the pipeline said, if it has quit since it was last started.
    fn quit(&self) -> Option<&str> {
        let from = self
            .log
            .iter()
            .rposition(|l| l.starts_with("--- starting"))?;
        let since = &self.log[from + 1..];
        let end = since
            .iter()
            .position(|l| l.starts_with("--- pipeline exited"))?;
        let said = since[..end].iter().rev().find(|l| !l.trim().is_empty());
        let said = said.map_or("it gave no reason", |l| l.trim());
        Some(if said.contains("(os error 16)") {
            "another program is using the camera."
        } else {
            said
        })
    }
}

const STOP: &str = r#"{"action":"stop"}"#;

/// The pipeline's state, after sending the page an order if there is one.
async fn ask(ssh: &Session, order: Option<&str>) -> Result<Pipeline> {
    let post = order.map_or(String::new(), |o| {
        format!("-H 'Content-Type: application/json' -d '{o}' ")
    });
    let command = format!("curl -s -m 12 {post}http://127.0.0.1:{PAGE_PORT}/api/pipeline");
    let out = ssh.run(&command, b"", SHORT).await?;
    let out = out.ok("Asking the camera's page")?;
    let answer: Pipeline = serde_json::from_str(&out)
        .map_err(|_| "The camera's page gave an answer Lodestar can't read.".to_string())?;
    match answer.error {
        Some(e) => Err(format!("The camera's page refused: {e}.")),
        None => Ok(answer),
    }
}

/// Tells the camera that Lodestar is still here, until bench mode ends. The camera leaves bench
/// mode by itself when this stops.
pub async fn hold_bench(store: &Store, device: &Device) {
    let command = format!(
        "touch \"$HOME/{LEASE}\"; curl -s -m 3 http://127.0.0.1:{PAGE_PORT}/api/pipeline || true"
    );
    let limit = Duration::from_secs(6);
    let mut heard = Instant::now();
    // Gives up on a device that has gone; an install in between can take a while.
    while heard.elapsed() < Duration::from_secs(180) {
        if let Ok(ssh) = device.connect(store).await {
            while let Ok(out) = ssh.run(&command, b"", limit).await {
                match serde_json::from_str::<Pipeline>(&out.stdout) {
                    Ok(p) if !p.bench => return ssh.close().await,
                    Ok(_) => heard = Instant::now(),
                    Err(_) if heard.elapsed() >= Duration::from_secs(180) => break,
                    Err(_) => {}
                }
                tokio::time::sleep(RENEW).await;
            }
            ssh.close().await;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Starts the page if needed, then the pipeline, and waits to see that it stays up.
/// Bench mode is for a loose tag, never for a robot: it only lasts while something runs
/// [`hold_bench`], and not in a match.
pub async fn start(store: &Store, device: &Device, bench: bool) -> Result<()> {
    let ssh = device.connect(store).await?;
    let result = start_on(&ssh, bench).await;
    ssh.close().await;
    result
}

pub(crate) async fn start_on(ssh: &Session, bench: bool) -> Result<()> {
    let flag = if bench { " --bench" } else { "" };
    let launch = format!(
        "{ALIVE} touch \"$HOME/{LEASE}\"; if alive; then echo up; exit; fi; \
         if curl -s -m 3 -o /dev/null http://127.0.0.1:{PAGE_PORT}/; then \
         echo 'port {PAGE_PORT} is in use by something Lodestar did not start' >&2; exit 1; fi; \
         setsid nohup \"$HOME/{PROGRAM}\" serve --bench-lease \"$HOME/{LEASE}\"{flag} \
         > page.log 2>&1 < /dev/null & echo $! > page.pid"
    );
    let out = ssh.run(&launch, b"", SHORT).await?;
    let mut asked = out.ok("Starting the camera's page")?.trim() != "up";
    let begun = Instant::now();
    let mut steady: Option<(u32, Instant)> = None;
    let mut trouble = String::from("it never started");
    while begun.elapsed() < START_LIMIT {
        // A page that was already up may have been told to stop; a new one starts by itself.
        let answer = if asked {
            ask(ssh, None).await
        } else {
            let order = format!(r#"{{"action":"start","bench":{bench}}}"#);
            let first = ask(ssh, Some(&order)).await?;
            asked = true;
            Ok(first)
        };
        match answer {
            Ok(p) => {
                if let Some(why) = p.quit() {
                    let why = format!("Lodestone quit right after starting: {why}");
                    let _ = ask(ssh, Some(STOP)).await;
                    return Err(why);
                }
                steady = match (p.running, p.pid, steady) {
                    (true, Some(pid), Some((was, since))) if was == pid => Some((was, since)),
                    (true, Some(pid), _) => Some((pid, Instant::now())),
                    _ => None,
                };
                if steady.is_some_and(|(_, since)| since.elapsed() >= SETTLED) {
                    return Ok(());
                }
            }
            Err(e) => {
                // The page takes a moment to come up; one that died won't.
                trouble = e;
                let check = format!("{ALIVE} alive || {{ tail -n 1 page.log >&2; exit 1; }}");
                ssh.run(&check, b"", SHORT)
                    .await?
                    .ok("Starting the camera's page")?;
            }
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    Err(format!("Lodestone didn't start: {trouble}"))
}

/// Stops the pipeline, and leaves the page up.
pub async fn stop(store: &Store, device: &Device) -> Result<()> {
    let ssh = device.connect(store).await?;
    let result = async {
        let up = ssh.run(&format!("{ALIVE} alive"), b"", SHORT).await?;
        if up.code != Some(0) {
            return Err(
                "Lodestar didn't start this Lodestone, so stop it where it was started.".into(),
            );
        }
        ask(&ssh, Some(STOP)).await.map(|_| ())
    }
    .await;
    ssh.close().await;
    result
}

/// Ends the page, which stops the pipeline first. If the pipeline was running, says whether
/// it was in bench mode.
pub(crate) async fn shut_down(ssh: &Session) -> Result<Option<bool>> {
    let up = ssh.run(&format!("{ALIVE} alive"), b"", SHORT).await?;
    if up.code != Some(0) {
        return Ok(None);
    }
    let was = ask(ssh, None).await.ok().filter(|p| p.running);
    let end = format!(
        "{ALIVE} alive && kill \"$p\"; n=0; while alive; do n=$((n+1)); \
         [ $n -lt 40 ] || {{ echo 'the camera page would not stop' >&2; exit 1; }}; sleep 0.25; done"
    );
    ssh.run(&end, b"", SHORT)
        .await?
        .ok("Stopping the camera's page")?;
    Ok(was.map(|p| p.bench))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(lines: &[&str]) -> Pipeline {
        Pipeline {
            log: lines.iter().map(|l| l.to_string()).collect(),
            ..Pipeline::default()
        }
    }

    #[test]
    fn why_it_quit() {
        let p = log(&[
            "--- starting: x",
            "no camera",
            "",
            "--- pipeline exited with code 1",
        ]);
        assert_eq!(p.quit(), Some("no camera"));
        let p = log(&["--- starting: x", "--- pipeline exited with code 1"]);
        assert_eq!(p.quit(), Some("it gave no reason"));
        let p = log(&[
            "--- starting: x",
            "lodestone: Device or resource busy (os error 16)",
            "--- pipeline exited with code 1",
        ]);
        assert_eq!(p.quit(), Some("another program is using the camera."));
        // An earlier run's exit doesn't count against this one.
        let p = log(&[
            "--- starting: x",
            "old",
            "--- pipeline exited with code 1",
            "--- starting: x",
            "fine",
        ]);
        assert_eq!(p.quit(), None);
        assert_eq!(log(&[]).quit(), None);
    }
}
