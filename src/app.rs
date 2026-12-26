//! The settings window. Runs as its own process (`scr8 --settings`), started
//! by the background service; it edits the settings file and tells the
//! service over `ipc` to reload, pause hotkeys while recording one, etc.

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use crossbeam_channel::{Receiver, unbounded};
use eframe::egui::{self, Color32, RichText, ViewportCommand};

use crate::config::{BindKind, Config, Encoding, ImageFormat, JPG_QUALITY, PngLevel, Region};
use crate::controls::{Control, Controls, Trigger};
use crate::hotkey::Hotkey;
use crate::ipc::{self, Status, ToService, ToSettings};
use crate::{autostart, bench, capture, picker};

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Binds,
    Controls,
    Advanced,
}

/// Which of a bind's two hotkeys is meant.
#[derive(PartialEq, Clone, Copy)]
enum Slot {
    /// Takes the screenshot.
    Shot,
    /// Opens area editing.
    Edit,
}

/// An area picker running for a bind.
struct Selecting {
    id: u64,
    rx: Receiver<Option<Region>>,
    /// Show the settings window again afterwards (it was open before).
    reopen: bool,
}

/// A button pressed on a bind card, applied after the list is drawn.
#[derive(Clone, Copy)]
enum Action {
    Rename,
    Toggle,
    Record(Slot),
    ClearEdit,
    Select,
    Folder,
    Open,
}

/// Steps left for a bind that was just created.
#[derive(PartialEq, Clone, Copy)]
enum Wizard {
    Folder,
    Hotkey,
}

