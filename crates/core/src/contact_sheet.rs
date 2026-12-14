//! Contact sheet: a printable grid of thumbnails of every picture and video on
//! the timeline, in timeline order, with slide numbers and file names.
//! Saved as a multi-page PDF (ready to print) or as PNG images.

use crate::media;
use crate::model::{MediaKind, Project, TextAlign};
use crate::text::{self, TextMask};
use ab_glyph::FontArc;
use image::{Rgba, RgbaImage};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

/// Pixels per inch of the rendered pages. 150 prints sharply and keeps files small.
pub const DPI: f32 = 150.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Paper {
    #[default]
    Letter,
    A4,
}

impl Paper {
    pub const ALL: [Paper; 2] = [Paper::Letter, Paper::A4];
    pub fn label(self) -> &'static str {
        match self {
            Paper::Letter => "Letter",
            Paper::A4 => "A4",
        }
    }
    /// Portrait size in inches.
    fn inches(self) -> (f32, f32) {
        match self {
            Paper::Letter => (8.5, 11.0),
            Paper::A4 => (210.0 / 25.4, 297.0 / 25.4),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SheetFormat {
    /// One multi-page PDF, ready to print.
    #[default]
    Pdf,
    /// One PNG picture per page.
    Png,
}

impl SheetFormat {
    pub fn ext(self) -> &'static str {
        match self {
            SheetFormat::Pdf => "pdf",
            SheetFormat::Png => "png",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            SheetFormat::Pdf => "PDF (best for printing)",
            SheetFormat::Png => "PNG picture",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContactSheetSettings {
    pub paper: Paper,
    pub landscape: bool,
    /// Thumbnails per row.
    pub columns: u32,
    /// Heading printed at the top of every page. Empty for none.
    pub title: String,
    /// Print each slide's file name under its thumbnail.
    pub show_names: bool,
    /// Print when each slide starts and how long it stays on screen.
    pub show_times: bool,
}

impl Default for ContactSheetSettings {
    fn default() -> Self {
        Self {
            paper: Paper::Letter,
            landscape: false,
            columns: 4,
            title: "Contact sheet".into(),
            show_names: true,
            show_times: true,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ContactSheetError {
    #[error("the timeline has no pictures or videos yet")]
    Empty,
    #[error("could not write the file: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not write the picture: {0}")]
    Image(#[from] image::ImageError),
}

const WHITE: [u8; 3] = [255, 255, 255];
const INK: [u8; 3] = [28, 28, 32];
const DIM: [u8; 3] = [110, 110, 118];
const CELL_BG: [u8; 3] = [236, 236, 240];
const CELL_LINE: [u8; 3] = [200, 200, 206];

/// Page layout in pixels at [`DPI`].
struct Layout {
    page_w: u32,
    page_h: u32,
    margin: u32,
    header_h: u32,
    footer_h: u32,
    gap: u32,
    cell_w: u32,
    thumb_h: u32,
    caption_h: u32,
    columns: u32,
    rows: u32,
}

impl Layout {
    fn new(p: &Project, s: &ContactSheetSettings) -> Self {
        let (mut wi, mut hi) = s.paper.inches();
        if s.landscape {
            std::mem::swap(&mut wi, &mut hi);
        }
        let page_w = (wi * DPI).round() as u32;
        let page_h = (hi * DPI).round() as u32;
        let margin = (0.5 * DPI) as u32;
        let header_h = if s.title.trim().is_empty() { 50 } else { 95 };
        let footer_h = 40;
        let gap = 24;
        let columns = s.columns.clamp(1, 10);
        let content_w = page_w - 2 * margin;
        let cell_w = (content_w - gap * (columns - 1)) / columns;
        let aspect = p.height.max(1) as f32 / p.width.max(1) as f32;
        let thumb_h = ((cell_w as f32 * aspect).round() as u32).max(1);
        let lines = s.show_names as u32 + s.show_times as u32;
        let caption_h = 8 + lines * 24;
        let avail = page_h - 2 * margin - header_h - footer_h;
        let row_h = thumb_h + caption_h + gap;
        let rows = ((avail + gap) / row_h).max(1);
        Self { page_w, page_h, margin, header_h, footer_h, gap, cell_w, thumb_h, caption_h, columns, rows }
    }
    fn per_page(&self) -> usize {
        (self.columns * self.rows) as usize
    }
}

/// How many pages the contact sheet will take.
pub fn page_count(p: &Project, s: &ContactSheetSettings) -> usize {
    p.clips.len().div_ceil(Layout::new(p, s).per_page()).max(1)
}

/// Render the contact sheet pages. `progress` gets 0..1 while thumbnails load.
pub fn render_pages(
    p: &Project,
    s: &ContactSheetSettings,
    progress: &(dyn Fn(f32) + Sync),
) -> Result<Vec<RgbaImage>, ContactSheetError> {
    if p.clips.is_empty() {
        return Err(ContactSheetError::Empty);
    }
    let l = Layout::new(p, s);
    let font = text::fonts().get(text::DEFAULT_FONT);

    // Load every thumbnail in parallel, just big enough for its cell.
    let side = l.cell_w.max(l.thumb_h);
    let done = std::sync::atomic::AtomicUsize::new(0);
    let thumbs: Vec<Option<RgbaImage>> = p
        .clips
        .par_iter()
        .map(|c| {
            let t = media::thumbnail(&c.path, c.kind, side);
            let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            progress(n as f32 / p.clips.len() as f32);
            t
        })
        .collect();

    let total_len = p.duration();
    let pages = p.clips.len().div_ceil(l.per_page());
    let starts = p.clip_starts();

    let mut out = Vec::with_capacity(pages);
    for page in 0..pages {
        let mut img = RgbaImage::from_pixel(l.page_w, l.page_h, rgba(WHITE));
        let (x0, mut y) = (l.margin, l.margin);
        let content_w = l.page_w - 2 * l.margin;

        // Header.
        if !s.title.trim().is_empty() {
            draw_text(&mut img, &font, s.title.trim(), 40.0, x0, y, content_w, INK);
            y += 52;
        }
        let summary = format!(
            "{} slide{} · {} long",
            p.clips.len(),
            if p.clips.len() == 1 { "" } else { "s" },
            fmt_time(total_len)
        );
        draw_text(&mut img, &font, &summary, 22.0, x0, y, content_w, DIM);
        let rule_y = l.margin + l.header_h - 14;
        fill(&mut img, x0, rule_y, content_w, 2, CELL_LINE);

        // Grid.
        let first = page * l.per_page();
        let last = (first + l.per_page()).min(p.clips.len());
        let grid_y = l.margin + l.header_h;
        for i in first..last {
            let k = (i - first) as u32;
            let (col, row) = (k % l.columns, k / l.columns);
            let cx = x0 + col * (l.cell_w + l.gap);
            let cy = grid_y + row * (l.thumb_h + l.caption_h + l.gap);
            fill(&mut img, cx, cy, l.cell_w, l.thumb_h, CELL_BG);
            match &thumbs[i] {
                Some(t) => draw_fitted(&mut img, t, cx, cy, l.cell_w, l.thumb_h),
                None => {
                    let msg = if p.clips[i].path.exists() { "Can't preview" } else { "File missing" };
                    draw_text_centered(&mut img, &font, msg, 20.0, cx, cy + l.thumb_h / 2 - 12, l.cell_w, DIM);
                }
            }
            outline(&mut img, cx, cy, l.cell_w, l.thumb_h, CELL_LINE);

            // Slide number badge in the corner.
            let num = format!("{}", i + 1);
            let badge = text::rasterize(&num, &font, 20.0, TextAlign::Left);
            let bw = badge.width + 6;
            let bh = 30.min(l.thumb_h);
            fill(&mut img, cx, cy, bw, bh, INK);
            blit(&mut img, &badge, cx as i64 + 3, cy as i64 + (bh as i64 - badge.height as i64) / 2, WHITE);

            let mut ty = cy + l.thumb_h + 6;
            if s.show_names {
                draw_text(&mut img, &font, &p.clips[i].name(), 19.0, cx, ty, l.cell_w, INK);
                ty += 24;
            }
            if s.show_times {
                let c = &p.clips[i];
                let kind = if c.kind == MediaKind::Video { " · video" } else { "" };
                let line = format!("at {} · {:.1} s{kind}", fmt_time(starts[i]), c.duration);
                draw_text(&mut img, &font, &line, 17.0, cx, ty, l.cell_w, DIM);
            }
        }

        // Footer.
        let footer = format!("Page {} of {}", page + 1, pages);
        let fy = l.page_h - l.margin - l.footer_h + 16;
        draw_text_centered(&mut img, &font, &footer, 17.0, x0, fy, content_w, DIM);
        out.push(img);
    }
    Ok(out)
}

/// Save the contact sheet. PDF writes one file; PNG writes one file per page
/// (`name.png`, or `name-1.png`, `name-2.png`, … when there are several).
/// Returns the files written.
pub fn export(
    p: &Project,
    s: &ContactSheetSettings,
    format: SheetFormat,
    path: &Path,
    progress: &(dyn Fn(f32) + Sync),
) -> Result<Vec<PathBuf>, ContactSheetError> {
    let pages = render_pages(p, s, progress)?;
    match format {
        SheetFormat::Pdf => {
            write_pdf(&pages, path)?;
            Ok(vec![path.to_path_buf()])
        }
        SheetFormat::Png => {
            let mut written = vec![];
            for (i, page) in pages.iter().enumerate() {
                let out = if pages.len() == 1 { path.to_path_buf() } else { numbered(path, i + 1) };
                page.save_with_format(&out, image::ImageFormat::Png)?;
                written.push(out);
            }
            Ok(written)
        }
    }
}

fn numbered(path: &Path, n: usize) -> PathBuf {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "contact-sheet".into());
    let ext = path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "png".into());
    path.with_file_name(format!("{stem}-{n}.{ext}"))
}

/// Write pages into a PDF, each page one full-bleed JPEG picture.
pub fn write_pdf(pages: &[RgbaImage], path: &Path) -> Result<(), ContactSheetError> {
    let mut f = BufWriter::new(File::create(path)?);
    f.write_all(&pdf_bytes(pages)?)?;
    f.flush()?;
    Ok(())
}

fn pdf_bytes(pages: &[RgbaImage]) -> Result<Vec<u8>, ContactSheetError> {
    let mut out: Vec<u8> = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets: Vec<usize> = vec![];
    // Object numbers: 1 catalog, 2 page tree, then per page: page, contents, image.
    let page_obj = |i: usize| 3 + i * 3;
    let obj = |out: &mut Vec<u8>, offsets: &mut Vec<usize>, body: &[u8]| {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", offsets.len()).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    };
    obj(&mut out, &mut offsets, b"<< /Type /Catalog /Pages 2 0 R >>");
    let kids: Vec<String> = (0..pages.len()).map(|i| format!("{} 0 R", page_obj(i))).collect();
    obj(
        &mut out,
        &mut offsets,
        format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()).as_bytes(),
    );
    for (i, page) in pages.iter().enumerate() {
        let (w, h) = page.dimensions();
        let (pw, ph) = (w as f32 * 72.0 / DPI, h as f32 * 72.0 / DPI);
        let n = page_obj(i);
        obj(
            &mut out,
            &mut offsets,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pw:.2} {ph:.2}] /Contents {} 0 R /Resources << /XObject << /Im0 {} 0 R >> >> >>",
                n + 1,
                n + 2
            )
            .as_bytes(),
        );
        let draw = format!("q {pw:.2} 0 0 {ph:.2} 0 0 cm /Im0 Do Q");
        obj(
            &mut out,
            &mut offsets,
            format!("<< /Length {} >>\nstream\n{draw}\nendstream", draw.len()).as_bytes(),
        );
        let rgb = image::DynamicImage::ImageRgba8(page.clone()).to_rgb8();
        let mut jpeg = vec![];
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90).encode_image(&rgb)?;
        let mut body = format!(
            "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            jpeg.len()
        )
        .into_bytes();
        body.extend_from_slice(&jpeg);
        body.extend_from_slice(b"\nendstream");
        obj(&mut out, &mut offsets, &body);
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for o in &offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", offsets.len() + 1).as_bytes(),
    );
    Ok(out)
}

fn fmt_time(t: f64) -> String {
    let s = t.max(0.0).round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn rgba(c: [u8; 3]) -> Rgba<u8> {
    Rgba([c[0], c[1], c[2], 255])
}

fn fill(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, c: [u8; 3]) {
    for yy in y..(y + h).min(img.height()) {
        for xx in x..(x + w).min(img.width()) {
            img.put_pixel(xx, yy, rgba(c));
        }
    }
}

fn outline(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, c: [u8; 3]) {
    fill(img, x, y, w, 1, c);
    fill(img, x, y + h - 1, w, 1, c);
    fill(img, x, y, 1, h, c);
    fill(img, x + w - 1, y, 1, h, c);
}

/// Draw `src` scaled to fit inside the box, centred, whole picture visible.
fn draw_fitted(img: &mut RgbaImage, src: &RgbaImage, x: u32, y: u32, w: u32, h: u32) {
    let (sw, sh) = src.dimensions();
    let k = (w as f32 / sw as f32).min(h as f32 / sh as f32);
    let (nw, nh) = (((sw as f32 * k).round() as u32).clamp(1, w), ((sh as f32 * k).round() as u32).clamp(1, h));
    let scaled = if (nw, nh) == (sw, sh) {
        src.clone()
    } else {
        image::imageops::resize(src, nw, nh, image::imageops::FilterType::Triangle)
    };
    let (ox, oy) = (x + (w - nw) / 2, y + (h - nh) / 2);
    for (sx, sy, p) in scaled.enumerate_pixels() {
        let a = p[3] as u32;
        let dst = img.get_pixel_mut(ox + sx, oy + sy);
        for ch in 0..3 {
            dst[ch] = ((p[ch] as u32 * a + dst[ch] as u32 * (255 - a)) / 255) as u8;
        }
    }
}

fn blit(img: &mut RgbaImage, m: &TextMask, x: i64, y: i64, c: [u8; 3]) {
    for my in 0..m.height as i64 {
        for mx in 0..m.width as i64 {
            let (px, py) = (x + mx, y + my);
            if px < 0 || py < 0 || px >= img.width() as i64 || py >= img.height() as i64 {
                continue;
            }
            let a = m.coverage[(my as u32 * m.width + mx as u32) as usize];
            if a <= 0.0 {
                continue;
            }
            let dst = img.get_pixel_mut(px as u32, py as u32);
            for ch in 0..3 {
                dst[ch] = (c[ch] as f32 * a + dst[ch] as f32 * (1.0 - a)).round() as u8;
            }
        }
    }
}

/// Rasterise `s`, shortening it with "…" until it fits in `max_w` pixels.
fn fit_text(font: &FontArc, s: &str, px: f32, max_w: u32) -> std::sync::Arc<TextMask> {
    let m = text::rasterize(s, font, px, TextAlign::Left);
    if m.width <= max_w {
        return m;
    }
    let chars: Vec<char> = s.chars().collect();
    // Keep the end of the name (often the number and extension) and the start.
    let (mut lo, mut hi) = (1usize, chars.len());
    let mut best = text::rasterize("…", font, px, TextAlign::Left);
    while lo < hi {
        let keep = (lo + hi) / 2;
        let head = keep * 2 / 3;
        let tail = keep - head;
        let short: String =
            chars[..head].iter().chain(std::iter::once(&'…')).chain(chars[chars.len() - tail..].iter()).collect();
        let m = text::rasterize(&short, font, px, TextAlign::Left);
        if m.width <= max_w {
            best = m;
            lo = keep + 1;
        } else {
            hi = keep;
        }
    }
    best
}

#[allow(clippy::too_many_arguments)]
fn draw_text(img: &mut RgbaImage, font: &FontArc, s: &str, px: f32, x: u32, y: u32, max_w: u32, c: [u8; 3]) {
    let m = fit_text(font, s, px, max_w + (px * 0.3) as u32);
    // The mask has a little padding; pull it back so text lines up with the grid.
    let pad = (px * 0.15).ceil() as i64;
    blit(img, &m, x as i64 - pad, y as i64 - pad, c);
}

#[allow(clippy::too_many_arguments)]
fn draw_text_centered(img: &mut RgbaImage, font: &FontArc, s: &str, px: f32, x: u32, y: u32, w: u32, c: [u8; 3]) {
    let m = fit_text(font, s, px, w);
    let pad = (px * 0.15).ceil() as i64;
    blit(img, &m, x as i64 + (w as i64 - m.width as i64) / 2, y as i64 - pad, c);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Clip;

    fn project_with(n: usize, dir: &Path) -> Project {
        let mut p = Project::default();
        for i in 0..n {
            let path = dir.join(format!("slide {i}.png"));
            let img = RgbaImage::from_pixel(64, 48, Rgba([(i * 20) as u8, 120, 200, 255]));
            img.save(&path).unwrap();
            p.clips.push(Clip::new(path, MediaKind::Image, 4.0));
        }
        p
    }

    #[test]
    fn empty_timeline_is_an_error() {
        let r = render_pages(&Project::default(), &ContactSheetSettings::default(), &|_| {});
        assert!(matches!(r, Err(ContactSheetError::Empty)));
    }

    #[test]
    fn pages_split_and_pdf_is_well_formed() {
        let dir = std::env::temp_dir().join(format!("ssm-sheet-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = project_with(30, &dir);
        let s = ContactSheetSettings::default();
        let pages = render_pages(&p, &s, &|_| {}).unwrap();
        assert_eq!(pages.len(), page_count(&p, &s));
        assert!(pages.len() >= 2, "30 slides at 4 per row should need more than one Letter page");
        assert_eq!(pages[0].dimensions(), (1275, 1650));
        let pdf = pdf_bytes(&pages).unwrap();
        assert!(pdf.starts_with(b"%PDF-1.4"));
        assert!(pdf.ends_with(b"%%EOF\n"));
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains(&format!("/Count {}", pages.len())));

        let out = dir.join("sheet.png");
        let files = export(&p, &s, SheetFormat::Png, &out, &|_| {}).unwrap();
        assert_eq!(files.len(), pages.len());
        assert!(files.iter().all(|f| f.exists()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
