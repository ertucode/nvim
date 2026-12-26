use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune::{AppHandle, El, ScrollSpec, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, Checkbox, ControlSize, Progress, SegmentedControl, Spinner};
use rune_theme_opencode::icons;

use crate::{AppState, run, ui};

const DEFAULT_PATH: &str = "/sdcard";
const PHOTO_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "bmp", "tif", "tiff", "avif", "dng",
];
const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "avi", "webm", "3gp", "3g2", "mts", "m2ts", "wmv", "flv", "mpg",
    "mpeg", "ts", "vob", "ogv",
];
const MEDIA_EXTENSIONS: &[&str] = &[
    // Photos
    "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "bmp", "tif", "tiff", "avif", "dng",
    // Videos
    "mp4", "m4v", "mov", "mkv", "avi", "webm", "3gp", "3g2", "mts", "m2ts", "wmv", "flv", "mpg",
    "mpeg", "ts", "vob", "ogv",
];
const THUMB_HELPER_PATH: &str = "/data/local/tmp/macos-utils-thumb-v1.dex";
const THUMB_HELPER: &[u8] = include_bytes!("../../assets/android-thumb.dex");
const THUMB_SIZE: usize = 160;
const PREVIEW_SHARDS: usize = 4;

const MEDIA_PHOTO: u8 = 1;
const MEDIA_VIDEO: u8 = 2;
const MEDIA_ANY: u8 = MEDIA_PHOTO | MEDIA_VIDEO;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Filter {
    #[default]
    All,
    Photos,
    Videos,
}

