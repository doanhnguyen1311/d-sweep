mod ai;
mod config;
mod scanner;
mod storage;
mod update;

use std::{
    collections::HashSet,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

use ai::AiFile;
use config::AiSettings;
use eframe::egui::{self, Color32, RichText};
use scanner::{FileEntry, ScanOptions, ScanResult};
use storage::HddMount;
use update::ReleaseInfo;

const ACCENT: Color32 = Color32::from_rgb(255, 82, 45);
const BG: Color32 = Color32::from_rgb(20, 22, 24);
const PANEL: Color32 = Color32::from_rgb(29, 32, 35);
const MUTED: Color32 = Color32::from_rgb(159, 166, 173);

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("io.github.doanhnguyen1311.dsweep")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([820.0, 540.0]),
        ..Default::default()
    };

    eframe::run_native(
        "DSweep",
        options,
        Box::new(|cc| Ok(Box::new(DSweepApp::new(cc)))),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Hidden,
    Logs,
    Cache,
    Large,
}

impl Filter {
    const ALL: [(Self, &'static str); 5] = [
        (Self::All, "All files"),
        (Self::Hidden, "Hidden"),
        (Self::Logs, "Logs"),
        (Self::Cache, "Cache"),
        (Self::Large, "Large"),
    ];
}

struct DSweepApp {
    root_input: String,
    scanned_root: Option<PathBuf>,
    threshold_mb: u64,
    multithreaded: bool,
    filter: Filter,
    search: String,
    files: Vec<FileEntry>,
    normalized_paths: Vec<String>,
    visible: Vec<usize>,
    selected: HashSet<PathBuf>,
    scan: Option<Receiver<Result<ScanResult, String>>>,
    scan_started: Option<Instant>,
    scanned_files: u64,
    total_bytes: u64,
    errors: u64,
    status: String,
    confirm_trash: bool,
    pending_scan: Option<PendingScan>,
    show_ai_settings: bool,
    ai_settings: AiSettings,
    ai_settings_draft: AiSettings,
    ai_key_input: String,
    ai_config_status: String,
    ai_config_task: Option<Receiver<Result<AiConfigResult, String>>>,
    show_ai_advisor: bool,
    ai_question: String,
    ai_answer: String,
    ai_request_summary: String,
    ai_request: Option<Receiver<Result<String, String>>>,
    update_check: Option<Receiver<Result<Option<ReleaseInfo>, String>>>,
    available_update: Option<ReleaseInfo>,
    show_update_prompt: bool,
    install_update_selected: bool,
    update_install: Option<Receiver<Result<String, String>>>,
    update_message: Option<String>,
}

#[derive(Clone)]
struct PendingScan {
    root: PathBuf,
    hdds: Vec<HddMount>,
}

enum AiConfigResult {
    KeyStatus(String),
    Saved(AiSettings),
}

impl DSweepApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = BG;
        visuals.window_fill = PANEL;
        visuals.selection.bg_fill = ACCENT;
        visuals.widgets.active.bg_fill = ACCENT;
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(70, 47, 42);
        cc.egui_ctx.set_visuals(visuals);

        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let (ai_settings, ai_config_status) = match AiSettings::load() {
            Ok(settings) => (settings, "API key status has not been checked.".into()),
            Err(error) => (AiSettings::default(), format!("AI settings: {error}")),
        };
        let (update_sender, update_receiver) = mpsc::channel();
        thread::spawn(move || {
            let result = update::check_latest(env!("CARGO_PKG_VERSION"));
            let _ = update_sender.send(result);
        });

