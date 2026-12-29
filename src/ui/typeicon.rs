// 関連付けたファイルのアイコンを作って、フォルダへ書く。文字の形を描くのに FLTK を使うので、画面のスレッドで呼ぶ。
use super::mapthumb;
use crate::neo::typeicon::{self, Labels, Mask, Papers};
use fltk::{
    draw,
    enums::{Color, Font},
    prelude::*,
    surface::ImageSurface,
};
use std::path::{Path, PathBuf};

/// 文字の無い絵の名前（拡張子に使えない字で始めて、`<拡張子>.ico` と重ならないようにする）。
pub const PLAIN: &str = "_plain.ico";

/// 文字を大きく描いて、余白を除いた濃さの絵にする。
fn text_mask(text: &str) -> Mask {
    const SIZE: i32 = 240;
    draw::set_font(Font::HelveticaBold, SIZE);
    let (w, h) = (draw::width(text).ceil() as i32 + SIZE, SIZE * 2);
    let sf = ImageSurface::new(w, h, false);
    ImageSurface::push_current(&sf);
    draw::draw_rect_fill(0, 0, w, h, Color::Black);
    draw::set_draw_color(Color::White);
    draw::set_font(Font::HelveticaBold, SIZE);
    draw::draw_text(text, SIZE / 2, SIZE * 3 / 2);
    let img = sf.image();
    ImageSurface::pop_current();
    let empty = Mask { w: 0, h: 0, data: Vec::new() };
    let Some(img) = img else { return empty };
    let (w, h, depth) = (img.data_w().max(0) as usize, img.data_h().max(0) as usize, img.depth() as usize);
    let data = img.to_rgb_data();
    if depth == 0 || data.len() < w * h * depth {
        return empty;
    }
    let at = |x: usize, y: usize| data[(y * w + x) * depth];
    let inked = |x: usize, y: usize| at(x, y) > 40;
    let ys: Vec<usize> = (0..h).filter(|&y| (0..w).any(|x| inked(x, y))).collect();
    let xs: Vec<usize> = (0..w).filter(|&x| (0..h).any(|y| inked(x, y))).collect();
    let (Some(&x0), Some(&x1), Some(&y0), Some(&y1)) = (xs.first(), xs.last(), ys.first(), ys.last()) else { return empty };
    let cut = (y0..=y1).flat_map(|y| (x0..=x1).map(move |x| (x, y))).map(|(x, y)| at(x, y)).collect();
    Mask { w: x1 - x0 + 1, h: y1 - y0 + 1, data: cut }
}

/// 拡張子の文字を、アイコンの大きさごとの 3 通りで描く。
fn labels(ext: &str) -> Labels {
    let upper = ext.to_uppercase();
    let initial: String = upper.chars().take(1).collect();
    Labels { full: text_mask(&upper), short: text_mask(&typeicon::short_label(ext)), initial: text_mask(&initial) }
}

/// `exts` のアイコンと文字の無い絵を `dir` に書く。絵が新しくなった時に古い物が残らないよう、毎回作り直す。
pub fn write_all(dir: &Path, exts: &[String]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let todo: Vec<Option<&String>> = std::iter::once(None).chain(exts.iter().map(Some)).collect();
    let paper = |b: &[u8]| mapthumb::decode_full(b).filter(|p| p.w == typeicon::SIDE && p.h == typeicon::SIDE).map(|p| p.rgba).ok_or(std::io::ErrorKind::InvalidData);
    let papers = Papers {
        label: paper(include_bytes!("../../assets/filetypes/label.png"))?,
        small: paper(include_bytes!("../../assets/filetypes/small.png"))?,
        plain: paper(include_bytes!("../../assets/filetypes/plain.png"))?,
    };
    let shrink = |art: &[u8], n: usize| mapthumb::downscale(art, typeicon::SIDE, typeicon::SIDE, n).rgba;
    // 文字の形は画面のスレッドで先に描き、組み立てと圧縮は手分けする
    let jobs: Vec<_> = todo.into_iter().map(|e| (e, e.map(|e| labels(e)))).collect();
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        let run = || -> std::io::Result<()> {
            while let Some((ext, text)) = jobs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                let color = typeicon::color_of(ext.map_or("", |e| e));
                let b = typeicon::ico(&papers, text.as_ref(), color, &shrink);
                crate::neo::document::write_atomic(&file_of(dir, ext.map(|s| s.as_str())), &b)?;
            }
            Ok(())
        };
        let all: Vec<_> = (0..workers).map(|_| s.spawn(run)).collect();
        all.into_iter().try_for_each(|t| t.join().unwrap_or_else(|_| Err(std::io::ErrorKind::Other.into())))
    })
}

/// アイコンのファイルの場所（None は文字の無い絵）。
pub fn file_of(dir: &Path, ext: Option<&str>) -> PathBuf {
    dir.join(ext.map_or(PLAIN.to_string(), |e| format!("{e}.ico")))
}