struct Entry {
    name: String,
    is_dir: bool,
    size: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadState {
    Pending,
    Uploading,
    Done,
    Failed,
}

pub(crate) struct UploadFile {
    name: String,
    size: u64,
    transferred: u64,
    state: UploadState,
}

pub(crate) struct UploadProgress {
    destination: String,
    files: Vec<UploadFile>,
    current: usize,
    completed: usize,
    failed: usize,
}

impl UploadProgress {
    fn finished(&self) -> usize {
        self.completed + self.failed
    }
}

#[derive(Clone)]
struct PreviewJob {
    cancel: Arc<AtomicBool>,
    pids: Arc<Mutex<Vec<u32>>>,
}

impl PreviewJob {
    fn new() -> Self {
        Self {
            cancel: Arc::new(AtomicBool::new(false)),
            pids: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
        let pids: Vec<u32> = self
            .pids
            .lock()
            .map(|mut pids| pids.drain(..).collect())
            .unwrap_or_default();
        for pid in pids {
            let _ = Command::new("/bin/kill")
                .arg("-9")
                .arg(pid.to_string())
                .status();
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    device: Option<String>,
    path: String,
    entries: Vec<Entry>,
    selected: BTreeSet<String>,
    error: Option<String>,
    upload: Option<UploadProgress>,
    loading: bool,
    load_generation: u64,
    previews: HashMap<String, PathBuf>,
    preview_job: Option<PreviewJob>,
    filter: Filter,
    folder_media: HashMap<String, u8>,
}

impl State {
    pub(crate) fn uploading(&self) -> bool {
        self.upload.is_some()
    }

    fn shows(&self, entry: &Entry) -> bool {
        if entry.is_dir {
            match self.filter {
                Filter::All => true,
                Filter::Photos => self
                    .folder_media
                    .get(&entry.name)
                    .is_some_and(|flags| flags & MEDIA_PHOTO != 0),
                Filter::Videos => self
                    .folder_media
                    .get(&entry.name)
                    .is_some_and(|flags| flags & MEDIA_VIDEO != 0),
            }
        } else {
            match self.filter {
                Filter::All => true,
                Filter::Photos => is_photo_name(&entry.name),
                Filter::Videos => is_video_name(&entry.name),
            }
        }
    }
}

pub(crate) fn refresh(app: &mut AppState) {
    begin_load(app);
}

pub(crate) fn enter(app: &mut AppState, name: &str) {
    let path = join_remote(&app.android.path, name);
    navigate(app, path);
}

pub(crate) fn up(app: &mut AppState) {
    let Some(parent) = parent_path(&app.android.path) else {
        return;
    };
    navigate(app, parent);
}

pub(crate) fn home(app: &mut AppState) {
    navigate(app, DEFAULT_PATH.to_owned());
}

fn navigate(app: &mut AppState, path: String) {
    app.android.path = path;
    app.android.entries.clear();
    app.android.folder_media.clear();
    app.android.selected.clear();
    app.android.previews.clear();
    app.android.error = None;
    begin_load(app);
}

fn begin_load(app: &mut AppState) {
    app.android.load_generation = app.android.load_generation.wrapping_add(1);
    let generation = app.android.load_generation;
    cancel_previews(&mut app.android);
    app.android.loading = true;
    app.android.error = None;
    if app.android.path.is_empty() {
        app.android.path = DEFAULT_PATH.to_owned();
    }
    let path = app.android.path.clone();
    let device_hint = app.android.device.clone();
    let Some(handle) = app.handle.clone() else {
        app.android.loading = false;
        return;
    };
    std::thread::spawn(move || {
        let result = load_directory(device_hint.as_deref(), &path);
        handle.update(move |app, _| {
            if app.android.load_generation != generation {
                return;
            }
            app.android.loading = false;
            match result {
                Ok((device, entries, folder_media)) => {
                    app.android.device = Some(device);
                    app.android.entries = entries;
                    app.android.folder_media = folder_media;
                    app.android.error = None;
                    let current_entries = &app.android.entries;
                    app.android.selected.retain(|name| {
                        current_entries
                            .iter()
                            .any(|entry| entry.name == *name && !entry.is_dir)
                    });
                    prepare_previews(app, generation);
                }
                Err(error) => {
                    app.android.device = None;
                    app.android.entries.clear();
                    app.android.folder_media.clear();
                    app.android.selected.clear();
                    app.android.previews.clear();
                    app.android.error = Some(error);
                }
            }
        });
    });
}

fn cancel_previews(state: &mut State) {
    if let Some(job) = state.preview_job.take() {
        job.cancel();
    }
}

fn load_directory(
    device_hint: Option<&str>,
    path: &str,
) -> Result<(String, Vec<Entry>, HashMap<String, u8>), String> {
    let devices = adb_devices()?;
    let device = device_hint
        .filter(|current| devices.iter().any(|device| device == *current))
        .map(str::to_owned)
        .or_else(|| devices.into_iter().next())
        .ok_or_else(|| "No Android device connected".to_owned())?;
    let (entries, folder_media) = list_dir(&device, path)?;
    Ok((device, entries, folder_media))
}

fn cache_root() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Caches/codes.ertu.macosUtils/android-thumbnails"))
}

fn stable_hash(value: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn thumbnail_path(dir: &Path, device: &str, remote: &str, size: u64) -> PathBuf {
    dir.join(format!(
        "{:016x}.jpg",
        stable_hash(&format!("{device}\0{remote}\0{size}"))
    ))
}

fn prepare_previews(app: &mut AppState, generation: u64) {
    cancel_previews(&mut app.android);
    app.android.previews.clear();
    let Some(device) = app.android.device.clone() else {
        return;
    };
    let path = app.android.path.clone();
    let Some(dir) = cache_root() else {
        return;
    };
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let mut ready = Vec::new();
    let mut targets: HashMap<String, PathBuf> = HashMap::new();
    let mut total_files = 0usize;
    for entry in &app.android.entries {
        if entry.is_dir || !is_media_name(&entry.name) {
            continue;
        }
        total_files += 1;
        let remote = join_remote(&path, &entry.name);
        let cache_path = thumbnail_path(&dir, &device, &remote, entry.size);
        if fs::metadata(&cache_path).is_ok_and(|meta| meta.len() > 0) {
            ready.push((entry.name.clone(), cache_path));
        } else {
            targets.insert(entry.name.clone(), cache_path);
        }
    }
    for (name, path) in ready {
        app.android.previews.insert(name, path);
    }
    if targets.is_empty() {
        return;
    }
    let Some(handle) = app.handle.clone() else {
        return;
    };
    let job = PreviewJob::new();
    app.android.preview_job = Some(job.clone());
    let shards = if total_files >= 16 { PREVIEW_SHARDS } else { 1 };
    let targets = Arc::new(targets);
    std::thread::spawn(move || {
        if job.cancel.load(Ordering::Relaxed) {
            return;
        }
        if ensure_thumb_helper(&device).is_err() {
            return;
        }
        let mut workers = Vec::new();
        for shard in 0..shards {
            if job.cancel.load(Ordering::Relaxed) {
                break;
            }
            let device = device.clone();
            let path = path.clone();
            let targets = targets.clone();
            let handle = handle.clone();
            let job = job.clone();
            workers.push(std::thread::spawn(move || {
                run_preview_shard(
                    device, path, shard, shards, targets, handle, generation, job,
                );
            }));
        }
        for worker in workers {
            let _ = worker.join();
        }
    });
}

fn ensure_thumb_helper(device: &str) -> Result<(), String> {
    let check = Command::new(adb_path())
        .arg("-s")
        .arg(device)
        .arg("shell")
        .arg(format!("[ -f {THUMB_HELPER_PATH} ] && echo present"))
        .output()
        .map_err(|error| error.to_string())?;
    if check.status.success() && String::from_utf8_lossy(&check.stdout).contains("present") {
        return Ok(());
    }
    let dir = cache_root().ok_or_else(|| "No cache directory".to_owned())?;
    fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let local = dir.join("android-thumb.dex");
    fs::write(&local, THUMB_HELPER).map_err(|error| error.to_string())?;
    let output = Command::new(adb_path())
        .arg("-s")
        .arg(device)
        .arg("push")
        .arg(&local)
        .arg(THUMB_HELPER_PATH)
        .output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

fn run_preview_shard(
    device: String,
    path: String,
    shard: usize,
    shards: usize,
    targets: Arc<HashMap<String, PathBuf>>,
    handle: AppHandle<AppState>,
    generation: u64,
    job: PreviewJob,
) {
    if job.cancel.load(Ordering::Relaxed) {
        return;
    }
    let script = format!(
        "CLASSPATH={THUMB_HELPER_PATH} exec app_process /system/bin com.ertu.Thumb {THUMB_SIZE} {} {shard} {shards}",
        shell_quote(&path)
    );
    let mut child = match Command::new(adb_path())
        .arg("-s")
        .arg(&device)
        .arg("exec-out")
        .arg("sh")
        .arg("-c")
        .arg(&script)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return,
    };
    if job.cancel.load(Ordering::Relaxed) {
        let _ = child.kill();
        let _ = child.wait();
        return;
    }
    let pid = child.id();
    if let Ok(mut pids) = job.pids.lock() {
        pids.push(pid);
    }
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return;
    };
    let mut reader = BufReader::new(stdout);
    let mut pending: Vec<(String, PathBuf)> = Vec::new();
    let mut last_flush = Instant::now();
    loop {
        if job.cancel.load(Ordering::Relaxed) {
            break;
        }
        let mut header = Vec::new();
        match reader.read_until(b'\n', &mut header) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        let header = String::from_utf8_lossy(&header);
        let mut parts = header.trim().split_whitespace();
        if parts.next() != Some("T") {
            break;
        }
        let (Some(name_len), Some(data_len)) = (
            parts.next().and_then(|value| value.parse::<usize>().ok()),
            parts.next().and_then(|value| value.parse::<usize>().ok()),
        ) else {
            break;
        };
        let mut name_bytes = vec![0u8; name_len];
        if reader.read_exact(&mut name_bytes).is_err() {
            break;
        }
        let mut data = vec![0u8; data_len];
        if reader.read_exact(&mut data).is_err() {
            break;
        }
        if job.cancel.load(Ordering::Relaxed) {
            break;
        }
        if data_len == 0 {
            continue;
        }
        let name = String::from_utf8_lossy(&name_bytes).into_owned();
        let Some(target) = targets.get(&name) else {
            continue;
        };
        if fs::metadata(target).is_ok_and(|meta| meta.len() > 0) {
            continue;
        }
        if fs::write(target, &data).is_ok() {
            pending.push((name, target.clone()));
            if pending.len() >= 12 || last_flush.elapsed() >= Duration::from_millis(400) {
                flush_previews(&handle, generation, &mut pending);
                last_flush = Instant::now();
            }
        }
    }
    flush_previews(&handle, generation, &mut pending);
    let _ = child.kill();
    let _ = child.wait();
    if let Ok(mut pids) = job.pids.lock() {
        pids.retain(|candidate| *candidate != pid);
    }
}

fn flush_previews(
    handle: &AppHandle<AppState>,
    generation: u64,
    pending: &mut Vec<(String, PathBuf)>,
) {
    if pending.is_empty() {
        return;
    }
    let batch: Vec<(String, PathBuf)> = pending.drain(..).collect();
    let handle = handle.clone();
    handle.update(move |app, _| {
        if app.android.load_generation != generation {
            return;
        }
        for (name, path) in batch {
            app.android.previews.insert(name, path);
        }
    });
}

pub(crate) fn begin_upload(app: &mut AppState) {
    if app.android.uploading() {
        return;
    }
    let Some(device) = app.android.device.clone() else {
        app.status = Some(("No Android device connected".to_owned(), true));
        return;
    };
    let selected_files: Vec<(String, u64)> = app
        .android
        .entries
        .iter()
        .filter(|entry| !entry.is_dir && app.android.selected.contains(&entry.name))
        .map(|entry| (entry.name.clone(), entry.size))
        .collect();
    if selected_files.is_empty() {
        app.status = Some(("Select at least one file to upload".to_owned(), true));
        return;
    }
    let Some(downloads) = downloads_dir() else {
        app.status = Some(("Could not find the Downloads folder".to_owned(), true));
        return;
    };
    let Some(handle) = app.handle.clone() else {
        app.status = Some(("Could not start the upload".to_owned(), true));
        return;
    };
    let names: Vec<String> = selected_files
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    let target_dir = pull_destination(&downloads, &current_date(), &names);
    if let Err(error) = fs::create_dir_all(&target_dir) {
        app.status = Some((
            format!("Could not create {}: {error}", target_dir.display()),
            true,
        ));
        return;
    }
    let destination = target_dir.display().to_string();
    let jobs: Vec<(String, u64, String, PathBuf)> = selected_files
        .iter()
        .map(|(name, size)| {
            (
                name.clone(),
                *size,
                join_remote(&app.android.path, name),
                target_dir.join(name),
            )
        })
        .collect();
    app.android.upload = Some(UploadProgress {
        destination: destination.clone(),
        files: selected_files
            .into_iter()
            .map(|(name, size)| UploadFile {
                name,
                size,
                transferred: 0,
                state: UploadState::Pending,
            })
            .collect(),
        current: 0,
        completed: 0,
        failed: 0,
    });
    app.status = None;
    std::thread::spawn(move || {
        let mut succeeded = Vec::new();
        let mut failed = 0usize;
        let mut first_error = None;
        for (index, (name, size, remote, local)) in jobs.into_iter().enumerate() {
            let start_handle = handle.clone();
            start_handle.update(move |app, _| {
                if let Some(upload) = &mut app.android.upload {
                    upload.current = index;
                    if let Some(file) = upload.files.get_mut(index) {
                        file.state = UploadState::Uploading;
                        file.transferred = 0;
                    }
                }
            });
            match pull_file(&device, &remote, &local, size, index, &handle) {
                Ok(()) => {
                    succeeded.push(name);
                    let done_handle = handle.clone();
                    done_handle.update(move |app, _| {
                        if let Some(upload) = &mut app.android.upload {
                            upload.completed += 1;
                            if let Some(file) = upload.files.get_mut(index) {
                                file.state = UploadState::Done;
                                file.transferred = size;
                            }
                        }
                    });
                }
                Err(error) => {
                    failed += 1;
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                    let failed_handle = handle.clone();
                    failed_handle.update(move |app, _| {
                        if let Some(upload) = &mut app.android.upload {
                            upload.failed += 1;
                            if let Some(file) = upload.files.get_mut(index) {
                                file.state = UploadState::Failed;
                            }
                        }
                    });
                }
            }
        }
        let status = if failed == 0 {
            (
                format!(
                    "Uploaded {} file{} to {destination}",
                    succeeded.len(),
                    ui::plural(succeeded.len())
                ),
                false,
            )
        } else {
            let detail = first_error.map_or_else(String::new, |error| format!(": {error}"));
            (
                format!(
                    "Uploaded {} file{} to {destination}, {failed} failed{detail}",
                    succeeded.len(),
                    ui::plural(succeeded.len())
                ),
                true,
            )
        };
        handle.update(move |app, _| {
            app.android.upload = None;
            for name in &succeeded {
                app.android.selected.remove(name);
            }
            app.status = Some(status);
        });
    });
}

pub(crate) fn view(app: &AppState, k: &'static rune_kit::Kit, hair: f32, scale: f32) -> El {
    let uploading = app.android.uploading();
    let loading = app.android.loading;
    let selected = app.android.selected.len();
    let upload_label = if uploading {
        "Uploading…".to_owned()
    } else if selected == 0 {
        "Upload selected".to_owned()
    } else {
        format!("Upload selected ({selected})")
    };
    let upload = Button::new(upload_label)
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Large)
        .disabled(selected == 0 || uploading)
        .on_press(|app: &mut AppState| begin_upload(app))
        .build(k);
    let refresh = Button::new(if loading { "Loading…" } else { "Refresh" })
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Large)
        .disabled(uploading || loading)
        .on_press(|app: &mut AppState| refresh(app))
        .build(k);
    let home = Button::new("Home")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Large)
        .disabled(uploading || app.android.path == DEFAULT_PATH)
        .on_press(|app: &mut AppState| home(app))
        .build(k);
    let can_up = parent_path(&app.android.path).is_some();
    let up = Button::new("Up")
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Large)
        .disabled(!can_up || uploading)
        .on_press(|app: &mut AppState| up(app))
        .build(k);
    let path = if app.android.path.is_empty() {
        DEFAULT_PATH.to_owned()
    } else {
        app.android.path.clone()
    };
    let mut header = row().h(36.0).center_y();
    if loading && !uploading {
        header = header.child(Spinner::new().size(16.0).color(k.c.icon_muted).build(k));
    }
    header = header
        .child(
            text(path)
                .font(k.ty.mono)
                .color(k.c.text_muted)
                .grow(1.0)
                .truncate(),
        )
        .child(up)
        .child(home.ml(8.0))
        .child(refresh.ml(8.0))
        .child(upload.ml(8.0));
    let content = if let Some(progress) = &app.android.upload {
        upload_progress(progress, k, hair)
    } else if loading && app.android.entries.is_empty() {
        loading_view(k)
    } else {
        file_list(app, k, hair, scale)
    };
    let filter = SegmentedControl::new(
        &["All", "Photos", "Videos"],
        Some(match app.android.filter {
            Filter::All => 0,
            Filter::Photos => 1,
            Filter::Videos => 2,
        }),
    )
    .label("Filter")
    .fit()
    .on_pick(|app: &mut AppState, selected: usize, _| {
        let next = match selected {
            1 => Filter::Photos,
            2 => Filter::Videos,
            _ => Filter::All,
        };
        if app.android.filter != next {
            app.android.filter = next;
            app.android.selected.clear();
        }
    })
    .build(k);
    let visible_count = app
        .android
        .entries
        .iter()
        .filter(|entry| app.android.shows(entry))
        .count();
    let toolbar = row()
        .h(28.0)
        .center_y()
        .child(text("Filter").font(k.ty.small).color(k.c.text_muted))
        .child(filter.ml(10.0))
        .child(col().grow(1.0))
        .child(
            text(format!("{visible_count} item{}", ui::plural(visible_count)))
                .font(k.ty.small)
                .color(k.c.text_faint),
        );
    ui::page(k)
        .gap(8.0)
        .child(header)
        .children((!uploading).then_some(toolbar))
        .child(
            ui::card(k, content, hair)
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                }),
        )
        .children(ui::status(app.status.as_ref(), k))
}

