//! The window: welcome, image source, USB stick, confirm, write progress and
//! done. Laid out and painted by hand so it looks like the official Home
//! Assistant Installer on Windows (same palette, cards, step indicator and
//! pill buttons), with an unattended outcome: the stick it creates asks
//! nothing when it boots.

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::Duration;

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, Painter, Rect, Sense, Stroke, Ui,
};

use crate::drives::{self, DriveInfo};
use crate::offline;
use crate::source::{self, Downloaded, HaosImage, OfflineBundle};
use crate::theme::{self, Palette};
use crate::util;
use crate::widgets::{self, BtnKind, NoticeKind};
use crate::writer;

const HEADER_H: f32 = 64.0;
const FOOTER_H: f32 = 76.0;
const CONTENT_W: f32 = 500.0;
const STEP_LABELS: [&str; 3] = ["Image", "Drive", "Write"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Screen {
    Welcome,
    Source,
    Drive,
    Write,
    Progress,
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ImageOrigin {
    Local,
    Downloaded,
    Offline,
}

#[derive(Clone)]
struct ChosenImage {
    path: PathBuf,
    name: String,
    size: u64,
    #[allow(dead_code)]
    sha256: Option<[u8; 32]>,
    version: Option<String>,
    origin: ImageOrigin,
}

enum DownloadOutcome {
    Online(Downloaded),
    Offline(OfflineBundle),
}

enum DownloadEvent {
    Progress(u64, u64),
    Status(String),
    Done(Result<DownloadOutcome, String>),
}

enum WriteEvent {
    Progress(writer::Progress),
    Done(Result<[u8; 32], String>),
}

pub struct CreatorApp {
    screen: Screen,
    dark: bool,
    repo: String,
    image: Option<ChosenImage>,
    /// Home Assistant OS image that goes into the offline partition.
    offline: Option<HaosImage>,
    download: Option<Receiver<DownloadEvent>>,
    download_offline: bool,
    download_status: String,
    download_progress: Option<(u64, u64)>,
    download_error: Option<String>,
    local_error: Option<String>,
    drives: Vec<DriveInfo>,
    drives_loaded: bool,
    drives_error: Option<String>,
    selected_disk: Option<u32>,
    confirm_open: bool,
    write_rx: Option<Receiver<WriteEvent>>,
    write_progress: Option<writer::Progress>,
    write_error: Option<String>,
    write_done_sha: Option<[u8; 32]>,
    is_admin: bool,
    admin_error: Option<String>,
}

/// Opens the window. `image`, `disk` and `haos` are set when the tool restarts
/// itself as administrator (`--image`, `--disk`, `--haos`), so the chosen
/// image, stick and offline Home Assistant OS image survive the UAC prompt.
pub fn run(repo: String, image: Option<PathBuf>, disk: Option<u32>, haos: Option<PathBuf>) -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Home Assistant Unattended Installer")
            .with_inner_size([980.0, 740.0])
            .with_min_inner_size([880.0, 660.0])
            .with_icon(crate::icon::app_icon()),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "haos-unattended-creator",
        options,
        Box::new(move |cc| Ok(Box::new(CreatorApp::new(cc, repo, image, disk, haos)))),
    )
}

