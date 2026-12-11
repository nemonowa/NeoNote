// 画像の Preview 用の部品（GUI なし）。画像の読み込みと描画は FLTK（HelpView）に任せ、
// ここでは「どのファイルが画像か」「md の画像パスをどう探すか」「表示サイズをどう縮めるか」だけを決める。
use std::path::{Path, PathBuf};

/// FLTK が標準で読める形式のうち、文字として編集しない（バイナリの）ものだけ。svg はテキストなので入れない。
const EXTS: &[&str] = &["png", "jpg", "jpeg", "gif", "bmp"];
/// これより大きい画像ファイルは、md の中でも読み込まない（メモ帳が固まらないように）。
pub const MAX_BYTES: u64 = 32 * 1024 * 1024;

pub fn is_image_path(p: &Path) -> bool {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).is_some_and(|e| EXTS.contains(&e.as_str()))
}

/// 先頭のバイト列から画像の種類（拡張子）を判定する。URL から落としたファイルが本当に画像かの確認に使う。
pub fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("gif")
    } else if b.starts_with(b"BM") && b.len() > 14 {
        Some("bmp")
    } else {
        None
    }
}

/// 先頭のバイト列（ヘッダー）だけから、画像の幅と高さを読む（全体をデコードしない）。
/// PNG・GIF・BMP・JPEG。JPEG は SOF の印までを見るので、先頭の数百 KB を渡す。
pub fn dimensions(b: &[u8]) -> Option<(u32, u32)> {
    let be16 = |i: usize| b.get(i..i + 2).map(|x| u16::from_be_bytes([x[0], x[1]]) as u32);
    let be32 = |i: usize| b.get(i..i + 4).map(|x| u32::from_be_bytes([x[0], x[1], x[2], x[3]]));
    let le16 = |i: usize| b.get(i..i + 2).map(|x| u16::from_le_bytes([x[0], x[1]]) as u32);
    let le32 = |i: usize| b.get(i..i + 4).map(|x| i32::from_le_bytes([x[0], x[1], x[2], x[3]]));
    let ok = |w: u32, h: u32| (w > 0 && h > 0).then_some((w, h));
    match sniff(b)? {
        "png" if b.get(12..16) == Some(&b"IHDR"[..]) => ok(be32(16)?, be32(20)?),
        "png" => None,
        "gif" => ok(le16(6)?, le16(8)?),
        "bmp" => {
            // BITMAPCOREHEADER（12 バイト）は 16 ビット、それ以外は 32 ビット（高さは負なら上から下）
            if le32(14)? == 12 {
                ok(le16(18)?, le16(20)?)
            } else {
                ok(le32(18)?.unsigned_abs(), le32(22)?.unsigned_abs())
            }
        }
        _ => {
            // JPEG: 印（FF xx）と長さを辿り、SOF0〜SOF15（DHT・JPG・DAC を除く）で高さと幅を読む
            let mut i = 2;
            while i + 4 <= b.len() {
                if b[i] != 0xFF {
                    return None;
                }
                let m = b[i + 1];
                if m == 0xFF {
                    i += 1; // 埋め草
                    continue;
                }
                if (0xD0..=0xD9).contains(&m) || m == 0x01 {
                    i += 2; // 長さを持たない印
                    continue;
                }
                let len = be16(i + 2)? as usize;
                if (0xC0..=0xCF).contains(&m) && !matches!(m, 0xC4 | 0xC8 | 0xCC) {
                    return ok(be16(i + 7)?, be16(i + 5)?);
                }
                if len < 2 {
                    return None;
                }
                i += 2 + len;
            }
            None
        }
    }
}

/// 幅が `max_w` を超えるときだけ、縦横比を保って縮める。
pub fn fit(w: i32, h: i32, max_w: i32) -> (i32, i32) {
    if w <= 0 || h <= 0 || max_w <= 0 || w <= max_w {
        return (w, h);
    }
    (max_w, ((h as i64 * max_w as i64) / w as i64).max(1) as i32)
}

/// `%20` などを戻す（md の画像パスは空白を `%20` と書くことがある）。不正な並びはそのまま残す。
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = ((b[i + 1] as char).to_digit(16), (b[i + 2] as char).to_digit(16)) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// md の画像の参照先を、実在するローカルの画像ファイルに解決する。URL（`://`・`//` で始まる・`data:`）は None。
/// 相対パスは `base`（md のあるフォルダ）を基準にする。
pub fn resolve_local(base: Option<&Path>, dest: &str) -> Option<PathBuf> {
    let d = dest.trim();
    if d.is_empty() || d.contains("://") || d.starts_with("//") || d.to_ascii_lowercase().starts_with("data:") {
        return None;
    }
    let d = percent_decode(d);
    let p = Path::new(&d);
    let full = if p.is_absolute() { p.to_path_buf() } else { base?.join(p) };
    let meta = std::fs::metadata(&full).ok()?;
    (meta.is_file() && meta.len() <= MAX_BYTES && is_image_path(&full)).then_some(full)
}

/// HelpView に渡す `<img>`。`size` は画像の (幅, 高さ)、`max_w` は表示できる最大幅。
pub fn img_tag(path: &Path, size: Option<(i32, i32)>, max_w: i32) -> String {
    let src = path.to_string_lossy().replace('"', "%22");
    match size {
        Some((w, h)) => {
            let (w, h) = fit(w, h, max_w);
            format!("<img src=\"{src}\" width=\"{w}\" height=\"{h}\">")
        }
        None => format!("<img src=\"{src}\">"),
    }
}

