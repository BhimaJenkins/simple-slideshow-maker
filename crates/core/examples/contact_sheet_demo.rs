//! Make a contact sheet from files on the command line, without the UI.
//!
//! cargo run --release -p slideshow-core --example contact_sheet_demo -- out.pdf a.jpg b.png clip.mp4
//! (use a `.png` output name for PNG pages)

use slideshow_core::contact_sheet::{export, ContactSheetSettings, SheetFormat};
use slideshow_core::*;
use std::path::PathBuf;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = PathBuf::from(args.first().expect("usage: contact_sheet_demo OUT FILES..."));
    let mut p = Project::default();
    for f in &args[1..] {
        let path = PathBuf::from(f);
        match media::kind_of(&path) {
            Some(kind @ (MediaKind::Image | MediaKind::Video)) => {
                let len = media::probe_duration(&path).filter(|_| kind == MediaKind::Video);
                p.clips.push(Clip::new(path, kind, len.unwrap_or(4.0)));
            }
            _ => eprintln!("skipping {f}"),
        }
    }
    let format = if out.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) { SheetFormat::Png } else { SheetFormat::Pdf };
    let s = ContactSheetSettings { title: "My trip".into(), ..Default::default() };
    match export(&p, &s, format, &out, &|_| {}) {
        Ok(files) => files.iter().for_each(|f| println!("wrote {}", f.display())),
        Err(e) => eprintln!("error: {e}"),
    }
}
