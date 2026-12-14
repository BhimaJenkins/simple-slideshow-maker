//! Application state and the top-level layout.

use crate::audio::AudioPlayer;
use crate::bin_select::BinSelection;
use crate::contact_sheet_ui::ContactSheetUi;
use crate::export_ui::ExportUi;
use crate::theme;
use crate::worker::{FrameRequest, PreviewWorker, ThumbWorker};
use egui::{Color32, RichText, TextureHandle, TextureOptions};
use slideshow_core::{media, timing, AudioClip, Clip, MediaKind, PlaybackMode, Project, TextClip};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

pub use crate::selection::{Selection, Track};

#[derive(Clone)]
pub struct BinItem {
    pub path: PathBuf,
    pub kind: MediaKind,
    pub length: Option<f64>,
}

/// Drag-and-drop payload when dragging from the media bin: one or more files,
/// in the order they appear in the Media pane.
#[derive(Clone)]
pub struct BinPayload(pub Vec<PathBuf>);

/// Where a dropped file should land on the timeline.
#[derive(Clone, Copy)]
pub enum DropTarget {
    /// Append to the end of the matching track.
    End,
    /// Insert into the media track before this clip index.
    MediaIndex(usize),
    /// Place on the music track at this time.
    MusicAt(f64),
}

pub struct SlideshowApp {
    pub project: Project,
    pub project_path: Option<PathBuf>,
    pub selection: Selection,
    /// The last clicked timeline item: Shift+click ranges start here.
    pub sel_anchor: Option<u64>,
    pub playhead: f64,
    pub playing: bool,
    last_tick: Option<Instant>,
    pub bin: Vec<BinItem>,
    pub bin_sel: BinSelection,
    pub thumbs: HashMap<PathBuf, TextureHandle>,
    thumb_worker: ThumbWorker,
    preview: PreviewWorker,
    preview_tex: Option<TextureHandle>,
    sent: Option<(Project, f64, [u32; 2], bool)>,
    audio: AudioPlayer,
    /// Timeline zoom in pixels per second.
    pub zoom: f32,
    pub export: ExportUi,
    pub sheet: ContactSheetUi,
    status: Option<(String, Instant)>,
    undo: Vec<Project>,
    redo: Vec<Project>,
    committed: Project,
    pub font_filter: String,
    pub preview_errors: Vec<String>,
}

const AUTOSAVE_KEY: &str = "autosave_project";