pub struct App {
    cfg: Config,
    /// Link to the background service, and what it sent us.
    link: Option<ipc::Sender>,
    inbox: Receiver<ToSettings>,
    /// Saved count, errors and hotkey problems, as reported by the service.
    status: Status,
    tab: Tab,
    recording: Option<(u64, Slot)>,
    /// The control whose new button or key is awaited.
    recording_control: Option<Control>,
    selecting: Option<Selecting>,
    wizard: Option<(u64, Wizard)>,
    permission_ok: bool,
    notice: Option<String>,
    bench_source: Option<u64>,
    bench_rx: Option<Receiver<Result<bench::Report, String>>>,
    bench_report: Option<Result<bench::Report, String>>,
    /// Started via autostart: the window was created off-screen and must be
    /// hidden on the first frame, then centered when first shown.
    start_hidden: bool,
    needs_centering: bool,
    first_frame: bool,
    /// Whether the window is on screen (egui doesn't always know).
    visible: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, start_hidden: bool) -> Self {
        let (tx, inbox) = unbounded();
        let c = cc.egui_ctx.clone();
        let link = ipc::connect(move |msg| {
            let _ = tx.send(msg);
            c.request_repaint();
        });

        let mut style = (*cc.egui_ctx.global_style()).clone();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 4.0);
        cc.egui_ctx.set_global_style(style);

        let notice = link
            .is_none()
            .then(|| "Can't reach the scr8 background process; hotkeys may not work".to_owned());
        let app = Self {
            cfg: Config::load(),
            link,
            inbox,
            status: Status {
                hotkeys_available: true,
                ..Default::default()
            },
            tab: Tab::Binds,
            recording: None,
            recording_control: None,
            selecting: None,
            wizard: None,
            permission_ok: capture::ensure_permission(),
            notice,
            bench_source: None,
            bench_rx: None,
            bench_report: None,
            start_hidden,
            needs_centering: start_hidden,
            first_frame: true,
            visible: !start_hidden,
        };
        app.tell(ToService::Visible(!start_hidden));
        app
    }

    fn tell(&self, msg: ToService) {
        if let Some(link) = &self.link {
            link.send(&msg);
        }
    }

    fn clear_errors(&mut self) {
        self.notice = None;
        self.status.last_error = None;
        self.tell(ToService::ClearErrors);
    }

    /// Writes the settings file and has the service pick it up.
    fn save(&mut self) {
        match self.cfg.save() {
            Ok(()) => self.tell(ToService::Reload),
            Err(e) => self.notice = Some(format!("Can't save settings: {e}")),
        }
    }

    fn show_window(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if std::mem::take(&mut self.needs_centering)
            && let Some(w) = frame.winit_window()
            && let Some(m) = w.primary_monitor()
        {
            let (mp, ms, ws) = (m.position(), m.size(), w.outer_size());
            let ppp = w.scale_factor() as f32;
            let x = mp.x as f32 + (ms.width as f32 - ws.width as f32) / 2.0;
            let y = mp.y as f32 + (ms.height as f32 - ws.height as f32) / 2.0;
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(x / ppp, y / ppp)));
        }
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        self.visible = true;
        self.tell(ToService::Visible(true));
    }

    fn hide_window(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        self.visible = false;
        self.tell(ToService::Visible(false));
    }

    /// Hides the settings window and runs the picker as a child process.
    fn start_select(&mut self, ctx: &egui::Context, id: u64) {
        if self.is_recording() {
            self.stop_recording();
        }
        let initial = self.bind(id).and_then(|b| b.region);
        let reopen = self.visible;
        if reopen {
            self.hide_window(ctx);
        }
        let (tx, rx) = unbounded();
        let c = ctx.clone();
        std::thread::spawn(move || {
            // Let the window fade out so it isn't in the frozen screenshot.
            if reopen {
                std::thread::sleep(Duration::from_millis(250));
            }
            let _ = tx.send(picker::pick_area(initial));
            c.request_repaint();
        });
        self.selecting = Some(Selecting { id, rx, reopen });
    }

    fn pick_folder(&mut self, id: u64) {
        let current = self.bind(id).and_then(|b| b.folder.clone());
        let mut dialog = rfd::FileDialog::new().set_title("Where to save screenshots");
        // New binds start on the Desktop; existing ones reopen their folder.
        if let Some(dir) = current.or_else(dirs::desktop_dir) {
            dialog = dialog.set_directory(dir);
        }
        if let Some(folder) = dialog.pick_folder() {
            if let Some(b) = self.bind_mut(id) {
                b.folder = Some(folder);
            }
            self.save();
        }
    }

    fn start_recording(&mut self, id: u64, slot: Slot) {
        self.recording = Some((id, slot));
        self.recording_control = None;
        // Registered hotkeys would swallow the keys we want to see.
        self.tell(ToService::PauseHotkeys);
    }

    fn start_recording_control(&mut self, control: Control) {
        self.recording = None;
        self.recording_control = Some(control);
        self.tell(ToService::PauseHotkeys);
    }

    fn is_recording(&self) -> bool {
        self.recording.is_some() || self.recording_control.is_some()
    }

    fn stop_recording(&mut self) {
        self.recording = None;
        self.recording_control = None;
        self.tell(ToService::ResumeHotkeys);
    }

    fn bind(&self, id: u64) -> Option<&crate::config::Bind> {
        self.cfg.binds.iter().find(|b| b.id == id)
    }

    fn bind_mut(&mut self, id: u64) -> Option<&mut crate::config::Bind> {
        self.cfg.binds.iter_mut().find(|b| b.id == id)
    }

    fn handle_recording(&mut self, ctx: &egui::Context) {
        let Some((id, slot)) = self.recording else {
            return;
        };
        let presses: Vec<(egui::Key, egui::Modifiers)> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key {
                        key,
                        physical_key,
                        pressed: true,
                        repeat: false,
                        modifiers,
                        ..
                    } => Some((physical_key.unwrap_or(*key), *modifiers)),
                    _ => None,
                })
                .collect()
        });
        for (key, mods) in presses {
            if key == egui::Key::Escape && !mods.any() {
                self.stop_recording();
                return;
            }
            if let Some(hk) = Hotkey::from_press(key, mods) {
                // Every hotkey of every bind must be unique.
                let dup = self.cfg.binds.iter().find_map(|b| {
                    let clash = |s: Slot, h: &Option<Hotkey>| {
                        (b.id, s) != (id, slot) && h.as_ref() == Some(&hk)
                    };
                    (clash(Slot::Shot, &b.hotkey) || clash(Slot::Edit, &b.edit_hotkey))
                        .then(|| b.name.clone())
                });
                if let Some(other) = dup {
                    self.notice = Some(format!("{} is already used by \"{other}\"", hk.label()));
                    continue;
                }
                // Its hotkey would swallow the key while the screen is frozen.
                if hk.bare_key().is_some_and(|k| self.cfg.controls.uses_key(k)) {
                    self.notice = Some(format!("{} is already used in Controls", hk.label()));
                    continue;
                }
                if let Some(b) = self.bind_mut(id) {
                    match slot {
                        Slot::Shot => b.hotkey = Some(hk),
                        Slot::Edit => b.edit_hotkey = Some(hk),
                    }
                }
                self.notice = None;
                self.save();
                self.stop_recording();
                return;
            }
        }
    }

    /// Waits for a mouse button or key for a control.
    fn handle_recording_control(&mut self, ctx: &egui::Context) {
        let Some(control) = self.recording_control else {
            return;
        };
        let pressed = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                // On release, so the rest of the click doesn't press
                // whatever is under the pointer.
                egui::Event::PointerButton {
                    button,
                    pressed: false,
                    ..
                } => Trigger::from_button(*button),
                egui::Event::Key {
                    key,
                    physical_key,
                    pressed: true,
                    repeat: false,
                    ..
                } => Trigger::from_key(physical_key.unwrap_or(*key)),
                _ => None,
            })
        });
        let Some(trigger) = pressed else {
            return;
        };
        if trigger == Trigger::ESC && control != Control::Cancel {
            self.stop_recording();
            return;
        }
        let bind = self.cfg.binds.iter().find(|b| {
            [&b.hotkey, &b.edit_hotkey]
                .into_iter()
                .flatten()
                .any(|h| h.bare_key() == Some(trigger.label()))
        });
        let taken_by = match bind {
            Some(b) => Some(b.name.clone()),
            None => (self.cfg.controls.set(control, trigger))
                .err()
                .map(|c| c.label().to_owned()),
        };
        match taken_by {
            Some(other) => {
                self.notice = Some(format!(
                    "{} is already used by \"{other}\"",
                    trigger.label()
                ));
            }
            None => {
                self.notice = None;
                self.save();
                self.stop_recording();
            }
        }
    }

    fn poll_background(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        while let Ok(msg) = self.inbox.try_recv() {
            match msg {
                ToSettings::Status(s) => self.status = s,
                ToSettings::Reload => self.cfg = Config::load(),
                ToSettings::Show => self.show_window(ctx, frame),
                ToSettings::Hide => self.hide_window(ctx),
                ToSettings::Exit => std::process::exit(0),
            }
        }

        if let Some(sel) = &self.selecting
            && let Ok(result) = sel.rx.try_recv()
        {
            let (id, reopen) = (sel.id, sel.reopen);
            self.selecting = None;
            if reopen {
                self.show_window(ctx, frame);
            }
            match result {
                Some(region) => {
                    if let Some(b) = self.bind_mut(id) {
                        b.region = Some(region);
                    }
                    self.save();
                    if self.wizard.is_some_and(|(w, _)| w == id) {
                        self.wizard = Some((id, Wizard::Folder));
                    }
                }
                None => {
                    // Cancelled while creating: drop the empty bind.
                    if self.wizard.is_some_and(|(w, _)| w == id) {
                        self.wizard = None;
                        if self.bind(id).is_some_and(|b| b.region.is_none()) {
                            self.cfg.binds.retain(|b| b.id != id);
                            self.save();
                        }
                    }
                }
            }
        }

        if let Some(rx) = &self.bench_rx
            && let Ok(r) = rx.try_recv()
        {
            self.bench_report = Some(r);
            self.bench_rx = None;
        }

        if ctx.input(|i| i.viewport().close_requested()) {
            // Hotkeys are paused while recording; don't leave them off.
            if self.is_recording() {
                self.stop_recording();
            }
            if self.cfg.keep_settings_open {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.hide_window(ctx);
            } else {
                // Unload: the service starts a fresh window next time.
                self.tell(ToService::Visible(false));
                std::process::exit(0);
            }
        }
    }

    fn binds_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui
                .button("➕ New bind")
                .on_hover_text("Captures the same area at every press")
                .clicked()
            {
                let id = self.cfg.new_bind(BindKind::Fixed).id;
                self.save();
                self.wizard = Some((id, Wizard::Folder));
                self.start_select(ui.ctx(), id);
            }
            if ui
                .button("➕ New free-area bind")
                .on_hover_text("Freezes the screen so you can drag a new area at every press")
                .clicked()
            {
                let id = self.cfg.new_bind(BindKind::Free).id;
                self.save();
                self.wizard = Some((id, Wizard::Folder));
            }
        });
        ui.add_space(4.0);

        if self.cfg.binds.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("No binds yet").size(18.0));
                ui.label(RichText::new("Create one to start taking screenshots").weak());
            });
            return;
        }

        let mut delete = None;
        let mut action: Option<(u64, Action)> = None;
        let [drag, shoot] =
            [Control::Drag, Control::Shoot].map(|c| self.cfg.controls.get(c).label());
        let orange = Color32::from_rgb(255, 170, 40);
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                let ids: Vec<u64> = self.cfg.binds.iter().map(|b| b.id).collect();
                for id in ids {
                    let recording = self.recording.filter(|r| r.0 == id).map(|r| r.1);
                    let error = self.status.bind_errors.get(&id).cloned();
                    let Some(b) = self.cfg.binds.iter_mut().find(|b| b.id == id) else {
                        continue;
                    };
                    let free = b.kind == BindKind::Free;
                    egui::Frame::group(ui.style())
                        .inner_margin(10.0)
                        .corner_radius(6.0)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let name = ui.add(
                                    egui::TextEdit::singleline(&mut b.name)
                                        .desired_width(180.0)
                                        .font(egui::TextStyle::Heading),
                                );
                                if name.lost_focus() {
                                    action = Some((id, Action::Rename));
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.button("🗑").on_hover_text("Delete bind").clicked()
                                        {
                                            delete = Some(id);
                                        }
                                        if toggle(ui, &mut b.enabled)
                                            .on_hover_text("Turn this bind on or off")
                                            .changed()
                                        {
                                            action = Some((id, Action::Toggle));
                                        }
                                        if !b.enabled {
                                            ui.label(RichText::new("off").weak());
                                        } else if error.is_none() && b.is_ready() {
                                            status_dot(
                                                ui,
                                                "active",
                                                Color32::from_rgb(60, 180, 90),
                                            );
                                        }
                                    },
                                );
                            });
                            // Dim the settings of a disabled bind; they stay editable.
                            if !b.enabled {
                                ui.multiply_opacity(0.55);
                            }
                            egui::Grid::new(("grid", id))
                                .num_columns(3)
                                .spacing([12.0, 6.0])
                                .show(ui, |ui| {
                                    ui.label("Hotkey");
                                    let text = if recording == Some(Slot::Shot) {
                                        RichText::new("Press keys…  (Esc cancels)").color(orange)
                                    } else {
                                        match &b.hotkey {
                                            Some(h) => RichText::new(h.label()).strong(),
                                            None => RichText::new("not set").weak(),
                                        }
                                    };
                                    value_cell(ui, |ui| {
                                        ui.add(egui::Label::new(text).truncate());
                                    });
                                    let label = if recording == Some(Slot::Shot) {
                                        "Cancel"
                                    } else if b.hotkey.is_some() {
                                        "Change"
                                    } else {
                                        "Set hotkey"
                                    };
                                    if ui.button(label).clicked() {
                                        action = Some((id, Action::Record(Slot::Shot)));
                                    }
                                    ui.end_row();

                                    ui.label("Area");
                                    value_cell(ui, |ui| {
                                        let text = match b.region {
                                            _ if free => RichText::new("dragged at every press"),
                                            Some(r) => RichText::new(format!(
                                                "{} × {}  at  {}, {}",
                                                r.w, r.h, r.x, r.y
                                            )),
                                            None => RichText::new("not set").weak(),
                                        };
                                        ui.add(egui::Label::new(text).truncate());
                                    });
                                    ui.horizontal(|ui| {
                                        if free {
                                            ui.label(
                                                RichText::new(format!(
                                                    "{drag} + drag, then {shoot}"
                                                ))
                                                .weak(),
                                            )
                                            .on_hover_text(format!(
                                                "Press the hotkey: the screen freezes.\n\
                                                 1.  Hold {drag} and drag over the area.\n\
                                                 2.  Still holding it, press {shoot} to save.\n\
                                                 Letting go of {drag} clears the area. \
                                                 Change the buttons on the Controls tab."
                                            ));
                                            return;
                                        }
                                        let label = if b.region.is_some() {
                                            "Edit area"
                                        } else {
                                            "Select area"
                                        };
                                        if ui.add(first_button(label)).clicked() {
                                            action = Some((id, Action::Select));
                                        }
                                        // Hotkey that opens this editor from anywhere.
                                        let edit = if recording == Some(Slot::Edit) {
                                            RichText::new("Press keys…  (Esc)").color(orange)
                                        } else {
                                            match &b.edit_hotkey {
                                                Some(h) => RichText::new(h.label()),
                                                None => RichText::new("➕ Edit hotkey"),
                                            }
                                        };
                                        if ui
                                            .button(edit)
                                            .on_hover_text(
                                                "Hotkey that opens area editing for this bind",
                                            )
                                            .clicked()
                                        {
                                            action = Some((id, Action::Record(Slot::Edit)));
                                        }
                                        if b.edit_hotkey.is_some()
                                            && recording != Some(Slot::Edit)
                                            && ui
                                                .small_button("✖")
                                                .on_hover_text("Remove edit hotkey")
                                                .clicked()
                                        {
                                            action = Some((id, Action::ClearEdit));
                                        }
                                    });
                                    ui.end_row();

                                    ui.label("Folder");
                                    value_cell(ui, |ui| match &b.folder {
                                        Some(f) => {
                                            ui.add(egui::Label::new(short_path(f)).truncate())
                                                .on_hover_text(f.display().to_string());
                                        }
                                        None => {
                                            ui.label(RichText::new("not set").weak());
                                        }
                                    });
                                    ui.horizontal(|ui| {
                                        if ui.add(first_button("Choose…")).clicked() {
                                            action = Some((id, Action::Folder));
                                        }
                                        if b.folder.is_some() && ui.button("Open").clicked() {
                                            action = Some((id, Action::Open));
                                        }
                                    });
                                    ui.end_row();
                                });
                            if let Some(e) = error {
                                ui.colored_label(Color32::from_rgb(230, 80, 70), e);
                            }
                        });
                    ui.add_space(6.0);
                }
            });

        if let Some(id) = delete {
            self.cfg.binds.retain(|b| b.id != id);
            if self.recording.is_some_and(|r| r.0 == id) {
                self.recording = None;
            }
            self.save();
        }
        if let Some((id, what)) = action {
            match what {
                Action::Rename | Action::Toggle => self.save(),
                Action::Record(slot) => {
                    if self.recording == Some((id, slot)) {
                        self.stop_recording();
                    } else {
                        self.start_recording(id, slot);
                    }
                }
                Action::ClearEdit => {
                    if let Some(b) = self.bind_mut(id) {
                        b.edit_hotkey = None;
                    }
                    self.save();
                }
                Action::Select => self.start_select(ui.ctx(), id),
                Action::Folder => self.pick_folder(id),
                Action::Open => {
                    if let Some(f) = self.bind(id).and_then(|b| b.folder.clone()) {
                        open_folder(&f);
                    }
                }
            }
        }
    }

    fn controls_tab(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new(
                "Mouse buttons and keys that work while the screen is frozen. \
                 A button or key that's already taken swaps places.",
            )
            .weak(),
        );
        ui.add_space(6.0);
        let mut record = None;
        for control in Control::ALL {
            let recording = self.recording_control == Some(control);
            egui::Frame::group(ui.style())
                .inner_margin(10.0)
                .corner_radius(6.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(control.label()).strong());
                            ui.label(RichText::new(control.hint()).weak());
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let text = if recording {
                                RichText::new("Press a button or key…")
                                    .color(Color32::from_rgb(255, 170, 40))
                            } else {
                                RichText::new(self.cfg.controls.get(control).label()).strong()
                            };
                            let button = egui::Button::new(text).min_size(egui::vec2(170.0, 28.0));
                            if ui.add(button).on_hover_text("Click to change").clicked() {
                                record = Some(control);
                            }
                        });
                    });
                });
            ui.add_space(4.0);
        }
        if let Some(control) = record {
            self.start_recording_control(control);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let changed = self.cfg.controls != Controls::default();
            if ui
                .add_enabled(changed, egui::Button::new("Reset to defaults"))
                .clicked()
            {
                self.cfg.controls = Controls::default();
                self.save();
            }
            if self.recording_control.is_some_and(|c| c != Control::Cancel) {
                ui.label(RichText::new("Esc: leave it as it was").weak());
            }
        });
    }

    fn advanced_tab(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        ui.heading("File format");
        let mut format = self.cfg.format;
        ui.radio_value(
            &mut format,
            ImageFormat::Png,
            "PNG  —  Lossless: every pixel is kept (recommended)",
        );
        ui.radio_value(
            &mut format,
            ImageFormat::Jpg,
            "JPG  —  Much smaller files for photos and video, slightly lossy",
        );
        if format != self.cfg.format {
            self.cfg.format = format;
            self.save();
        }

        ui.add_space(12.0);
        match format {
            ImageFormat::Png => {
                ui.heading("PNG compression");
                ui.label(RichText::new("The level changes only file size and save time, never quality. Results depend on the computer and on what's on screen, so check them with the test below.").weak());
                ui.add_space(4.0);
                let mut level = self.cfg.png_level;
                for l in PngLevel::ALL {
                    ui.radio_value(&mut level, l, format!("{}  —  {}", l.label(), l.hint()));
                }
                if level != self.cfg.png_level {
                    self.cfg.png_level = level;
                    self.save();
                }
            }
            ImageFormat::Jpg => {
                ui.heading("JPG quality");
                ui.label(
                    RichText::new(
                        "Higher is sharper and bigger. From 90 up, colored text stays crisp too.",
                    )
                    .weak(),
                );
                ui.add_space(4.0);
                let mut quality = self.cfg.jpg_quality();
                let slider = ui.add(egui::Slider::new(&mut quality, JPG_QUALITY));
                self.cfg.jpg_quality = quality;
                // Write the file once per drag, not at every step of it.
                if slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
                    self.save();
                }
            }
        }

        ui.add_space(12.0);
        ui.heading("Speed test");
        ui.label(RichText::new("Captures an area and encodes it in every way to show real timings and sizes on this computer.").weak());
        ui.add_space(4.0);

        let primary = frame
            .winit_window()
            .and_then(|w| w.primary_monitor())
            .map(|m| {
                let (p, s) = (m.position(), m.size());
                let k = if cfg!(target_os = "macos") {
                    m.scale_factor()
                } else {
                    1.0
                };
                Region {
                    x: (p.x as f64 / k) as i32,
                    y: (p.y as f64 / k) as i32,
                    w: (s.width as f64 / k) as u32,
                    h: (s.height as f64 / k) as u32,
                }
            });
        let sources: Vec<(Option<u64>, String, Option<Region>)> =
            std::iter::once((None, "Full primary screen".to_string(), primary))
                .chain(
                    self.cfg
                        .binds
                        .iter()
                        .filter(|b| b.region.is_some())
                        .map(|b| (Some(b.id), b.name.clone(), b.region)),
                )
                .collect();
        if !sources.iter().any(|s| s.0 == self.bench_source) {
            self.bench_source = None;
        }
        let running = self.bench_rx.is_some();
        ui.horizontal(|ui| {
            let current = sources
                .iter()
                .find(|s| s.0 == self.bench_source)
                .map(|s| s.1.clone())
                .unwrap_or_default();
            egui::ComboBox::from_id_salt("bench-src")
                .selected_text(current)
                .width(200.0)
                .show_ui(ui, |ui| {
                    for (id, name, _) in &sources {
                        ui.selectable_value(&mut self.bench_source, *id, name);
                    }
                });
            let region = sources
                .iter()
                .find(|s| s.0 == self.bench_source)
                .and_then(|s| s.2);
            if ui
                .add_enabled(
                    !running && region.is_some(),
                    egui::Button::new("▶ Run test"),
                )
                .clicked()
                && let Some(r) = region
            {
                let (tx, rx) = unbounded();
                let c = ui.ctx().clone();
                let quality = self.cfg.jpg_quality();
                std::thread::spawn(move || {
                    let _ = tx.send(bench::run(r, quality));
                    c.request_repaint();
                });
                self.bench_rx = Some(rx);
                self.bench_report = None;
            }
            if running {
                ui.spinner();
            }
        });

        match &self.bench_report {
            Some(Ok(rep)) => {
                ui.add_space(6.0);
                ui.label(format!(
                    "Area {} × {} px  ·  capture {:.1} ms  ·  up to ~{:.0} shots/s",
                    rep.width,
                    rep.height,
                    rep.capture_ms,
                    1000.0 / rep.capture_ms.max(0.1)
                ));
                egui::Grid::new("bench")
                    .striped(true)
                    .num_columns(5)
                    .spacing([18.0, 4.0])
                    .show(ui, |ui| {
                        for h in ["Format", "Encode", "Write", "Total", "Size"] {
                            ui.label(RichText::new(h).strong());
                        }
                        ui.end_row();
                        for row in &rep.rows {
                            let name = match row.encoding {
                                Encoding::Png(level) => format!("PNG {}", level.label()),
                                Encoding::Jpg(quality) => format!("JPG {quality}"),
                            };
                            let name = if row.encoding == self.cfg.encoding() {
                                RichText::new(format!("{name} ✔")).strong()
                            } else {
                                RichText::new(name)
                            };
                            ui.label(name);
                            ui.label(format!("{:.1} ms", row.encode_ms));
                            ui.label(format!("{:.1} ms", row.write_ms));
                            ui.label(format!(
                                "{:.1} ms",
                                rep.capture_ms + row.encode_ms + row.write_ms
                            ));
                            ui.label(human_size(row.bytes));
                            ui.end_row();
                        }
                    });
            }
            Some(Err(e)) => {
                ui.colored_label(Color32::from_rgb(230, 80, 70), e);
            }
            None => {}
        }

        ui.add_space(12.0);
        ui.heading("System");
        let mut auto = self.cfg.autostart;
        if ui
            .checkbox(&mut auto, "Start with system (runs in the tray)")
            .changed()
        {
            match autostart::apply(auto) {
                Ok(()) => {
                    self.cfg.autostart = auto;
                    self.save();
                }
                Err(e) => self.notice = Some(format!("Autostart: {e}")),
            }
        }
        let mut keep = self.cfg.keep_settings_open;
        if ui
            .checkbox(&mut keep, "Keep this window loaded (opens instantly)")
            .on_hover_text(
                "Off: the window is unloaded when closed, so scr8 uses much less memory \
                 in the background, and takes a moment longer to open.",
            )
            .changed()
        {
            self.cfg.keep_settings_open = keep;
            self.save();
        }
        if let Some(path) = Config::path() {
            ui.label(
                RichText::new(format!("Settings file: {}", path.display()))
                    .weak()
                    .small(),
            );
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if std::mem::take(&mut self.start_hidden) {
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        } else if std::mem::take(&mut self.first_frame) {
            // Windows may open a window minimized when its launcher isn't
            // in the foreground; make sure it comes up normally.
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        self.poll_background(ctx, frame);
        if self.selecting.is_some() || self.bench_rx.is_some() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_recording(&ctx);
        // While a control waits for a mouse button, clicks only mean that.
        let locked = self.recording_control.is_some();
        self.handle_recording_control(&ctx);

        // Continue the new-bind flow once the window is back.
        if self.selecting.is_none()
            && let Some((id, Wizard::Folder)) = self.wizard
        {
            self.wizard = Some((id, Wizard::Hotkey));
            if self.bind(id).is_some_and(|b| b.folder.is_none()) {
                self.pick_folder(id);
            }
        } else if self.selecting.is_none()
            && let Some((id, Wizard::Hotkey)) = self.wizard
        {
            self.wizard = None;
            if self.bind(id).is_some_and(|b| b.hotkey.is_none()) {
                self.start_recording(id, Slot::Shot);
            }
        }

        egui::Panel::top("tabs").show(ui, |ui| {
            if locked {
                ui.disable();
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Binds, RichText::new("Binds").size(15.0));
                ui.selectable_value(
                    &mut self.tab,
                    Tab::Controls,
                    RichText::new("Controls").size(15.0),
                );
                ui.selectable_value(
                    &mut self.tab,
                    Tab::Advanced,
                    RichText::new("Advanced").size(15.0),
                );
            });
            ui.add_space(4.0);
        });

        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                let saved = self.status.saved;
                ui.label(RichText::new(format!("Saved this session: {saved}")).weak());
                let unavailable = (!self.status.hotkeys_available)
                    .then(|| "Global hotkeys are unavailable on this system".to_owned());
                let err = self.status.last_error.clone();
                if let Some(e) = err.or_else(|| self.notice.clone()).or(unavailable) {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("✖").on_hover_text("Dismiss").clicked() {
                            self.clear_errors();
                        }
                        let text = RichText::new(&e).color(Color32::from_rgb(230, 80, 70));
                        ui.add(egui::Label::new(text).truncate()).on_hover_text(e);
                    });
                }
            });
        });

        egui::CentralPanel::default().show(ui, |ui| {
            if !self.permission_ok {
                ui.colored_label(
                    Color32::from_rgb(255, 170, 40),
                    "Screen Recording permission is required. Enable scr8 in System Settings > Privacy & Security > Screen Recording, then restart scr8.",
                );
                if ui.button("Check again").clicked() {
                    self.permission_ok = capture::ensure_permission();
                }
                ui.separator();
            }
            match self.tab {
                Tab::Binds => self.binds_tab(ui),
                Tab::Controls => {
                    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                        if locked {
                            ui.disable();
                        }
                        self.controls_tab(ui);
                    });
                }
                Tab::Advanced => {
                    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.advanced_tab(ui, frame));
                }
            }
        });

        // Keep the "saved" counter fresh while visible.
        ctx.request_repaint_after(Duration::from_millis(500));
    }
}