        Self {
            root_input: home.display().to_string(),
            scanned_root: None,
            threshold_mb: 100,
            multithreaded: true,
            filter: Filter::All,
            search: String::new(),
            files: Vec::new(),
            normalized_paths: Vec::new(),
            visible: Vec::new(),
            selected: HashSet::new(),
            scan: None,
            scan_started: None,
            scanned_files: 0,
            total_bytes: 0,
            errors: 0,
            status: "Choose a folder, then start a scan.".into(),
            confirm_trash: false,
            pending_scan: None,
            show_ai_settings: false,
            ai_settings_draft: ai_settings.clone(),
            ai_settings,
            ai_key_input: String::new(),
            ai_config_status,
            ai_config_task: None,
            show_ai_advisor: false,
            ai_question: "Which of these files are likely safe cleanup candidates?".into(),
            ai_answer: String::new(),
            ai_request_summary: String::new(),
            ai_request: None,
            update_check: Some(update_receiver),
            available_update: None,
            show_update_prompt: false,
            install_update_selected: false,
            update_install: None,
            update_message: None,
        }
    }

    fn request_scan(&mut self) {
        let root = PathBuf::from(self.root_input.trim());
        if !root.is_dir() {
            self.status = "The scan path is not a readable directory.".into();
            return;
        }

        let root = match root.canonicalize() {
            Ok(root) => root,
            Err(error) => {
                self.status = format!("Cannot open scan path: {error}");
                return;
            }
        };
        match storage::detect_hdd_mounts(&root) {
            Ok(hdds) if !hdds.is_empty() => {
                self.status = format!(
                    "Detected {} HDD mount(s). Waiting for confirmation.",
                    hdds.len()
                );
                self.pending_scan = Some(PendingScan { root, hdds });
            }
            Ok(_) => self.begin_scan(root, Vec::new()),
            Err(error) => {
                self.begin_scan(root, Vec::new());
                self.status = format!("Storage detection unavailable ({error}); {}", self.status);
            }
        }
    }

    fn begin_scan(&mut self, root: PathBuf, excluded_roots: Vec<PathBuf>) {
        self.pending_scan = None;
        self.root_input = root.display().to_string();
        self.scanned_root = Some(root.clone());
        self.files.clear();
        self.normalized_paths.clear();
        self.visible.clear();
        self.selected.clear();
        let threads = if self.multithreaded {
            // ponytail: cap disk pressure at 8 workers; raise only with device benchmarks.
            thread::available_parallelism()
                .map(|count| count.get().min(8))
                .unwrap_or(4)
        } else {
            1
        };
        self.status = if excluded_roots.is_empty() {
            format!("Scanning with {threads} thread(s)...")
        } else {
            format!(
                "Scanning with {threads} thread(s); skipping {} HDD mount(s)...",
                excluded_roots.len()
            )
        };
        self.scan_started = Some(Instant::now());

        let options = ScanOptions {
            large_threshold: self.threshold_mb.saturating_mul(1024 * 1024),
            threads,
            excluded_roots,
        };
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let _ = sender.send(scanner::scan(&root, options));
        });
        self.scan = Some(receiver);
    }

    fn poll_scan(&mut self) {
        let message = match self.scan.as_ref().map(Receiver::try_recv) {
            Some(Ok(message)) => Some(message),
            Some(Err(TryRecvError::Disconnected)) => {
                Some(Err("The scanner stopped unexpectedly.".into()))
            }
            Some(Err(TryRecvError::Empty)) | None => None,
        };

        let Some(message) = message else { return };
        self.scan = None;
        match message {
            Ok(result) => {
                self.files = result.files;
                self.normalized_paths = self
                    .files
                    .iter()
                    .map(|file| file.path.to_string_lossy().to_lowercase())
                    .collect();
                self.refresh_visible();
                self.scanned_files = result.scanned_files;
                self.total_bytes = result.total_bytes;
                self.errors = result.errors;
                let elapsed = self
                    .scan_started
                    .take()
                    .map(|start| start.elapsed().as_secs_f32())
                    .unwrap_or_default();
                self.status = format!(
                    "Found {} files ({}) in {:.1}s; {} unreadable entries.",
                    self.scanned_files,
                    human_size(self.total_bytes),
                    elapsed,
                    self.errors
                );
            }
            Err(error) => {
                self.scan_started = None;
                self.status = error;
            }
        }
    }

    fn poll_background(&mut self) {
        let update_check = match self.update_check.as_ref().map(Receiver::try_recv) {
            Some(Ok(result)) => Some(result),
            Some(Err(TryRecvError::Disconnected)) => {
                Some(Err("Update check stopped unexpectedly.".into()))
            }
            Some(Err(TryRecvError::Empty)) | None => None,
        };
        if let Some(result) = update_check {
            self.update_check = None;
            match result {
                Ok(Some(release)) => {
                    self.available_update = Some(release);
                    self.install_update_selected = false;
                    self.show_update_prompt = true;
                }
                Ok(None) => {}
                Err(error) => self.update_message = Some(error),
            }
        }

        let config_result = match self.ai_config_task.as_ref().map(Receiver::try_recv) {
            Some(Ok(result)) => Some(result),
            Some(Err(TryRecvError::Disconnected)) => {
                Some(Err("AI configuration task stopped unexpectedly.".into()))
            }
            Some(Err(TryRecvError::Empty)) | None => None,
        };
        if let Some(result) = config_result {
            self.ai_config_task = None;
            match result {
                Ok(AiConfigResult::KeyStatus(status)) => self.ai_config_status = status,
                Ok(AiConfigResult::Saved(settings)) => {
                    self.ai_settings = settings.clone();
                    self.ai_settings_draft = settings;
                    self.ai_key_input.clear();
                    self.ai_config_status = "AI configuration saved.".into();
                }
                Err(error) => self.ai_config_status = error,
            }
        }

        let ai_result = match self.ai_request.as_ref().map(Receiver::try_recv) {
            Some(Ok(result)) => Some(result),
            Some(Err(TryRecvError::Disconnected)) => {
                Some(Err("AI request stopped unexpectedly.".into()))
            }
            Some(Err(TryRecvError::Empty)) | None => None,
        };
        if let Some(result) = ai_result {
            self.ai_request = None;
            self.ai_answer = match result {
                Ok(answer) => answer,
                Err(error) => format!("AI request failed: {error}"),
            };
        }

        let install_result = match self.update_install.as_ref().map(Receiver::try_recv) {
            Some(Ok(result)) => Some(result),
            Some(Err(TryRecvError::Disconnected)) => {
                Some(Err("Update installation stopped unexpectedly.".into()))
            }
            Some(Err(TryRecvError::Empty)) | None => None,
        };
        if let Some(result) = install_result {
            self.update_install = None;
            self.update_message = Some(match result {
                Ok(message) => format!("{message}. Restart DSweep to use the new version."),
                Err(error) => format!("Update failed: {error}"),
            });
        }
    }

    fn start_ai_request(&mut self) {
        let files = self.ai_files();
        if files.is_empty() {
            self.ai_answer = "Run a scan before asking AI.".into();
            return;
        }

        let settings = self.ai_settings.clone();
        let question = self.ai_question.clone();
        self.ai_request_summary = format!(
            "AI request uses metadata for {} file(s) and targets {}.",
            files.len(),
            settings.base_url
        );
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let result = config::get_api_key(&settings.base_url).and_then(|key| {
                let key = key.ok_or_else(|| "Configure an API key first.".to_string())?;
                ai::ask_ai(&settings, &key, &question, &files)
            });
            let _ = sender.send(result);
        });
        self.ai_answer.clear();
        self.ai_request = Some(receiver);
    }

    fn start_key_status_check(&mut self) {
        let base_url = self.ai_settings.base_url.clone();
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let result = config::get_api_key(&base_url).map(|key| {
                AiConfigResult::KeyStatus(if key.is_some() {
                    "API key is stored in the OS keyring.".into()
                } else {
                    "No API key is stored yet.".into()
                })
            });
            let _ = sender.send(result);
        });
        self.ai_config_status = "Checking the OS keyring...".into();
        self.ai_config_task = Some(receiver);
    }

    fn start_ai_config_save(&mut self) {
        let current = self.ai_settings.clone();
        let draft = self.ai_settings_draft.clone();
        let new_key = self.ai_key_input.clone();
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let result =
                save_ai_configuration(&current, draft, &new_key).map(AiConfigResult::Saved);
            let _ = sender.send(result);
        });
        self.ai_config_status = "Saving AI configuration...".into();
        self.ai_config_task = Some(receiver);
    }

    fn start_api_key_delete(&mut self) {
        let base_url = self.ai_settings.base_url.clone();
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let result = config::delete_api_key(&base_url)
                .map(|()| AiConfigResult::KeyStatus("Stored API key deleted.".into()));
            let _ = sender.send(result);
        });
        self.ai_config_status = "Deleting the stored API key...".into();
        self.ai_config_task = Some(receiver);
    }

    fn ai_files(&self) -> Vec<AiFile> {
        let indices: Vec<usize> = if self.selected.is_empty() {
            self.visible.iter().copied().take(100).collect()
        } else {
            self.files
                .iter()
                .enumerate()
                .filter_map(|(index, file)| self.selected.contains(&file.path).then_some(index))
                .take(100)
                .collect()
        };

        indices
            .into_iter()
            .map(|index| {
                let file = &self.files[index];
                let category = file_tags(file);
                AiFile {
                    path: file.path.to_string_lossy().into_owned(),
                    size: file.size,
                    category: if category.is_empty() {
                        "OTHER".into()
                    } else {
                        category
                    },
                    modified_unix: file.modified_unix,
                }
            })
            .collect()
    }

    fn start_update_install(&mut self, release: ReleaseInfo) {
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let _ = sender.send(update::download_verify_and_install(&release));
        });
        self.update_install = Some(receiver);
        self.update_message = None;
        self.show_update_prompt = false;
    }

    fn refresh_visible(&mut self) {
        let query = self.search.to_lowercase();
        let filter = self.filter;
        self.visible = self
            .files
            .iter()
            .enumerate()
            .filter_map(|(index, file)| {
                let category_match = match filter {
                    Filter::All => true,
                    Filter::Hidden => file.hidden,
                    Filter::Logs => file.log,
                    Filter::Cache => file.cache,
                    Filter::Large => file.large,
                };
                (category_match
                    && (query.is_empty() || self.normalized_paths[index].contains(&query)))
                .then_some(index)
            })
            .collect();
    }

    fn selected_size(&self) -> u64 {
        self.files
            .iter()
            .filter(|file| self.selected.contains(&file.path))
            .map(|file| file.size)
            .sum()
    }

    fn move_selected_to_trash(&mut self) {
        let Some(root) = self.scanned_root.as_deref() else {
            self.status = "Run a scan before moving files to Trash.".into();
            return;
        };
        let selected: Vec<FileEntry> = self
            .files
            .iter()
            .filter(|file| self.selected.contains(&file.path))
            .cloned()
            .collect();
        let mut removed = HashSet::new();
        let mut removed_bytes = 0_u64;
        let mut failures = Vec::new();

        for file in selected {
            match safe_trash(root, &file) {
                Ok(()) => {
                    removed_bytes = removed_bytes.saturating_add(file.size);
                    removed.insert(file.path);
                }
                Err(error) => failures.push(error),
            }
        }

        let removed_count = removed.len();
        self.files.retain(|file| !removed.contains(&file.path));
        self.normalized_paths = self
            .files
            .iter()
            .map(|file| file.path.to_string_lossy().to_lowercase())
            .collect();
        self.scanned_files = self.scanned_files.saturating_sub(removed_count as u64);
        self.total_bytes = self.total_bytes.saturating_sub(removed_bytes);
        self.refresh_visible();
        self.selected.clear();
        self.confirm_trash = false;
        self.status = if failures.is_empty() {
            format!("Moved {removed_count} file(s) to Trash.")
        } else {
            format!(
                "Moved {removed_count} file(s); {} failed. {}",
                failures.len(),
                failures.join(" | ")
            )
        };
    }

    fn sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("filters")
            .resizable(false)
            .default_width(190.0)
            .frame(egui::Frame::new().fill(PANEL).inner_margin(18))
            .show(ctx, |ui| {
                ui.label(RichText::new("DS").size(30.0).strong().color(ACCENT));
                ui.label(RichText::new("Sweep safely.").size(18.0).strong());
                ui.add_space(22.0);
                ui.label(RichText::new("VIEW").small().color(MUTED));
                ui.add_space(6.0);
                for (filter, label) in Filter::ALL {
                    if ui.selectable_label(self.filter == filter, label).clicked() {
                        self.filter = filter;
                        self.refresh_visible();
                    }
                }

                ui.add_space(24.0);
                ui.label(RichText::new("SCAN TOTAL").small().color(MUTED));
                ui.label(
                    RichText::new(human_size(self.total_bytes))
                        .size(24.0)
                        .strong(),
                );
                ui.label(format!("{} files", self.scanned_files));
                if self.errors > 0 {
                    ui.colored_label(
                        Color32::from_rgb(245, 184, 72),
                        format!("{} unreadable", self.errors),
                    );
                }

                ui.add_space(24.0);
                ui.label(RichText::new("TOOLS").small().color(MUTED));
                if ui.button("AI settings").clicked() {
                    self.ai_settings_draft = self.ai_settings.clone();
                    self.ai_key_input.clear();
                    self.show_ai_settings = true;
                    if self.ai_config_task.is_none() {
                        self.start_key_status_check();
                    }
                }
                if ui
                    .add_enabled(
                        !self.files.is_empty() && self.ai_config_task.is_none(),
                        egui::Button::new("Ask AI"),
                    )
                    .clicked()
                {
                    self.show_ai_advisor = true;
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.label(
                        RichText::new(format!("v{} / Rust / Linux", env!("CARGO_PKG_VERSION")))
                            .small()
                            .color(MUTED),
                    );
                });
            });
    }

    fn main_panel(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(22))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.heading("Disk cleanup without guesswork");
                        ui.label(
                            RichText::new("Inspect first. Move only selected files to Trash.")
                                .color(MUTED),
                        );
                    });
                });
                ui.add_space(18.0);

                ui.label(RichText::new("Folder to scan").strong());
                ui.horizontal(|ui| {
                    let scanning = self.scan.is_some() || self.pending_scan.is_some();
                    let path_width = (ui.available_width() - 190.0).max(180.0);
                    ui.add_enabled(
                        !scanning,
                        egui::TextEdit::singleline(&mut self.root_input).desired_width(path_width),
                    );
                    if ui
                        .add_enabled(!scanning, egui::Button::new("Home"))
                        .clicked()
                        && let Some(home) = std::env::var_os("HOME")
                    {
                        self.root_input = PathBuf::from(home).display().to_string();
                    }
                    let scan_label = if self.pending_scan.is_some() {
                        "Confirm HDD"
                    } else if self.scan.is_some() {
                        "Scanning..."
                    } else {
                        "Scan now"
                    };
                    if ui
                        .add_enabled(!scanning, egui::Button::new(scan_label).fill(ACCENT))
                        .clicked()
                    {
                        self.request_scan();
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Large file threshold:");
                    ui.add(
                        egui::DragValue::new(&mut self.threshold_mb)
                            .range(1..=1_000_000)
                            .suffix(" MB"),
                    );
                    ui.label(
                        RichText::new("Applied on the next scan")
                            .small()
                            .color(MUTED),
                    );
                    ui.separator();
                    ui.add_enabled_ui(self.scan.is_none() && self.pending_scan.is_none(), |ui| {
                        ui.checkbox(&mut self.multithreaded, "Multithreaded scan");
                    });
                });

                ui.add_space(14.0);
                ui.separator();
                ui.add_space(10.0);

                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} results", self.visible.len())).strong());
                    ui.add_space(12.0);
                    let search_response = ui.add(
                        egui::TextEdit::singleline(&mut self.search)
                            .hint_text("Filter by path...")
                            .desired_width(260.0),
                    );
                    if search_response.changed() {
                        self.refresh_visible();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let count = self.selected.len();
                        let size = human_size(self.selected_size());
                        if ui
                            .add_enabled(
                                count > 0,
                                egui::Button::new(format!("Move {count} to Trash / {size}"))
                                    .fill(ACCENT),
                            )
                            .clicked()
                        {
                            self.confirm_trash = true;
                        }
                    });
                });
                ui.add_space(8.0);

                let files = &self.files;
                let visible = &self.visible;
                let selected = &mut self.selected;
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show_rows(ui, 38.0, visible.len(), |ui, rows| {
                        for row in rows {
                            let file = &files[visible[row]];
                            let path = file.path.clone();
                            let size = file.size;
                            let tags = file_tags(file);
                            let mut checked = selected.contains(&path);
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut checked, "").changed() {
                                    if checked {
                                        selected.insert(path.clone());
                                    } else {
                                        selected.remove(&path);
                                    }
                                }
                                ui.label(
                                    RichText::new(human_size(size))
                                        .monospace()
                                        .strong()
                                        .color(ACCENT),
                                );
                                ui.label(RichText::new(tags).small().color(MUTED));
                                ui.add(
                                    egui::Label::new(path.display().to_string())
                                        .truncate()
                                        .selectable(true),
                                );
                            });
                            ui.separator();
                        }
                    });

                ui.separator();
                ui.label(RichText::new(&self.status).small().color(MUTED));
                if let Some(message) = &self.update_message {
                    ui.label(RichText::new(message).small().color(MUTED));
                }
            });
    }

    fn confirmation(&mut self, ctx: &egui::Context) {
        if !self.confirm_trash {
            return;
        }
        egui::Window::new("Move files to Trash?")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(format!(
                    "{} selected file(s), {} total.",
                    self.selected.len(),
                    human_size(self.selected_size())
                ));
                ui.label("Files remain recoverable from the desktop Trash.");
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        self.confirm_trash = false;
                    }
                    if ui
                        .add(egui::Button::new("Move to Trash").fill(ACCENT))
                        .clicked()
                    {
                        self.move_selected_to_trash();
                    }
                });
            });
    }

    fn hdd_confirmation(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.pending_scan.clone() else {
            return;
        };

        egui::Window::new("HDD detected")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("Do you want DSweep to scan these HDD mount(s)?");
                ui.add_space(8.0);
                for hdd in &pending.hdds {
                    ui.label(format!("{} ({})", hdd.mount_point.display(), hdd.device));
                }
                ui.add_space(8.0);
                ui.label(
                    RichText::new(if self.multithreaded {
                        "The selected mode is multithreaded."
                    } else {
                        "The selected mode is single-threaded."
                    })
                    .small()
                    .color(MUTED),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.button("Skip HDD").clicked() {
                        self.pending_scan = None;
                        match exclusions_after_skipping_hdds(&pending.hdds) {
                            Some(excluded) => {
                                self.begin_scan(pending.root.clone(), excluded);
                            }
                            None => {
                                self.status =
                                    "Scan cancelled because the selected folder is on an HDD."
                                        .into();
                            }
                        }
                    }
                    if ui.add(egui::Button::new("Scan HDD").fill(ACCENT)).clicked() {
                        self.begin_scan(pending.root.clone(), Vec::new());
                    }
                });
            });
    }

    fn ai_settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_ai_settings {
            return;
        }

        let mut open = true;
        egui::Window::new("AI configuration")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(520.0)
            .show(ctx, |ui| {
                ui.label("Connect your own OpenAI-compatible provider or private proxy.");
                ui.add_space(8.0);
                ui.label(RichText::new("Base URL / proxy").strong());
                ui.add(
                    egui::TextEdit::singleline(&mut self.ai_settings_draft.base_url)
                        .desired_width(f32::INFINITY)
                        .hint_text("https://api.openai.com/v1"),
                );
                ui.label(RichText::new("Model").strong());
                ui.add(
                    egui::TextEdit::singleline(&mut self.ai_settings_draft.model)
                        .desired_width(f32::INFINITY)
                        .hint_text("Provider model ID"),
                );
                ui.label(RichText::new("API key").strong());
                ui.add(
                    egui::TextEdit::singleline(&mut self.ai_key_input)
                        .password(true)
                        .desired_width(f32::INFINITY)
                        .hint_text("Leave blank to keep the stored key"),
                );
                ui.label(
                    RichText::new("The key is stored only in the OS keyring, never ai.json.")
                        .small()
                        .color(MUTED),
                );
                ui.label(
                    RichText::new(format!(
                        "Stored-key actions apply to the saved provider: {}",
                        self.ai_settings.base_url
                    ))
                    .small()
                    .color(MUTED),
                );
                ui.add_space(8.0);
                ui.label(RichText::new(&self.ai_config_status).small().color(MUTED));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let idle = self.ai_config_task.is_none() && self.ai_request.is_none();
                    if ui
                        .add_enabled(idle, egui::Button::new("Save").fill(ACCENT))
                        .clicked()
                    {
                        self.start_ai_config_save();
                    }
                    if ui
                        .add_enabled(idle, egui::Button::new("Delete key for saved provider"))
                        .clicked()
                    {
                        self.start_api_key_delete();
                    }
                });
            });
        self.show_ai_settings = open;
        if !open {
            self.ai_key_input.clear();
            self.ai_settings_draft = self.ai_settings.clone();
        }
    }

    fn ai_advisor_window(&mut self, ctx: &egui::Context) {
        if !self.show_ai_advisor {
            return;
        }

        let mut open = true;
        egui::Window::new("Ask AI about scan results")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([680.0, 520.0])
            .show(ctx, |ui| {
                if self.ai_request.is_some() {
                    ui.label(&self.ai_request_summary);
                } else {
                    let count = if self.selected.is_empty() {
                        self.visible.len().min(100)
                    } else {
                        self.selected.len().min(100)
                    };
                    ui.label(format!(
                        "Ready to send metadata for {count} {} file(s) to {}, never file contents.",
                        if self.selected.is_empty() {
                            "visible"
                        } else {
                            "selected"
                        },
                        self.ai_settings.base_url
                    ));
                }
                ui.label(
                    RichText::new("AI advice is informational and cannot select or delete files.")
                        .small()
                        .color(MUTED),
                );
                ui.add_space(8.0);
                ui.add_enabled(
                    self.ai_request.is_none(),
                    egui::TextEdit::multiline(&mut self.ai_question)
                        .desired_width(f32::INFINITY)
                        .desired_rows(3),
                );
                if ui
                    .add_enabled(
                        self.ai_request.is_none()
                            && self.ai_config_task.is_none()
                            && !self.files.is_empty(),
                        egui::Button::new("Ask AI").fill(ACCENT),
                    )
                    .clicked()
                {
                    self.start_ai_request();
                }
                if self.ai_request.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Waiting for the configured AI provider...");
                    });
                }
                if !self.ai_answer.is_empty() {
                    ui.separator();
                    ui.label(RichText::new(&self.ai_request_summary).small().color(MUTED));
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .show(ui, |ui| {
                            ui.add(egui::Label::new(&self.ai_answer).wrap().selectable(true));
                        });
                }
            });
        self.show_ai_advisor = open;
    }

    fn update_prompt_window(&mut self, ctx: &egui::Context) {
        if !self.show_update_prompt {
            return;
        }
        let Some(release) = self.available_update.clone() else {
            self.show_update_prompt = false;
            return;
        };

        egui::Window::new("DSweep update available")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(format!(
                    "DSweep {} is available. You are running {}.",
                    release.version,
                    env!("CARGO_PKG_VERSION")
                ));
                ui.hyperlink_to("View release notes", &release.page_url);
                ui.add_space(10.0);
                ui.checkbox(
                    &mut self.install_update_selected,
                    format!("Install DSweep {} now", release.version),
                );
                ui.label(
                    RichText::new("Nothing is downloaded unless this box is checked.")
                        .small()
                        .color(MUTED),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.button("Not now").clicked() {
                        self.show_update_prompt = false;
                    }
                    if ui.add(egui::Button::new("Continue").fill(ACCENT)).clicked() {
                        if self.install_update_selected {
                            self.start_update_install(release.clone());
                        } else {
                            self.show_update_prompt = false;
                        }
                    }
                });
            });
    }

    fn update_progress_window(&mut self, ctx: &egui::Context) {
        if self.update_install.is_none() {
            return;
        }
        egui::Window::new("Installing update")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Downloading, verifying, and waiting for system authorization...");
                });
            });
    }
}