fn loading_view(k: &'static rune_kit::Kit) -> El {
    el().key("android-loading").h(180.0).center().child(
        row()
            .gap(10.0)
            .center_y()
            .child(Spinner::new().size(18.0).color(k.c.icon_muted).build(k))
            .child(text("Loading files…").font(k.ty.ui).color(k.c.text_muted)),
    )
}

fn file_list(app: &AppState, k: &'static rune_kit::Kit, hair: f32, scale: f32) -> El {
    let mut list = col().key("android-file-list");
    for (index, entry) in app
        .android
        .entries
        .iter()
        .filter(|entry| app.android.shows(entry))
        .enumerate()
    {
        if index > 0 {
            list = list.child(ui::separator(k, hair));
        }
        if entry.is_dir {
            let name = entry.name.clone();
            let open_name = name.clone();
            list = list.child(
                row()
                    .key(format!("android-dir-{name}"))
                    .role("button")
                    .label(format!("Open folder {name}"))
                    .h(44.0)
                    .px(14.0)
                    .gap(12.0)
                    .center_y()
                    .hover(k.c.hover)
                    .press(k.c.pressed)
                    .focusable(true)
                    .on_press(move |app: &mut AppState| enter(app, &open_name))
                    .child(
                        icon(&icons::FOLDER, 16.0)
                            .color(k.c.icon_muted)
                            .a11y_hidden(),
                    )
                    .child(
                        text(name)
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base)
                            .grow(1.0)
                            .truncate(),
                    )
                    .child(
                        text("Folder")
                            .font(k.ty.small)
                            .color(k.c.text_faint)
                            .a11y_hidden(),
                    )
                    .child(
                        icon(&icons::OUTLINE_CHEVRON_RIGHT, 16.0)
                            .color(k.c.icon_faint)
                            .a11y_hidden(),
                    ),
            );
        } else {
            let name = entry.name.clone();
            let checked = app.android.selected.contains(&name);
            list = list.child(
                row()
                    .key(format!("android-file-{name}"))
                    .h(54.0)
                    .px(14.0)
                    .gap(12.0)
                    .center_y()
                    .hover(k.c.hover)
                    .on_press({
                        let name = name.clone();
                        move |app: &mut AppState| {
                            ui::toggle(&mut app.android.selected, name.clone())
                        }
                    })
                    .child(
                        Checkbox::new(checked)
                            .label(name.clone())
                            .hide_label()
                            .on_toggle({
                                let name = name.clone();
                                move |app: &mut AppState| {
                                    ui::toggle(&mut app.android.selected, name.clone())
                                }
                            })
                            .build(k),
                    )
                    .child(file_preview(app, &name, k, hair, scale))
                    .child(
                        text(name)
                            .font(k.ty.ui)
                            .color(k.c.text_base)
                            .grow(1.0)
                            .truncate(),
                    )
                    .child(
                        text(format_size(entry.size))
                            .font(k.ty.small)
                            .color(k.c.text_faint),
                    ),
            );
        }
    }
    if let Some(error) = &app.android.error {
        list = list.child(
            el().h(120.0).center().px(20.0).child(
                text(error.clone())
                    .font(k.ty.ui)
                    .color(k.c.danger.fg)
                    .wrap(),
            ),
        );
    } else if !app.android.loading
        && !app
            .android
            .entries
            .iter()
            .any(|entry| app.android.shows(entry))
    {
        let message = match app.android.filter {
            Filter::All => "This folder is empty",
            Filter::Photos => "No photos here",
            Filter::Videos => "No videos here",
        };
        list = list.child(
            el().h(120.0)
                .center()
                .child(text(message).font(k.ty.ui).color(k.c.text_faint)),
        );
    }
    list
}

