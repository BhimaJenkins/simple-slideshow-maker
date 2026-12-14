//! The right-hand panel: settings for whatever is selected, or the project.

use crate::app::{fmt_time, Selection, SlideshowApp, Track};
use crate::theme;
use egui::{RichText, Slider};
use slideshow_core::*;

fn combo<T: Copy + PartialEq>(ui: &mut egui::Ui, id: &str, value: &mut T, all: &[T], label: fn(T) -> &'static str, mixed: bool) -> bool {
    let mut changed = false;
    let shown = if mixed { "Mixed" } else { label(*value) };
    egui::ComboBox::from_id_salt(id).width(170.0).selected_text(shown).show_ui(ui, |ui| {
        for &v in all {
            changed |= ui.selectable_value(value, v, label(v)).changed();
        }
    });
    changed
}

fn row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.add_sized([86.0, 20.0], egui::Label::new(RichText::new(label).color(theme::TEXT_DIM)));
        add(ui);
    });
}

/// True when the selected items don't all share this value.
fn differs<I, T: PartialEq>(items: &[I], f: impl Fn(&I) -> T) -> bool {
    items.windows(2).any(|w| f(&w[0]) != f(&w[1]))
}

/// A small "mixed" note beside a control whose value differs across the selection.
fn mixed_tag(ui: &mut egui::Ui, mixed: bool) {
    if mixed {
        ui.label(RichText::new("mixed").italics().size(11.0).color(theme::TEXT_DIM))
            .on_hover_text("The selected items have different values here. Changing it gives them all the same value.");
    }
}

/// Copy a field from the edited copy to every selected item, but only if the
/// user changed it this frame. Other fields keep each item's own value.
macro_rules! sync {
    ($before:expr, $edit:expr, $targets:expr, $($f:ident).+) => {{
        let changed = $edit.$($f).+ != $before.$($f).+;
        if changed {
            for x in $targets.iter_mut() {
                x.$($f).+ = $edit.$($f).+.clone();
            }
        }
        changed
    }};
}

/// `all` is the motion of every selected clip (empty for project defaults).
fn motion_ui(ui: &mut egui::Ui, id: &str, m: &mut Motion, all: &[Motion]) {
    row(ui, "Animation", |ui| {
        combo(ui, &format!("{id}-motion"), &mut m.kind, &MotionKind::ALL, MotionKind::label, differs(all, |x| x.kind));
    });
    if m.kind != MotionKind::None || all.iter().any(|x| x.kind != MotionKind::None) {
        row(ui, "Intensity", |ui| {
            ui.add(Slider::new(&mut m.intensity, 0.0..=1.0).show_value(false));
            mixed_tag(ui, differs(all, |x| x.intensity));
        });
        row(ui, "Speed", |ui| {
            ui.add(Slider::new(&mut m.speed, 0.25..=3.0).logarithmic(true).suffix("×").fixed_decimals(2));
            mixed_tag(ui, differs(all, |x| x.speed));
        });
    }
    if m.kind == MotionKind::KenBurns || all.iter().any(|x| x.kind == MotionKind::KenBurns) {
        row(ui, "Pan", |ui| {
            combo(ui, &format!("{id}-pan"), &mut m.direction, &PanDirection::ALL, PanDirection::label, differs(all, |x| x.direction));
        });
    }
}

/// `all` is the transition of every selected clip (empty for project defaults).
fn transition_ui(ui: &mut egui::Ui, id: &str, t: &mut Transition, all: &[Transition]) {
    row(ui, "Type", |ui| {
        combo(ui, &format!("{id}-tr"), &mut t.kind, &TransitionKind::ALL, TransitionKind::label, differs(all, |x| x.kind));
    });
    if t.kind != TransitionKind::Cut || all.iter().any(|x| x.kind != TransitionKind::Cut) {
        row(ui, "Length", |ui| {
            ui.add(Slider::new(&mut t.duration, 0.1..=4.0).suffix(" s").fixed_decimals(1));
            mixed_tag(ui, differs(all, |x| x.duration));
        });
    }
}

