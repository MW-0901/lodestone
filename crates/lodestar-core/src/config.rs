//! Keeps cameras and the repository of their settings the same: `docs/config-sync.md`.
//!
//! Nothing here changes a camera unless a person asked for exactly that: every order carries
//! what they were shown, and it's refused if that isn't how things are any more.
use crate::Result;
use crate::device::{Device, PAGE_PORT};
use crate::repo::{Main, Pushed, Repo};
use crate::store::Store;
pub use lodestone_common::config_folder::Values;
use lodestone_common::config_folder::{
    ConfigFolder, Existing, LAYOUT_FILE, Problem, check_camera_name,
};
use lodestone_common::sync::{Comparison, MAIN, Report, State, compare};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, SystemTime};

const SHORT: Duration = Duration::from_secs(10);
/// The camera waits up to 15 s for Lodestone to run again, twice if it goes back.
const SYNC_LIMIT: Duration = Duration::from_secs(60);

/// The repository as it is on this computer.
#[derive(Debug, Serialize)]
pub struct Source {
    pub name: String,
    pub path: String,
    /// None if it can't be used, and then `error` says why.
    pub main: Option<Main>,
    pub error: Option<String>,
    /// Mistakes in the folder. Nothing is synced while there are any.
    pub problems: Vec<Problem>,
    /// Settings the folder should have but doesn't.
    pub missing: Vec<Problem>,
    /// There's no `lodestone-config/` on `main` yet.
    pub empty: bool,
    pub cameras: Vec<String>,
}

/// A device, and how it compares with the repository.
#[derive(Debug, Serialize)]
pub struct Camera {
    pub device: String,
    /// Why nothing is known about it now.
    pub error: Option<String>,
    pub report: Option<Report>,
    pub comparison: Option<Comparison>,
    /// Something about its lens that a person should know.
    pub lens: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Overview {
    pub source: Option<Source>,
    pub cameras: Vec<Camera>,
    /// Cameras that were on a branch and aren't connected now, and had something `main` doesn't.
    pub gone: Vec<Gone>,
}

/// A camera that Lodestar only has a copy of.
#[derive(Debug, Serialize)]
pub struct Gone {
    /// Unix time in ms.
    pub when: u64,
    pub report: Report,
    pub comparison: Comparison,
}

/// One camera to sync, as it was shown.
#[derive(Debug, Deserialize)]
pub struct Order {
    pub device: String,
    /// The commit of `main` that was compared with.
    pub commit: String,
    /// The settings the camera had.
    pub expect: Values,
    /// The person chose to replace settings from a commit this computer doesn't have.
    #[serde(default)]
    pub anyway: bool,
}

/// What a camera on a branch had when Lodestar last saw it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Copy {
    /// Unix time in ms.
    pub when: u64,
    pub report: Report,
    /// Text of its field layout, if that's an imported one.
    pub layout: Option<String>,
}

impl Copy {
    pub fn same(&self, other: &Self) -> bool {
        let of = |c: &Self| (c.report.branch.clone(), c.report.values.clone());
        of(self) == of(other) && self.layout == other.layout
    }
}

/// The repository with its folder, both checked.
struct Opened {
    repo: Repo,
    main: Main,
    folder: ConfigFolder,
}

fn open(store: &Store) -> Result<Opened> {
    let path = store.repository()?.ok_or("Pick a repository first.")?;
    let repo = Repo::open(&path)?;
    let main = repo.main()?;
    let folder = folder_at(&repo, &main.commit)?;
    Ok(Opened { repo, main, folder })
}

fn folder_at(repo: &Repo, commit: &str) -> Result<ConfigFolder> {
    ConfigFolder::parse(&repo.files(commit)?).map_err(|problems| {
        let first = problems.first().map(Problem::to_string).unwrap_or_default();
        match problems.len() {
            0 | 1 => format!("There's a mistake in lodestone-config: {first}"),
            n => format!("There are {n} mistakes in lodestone-config. The first: {first}"),
        }
    })
}

