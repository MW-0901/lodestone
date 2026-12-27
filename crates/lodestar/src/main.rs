//! The Lodestar window. Everything it does to devices is in `lodestar-core`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use lodestar_core::{
    Result, bench, config, control, device, discover, field_model, flash, mounts,
    playback::{self, Playback},
    repo, saved,
    store::{Store, Updates},
    update,
};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;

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
    /// The version this Lodestar comes with.
    ours: &'static str,
    /// Start can install it first.
    installs: bool,
    /// It has a newer version, which stays.
    newer: bool,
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
    let has = device.version.as_deref();
    let newer = has.is_some_and(|v| update::is_newer(v, update::OURS));
    let same = ours.is_some() && device.package.as_ref() == ours;
    let installs = !newer && !same;
    Ok(Status {
        device,
        ours: update::OURS,
        installs,
        newer,
    })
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
struct Opened(Mutex<Option<(Arc<Playback>, Source)>>);

/// Where its pictures are.
#[derive(Clone)]
enum Source {
    Device { name: String, id: String },
    File(PathBuf),
}

impl Opened {
    fn both(&self) -> Result<(Arc<Playback>, Source)> {
        let opened = self.0.lock().unwrap_or_else(|e| e.into_inner());
        opened.clone().ok_or("No recording is open.".into())
    }

    fn get(&self) -> Result<Arc<Playback>> {
        self.both().map(|(recording, _)| recording)
    }

    fn set(&self, recording: Playback, from: Source) {
        let opened = Some((Arc::new(recording), from));
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = opened;
    }

    fn close(&self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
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
    opened.close(); // a long one takes a lot of memory
    let device = store.device(&name)?;
    let folder = app.path().app_cache_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&folder).map_err(|e| format!("Can't use {}: {e}", folder.display()))?;
    let (recording, layout) = saved::open(&store, &device, &id, &folder, &progress).await?;
    let overview = recording.overview(layout.as_deref());
    opened.set(recording, Source::Device { name, id });
    Ok(overview)
}

#[tauri::command(async)]
fn open_recording_file(opened: State<Opened>, path: PathBuf) -> Result<playback::Overview> {
    opened.close();
    let recording = saved::open_file(&path)?;
    let overview = recording.overview(None);
    opened.set(recording, Source::File(path));
    Ok(overview)
}

/// Asks for a recording's file. Nothing if they change their mind.
#[tauri::command(async)]
fn choose_recording_file(app: AppHandle) -> Result<Option<PathBuf>> {
    let mut ask = app.dialog().file().set_title("Open a recording");
    ask = ask.add_filter("Recordings", &["tar"]);
    if let Ok(folder) = downloads(&app) {
        ask = ask.set_directory(folder);
    }
    let chosen = ask.blocking_pick_file();
    let path = chosen.map(|f| f.into_path().map_err(|e| e.to_string()));
    path.transpose()
}

/// The field that the mount chooser shows.
#[derive(Default)]
struct OpenField(Mutex<Option<Arc<field_model::Field>>>);

/// The last search for mounts, to see how it's going.
#[derive(Default)]
struct MountSearch(Mutex<Arc<mounts::Watch>>);

impl OpenField {
    fn get(&self) -> Result<Arc<field_model::Field>> {
        let field = self.0.lock().map_err(|e| e.to_string())?.clone();
        field.ok_or("Choose a field first.".into())
    }
}

#[derive(Serialize)]
struct Fields {
    fields: Vec<field_model::Listed>,
    /// Why there are only the ones on this computer.
    offline: Option<String>,
}

#[tauri::command(async)]
fn fields(store: State<Store>) -> Fields {
    match field_model::list() {
        Ok(fields) => Fields {
            fields,
            offline: None,
        },
        Err(e) => Fields {
            fields: field_model::kept(&store.fields()),
            offline: Some(e),
        },
    }
}

#[tauri::command(async)]
fn choose_field_file(app: AppHandle) -> Result<Option<PathBuf>> {
    let mut ask = app.dialog().file().set_title("Open a field");
    ask = ask.add_filter("AdvantageScope's 3D fields", &["zip"]);
    if let Ok(folder) = downloads(&app) {
        ask = ask.set_directory(folder);
    }
    let chosen = ask.blocking_pick_file();
    let path = chosen.map(|f| f.into_path().map_err(|e| e.to_string()));
    path.transpose()
}

/// Opens a file, or one from the list, which gets downloaded first.
#[tauri::command(async)]
fn open_field(
    store: State<Store>,
    opened: State<OpenField>,
    listed: Option<field_model::Listed>,
    path: Option<PathBuf>,
) -> Result<field_model::Overview> {
    let path = match (path, listed) {
        (Some(path), _) => path,
        (None, Some(listed)) => field_model::get(&store.fields(), &listed)?,
        (None, None) => return Err("Choose a field first.".into()),
    };
    let field = field_model::Field::open(&path)?;
    let overview = field.overview();
    *opened.0.lock().map_err(|e| e.to_string())? = Some(Arc::new(field));
    Ok(overview)
}

#[tauri::command(async)]
fn solve_mounts(
    opened: State<OpenField>,
    search: State<MountSearch>,
    request: mounts::Request,
) -> Result<Vec<mounts::Found>> {
    let watch = Arc::new(mounts::Watch::default());
    *search.0.lock().map_err(|e| e.to_string())? = watch.clone();
    mounts::solve(&*opened.get()?, &request, &watch)
}

