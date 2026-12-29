// 画像の Preview の画面: 1 枚の画像を、縦横比を保って表示域いっぱいに出す（小さい画像は伸ばす）。
// 伸ばし方は画像を見て決める（`neo::resample`。ドット絵はくっきり、写真はなめらかに）。
// 画面の倍率（150% など）で FLTK にもう一度伸ばされてぼけないよう、実際の画素の数で作って等倍で描く。

use super::{mapthumb, theme::{color_main, color_text}};
use crate::neo::{document, imagefile, imgdecode, resample};
use fltk::{
    app, draw,
    enums::{Align, Color, ColorDepth, Event, Font, FrameType},
    group::Group,
    image::RgbImage,
    prelude::*,
};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// 作った時の条件（表示域の大きさ・画面の倍率・背景の色）。変わったら作り直す。
type Key = (i32, i32, u32, (u8, u8, u8));

#[derive(Default)]
struct State {
    /// 読んだファイルと、その時の更新時刻・大きさ（書き換わったら読み直す）。
    from: Option<(PathBuf, Option<document::Stamp>)>,
    /// 元の大きさの画像と、くっきり伸ばすか。読めなければ None。
    image: Option<(mapthumb::Pixels, bool)>,
    shown: Option<(Key, RgbImage)>,
}

#[derive(Clone)]
pub struct ImageView {
    pub group: Group,
    st: Rc<RefCell<State>>,
}

fn rgb((r, g, b): (u8, u8, u8)) -> Color {
    Color::from_rgb(r, g, b)
}

/// 画像のファイルを、元の大きさのまま読む。
fn load(path: &Path, max: u64) -> Option<mapthumb::Pixels> {
    let bytes = document::read_capped(path, max).ok()?;
    if imagefile::sniff(&bytes).is_some() {
        return mapthumb::decode_full(&bytes);
    }
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    imgdecode::decode(&bytes, &ext).map(|r| mapthumb::Pixels { w: r.w, h: r.h, rgba: r.data })
}

impl ImageView {
    pub fn new() -> ImageView {
        let mut group = Group::default();
        group.set_frame(FrameType::FlatBox);
        group.end();
        group.hide();
        let v = ImageView { group, st: Rc::default() };
        let v2 = v.clone();
        v.group.clone().draw(move |g| v2.draw_all(g));
        // フォーカスを受けて、← → などのキーはウィンドウに任せる
        v.group.clone().handle(|g, ev| match ev {
            Event::Push => {
                let _ = g.take_focus();
                true
            }
            Event::Focus | Event::Unfocus => true,
            _ => false,
        });
        v
    }

    pub fn visible(&self) -> bool {
        self.group.visible()
    }

    /// 隠して、画像のメモリを手放す。
    pub fn hide(&self) {
        self.group.clone().hide();
        *self.st.borrow_mut() = State::default();
    }

    /// 表示して `path` の画像を読む（同じ中身を出していれば、読み直さない）。`max` は読むファイルの大きさの上限。
    pub fn open(&self, path: &Path, max: u64) {
        let from = Some((path.to_path_buf(), document::stamp(path)));
        if self.st.borrow().from != from {
            *self.st.borrow_mut() = State::default(); // 前の画像と同時に持たない
            let image = load(path, max).map(|p| {
                let sharp = resample::is_pixel_art(&p.rgba, p.w, p.h);
                (p, sharp)
            });
            *self.st.borrow_mut() = State { from, image, shown: None };
        }
        let mut g = self.group.clone();
        g.show();
        let _ = g.take_focus();
        g.redraw();
    }

    fn draw_all(&self, g: &mut Group) {
        let (x, y, w, h) = (g.x(), g.y(), g.w(), g.h());
        let bg = color_main();
        draw::draw_rect_fill(x, y, w, h, rgb(bg));
        let mut st = self.st.borrow_mut();
        let State { image, shown, .. } = &mut *st;
        let Some((img, sharp)) = image else {
            draw::set_draw_color(rgb(color_text()));
            draw::set_font(Font::Helvetica, 14);
            let msg = crate::lang::tr("画像を読めませんでした（壊れている、または対応していない形式です）。", "Could not read the image (it is broken, or the format is not supported).");
            draw::draw_text2(msg, x + 10, y + 10, w - 20, 24, Align::Left);
            return;
        };
        let scale = g.window().map_or(1.0, |win| app::screen_scale(win.screen_num())).max(0.1);
        let key = (w, h, scale.to_bits(), bg);
        if shown.as_ref().map(|s| s.0) != Some(key) {
            let px = |v: i32| (v as f32 * scale).floor().max(0.0) as usize;
            let (pw, ph) = resample::fit(img.w, img.h, px(w), px(h));
            let data = resample::render(&img.rgba, img.w, img.h, pw, ph, *sharp, bg);
            *shown = RgbImage::new(&data, pw as i32, ph as i32, ColorDepth::Rgb8).ok().map(|mut i| {
                let unit = |v: usize| ((v as f32 / scale).round() as i32).max(1);
                i.scale(unit(pw), unit(ph), false, true);
                (key, i)
            });
        }
        if let Some((_, i)) = shown {
            let (iw, ih) = (i.w(), i.h());
            i.draw(x + (w - iw) / 2, y + (h - ih) / 2, iw, ih);
        }
    }
}