fn multi_hint(ui: &mut egui::Ui, n: usize, what: &str) {
    if n > 1 {
        ui.label(RichText::new(format!("Changes apply to all {n} {what}. Settings marked “mixed” differ between them until you change them.")).size(11.0).color(theme::TEXT_DIM));
        ui.add_space(4.0);
    }
}

impl SlideshowApp {
    pub(crate) fn inspector_ui(&mut self, ui: &mut egui::Ui) {
        self.prune_selection();
        match self.selection.track() {
            Some(Track::Clip) => self.clip_inspector(ui),
            Some(Track::Text) => self.text_inspector(ui),
            Some(Track::Music) => self.music_inspector(ui),
            None => self.project_inspector(ui),
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, title: &str) {
        let n = self.selection.len();
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).strong().size(15.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("×").on_hover_text("Back to project settings").clicked() {
                    self.selection = Selection::None;
                }
                let tip = if n > 1 { format!("Remove these {n} (Delete)") } else { "Remove (Delete)".to_string() };
                if ui.small_button("🗑").on_hover_text(tip).clicked() {
                    self.delete_selection();
                }
            });
        });
        ui.separator();
    }

    /// The item whose values the panel shows: the last one clicked, or the first.
    fn primary<'a, T>(&self, items: &'a [T], id: impl Fn(&T) -> u64) -> &'a T {
        self.sel_anchor.and_then(|a| items.iter().find(|x| id(x) == a)).unwrap_or(&items[0])
    }

    fn clip_inspector(&mut self, ui: &mut egui::Ui) {
        let ids = self.selection.ids().to_vec();
        let items: Vec<Clip> = self.project.clips.iter().filter(|c| ids.contains(&c.id)).cloned().collect();
        if items.is_empty() {
            self.selection = Selection::None;
            return;
        }
        let before = self.primary(&items, |c| c.id).clone();
        let n = items.len();
        let title = if n == 1 { before.name() } else { format!("{n} clips selected") };
        self.header(ui, &title);
        multi_hint(ui, n, "clips");
        let limited = self.project.time_limit.is_some();
        let first_id = self.project.clips.first().map(|c| c.id);
        let all_video = items.iter().all(|c| c.kind == MediaKind::Video);
        let motions: Vec<Motion> = items.iter().map(|c| c.motion).collect();
        let transitions: Vec<Transition> = items.iter().filter(|c| Some(c.id) != first_id).map(|c| c.transition_in).collect();
        let mut refit = false;
        let mut apply_motion = None;
        let mut apply_transition = None;
        let mut e = before.clone();

        theme::section(ui, "Timing");
        row(ui, "Duration", |ui| {
            let max = match (e.kind, e.source_length, n) {
                (MediaKind::Video, Some(l), 1) => (l - e.source_in).max(0.1),
                _ => 600.0,
            };
            if ui.add(egui::DragValue::new(&mut e.duration).range(0.3..=max).speed(0.05).suffix(" s").max_decimals(2)).changed() && limited {
                e.locked_duration = true;
                refit = true;
            }
            mixed_tag(ui, differs(&items, |c| c.duration));
        });
        if limited {
            row(ui, "", |ui| {
                if ui.checkbox(&mut e.locked_duration, "Keep this length when fitting").changed() {
                    refit = true;
                }
                mixed_tag(ui, differs(&items, |c| c.locked_duration));
            });
        }
        if all_video {
            row(ui, "Start at", |ui| {
                let max = e.source_length.unwrap_or(3600.0);
                ui.add(egui::DragValue::new(&mut e.source_in).range(0.0..=max).speed(0.05).suffix(" s"));
                mixed_tag(ui, differs(&items, |c| c.source_in));
            });
            if let (1, Some(l)) = (n, e.source_length) {
                row(ui, "Video length", |ui| {
                    ui.label(fmt_time(l));
                });
            }
        }
        row(ui, "Framing", |ui| {
            let mixed = differs(&items, |c| c.fit);
            // With mixed values neither button looks chosen, so either click applies to all.
            let mut fit = if mixed { None } else { Some(e.fit) };
            ui.selectable_value(&mut fit, Some(Fit::Fill), "Fill frame");
            ui.selectable_value(&mut fit, Some(Fit::Fit), "Show all");
            if let Some(f) = fit {
                e.fit = f;
            }
            mixed_tag(ui, mixed);
        });

        theme::section(ui, "Frame animation");
        motion_ui(ui, &format!("clip{}", before.id), &mut e.motion, &motions);
        if ui.small_button("Apply to all clips").on_hover_text("Give every picture on the timeline this animation").clicked() {
            apply_motion = Some(e.motion);
        }

        theme::section(ui, "Transition in");
        if !transitions.is_empty() {
            transition_ui(ui, &format!("clip{}", before.id), &mut e.transition_in, &transitions);
            if ui.small_button("Apply to all clips").on_hover_text("Give every clip on the timeline this transition").clicked() {
                apply_transition = Some(e.transition_in);
            }
        }
        if items.iter().any(|c| Some(c.id) == first_id) {
            let note = if n == 1 {
                "The first clip uses the project's “Fade in at start” setting."
            } else {
                "The first clip on the timeline uses the project's “Fade in at start” setting instead."
            };
            ui.label(RichText::new(note).color(theme::TEXT_DIM).size(11.5));
        }

        // Copy whatever changed onto every selected clip.
        let mut targets: Vec<&mut Clip> = self.project.clips.iter_mut().filter(|c| ids.contains(&c.id)).collect();
        let dur = sync!(before, e, targets, duration);
        sync!(before, e, targets, locked_duration);
        let src = sync!(before, e, targets, source_in);
        sync!(before, e, targets, fit);
        sync!(before, e, targets, motion.kind);
        sync!(before, e, targets, motion.intensity);
        sync!(before, e, targets, motion.speed);
        sync!(before, e, targets, motion.direction);
        sync!(before, e, targets, transition_in.kind);
        sync!(before, e, targets, transition_in.duration);
        if dur || src {
            // Each video can only be as long as its own footage.
            for c in targets.iter_mut().filter(|c| c.kind == MediaKind::Video) {
                if let Some(l) = c.source_length {
                    c.source_in = c.source_in.clamp(0.0, l);
                    c.duration = c.duration.min((l - c.source_in).max(0.1));
                }
            }
        }

        if let Some(m) = apply_motion {
            for c in self.project.clips.iter_mut().filter(|c| c.kind == MediaKind::Image) {
                c.motion = m;
            }
            self.project.default_motion = m;
        }
        if let Some(t) = apply_transition {
            for c in &mut self.project.clips {
                c.transition_in = t;
            }
            self.project.default_transition = t;
        }
        if refit || (dur && limited) {
            timing::auto_fit(&mut self.project);
        }
    }

    fn text_inspector(&mut self, ui: &mut egui::Ui) {
        let ids = self.selection.ids().to_vec();
        let items: Vec<TextClip> = self.project.texts.iter().filter(|t| ids.contains(&t.id)).cloned().collect();
        if items.is_empty() {
            self.selection = Selection::None;
            return;
        }
        let before = self.primary(&items, |t| t.id).clone();
        let n = items.len();
        self.header(ui, &if n == 1 { "Text".to_string() } else { format!("{n} titles selected") });
        multi_hint(ui, n, "titles");
        let total = self.project.duration();
        let families = slideshow_core::text::fonts().families();
        let filter = &mut self.font_filter;
        let mut e = before.clone();

        if n == 1 {
            ui.add(egui::TextEdit::multiline(&mut e.text).desired_rows(3).desired_width(f32::INFINITY).hint_text("Type your title…"));
            ui.label(RichText::new("Drag the title in the preview to move it.").size(11.0).color(theme::TEXT_DIM));
        } else {
            ui.label(RichText::new("Select one title to change its words. Dragging in the preview moves all selected titles.").size(11.0).color(theme::TEXT_DIM));
        }

        theme::section(ui, "Style");
        row(ui, "Font", |ui| {
            let shown = if differs(&items, |t| t.font.clone()) { "Mixed".to_string() } else { e.font.clone() };
            egui::ComboBox::from_id_salt("font").width(170.0).selected_text(shown).height(320.0).show_ui(ui, |ui| {
                ui.add(egui::TextEdit::singleline(filter).hint_text("Search fonts"));
                let f = filter.to_lowercase();
                for fam in families.iter().filter(|n| f.is_empty() || n.to_lowercase().contains(&f)).take(400) {
                    if ui.selectable_label(e.font == *fam, fam).clicked() {
                        e.font = fam.clone();
                    }
                }
            });
        });
        row(ui, "Size", |ui| {
            ui.add(Slider::new(&mut e.size, 0.02..=0.4).show_value(false));
            mixed_tag(ui, differs(&items, |t| t.size));
        });
        row(ui, "Color", |ui| {
            ui.color_edit_button_srgba_unmultiplied(&mut e.color);
            mixed_tag(ui, differs(&items, |t| t.color));
            ui.checkbox(&mut e.shadow, "Shadow");
            mixed_tag(ui, differs(&items, |t| t.shadow));
        });
        row(ui, "Align", |ui| {
            let mixed = differs(&items, |t| t.align);
            let mut a = if mixed { None } else { Some(e.align) };
            ui.selectable_value(&mut a, Some(TextAlign::Left), "Left");
            ui.selectable_value(&mut a, Some(TextAlign::Center), "Center");
            ui.selectable_value(&mut a, Some(TextAlign::Right), "Right");
            if let Some(a) = a {
                e.align = a;
            }
            mixed_tag(ui, mixed);
        });
        row(ui, "Position", |ui| {
            if ui.small_button("Top").clicked() {
                e.pos = [0.5, 0.15];
            }
            if ui.small_button("Middle").clicked() {
                e.pos = [0.5, 0.5];
            }
            if ui.small_button("Bottom").clicked() {
                e.pos = [0.5, 0.85];
            }
            mixed_tag(ui, differs(&items, |t| t.pos));
        });

        theme::section(ui, "Timing");
        row(ui, "Starts at", |ui| {
            ui.add(egui::DragValue::new(&mut e.start).range(0.0..=total.max(0.0)).speed(0.05).suffix(" s").max_decimals(2));
            mixed_tag(ui, differs(&items, |t| t.start));
        });
        row(ui, "Duration", |ui| {
            ui.add(egui::DragValue::new(&mut e.duration).range(0.3..=total.max(0.3)).speed(0.05).suffix(" s").max_decimals(2));
            mixed_tag(ui, differs(&items, |t| t.duration));
        });

        theme::section(ui, "Animation");
        row(ui, "In", |ui| {
            combo(ui, "anim-in", &mut e.anim_in, &TextAnim::ALL, TextAnim::label, differs(&items, |t| t.anim_in));
        });
        row(ui, "Out", |ui| {
            combo(ui, "anim-out", &mut e.anim_out, &TextAnim::ALL, TextAnim::label, differs(&items, |t| t.anim_out));
        });
        row(ui, "Speed", |ui| {
            ui.add(Slider::new(&mut e.anim_duration, 0.1..=3.0).suffix(" s").fixed_decimals(1));
            mixed_tag(ui, differs(&items, |t| t.anim_duration));
        });

        let mut targets: Vec<&mut TextClip> = self.project.texts.iter_mut().filter(|t| ids.contains(&t.id)).collect();
        sync!(before, e, targets, text);
        sync!(before, e, targets, font);
        sync!(before, e, targets, size);
        sync!(before, e, targets, color);
        sync!(before, e, targets, shadow);
        sync!(before, e, targets, align);
        sync!(before, e, targets, pos);
        sync!(before, e, targets, start);
        sync!(before, e, targets, duration);
        sync!(before, e, targets, anim_in);
        sync!(before, e, targets, anim_out);
        sync!(before, e, targets, anim_duration);
    }

    fn music_inspector(&mut self, ui: &mut egui::Ui) {
        let ids = self.selection.ids().to_vec();
        let items: Vec<AudioClip> = self.project.music.iter().filter(|m| ids.contains(&m.id)).cloned().collect();
        if items.is_empty() {
            self.selection = Selection::None;
            return;
        }
        let before = self.primary(&items, |m| m.id).clone();
        let n = items.len();
        self.header(ui, &if n == 1 { format!("♫ {}", before.name()) } else { format!("♫ {n} songs selected") });
        multi_hint(ui, n, "songs");
        let mut e = before.clone();
        theme::section(ui, "Timing");
        row(ui, "Starts at", |ui| {
            ui.add(egui::DragValue::new(&mut e.start).range(0.0..=36000.0).speed(0.05).suffix(" s").max_decimals(2));
            mixed_tag(ui, differs(&items, |m| m.start));
        });
        row(ui, "Duration", |ui| {
            let max = if n == 1 { e.source_length.map(|l| l - e.source_in).unwrap_or(36000.0).max(0.3) } else { 36000.0 };
            ui.add(egui::DragValue::new(&mut e.duration).range(0.3..=max).speed(0.05).suffix(" s").max_decimals(2));
            mixed_tag(ui, differs(&items, |m| m.duration));
        });
        row(ui, "Song from", |ui| {
            let max = if n == 1 { e.source_length.unwrap_or(36000.0) } else { 36000.0 };
            ui.add(egui::DragValue::new(&mut e.source_in).range(0.0..=max).speed(0.05).suffix(" s"));
            mixed_tag(ui, differs(&items, |m| m.source_in));
        });
        theme::section(ui, "Sound");
        row(ui, "Volume", |ui| {
            ui.add(Slider::new(&mut e.volume, 0.0..=2.0).custom_formatter(|v, _| format!("{:.0}%", v * 100.0)));
            mixed_tag(ui, differs(&items, |m| m.volume));
        });
        row(ui, "Fade in", |ui| {
            ui.add(Slider::new(&mut e.fade_in, 0.0..=10.0).suffix(" s").fixed_decimals(1));
            mixed_tag(ui, differs(&items, |m| m.fade_in));
        });
        row(ui, "Fade out", |ui| {
            ui.add(Slider::new(&mut e.fade_out, 0.0..=10.0).suffix(" s").fixed_decimals(1));
            mixed_tag(ui, differs(&items, |m| m.fade_out));
        });
        ui.add_space(6.0);
        ui.label(RichText::new("Music plays in MP4 exports. GIFs have no sound.").size(11.0).color(theme::TEXT_DIM));

        let mut targets: Vec<&mut AudioClip> = self.project.music.iter_mut().filter(|m| ids.contains(&m.id)).collect();
        sync!(before, e, targets, start);
        let dur = sync!(before, e, targets, duration);
        let src = sync!(before, e, targets, source_in);
        sync!(before, e, targets, volume);
        sync!(before, e, targets, fade_in);
        sync!(before, e, targets, fade_out);
        if dur || src {
            // Each song can only play as long as its own file.
            for m in targets.iter_mut() {
                if let Some(l) = m.source_length {
                    m.source_in = m.source_in.clamp(0.0, l);
                    m.duration = m.duration.min((l - m.source_in).max(0.3));
                }
            }
        }
    }

    fn project_inspector(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Project").strong().size(15.0));
        ui.separator();
        let p = &mut self.project;

        theme::section(ui, "Format");
        const PRESETS: [(&str, u32, u32); 7] = [
            ("Widescreen 1080p (16:9)", 1920, 1080),
            ("Widescreen 1440p (16:9)", 2560, 1440),
            ("Widescreen 720p (16:9)", 1280, 720),
            ("4K (16:9)", 3840, 2160),
            ("Square (1:1)", 1080, 1080),
            ("Vertical / Stories (9:16)", 1080, 1920),
            ("Classic (4:3)", 1440, 1080),
        ];
        let current = PRESETS
            .iter()
            .find(|(_, w, h)| *w == p.width && *h == p.height)
            .map(|x| x.0.to_string())
            .unwrap_or_else(|| format!("{}×{}", p.width, p.height));
        row(ui, "Size", |ui| {
            egui::ComboBox::from_id_salt("preset").width(170.0).selected_text(current).show_ui(ui, |ui| {
                for (name, w, h) in PRESETS {
                    if ui.selectable_label(p.width == w && p.height == h, name).clicked() {
                        p.width = w;
                        p.height = h;
                    }
                }
            });
        });
        row(ui, "Frame rate", |ui| {
            for f in [24, 30, 60] {
                ui.selectable_value(&mut p.fps, f, format!("{f}"));
            }
        });
        row(ui, "Background", |ui| {
            ui.color_edit_button_srgb(&mut p.background);
        });

        theme::section(ui, "Playback");
        row(ui, "When done", |ui| {
            ui.selectable_value(&mut p.playback, PlaybackMode::Loop, "Loop");
            ui.selectable_value(&mut p.playback, PlaybackMode::Once, "Play once");
        });
        row(ui, "Fades", |ui| {
            ui.vertical(|ui| {
                ui.checkbox(&mut p.fade_in_start, "Fade in at start");
                ui.checkbox(&mut p.fade_out_end, "Fade out at end");
            });
        });

        theme::section(ui, "Length");
        let mut refit = false;
        let mut limited = p.time_limit.is_some();
        row(ui, "Time limit", |ui| {
            if ui.checkbox(&mut limited, "Fit everything into").changed() {
                p.time_limit = limited.then(|| p.duration().max(10.0).round());
                refit = true;
            }
        });
        if let Some(mut l) = p.time_limit {
            row(ui, "", |ui| {
                if ui.add(egui::DragValue::new(&mut l).range(1.0..=7200.0).speed(0.5).suffix(" seconds")).changed() {
                    p.time_limit = Some(l);
                    refit = true;
                }
            });
            ui.label(RichText::new("New pictures are spaced evenly to fill this time. Lock a clip to keep its length.").size(11.0).color(theme::TEXT_DIM));
        } else {
            row(ui, "Each picture", |ui| {
                ui.add(egui::DragValue::new(&mut p.default_duration).range(0.5..=60.0).speed(0.05).suffix(" s"));
            });
            if ui.small_button("Set every picture to this length").clicked() {
                let d = p.default_duration;
                for c in p.clips.iter_mut().filter(|c| c.kind == MediaKind::Image) {
                    c.duration = d;
                }
                refit = true;
            }
        }
        row(ui, "Music", |ui| {
            if ui.checkbox(&mut p.fit_music, "End music with the slideshow").changed() {
                refit = true;
            }
        });

        theme::section(ui, "New clips get");
        motion_ui(ui, "default", &mut p.default_motion, &[]);
        transition_ui(ui, "default", &mut p.default_transition, &[]);
        if ui.small_button("Apply these to all clips").clicked() {
            let (m, t) = (p.default_motion, p.default_transition);
            for c in &mut p.clips {
                if c.kind == MediaKind::Image {
                    c.motion = m;
                }
                c.transition_in = t;
            }
        }
        if refit {
            timing::auto_fit(p);
        }

        ui.add_space(12.0);
        if media::ffmpeg().is_none() {
            ui.label(
                RichText::new("⚠ FFmpeg not found: pictures and GIF export work, but video clips and MP4 export need FFmpeg installed.")
                    .size(11.5)
                    .color(egui::Color32::from_rgb(255, 190, 80)),
            );
        }
    }
}
