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
use eframe::egui::{self, Color32, RichText, Stroke};
use scanner::{FileEntry, ScanOptions, ScanResult};
use storage::HddMount;
use update::ReleaseInfo;

const ACCENT: Color32 = Color32::from_rgb(255, 82, 45);
const ACCENT_SOFT: Color32 = Color32::from_rgb(74, 37, 30);
const BG: Color32 = Color32::from_rgb(13, 16, 18);
const PANEL: Color32 = Color32::from_rgb(20, 24, 27);
const CARD: Color32 = Color32::from_rgb(25, 30, 34);
const BORDER: Color32 = Color32::from_rgb(48, 55, 60);
const MUTED: Color32 = Color32::from_rgb(143, 153, 160);
const TEXT: Color32 = Color32::from_rgb(238, 241, 242);
const WARNING: Color32 = Color32::from_rgb(245, 184, 72);
const SUCCESS: Color32 = Color32::from_rgb(83, 201, 140);

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("io.github.doanhnguyen1311.dsweep")
            .with_inner_size([1280.0, 800.0])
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
        visuals.window_stroke = Stroke::new(1.0_f32, BORDER);
        visuals.override_text_color = Some(TEXT);
        visuals.selection.bg_fill = ACCENT;
        visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
        visuals.widgets.active.bg_fill = ACCENT;
        visuals.widgets.active.corner_radius = egui::CornerRadius::same(8);
        visuals.widgets.hovered.bg_fill = ACCENT_SOFT;
        visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(8);
        visuals.widgets.inactive.weak_bg_fill = CARD;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
        visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(8);
        visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(8);
        cc.egui_ctx.set_visuals(visuals);

        let mut style = (*cc.egui_ctx.style()).clone();
        style.spacing.item_spacing = egui::vec2(10.0, 10.0);
        style.spacing.button_padding = egui::vec2(12.0, 8.0);
        if let Some(font) = style.text_styles.get_mut(&egui::TextStyle::Heading) {
            font.size = 28.0;
        }
        cc.egui_ctx.set_style(style);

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

    fn filter_count(&self, filter: Filter) -> usize {
        self.files
            .iter()
            .filter(|file| match filter {
                Filter::All => true,
                Filter::Hidden => file.hidden,
                Filter::Logs => file.log,
                Filter::Cache => file.cache,
                Filter::Large => file.large,
            })
            .count()
    }

    fn sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("filters")
            .resizable(false)
            .exact_width(212.0)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(18, 20))
                    .stroke(Stroke::new(1.0_f32, BORDER)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    egui::Frame::new()
                        .fill(ACCENT)
                        .corner_radius(10)
                        .inner_margin(8)
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("DS")
                                    .size(18.0)
                                    .strong()
                                    .color(Color32::WHITE),
                            );
                        });
                    ui.vertical(|ui| {
                        ui.label(RichText::new("DSweep").size(19.0).strong());
                        ui.label(RichText::new("Storage radar").small().color(MUTED));
                    });
                });

                ui.add_space(28.0);
                section_label(ui, "LIBRARY");
                ui.add_space(4.0);
                for (filter, label) in Filter::ALL {
                    let active = self.filter == filter;
                    let response = egui::Frame::new()
                        .fill(if active {
                            ACCENT_SOFT
                        } else {
                            Color32::TRANSPARENT
                        })
                        .corner_radius(8)
                        .inner_margin(egui::Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let dot = ui.allocate_space(egui::vec2(8.0, 8.0)).1;
                                ui.painter().circle_filled(
                                    dot.center(),
                                    3.5,
                                    if active { ACCENT } else { MUTED },
                                );
                                ui.label(RichText::new(label).strong().color(if active {
                                    TEXT
                                } else {
                                    MUTED
                                }));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(self.filter_count(filter).to_string())
                                                .monospace()
                                                .small()
                                                .color(if active { ACCENT } else { MUTED }),
                                        );
                                    },
                                );
                            });
                        })
                        .response
                        .interact(egui::Sense::click());
                    if response.clicked() {
                        self.filter = filter;
                        self.refresh_visible();
                    }
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.label(
                        RichText::new(format!("v{}  /  Rust + egui", env!("CARGO_PKG_VERSION")))
                            .small()
                            .color(MUTED),
                    );
                    ui.add_space(8.0);
                    if ui
                        .add_sized(
                            [ui.available_width(), 36.0],
                            egui::Button::new("AI settings"),
                        )
                        .clicked()
                    {
                        self.ai_settings_draft = self.ai_settings.clone();
                        self.ai_key_input.clear();
                        self.show_ai_settings = true;
                        if self.ai_config_task.is_none() {
                            self.start_key_status_check();
                        }
                    }
                    let ai_enabled = !self.files.is_empty() && self.ai_config_task.is_none();
                    let width = ui.available_width();
                    let ai_button = if ai_enabled {
                        egui::Button::new("Open AI advisor").fill(ACCENT)
                    } else {
                        egui::Button::new("AI advisor after scan")
                    }
                    .min_size(egui::vec2(width, 38.0));
                    if ui.add_enabled(ai_enabled, ai_button).clicked() {
                        self.show_ai_advisor = true;
                    }
                    ui.add_space(18.0);
                    section_label(ui, "TOOLS");
                });
            });
    }

    fn main_panel(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(egui::Margin::symmetric(24, 20)),
            )
            .show(ctx, |ui| {
                paint_background_grid(ui);

                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("STORAGE OVERVIEW")
                                .small()
                                .strong()
                                .color(ACCENT),
                        );
                        ui.heading("See what is taking space.");
                        ui.label(
                            RichText::new(
                                "Scan locally. Review clearly. Move only selected files to Trash.",
                            )
                            .color(MUTED),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                        let (label, color) = if self.scan.is_some() {
                            ("SCANNING", WARNING)
                        } else if self.files.is_empty() {
                            ("READY", MUTED)
                        } else {
                            ("SCAN COMPLETE", SUCCESS)
                        };
                        status_pill(ui, label, color);
                    });
                });
                ui.add_space(16.0);

                self.update_banner(ui);

                let visible_bytes = self
                    .visible
                    .iter()
                    .map(|&index| self.files[index].size)
                    .sum();
                let selected_bytes = self.selected_size();
                ui.columns(3, |columns| {
                    metric_card(
                        &mut columns[0],
                        "SCANNED",
                        &human_size(self.total_bytes),
                        &format!("{} files indexed", self.scanned_files),
                        ACCENT,
                    );
                    metric_card(
                        &mut columns[1],
                        "IN CURRENT VIEW",
                        &human_size(visible_bytes),
                        &format!("{} matching files", self.visible.len()),
                        WARNING,
                    );
                    metric_card(
                        &mut columns[2],
                        "SELECTED",
                        &human_size(selected_bytes),
                        &format!("{} ready for Trash", self.selected.len()),
                        SUCCESS,
                    );
                });
                ui.add_space(12.0);

                egui::Frame::new()
                    .fill(CARD)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .corner_radius(12)
                    .inner_margin(16)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new("SCAN TARGET").small().strong().color(MUTED),
                                );
                                ui.label(
                                    RichText::new("Choose where DSweep should look")
                                        .size(16.0)
                                        .strong(),
                                );
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.add_enabled_ui(
                                        self.scan.is_none() && self.pending_scan.is_none(),
                                        |ui| {
                                            ui.checkbox(&mut self.multithreaded, "Multithreaded");
                                        },
                                    );
                                    ui.separator();
                                    ui.add(
                                        egui::DragValue::new(&mut self.threshold_mb)
                                            .range(1..=1_000_000)
                                            .suffix(" MB"),
                                    );
                                    ui.label(RichText::new("Large at").small().color(MUTED));
                                },
                            );
                        });
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            let scanning = self.scan.is_some() || self.pending_scan.is_some();
                            let path_width = (ui.available_width() - 192.0).max(180.0);
                            ui.add_enabled(
                                !scanning,
                                egui::TextEdit::singleline(&mut self.root_input)
                                    .desired_width(path_width)
                                    .hint_text("/home/user"),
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
                                "Start scan"
                            };
                            if ui
                                .add_enabled(
                                    !scanning,
                                    egui::Button::new(scan_label)
                                        .fill(ACCENT)
                                        .min_size(egui::vec2(102.0, 34.0)),
                                )
                                .clicked()
                            {
                                self.request_scan();
                            }
                        });
                    });
                ui.add_space(16.0);

                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("SCAN RESULTS").small().strong().color(ACCENT));
                        ui.label(
                            RichText::new(format!("{} files in view", self.visible.len()))
                                .size(18.0)
                                .strong(),
                        );
                    });
                    let search_response = ui.add(
                        egui::TextEdit::singleline(&mut self.search)
                            .hint_text("Search paths...")
                            .desired_width(240.0),
                    );
                    if search_response.changed() {
                        self.refresh_visible();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let count = self.selected.len();
                        let size = human_size(self.selected_size());
                        let button = if count > 0 {
                            egui::Button::new(format!("Move {count} to Trash  /  {size}"))
                                .fill(ACCENT)
                        } else {
                            egui::Button::new("Select files to move to Trash")
                        };
                        if ui.add_enabled(count > 0, button).clicked() {
                            self.confirm_trash = true;
                        }
                    });
                });
                ui.add_space(10.0);

                egui::Frame::new()
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .corner_radius(10)
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        let compact = ui.available_width() < 620.0;
                        ui.horizontal(|ui| {
                            ui.add_space(30.0);
                            ui.label(RichText::new("FILE").small().strong().color(MUTED));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.add_sized(
                                        [88.0, 18.0],
                                        egui::Label::new(
                                            RichText::new("SIZE").small().strong().color(MUTED),
                                        ),
                                    );
                                    if !compact {
                                        ui.add_sized(
                                            [100.0, 18.0],
                                            egui::Label::new(
                                                RichText::new("TYPE").small().strong().color(MUTED),
                                            ),
                                        );
                                        ui.add_sized(
                                            [100.0, 18.0],
                                            egui::Label::new(
                                                RichText::new("WEIGHT")
                                                    .small()
                                                    .strong()
                                                    .color(MUTED),
                                            ),
                                        );
                                    }
                                },
                            );
                        });
                    });
                ui.add_space(4.0);

                let files = &self.files;
                let visible = &self.visible;
                let selected = &mut self.selected;
                let largest = visible
                    .iter()
                    .map(|&index| files[index].size)
                    .max()
                    .unwrap_or(1);
                if visible.is_empty() {
                    empty_results(ui, self.scan.is_some());
                } else {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show_rows(ui, 56.0, visible.len(), |ui, rows| {
                            for row in rows {
                                let file = &files[visible[row]];
                                let path = file.path.clone();
                                let size = file.size;
                                let tags = file_tags(file);
                                let mut checked = selected.contains(&path);
                                let row_fill = if checked { ACCENT_SOFT } else { CARD };
                                egui::Frame::new()
                                    .fill(row_fill)
                                    .stroke(Stroke::new(
                                        1.0_f32,
                                        if checked { ACCENT } else { BORDER },
                                    ))
                                    .corner_radius(8)
                                    .inner_margin(egui::Margin::symmetric(10, 7))
                                    .show(ui, |ui| {
                                        let compact = ui.available_width() < 620.0;
                                        ui.horizontal(|ui| {
                                            if ui.checkbox(&mut checked, "").changed() {
                                                if checked {
                                                    selected.insert(path.clone());
                                                } else {
                                                    selected.remove(&path);
                                                }
                                            }
                                            let reserved = if compact { 105.0 } else { 320.0 };
                                            let path_width =
                                                (ui.available_width() - reserved).max(120.0);
                                            ui.allocate_ui(egui::vec2(path_width, 38.0), |ui| {
                                                ui.vertical(|ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(file_name(&path))
                                                                .strong(),
                                                        )
                                                        .truncate()
                                                        .selectable(true),
                                                    );
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(parent_path(&path))
                                                                .small()
                                                                .color(MUTED),
                                                        )
                                                        .truncate()
                                                        .selectable(true),
                                                    );
                                                });
                                            });
                                            if !compact {
                                                ui.add(
                                                    egui::ProgressBar::new(
                                                        size as f32 / largest as f32,
                                                    )
                                                    .desired_width(90.0)
                                                    .fill(file_color(file)),
                                                );
                                                tag_badge(
                                                    ui,
                                                    if tags.is_empty() { "OTHER" } else { &tags },
                                                    file_color(file),
                                                );
                                            }
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.add_sized(
                                                        [88.0, 24.0],
                                                        egui::Label::new(
                                                            RichText::new(human_size(size))
                                                                .monospace()
                                                                .strong()
                                                                .color(TEXT),
                                                        ),
                                                    );
                                                },
                                            );
                                        });
                                    });
                                ui.add_space(4.0);
                            }
                        });
                }

                ui.add_space(4.0);
                egui::Frame::new()
                    .fill(PANEL)
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let color = if self.errors > 0 { WARNING } else { SUCCESS };
                            let rect = ui.allocate_space(egui::vec2(8.0, 8.0)).1;
                            ui.painter().circle_filled(rect.center(), 3.0, color);
                            ui.label(RichText::new(&self.status).small().color(MUTED));
                        });
                    });
                if let Some(message) = &self.update_message {
                    ui.colored_label(WARNING, RichText::new(message).small());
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
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .corner_radius(14)
                    .inner_margin(20),
            )
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(RichText::new("FINAL REVIEW").small().strong().color(ACCENT));
                ui.label(
                    RichText::new(format!(
                        "{} files  /  {}",
                        self.selected.len(),
                        human_size(self.selected_size())
                    ))
                    .size(24.0)
                    .strong(),
                );
                ui.label(
                    RichText::new("Files remain recoverable from the desktop Trash.").color(MUTED),
                );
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
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0_f32, WARNING))
                    .corner_radius(14)
                    .inner_margin(20),
            )
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("ROTATIONAL STORAGE")
                        .small()
                        .strong()
                        .color(WARNING),
                );
                ui.label(RichText::new("HDD mounts detected").size(23.0).strong());
                ui.label(
                    RichText::new("Choose whether these slower drives should be included.")
                        .color(MUTED),
                );
                ui.add_space(8.0);
                for hdd in &pending.hdds {
                    egui::Frame::new()
                        .fill(CARD)
                        .stroke(Stroke::new(1.0_f32, BORDER))
                        .corner_radius(8)
                        .inner_margin(10)
                        .show(ui, |ui| {
                            ui.label(RichText::new(hdd.mount_point.display().to_string()).strong());
                            ui.label(RichText::new(&hdd.device).small().monospace().color(MUTED));
                        });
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
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .corner_radius(14)
                    .inner_margin(20),
            )
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("PRIVATE AI CONNECTION")
                        .small()
                        .strong()
                        .color(ACCENT),
                );
                ui.label(RichText::new("Provider settings").size(23.0).strong());
                ui.label(
                    RichText::new("Connect your own OpenAI-compatible provider or private proxy.")
                        .color(MUTED),
                );
                ui.add_space(14.0);
                section_label(ui, "BASE URL / PROXY");
                ui.add(
                    egui::TextEdit::singleline(&mut self.ai_settings_draft.base_url)
                        .desired_width(f32::INFINITY)
                        .hint_text("https://api.openai.com/v1"),
                );
                section_label(ui, "MODEL");
                ui.add(
                    egui::TextEdit::singleline(&mut self.ai_settings_draft.model)
                        .desired_width(f32::INFINITY)
                        .hint_text("Provider model ID"),
                );
                section_label(ui, "API KEY");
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

    fn ai_advisor_panel(&mut self, ctx: &egui::Context) {
        if !self.show_ai_advisor {
            return;
        }

        egui::SidePanel::right("ai_advisor")
            .resizable(true)
            .default_width(340.0)
            .width_range(280.0..=480.0)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .inner_margin(18),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("AI ADVISOR").small().strong().color(ACCENT));
                        ui.label(RichText::new("Ask about this scan").size(20.0).strong());
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                        if ui.button("Close").clicked() {
                            self.show_ai_advisor = false;
                        }
                    });
                });
                ui.add_space(12.0);
                egui::Frame::new()
                    .fill(CARD)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .corner_radius(10)
                    .inner_margin(12)
                    .show(ui, |ui| {
                        ui.label(RichText::new("PRIVACY").small().strong().color(SUCCESS));
                        ui.label(
                            RichText::new("Metadata only. No file contents. No automatic actions.")
                                .small()
                                .color(MUTED),
                        );
                    });
                ui.add_space(12.0);
                if self.ai_request.is_some() {
                    ui.label(RichText::new(&self.ai_request_summary).small().color(MUTED));
                } else {
                    let count = if self.selected.is_empty() {
                        self.visible.len().min(100)
                    } else {
                        self.selected.len().min(100)
                    };
                    ui.label(
                        RichText::new(format!(
                            "Ready: {count} {} file(s) to {}",
                            if self.selected.is_empty() {
                                "visible"
                            } else {
                                "selected"
                            },
                            self.ai_settings.base_url
                        ))
                        .small()
                        .color(MUTED),
                    );
                }
                ui.add_space(8.0);
                ui.label(RichText::new("QUESTION").small().strong().color(MUTED));
                ui.add_enabled(
                    self.ai_request.is_none(),
                    egui::TextEdit::multiline(&mut self.ai_question)
                        .desired_width(f32::INFINITY)
                        .desired_rows(5),
                );
                if ui
                    .add_enabled(
                        self.ai_request.is_none()
                            && self.ai_config_task.is_none()
                            && !self.files.is_empty(),
                        egui::Button::new("Ask AI")
                            .fill(ACCENT)
                            .min_size(egui::vec2(ui.available_width(), 38.0)),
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
                    ui.add_space(10.0);
                    section_label(ui, "ADVICE");
                    ui.label(RichText::new(&self.ai_request_summary).small().color(MUTED));
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            egui::Frame::new()
                                .fill(CARD)
                                .stroke(Stroke::new(1.0_f32, BORDER))
                                .corner_radius(10)
                                .inner_margin(12)
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(&self.ai_answer).wrap().selectable(true),
                                    );
                                });
                        });
                }
            });
    }

    fn update_banner(&mut self, ui: &mut egui::Ui) {
        if !self.show_update_prompt {
            return;
        }
        let Some(release) = self.available_update.clone() else {
            self.show_update_prompt = false;
            return;
        };

        egui::Frame::new()
            .fill(Color32::from_rgb(43, 35, 21))
            .stroke(Stroke::new(1.0_f32, WARNING))
            .corner_radius(10)
            .inner_margin(12)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(format!("DSweep {} is available", release.version))
                                .strong()
                                .color(WARNING),
                        );
                        ui.horizontal(|ui| {
                            ui.checkbox(
                                &mut self.install_update_selected,
                                "Download, verify, and install this update",
                            );
                            ui.hyperlink_to("Release notes", &release.page_url);
                        });
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Dismiss").clicked() {
                            self.show_update_prompt = false;
                        }
                        if ui
                            .add_enabled(
                                self.install_update_selected,
                                egui::Button::new("Update now").fill(ACCENT),
                            )
                            .clicked()
                        {
                            self.start_update_install(release.clone());
                        }
                    });
                });
            });
        ui.add_space(12.0);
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