impl SlideshowApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply(&cc.egui_ctx);
        egui_extras_install(&cc.egui_ctx);
        let project: Project = cc
            .storage
            .and_then(|s| s.get_string(AUTOSAVE_KEY))
            .and_then(|s| Project::from_json(&s).ok())
            .unwrap_or_default();
        let mut app = Self {
            committed: project.clone(),
            project,
            project_path: None,
            selection: Selection::None,
            sel_anchor: None,
            playhead: 0.0,
            playing: false,
            last_tick: None,
            bin: vec![],
            bin_sel: BinSelection::default(),
            thumbs: HashMap::new(),
            thumb_worker: ThumbWorker::new(cc.egui_ctx.clone()),
            preview: PreviewWorker::new(cc.egui_ctx.clone()),
            preview_tex: None,
            sent: None,
            audio: AudioPlayer::default(),
            zoom: 40.0,
            export: ExportUi::default(),
            sheet: ContactSheetUi::default(),
            status: None,
            undo: vec![],
            redo: vec![],
            font_filter: String::new(),
            preview_errors: vec![],
        };
        app.rebuild_bin_from_project();
        app
    }

    /// Open files passed on the command line (or via "Open with…").
    pub fn open_paths(&mut self, paths: Vec<PathBuf>) {
        if let Some(p) = paths.iter().find(|p| p.extension().is_some_and(|e| e == "ssm")) {
            let p = p.clone();
            self.load_project_from(&p);
        } else if !paths.is_empty() {
            self.new_project();
            self.import(paths, true, DropTarget::End);
        }
    }

    fn rebuild_bin_from_project(&mut self) {
        let items: Vec<BinItem> = self
            .project
            .clips
            .iter()
            .map(|c| BinItem { path: c.path.clone(), kind: c.kind, length: c.source_length })
            .chain(self.project.music.iter().map(|m| BinItem {
                path: m.path.clone(),
                kind: MediaKind::Audio,
                length: m.source_length,
            }))
            .collect();
        self.bin.clear();
        self.bin_sel.clear();
        for it in items {
            self.add_to_bin(it);
        }
    }

    fn add_to_bin(&mut self, item: BinItem) {
        if self.bin.iter().any(|b| b.path == item.path) {
            return;
        }
        if item.kind != MediaKind::Audio {
            self.thumb_worker.request(item.path.clone(), item.kind);
        }
        self.bin.push(item);
    }

    pub fn toast(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), Instant::now()));
    }

    /// Add files to the bin and (optionally) the timeline.
    pub fn import(&mut self, paths: Vec<PathBuf>, to_timeline: bool, target: DropTarget) {
        let mut skipped = vec![];
        let mut insert_at = match target {
            DropTarget::MediaIndex(i) => i.min(self.project.clips.len()),
            _ => self.project.clips.len(),
        };
        for path in paths {
            // Show real file names, not Windows 8.3 short names like TRIVIA~2.PNG.
            let path = media::long_path(&path);
            let Some(kind) = media::kind_of(&path) else {
                skipped.push(path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
                continue;
            };
            let existing = self.bin.iter().find(|b| b.path == path).cloned();
            let item = existing.unwrap_or_else(|| BinItem {
                length: if kind == MediaKind::Image { None } else { media::probe_duration(&path) },
                path: path.clone(),
                kind,
            });
            self.add_to_bin(item.clone());
            if !to_timeline {
                continue;
            }
            match kind {
                MediaKind::Image | MediaKind::Video => {
                    let dur = match (kind, item.length) {
                        (MediaKind::Video, Some(l)) => l,
                        _ => self.project.default_duration,
                    };
                    let mut c = Clip::new(path, kind, dur);
                    c.source_length = item.length;
                    c.motion = self.project.default_motion;
                    if kind == MediaKind::Video {
                        c.motion.kind = slideshow_core::MotionKind::None;
                    }
                    c.transition_in = self.project.default_transition;
                    self.selection = Selection::clip(c.id);
                    self.sel_anchor = Some(c.id);
                    self.project.clips.insert(insert_at, c);
                    insert_at += 1;
                }
                MediaKind::Audio => {
                    let start = match target {
                        DropTarget::MusicAt(t) => t.max(0.0),
                        _ => self.project.music.iter().map(|m| m.end()).fold(0.0, f64::max),
                    };
                    let m = AudioClip::new(path, start, item.length);
                    self.selection = Selection::music(m.id);
                    self.sel_anchor = Some(m.id);
                    self.project.music.push(m);
                }
            }
        }
        if to_timeline {
            timing::auto_fit(&mut self.project);
        }
        if !skipped.is_empty() {
            self.toast(format!("Skipped unsupported files: {}", skipped.join(", ")));
        }
    }

    pub fn pick_and_import(&mut self) {
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            let mut exts: Vec<&str> = media::IMAGE_EXTS.to_vec();
            exts.extend(media::VIDEO_EXTS);
            exts.extend(media::AUDIO_EXTS);
            if let Some(files) = rfd::FileDialog::new()
                .add_filter("Pictures, video and music", &exts)
                .add_filter("Pictures", media::IMAGE_EXTS)
                .add_filter("Video", media::VIDEO_EXTS)
                .add_filter("Music", media::AUDIO_EXTS)
                .pick_files()
            {
                self.import(files, true, DropTarget::End);
            }
        }
        #[cfg(any(target_os = "android", target_os = "ios"))]
        self.toast("File picking on mobile is coming next; see the README.");
    }

    pub fn add_text(&mut self) {
        let mut t = TextClip::new(self.playhead);
        if self.project.duration() > 0.0 {
            t.duration = t.duration.min(self.project.duration());
        }
        self.selection = Selection::text(t.id);
        self.sel_anchor = Some(t.id);
        self.project.texts.push(t);
        timing::clamp_texts(&mut self.project);
    }

    pub fn delete_selection(&mut self) {
        match &self.selection {
            Selection::Clip(ids) => {
                self.project.clips.retain(|c| !ids.contains(&c.id));
                timing::auto_fit(&mut self.project);
            }
            Selection::Text(ids) => self.project.texts.retain(|t| !ids.contains(&t.id)),
            Selection::Music(ids) => self.project.music.retain(|m| !ids.contains(&m.id)),
            Selection::None => {}
        }
        self.selection = Selection::None;
    }

    /// Randomly reorder the pictures in the selected clips, leaving each
    /// slot's transition, motion and length where they are.
    pub fn shuffle_selected_clips(&mut self) {
        let Selection::Clip(ids) = &self.selection else { return };
        let ids = ids.clone();
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        if self.project.shuffle_clip_media(&ids, h.finish()) {
            timing::auto_fit(&mut self.project);
            let n = ids.len();
            self.toast(format!("Shuffled {n} slides (Ctrl+Z to undo)"));
        }
    }

    /// Every item id on a track, left to right.
    pub fn track_order(&self, track: Track) -> Vec<u64> {
        let by_start = |mut v: Vec<(f64, u64)>| {
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
            v.into_iter().map(|x| x.1).collect()
        };
        match track {
            Track::Clip => self.project.clips.iter().map(|c| c.id).collect(),
            Track::Text => by_start(self.project.texts.iter().map(|t| (t.start, t.id)).collect()),
            Track::Music => by_start(self.project.music.iter().map(|m| (m.start, m.id)).collect()),
        }
    }

    /// A click on a timeline item, honouring Ctrl (toggle) and Shift (range).
    pub fn click_select(&mut self, track: Track, id: u64, mods: egui::Modifiers) {
        let order = self.track_order(track);
        self.selection.click(&mut self.sel_anchor, track, id, &order, mods.command, mods.shift);
    }

    /// Start of a drag on a timeline item: keep a multi-selection that already
    /// holds it (so the group moves together), otherwise select it.
    pub fn select_for_drag(&mut self, track: Track, id: u64, mods: egui::Modifiers) {
        if !self.selection.has(track, id) {
            if mods.command || mods.shift {
                self.click_select(track, id, mods);
            } else {
                self.selection = Selection::of(track, vec![id]);
                self.sel_anchor = Some(id);
            }
        }
    }

    /// Forget selected items that were deleted (e.g. by undo).
    pub fn prune_selection(&mut self) {
        let mut sel = std::mem::take(&mut self.selection);
        sel.retain_existing(|t| self.track_order(t));
        self.selection = sel;
    }

    pub fn set_playing(&mut self, play: bool) {
        if play && self.playhead >= self.project.duration() - 1e-3 {
            self.playhead = 0.0;
        }
        self.playing = play && self.project.duration() > 0.0;
        self.last_tick = None;
        if self.playing {
            self.audio.play_from(&self.project, self.playhead);
        } else {
            self.audio.stop();
        }
    }

    pub fn seek(&mut self, t: f64) {
        self.playhead = t.clamp(0.0, self.project.duration().max(0.0));
        if self.playing {
            self.audio.play_from(&self.project, self.playhead);
        }
    }

    fn tick(&mut self, ctx: &egui::Context) {
        if !self.playing {
            return;
        }
        let now = Instant::now();
        if let Some(last) = self.last_tick {
            self.playhead += (now - last).as_secs_f64();
        }
        self.last_tick = Some(now);
        let dur = self.project.duration();
        if self.playhead >= dur {
            match self.project.playback {
                PlaybackMode::Loop => {
                    self.playhead = 0.0;
                    self.audio.play_from(&self.project, 0.0);
                }
                PlaybackMode::Once => {
                    self.playhead = dur;
                    self.set_playing(false);
                }
            }
        }
        ctx.request_repaint();
    }

    // ---- files -------------------------------------------------------------

    pub fn new_project(&mut self) {
        self.set_playing(false);
        self.project = Project::default();
        self.project_path = None;
        self.selection = Selection::None;
        self.playhead = 0.0;
        self.bin.clear();
        self.bin_sel.clear();
    }

    pub fn open_project(&mut self) {
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if let Some(path) = rfd::FileDialog::new().add_filter("Slideshow project", &["ssm"]).pick_file() {
            self.load_project_from(&path);
        }
    }

    pub fn load_project_from(&mut self, path: &Path) {
        match std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|s| {
            Project::from_json(&s).map_err(|e| e.to_string())
        }) {
            Ok(p) => {
                self.set_playing(false);
                self.project = p;
                self.project_path = Some(path.to_owned());
                self.selection = Selection::None;
                self.playhead = 0.0;
                self.rebuild_bin_from_project();
            }
            Err(e) => self.toast(format!("Could not open project: {e}")),
        }
    }

    pub fn save_project(&mut self, save_as: bool) {
        let path = match (&self.project_path, save_as) {
            (Some(p), false) => Some(p.clone()),
            _ => {
                #[cfg(not(any(target_os = "android", target_os = "ios")))]
                {
                    rfd::FileDialog::new()
                        .add_filter("Slideshow project", &["ssm"])
                        .set_file_name("My slideshow.ssm")
                        .save_file()
                }
                #[cfg(any(target_os = "android", target_os = "ios"))]
                None
            }
        };
        let Some(path) = path else { return };
        match self.project.to_json().map_err(|e| e.to_string()).and_then(|s| {
            std::fs::write(&path, s).map_err(|e| e.to_string())
        }) {
            Ok(()) => {
                self.toast(format!("Saved {}", path.display()));
                self.project_path = Some(path);
            }
            Err(e) => self.toast(format!("Could not save: {e}")),
        }
    }

    // ---- undo --------------------------------------------------------------

    fn track_history(&mut self, ctx: &egui::Context) {
        let dragging = ctx.input(|i| i.pointer.any_down());
        if !dragging && self.project != self.committed {
            self.undo.push(std::mem::replace(&mut self.committed, self.project.clone()));
            if self.undo.len() > 200 {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
    }

    pub fn undo(&mut self) {
        if let Some(prev) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.project, prev));
            self.committed = self.project.clone();
            self.sync_bin_with_project();
        }
    }

    pub fn redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.project, next));
            self.committed = self.project.clone();
            self.sync_bin_with_project();
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};
        let typing = ctx.egui_wants_keyboard_input();
        let (space, del, home, left, right, undo, redo, redo2, save) = ctx.input_mut(|i| {
            (
                !typing && i.consume_key(Modifiers::NONE, Key::Space),
                !typing && (i.consume_key(Modifiers::NONE, Key::Delete) || i.consume_key(Modifiers::NONE, Key::Backspace)),
                !typing && i.consume_key(Modifiers::NONE, Key::Home),
                !typing && i.consume_key(Modifiers::NONE, Key::ArrowLeft),
                !typing && i.consume_key(Modifiers::NONE, Key::ArrowRight),
                i.consume_key(Modifiers::COMMAND, Key::Z),
                i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z),
                i.consume_key(Modifiers::COMMAND, Key::Y),
                i.consume_key(Modifiers::COMMAND, Key::S),
            )
        });
        let frame = 1.0 / self.project.fps.max(1) as f64;
        if space {
            self.set_playing(!self.playing);
        }
        if del {
            self.delete_selection();
        }
        if home {
            self.seek(0.0);
        }
        if left {
            self.seek(self.playhead - frame);
        }
        if right {
            self.seek(self.playhead + frame);
        }
        if redo || redo2 {
            self.redo();
        } else if undo {
            self.undo();
        }
        if save {
            self.save_project(false);
        }
    }

    fn handle_os_drops(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if dropped.is_empty() {
            return;
        }
        // A dropped project file opens it; anything else is imported.
        if let Some(p) = dropped.iter().find(|p| p.extension().is_some_and(|e| e == "ssm")) {
            let p = p.clone();
            self.load_project_from(&p);
            return;
        }
        let target = crate::timeline::drop_target_at_pointer(ctx, self);
        self.import(dropped, true, target);
    }

    // ---- panels ------------------------------------------------------------

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Simple Slideshow Maker").strong().size(15.0).color(theme::TEXT));
            ui.separator();
            if ui.button("New").clicked() {
                self.new_project();
            }
            if ui.button("Open…").clicked() {
                self.open_project();
            }
            if ui.button("Save").on_hover_text("Ctrl+S").clicked() {
                self.save_project(false);
            }
            ui.separator();
            if ui.button("+ Import media").clicked() {
                self.pick_and_import();
            }
            if ui.button("+ Text").clicked() {
                self.add_text();
            }
            ui.separator();
            if ui.add_enabled(!self.undo.is_empty(), egui::Button::new("Undo")).on_hover_text("Undo (Ctrl+Z)").clicked() {
                self.undo();
            }
            if ui.add_enabled(!self.redo.is_empty(), egui::Button::new("Redo")).on_hover_text("Redo (Ctrl+Shift+Z)").clicked()
            {
                self.redo();
            }
            ui.separator();

            // Time limit: auto-spaces everything to fit.
            let mut limited = self.project.time_limit.is_some();
            if ui
                .checkbox(&mut limited, "Fit to")
                .on_hover_text("Space all pictures evenly so the slideshow lasts exactly this long")
                .changed()
            {
                self.project.time_limit = limited.then(|| self.project.duration().max(10.0).round());
                timing::auto_fit(&mut self.project);
            }
            if let Some(mut limit) = self.project.time_limit {
                let r = ui.add(egui::DragValue::new(&mut limit).range(1.0..=7200.0).speed(0.5).suffix(" s"));
                if r.changed() {
                    self.project.time_limit = Some(limit);
                    timing::auto_fit(&mut self.project);
                }
            } else {
                ui.label(RichText::new("time limit").color(theme::TEXT_DIM));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::primary_button(ui, "Export").clicked() {
                    self.export.open = true;
                }
                if ui
                    .add_enabled(!self.project.clips.is_empty(), egui::Button::new("Contact sheet"))
                    .on_hover_text("Save or print a page of thumbnails of every slide, in order")
                    .clicked()
                {
                    self.sheet.open = true;
                }
                if let Some((msg, at)) = &self.status {
                    if at.elapsed().as_secs_f32() < 5.0 {
                        ui.label(RichText::new(msg).color(theme::TEXT_DIM));
                    }
                }
            });
        });
    }

    fn media_bin(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            theme::section(ui, "Media");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("+").on_hover_text("Import pictures, video or music").clicked() {
                    self.pick_and_import();
                }
            });
        });
        if self.bin.is_empty() {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Drop pictures, videos\nand music anywhere").color(theme::TEXT_DIM));
            });
            return;
        }
        ui.label(
            RichText::new("Drag onto the timeline, or double-click to add. Ctrl+click or Shift+click to pick several.")
                .size(11.0)
                .color(theme::TEXT_DIM),
        );
        self.bin_sel.retain_below(self.bin.len());
        let mods = ui.input(|i| i.modifiers);
        let mut add: Option<Vec<PathBuf>> = None;
        let mut remove = false;
        let mut drag_count = 0;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for i in 0..self.bin.len() {
                let item = &self.bin[i];
                let id = egui::Id::unique(("bin", &item.path));
                let selected = self.bin_sel.contains(i);
                if ui.ctx().is_being_dragged(id) {
                    // Drag the whole selection if this item is part of it.
                    let paths: Vec<PathBuf> = if selected {
                        self.bin_sel.selected.iter().map(|&j| self.bin[j].path.clone()).collect()
                    } else {
                        vec![item.path.clone()]
                    };
                    drag_count = paths.len();
                    egui::DragAndDrop::set_payload(ui.ctx(), BinPayload(paths));
                    // Paint the row under the pointer while dragging.
                    let layer = egui::LayerId::new(egui::Order::Tooltip, id);
                    let r = ui.scope_builder(egui::UiBuilder::new().layer_id(layer), |ui| bin_row(ui, item, &self.thumbs, true)).response;
                    if let Some(p) = ui.ctx().pointer_interact_pos() {
                        ui.ctx().transform_layer_shapes(layer, egui::emath::TSTransform::from_translation(p - r.rect.center()));
                    }
                    continue;
                }
                let bg = ui.painter().add(egui::Shape::Noop);
                let row = ui.scope(|ui| bin_row(ui, item, &self.thumbs, selected)).response;
                let rect = row.rect.expand2(egui::vec2(2.0, 1.0));
                let r = ui.interact(rect, id, egui::Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::Grab);
                if selected {
                    ui.painter().set(bg, egui::Shape::rect_filled(rect, 4, theme::ACCENT.linear_multiply(0.35)));
                } else if r.hovered() {
                    ui.painter().set(bg, egui::Shape::rect_filled(rect, 4, theme::BG_RAISED.linear_multiply(0.6)));
                }
                let r = r.on_hover_ui(|ui| {
                    let name = item.path.file_name().map(|s| s.to_string_lossy()).unwrap_or_default();
                    ui.label(RichText::new(name).strong());
                    if let Some(dir) = item.path.parent() {
                        ui.label(RichText::new(dir.display().to_string()).size(11.0).color(theme::TEXT_DIM));
                    }
                });
                if (r.drag_started() || r.secondary_clicked()) && !selected {
                    self.bin_sel.select_only(i);
                }
                // Right-click menu, acting on the whole selection.
                r.context_menu(|ui| {
                    let paths = self.selected_bin_paths(i);
                    let n = paths.len();
                    let what = if n == 1 { "1 item".to_string() } else { format!("{n} items") };
                    ui.label(RichText::new(what).size(11.0).color(theme::TEXT_DIM));
                    if ui.button("Add to Timeline").clicked() {
                        add = Some(paths.clone());
                        ui.close();
                    }
                    let used = self.timeline_uses(&paths);
                    let btn = ui.button("Remove from Media");
                    let btn = if used > 0 {
                        let s = if used == 1 { "" } else { "s" };
                        btn.on_hover_text(format!(
                            "Also takes {used} clip{s} off the timeline. Your files on disk are not touched. Ctrl+Z undoes this."
                        ))
                    } else {
                        btn.on_hover_text("Your files on disk are not touched.")
                    };
                    if btn.clicked() {
                        remove = true;
                        ui.close();
                    }
                });
                if r.clicked() {
                    self.bin_sel.click(i, mods.command, mods.shift);
                }
                if r.double_clicked() {
                    add = Some(self.selected_bin_paths(i));
                }
            }
        });
        // Show how many files are being dragged.
        if drag_count > 1 {
            if let Some(p) = ui.ctx().pointer_interact_pos() {
                let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("bin-drag-count")));
                let c = p + egui::vec2(18.0, -18.0);
                painter.circle_filled(c, 11.0, theme::ACCENT);
                painter.text(c, egui::Align2::CENTER_CENTER, drag_count.to_string(), egui::FontId::proportional(12.0), Color32::WHITE);
            }
        }
        if let Some(paths) = add {
            self.import(paths, true, DropTarget::End);
        }
        if remove {
            let paths: Vec<PathBuf> = self.bin_sel.selected.iter().map(|&j| self.bin[j].path.clone()).collect();
            self.remove_from_media(&paths);
        }
    }

    /// The files an action on bin item `i` applies to: the whole selection if
    /// `i` is part of it, otherwise just `i`. In Media pane order.
    fn selected_bin_paths(&self, i: usize) -> Vec<PathBuf> {
        if self.bin_sel.contains(i) {
            self.bin_sel.selected.iter().map(|&j| self.bin[j].path.clone()).collect()
        } else {
            vec![self.bin[i].path.clone()]
        }
    }

    /// How many timeline clips (media and music) use any of these files.
    fn timeline_uses(&self, paths: &[PathBuf]) -> usize {
        self.project.clips.iter().filter(|c| paths.contains(&c.path)).count()
            + self.project.music.iter().filter(|m| paths.contains(&m.path)).count()
    }

    /// Take files out of the project: off the Media pane and off the timeline.
    /// Never touches the files on disk.
    pub fn remove_from_media(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let used = self.timeline_uses(paths);
        self.bin.retain(|b| !paths.contains(&b.path));
        self.bin_sel.clear();
        if used > 0 {
            self.project.clips.retain(|c| !paths.contains(&c.path));
            self.project.music.retain(|m| !paths.contains(&m.path));
            self.selection = Selection::None;
            timing::auto_fit(&mut self.project);
        }
        let n = paths.len();
        let mut msg = if n == 1 { "Removed 1 item from Media".to_string() } else { format!("Removed {n} items from Media") };
        if used > 0 {
            msg.push_str(&format!(" and {used} from the timeline (Ctrl+Z to undo)"));
        }
        self.toast(msg);
    }

    /// Make sure every file used on the timeline is listed in the Media pane
    /// (after undo/redo brings clips back).
    fn sync_bin_with_project(&mut self) {
        let missing: Vec<BinItem> = self
            .project
            .clips
            .iter()
            .map(|c| BinItem { path: c.path.clone(), kind: c.kind, length: c.source_length })
            .chain(self.project.music.iter().map(|m| BinItem { path: m.path.clone(), kind: MediaKind::Audio, length: m.source_length }))
            .filter(|it| !self.bin.iter().any(|b| b.path == it.path))
            .collect();
        for it in missing {
            self.add_to_bin(it);
        }
    }

    fn viewer(&mut self, ui: &mut egui::Ui) {
        let transport_h = 44.0;
        let avail = ui.available_rect_before_wrap();
        let view_area = egui::Rect::from_min_max(avail.min, egui::pos2(avail.max.x, avail.max.y - transport_h));
        ui.painter().rect_filled(view_area, 0, theme::BG_VIEWER);

        // Frame rectangle with the project's aspect ratio.
        let aspect = self.project.aspect();
        let pad = 16.0;
        let max = view_area.shrink(pad);
        let (fw, fh) = if max.width() / max.height().max(1.0) > aspect {
            (max.height() * aspect, max.height())
        } else {
            (max.width(), max.width() / aspect)
        };
        let frame_rect = egui::Rect::from_center_size(max.center(), egui::vec2(fw.max(1.0), fh.max(1.0)));

        // Ask the worker for a frame at this size (in physical pixels, capped for speed).
        let ppp = ui.ctx().pixels_per_point();
        let mut pw = (fw * ppp).min(1280.0);
        let mut ph = pw / aspect;
        if ph > 720.0 {
            ph = 720.0;
            pw = ph * aspect;
        }
        let size = [((pw as u32) / 8 * 8).max(16), ((ph as u32) / 8 * 8).max(16)];
        if let Some(frame) = self.preview.poll() {
            let _ = frame.t;
            match &mut self.preview_tex {
                Some(t) => t.set(frame.image, TextureOptions::LINEAR),
                None => {
                    self.preview_tex = Some(ui.ctx().load_texture("preview", frame.image, TextureOptions::LINEAR))
                }
            }
            for e in frame.errors {
                if !self.preview_errors.contains(&e) {
                    self.preview_errors.push(e);
                }
            }
        }
        let stale = match &self.sent {
            Some((p, t, s, pl)) => {
                p != &self.project || (*t - self.playhead).abs() > 1e-6 || *s != size || *pl != self.playing
            }
            None => true,
        };
        if stale && !self.preview.in_flight {
            self.preview.request(FrameRequest {
                project: Arc::new(self.project.clone()),
                t: self.playhead,
                size,
                video_fps: self.project.fps as f64,
                playing: self.playing,
            });
            self.sent = Some((self.project.clone(), self.playhead, size, self.playing));
        }

        let painter = ui.painter_at(view_area);
        painter.rect_filled(frame_rect, 0, Color32::BLACK);
        if let Some(tex) = &self.preview_tex {
            painter.image(
                tex.id(),
                frame_rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        if self.project.clips.is_empty() && self.project.texts.is_empty() {
            painter.text(
                frame_rect.center(),
                egui::Align2::CENTER_CENTER,
                "Drop pictures, videos and music here\nor use  + Import media",
                egui::FontId::proportional(18.0),
                theme::TEXT_DIM,
            );
        }

        // Text placement: click a title to select it, drag to move it.
        let resp = ui.interact(frame_rect, egui::Id::unique("viewer-frame"), egui::Sense::click_and_drag());
        if resp.clicked() || resp.drag_started() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let n = (pos - frame_rect.min) / frame_rect.size();
                let hit = self
                    .project
                    .texts
                    .iter()
                    .filter(|t| self.playhead >= t.start && self.playhead < t.end())
                    .map(|t| (t.id, (t.pos[0] - n.x).abs() + (t.pos[1] - n.y).abs()))
                    .filter(|(_, d)| *d < 0.2)
                    .min_by(|a, b| a.1.total_cmp(&b.1));
                if let Some((id, _)) = hit {
                    let mods = ui.input(|i| i.modifiers);
                    if resp.clicked() {
                        self.click_select(Track::Text, id, mods);
                    } else {
                        self.select_for_drag(Track::Text, id, mods);
                    }
                }
            }
        }
        if let Selection::Text(ids) = &self.selection {
            let fh_px = frame_rect.height();
            let now = self.playhead;
            // Every selected title on screen moves together.
            for t in self.project.texts.iter_mut().filter(|t| ids.contains(&t.id) && now >= t.start && now < t.end()) {
                if resp.dragged() {
                    let d = resp.drag_delta() / frame_rect.size();
                    t.pos[0] = (t.pos[0] + d.x).clamp(0.0, 1.0);
                    t.pos[1] = (t.pos[1] + d.y).clamp(0.0, 1.0);
                }
                // Approximate box around the selected title.
                let lines = t.text.lines().count().max(1) as f32;
                let cols = t.text.lines().map(|l| l.chars().count()).max().unwrap_or(1) as f32;
                let h = t.size * fh_px * lines * 1.25;
                let w = (t.size * fh_px * cols * 0.55).max(h);
                let c = frame_rect.min + egui::vec2(t.pos[0] * frame_rect.width(), t.pos[1] * frame_rect.height());
                let r = egui::Rect::from_center_size(c, egui::vec2(w, h)).expand(6.0);
                painter.rect_stroke(r, 3, egui::Stroke::new(1.0, theme::ACCENT), egui::StrokeKind::Outside);
            }
        }
        if resp.hovered() && matches!(self.selection, Selection::Text(_)) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Move);
        }

        // Transport bar.
        let bar = egui::Rect::from_min_max(egui::pos2(avail.min.x, view_area.max.y), avail.max);
        let mut bar_ui = ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(egui::vec2(12.0, 6.0))));
        bar_ui.horizontal_centered(|ui| {
            if ui.button("⏮").on_hover_text("Back to start (Home)").clicked() {
                self.seek(0.0);
            }
            let play_label = if self.playing { "⏸" } else { "▶" };
            if theme::primary_button(ui, play_label).on_hover_text("Play / pause (Space)").clicked() {
                self.set_playing(!self.playing);
            }
            ui.label(
                RichText::new(format!("{}  /  {}", fmt_time(self.playhead), fmt_time(self.project.duration())))
                    .monospace()
                    .color(theme::TEXT),
            );
            ui.separator();
            ui.selectable_value(&mut self.project.playback, PlaybackMode::Loop, "🔁 Loop");
            ui.selectable_value(&mut self.project.playback, PlaybackMode::Once, "Play once");
            if !self.preview_errors.is_empty() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let r = ui.label(RichText::new("⚠ Some media could not be shown").color(Color32::from_rgb(255, 190, 80)));
                    r.on_hover_text(self.preview_errors.join("\n"));
                });
            }
        });
        ui.allocate_rect(avail, egui::Sense::hover());
    }
}

