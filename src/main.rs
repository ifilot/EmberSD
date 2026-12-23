#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(any(target_os = "macos", all(test, unix)))]
mod mac_disk;
#[cfg(windows)]
mod platform;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
mod transfer;
#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use crate::transfer::Card;
    use anyhow::{Result, bail};
    use std::{
        fs::File,
        path::{Path, PathBuf},
    };
    pub fn backup(_: &Path, _: &Card) -> Result<File> {
        bail!("Raw drive access requires Windows or macOS")
    }
    pub fn discard(_: &File) {}
    pub fn source(path: &Path) -> Result<File> {
        Ok(File::open(path)?)
    }
    pub struct Disk {
        pub file: File,
    }
    impl Disk {
        pub fn eject(self) -> Result<()> {
            bail!("Raw drive access requires Windows or macOS")
        }
    }
    pub fn lock(_: &Card, _: bool, _: &File) -> Result<Disk> {
        bail!("Raw drive access requires Windows or macOS")
    }
    pub fn scan() -> Result<Vec<Card>> {
        Ok(vec![])
    }
    pub fn dialog(_: bool) -> Option<PathBuf> {
        None
    }
}
use eframe::egui::*;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    time::Duration,
};
use transfer::{Card, Event, Job};
const SIZE: Vec2 = vec2(560., 420.);
const VERSION: &str = env!("CARGO_PKG_VERSION");
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
const INK: Color32 = Color32::from_rgb(28, 36, 55);
const MUTED: Color32 = Color32::from_rgb(95, 107, 130);
const RED: Color32 = Color32::from_rgb(222, 66, 34);
const LINE: Color32 = Color32::from_rgb(222, 227, 236);
const BG: Color32 = Color32::from_rgb(247, 249, 252);
const WHITE: Color32 = Color32::WHITE;
fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w, h))
}
fn label(ui: &Ui, x: f32, y: f32, text: impl ToString, size: f32, color: Color32) {
    ui.painter().text(
        pos2(x, y),
        Align2::LEFT_CENTER,
        text.to_string(),
        FontId::proportional(size),
        color,
    );
}
fn center(ui: &Ui, y: f32, text: impl ToString, size: f32, color: Color32) {
    ui.painter().text(
        pos2(SIZE.x / 2., y),
        Align2::CENTER_CENTER,
        text.to_string(),
        FontId::proportional(size),
        color,
    );
}
fn left_widget(ui: &mut Ui, area: Rect, widget: impl Widget) -> Response {
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(area)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| ui.add(widget),
    )
    .inner
}
fn button(ui: &mut Ui, r: Rect, name: &str, primary: bool, enabled: bool) -> bool {
    let res = ui.interact(
        r,
        ui.id().with(name),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hot = enabled && (res.hovered() || res.has_focus());
    let bg = if !enabled {
        LINE
    } else if primary {
        if hot {
            Color32::from_rgb(196, 51, 21)
        } else {
            RED
        }
    } else if hot {
        LINE
    } else {
        BG
    };
    ui.painter().rect_filled(r, 8, bg);
    ui.painter().text(
        r.center(),
        Align2::CENTER_CENTER,
        name,
        FontId::proportional(16.),
        if primary && enabled {
            WHITE
        } else if enabled {
            INK
        } else {
            MUTED
        },
    );
    enabled && res.on_hover_cursor(CursorIcon::PointingHand).clicked()
}
fn elevated_windows() -> bool {
    #[cfg(windows)]
    {
        platform::admin()
    }
    #[cfg(not(windows))]
    {
        false
    }
}
fn key(card: &Card) -> String {
    blake3::hash(format!("{card:?}").as_bytes())
        .to_hex()
        .to_string()
}
fn gb(n: u64) -> String {
    format!("{:.2} GB", n as f64 / 1e9)
}
struct DriveScan {
    cards: Vec<Card>,
    title: &'static str,
    detail: String,
}
impl DriveScan {
    fn empty(title: &'static str, detail: impl Into<String>) -> Self {
        Self {
            cards: vec![],
            title,
            detail: detail.into(),
        }
    }
}
fn scan_drives() -> anyhow::Result<DriveScan> {
    #[cfg(windows)]
    {
        platform::scan()
    }
    #[cfg(not(windows))]
    {
        Ok(DriveScan {
            cards: platform::scan()?,
            title: "Waiting for a card",
            detail: "Insert a card or connect a USB reader.".into(),
        })
    }
}
struct App {
    icons: Vec<TextureHandle>,
    about_open: bool,
    backup: bool,
    step: usize,
    path: Option<PathBuf>,
    card: Option<Card>,
    drives: DriveScan,
    scan: Receiver<anyhow::Result<DriveScan>>,
    pending: Option<String>,
    eject: bool,
    job: Option<Receiver<Event>>,
    cancel: Arc<AtomicBool>,
    progress: (&'static str, u64, u64, f64),
    done: Option<anyhow::Result<String>>,
    error: String,
    confirmed: bool,
}
impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let ctx = &cc.egui_ctx;
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        ctx.set_visuals(Visuals::light());
        let icons = [
            include_bytes!("../assets/pixel/ember.png").as_slice(),
            include_bytes!("../assets/pixel/image.png"),
            include_bytes!("../assets/pixel/card.png"),
            include_bytes!("../assets/pixel/bolt.png"),
        ]
        .into_iter()
        .map(|bytes| {
            let i = eframe::icon_data::from_png_bytes(bytes).unwrap();
            ctx.load_texture(
                "art",
                ColorImage::from_rgba_unmultiplied([i.width as usize, i.height as usize], &i.rgba),
                TextureOptions::NEAREST,
            )
        })
        .collect();
        let (tx, scan) = mpsc::channel();
        std::thread::spawn(move || {
            loop {
                if tx.send(scan_drives()).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        });
        let args: Vec<_> = std::env::args_os().collect();
        let resume = args.len() == 6 && args[1] == "--review" && elevated_windows();
        Self {
            icons,
            about_open: false,
            backup: resume && args[3] == "true",
            step: if resume { 1 } else { 0 },
            path: resume.then(|| PathBuf::from(&args[5])),
            pending: resume.then(|| args[2].to_string_lossy().into_owned()),
            card: None,
            drives: DriveScan::empty("Checking drives…", ""),
            scan,
            eject: !resume || args[4] == "true",
            job: None,
            cancel: Default::default(),
            progress: ("Preparing", 0, 0, 0.),
            done: None,
            error: String::new(),
            confirmed: false,
        }
    }
    fn icon(&self, ui: &Ui, id: usize, x: f32, y: f32, size: f32) {
        ui.painter().image(
            self.icons[id].id(),
            rect(x, y, size, size),
            rect(0., 0., 1., 1.),
            WHITE,
        );
    }
    fn select(&mut self, path: PathBuf) {
        if !self.backup
            && (!path.is_file()
                || !transfer::FORMATS.contains(&transfer::extension(&path).as_str()))
        {
            self.error = "Select an IMG, ISO, ZIP, GZ, XZ or ZST file.".into();
            return;
        }
        if self.backup && (path.exists() || transfer::extension(&path) != "img") {
            self.error = "Choose a new .img filename.".into();
            return;
        }
        self.path = Some(path);
        self.step = 1;
        self.error.clear();
        self.confirmed = false;
    }
    fn start(&mut self, _ctx: &Context) {
        let path = self.path.clone().unwrap();
        let card = self.card.clone().unwrap();
        let (backup, eject) = (self.backup, self.eject);
        #[cfg(windows)]
        if !elevated_windows() {
            match platform::elevate(&path, &key(&card), backup, eject) {
                Ok(()) => _ctx.send_viewport_cmd(ViewportCommand::Close),
                Err(e) => self.error = e.to_string(),
            }
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.job = Some(rx);
        self.cancel = Default::default();
        self.progress = ("Preparing", 0, 0, 0.);
        let job = Job {
            tx,
            cancel: self.cancel.clone(),
        };
        std::thread::spawn(move || {
            let result = job.run(&path, &card, backup, eject);
            let _ = job.tx.send(Event::Done(result));
        });
    }
    fn poll(&mut self, ctx: &Context) {
        ctx.request_repaint_after(Duration::from_millis(if self.job.is_some() {
            80
        } else {
            400
        }));
        if let Some(rx) = &self.job {
            if ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose)
            }
            loop {
                match rx.try_recv() {
                    Ok(Event::Progress(a, b, c, d)) => self.progress = (a, b, c, d),
                    Ok(Event::Done(result)) => {
                        self.done = Some(result);
                        self.job = None;
                        break;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.done = Some(Err(anyhow::anyhow!("Transfer stopped unexpectedly.")));
                        self.job = None;
                        break;
                    }
                    Err(_) => break,
                }
            }
            return;
        }
        for result in self.scan.try_iter() {
            self.drives =
                result.unwrap_or_else(|e| DriveScan::empty("Drive scan failed", format!("{e:#}")));
            if let Some(k) = self.pending.take() {
                self.card = self.drives.cards.iter().find(|c| key(c) == k).cloned();
                if self.card.is_some() {
                    self.step = 2
                } else {
                    self.error = "Drive changed. Select it again.".into()
                }
            }
            if self
                .card
                .as_ref()
                .is_some_and(|c| !self.drives.cards.contains(c))
            {
                self.card = None;
                self.confirmed = false;
                if self.step == 2 {
                    self.step = 1;
                    self.error = "Drive disconnected or changed.".into()
                }
            }
        }
        if self.done.is_none()
            && !self.about_open
            && !self.backup
            && let Some(p) = ctx.input(|i| i.raw.dropped_files.first().and_then(|f| f.path.clone()))
        {
            self.select(p)
        }
    }
    fn header(&mut self, ui: &mut Ui) {
        self.icon(ui, 0, 20., 14., 32.);
        label(ui, 60., 30., "EmberSD", 23., INK);
        label(ui, 166., 32., format!("v{VERSION}"), 15., MUTED);
        if self.job.is_none() && button(ui, rect(274., 12., 76., 36.), "About", false, true) {
            self.about_open = true;
        }
        let busy = self.job.is_some() || self.done.is_some();
        if !busy {
            ui.painter().rect_filled(rect(362., 12., 178., 36.), 12, BG);
            for (i, name) in ["Flash", "Backup"].iter().enumerate() {
                let r = rect(365. + 86. * i as f32, 15., 86., 30.);
                let active = self.backup == (i == 1);
                let res = ui
                    .interact(r, Id::new(("mode", i)), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                if active {
                    ui.painter()
                        .rect(r, 9, WHITE, Stroke::new(1., LINE), StrokeKind::Inside);
                }
                ui.painter().text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    *name,
                    FontId::proportional(15.),
                    if active || res.hovered() { RED } else { MUTED },
                );
                if !active && res.clicked() {
                    self.backup = i == 1;
                    self.step = 0;
                    self.path = None;
                    self.card = None;
                    self.error.clear();
                    self.confirmed = false;
                    self.pending = None
                }
            }
        }
        ui.painter().hline(0.0..=SIZE.x, 60., Stroke::new(1., LINE));
        for (i, name) in [
            if self.backup { "Save as" } else { "Image" },
            "Select drive",
            if self.backup { "Back up" } else { "Flash" },
        ]
        .iter()
        .enumerate()
        {
            let x = 20. + 176. * i as f32;
            let r = rect(x, 70., 168., 46.);
            let enabled =
                !busy && (i == 0 || self.path.is_some() && (i == 1 || self.card.is_some()));
            let res = ui.interact(
                r,
                Id::new(("step", i)),
                if enabled {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            if self.step == i {
                ui.painter()
                    .rect_filled(r, 12, Color32::from_rgb(255, 242, 235));
                ui.painter().rect_stroke(
                    r,
                    12,
                    Stroke::new(1., Color32::from_rgb(255, 202, 176)),
                    StrokeKind::Inside,
                );
            } else if enabled && res.hovered() {
                ui.painter().rect_filled(r, 12, BG);
            }
            let text = format!("{}  {name}", i + 1);
            let font = FontId::proportional(15.);
            let color = if self.step == i { INK } else { MUTED };
            let caption = ui.painter().layout_no_wrap(text, font, color);
            let left = (r.center().x - (40. + caption.size().x) * 0.5).round();
            self.icon(ui, i + 1, left, 77., 32.);
            ui.painter().galley(
                pos2(left + 40., r.center().y - caption.size().y * 0.5),
                caption,
                color,
            );
            if enabled && res.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                self.step = i;
                self.error.clear();
                self.confirmed = false
            }
        }
    }
    fn about(&mut self, ctx: &Context) {
        let modal = Modal::new(Id::new("about"))
            .backdrop_color(Color32::from_rgba_unmultiplied(20, 26, 48, 96))
            .frame(Frame::new().fill(WHITE).corner_radius(16).inner_margin(24))
            .show(ctx, |ui| {
                ui.set_width(310.);
                ui.horizontal(|ui| {
                    ui.image((self.icons[0].id(), Vec2::splat(48.)));
                    ui.add_space(4.);
                    ui.vertical(|ui| {
                        ui.label(RichText::new("EmberSD").size(23.).color(INK));
                        ui.label(
                            RichText::new(format!("Version {VERSION}"))
                                .size(15.)
                                .color(MUTED),
                        );
                    });
                });
                ui.add_space(12.);
                ui.label(
                    RichText::new("Flash, verify and back up SD cards and removable USB drives.")
                        .size(16.)
                        .color(INK),
                );
                ui.add_space(10.);
                ui.separator();
                ui.add_space(8.);
                Grid::new("about-details")
                    .spacing(vec2(24., 7.))
                    .show(ui, |ui| {
                        for (name, value) in [
                            ("Developer", "ifilot"),
                            ("Built with", "Rust and egui"),
                            ("License", env!("CARGO_PKG_LICENSE")),
                        ] {
                            ui.label(RichText::new(name).size(15.).color(MUTED));
                            ui.label(RichText::new(value).size(15.).color(INK));
                            ui.end_row();
                        }
                    });
                ui.add_space(18.);
                ui.horizontal(|ui| {
                    ui.spacing_mut().interact_size.y = 35.;
                    ui.visuals_mut().hyperlink_color = Color32::from_rgb(50, 83, 180);
                    ui.hyperlink_to(RichText::new("View on GitHub").size(15.), REPOSITORY);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_sized(
                            [92., 35.],
                            Button::new(RichText::new("Close").size(16.).color(WHITE))
                                .fill(RED)
                                .corner_radius(8),
                        )
                        .clicked()
                    })
                    .inner
                })
                .inner
            });
        if modal.inner || modal.should_close() {
            self.about_open = false;
        }
    }
    fn image(&mut self, ui: &mut Ui) {
        let area = rect(20., 128., 520., 248.);
        let res = ui
            .interact(area, Id::new("pick"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let hot = res.hovered() || ui.input(|i| !i.raw.hovered_files.is_empty());
        let stroke = if hot {
            RED
        } else {
            Color32::from_rgb(181, 195, 216)
        };
        ui.painter().rect_filled(area, 14, BG);
        let mut outline = Vec::new();
        for (i, corner) in [
            area.shrink(14.).right_top(),
            area.shrink(14.).right_bottom(),
            area.shrink(14.).left_bottom(),
            area.shrink(14.).left_top(),
        ]
        .iter()
        .enumerate()
        {
            for j in 0..=12 {
                let angle = (i as f32 - 1. + j as f32 / 12.) * std::f32::consts::FRAC_PI_2;
                outline.push(*corner + Vec2::angled(angle) * 14.);
            }
        }
        outline.push(outline[0]);
        ui.painter().extend(Shape::dashed_line(
            &outline,
            Stroke::new(1.5, stroke),
            6.,
            5.,
        ));
        self.icon(ui, 1, 248., 151., 64.);
        // Tiny four-point highlights echo the sprite grid.
        for (x, y, n, c) in [
            (224., 170., 3., Color32::from_rgb(255, 176, 35)),
            (336., 188., 3., Color32::from_rgb(104, 136, 250)),
            (324., 156., 2., Color32::from_rgb(255, 146, 73)),
            (235., 201., 2., Color32::from_rgb(40, 190, 169)),
        ] {
            for d in [vec2(n, 5. * n), vec2(5. * n, n), vec2(3. * n, 3. * n)] {
                ui.painter()
                    .rect_filled(Rect::from_center_size(pos2(x, y), d), 0, c);
            }
        }
        center(
            ui,
            240.,
            if self.backup {
                "Save a card image"
            } else {
                "Choose an image"
            },
            23.,
            INK,
        );
        center(
            ui,
            270.,
            if self.backup {
                "Choose a new IMG file for your backup"
            } else if elevated_windows() {
                "Browse for a disk image or compressed file"
            } else {
                "Drop an image here or browse your files"
            },
            16.,
            MUTED,
        );
        let r = rect(194., 302., 172., 42.);
        ui.painter().rect_filled(
            r,
            12,
            if hot {
                Color32::from_rgb(196, 51, 21)
            } else {
                RED
            },
        );
        center(
            ui,
            323.,
            if self.backup {
                "Choose location"
            } else {
                "Browse files"
            },
            17.,
            WHITE,
        );
        if res.clicked()
            && let Some(p) = platform::dialog(self.backup)
        {
            self.select(p)
        }
        if self.error.is_empty() {
            center(
                ui,
                397.,
                if self.backup {
                    "Full card backup   •   IMG"
                } else {
                    "IMG    •    ISO    •    ZIP    •    GZ    •    XZ    •    ZST"
                },
                14.,
                MUTED,
            )
        }
    }
    fn drives(&mut self, ui: &mut Ui) {
        label(
            ui,
            20.,
            144.,
            if self.backup {
                "Select the card to back up"
            } else {
                "Select a drive"
            },
            21.,
            INK,
        );
        label(
            ui,
            20.,
            170.,
            "Only removable USB and SD drives are shown.",
            15.,
            MUTED,
        );
        if self.drives.cards.is_empty() {
            self.icon(ui, 2, 256., 201., 48.);
            center(ui, 272., self.drives.title, 21., INK);
            ui.put(
                rect(18., 287., 524., 42.),
                Label::new(RichText::new(&self.drives.detail).size(16.).color(MUTED)).wrap(),
            );
        } else {
            ui.scope_builder(
                UiBuilder::new().max_rect(rect(20., 192., 520., 161.)),
                |ui| {
                    ScrollArea::vertical().show(ui, |ui| {
                        for card in &self.drives.cards {
                            let (r, res) = ui.allocate_exact_size(vec2(504., 49.), Sense::click());
                            ui.painter().rect_filled(
                                r,
                                10,
                                if res.hovered() {
                                    Color32::from_rgb(227, 247, 241)
                                } else {
                                    BG
                                },
                            );
                            self.icon(ui, 2, r.left() + 12., r.top() + 8., 32.);
                            let sub = ui
                                .painter()
                                .with_clip_rect(r.shrink2(vec2(0., 2.)).intersect(ui.clip_rect()));
                            let title = format!("Disk {}    {}", card.id, card.model);
                            let mut job = text::LayoutJob::simple(
                                title,
                                FontId::proportional(16.),
                                INK,
                                r.width() - 174.,
                            );
                            job.wrap.max_rows = 1;
                            job.wrap.break_anywhere = true;
                            let galley = sub.layout_job(job);
                            let res = if galley.elided {
                                res.on_hover_text(&card.model)
                            } else {
                                res
                            };
                            sub.galley(
                                r.left_center() + vec2(54., -galley.size().y * 0.5),
                                galley,
                                INK,
                            );
                            sub.text(
                                r.right_center() - vec2(14., 0.),
                                Align2::RIGHT_CENTER,
                                gb(card.size),
                                FontId::proportional(16.),
                                MUTED,
                            );
                            if res.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                                self.card = Some(card.clone());
                                self.step = 2;
                                self.confirmed = false;
                                self.error.clear();
                            }
                        }
                    });
                },
            );
        }
        if button(ui, rect(20., 364., 90., 38.), "Back", false, true) {
            self.step = 0;
            self.error.clear()
        }
    }
    fn review(&mut self, ui: &mut Ui) {
        let card = self.card.as_ref().unwrap();
        let path = self.path.as_ref().unwrap();
        let admin = !cfg!(windows) || elevated_windows();
        label(
            ui,
            20.,
            142.,
            if self.backup {
                "Review backup"
            } else {
                "Review flash"
            },
            21.,
            INK,
        );
        for (i, (title, detail)) in [
            (
                if self.backup { "Save to" } else { "Image" },
                path.display().to_string(),
            ),
            (
                if self.backup { "Source" } else { "Erase" },
                format!(
                    "Disk {}   •   {}   •   {}",
                    card.id,
                    gb(card.size),
                    card.model
                ),
            ),
        ]
        .iter()
        .enumerate()
        {
            let y = 179. + 36. * i as f32;
            self.icon(ui, i + 1, 20., y - 16., 32.);
            label(ui, 62., y, title, 15., MUTED);
            left_widget(
                ui,
                rect(132., y - 16., 408., 32.),
                Label::new(RichText::new(detail).size(16.).color(INK)).truncate(),
            )
            .on_hover_text(detail);
        }
        ui.painter().hline(20.0..=540., 238., Stroke::new(1., LINE));
        left_widget(
            ui,
            rect(20., 248., 520., 28.),
            Checkbox::new(
                &mut self.eject,
                RichText::new("Eject automatically after verification").size(16.),
            ),
        );
        if admin && !self.backup {
            left_widget(
                ui,
                rect(20., 283., 520., 32.),
                Checkbox::new(
                    &mut self.confirmed,
                    RichText::new(format!(
                        "Erase all data on Disk {} ({}) and write this image",
                        card.id,
                        gb(card.size)
                    ))
                    .size(16.)
                    .color(RED),
                ),
            );
        } else {
            label(
                ui,
                20.,
                300.,
                if !admin {
                    "Windows will ask for administrator access before confirmation."
                } else {
                    "Backup leaves the card unchanged and keeps existing files."
                },
                15.,
                MUTED,
            );
        }
        if button(ui, rect(20., 364., 90., 38.), "Back", false, true) {
            self.step = 1;
            self.confirmed = false;
            self.error.clear()
        } else if button(
            ui,
            rect(366., 364., 174., 38.),
            if !admin {
                "Continue"
            } else if self.backup {
                "Start backup"
            } else {
                "Erase and flash"
            },
            true,
            !admin || self.backup || self.confirmed,
        ) {
            self.start(ui.ctx())
        }
    }
    fn status(&mut self, ui: &mut Ui) {
        if let Some(result) = &self.done {
            self.icon(ui, if result.is_ok() { 2 } else { 0 }, 248., 148., 64.);
            center(
                ui,
                238.,
                if result.is_err() {
                    "Transfer stopped"
                } else if self.backup {
                    "Backup complete"
                } else {
                    "Flash complete"
                },
                25.,
                INK,
            );
            let msg = match result {
                Ok(s) => s.clone(),
                Err(e) => format!("{e:#}"),
            };
            ui.scope_builder(
                UiBuilder::new().max_rect(rect(24., 277., 512., 66.)),
                |ui| {
                    ScrollArea::vertical().show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.add(Label::new(RichText::new(msg).size(16.).color(MUTED)).wrap())
                        });
                    });
                },
            );
            if button(ui, rect(200., 354., 160., 40.), "Done", true, true) {
                self.done = None;
                self.card = None;
                self.path = None;
                self.step = 0;
                self.error.clear();
                self.confirmed = false;
            }
        } else {
            let (phase, n, total, speed) = self.progress;
            let checking = phase == "Checking image";
            self.icon(ui, 3, 248., 144., 64.);
            center(ui, 230., phase, 24., INK);
            if checking {
                ui.put(rect(265., 258., 30., 30.), Spinner::new().color(RED));
            } else {
                let fraction = n as f32 / total.max(1) as f32;
                // Keep the full track visible, including the first few bytes.
                for i in 0..40 {
                    let segment = rect(41. + i as f32 * 12., 265., 10., 16.);
                    ui.painter().rect_filled(segment, 2, LINE);
                    let fill = (fraction * 40. - i as f32).clamp(0., 1.);
                    if fill > 0. {
                        ui.painter().rect_filled(
                            Rect::from_min_size(
                                segment.min,
                                vec2(segment.width() * fill, segment.height()),
                            ),
                            2,
                            RED,
                        );
                    }
                }
            }
            let info = if checking {
                format!("{} expanded", gb(n))
            } else if speed > 0. {
                format!(
                    "{:.1}%    •    {:.0} s remaining",
                    100. * n as f64 / total as f64,
                    (total - n) as f64 / speed
                )
            } else {
                "Starting…".into()
            };
            center(
                ui,
                306.,
                format!("{info}    •    {:.1} MB/s", speed / 1e6),
                16.,
                MUTED,
            );
            let cancelling = self.cancel.load(Ordering::Relaxed);
            if button(
                ui,
                rect(200., 354., 160., 40.),
                if cancelling {
                    "Cancelling…"
                } else {
                    "Cancel"
                },
                false,
                !cancelling,
            ) {
                self.cancel.store(true, Ordering::Relaxed)
            }
        }
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.poll(ctx);
        CentralPanel::default()
            .frame(Frame::NONE.fill(WHITE))
            .show(ctx, |ui| {
                self.header(ui);
                if self.job.is_some() || self.done.is_some() {
                    self.status(ui);
                    return;
                }
                match self.step {
                    0 => self.image(ui),
                    1 => self.drives(ui),
                    _ => self.review(ui),
                }
                if !self.error.is_empty() {
                    ui.put(
                        if self.step == 0 {
                            rect(16., 376., 528., 44.)
                        } else {
                            rect(20., 318., 520., 42.)
                        },
                        Label::new(RichText::new(&self.error).color(RED).size(15.)).wrap(),
                    );
                }
            });
        if self.about_open {
            self.about(ctx);
        }
    }
}
fn main() -> eframe::Result {
    #[cfg(target_os = "macos")]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--open-media")
    {
        if let Err(e) = platform::helper() {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let icon =
        eframe::icon_data::from_png_bytes(include_bytes!("../assets/pixel/ember.png")).unwrap();
    let viewport = ViewportBuilder::default()
        .with_inner_size(SIZE)
        .with_resizable(false)
        .with_maximize_button(false)
        .with_icon(icon);
    eframe::run_native(
        "EmberSD",
        eframe::NativeOptions {
            viewport,
            centered: true,
            ..Default::default()
        },
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}