impl CreatorApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        repo: String,
        image: Option<PathBuf>,
        disk: Option<u32>,
        haos: Option<PathBuf>,
    ) -> Self {
        let ctx = &cc.egui_ctx;
        let dark = ctx.system_theme().map(|t| t == egui::Theme::Dark).unwrap_or(false);
        theme::install(ctx, dark);
        let mut app = CreatorApp {
            screen: Screen::Welcome,
            dark,
            repo,
            image: None,
            offline: None,
            download: None,
            download_offline: false,
            download_status: String::new(),
            download_progress: None,
            download_error: None,
            local_error: None,
            drives: Vec::new(),
            drives_loaded: false,
            drives_error: None,
            selected_disk: None,
            confirm_open: false,
            write_rx: None,
            write_progress: None,
            write_error: None,
            write_done_sha: None,
            is_admin: drives::is_admin(),
            admin_error: None,
        };
        // Picked before the restart as administrator: check the image, the
        // offline Home Assistant OS image and the stick again and continue
        // where the user left off.
        let had_image = image.is_some();
        if let Some(path) = image {
            app.load_local(path);
        }
        let mut haos_failed = false;
        if let Some(hpath) = haos {
            match source::load_haos_local(&hpath) {
                Ok(h) => {
                    app.offline = Some(h);
                    if let Some(img) = app.image.as_mut() {
                        img.origin = ImageOrigin::Offline;
                    }
                }
                Err(e) => {
                    // Never continue as an online install when the user chose
                    // the offline one: show the error on the source screen.
                    app.local_error = Some(e);
                    app.offline = None;
                    haos_failed = true;
                }
            }
        }
        if haos_failed {
            app.screen = Screen::Source;
        } else {
            if had_image && app.image.is_some() && disk.is_none() {
                app.screen = Screen::Source;
            }
            if let Some(want) = disk {
                app.refresh_drives();
                if app.drives.iter().any(|d| d.disk_number == want) {
                    app.selected_disk = Some(want);
                }
                if app.image.is_some() {
                    app.screen = if app.selected_disk.is_some() { Screen::Write } else { Screen::Drive };
                }
            }
        }
        app
    }

    fn selected_drive(&self) -> Option<&DriveInfo> {
        let disk = self.selected_disk?;
        self.drives.iter().find(|d| d.disk_number == disk)
    }

    // -----------------------------------------------------------------
    // Background work
    // -----------------------------------------------------------------

    fn poll_jobs(&mut self) {
        let mut dl_events = Vec::new();
        let mut dl_gone = false;
        if let Some(rx) = &self.download {
            loop {
                match rx.try_recv() {
                    Ok(ev) => dl_events.push(ev),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        dl_gone = true;
                        break;
                    }
                }
            }
        }
        for ev in dl_events {
            match ev {
                DownloadEvent::Progress(done, total) => self.download_progress = Some((done, total)),
                DownloadEvent::Status(s) => self.download_status = s,
                DownloadEvent::Done(res) => {
                    self.download = None;
                    self.download_offline = false;
                    self.download_progress = None;
                    self.download_status.clear();
                    match res {
                        Ok(DownloadOutcome::Online(dl)) => {
                            self.image = Some(ChosenImage {
                                path: dl.path,
                                name: source::USB_ASSET.to_string(),
                                size: dl.info.size,
                                sha256: Some(dl.sha256),
                                version: Some(dl.version),
                                origin: ImageOrigin::Downloaded,
                            });
                            self.offline = None;
                            self.download_error = None;
                            self.local_error = None;
                        }
                        Ok(DownloadOutcome::Offline(bundle)) => {
                            self.image = Some(ChosenImage {
                                path: bundle.usb.path,
                                name: source::USB_ASSET.to_string(),
                                size: bundle.usb.info.size,
                                sha256: Some(bundle.usb.sha256),
                                version: Some(bundle.usb.version),
                                origin: ImageOrigin::Offline,
                            });
                            self.offline = Some(bundle.haos);
                            self.download_error = None;
                            self.local_error = None;
                        }
                        Err(e) => {
                            self.download_error = Some(e);
                            self.local_error = None;
                        }
                    }
                }
            }
        }
        if dl_gone && self.download.is_some() {
            self.download = None;
            self.download_offline = false;
            self.download_error = Some("The download stopped unexpectedly. Try again.".to_string());
        }

        let mut w_events = Vec::new();
        let mut w_gone = false;
        if let Some(rx) = &self.write_rx {
            loop {
                match rx.try_recv() {
                    Ok(ev) => w_events.push(ev),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        w_gone = true;
                        break;
                    }
                }
            }
        }
        for ev in w_events {
            match ev {
                WriteEvent::Progress(pr) => self.write_progress = Some(pr),
                WriteEvent::Done(res) => {
                    self.write_rx = None;
                    match res {
                        Ok(hash) => {
                            self.write_done_sha = Some(hash);
                            self.write_error = None;
                            self.screen = Screen::Done;
                        }
                        Err(e) => self.write_error = Some(e),
                    }
                }
            }
        }
        if w_gone && self.write_rx.is_some() {
            self.write_rx = None;
            if self.write_error.is_none() {
                self.write_error = Some("The writer stopped unexpectedly. Try again.".to_string());
            }
        }
    }

    fn refresh_drives(&mut self) {
        self.is_admin = drives::is_admin();
        match drives::list_usb_drives() {
            Ok(list) => {
                self.drives = list;
                self.drives_error = None;
            }
            Err(e) => {
                self.drives = Vec::new();
                self.drives_error = Some(e);
            }
        }
        self.drives_loaded = true;
        if let Some(sel) = self.selected_disk {
            if !self.drives.iter().any(|d| d.disk_number == sel) {
                self.selected_disk = None;
            }
        }
        // Unattended spirit: one stick is taken without a second choice.
        if self.selected_disk.is_none() && self.drives.len() == 1 {
            self.selected_disk = Some(self.drives[0].disk_number);
        }
    }

    fn start_download(&mut self, ctx: &egui::Context, offline: bool) {
        if self.download.is_some() {
            return;
        }
        let (tx, rx) = channel();
        self.download = Some(rx);
        self.download_offline = offline;
        self.download_error = None;
        self.local_error = None;
        self.download_progress = Some((0, 0));
        self.download_status = "Checking the latest release on GitHub...".to_string();
        let repo = self.repo.clone();
        let dir = source::cache_dir();
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let result = {
                let mut progress = |done: u64, total: u64| {
                    let _ = tx.send(DownloadEvent::Progress(done, total));
                    ctx2.request_repaint();
                };
                let mut status = |s: &str| {
                    let _ = tx.send(DownloadEvent::Status(s.to_string()));
                    ctx2.request_repaint();
                };
                if offline {
                    source::download_offline_bundle(&repo, &dir, &mut progress, &mut status)
                        .map(DownloadOutcome::Offline)
                } else {
                    source::download_latest(&repo, &dir, &mut progress, &mut status)
                        .map(DownloadOutcome::Online)
                }
            };
            let _ = tx.send(DownloadEvent::Done(result));
            ctx2.request_repaint();
        });
    }

    fn pick_local(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Choose haos-installer-x86_64-usb.img")
            .add_filter("Installer USB image", &["img"])
            .add_filter("All files", &["*"])
            .pick_file();
        if let Some(path) = picked {
            self.load_local(path);
        }
    }

    fn load_local(&mut self, path: PathBuf) {
        match crate::image::inspect_usb_image(&path) {
            Ok(info) => {
                let sha = util::sha256_file(&path).ok();
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| source::USB_ASSET.to_string());
                self.image = Some(ChosenImage {
                    path,
                    name,
                    size: info.size,
                    sha256: sha,
                    version: None,
                    origin: ImageOrigin::Local,
                });
                self.local_error = None;
                self.download_error = None;
                // A local pick is an online installer; an earlier offline
                // bundle no longer applies.
                self.offline = None;
                // A local pick wins over a download that is still running:
                // drop its channel so the late result cannot replace this file.
                self.download = None;
                self.download_offline = false;
                self.download_progress = None;
                self.download_status.clear();
            }
            Err(e) => self.local_error = Some(e),
        }
    }

    fn start_write(&mut self, ctx: &egui::Context) {
        let Some(img) = self.image.clone() else { return };
        let Some(drive) = self.selected_drive().cloned() else { return };
        if !self.is_admin {
            return;
        }
        let offline_payload = self.offline.clone();
        let (tx, rx) = channel();
        self.write_rx = Some(rx);
        self.write_error = None;
        self.write_done_sha = None;
        self.confirm_open = false;
        self.write_progress = Some(writer::Progress { stage: writer::Stage::Writing, done: 0, total: img.size });
        self.screen = Screen::Progress;
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let result: Result<[u8; 32], String> = (|| {
                // Ask Windows again: the stick must still be a USB disk that
                // is not the system disk, and the user must be elevated.
                let current = drives::list_usb_drives()?;
                let now = current
                    .into_iter()
                    .find(|d| d.same_stick(&drive))
                    .ok_or_else(|| {
                        "The USB stick is no longer connected, or it is not the same stick. Plug it in again and go back."
                            .to_string()
                    })?;
                if !drives::is_admin() {
                    return Err("Administrator rights are needed to write to a USB stick.".to_string());
                }
                // Check the cached Home Assistant OS image completely before
                // anything on the stick is erased.
                if let Some(haos) = &offline_payload {
                    let md = std::fs::metadata(&haos.path).map_err(|e| {
                        format!("Cannot read {}: {e}. Download the offline image again; the stick was not touched.", haos.path.display())
                    })?;
                    if md.len() != haos.size {
                        return Err(format!(
                            "The Home Assistant OS image {} has changed ({} bytes, expected {}). Download it again; the stick was not touched.",
                            haos.path.display(),
                            md.len(),
                            haos.size
                        ));
                    }
                    let sha = util::sha256_file(&haos.path).map_err(|e| {
                        format!("Cannot read {}: {e}. Download the offline image again; the stick was not touched.", haos.path.display())
                    })?;
                    if sha != haos.sha256 {
                        return Err(format!(
                            "The Home Assistant OS image {} is damaged or changed (SHA256 {}, expected {}). Download it again; the stick was not touched.",
                            haos.path.display(),
                            util::sha256_hex(&sha),
                            util::sha256_hex(&haos.sha256)
                        ));
                    }
                }
                let offline_mode = offline_payload.is_some();
                let mut target = writer::PhysicalDisk::open(&now, img.size)?;
                let mut file = std::fs::File::open(&img.path)
                    .map_err(|e| format!("Cannot open {}: {e}", img.path.display()))?;
                let flash = {
                    let mut on_progress = |mut pr: writer::Progress| {
                        // Do not show the final stage before the offline image
                        // is on the stick too.
                        if offline_mode && pr.stage == writer::Stage::Done {
                            pr.stage = writer::Stage::Verifying;
                            pr.done = pr.total;
                        }
                        let _ = tx.send(WriteEvent::Progress(pr));
                        ctx2.request_repaint();
                    };
                    writer::flash(&mut file, img.size, &mut target, &mut on_progress)
                };
                let image_sha = flash?;

                // Offline installer: add the HAOSOFFLINE partition, write the
                // header block and the Home Assistant OS image into it, check
                // it. Same locked session (the volume locks are still held).
                if let Some(haos) = &offline_payload {
                    let src = offline::read_source_gpt(&img.path)?;
                    let plan = offline::plan(&src, now.size_bytes, haos.size)?;
                    let header = offline::OfflineHeader {
                        version: haos.version.clone(),
                        payload_len: haos.size,
                        sha256: haos.sha256,
                    };
                    let gpt = offline::build_gpt(&src, &plan, &header)?;
                    let mut payload = std::fs::File::open(&haos.path)
                        .map_err(|e| format!("Cannot open {}: {e}. Download the offline image again.", haos.path.display()))?;
                    let len = payload
                        .metadata()
                        .map_err(|e| format!("Cannot read {}: {e}", haos.path.display()))?
                        .len();
                    if len != haos.size {
                        return Err(format!(
                            "The Home Assistant OS image {} has changed ({} bytes, expected {}). Download it again.",
                            haos.path.display(),
                            len,
                            haos.size
                        ));
                    }
                    target.reopen_write()?;
                    let mut on_progress = |pr: writer::Progress| {
                        let _ = tx.send(WriteEvent::Progress(pr));
                        ctx2.request_repaint();
                    };
                    writer::write_offline(&mut target, &gpt, &plan, &mut payload, &mut on_progress)?;
                }
                Ok(image_sha)
            })();
            let _ = tx.send(WriteEvent::Done(result));
            ctx2.request_repaint();
        });
    }

    fn reset_for_another(&mut self) {
        self.screen = Screen::Source;
        self.selected_disk = None;
        self.drives.clear();
        self.drives_loaded = false;
        self.confirm_open = false;
        self.write_rx = None;
        self.write_progress = None;
        self.write_error = None;
        self.write_done_sha = None;
        self.admin_error = None;
    }

    // -----------------------------------------------------------------
    // Shared chrome
    // -----------------------------------------------------------------

    fn theme_toggle(&mut self, ui: &mut Ui, p: &Palette, rect: Rect) {
        let resp = widgets::clickable(ui, rect, "theme-toggle", true);
        let hovered = resp.hovered();
        let clicked = resp.clicked();
        let painter = ui.painter();
        if hovered {
            painter.circle_filled(rect.center(), rect.width() / 2.0, p.hover_fill);
        }
        let icon = Rect::from_center_size(rect.center(), vec2(18.0, 18.0));
        if self.dark {
            widgets::icon_moon(painter, icon, p.text, if hovered { theme::mix(p.bg, p.text, 0.1) } else { p.bg });
        } else {
            widgets::icon_sun(painter, icon, p.text);
        }
        if clicked {
            self.dark = !self.dark;
            theme::apply(ui.ctx(), self.dark);
            ui.ctx().request_repaint();
        }
    }

    fn draw_header(&mut self, ui: &mut Ui, p: &Palette, current: usize, all_done: bool, back: Option<Screen>) {
        let full = ui.max_rect();
        let header = Rect::from_min_size(full.min, vec2(full.width(), HEADER_H));
        let painter = ui.painter().clone();
        painter.rect_filled(header, CornerRadius::ZERO, p.bg);
        painter.line_segment(
            [pos2(header.left(), header.bottom() - 0.5), pos2(header.right(), header.bottom() - 0.5)],
            Stroke::new(1.0_f32, p.border),
        );
        if let Some(target) = back {
            let label = "←  Back";
            let sz = widgets::button_size(&painter, label, false);
            let rect = Rect::from_min_size(pos2(header.left() + 22.0, header.center().y - sz.y / 2.0), sz);
            if widgets::button(ui, p, rect, label, BtnKind::Plain, true, false).clicked() {
                self.screen = target;
            }
        }
        widgets::draw_steps(&painter, p, header.center().x, header.top() + 19.0, &STEP_LABELS, current, all_done);
        let trect = Rect::from_center_size(pos2(header.right() - 40.0, header.center().y), vec2(36.0, 36.0));
        self.theme_toggle(ui, p, trect);
    }

    fn draw_title(&self, painter: &Painter, p: &Palette, full: Rect, title: &str, subtitle: &str) -> f32 {
        let cx = full.center().x;
        let y = HEADER_H + 26.0;
        let r = painter.text(pos2(cx, y), Align2::CENTER_TOP, title, theme::regular(28.0), p.text);
        let y = r.bottom() + 8.0;
        let w = CONTENT_W.min(full.width() - 80.0);
        let rect = Rect::from_min_size(pos2(cx - w / 2.0, y), vec2(w, 40.0));
        let h = widgets::paragraph(painter, rect, subtitle, theme::regular(16.0), p.secondary, Align::Center);
        y + h + 24.0
    }

    fn draw_notice(
        &self,
        painter: &Painter,
        p: &Palette,
        full: Rect,
        y: f32,
        kind: NoticeKind,
        heading: &str,
        body: &str,
    ) -> f32 {
        let w = CONTENT_W.min(full.width() - 80.0);
        let x = full.center().x - w / 2.0;
        let text_w = w - 28.0 - 26.0;
        let hh = widgets::paragraph_height(painter, heading, theme::medium(14.5), text_w);
        let bh = widgets::paragraph_height(painter, body, theme::regular(14.0), text_w);
        let h = 11.0 + hh + 3.0 + bh + 11.0;
        let rect = Rect::from_min_size(pos2(x, y), vec2(w, h));
        let inner = widgets::notice(painter, p, rect, kind);
        let (_, _, tcol) = widgets::notice_colors(p, kind);
        let icol = match kind {
            NoticeKind::Error => p.error,
            NoticeKind::Warning => {
                if p.dark {
                    p.warning_text
                } else {
                    theme::rgb(0xb4, 0x5f, 0x04)
                }
            }
            NoticeKind::Success => p.success,
            NoticeKind::Info => p.primary,
        };
        if matches!(kind, NoticeKind::Warning | NoticeKind::Error) {
            let icon = Rect::from_min_size(pos2(inner.left(), inner.top() + 1.0), vec2(18.0, 18.0));
            widgets::icon_warning(painter, icon, icol);
        }
        let tx = inner.left() + 26.0;
        let mut ty = inner.top();
        ty += widgets::paragraph(
            painter,
            Rect::from_min_size(pos2(tx, ty), vec2(text_w, hh + 2.0)),
            heading,
            theme::medium(14.5),
            tcol,
            Align::LEFT,
        );
        ty += 3.0;
        let body_col = match kind {
            NoticeKind::Error => p.error,
            NoticeKind::Success => p.text,
            NoticeKind::Warning => {
                if p.dark {
                    p.warning_text
                } else {
                    p.text
                }
            }
            NoticeKind::Info => p.text,
        };
        widgets::paragraph(
            painter,
            Rect::from_min_size(pos2(tx, ty), vec2(text_w, bh + 2.0)),
            body,
            theme::regular(14.0),
            body_col,
            Align::LEFT,
        );
        rect.bottom()
    }

    fn footer_rect(full: Rect) -> Rect {
        Rect::from_min_size(pos2(full.left(), full.bottom() - FOOTER_H), vec2(full.width(), FOOTER_H))
    }

    fn draw_cancel(&mut self, ui: &mut Ui, p: &Palette, full: Rect, ctx: &egui::Context) {
        let f = Self::footer_rect(full);
        let painter = ui.painter().clone();
        let label = "Cancel";
        let sz = widgets::button_size(&painter, label, false);
        let rect = Rect::from_min_size(pos2(f.left() + 28.0, f.center().y - sz.y / 2.0), sz);
        if widgets::button(ui, p, rect, label, BtnKind::Plain, true, false).clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn draw_footer_right(&mut self, ui: &mut Ui, p: &Palette, full: Rect, label: &str, enabled: bool) -> bool {
        let f = Self::footer_rect(full);
        let painter = ui.painter().clone();
        let sz = widgets::button_size(&painter, label, false);
        let rect = Rect::from_min_size(pos2(f.right() - 28.0 - sz.x, f.center().y - sz.y / 2.0), sz);
        widgets::button(ui, p, rect, label, BtnKind::Primary, enabled, false).clicked()
    }

    // -----------------------------------------------------------------
    // Welcome
    // -----------------------------------------------------------------

    fn draw_welcome(&mut self, ui: &mut Ui, p: &Palette) {
        let full = ui.max_rect();
        let painter = ui.painter().clone();
        let cx = full.center().x;
        let intro = "Create the USB stick that installs Home Assistant OS on a PC without a single question. Boot it, wait, and Home Assistant starts on its own.";
        let intro_w = 500.0_f32.min(full.width() - 80.0);
        let intro_font = theme::regular(16.5);
        let intro_h = widgets::paragraph_height(&painter, intro, intro_font.clone(), intro_w);
        let btn_label = "Let's go  →";
        let btn_sz = widgets::button_size(&painter, btn_label, true);
        let block = 60.0 + 26.0 + intro_h + 30.0 + btn_sz.y;
        let top = full.top() + ((full.height() - 70.0 - block) / 2.0).max(24.0);
        widgets::paint_wordmark(&painter, p, cx, top);
        let mut y = top + 60.0 + 26.0;
        y += widgets::paragraph(
            &painter,
            Rect::from_min_size(pos2(cx - intro_w / 2.0, y), vec2(intro_w, intro_h + 4.0)),
            intro,
            intro_font,
            p.secondary,
            Align::Center,
        );
        let btn_rect = Rect::from_min_size(pos2(cx - btn_sz.x / 2.0, y + 30.0), btn_sz);
        if widgets::button(ui, p, btn_rect, btn_label, BtnKind::Primary, true, true).clicked() {
            self.screen = Screen::Source;
        }
        let foot = "Unofficial project · Not affiliated with the Home Assistant project";
        widgets::line(&painter, pos2(cx, full.bottom() - 34.0), Align2::CENTER_CENTER, foot, theme::regular(13.0), p.secondary);
        let trect = Rect::from_center_size(pos2(full.right() - 40.0, full.top() + 36.0), vec2(36.0, 36.0));
        self.theme_toggle(ui, p, trect);
    }

    // -----------------------------------------------------------------
    // Source (image choice)
    // -----------------------------------------------------------------

    fn draw_source(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        self.draw_header(ui, p, 0, false, Some(Screen::Welcome));
        let painter = ui.painter().clone();
        let mut y = self.draw_title(
            &painter,
            p,
            full,
            "Choose the image",
            "The stick installs Home Assistant OS with no questions. Download the installer, pick a file on this PC, or add Home Assistant OS for an offline install.",
        );
        let card_w = CONTENT_W.min(full.width() - 80.0);
        let x0 = full.center().x - card_w / 2.0;
        let downloading = self.download.is_some();
        let downloading_offline = downloading && self.download_offline;
        let downloading_online = downloading && !self.download_offline;

        // --- card 1: download the latest release ---
        let title1 = "Download the latest image";
        let desc1 = format!("Fetches the newest {} from the GitHub release. Needs an internet connection.", source::USB_ASSET);
        let selected1 = self.image.as_ref().map(|i| i.origin == ImageOrigin::Downloaded).unwrap_or(false);
        let extra1: Option<String> = if downloading_online {
            let (done, total) = self.download_progress.unwrap_or((0, 0));
            let st = self.download_status.clone();
            Some(if total > 0 {
                format!("{st} {} / {}", util::format_mib(done), util::format_mib(total))
            } else {
                st
            })
        } else if selected1 {
            let img = self.image.as_ref().unwrap();
            Some(format!(
                "Ready · {} · {}",
                img.version.clone().unwrap_or_else(|| "release".to_string()),
                util::format_mib(img.size)
            ))
        } else {
            None
        };
        let h1 = option_card_height(&painter, card_w, &desc1, extra1.as_deref(), downloading_online);
        let rect1 = Rect::from_min_size(pos2(x0, y), vec2(card_w, h1));
        let resp1 = widgets::clickable(ui, rect1, "src-download", !downloading);
        widgets::card(&painter, p, rect1, 12, selected1, resp1.hovered());
        draw_option_card(
            &painter,
            p,
            rect1,
            CardIcon::Download,
            title1,
            &desc1,
            extra1.as_deref(),
            selected1,
            if downloading_online {
                self.download_progress.map(|(d, t)| if t > 0 { d as f32 / t as f32 } else { 0.0 })
            } else {
                None
            },
        );
        if resp1.clicked() {
            self.start_download(&ctx, false);
        }
        y += h1 + 14.0;

        // --- card 2: a local file ---
        let title2 = "Use an image file on this PC";
        let desc2 = format!("Pick {} that you downloaded or built yourself. You can also drop the file on this window.", source::USB_ASSET);
        let selected2 = self.image.as_ref().map(|i| i.origin == ImageOrigin::Local).unwrap_or(false);
        let extra2: Option<String> = if selected2 {
            let img = self.image.as_ref().unwrap();
            Some(format!("Ready · {} · {}", img.name, util::format_mib(img.size)))
        } else {
            None
        };
        let h2 = option_card_height(&painter, card_w, &desc2, extra2.as_deref(), false);
        let rect2 = Rect::from_min_size(pos2(x0, y), vec2(card_w, h2));
        let resp2 = widgets::clickable(ui, rect2, "src-local", true);
        widgets::card(&painter, p, rect2, 12, selected2, resp2.hovered());
        draw_option_card(&painter, p, rect2, CardIcon::File, title2, &desc2, extra2.as_deref(), selected2, None);
        if resp2.clicked() {
            self.pick_local();
        }
        y += h2 + 14.0;

        // --- card 3: offline installer (installer + Home Assistant OS) ---
        let title3 = "Offline installer (Home Assistant OS on the stick)";
        let desc3 = "Downloads Home Assistant OS too, so the PC that installs needs no network. About 0.5 GB extra.";
        let selected3 = self.image.as_ref().map(|i| i.origin == ImageOrigin::Offline).unwrap_or(false);
        let extra3: Option<String> = if downloading_offline {
            let (done, total) = self.download_progress.unwrap_or((0, 0));
            let st = self.download_status.clone();
            Some(if total > 0 {
                format!("{st} {} / {}", util::format_mib(done), util::format_mib(total))
            } else {
                st
            })
        } else if selected3 {
            match &self.offline {
                Some(h) => Some(format!("Ready · installer + Home Assistant OS {} · {}", h.version, util::format_mib(h.size))),
                None => Some(format!("Ready · {}", util::format_mib(self.image.as_ref().map(|i| i.size).unwrap_or(0)))),
            }
        } else {
            None
        };
        let h3 = option_card_height(&painter, card_w, &desc3, extra3.as_deref(), downloading_offline);
        let rect3 = Rect::from_min_size(pos2(x0, y), vec2(card_w, h3));
        let resp3 = widgets::clickable(ui, rect3, "src-offline", !downloading);
        widgets::card(&painter, p, rect3, 12, selected3, resp3.hovered());
        draw_option_card(
            &painter,
            p,
            rect3,
            CardIcon::Offline,
            title3,
            &desc3,
            extra3.as_deref(),
            selected3,
            if downloading_offline {
                self.download_progress.map(|(d, t)| if t > 0 { d as f32 / t as f32 } else { 0.0 })
            } else {
                None
            },
        );
        if resp3.clicked() {
            self.start_download(&ctx, true);
        }
        y += h3 + 14.0;

        let y_after_download = if let Some(err) = self.download_error.clone() {
            self.draw_notice(&painter, p, full, y, NoticeKind::Error, "The download failed", &err) + 12.0
        } else {
            y
        };
        if let Some(err) = self.local_error.clone() {
            self.draw_notice(&painter, p, full, y_after_download, NoticeKind::Error, "That file can't be used", &err);
        }

        self.draw_cancel(ui, p, full, &ctx);
        if self.draw_footer_right(ui, p, full, "Next  →", self.image.is_some()) {
            self.refresh_drives();
            self.screen = Screen::Drive;
        }
    }

    // -----------------------------------------------------------------
    // Drive (USB stick choice)
    // -----------------------------------------------------------------

    fn draw_drive(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        self.draw_header(ui, p, 1, false, Some(Screen::Source));
        let painter = ui.painter().clone();
        let mut y = self.draw_title(
            &painter,
            p,
            full,
            "Choose the USB stick",
            "The installer erases the whole stick and writes the unattended installer to it. Other disks are never touched.",
        );
        let w = CONTENT_W.min(full.width() - 80.0);
        let x = full.center().x - w / 2.0;

        if let Some(err) = self.drives_error.clone() {
            y = self.draw_notice(&painter, p, full, y, NoticeKind::Error, "Could not list the drives", &err) + 14.0;
        }
        if !self.is_admin {
            y = self.draw_notice(
                &painter,
                p,
                full,
                y,
                NoticeKind::Warning,
                "Administrator rights needed",
                "Writing to a USB stick needs administrator access. You can pick the stick now; to write it, restart the tool as administrator.",
            ) + 14.0;
        }

        if self.drives.is_empty() {
            let body = if self.drives_loaded {
                "Insert a USB stick and select Refresh."
            } else {
                "Select Refresh to look for USB sticks."
            };
            y = self.draw_notice(&painter, p, full, y, NoticeKind::Info, "No USB stick found", body) + 14.0;
        } else {
            let drives = self.drives.clone();
            for d in &drives {
                let selected = self.selected_disk == Some(d.disk_number);
                let h = 78.0;
                let rect = Rect::from_min_size(pos2(x, y), vec2(w, h));
                let resp = widgets::clickable(ui, rect, ("drive", d.disk_number), true);
                widgets::card(&painter, p, rect, 12, selected, resp.hovered());
                draw_drive_card(&painter, p, rect, d, selected);
                if resp.clicked() {
                    self.selected_disk = Some(d.disk_number);
                }
                y += h + 12.0;
            }
        }

        // Refresh, left under the list.
        let label = "Refresh";
        let sz = widgets::button_size(&painter, label, false);
        let rect = Rect::from_min_size(pos2(x, y + 2.0), sz);
        if widgets::button(ui, p, rect, label, BtnKind::Outline, true, false).clicked() {
            self.refresh_drives();
        }

        self.draw_cancel(ui, p, full, &ctx);
        if self.draw_footer_right(ui, p, full, "Next  →", self.selected_disk.is_some()) {
            self.is_admin = drives::is_admin();
            self.screen = Screen::Write;
        }
    }

    // -----------------------------------------------------------------
    // Write (summary and confirmation)
    // -----------------------------------------------------------------

    fn draw_write(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        let Some(img) = self.image.clone() else {
            self.screen = Screen::Source;
            return;
        };
        let Some(drive) = self.selected_drive().cloned() else {
            self.screen = Screen::Drive;
            return;
        };
        self.draw_header(ui, p, 2, false, Some(Screen::Drive));
        let painter = ui.painter().clone();
        let mut y = self.draw_title(
            &painter,
            p,
            full,
            "Write the installer USB",
            "Check the stick and the image. Writing erases all data on the stick.",
        );
        let w = CONTENT_W.min(full.width() - 80.0);
        let x = full.center().x - w / 2.0;

        // Summary card: image row, optional offline Home Assistant OS row, stick row.
        let offline_row = self.offline.clone();
        let card_h = if offline_row.is_some() { 184.0 } else { 132.0 };
        let card = Rect::from_min_size(pos2(x, y), vec2(w, card_h));
        widgets::panel(&painter, p, card, 12);
        let ver = img
            .version
            .clone()
            .map(|v| format!("{v} · "))
            .unwrap_or_else(|| "Local file · ".to_string());
        let img_sub = format!("{ver}{} · SHA256 {}", util::format_mib(img.size), short_hash(img.sha256.as_ref()));
        draw_summary_row(&painter, p, card, 14.0, CardIcon::File, "IMAGE", &img.name, &img_sub);
        let mut next_y = 66.0;
        if let Some(h) = &offline_row {
            painter.line_segment(
                [pos2(card.left() + 16.0, card.top() + 66.0), pos2(card.right() - 16.0, card.top() + 66.0)],
                Stroke::new(1.0_f32, p.border),
            );
            let os_title = format!("Home Assistant OS {}", h.version);
            let os_sub = format!(
                "Offline · no network needed · {} · SHA256 {}",
                util::format_mib(h.size),
                short_hash(Some(&h.sha256))
            );
            draw_summary_row(&painter, p, card, 66.0, CardIcon::Offline, "HOME ASSISTANT OS", &os_title, &os_sub);
            next_y = 118.0;
        }
        painter.line_segment(
            [pos2(card.left() + 16.0, card.top() + next_y), pos2(card.right() - 16.0, card.top() + next_y)],
            Stroke::new(1.0_f32, p.border),
        );
        let drv_sub = format!("{} · {}", drive.details(), util::format_bytes(drive.size_bytes));
        draw_summary_row(&painter, p, card, next_y, CardIcon::Usb, "USB STICK", &drive.model(), &drv_sub);
        y += card_h + 16.0;
        let offline_fit: Result<(), String> = match &offline_row {
            Some(h) => offline::plan_for_image(&img.path, drive.size_bytes, h.size).map(|_| ()),
            None => Ok(()),
        };

        let target = if drive.letters.is_empty() {
            drive.model()
        } else {
            format!("{} ({})", drive.model(), drive.letters_label())
        };
        let warn = format!(
            "All data on {target} will be permanently erased. This action cannot be undone."
        );
        y = self.draw_notice(&painter, p, full, y, NoticeKind::Warning, "This erases the stick", &warn) + 14.0;

        if let Err(e) = &offline_fit {
            y = self.draw_notice(&painter, p, full, y, NoticeKind::Error, "The offline installer can't be written", e) + 12.0;
        }

        if !self.is_admin {
            y = self.draw_notice(
                &painter,
                p,
                full,
                y,
                NoticeKind::Warning,
                "Restart as administrator to write",
                "Writing to a USB stick needs administrator access. Your choices stay when the tool restarts.",
            ) + 12.0;
            let label = "Restart as administrator";
            let sz = widgets::button_size(&painter, label, false);
            let rect = Rect::from_min_size(pos2(x, y), sz);
            if widgets::button(ui, p, rect, label, BtnKind::Outline, true, false).clicked() {
                // Carry the choices through the UAC prompt (--image, --disk).
                let mut args = vec!["--repo".to_string(), self.repo.clone()];
                if let Some(img) = &self.image {
                    args.push("--image".to_string());
                    args.push(img.path.to_string_lossy().to_string());
                }
                if let Some(disk) = self.selected_disk {
                    args.push("--disk".to_string());
                    args.push(disk.to_string());
                }
                if let Some(h) = &self.offline {
                    args.push("--haos".to_string());
                    args.push(h.path.to_string_lossy().to_string());
                }
                match drives::restart_as_admin(&args) {
                    Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    Err(e) => self.admin_error = Some(e),
                }
            }
            y += sz.y + 12.0;
            if let Some(e) = self.admin_error.clone() {
                let _ = self.draw_notice(&painter, p, full, y, NoticeKind::Error, "Could not restart", &e);
            }
        }

        self.draw_cancel(ui, p, full, &ctx);
        let enabled = self.is_admin && self.image.is_some() && self.selected_disk.is_some() && offline_fit.is_ok();
        if self.draw_footer_right(ui, p, full, "Erase and write", enabled) {
            self.confirm_open = true;
        }
    }

    fn draw_confirm(&mut self, ctx: &egui::Context, p: &Palette, full: Rect) {
        let Some(drive) = self.selected_drive().cloned() else {
            self.confirm_open = false;
            return;
        };
        if self.image.is_none() {
            self.confirm_open = false;
            return;
        }
        let mut cancel = false;
        let mut confirm = false;
        egui::Area::new(egui::Id::new("haos-confirm-modal"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(0.0, 0.0))
            .show(ctx, |ui| {
                let (screen, _) = ui.allocate_exact_size(full.size(), Sense::click());
                ui.painter().rect_filled(screen, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(0, 0, 0, 120));
                let dw = 470.0;
                let pad = 24.0;
                let title = "Erase drive and create?";
                let target = if drive.letters.is_empty() {
                    drive.model()
                } else {
                    format!("{} ({})", drive.model(), drive.letters_label())
                };
                let warning = format!("All data on {target} will be permanently erased. This action cannot be undone.");
                let tw = dw - pad * 2.0;
                let title_h = 28.0;
                let warn_font = theme::regular(15.0);
                let warn_h = widgets::paragraph_height(ui.painter(), &warning, warn_font.clone(), tw);
                let mut rows: Vec<(&str, String)> = vec![
                    ("Model", drive.model()),
                    ("Size", util::format_bytes(drive.size_bytes)),
                ];
                if let Some(h) = &self.offline {
                    rows.push(("Offline", format!("Home Assistant OS {}", h.version)));
                }
                let rows_h = rows.len() as f32 * 30.0;
                let btn_h = 38.0;
                let h = pad + title_h + 10.0 + warn_h + 18.0 + rows_h + 18.0 + btn_h + pad;
                let dialog = Rect::from_center_size(full.center(), vec2(dw, h));
                let painter = ui.painter().clone();
                painter.rect_filled(dialog, CornerRadius::same(16), p.card);
                painter.rect_stroke(dialog, CornerRadius::same(16), Stroke::new(1.0_f32, p.border), egui::StrokeKind::Inside);
                let mut y = dialog.top() + pad;
                widgets::line(&painter, pos2(dialog.left() + pad, y), Align2::LEFT_TOP, title, theme::medium(20.0), p.text);
                y += title_h + 10.0;
                widgets::paragraph(
                    &painter,
                    Rect::from_min_size(pos2(dialog.left() + pad, y), vec2(tw, warn_h + 2.0)),
                    &warning,
                    warn_font,
                    p.secondary,
                    Align::LEFT,
                );
                y += warn_h + 18.0;
                for (i, (label, value)) in rows.iter().enumerate() {
                    let ry = y + i as f32 * 30.0;
                    widgets::line(&painter, pos2(dialog.left() + pad, ry), Align2::LEFT_TOP, label, theme::regular(14.0), p.secondary);
                    widgets::line(&painter, pos2(dialog.right() - pad, ry), Align2::RIGHT_TOP, value, theme::medium(14.0), p.text);
                }

                let by = dialog.bottom() - pad - btn_h;
                let lbl_confirm = "Erase and create";
                let s_confirm = widgets::button_size(&painter, lbl_confirm, false);
                let lbl_cancel = "Cancel";
                let s_cancel = widgets::button_size(&painter, lbl_cancel, false);
                let confirm_rect = Rect::from_min_size(
                    pos2(dialog.right() - pad - s_confirm.x, by + (btn_h - s_confirm.y) / 2.0),
                    s_confirm,
                );
                let cancel_rect = Rect::from_min_size(
                    pos2(confirm_rect.left() - 8.0 - s_cancel.x, by + (btn_h - s_cancel.y) / 2.0),
                    s_cancel,
                );
                if widgets::button(ui, p, cancel_rect, lbl_cancel, BtnKind::Plain, true, false).clicked() {
                    cancel = true;
                }
                if widgets::button(ui, p, confirm_rect, lbl_confirm, BtnKind::Primary, true, false).clicked() {
                    confirm = true;
                }
            });
        if confirm {
            self.confirm_open = false;
            self.start_write(ctx);
        } else if cancel {
            self.confirm_open = false;
        }
    }

    // -----------------------------------------------------------------
    // Progress
    // -----------------------------------------------------------------

    fn draw_progress(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        let done = self.write_done_sha.is_some();
        self.draw_header(ui, p, 2, done, None);
        let painter = ui.painter().clone();
        let w = CONTENT_W.min(full.width() - 80.0);
        let x = full.center().x - w / 2.0;

        if let Some(err) = self.write_error.clone() {
            let y = self.draw_title(
                &painter,
                p,
                full,
                "The write failed",
                "Nothing else on the PC was changed. You can try again with the same stick.",
            );
            let y = self.draw_notice(&painter, p, full, y, NoticeKind::Error, "Write failed", &err) + 22.0;
            let l1 = "Try again";
            let s1 = widgets::button_size(&painter, l1, false);
            let r1 = Rect::from_min_size(pos2(x, y), s1);
            if widgets::button(ui, p, r1, l1, BtnKind::Primary, true, false).clicked() {
                self.write_error = None;
                self.write_progress = None;
                self.screen = Screen::Write;
            }
            let l2 = "Close";
            let s2 = widgets::button_size(&painter, l2, false);
            let r2 = Rect::from_min_size(pos2(x + s1.x + 10.0, y), s2);
            if widgets::button(ui, p, r2, l2, BtnKind::Plain, true, false).clicked() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }

        let offline_mode = self.offline.is_some();
        let total = self.image.as_ref().map(|i| i.size).unwrap_or(1);
        let pr = self
            .write_progress
            .unwrap_or(writer::Progress { stage: writer::Stage::Writing, done: 0, total });
        let y = self.draw_title(
            &painter,
            p,
            full,
            if offline_mode {
                "Writing the offline installer USB"
            } else {
                "Writing the installer USB"
            },
            "Do not remove the stick until the check is done.",
        );

        let stages: &[(&str, &str)] = if offline_mode {
            &[
                ("Writing", "The installer image is copied to the stick."),
                ("Verifying", "The installer is read back and compared with the image."),
                ("Offline image", "Home Assistant OS is copied into the stick's offline partition."),
                ("Done", "The stick is ready to boot without network."),
            ]
        } else {
            &[
                ("Writing", "The image is copied to the stick."),
                ("Verifying", "The stick is read back and compared with the image."),
                ("Done", "The stick is ready to boot."),
            ]
        };
        let cur = match pr.stage {
            writer::Stage::Writing => 0,
            writer::Stage::Verifying => 1,
            writer::Stage::OfflineWriting | writer::Stage::OfflineVerifying => {
                if offline_mode {
                    2
                } else {
                    1
                }
            }
            writer::Stage::Done => stages.len() - 1,
        };
        let card_h = 32.0 + stages.len() as f32 * 38.0;
        let card = Rect::from_min_size(pos2(x, y), vec2(w, card_h));
        widgets::panel(&painter, p, card, 12);
        for (i, (name, desc)) in stages.iter().enumerate() {
            let cy = card.top() + 26.0 + i as f32 * 38.0;
            let c = pos2(card.left() + 30.0, cy);
            if i < cur || pr.stage == writer::Stage::Done {
                widgets::badge_check(&painter, p, c, 11.0);
            } else if i == cur {
                widgets::badge_number(&painter, p, c, 11.0, &(i + 1).to_string());
            } else {
                painter.circle_stroke(c, 10.2, Stroke::new(1.6_f32, p.inactive));
                painter.text(c, Align2::CENTER_CENTER, (i + 1).to_string(), theme::medium(12.0), p.inactive);
            }
            let col = if i <= cur { p.text } else { p.secondary };
            let name_font = if i == cur && pr.stage != writer::Stage::Done {
                theme::medium(15.0)
            } else {
                theme::regular(15.0)
            };
            widgets::line(&painter, pos2(card.left() + 52.0, cy - 11.0), Align2::LEFT_TOP, name, name_font, col);
            widgets::line(&painter, pos2(card.left() + 52.0, cy + 5.0), Align2::LEFT_TOP, desc, theme::regular(12.5), p.secondary);
        }

        let y = y + card_h + 24.0;
        let frac = if pr.total > 0 { (pr.done as f32 / pr.total as f32).clamp(0.0, 1.0) } else { 0.0 };
        let bar = Rect::from_min_size(pos2(x, y), vec2(w, 10.0));
        widgets::progress_bar(&painter, p, bar, frac);
        let y = y + 10.0 + 10.0;
        let (status, pct) = match pr.stage {
            writer::Stage::Writing => (
                format!("Writing... {} / {}", util::format_mib(pr.done), util::format_mib(pr.total)),
                format!("{:.0}%", frac * 100.0),
            ),
            writer::Stage::Verifying => (
                format!("Checking... {} / {}", util::format_mib(pr.done), util::format_mib(pr.total)),
                format!("{:.0}%", frac * 100.0),
            ),
            writer::Stage::OfflineWriting => (
                format!("Writing Home Assistant OS... {} / {}", util::format_mib(pr.done), util::format_mib(pr.total)),
                format!("{:.0}%", frac * 100.0),
            ),
            writer::Stage::OfflineVerifying => (
                format!("Checking Home Assistant OS... {} / {}", util::format_mib(pr.done), util::format_mib(pr.total)),
                format!("{:.0}%", frac * 100.0),
            ),
            writer::Stage::Done => ("Done".to_string(), "100%".to_string()),
        };
        widgets::line(&painter, pos2(x, y), Align2::LEFT_TOP, &status, theme::regular(14.5), p.secondary);
        widgets::line(&painter, pos2(x + w, y), Align2::RIGHT_TOP, &pct, theme::medium(14.5), p.text);
    }

    // -----------------------------------------------------------------
    // Done
    // -----------------------------------------------------------------

    fn draw_done(&mut self, ui: &mut Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        let painter = ui.painter().clone();
        let cx = full.center().x;
        let w = CONTENT_W.min(full.width() - 80.0);
        let x = cx - w / 2.0;
        let trect = Rect::from_center_size(pos2(full.right() - 40.0, full.top() + 36.0), vec2(36.0, 36.0));
        self.theme_toggle(ui, p, trect);

        let offline_ver = self.offline.as_ref().map(|h| h.version.clone());
        let step3 = match &offline_ver {
            Some(v) => format!(
                "The installer erases the PC's disk, copies Home Assistant OS {v} from the stick (no network needed), writes it and reboots. Open homeassistant.local:8123 a few minutes later."
            ),
            None => "The installer erases the PC's disk, downloads the current Home Assistant OS, writes it and reboots. Open homeassistant.local:8123 a few minutes later.".to_string(),
        };
        let steps = [
            "Unplug the stick and plug it into the PC that will run Home Assistant.".to_string(),
            "Start that PC from the stick in UEFI mode. Turn Secure Boot off in its firmware. No questions are asked.".to_string(),
            step3,
        ];
        let tw = w - 26.0 - 16.0 - 16.0;
        let mut card_h = 16.0 + 18.0 + 8.0;
        let mut heights = [0.0f32; 3];
        for (i, s) in steps.iter().enumerate() {
            heights[i] = widgets::paragraph_height(&painter, s, theme::regular(14.5), tw);
            card_h += heights[i] + if i < 2 { 12.0 } else { 0.0 };
        }
        card_h += 16.0;

        let title_h = 40.0;
        let sub = if offline_ver.is_some() {
            "Unplug the stick and keep it somewhere safe. The PC installs with no network and no questions."
        } else {
            "Unplug the stick and keep it somewhere safe. The PC does the rest with no questions."
        };
        let sub_font = theme::regular(16.0);
        let sub_w = 470.0_f32.min(full.width() - 80.0);
        let sub_h = widgets::paragraph_height(&painter, sub, sub_font.clone(), sub_w);
        let btns_h = 44.0;
        let block = 72.0 + 16.0 + title_h + 8.0 + sub_h + 26.0 + card_h + 26.0 + btns_h;
        let top = full.top() + ((full.height() - block) / 2.0).max(12.0);
        let mut y = top;
        widgets::success_circle(&painter, p, pos2(cx, y + 36.0), 36.0);
        y += 72.0 + 16.0;
        let tr = painter.text(pos2(cx, y), Align2::CENTER_TOP, "Installer USB is ready!", theme::regular(32.0), p.text);
        y = tr.bottom() + 8.0;
        y += widgets::paragraph(
            &painter,
            Rect::from_min_size(pos2(cx - sub_w / 2.0, y), vec2(sub_w, sub_h + 2.0)),
            sub,
            sub_font,
            p.secondary,
            Align::Center,
        );
        y += 26.0;
        let card = Rect::from_min_size(pos2(x, y), vec2(w, card_h));
        widgets::panel(&painter, p, card, 12);
        let mut iy = card.top() + 16.0;
        widgets::line(&painter, pos2(card.left() + 18.0, iy), Align2::LEFT_TOP, "NEXT STEPS", theme::medium(12.0), p.secondary);
        iy += 18.0 + 8.0;
        for (i, s) in steps.iter().enumerate() {
            widgets::badge_number(&painter, p, pos2(card.left() + 18.0 + 10.0, iy + 10.0), 10.0, &(i + 1).to_string());
            widgets::paragraph(
                &painter,
                Rect::from_min_size(pos2(card.left() + 18.0 + 26.0, iy), vec2(tw, heights[i] + 2.0)),
                s,
                theme::regular(14.5),
                p.text,
                Align::LEFT,
            );
            iy += heights[i] + if i < 2 { 12.0 } else { 0.0 };
        }
        y += card_h + 26.0;

        let l1 = "Create another";
        let l2 = "Close";
        let s1 = widgets::button_size(&painter, l1, true);
        let s2 = widgets::button_size(&painter, l2, true);
        let total = s1.x + 12.0 + s2.x;
        let bx = cx - total / 2.0;
        let r1 = Rect::from_min_size(pos2(bx, y), s1);
        let r2 = Rect::from_min_size(pos2(bx + s1.x + 12.0, y), s2);
        if widgets::button(ui, p, r1, l1, BtnKind::Primary, true, true).clicked() {
            self.reset_for_another();
        }
        if widgets::button(ui, p, r2, l2, BtnKind::Plain, true, true).clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

impl eframe::App for CreatorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_jobs();
        if self.screen == Screen::Source {
            let dropped = ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone()));
            if let Some(path) = dropped {
                self.load_local(path);
            }
        }
        if matches!(self.screen, Screen::Drive | Screen::Write) {
            self.is_admin = drives::is_admin();
        }
        let writing = self.screen == Screen::Progress && self.write_rx.is_some();
        if writing && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }

        let p = Palette::new(self.dark);
        let mut full = Rect::NOTHING;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(p.bg))
            .show(ctx, |ui| {
                full = ui.max_rect();
                ui.painter().rect_filled(full, CornerRadius::ZERO, p.bg);
                match self.screen {
                    Screen::Welcome => self.draw_welcome(ui, &p),
                    Screen::Source => self.draw_source(ui, &p),
                    Screen::Drive => self.draw_drive(ui, &p),
                    Screen::Write => self.draw_write(ui, &p),
                    Screen::Progress => self.draw_progress(ui, &p),
                    Screen::Done => self.draw_done(ui, &p),
                }
            });
        if self.confirm_open {
            self.draw_confirm(ctx, &p, full);
        }
        if self.download.is_some() || writing {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }
}