fn file_preview(
    app: &AppState,
    name: &str,
    k: &'static rune_kit::Kit,
    hair: f32,
    scale: f32,
) -> El {
    if let (Some(cache), Some(path)) = (app.images.as_ref(), app.android.previews.get(name)) {
        let image = cache.file(path, 42.0, scale);
        return el()
            .size(42.0, 42.0)
            .radius(k.radius.sm)
            .fill(k.c.layer_02)
            .pixels_fit(image.pixels(), rune::SurfaceFit::Fill)
            .border(hair, k.c.border_weak)
            .a11y_hidden();
    }
    let glyph = if is_video_name(name) {
        &icons::OUTLINE_VIDEO
    } else if is_photo_name(name) {
        &icons::PHOTO
    } else {
        &icons::FILE_DOCUMENT
    };
    el().size(42.0, 42.0)
        .radius(k.radius.sm)
        .fill(k.c.layer_02)
        .border(hair, k.c.border_weak)
        .center()
        .child(icon(glyph, 18.0).color(k.c.icon_muted).a11y_hidden())
        .a11y_hidden()
}

fn upload_progress(upload: &UploadProgress, k: &'static rune_kit::Kit, hair: f32) -> El {
    let total = upload.files.len();
    let finished = upload.finished();
    let overall = overall_progress(upload);
    let mut content = col()
        .key("android-upload-progress")
        .px(18.0)
        .py(16.0)
        .gap(14.0)
        .child(
            row()
                .gap(10.0)
                .center_y()
                .child(Spinner::new().size(18.0).color(k.c.icon_base).build(k))
                .child(
                    text(format!("Uploading {total} file{}", ui::plural(total)))
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .grow(1.0),
                )
                .child(
                    text(format!("{finished} / {total}"))
                        .font(k.ty.mono)
                        .color(k.c.text_muted),
                ),
        )
        .child(
            text(format!("Saving to {}", upload.destination))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .truncate(),
        )
        .child(
            Progress::new(Some(overall))
                .label("Overall progress")
                .show_value()
                .build(k),
        );
    if let Some(current) = upload
        .files
        .get(upload.current)
        .filter(|file| file.state == UploadState::Uploading)
    {
        let fraction = (current.size > 0).then(|| {
            (current.transferred.min(current.size) as f32 / current.size as f32).clamp(0.0, 1.0)
        });
        let current_progress = match fraction {
            Some(value) => Progress::new(Some(value)).show_value().build(k),
            None => Progress::new(None).build(k),
        };
        content = content.child(
            col()
                .key("android-current-upload")
                .px(12.0)
                .py(10.0)
                .gap(8.0)
                .radius(k.radius.md)
                .fill(k.c.layer_02)
                .border(hair, k.c.border_weak)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text("Current file")
                                .font(k.ty.small)
                                .color(k.c.text_muted)
                                .grow(1.0),
                        )
                        .child(
                            text(format!(
                                "{} / {}",
                                format_size(current.transferred.min(current.size)),
                                format_size(current.size)
                            ))
                            .font(k.ty.small)
                            .color(k.c.text_muted),
                        ),
                )
                .child(
                    text(current.name.clone())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .truncate(),
                )
                .child(current_progress),
        );
    }
    content = content.child(text("Files").font(k.ty.small).color(k.c.text_muted));
    let mut files = col().key("android-upload-files").gap(2.0);
    for (index, file) in upload.files.iter().enumerate() {
        let indicator = match file.state {
            UploadState::Pending => el()
                .size(16.0, 16.0)
                .radius(8.0)
                .border(1.0, k.c.border_muted)
                .a11y_hidden(),
            UploadState::Uploading => Spinner::new().size(16.0).color(k.c.icon_base).build(k),
            UploadState::Done => icon(&icons::CIRCLE_CHECK_BOLD, 16.0)
                .color(k.c.success.fg)
                .a11y_hidden(),
            UploadState::Failed => icon(&icons::CIRCLE_XMARK, 16.0)
                .color(k.c.danger.fg)
                .a11y_hidden(),
        };
        let (detail, detail_color) = match file.state {
            UploadState::Pending => (
                format!("Waiting · {}", format_size(file.size)),
                k.c.text_faint,
            ),
            UploadState::Uploading => (
                format!(
                    "{} / {}",
                    format_size(file.transferred.min(file.size)),
                    format_size(file.size)
                ),
                k.c.text_muted,
            ),
            UploadState::Done => (format!("Done · {}", format_size(file.size)), k.c.success.fg),
            UploadState::Failed => ("Failed".to_owned(), k.c.danger.fg),
        };
        let name_color = match file.state {
            UploadState::Pending => k.c.text_muted,
            UploadState::Failed => k.c.danger.fg,
            UploadState::Uploading | UploadState::Done => k.c.text_base,
        };
        files = files.child(
            row()
                .key(format!("android-upload-file-{index}"))
                .h(34.0)
                .gap(10.0)
                .center_y()
                .child(indicator)
                .child(
                    text(file.name.clone())
                        .font(k.ty.ui)
                        .color(name_color)
                        .grow(1.0)
                        .truncate(),
                )
                .child(text(detail).font(k.ty.small).color(detail_color)),
        );
    }
    content.child(files)
}

