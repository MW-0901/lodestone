//! The Lodestar window. Everything it does to devices is in `lodestar-core`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use lodestar_core::{
    Result, bench, config, control, device, discover, flash,
    playback::{self, Playback},
    repo, saved,
    store::Store,
};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use tauri::{AppHandle, Manager, State};

#[derive(Serialize)]
struct Listed {
    name: String,
    host: String,
    /// The camera's own name, if it has one.
    camera: Option<String>,
    page_url: String,
}

/// Where something that's shipped next to the app is.
fn shipped_path(app: &AppHandle, name: &str, instead: &str) -> Result<PathBuf> {
    if let Some(p) = std::env::var_os(instead) {
        return Ok(p.into());
    }
    match std::env::current_exe().map(|p| p.with_file_name(name)) {
        Ok(p) if p.exists() => Ok(p),
        _ => {
            let dir = app.path().resource_dir().map_err(|e| e.to_string())?;
            Ok(dir.join(name))
        }
    }
}

/// A file for devices, shipped next to the app.
fn shipped(app: &AppHandle, name: &str, instead: &str) -> Result<Vec<u8>> {
    let path = shipped_path(app, name, instead)?;
    std::fs::read(&path).map_err(|e| {
        let path = path.display();
        format!("This copy of Lodestar is missing a file it installs ({path}: {e}).")
    })
}

/// What this Lodestar installs. Read once: it's several MB.
#[derive(Default)]
struct Shipped(OnceLock<Result<device::Package>>);

impl Shipped {
    fn package(&self, app: &AppHandle) -> Result<&device::Package> {
        let read = || {
            let program = shipped(app, "lodestone-aarch64", "LODESTAR_DEVICE_PROGRAM")?;
            Ok(device::Package::new(program))
        };
        self.0.get_or_init(read).as_ref().map_err(Clone::clone)
    }
}

#[derive(Serialize)]
struct Status {
    #[serde(flatten)]
    device: device::Status,
    /// It has exactly what this Lodestar would install.
    current: bool,
}

#[tauri::command]
fn devices(store: State<Store>) -> Result<Vec<Listed>> {
    let all = store.devices()?.into_iter();
    Ok(all
        .map(|d| Listed {
            page_url: d.page_url(),
            name: d.name,
            camera: d.camera,
            host: d.host,
        })
        .collect())
}

#[tauri::command]
async fn status(
    app: AppHandle,
    store: State<'_, Store>,
    shipped: State<'_, Shipped>,
    name: String,
) -> Result<Status> {
    let device = store.device(&name)?.status(&store).await?;
    let ours = shipped.package(&app).ok().map(|p| &p.id);
    let current = ours.is_some() && device.package.as_ref() == ours;
    Ok(Status { device, current })
}

#[tauri::command]
async fn add_device(store: State<'_, Store>, device: device::NewDevice) -> Result<String> {
    Ok(device::add(&store, device).await?.name)
}

#[tauri::command]
fn remove_device(store: State<Store>, name: String) -> Result<()> {
    store.remove_device(&name)
}

#[tauri::command]
async fn install(
    app: AppHandle,
    store: State<'_, Store>,
    shipped: State<'_, Shipped>,
    name: String,
) -> Result<String> {
    device::install(&store, &store.device(&name)?, shipped.package(&app)?).await
}

#[tauri::command]
async fn start(app: AppHandle, store: State<'_, Store>, name: String, bench: bool) -> Result<()> {
    let device = store.device(&name)?;
    control::start(&store, &device, bench).await?;
    if bench {
        // Until it ends, or this app does.
        tauri::async_runtime::spawn(async move {
            control::hold_bench(&app.state::<Store>(), &device).await;
        });
    }
    Ok(())
}

#[tauri::command]
async fn stop(store: State<'_, Store>, name: String) -> Result<()> {
    control::stop(&store, &store.device(&name)?).await
}

#[tauri::command]
async fn run_test(store: State<'_, Store>, name: String, test: String) -> Result<bench::Run> {
    bench::run(&store, &store.device(&name)?, &test).await
}

#[tauri::command]
fn runs(store: State<Store>) -> Result<Vec<bench::Run>> {
    store.runs()
}

/// Machines on the network that could be added. Keeps searching until `stop_looking`.
#[tauri::command(async)]
fn nearby(store: State<Store>, finder: State<discover::Finder>) -> Result<discover::Nearby> {
    finder.nearby(&store.devices()?)
}

#[tauri::command(async)]
fn stop_looking(finder: State<discover::Finder>) {
    finder.stop();
}

// ---- the repository of settings. Git runs as a program and can take a while, so nothing here
// may hold up the window: commands that aren't `async fn` say `(async)`.