// ---------------------------------------------------------------------------
// Card content helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum CardIcon {
    Download,
    File,
    Offline,
    Usb,
}

fn draw_card_icon(painter: &Painter, p: &Palette, tile: Rect, icon: CardIcon, selected: bool) {
    widgets::icon_tile(painter, p, tile, selected);
    let glyph = Rect::from_center_size(tile.center(), vec2(26.0, 26.0));
    match icon {
        CardIcon::Download => widgets::icon_download(painter, glyph, p.primary),
        CardIcon::File => widgets::icon_file(painter, glyph, p.primary),
        CardIcon::Offline => widgets::icon_offline(painter, glyph, p.primary),
        CardIcon::Usb => widgets::icon_usb(painter, glyph, p.primary),
    }
}

fn option_card_height(painter: &Painter, card_w: f32, desc: &str, extra: Option<&str>, busy: bool) -> f32 {
    // Same text column as draw_option_card: 20 px inset, 48 px tile, 16 px gap, 30 px arrow/badge zone, 20 px inset.
    let text_w = (card_w - 134.0).max(1.0);
    let mut h = 18.0 + 22.0 + 3.0 + widgets::paragraph_height(painter, desc, theme::regular(14.0), text_w);
    if let Some(e) = extra {
        h += 5.0 + widgets::paragraph_height(painter, e, theme::medium(13.5), text_w);
    }
    if busy {
        h += 10.0 + 6.0;
    }
    h += 18.0;
    h.max(84.0)
}