fn section_label(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).small().strong().color(MUTED));
}

fn empty_results(ui: &mut egui::Ui, scanning: bool) {
    let size = egui::vec2(
        ui.available_width(),
        ui.available_height().clamp(180.0, 300.0),
    );
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::centered_and_justified(egui::Direction::TopDown),
        |ui| {
            egui::Frame::new()
                .fill(CARD)
                .stroke(Stroke::new(1.0_f32, BORDER))
                .corner_radius(14)
                .inner_margin(egui::Margin::symmetric(38, 24))
                .show(ui, |ui| {
                    ui.set_max_width(420.0);
                    if scanning {
                        ui.spinner();
                        ui.label(RichText::new("Mapping your storage...").size(20.0).strong());
                        ui.label(
                            RichText::new("Results will appear here when the scan completes.")
                                .color(MUTED),
                        );
                    } else {
                        status_pill(ui, "LOCAL ONLY", SUCCESS);
                        ui.add_space(6.0);
                        ui.label(RichText::new("No scan results yet").size(21.0).strong());
                        ui.label(
                            RichText::new(
                                "Choose a folder above, select the scan mode, then start scanning.",
                            )
                            .color(MUTED),
                        );
                    }
                });
        },
    );
}

fn metric_card(ui: &mut egui::Ui, label: &str, value: &str, detail: &str, color: Color32) {
    let width = ui.available_width();
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(12)
        .inner_margin(14)
        .show(ui, |ui| {
            ui.set_min_width((width - 28.0).max(80.0));
            ui.set_min_height(76.0);
            ui.horizontal(|ui| {
                let rect = ui.allocate_space(egui::vec2(8.0, 40.0)).1;
                ui.painter().rect_filled(rect, 4.0, color);
                ui.vertical(|ui| {
                    ui.label(RichText::new(label).small().strong().color(MUTED));
                    ui.label(RichText::new(value).size(22.0).strong().color(TEXT));
                    ui.label(RichText::new(detail).small().color(MUTED));
                });
            });
        });
}