fn overall_progress(upload: &UploadProgress) -> f32 {
    let total_bytes: u64 = upload.files.iter().map(|file| file.size).sum();
    if total_bytes > 0 {
        let transferred: u64 = upload
            .files
            .iter()
            .map(|file| file.transferred.min(file.size))
            .sum();
        (transferred as f32 / total_bytes as f32).clamp(0.0, 1.0)
    } else if upload.files.is_empty() {
        0.0
    } else {
        (upload.finished() as f32 / upload.files.len() as f32).clamp(0.0, 1.0)
    }
}

fn adb_path() -> PathBuf {
    let mut candidates = Vec::new();
    for variable in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(root) = std::env::var_os(variable) {
            candidates.push(PathBuf::from(root).join("platform-tools/adb"));
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        candidates.push(PathBuf::from(home).join("Library/Android/sdk/platform-tools/adb"));
    }
    candidates.push(PathBuf::from("/opt/homebrew/bin/adb"));
    candidates.push(PathBuf::from("/usr/local/bin/adb"));
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("adb"))
}

fn adb_devices() -> Result<Vec<String>, String> {
    let output = Command::new(adb_path())
        .arg("devices")
        .output()
        .map_err(|error| format!("Could not run adb: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            "Could not list Android devices".to_owned()
        } else {
            stderr
        });
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut ready = Vec::new();
    let mut unauthorized = false;
    let mut offline = false;
    for line in text.lines().skip(1) {
        let mut fields = line.split_whitespace();
        let Some(serial) = fields.next() else {
            continue;
        };
        match fields.next().unwrap_or_default() {
            "device" => ready.push(serial.to_owned()),
            "unauthorized" => unauthorized = true,
            "offline" => offline = true,
            _ => {}
        }
    }
    if ready.is_empty() {
        if unauthorized {
            return Err(
                "Android device is unauthorized. Unlock the phone and allow USB debugging."
                    .to_owned(),
            );
        }
        if offline {
            return Err("Android device is offline. Reconnect USB or restart adb.".to_owned());
        }
        return Err("No Android device connected".to_owned());
    }
    Ok(ready)
}