#[allow(clippy::too_many_arguments)]
fn draw_option_card(
    painter: &Painter,
    p: &Palette,
    rect: Rect,
    icon: CardIcon,
    title: &str,
    desc: &str,
    extra: Option<&str>,
    selected: bool,
    progress: Option<f32>,
) {
    let tile = Rect::from_center_size(pos2(rect.left() + 20.0 + 24.0, rect.center().y), vec2(48.0, 48.0));
    draw_card_icon(painter, p, tile, icon, selected);
    let tx = rect.left() + 20.0 + 48.0 + 16.0;
    let tw = rect.right() - 20.0 - 30.0 - tx;
    let mut ty = rect.top() + 18.0;
    widgets::line(painter, pos2(tx, ty), Align2::LEFT_TOP, title, theme::medium(16.0), p.text);
    ty += 22.0 + 3.0;
    ty += widgets::paragraph(
        painter,
        Rect::from_min_size(pos2(tx, ty), vec2(tw, 40.0)),
        desc,
        theme::regular(14.0),
        p.secondary,
        Align::LEFT,
    );
    let mut bottom = ty;
    if let Some(e) = extra {
        ty += 5.0;
        let col = if progress.is_some() { p.secondary } else { p.primary };
        ty += widgets::paragraph(
            painter,
            Rect::from_min_size(pos2(tx, ty), vec2(tw, 40.0)),
            e,
            theme::medium(13.5),
            col,
            Align::LEFT,
        );
        bottom = ty;
    }
    if let Some(frac) = progress {
        let bar = Rect::from_min_size(pos2(tx, bottom + 10.0), vec2(tw, 6.0));
        widgets::progress_bar(painter, p, bar, frac);
    }
    let cy = rect.center().y;
    if selected {
        widgets::badge_check(painter, p, pos2(rect.right() - 34.0, cy), 12.0);
    } else {
        let c = pos2(rect.right() - 34.0, cy);
        widgets::stroke_path(painter, &[c + vec2(-5.0, -8.0), c + vec2(3.0, 0.0), c + vec2(-5.0, 8.0)], 2.0, p.secondary);
    }
}

