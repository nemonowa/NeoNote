// 関連付けたファイルのアイコンを組み立てる（GUI なし）。暗い下地の紙に、種類ごとの色の枠と拡張子の文字を重ねて .ico にする。
// 紙の絵（`assets/filetypes/*.png`）は、赤 = 紙の形、緑 = 枠、青 = 印（鳥居）の濃さ。文字の形は `ui/typeicon.rs` が描いて渡す。

/// 組み立てる大きさ。どの出力の大きさでも割り切れるので、縮めてもにじみ方がそろう。
pub const SIDE: usize = 768;
/// 紙の下地の色と、印・文字の色。
const GROUND: (u8, u8, u8) = (33, 37, 43);
const INK: (u8, u8, u8) = (240, 240, 240);
/// .ico に入れる大きさ。
const SIZES: [usize; 6] = [256, 64, 48, 32, 24, 16];

/// 濃さだけの絵（1 画素 1 バイト）。
pub struct Mask {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
}

/// 紙の上での、文字の置き方。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// 印の下に、拡張子を全部。
    Full,
    /// 印の下に、短くした拡張子。
    Short,
    /// 印は無しで、短くした拡張子を大きく。
    Small,
    /// 印は無しで、頭文字だけ。
    Initial,
}

/// その大きさでの置き方。
pub fn layout_for(size: usize) -> Layout {
    match size {
        64.. => Layout::Full,
        33..64 => Layout::Short,
        25..33 => Layout::Small,
        _ => Layout::Initial,
    }
}

impl Layout {
    /// 文字を収める幅・高さと、縦の真ん中（`SIDE` に対する割合）。
    fn text_box(self) -> (f64, f64, f64) {
        match self {
            Layout::Small => (0.72, 0.42, 0.56),
            Layout::Initial => (0.66, 0.62, 0.54),
            _ => (0.62, 0.17, 0.80),
        }
    }
}

/// 小さいアイコンに出す文字（4 文字まで）。
pub fn short_label(ext: &str) -> String {
    match ext {
        "mcfunction" => "MCF".into(),
        "mcmeta" => "META".into(),
        "markdown" => "MD".into(),
        _ => ext.chars().take(4).collect::<String>().to_uppercase(),
    }
}

/// 種類の仲間ごとの枠の色。暗い下地の上で見分けられる明るさにする。知らない種類はオレンジ。
pub fn color_of(ext: &str) -> (u8, u8, u8) {
    match ext {
        "txt" | "log" | "ttf" | "otf" | "ttc" | "otc" => (158, 170, 186),
        "md" | "markdown" | "pdf" | "docx" | "odt" | "pptx" | "odp" | "epub" => (62, 144, 255),
        "json" | "mcmeta" => (255, 190, 40),
        "csv" | "tsv" | "xlsx" | "xlsm" | "ods" | "db" | "sqlite" => (30, 200, 170),
        "xml" | "yml" | "yaml" | "toml" | "ini" | "cfg" | "conf" | "properties" => (170, 120, 255),
        "html" | "htm" | "css" | "js" | "ts" => (255, 96, 150),
        "py" | "java" | "rs" | "go" | "c" | "h" | "cpp" | "sql" | "sh" => (120, 140, 255),
        "mcfunction" => (90, 205, 80),
        "nbt" | "dat" | "mca" => (255, 82, 72),
        "schem" | "schematic" | "litematic" => (50, 200, 240),
        "zip" | "jar" | "tar" | "gz" | "tgz" | "iso" | "img" | "cab" => (200, 145, 90),
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "tga" | "dds" | "psd" => (230, 110, 230),
        "mp3" | "flac" | "wav" | "ogg" | "m4a" | "aac" | "wma" | "opus" | "musicxml" => (185, 210, 50),
        "mp4" | "m4v" | "mov" | "wmv" | "avi" | "mkv" | "webm" => (255, 130, 110),
        _ => (255, 112, 10),
    }
}

/// 下地・枠・文字の順に重ねる。`paper` は RGBA（`SIDE` 四方）。文字は枠に収まるよう、縦横比を保って伸び縮みさせる。
fn compose(paper: &[u8], text: Option<(&Mask, Layout)>, color: (u8, u8, u8)) -> Vec<u8> {
    let mut white: Vec<f32> = paper.chunks_exact(4).map(|p| p[2] as f32 / 255.0).collect();
    if let Some((m, layout)) = text.filter(|(m, _)| m.w > 0 && m.h > 0) {
        let (bw, bh, cy) = layout.text_box();
        let side = SIDE as f64;
        let (w, h) = super::resample::fit(m.w, m.h, (bw * side) as usize, (bh * side) as usize);
        let gray: Vec<u8> = m.data.iter().flat_map(|&v| [v, v, v, 255]).collect();
        let small = super::resample::render(&gray, m.w, m.h, w, h, false, (0, 0, 0));
        let (x0, y0) = ((SIDE - w) / 2, (cy * side) as usize - h / 2);
        for (i, p) in small.chunks_exact(3).enumerate() {
            let at = (y0 + i / w) * SIDE + x0 + i % w;
            if let Some(v) = white.get_mut(at) {
                *v = v.max(p[0] as f32 / 255.0);
            }
        }
    }
    let mix = |a: f32, b: u8, k: f32| a + (b as f32 - a) * k;
    paper
        .chunks_exact(4)
        .zip(&white)
        .flat_map(|(p, &ink)| {
            let frame = p[1] as f32 / 255.0;
            let c = |ground: u8, line: u8, top: u8| mix(mix(ground as f32, line, frame), top, ink).round() as u8;
            [c(GROUND.0, color.0, INK.0), c(GROUND.1, color.1, INK.1), c(GROUND.2, color.2, INK.2), p[0]]
        })
        .collect()
}