/// Draw a thumbnail cropped to fill `rect`.
pub fn paint_cover(p: &egui::Painter, tex: &TextureHandle, rect: egui::Rect) {
    let [w, h] = tex.size();
    let (tw, th) = (w as f32, h as f32);
    let ra = rect.width() / rect.height();
    let ta = tw / th;
    let uv = if ta > ra {
        let f = ra / ta;
        egui::Rect::from_min_max(egui::pos2((1.0 - f) / 2.0, 0.0), egui::pos2((1.0 + f) / 2.0, 1.0))
    } else {
        let f = ta / ra;
        egui::Rect::from_min_max(egui::pos2(0.0, (1.0 - f) / 2.0), egui::pos2(1.0, (1.0 + f) / 2.0))
    };
    p.image(tex.id(), rect, uv, Color32::WHITE);
}

pub fn fmt_time(t: f64) -> String {
    let t = t.max(0.0);
    let m = (t / 60.0).floor() as u64;
    let s = t - m as f64 * 60.0;
    format!("{m:02}:{s:04.1}")
}

fn egui_extras_install(_ctx: &egui::Context) {}

impl eframe::App for SlideshowApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        for t in self.thumb_worker.poll() {
            if let Some(img) = t.image {
                let tex = ctx.load_texture(t.path.display().to_string(), img, TextureOptions::LINEAR);
                self.thumbs.insert(t.path, tex);
            }
        }
        self.tick(&ctx);
        self.shortcuts(&ctx);
        self.handle_os_drops(&ctx);

        let panel = |fill| egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(10, 8));
        egui::Panel::top("toolbar").frame(panel(theme::BG_PANEL)).show(ui, |ui| self.toolbar(ui));
        egui::Panel::bottom("timeline")
            .resizable(true)
            .default_size(250.0)
            .min_size(170.0)
            .frame(panel(theme::BG_PANEL))
            .show(ui, |ui| self.timeline_ui(ui));
        egui::Panel::left("media")
            .resizable(true)
            .default_size(220.0)
            .min_size(160.0)
            .frame(panel(theme::BG_PANEL))
            .show(ui, |ui| self.media_bin(ui));
        egui::Panel::right("inspector")
            .resizable(true)
            .default_size(300.0)
            .min_size(240.0)
            .frame(panel(theme::BG_PANEL))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.inspector_ui(ui));
            });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::BG_VIEWER)).show(ui, |ui| self.viewer(ui));

        // Hovering files from the OS: show a drop hint.
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let screen = ctx.content_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop")));
            painter.rect_filled(screen, 0, Color32::from_black_alpha(140));
            painter.text(
                screen.center(),
                egui::Align2::CENTER_CENTER,
                "Drop to add to your slideshow",
                egui::FontId::proportional(26.0),
                Color32::WHITE,
            );
        }

        self.export_window(&ctx);
        self.contact_sheet_window(&ctx);
        self.track_history(&ctx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if let Ok(s) = self.project.to_json() {
            storage.set_string(AUTOSAVE_KEY, s);
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BG_APP.to_normalized_gamma_f32()
    }
}