fn draw_drive_card(painter: &Painter, p: &Palette, rect: Rect, d: &DriveInfo, selected: bool) {
    let tile = Rect::from_center_size(pos2(rect.left() + 20.0 + 24.0, rect.center().y), vec2(48.0, 48.0));
    draw_card_icon(painter, p, tile, CardIcon::Usb, selected);
    let tx = rect.left() + 20.0 + 48.0 + 16.0;
    let size_text = util::format_bytes(d.size_bytes);
    let size_font = theme::medium(14.0);
    let sg = painter.layout_no_wrap(size_text, size_font, p.secondary);
    let badge_w = if selected { 26.0 } else { 0.0 };
    let size_left = rect.right() - 22.0 - badge_w - sg.size().x;
    let tw = (size_left - 12.0 - tx).max(80.0);
    let title = d.model();
    widgets::paragraph(
        painter,
        Rect::from_min_size(pos2(tx, rect.center().y - 22.0), vec2(tw, 22.0)),
        &title,
        theme::medium(16.0),
        p.text,
        Align::LEFT,
    );
    let detail = d.details();
    widgets::paragraph(
        painter,
        Rect::from_min_size(pos2(tx, rect.center().y + 2.0), vec2(tw, 20.0)),
        &detail,
        theme::regular(13.5),
        p.secondary,
        Align::LEFT,
    );
    painter.galley(pos2(size_left, rect.center().y - sg.size().y / 2.0), sg, p.secondary);
    if selected {
        widgets::badge_check(painter, p, pos2(rect.right() - 24.0, rect.center().y), 11.0);
    }
}