/// 画像 1 枚だけのページ（画像ファイルの Preview と、URL から開いた画像のウィンドウ）。
/// 画像を読めなかった（`size` が None）ときは、その旨の 1 行にする。
pub fn page_html(path: &Path, size: Option<(i32, i32)>, max_w: i32, bg: &str, fg: &str) -> String {
    let body = match size {
        Some(_) => format!("<p>{}</p>", img_tag(path, size, max_w)),
        None => crate::lang::tr("<p>画像を読めませんでした（壊れている、または対応していない形式です）。</p>", "<p>Could not read the image (it is broken, or the format is not supported).</p>").to_string(),
    };
    format!("<html><body bgcolor=\"{bg}\" text=\"{fg}\">{body}</body></html>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimensions_come_from_the_header() {
        let png = crate::neo::imgdecode::to_png(&[0u8; 3 * 2 * 4], 3, 2);
        assert_eq!(dimensions(&png), Some((3, 2)));
        assert_eq!(dimensions(b"GIF89a\x05\x00\x07\x00rest"), Some((5, 7)));
        let mut bmp = b"BM".to_vec();
        bmp.resize(14, 0);
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&9i32.to_le_bytes());
        bmp.extend_from_slice(&(-4i32).to_le_bytes());
        assert_eq!(dimensions(&bmp), Some((9, 4)));
        // JPEG: SOI、APP0（長さ 4）、SOF0（高さ 6・幅 8）
        let jpg = [0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0, 0xFF, 0xC0, 0, 11, 8, 0, 6, 0, 8, 1, 1, 0x11, 0];
        assert_eq!(dimensions(&jpg), Some((8, 6)));
        assert_eq!(dimensions(&jpg[..10]), None);
        assert_eq!(dimensions(b"not an image"), None);
    }

    #[test]
    fn image_paths_follow_the_extension() {
        assert!(is_image_path(Path::new("a/B.PNG")));
        assert!(is_image_path(Path::new("x.jpeg")));
        assert!(!is_image_path(Path::new("x.svg")));
        assert!(!is_image_path(Path::new("x.txt")));
        assert!(!is_image_path(Path::new("noext")));
    }

    #[test]
    fn sniff_recognizes_magic_numbers() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\nrest"), Some("png"));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0, 0]), Some("jpg"));
        assert_eq!(sniff(b"GIF89a...."), Some("gif"));
        assert_eq!(sniff(b"BM0123456789012345"), Some("bmp"));
        assert_eq!(sniff(b"<html>not an image</html>"), None);
        assert_eq!(sniff(b""), None);
    }

    #[test]
    fn fit_only_shrinks_wide_images() {
        assert_eq!(fit(200, 100, 400), (200, 100));
        assert_eq!(fit(800, 400, 400), (400, 200));
        assert_eq!(fit(1000, 1, 10), (10, 1));
        assert_eq!(fit(0, 0, 10), (0, 0));
    }

    #[test]
    fn percent_decoding_keeps_bad_sequences() {
        assert_eq!(percent_decode("my%20pic.png"), "my pic.png");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("a%zzb"), "a%zzb");
        assert_eq!(percent_decode("%E3%81%82.png"), "あ.png");
        assert_eq!(percent_decode("%2"), "%2");
    }

    #[test]
    fn resolve_local_skips_urls_and_missing_files() {
        let dir = std::env::temp_dir().join(format!("neonote_img_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("my pic.png"), b"x").unwrap();
        std::fs::write(dir.join("note.txt"), b"x").unwrap();
        assert_eq!(resolve_local(Some(&dir), "my%20pic.png"), Some(dir.join("my pic.png")));
        assert_eq!(resolve_local(Some(&dir), "./my pic.png"), Some(dir.join("./my pic.png")));
        assert_eq!(resolve_local(Some(&dir), "note.txt"), None); // 画像ではない
        assert_eq!(resolve_local(Some(&dir), "missing.png"), None);
        assert_eq!(resolve_local(Some(&dir), "http://example.com/a.png"), None);
        assert_eq!(resolve_local(Some(&dir), "//example.com/a.png"), None);
        assert_eq!(resolve_local(Some(&dir), "data:image/png;base64,AAAA"), None);
        assert_eq!(resolve_local(None, "my pic.png"), None); // 基準が無い相対パス
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn page_html_shows_the_image_or_a_message() {
        let ok = page_html(Path::new("/a.png"), Some((10, 10)), 400, "#000", "#fff");
        assert!(ok.contains("<img src=\"/a.png\"") && ok.contains("bgcolor=\"#000\""));
        assert!(page_html(Path::new("/a.png"), None, 400, "#000", "#fff").contains("読めませんでした"));
    }

    #[test]
    fn img_tag_scales_and_quotes() {
        let t = img_tag(Path::new("/a/b\"c.png"), Some((800, 400)), 400);
        assert_eq!(t, "<img src=\"/a/b%22c.png\" width=\"400\" height=\"200\">");
        assert_eq!(img_tag(Path::new("/a.png"), None, 400), "<img src=\"/a.png\">");
    }
}