/// `~/robot` and `~` as people type them.
fn typed_path(app: &AppHandle, path: &str) -> Result<std::path::PathBuf> {
    let path = path.trim();
    let home = || app.path().home_dir().map_err(|e| e.to_string());
    match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            Ok(home()?.join(rest.trim_start_matches(['/', '\\'])))
        }
        _ if path.is_empty() => Err("Say which folder it's in.".into()),
        _ => Ok(path.into()),
    }
}

#[tauri::command]
async fn config_overview(store: State<'_, Store>) -> Result<config::Overview> {
    config::overview(&store).await
}

#[tauri::command(async)]
fn pick_repository(app: AppHandle, store: State<Store>, folder: String) -> Result<()> {
    config::link(&store, &typed_path(&app, &folder)?)
}

#[tauri::command(async)]
fn clone_repository(
    app: AppHandle,
    store: State<Store>,
    url: String,
    folder: String,
) -> Result<()> {
    config::clone(&store, url.trim(), &typed_path(&app, &folder)?)
}

#[tauri::command]
fn forget_repository(store: State<Store>) -> Result<()> {
    store.set_repository(None)
}

#[tauri::command(async)]
fn fetch_repository(store: State<Store>) -> Result<bool> {
    config::fetch(&store)
}

#[tauri::command(async)]
fn push_branch(store: State<Store>, branch: String) -> Result<repo::Pushed> {
    config::push(&store, &branch)
}

#[tauri::command]
async fn sync_camera(store: State<'_, Store>, order: config::Order) -> Result<()> {
    config::sync(&store, &order).await.map(|_| ())
}

#[tauri::command]
async fn save_config(store: State<'_, Store>, save: config::Save) -> Result<String> {
    config::save(&store, &save).await
}

#[tauri::command(async)]
fn own_values(
    store: State<Store>,
    camera: String,
    keys: Vec<String>,
) -> Result<Vec<config::OwnValue>> {
    config::own_values(&store, &camera, &keys)
}

#[tauri::command]
async fn use_branch(
    store: State<'_, Store>,
    device: String,
    branch: String,
    expect: config::Values,
) -> Result<()> {
    config::use_branch(&store, &device, &branch, &expect)
        .await
        .map(|_| ())
}

#[tauri::command]
async fn start_branch(store: State<'_, Store>, device: String, branch: String) -> Result<()> {
    config::start_branch(&store, &device, &branch).await
}

/// Where people look for what they've saved.
fn downloads(app: &AppHandle) -> Result<PathBuf> {
    let path = app.path();
    let folder = path.download_dir().or_else(|_| path.home_dir());
    folder.map_err(|e| e.to_string())
}

#[tauri::command]
async fn logs(store: State<'_, Store>, name: String) -> Result<Vec<saved::Log>> {
    saved::logs(&store, &store.device(&name)?).await
}

#[tauri::command]
async fn save_logs(app: AppHandle, store: State<'_, Store>, name: String) -> Result<PathBuf> {
    let device = store.device(&name)?;
    let logs = saved::logs(&store, &device).await?;
    saved::save_logs(&downloads(&app)?, &device, &logs)
}

#[tauri::command]
async fn recordings(store: State<'_, Store>, name: String) -> Result<Vec<saved::Recording>> {
    saved::recordings(&store, &store.device(&name)?).await
}

#[tauri::command]
async fn download_recording(
    app: AppHandle,
    store: State<'_, Store>,
    progress: State<'_, saved::Download>,
    name: String,
    id: String,
) -> Result<PathBuf> {
    let device = store.device(&name)?;
    saved::download(&store, &device, &id, &downloads(&app)?, &progress).await
}

/// The recording that's being looked through.
#[derive(Default)]
struct Opened(Mutex<Option<Arc<Playback>>>);

impl Opened {
    fn get(&self) -> Result<Arc<Playback>> {
        let opened = self.0.lock().unwrap_or_else(|e| e.into_inner());
        opened.clone().ok_or("No recording is open.".into())
    }

    fn set(&self, to: Option<Playback>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = to.map(Arc::new);
    }
}

#[tauri::command]
async fn open_recording(
    app: AppHandle,
    store: State<'_, Store>,
    progress: State<'_, saved::Download>,
    opened: State<'_, Opened>,
    name: String,
    id: String,
) -> Result<playback::Overview> {
    opened.set(None); // a long one takes a lot of memory
    let device = store.device(&name)?;
    let folder = app.path().app_cache_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&folder).map_err(|e| format!("Can't use {}: {e}", folder.display()))?;
    let (recording, layout) = saved::open(&store, &device, &id, &folder, &progress).await?;
    let overview = recording.overview(layout.as_deref());
    opened.set(Some(recording));
    Ok(overview)
}