fn draw_summary_row(painter: &Painter, p: &Palette, card: Rect, offset_y: f32, icon: CardIcon, label: &str, title: &str, sub: &str) {
    let tile = Rect::from_min_size(pos2(card.left() + 16.0, card.top() + offset_y + 2.0), vec2(40.0, 40.0));
    draw_card_icon(painter, p, tile, icon, false);
    let tx = tile.right() + 12.0;
    let tw = card.right() - 16.0 - tx;
    widgets::line(painter, pos2(tx, card.top() + offset_y), Align2::LEFT_TOP, label, theme::medium(11.0), p.secondary);
    widgets::paragraph(
        painter,
        Rect::from_min_size(pos2(tx, card.top() + offset_y + 14.0), vec2(tw, 20.0)),
        title,
        theme::medium(15.0),
        p.text,
        Align::LEFT,
    );
    widgets::paragraph(
        painter,
        Rect::from_min_size(pos2(tx, card.top() + offset_y + 33.0), vec2(tw, 16.0)),
        sub,
        theme::regular(12.5),
        p.secondary,
        Align::LEFT,
    );
}

fn short_hash(hash: Option<&[u8; 32]>) -> String {
    match hash {
        Some(h) => format!("{}...", &util::sha256_hex(h)[..12]),
        None => "not computed".to_string(),
    }
}