/// Reads `main`, and says what's wrong instead of failing.
fn read(path: &Path) -> (Source, Option<Opened>) {
    let name = path.file_name().unwrap_or_default();
    let mut source = Source {
        name: name.to_string_lossy().into_owned(),
        path: path.to_string_lossy().into_owned(),
        main: None,
        error: None,
        problems: Vec::new(),
        missing: Vec::new(),
        empty: false,
        cameras: Vec::new(),
    };
    let found = Repo::open(path).and_then(|repo| {
        let main = repo.main()?;
        let files = repo.files(&main.commit)?;
        Ok((repo, main, files))
    });
    let (repo, main, files) = match found {
        Ok(found) => found,
        Err(e) => {
            source.error = Some(e);
            return (source, None);
        }
    };
    source.name = repo.name.clone();
    source.main = Some(main.clone());
    if files.is_empty() {
        source.empty = true;
        return (source, None);
    }
    match ConfigFolder::parse(&files) {
        Err(problems) => {
            source.problems = problems;
            (source, None)
        }
        Ok(folder) => {
            source.missing = folder.missing();
            source.cameras = folder.cameras.keys().cloned().collect();
            (source, Some(Opened { repo, main, folder }))
        }
    }
}

/// Sends the camera's page a request, and gives its answer.
async fn ask(
    store: &Store,
    device: &Device,
    path: &str,
    body: Option<&Value>,
    limit: Duration,
) -> Result<Value> {
    let post = "-H 'Content-Type: application/json' --data-binary @- ";
    let command = format!(
        "curl -s -m {} -w '\\n%{{http_code}}' {}http://127.0.0.1:{PAGE_PORT}{path}",
        limit.as_secs().saturating_sub(2),
        body.map_or("", |_| post)
    );
    let input = body.map_or(Vec::new(), |b| b.to_string().into_bytes());
    let ssh = device.connect(store).await?;
    let out = ssh.run(&command, &input, limit).await;
    ssh.close().await;
    let out = out?;
    if out.code == Some(7) {
        return Err("The camera's page is off. Start Lodestone to turn it on.".into());
    }
    let out = out.ok("Asking the camera's page")?;
    let (answer, code) = out.rsplit_once('\n').unwrap_or_default();
    if code == "404" {
        return Err("Its Lodestone is too old for this. Update it first.".into());
    }
    let answer: Value = serde_json::from_str(answer)
        .map_err(|_| "The camera's page gave an answer Lodestar can't read.".to_string())?;
    if code == "200" {
        return Ok(answer);
    }
    if answer["unknown"].as_array().is_some_and(|u| !u.is_empty()) {
        return Err("Its Lodestone is too old for some of the settings. Update it first.".into());
    }
    let errors = answer["errors"].as_object();
    let first = errors.and_then(|e| e.iter().next());
    let why = match (first, answer["error"].as_str()) {
        (Some((key, why)), _) => format!("{key}: {}", why.as_str().unwrap_or_default()),
        (None, Some(why)) => why.to_string(),
        (None, None) => format!("it answered {code}"),
    };
    Err(format!("The camera refused: {why}."))
}

pub async fn report(store: &Store, device: &Device) -> Result<Report> {
    let answer = ask(store, device, "/api/sync", None, SHORT).await?;
    let mut report: Report = serde_json::from_value(answer)
        .map_err(|e| format!("The camera's page gave an answer Lodestar can't read ({e})."))?;
    report.upgrade();
    Ok(report)
}

/// Whether the camera can take today's settings.
fn check_version(report: &Report) -> Result<()> {
    match report.old {
        true => Err(format!(
            "{} has Lodestone {}, which measures the camera mount differently. Update it first.",
            report.name, report.version
        )),
        false => Ok(()),
    }
}

fn lens_note(folder: &ConfigFolder, report: &Report) -> Option<String> {
    let camera = folder.cameras.get(&report.name)?;
    let calibrated = report.values.get("intrinsics_calibrated") == Some(&Value::Bool(true));
    match &camera.lens {
        Some(lens) if lens.measured_on != report.hardware => Some(
            "The lens calibration in the repository was measured on other hardware, so this \
             camera keeps its own."
                .into(),
        ),
        None if calibrated => Some("Its lens calibration isn't in the repository.".into()),
        _ => None,
    }
}

fn compared(opened: &Opened, report: &Report) -> Result<Comparison> {
    let main = opened.folder.values_for(&report.name, &report.hardware);
    let known = match &report.link {
        Some(link) => opened.repo.has(&link.commit)?,
        None => true,
    };
    Ok(compare(&opened.repo.id, main.as_ref(), report, known))
}