/// One row in the Media pane: thumbnail, file name and type.
fn bin_row(ui: &mut egui::Ui, item: &BinItem, thumbs: &HashMap<PathBuf, TextureHandle>, selected: bool) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(56.0, 36.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 4, theme::BG_RAISED);
        if let Some(t) = thumbs.get(&item.path) {
            paint_cover(ui.painter(), t, rect);
        } else {
            let icon = match item.kind {
                MediaKind::Image => "🖼",
                MediaKind::Video => "🎞",
                MediaKind::Audio => "♫",
            };
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, icon, egui::FontId::proportional(16.0), theme::TEXT_DIM);
        }
        if selected {
            ui.painter().rect_stroke(rect, 4, egui::Stroke::new(1.5, theme::ACCENT), egui::StrokeKind::Inside);
        }
        ui.vertical(|ui| {
            let name = item.path.file_name().map(|s| s.to_string_lossy()).unwrap_or_default();
            ui.add(egui::Label::new(RichText::new(name).size(12.0)).truncate().selectable(false));
            let sub = match (item.kind, item.length) {
                (MediaKind::Image, _) => "Picture".to_string(),
                (MediaKind::Video, Some(l)) => format!("Video · {}", fmt_time(l)),
                (MediaKind::Video, None) => "Video".into(),
                (MediaKind::Audio, Some(l)) => format!("Music · {}", fmt_time(l)),
                (MediaKind::Audio, None) => "Music".into(),
            };
            ui.add(egui::Label::new(RichText::new(sub).size(11.0).color(theme::TEXT_DIM)).selectable(false));
        });
    });
}