#[tauri::command]
fn mounts_progress(search: State<MountSearch>) -> Result<mounts::Progress> {
    Ok(search.0.lock().map_err(|e| e.to_string())?.progress())
}

/// Ends the search with the best mounts until now.
#[tauri::command]
fn stop_mounts(search: State<MountSearch>) -> Result<()> {
    search.0.lock().map_err(|e| e.to_string())?.stop();
    Ok(())
}

/// What the mounts in `fixed` do.
#[tauri::command(async)]
fn score_mounts(opened: State<OpenField>, request: mounts::Request) -> Result<mounts::Plan> {
    mounts::score(&*opened.get()?, &request)
}

#[tauri::command(async)]
fn kept_recordings(app: AppHandle) -> Result<Vec<saved::Kept>> {
    saved::kept(&downloads(&app)?)
}

#[tauri::command]
fn close_recording(opened: State<Opened>) {
    opened.close();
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
    opened: State<'_, Opened>,
    file: String,
) -> Result<tauri::ipc::Response> {
    let picture = match opened.both()?.1 {
        Source::Device { name, id } => {
            saved::picture(&store, &store.device(&name)?, &id, &file).await?
        }
        Source::File(path) => saved::picture_in(&path, &file)?,
    };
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

/// What's happening on the **Flash a camera** page.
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

/// The version Lodestar can update to, if there's a newer one.
#[tauri::command(async)]
fn check_update() -> Result<Option<String>> {
    update::check()
}

/// The newer Lodestar that's downloading, or waiting for this one to close.
#[derive(Default)]
struct Updating {
    progress: flash::Progress,
    ready: Mutex<Option<update::Ready>>,
}

/// Unless that version is ready already.
fn prepare(
    app: &AppHandle,
    updating: &Updating,
    ready: &mut Option<update::Ready>,
    version: &str,
) -> Result<()> {
    if ready.as_ref().is_some_and(|r| r.version == version) {
        return Ok(());
    }
    *ready = None;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let folder = app.path().app_cache_dir().map_err(|e| e.to_string())?;
    let new = update::prepare(&exe, &folder.join("update"), version, &updating.progress)?;
    *ready = Some(new);
    Ok(())
}

/// Gets it ready for when this Lodestar closes.
#[tauri::command(async)]
fn prepare_update(app: AppHandle, updating: State<Updating>, version: String) -> Result<()> {
    let mut ready = updating.ready.lock().unwrap_or_else(|e| e.into_inner());
    prepare(&app, &updating, &mut ready, &version)
}

/// Closes this Lodestar and opens the new one.
#[tauri::command(async)]
fn update_lodestar(
    app: AppHandle,
    flashing: State<Flashing>,
    updating: State<Updating>,
    version: String,
) -> Result<()> {
    let Ok(_busy) = flashing.busy.try_lock() else {
        return Err("Lodestar is writing to a drive. Update when that's done.".into());
    };
    let mut ready = updating.ready.lock().unwrap_or_else(|e| e.into_inner());
    prepare(&app, &updating, &mut ready, &version)?;
    if let Some(new) = ready.take() {
        update::open(&new.swap()?)?;
    }
    app.exit(0);
    Ok(())
}

/// Lodestar is closing: the new one takes its place, for next time.
fn finish_update(app: &AppHandle) {
    let (store, updating) = (app.state::<Store>(), app.state::<Updating>());
    let flashing = app.state::<Flashing>();
    updating.progress.stop();
    let mut updates = store.updates();
    let Ok(_busy) = flashing.busy.try_lock() else {
        return;
    };
    let new = updating
        .ready
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(new) = new.filter(|_| updates.automatic)
        && let Err(e) = new.swap()
    {
        updates.failed = Some(e);
        let _ = store.set_updates(&updates);
    }
}

/// Whether it updates by itself, and what went wrong last time. That's only told once.
#[tauri::command]
fn updates(store: State<Store>) -> Result<Updates> {
    let now = store.updates();
    if now.failed.is_some() {
        store.set_updates(&Updates {
            automatic: now.automatic,
            failed: None,
        })?;
    }
    Ok(now)
}

#[tauri::command]
fn set_automatic_updates(store: State<Store>, automatic: bool) -> Result<()> {
    store.set_updates(&Updates {
        automatic,
        failed: None,
    })
}

/// How many bytes of how many it has.
#[tauri::command]
fn update_progress(updating: State<Updating>) -> (u64, u64) {
    let (_, done, total) = updating.progress.now();
    (done, total)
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
        .plugin(tauri_plugin_dialog::init())
        .manage(OpenField::default())
        .manage(MountSearch::default())
        .manage(discover::Finder::default())
        .manage(Shipped::default())
        .manage(Flashing::default())
        .manage(saved::Download::default())
        .manage(Opened::default())
        .manage(Updating::default())
        .setup(|app| {
            if let Ok(exe) = std::env::current_exe() {
                update::clean(&exe);
            }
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
            open_recording_file,
            choose_recording_file,
            fields,
            choose_field_file,
            open_field,
            solve_mounts,
            mounts_progress,
            stop_mounts,
            score_mounts,
            kept_recordings,
            close_recording,
            recording_part,
            recording_now,
            recording_picture,
            downloaded,
            stop_download,
            check_update,
            prepare_update,
            update_lodestar,
            updates,
            set_automatic_updates,
            update_progress,
            about
        ])
        .build(tauri::generate_context!())
        .expect("Lodestar couldn't start")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                finish_update(app);
            }
        });
}