/// Every device and the repository, for the pop-up and the lists.
pub async fn overview(store: &Store) -> Result<Overview> {
    let path = store.repository()?;
    let (source, opened) = match &path {
        Some(path) => {
            let (source, opened) = read(path);
            (Some(source), opened)
        }
        None => (None, None),
    };
    let mut cameras = Vec::new();
    for device in store.devices()? {
        cameras.push(async move { (report(store, &device).await, device.name) });
    }
    // At the same time: one that's gone takes seconds to find out
    let answers = join_all(cameras).await;
    let mut cameras = Vec::new();
    for (answer, device) in answers {
        let mut camera = Camera {
            device,
            error: None,
            report: None,
            comparison: None,
            lens: None,
        };
        match answer {
            Err(e) => camera.error = Some(e),
            Ok(report) => {
                if let Some(opened) = &opened {
                    camera.comparison = Some(compared(opened, &report)?);
                    camera.lens = lens_note(&opened.folder, &report);
                }
                if report.link.is_some() && report.branch != MAIN {
                    keep(store, &camera.device, &report).await?;
                }
                camera.report = Some(report);
            }
        }
        cameras.push(camera);
    }
    let mut gone = Vec::new();
    if let Some(opened) = &opened {
        let here = |name: &str| {
            let mut reports = cameras.iter().filter_map(|c| c.report.as_ref());
            reports.any(|r| r.name == name)
        };
        for copy in store.copies()? {
            let comparison = compared(opened, &copy.report)?;
            if !here(&copy.report.name) && comparison.state == State::OnBranch {
                gone.push(Gone {
                    when: copy.when,
                    report: copy.report,
                    comparison,
                });
            }
        }
    }
    Ok(Overview {
        source,
        cameras,
        gone,
    })
}

/// Keeps a copy of a camera on a branch, unless it's the one there is.
async fn keep(store: &Store, device: &str, report: &Report) -> Result<()> {
    if check_camera_name(&report.name).is_err() {
        return Ok(()); // it can't be in a repository either
    }
    let had = store.copy(&report.name)?;
    let unchanged =
        |c: &Copy| (&c.report.branch, &c.report.values) == (&report.branch, &report.values);
    if had.is_some_and(|c| unchanged(&c)) {
        return Ok(());
    }
    let copy = copy_of(store, &store.device(device)?, report.clone()).await?;
    store.keep_copy(&copy)
}

/// A camera's settings with the field layout they need.
async fn copy_of(store: &Store, device: &Device, report: Report) -> Result<Copy> {
    let imported = report.values.get(LAYOUT_FILE).is_some_and(|p| !p.is_null());
    let layout = match imported {
        true => ask(store, device, "/api/sync/layout", None, SHORT).await?["text"].take(),
        false => Value::Null,
    };
    let when = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    Ok(Copy {
        when: when.map_or(0, |d| d.as_millis() as u64),
        report,
        layout: layout.as_str().map(Into::into),
    })
}

/// Waits for all of them, without needing another library for it.
async fn join_all<T>(all: Vec<impl Future<Output = T>>) -> Vec<T> {
    let mut all: Vec<_> = all.into_iter().map(|f| (Box::pin(f), None)).collect();
    std::future::poll_fn(|cx| {
        let mut waiting = false;
        for (future, done) in &mut all {
            if done.is_none() {
                match future.as_mut().poll(cx) {
                    std::task::Poll::Ready(value) => *done = Some(value),
                    std::task::Poll::Pending => waiting = true,
                }
            }
        }
        match waiting {
            true => std::task::Poll::Pending,
            false => std::task::Poll::Ready(()),
        }
    })
    .await;
    all.into_iter().filter_map(|(_, done)| done).collect()
}

/// Sends a camera what a commit says, and puts it on that branch.
async fn send(
    store: &Store,
    device: &Device,
    opened: &Opened,
    (branch, commit): (&str, &str),
    expect: &Values,
    values: &Values,
) -> Result<Report> {
    let layout = values.get("field_layout").and_then(Value::as_str);
    let layouts: BTreeMap<_, _> = layout
        .and_then(|name| opened.folder.layouts.get_key_value(name))
        .into_iter()
        .collect();
    let body = json!({
        "expect": expect, "values": values, "layouts": layouts,
        "repository": opened.repo.id, "repository_name": opened.repo.name,
        "branch": branch, "commit": commit,
    });
    let answer = ask(store, device, "/api/sync", Some(&body), SYNC_LIMIT).await?;
    serde_json::from_value(answer["report"].clone())
        .map_err(|e| format!("The camera's page gave an answer Lodestar can't read ({e})."))
}

