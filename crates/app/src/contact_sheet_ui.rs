//! The "Contact sheet" window: save or print a grid of every slide in order.

use crate::app::SlideshowApp;
use crate::theme;
use egui::RichText;
use slideshow_core::contact_sheet::{self, ContactSheetSettings, Paper, SheetFormat};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

struct SheetJob {
    progress: Arc<AtomicU32>,
    print: bool,
    done: Receiver<Result<Vec<PathBuf>, String>>,
}

#[derive(Default)]
pub struct ContactSheetUi {
    pub open: bool,
    pub settings: ContactSheetSettings,
    pub format: SheetFormat,
    job: Option<SheetJob>,
    result: Option<Result<String, String>>,
    last_saved: Option<PathBuf>,
}

impl SlideshowApp {
    pub(crate) fn contact_sheet_window(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.sheet.job {
            if let Ok(res) = job.done.try_recv() {
                let print = job.print;
                self.sheet.job = None;
                self.sheet.result = Some(match res {
                    Ok(files) if print => match files.first().map(|f| open_with_system(f)) {
                        Some(Ok(())) => Ok("Opened in your PDF viewer. Use its Print button (or Ctrl+P) to print.".into()),
                        Some(Err(e)) => Err(format!(
                            "Couldn't open the PDF viewer ({e}). The contact sheet is saved at {}",
                            files[0].display()
                        )),
                        None => Err("Nothing was made".into()),
                    },
                    Ok(files) => {
                        self.sheet.last_saved = files.first().cloned();
                        Ok(match files.as_slice() {
                            [one] => format!("Saved to {}", one.display()),
                            many => format!("Saved {} pages next to {}", many.len(), many[0].display()),
                        })
                    }
                    Err(e) => Err(e),
                });
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
        }
        if !self.sheet.open {
            return;
        }
        let mut open = true;
        let mut action: Option<Option<PathBuf>> = None; // Some(None) = print, Some(Some(p)) = save
        let mut open_saved = false;
        let n = self.project.clips.len();
        egui::Window::new(RichText::new("Contact sheet").strong())
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .default_width(380.0)
            .open(&mut open)
            .show(ctx, |ui| {
                let sh = &mut self.sheet;
                ui.label(
                    RichText::new("A printable page of small pictures of every slide, in timeline order.")
                        .color(theme::TEXT_DIM),
                );
                if let Some(job) = &sh.job {
                    let p = job.progress.load(Ordering::Relaxed) as f32 / 1000.0;
                    ui.add_space(6.0);
                    ui.label("Making the contact sheet…");
                    ui.add(egui::ProgressBar::new(p).show_percentage().animate(true));
                    return;
                }
                if let Some(res) = &sh.result {
                    ui.add_space(4.0);
                    match res {
                        Ok(msg) => ui.label(RichText::new(format!("✔ {msg}")).color(egui::Color32::from_rgb(120, 220, 150))),
                        Err(e) => ui.label(RichText::new(format!("✖ {e}")).color(egui::Color32::from_rgb(255, 120, 120))),
                    };
                    if sh.last_saved.is_some() && res.is_ok() && ui.button("Open it").clicked() {
                        open_saved = true;
                    }
                }
                let s = &mut sh.settings;

                theme::section(ui, "Title");
                ui.add(egui::TextEdit::singleline(&mut s.title).hint_text("No title").desired_width(f32::INFINITY));

                theme::section(ui, "Page");
                ui.horizontal(|ui| {
                    for paper in Paper::ALL {
                        ui.selectable_value(&mut s.paper, paper, paper.label());
                    }
                    ui.separator();
                    ui.selectable_value(&mut s.landscape, false, "Portrait");
                    ui.selectable_value(&mut s.landscape, true, "Landscape");
                });
                ui.horizontal(|ui| {
                    ui.label("Pictures per row");
                    for c in 2..=6 {
                        ui.selectable_value(&mut s.columns, c, c.to_string());
                    }
                });
                ui.checkbox(&mut s.show_names, "Show file names");
                ui.checkbox(&mut s.show_times, "Show start time and length");

                theme::section(ui, "Save as");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut sh.format, SheetFormat::Pdf, SheetFormat::Pdf.label());
                    ui.selectable_value(&mut sh.format, SheetFormat::Png, SheetFormat::Png.label());
                });

                ui.separator();
                if n == 0 {
                    ui.label(RichText::new("Add some pictures to the timeline first.").color(theme::TEXT_DIM));
                } else {
                    let pages = contact_sheet::page_count(&self.project, &sh.settings);
                    ui.label(
                        RichText::new(format!(
                            "{n} slide{} on {pages} page{}",
                            if n == 1 { "" } else { "s" },
                            if pages == 1 { "" } else { "s" }
                        ))
                        .color(theme::TEXT_DIM),
                    );
                }
                ui.add_space(4.0);
                ui.add_enabled_ui(n > 0, |ui| {
                    ui.horizontal(|ui| {
                        if theme::primary_button(ui, "Save…").clicked() {
                            if let Some(p) = pick_output(sh.format) {
                                action = Some(Some(p));
                            }
                        }
                        if ui.button("🖶 Print…").on_hover_text("Opens the contact sheet in your PDF viewer, ready to print").clicked() {
                            action = Some(None);
                        }
                    });
                });
            });
        self.sheet.open = open;
        if open_saved {
            if let Some(p) = &self.sheet.last_saved {
                if let Err(e) = open_with_system(p) {
                    self.sheet.result = Some(Err(format!("Couldn't open it: {e}")));
                }
            }
        }
        match action {
            Some(Some(path)) => self.start_sheet(path, self.sheet.format, false),
            Some(None) => {
                // A new name each time, in case the last one is still open in the viewer.
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let path = std::env::temp_dir().join(format!("Slideshow contact sheet {stamp}.pdf"));
                self.start_sheet(path, SheetFormat::Pdf, true)
            }
            None => {}
        }
    }

    fn start_sheet(&mut self, path: PathBuf, format: SheetFormat, print: bool) {
        let project = self.project.clone();
        let settings = self.sheet.settings.clone();
        let progress = Arc::new(AtomicU32::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        let p2 = progress.clone();
        std::thread::spawn(move || {
            let res = contact_sheet::export(&project, &settings, format, &path, &|f| {
                p2.store((f * 1000.0) as u32, Ordering::Relaxed);
            });
            let _ = tx.send(res.map_err(|e| e.to_string()));
        });
        self.sheet.result = None;
        self.sheet.last_saved = None;
        self.sheet.job = Some(SheetJob { progress, print, done: rx });
    }
}

fn pick_output(format: SheetFormat) -> Option<PathBuf> {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let ext = format.ext();
        rfd::FileDialog::new()
            .add_filter(ext.to_uppercase(), &[ext])
            .set_file_name(format!("Contact sheet.{ext}"))
            .save_file()
            .map(|p| if p.extension().is_none() { p.with_extension(ext) } else { p })
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let dir = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        Some(dir.join(format!("contact-sheet.{}", format.ext())))
    }
}

/// Open a file in whatever app the system uses for it (the PDF viewer, for example).
fn open_with_system(path: &Path) -> std::io::Result<()> {
    use std::process::Command;
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("explorer");
        c.arg(path);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(path);
        c
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };
    cmd.spawn().map(|_| ())
}