/// 紙の絵 3 枚（RGBA、`SIDE` 四方）。
pub struct Papers {
    pub label: Vec<u8>,
    pub small: Vec<u8>,
    pub plain: Vec<u8>,
}

/// 拡張子の文字の形。
pub struct Labels {
    pub full: Mask,
    pub short: Mask,
    pub initial: Mask,
}

/// .ico を作る。None なら文字の無い絵。
pub fn ico(papers: &Papers, text: Option<&Labels>, color: (u8, u8, u8), shrink: &dyn Fn(&[u8], usize) -> Vec<u8>) -> Vec<u8> {
    let mut made: Vec<(Option<Layout>, Vec<u8>)> = Vec::new(); // 同じ置き方の絵は、1 度だけ組み立てる
    let mut images = Vec::new();
    for size in SIZES {
        let layout = text.map(|_| layout_for(size));
        if !made.iter().any(|(l, _)| *l == layout) {
            let art = match (text, layout) {
                (Some(t), Some(Layout::Full)) => compose(&papers.label, Some((&t.full, Layout::Full)), color),
                (Some(t), Some(Layout::Short)) => compose(&papers.label, Some((&t.short, Layout::Short)), color),
                (Some(t), Some(Layout::Small)) => compose(&papers.small, Some((&t.short, Layout::Small)), color),
                (Some(t), Some(Layout::Initial)) => compose(&papers.small, Some((&t.initial, Layout::Initial)), color),
                _ => compose(&papers.plain, None, color),
            };
            made.push((layout, art));
        }
        let Some((_, art)) = made.iter().find(|(l, _)| *l == layout) else { continue };
        images.push((size, super::imgdecode::to_png(&shrink(art, size), size, size)));
    }
    let mut out = vec![0, 0, 1, 0];
    out.extend((images.len() as u16).to_le_bytes());
    let mut at = 6 + 16 * images.len();
    for (size, png) in &images {
        let s = (size % 256) as u8; // 256 は 0 と書く決まり
        out.extend([s, s, 0, 0, 1, 0, 32, 0]);
        out.extend((png.len() as u32).to_le_bytes());
        out.extend((at as u32).to_le_bytes());
        at += png.len();
    }
    images.iter().for_each(|(_, png)| out.extend(png));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_short_enough_for_small_icons() {
        assert_eq!(short_label("mcfunction"), "MCF");
        assert_eq!(short_label("properties"), "PROP");
        assert_eq!(short_label("neo"), "NEO");
        assert_eq!(layout_for(256), Layout::Full);
        assert_eq!(layout_for(48), Layout::Short);
        assert_eq!(layout_for(32), Layout::Small);
        assert_eq!(layout_for(24), Layout::Initial);
    }

    #[test]
    fn ground_frame_and_text_have_their_own_colors() {
        let mut paper = [255u8, 0, 0, 255].repeat(SIDE * SIDE);
        paper[..SIDE * 4].chunks_exact_mut(4).for_each(|p| p[1] = 255); // 一番上の行だけ枠
        let text = Mask { w: 4, h: 1, data: vec![255; 4] };
        let art = compose(&paper, Some((&text, Layout::Small)), (10, 200, 30));
        let px = |x: usize, y: usize| (art[(y * SIDE + x) * 4], art[(y * SIDE + x) * 4 + 1], art[(y * SIDE + x) * 4 + 2]);
        let middle = (Layout::Small.text_box().2 * SIDE as f64) as usize;
        assert_eq!(px(SIDE / 2, middle), INK);
        assert_eq!(px(3, middle), GROUND);
        assert_eq!(px(SIDE / 2, 0), (10, 200, 30));
    }

    #[test]
    fn ico_lists_every_size_and_points_at_png_data() {
        let paper = || [255u8, 0, 0, 255].repeat(SIDE * SIDE);
        let papers = Papers { label: paper(), small: paper(), plain: paper() };
        let b = ico(&papers, None, (1, 2, 3), &|_, n| vec![9; n * n * 4]);
        assert_eq!(b[4] as usize, SIZES.len());
        for i in 0..SIZES.len() {
            let d = 6 + 16 * i;
            let n = |o: usize| u32::from_le_bytes(b[d + o..d + o + 4].try_into().unwrap()) as usize;
            assert!(b[n(12)..n(12) + n(8)].starts_with(b"\x89PNG"));
        }
        assert!(super::super::iconfile::largest_image(&b).is_some());
    }
}