/// Gives one camera what `main` says.
pub async fn sync(store: &Store, order: &Order) -> Result<Report> {
    let device = store.device(&order.device)?;
    let opened = open(store)?;
    let now = report(store, &device).await?;
    check_version(&now)?;
    let values = opened.folder.values_for(&now.name, &now.hardware);
    let values = values.ok_or_else(|| format!("{} isn't in the repository.", now.name))?;
    if opened.main.commit != order.commit {
        // Only code may have changed
        let shown = folder_at(&opened.repo, &order.commit)?;
        if shown.values_for(&now.name, &now.hardware).as_ref() != Some(&values) {
            return Err("main changed in the meantime. Look at the differences again.".into());
        }
    }
    let state = compared(&opened, &now)?.state;
    if matches!(state, State::Newer | State::OtherRepository) && !order.anyway {
        return Err(
            "Its settings came from a commit this computer doesn't have. Pull first, so that \
             nobody's work is undone."
                .into(),
        );
    }
    let to = (MAIN, opened.main.commit.as_str());
    send(store, &device, &opened, to, &order.expect, &values).await
}

/// What to save from a camera on a branch, and how.
#[derive(Debug, Deserialize)]
pub struct Save {
    /// The camera's name. If it isn't connected, the copy that Lodestar kept is used.
    pub camera: String,
    pub branch: String,
    /// Shared settings to change for all cameras instead of only this one.
    #[serde(default)]
    pub for_all: Vec<String>,
    /// Other cameras' own values to remove, as (camera, setting), so they follow too.
    #[serde(default)]
    pub drop_own: Vec<(String, String)>,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct OwnValue {
    pub camera: String,
    pub key: String,
    pub value: Value,
}

/// The connected camera with this name, if there is one.
async fn find(store: &Store, camera: &str) -> Result<Option<(Device, Report)>> {
    let devices = store.devices()?;
    let asked = devices.iter().map(|d| report(store, d)).collect();
    let answers: Vec<_> = join_all(asked).await;
    let mut found = devices
        .into_iter()
        .zip(answers)
        .filter_map(|(d, r)| r.ok().filter(|r| r.name == camera).map(|r| (d, r)));
    let first = found.next();
    match found.next() {
        Some(_) => Err(format!("Two cameras are called {camera}.")),
        None => Ok(first),
    }
}

/// Which other cameras wouldn't follow a change of these settings for all.
pub fn own_values(store: &Store, camera: &str, keys: &[String]) -> Result<Vec<OwnValue>> {
    let own = open(store)?.folder.own_values(keys, camera).into_iter();
    Ok(own
        .map(|(camera, key, value)| OwnValue { camera, key, value })
        .collect())
}

/// Commits what a camera has to a branch of the repository. Returns the commit.
pub async fn save(store: &Store, save: &Save) -> Result<String> {
    let opened = open(store)?;
    let found = find(store, &save.camera).await?;
    let copy = match &found {
        Some((device, report)) => {
            check_version(report)?;
            copy_of(store, device, report.clone()).await?
        }
        None => store.copy(&save.camera)?.ok_or_else(|| {
            format!(
                "{} isn't connected, and Lodestar has no copy of it.",
                save.camera
            )
        })?,
    };
    let commit = commit(&opened, save, &copy)?;
    // From now on, only newer changes on the camera count as unsaved
    if let Some((device, report)) = found.filter(|(_, r)| r.branch == save.branch) {
        let body = json!({
            "values": report.values, "branch": save.branch, "commit": commit,
            "repository": opened.repo.id, "repository_name": opened.repo.name,
        });
        ask(store, &device, "/api/sync/saved", Some(&body), SHORT)
            .await
            .map_err(|e| {
                format!("It's saved to the repository, but the camera doesn't know: {e}")
            })?;
    }
    Ok(commit)
}

fn commit(opened: &Opened, save: &Save, copy: &Copy) -> Result<String> {
    // Go on from what's on the branch already
    let from = opened.repo.branch(&save.branch)?;
    let mut folder = match &from {
        Some(commit) => folder_at(&opened.repo, commit)?,
        None => opened.folder.clone(),
    };
    let r = &copy.report;
    folder
        .take(
            &r.name,
            &r.hardware,
            &r.values,
            &save.for_all,
            copy.layout.as_deref(),
        )
        .map_err(|e| format!("Can't save it: {e}."))?;
    for (camera, key) in &save.drop_own {
        if let Some(camera) = folder.cameras.get_mut(camera) {
            camera.settings.remove(key);
        }
    }
    write(&opened.repo, &save.branch, &folder, &save.message)
}

fn write(repo: &Repo, branch: &str, folder: &ConfigFolder, message: &str) -> Result<String> {
    let files = folder.files();
    // What's written has to be readable again, whatever happened before
    if let Err(problems) = ConfigFolder::parse(&files) {
        let first = problems.first().map(Problem::to_string).unwrap_or_default();
        return Err(format!("Can't save it: {first}."));
    }
    let mut all = files;
    // Someone's own notes in the folder stay
    let parent = match repo.branch(branch)? {
        Some(commit) => commit,
        None => repo.main()?.commit,
    };
    for (name, contents) in repo.files(&parent)? {
        let ours = name.ends_with(".json") || name.starts_with("layouts/");
        if !ours {
            all.entry(name).or_insert(contents);
        }
    }
    repo.commit(branch, &all, message)
}

/// Puts a camera on a branch of the repository: for trying one camera's change on others.
pub async fn use_branch(
    store: &Store,
    device: &str,
    branch: &str,
    expect: &Values,
) -> Result<Report> {
    let device = store.device(device)?;
    let repo = open(store)?;
    let commit = repo.repo.branch(branch)?;
    let commit = commit.ok_or_else(|| format!("There's no branch called {branch}."))?;
    let folder = folder_at(&repo.repo, &commit)?;
    let opened = Opened { folder, ..repo };
    let now = report(store, &device).await?;
    check_version(&now)?;
    let values = opened.folder.values_for(&now.name, &now.hardware);
    let values = values.ok_or_else(|| format!("{} isn't in the repository.", now.name))?;
    send(store, &device, &opened, (branch, &commit), expect, &values).await
}

/// Makes `lodestone-config/` from the cameras that are connected, on a branch.
pub async fn create(store: &Store, branch: &str, devices: &[String]) -> Result<String> {
    let path = store.repository()?.ok_or("Pick a repository first.")?;
    let repo = Repo::open(&path)?;
    if !repo.files(&repo.main()?.commit)?.is_empty() || repo.branch(branch)?.is_some() {
        return Err(format!(
            "{} already has a lodestone-config folder.",
            repo.name
        ));
    }
    let mut cameras = Vec::new();
    for name in devices {
        let device = store.device(name)?;
        let report = report(store, &device).await?;
        let copy = copy_of(store, &device, report).await?;
        cameras.push(Existing {
            name: copy.report.name,
            hardware: copy.report.hardware,
            values: copy.report.values,
            layout: copy.layout,
        });
    }
    let folder = ConfigFolder::from_cameras(&cameras).map_err(|e| format!("Can't: {e}."))?;
    write(&repo, branch, &folder, "Add the settings of all cameras")
}

/// Adds the settings that the repository doesn't have yet, at their defaults, on a branch.
pub fn add_missing(store: &Store, branch: &str) -> Result<String> {
    let Opened {
        repo, mut folder, ..
    } = open(store)?;
    if let Some(commit) = repo.branch(branch)? {
        folder = folder_at(&repo, &commit)?;
    }
    folder.add_missing();
    write(&repo, branch, &folder, "Add new camera settings")
}

/// Starts a branch on the camera itself, from what it has now.
pub async fn start_branch(store: &Store, device: &str, branch: &str) -> Result<()> {
    let device = store.device(device)?;
    let body = json!({"name": branch, "create": true});
    ask(store, &device, "/api/config/branch", Some(&body), SHORT)
        .await
        .map(|_| ())
}

/// Uses the repository that a folder is in.
pub fn link(store: &Store, folder: &Path) -> Result<()> {
    store.set_repository(Some(&Repo::open(folder)?.path))
}

/// Copies a repository to this computer, and uses it.
pub fn clone(store: &Store, url: &str, folder: &Path) -> Result<()> {
    store.set_repository(Some(&Repo::clone(url, folder)?.path))
}

fn repo(store: &Store) -> Result<Repo> {
    Repo::open(&store.repository()?.ok_or("Pick a repository first.")?)
}

pub fn fetch(store: &Store) -> Result<bool> {
    repo(store)?.fetch()
}

pub fn push(store: &Store, branch: &str) -> Result<Pushed> {
    repo(store)?.push(branch)
}