/// Middle column of a bind card. A fixed width lines the buttons up across
/// all cards; long values are cut with an ellipsis.
fn value_cell(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    const WIDTH: f32 = 190.0;
    let size = egui::vec2(WIDTH, ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_width(WIDTH);
            add(ui);
        },
    );
}

/// Leading button of a bind row; equal widths keep the buttons after it
/// lined up under each other.
fn first_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(text).min_size(egui::vec2(96.0, 0.0))
}

/// An on/off switch.
fn toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let size = egui::vec2(2.0, 1.0) * ui.spacing().interact_size.y;
    let (rect, mut resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_responsive(resp.id, *on);
        let visuals = ui.style().interact_selectable(&resp, *on);
        let rect = rect.expand(visuals.expansion);
        let radius = 0.5 * rect.height();
        ui.painter().rect(
            rect,
            radius,
            visuals.bg_fill,
            visuals.bg_stroke,
            egui::StrokeKind::Inside,
        );
        let x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), t);
        let knob = egui::pos2(x, rect.center().y);
        ui.painter()
            .circle(knob, 0.75 * radius, visuals.bg_fill, visuals.fg_stroke);
    }
    resp
}

/// A colored dot followed by a label (the default font has no bullet glyph).
fn status_dot(ui: &mut egui::Ui, text: &str, color: Color32) {
    ui.label(RichText::new(text).color(color));
    let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
    ui.painter().circle_filled(dot.center(), 4.0, color);
}

fn short_path(p: &std::path::Path) -> String {
    if let Some(home) = dirs::home_dir()
        && let Ok(rest) = p.strip_prefix(&home)
    {
        return format!("~/{}", rest.display());
    }
    p.display().to_string()
}

fn human_size(bytes: usize) -> String {
    match bytes {
        b if b >= 1 << 20 => format!("{:.2} MB", b as f64 / (1 << 20) as f64),
        b => format!("{:.0} KB", b as f64 / 1024.0),
    }
}

fn open_folder(path: &PathBuf) {
    #[cfg(windows)]
    let _ = Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(path).spawn();
}