impl eframe::App for DSweepApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_scan();
        self.poll_background();
        self.sidebar(ctx);
        self.main_panel(ctx);
        self.hdd_confirmation(ctx);
        self.confirmation(ctx);
        self.ai_settings_window(ctx);
        self.ai_advisor_window(ctx);
        self.update_prompt_window(ctx);
        self.update_progress_window(ctx);
        if self.scan.is_some()
            || self.ai_request.is_some()
            || self.ai_config_task.is_some()
            || self.update_check.is_some()
            || self.update_install.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}

fn save_ai_configuration(
    current: &AiSettings,
    mut draft: AiSettings,
    new_key: &str,
) -> Result<AiSettings, String> {
    draft.base_url = draft.base_url.trim().trim_end_matches('/').to_string();
    draft.model = draft.model.trim().to_string();
    ai::validate_base_url(&draft.base_url)?;
    if draft.model.trim().is_empty() {
        return Err("AI model cannot be empty".into());
    }
    let current_base_url = current.base_url.trim().trim_end_matches('/');
    if draft.base_url != current_base_url && new_key.is_empty() {
        return Err("Enter a new API key when changing the AI provider URL.".into());
    }

    if new_key.is_empty() {
        draft.save()?;
        return Ok(draft);
    }

    let previous_key = config::get_api_key(&draft.base_url)?;
    config::set_api_key(&draft.base_url, new_key)?;
    if let Err(save_error) = draft.save() {
        let rollback = match previous_key {
            Some(key) => config::set_api_key(&draft.base_url, &key),
            None => config::delete_api_key(&draft.base_url),
        };
        return Err(match rollback {
            Ok(()) => save_error,
            Err(rollback_error) => {
                format!("{save_error}; API key rollback also failed: {rollback_error}")
            }
        });
    }
    Ok(draft)
}