fn list_dir(device: &str, path: &str) -> Result<(Vec<Entry>, HashMap<String, u8>), String> {
    // A single stat invocation handles every glob at once. Running stat once
    // per entry spawns hundreds of processes on the phone for large folders.
    let script = format!(
        "cd {} || exit 1; stat -c '%F|%s|%n' ./* ./.[!.]* ./..?* 2>/dev/null || true",
        shell_quote(path)
    );
    let output = Command::new(adb_path())
        .arg("-s")
        .arg(device)
        .arg("shell")
        .arg(&script)
        .output()
        .map_err(|error| format!("Could not run adb: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("Could not open {path}")
        } else {
            format!("Could not open {path}: {stderr}")
        });
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if stdout.trim().is_empty() && !stderr.is_empty() {
        return Err(format!("Could not read {path}: {stderr}"));
    }
    let mut entries: Vec<Entry> = stdout.lines().filter_map(parse_stat_line).collect();
    let mut folder_media = HashMap::new();
    if entries.iter().any(|entry| entry.is_dir) {
        match media_child_kinds(device, path) {
            Ok(kinds) => folder_media = kinds,
            Err(_) => {
                for entry in &entries {
                    if entry.is_dir {
                        folder_media.insert(entry.name.clone(), MEDIA_ANY);
                    }
                }
            }
        }
    }
    entries.sort_by(|left, right| {
        right
            .is_dir
            .cmp(&left.is_dir)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
    Ok((entries, folder_media))
}

fn has_extension(name: &str, extensions: &[&str]) -> bool {
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && extensions
            .iter()
            .any(|candidate| extension.eq_ignore_ascii_case(candidate))
}

fn is_photo_name(name: &str) -> bool {
    has_extension(name, PHOTO_EXTENSIONS)
}

fn is_video_name(name: &str) -> bool {
    has_extension(name, VIDEO_EXTENSIONS)
}

fn is_media_name(name: &str) -> bool {
    is_photo_name(name) || is_video_name(name)
}

fn media_child_kinds(device: &str, path: &str) -> Result<HashMap<String, u8>, String> {
    let root = path.trim_end_matches('/');
    let find_root = if root.is_empty() {
        "/".to_owned()
    } else {
        format!("{root}/")
    };
    let patterns = MEDIA_EXTENSIONS
        .iter()
        .map(|extension| format!("-iname '*.{extension}'"))
        .collect::<Vec<_>>()
        .join(" -o ");
    let script = format!(
        "find {} -type f \\( {patterns} \\) 2>/dev/null",
        shell_quote(&find_root)
    );
    let output = Command::new(adb_path())
        .arg("-s")
        .arg(device)
        .arg("shell")
        .arg(&script)
        .output()
        .map_err(|error| format!("Could not run adb: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() && stdout.trim().is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("Could not scan {path}")
        } else {
            stderr
        });
    }
    Ok(parse_media_child_kinds(path, &stdout))
}

fn parse_media_child_kinds(path: &str, output: &str) -> HashMap<String, u8> {
    let root = path.trim_end_matches('/');
    let prefix = if root.is_empty() {
        "/".to_owned()
    } else {
        format!("{root}/")
    };
    let mut dirs: HashMap<String, u8> = HashMap::new();
    for line in output.lines() {
        let Some(relative) = line.strip_prefix(&prefix) else {
            continue;
        };
        let Some((child, _rest)) = relative.split_once('/') else {
            continue;
        };
        if child.is_empty() {
            continue;
        }
        let mut flags = 0;
        if is_photo_name(line) {
            flags |= MEDIA_PHOTO;
        }
        if is_video_name(line) {
            flags |= MEDIA_VIDEO;
        }
        if flags != 0 {
            *dirs.entry(child.to_owned()).or_insert(0) |= flags;
        }
    }
    dirs
}

fn parse_stat_line(line: &str) -> Option<Entry> {
    let mut parts = line.splitn(3, '|');
    let kind = parts.next()?;
    let size = parts.next()?.parse::<u64>().ok()?;
    let raw_name = parts.next()?;
    let name = raw_name.strip_prefix("./").unwrap_or(raw_name);
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    Some(Entry {
        name: name.to_owned(),
        is_dir: kind.to_ascii_lowercase().contains("dir"),
        size,
    })
}

fn pull_file(
    device: &str,
    remote: &str,
    local: &Path,
    size: u64,
    index: usize,
    handle: &AppHandle<AppState>,
) -> Result<(), String> {
    let mut child = Command::new(adb_path())
        .arg("-s")
        .arg(device)
        .arg("pull")
        .arg("-a")
        .arg(remote)
        .arg(local)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Could not run adb: {error}"))?;
    let mut last_transferred = 0u64;
    let mut last_update: Option<Instant> = None;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if size > 0 {
                    let transferred = fs::metadata(local)
                        .map(|meta| meta.len())
                        .unwrap_or(0)
                        .min(size);
                    let now = Instant::now();
                    let due = last_update
                        .is_none_or(|time| now.duration_since(time) >= Duration::from_millis(100));
                    if transferred != last_transferred || due {
                        last_transferred = transferred;
                        last_update = Some(now);
                        let progress_handle = handle.clone();
                        progress_handle.update(move |app, _| {
                            if let Some(upload) = &mut app.android.upload
                                && let Some(file) = upload.files.get_mut(index)
                                && file.state == UploadState::Uploading
                            {
                                file.transferred = transferred;
                            }
                        });
                    }
                }
                std::thread::sleep(Duration::from_millis(60));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Could not track adb pull: {error}"));
            }
        }
    };
    if status.success() {
        return Ok(());
    }
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    let stderr = stderr.trim().to_owned();
    Err(if stderr.is_empty() {
        format!("adb pull failed ({status})")
    } else {
        stderr
    })
}