#[tauri::command]
fn close_recording(opened: State<Opened>) {
    opened.set(None);
}

#[tauri::command(async)]
fn recording_part(
    opened: State<Opened>,
    from: f64,
    to: f64,
    slices: usize,
) -> Result<playback::Part> {
    Ok(opened.get()?.part(from, to, slices))
}

#[tauri::command(async)]
fn recording_now(opened: State<Opened>, t: f64, step: i32) -> Result<playback::Now> {
    Ok(opened.get()?.now(t, step))
}

#[tauri::command]
async fn recording_picture(
    store: State<'_, Store>,
    name: String,
    id: String,
    file: String,
) -> Result<tauri::ipc::Response> {
    let picture = saved::picture(&store, &store.device(&name)?, &id, &file).await?;
    Ok(tauri::ipc::Response::new(picture))
}

#[tauri::command]
fn downloaded(progress: State<saved::Download>) -> u64 {
    progress.bytes()
}

#[tauri::command]
fn stop_download(progress: State<saved::Download>) {
    progress.stop();
}

/// What's happening on the **Flash a Luma** page.
#[derive(Default)]
struct Flashing {
    progress: flash::Progress,
    busy: Mutex<()>,
}

#[derive(Serialize)]
struct FlashStatus {
    step: flash::Step,
    done: u64,
    total: u64,
    #[serde(flatten)]
    found: flash::Drives,
}

#[tauri::command(async)]
fn flash_status(flashing: State<Flashing>) -> FlashStatus {
    let (step, done, total) = flashing.progress.now();
    FlashStatus {
        step,
        done,
        total,
        found: flash::drives(),
    }
}

/// Erases the drive, or the Luma that's waiting if there's none. `file` is an image to use instead of this version's from GitHub.
#[tauri::command(async)]
fn flash_drive(
    app: AppHandle,
    store: State<Store>,
    flashing: State<Flashing>,
    drive: Option<flash::Drive>,
    file: Option<String>,
) -> Result<()> {
    let Ok(_busy) = flashing.busy.try_lock() else {
        return Err("Lodestar is already writing to a drive.".into());
    };
    let file = file.map(|f| typed_path(&app, &f)).transpose()?;
    let rpiboot;
    let target = match &drive {
        Some(d) => flash::Target::Drive(d),
        None => {
            rpiboot = shipped_path(&app, "rpiboot", "LODESTAR_RPIBOOT")?;
            if !rpiboot.join("storage").exists() {
                let path = rpiboot.display();
                return Err(format!(
                    "This copy of Lodestar is missing rpiboot ({path})."
                ));
            }
            flash::Target::Luma(&rpiboot)
        }
    };
    flash::flash(
        &store.images(),
        file.as_deref(),
        &target,
        &flashing.progress,
        flash::open,
    )
}

#[tauri::command]
fn stop_flashing(flashing: State<Flashing>) {
    flashing.progress.stop();
}

#[tauri::command]
fn about() -> (&'static str, &'static str) {
    (env!("CARGO_PKG_VERSION"), include_str!("../licenses.txt"))
}

#[tauri::command(async)]
fn add_missing(store: State<Store>, branch: String) -> Result<String> {
    config::add_missing(&store, &branch)
}

#[tauri::command]
async fn create_config(
    store: State<'_, Store>,
    branch: String,
    devices: Vec<String>,
) -> Result<String> {
    config::create(&store, &branch, &devices).await
}

fn main() {
    #[cfg(windows)]
    flash::help();
    tauri::Builder::default()
        .manage(discover::Finder::default())
        .manage(Shipped::default())
        .manage(Flashing::default())
        .manage(saved::Download::default())
        .manage(Opened::default())
        .setup(|app| {
            let dir = match std::env::var_os("LODESTAR_DATA") {
                Some(d) => d.into(),
                None => app.path().app_data_dir()?,
            };
            app.manage(Store::open(dir)?);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            devices,
            status,
            add_device,
            remove_device,
            install,
            start,
            stop,
            run_test,
            runs,
            nearby,
            stop_looking,
            config_overview,
            pick_repository,
            clone_repository,
            forget_repository,
            fetch_repository,
            push_branch,
            sync_camera,
            save_config,
            own_values,
            use_branch,
            start_branch,
            add_missing,
            create_config,
            flash_status,
            flash_drive,
            stop_flashing,
            logs,
            save_logs,
            recordings,
            download_recording,
            open_recording,
            close_recording,
            recording_part,
            recording_now,
            recording_picture,
            downloaded,
            stop_download,
            about
        ])
        .run(tauri::generate_context!())
        .expect("Lodestar couldn't start");
}