fn safe_trash(root: &Path, file: &FileEntry) -> Result<(), String> {
    let path = &file.path;
    let metadata = path
        .symlink_metadata()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if !metadata.file_type().is_file() {
        return Err(format!("{} is no longer a regular file", path.display()));
    }
    if metadata.dev() != file.device || metadata.ino() != file.inode {
        return Err(format!("{} changed after the scan", path.display()));
    }

    let canonical = path
        .canonicalize()
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if !canonical.starts_with(root) {
        return Err(format!("{} is outside the scanned folder", path.display()));
    }
    trash::delete(&canonical).map_err(|error| format!("{}: {error}", path.display()))
}

fn file_tags(file: &FileEntry) -> String {
    let mut tags = Vec::with_capacity(4);
    if file.hidden {
        tags.push("HIDDEN");
    }
    if file.log {
        tags.push("LOG");
    }
    if file.cache {
        tags.push("CACHE");
    }
    if file.large {
        tags.push("LARGE");
    }
    tags.join(" / ")
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn exclusions_after_skipping_hdds(hdds: &[HddMount]) -> Option<Vec<PathBuf>> {
    (!hdds.iter().any(|hdd| hdd.covers_root))
        .then(|| hdds.iter().map(|hdd| hdd.mount_point.clone()).collect())
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        os::unix::fs::MetadataExt,
        path::Path,
        time::{SystemTime, UNIX_EPOCH},
    };

    use super::{FileEntry, HddMount, exclusions_after_skipping_hdds, human_size, safe_trash};

    #[test]
    fn formats_sizes() {
        assert_eq!(human_size(42), "42 B");
        assert_eq!(human_size(1_048_576), "1.0 MB");
    }

    #[test]
    fn refuses_to_trash_a_file_outside_the_scanned_root() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock must be valid")
            .as_nanos();
        let base = std::env::temp_dir().join(format!("dsweep-safety-{unique}"));
        let root = base.join("root");
        let outside = base.join("outside.txt");
        fs::create_dir_all(&root).expect("create scan root");
        fs::write(&outside, b"keep").expect("create outside file");

        let entry = entry_for(&outside);
        let error = safe_trash(&root, &entry).expect_err("outside file must be refused");

        assert!(error.contains("outside the scanned folder"));
        assert!(outside.exists());
        fs::remove_dir_all(base).expect("clean fixture");
    }

    #[test]
    fn refuses_a_file_replaced_after_scanning() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock must be valid")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("dsweep-swap-{unique}"));
        let path = root.join("candidate.log");
        fs::create_dir_all(&root).expect("create scan root");
        fs::write(&path, b"reviewed").expect("create candidate");
        let entry = entry_for(&path);
        fs::rename(&path, root.join("original.log")).expect("move original candidate");
        fs::write(&path, b"replacement").expect("create replacement");

        let error = safe_trash(&root, &entry).expect_err("replacement must be refused");

        assert!(error.contains("changed after the scan"));
        assert!(path.exists());
        fs::remove_dir_all(root).expect("clean fixture");
    }

    #[test]
    fn skipping_nested_hdds_returns_exclusions_but_root_hdd_cancels() {
        let nested = HddMount {
            mount_point: "/media/archive".into(),
            device: "/dev/sdb1".into(),
            covers_root: false,
        };
        assert_eq!(
            exclusions_after_skipping_hdds(std::slice::from_ref(&nested)),
            Some(vec![nested.mount_point])
        );

        let root = HddMount {
            mount_point: "/media/archive".into(),
            device: "/dev/sdb1".into(),
            covers_root: true,
        };
        assert_eq!(exclusions_after_skipping_hdds(&[root]), None);
    }

    fn entry_for(path: &Path) -> FileEntry {
        let metadata = path.metadata().expect("fixture metadata");
        FileEntry {
            path: path.to_path_buf(),
            size: metadata.len(),
            device: metadata.dev(),
            inode: metadata.ino(),
            modified_unix: metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs()),
            hidden: false,
            log: false,
            cache: false,
            large: false,
        }
    }
}