fn status_pill(ui: &mut egui::Ui, label: &str, color: Color32) {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(
            color.r(),
            color.g(),
            color.b(),
            28,
        ))
        .stroke(Stroke::new(1.0_f32, color))
        .corner_radius(20)
        .inner_margin(egui::Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let rect = ui.allocate_space(egui::vec2(7.0, 7.0)).1;
                ui.painter().circle_filled(rect.center(), 3.0, color);
                ui.label(RichText::new(label).small().strong().color(color));
            });
        });
}

fn tag_badge(ui: &mut egui::Ui, label: &str, color: Color32) {
    ui.allocate_ui_with_layout(
        egui::vec2(100.0, 26.0),
        egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
        |ui| {
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(
                    color.r(),
                    color.g(),
                    color.b(),
                    24,
                ))
                .stroke(Stroke::new(1.0_f32, color))
                .corner_radius(12)
                .inner_margin(egui::Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(label).small().strong().color(color))
                            .truncate(),
                    );
                });
        },
    );
}

fn file_color(file: &FileEntry) -> Color32 {
    if file.large {
        ACCENT
    } else if file.cache {
        WARNING
    } else if file.log {
        Color32::from_rgb(86, 156, 214)
    } else if file.hidden {
        Color32::from_rgb(180, 130, 220)
    } else {
        MUTED
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn parent_path(path: &Path) -> String {
    path.parent()
        .map(|parent| parent.display().to_string())
        .unwrap_or_default()
}

fn paint_background_grid(ui: &egui::Ui) {
    let mut rect = ui.max_rect();
    rect.max.y = (rect.top() + 250.0).min(rect.bottom());
    let painter = ui.painter();
    let grid = Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 3));
    let step = 48.0;
    let mut x = rect.left();
    while x < rect.right() {
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            grid,
        );
        x += step;
    }
    let mut y = rect.top();
    while y < rect.bottom() {
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            grid,
        );
        y += step;
    }
}

impl eframe::App for DSweepApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_scan();
        self.poll_background();
        self.sidebar(ctx);
        self.ai_advisor_panel(ctx);
        self.main_panel(ctx);
        self.hdd_confirmation(ctx);
        self.confirmation(ctx);
        self.ai_settings_window(ctx);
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