fn downloads_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Downloads"))
}

fn current_date() -> String {
    run("/bin/date", &["+%Y-%m-%d"]).unwrap_or_else(|_| "unknown-date".to_owned())
}

fn pull_destination(downloads: &Path, date: &str, names: &[String]) -> PathBuf {
    if names.len() == 1 {
        downloads.to_path_buf()
    } else {
        downloads.join(date)
    }
}

fn join_remote(parent: &str, name: &str) -> String {
    if parent == "/" {
        format!("/{name}")
    } else {
        format!("{}/{name}", parent.trim_end_matches('/'))
    }
}

fn parent_path(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.rfind('/') {
        Some(0) => Some("/".to_owned()),
        Some(index) => Some(trimmed[..index].to_owned()),
        None => Some("/".to_owned()),
    }
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_file_goes_directly_to_downloads() {
        let downloads = Path::new("/Users/example/Downloads");
        let names = vec!["photo.jpg".to_owned()];
        assert_eq!(
            pull_destination(downloads, "2026-12-25", &names),
            PathBuf::from("/Users/example/Downloads")
        );
    }

    #[test]
    fn multiple_files_use_the_date_folder() {
        let downloads = Path::new("/Users/example/Downloads");
        let names = vec!["photo.jpg".to_owned(), "video.mp4".to_owned()];
        assert_eq!(
            pull_destination(downloads, "2026-12-25", &names),
            PathBuf::from("/Users/example/Downloads/2026-12-25")
        );
    }

    #[test]
    fn parses_stat_lines() {
        let entry = parse_stat_line("directory|4096|./DCIM").unwrap();
        assert!(entry.is_dir);
        assert_eq!(entry.name, "DCIM");
        assert_eq!(entry.size, 4096);

        let entry = parse_stat_line("regular file|42|./My photo.jpg").unwrap();
        assert!(!entry.is_dir);
        assert_eq!(entry.name, "My photo.jpg");
        assert_eq!(entry.size, 42);
    }

    #[test]
    fn paths_navigate_up_and_join() {
        assert_eq!(
            parent_path("/sdcard/DCIM/Camera").as_deref(),
            Some("/sdcard/DCIM")
        );
        assert_eq!(parent_path("/sdcard").as_deref(), Some("/"));
        assert_eq!(parent_path("/"), None);
        assert_eq!(join_remote("/sdcard", "DCIM"), "/sdcard/DCIM");
        assert_eq!(join_remote("/", "sdcard"), "/sdcard");
    }

    #[test]
    fn filters_to_photo_and_video_files() {
        assert!(is_photo_name("IMG_0001.JPG"));
        assert!(is_photo_name("burst.heic"));
        assert!(is_photo_name("scan.tiff"));
        assert!(!is_photo_name("clip.mp4"));
        assert!(is_media_name("IMG_0001.JPG"));
        assert!(is_media_name("clip.mp4"));
        assert!(is_media_name("burst.heic"));
        assert!(is_media_name("scan.tiff"));
        assert!(!is_media_name("document.pdf"));
        assert!(!is_media_name("notes.txt"));
        assert!(!is_media_name("archive.zip"));
        assert!(!is_media_name("README"));
        assert!(!is_media_name(".jpg"));
        assert!(is_video_name("clip.MP4"));
        assert!(!is_video_name("photo.jpg"));
    }

    #[test]
    fn finds_nested_media_child_kinds() {
        let output = "\
/sdcard/DCIM/Camera/one.jpg
/sdcard/DCIM/Screenshots/two.png
/sdcard/Pictures/deep/nested/three.mp4
/sdcard/Mixed/four.jpg
/sdcard/Mixed/five.mp4
/sdcard/Loose Video.mov";
        let dirs = parse_media_child_kinds("/sdcard", output);
        assert_eq!(dirs.get("DCIM"), Some(&MEDIA_PHOTO));
        assert_eq!(dirs.get("Pictures"), Some(&MEDIA_VIDEO));
        assert_eq!(dirs.get("Mixed"), Some(&MEDIA_ANY));
        assert_eq!(dirs.get("Loose Video.mov"), None);
        let dirs = parse_media_child_kinds("/sdcard/DCIM", output);
        assert_eq!(dirs.get("Camera"), Some(&MEDIA_PHOTO));
        assert_eq!(dirs.get("Screenshots"), Some(&MEDIA_PHOTO));
    }

    #[test]
    fn shell_quotes_single_quotes() {
        assert_eq!(
            shell_quote("/sdcard/bob's files"),
            "'/sdcard/bob'\\''s files'"
        );
    }
}
