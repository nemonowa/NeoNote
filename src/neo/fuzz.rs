// 壊れた入力で落ちないことの確かめ（テストだけ）。ファイルの中身を読む処理（tar・gz・zip・mca・NBT・音声・画像・
// 表・文書・PDF・inflate・CAB・SQLite・ISO・NTFS・ext・PE・アイコン・サムネイル・ショートカット・フォント）と、文字を読む処理
// （JSON・SNBT・CSV・Markdown・数式・変換）へ、乱数と「先頭の印だけ正しい乱数」と「正しいデータを 1〜8 バイト壊した物」を渡し、
// panic（範囲外・桁あふれ・巨大な確保）が起きないことを見る。結果（Ok / Err）は問わない。
#![cfg(test)]

use super::*;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 11
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

/// 正しいデータの 1〜8 か所を壊した写し。
fn mutate(r: &mut Rng, base: &[u8]) -> Vec<u8> {
    let mut v = base.to_vec();
    if v.is_empty() {
        return v;
    }
    for _ in 0..1 + r.next() % 8 {
        let i = (r.next() as usize) % v.len();
        v[i] = match r.next() % 4 {
            0 => 0xFF,
            1 => 0,
            _ => r.next() as u8,
        };
    }
    if r.next().is_multiple_of(4) {
        let cut = (r.next() as usize) % v.len();
        v.truncate(cut); // 途中で切れたファイル
    }
    v
}

/// 入力の組を作る: 乱数、印 + 乱数、正しいデータを壊した物。
fn inputs(seed: u64, magics: &[&[u8]], valid: &[Vec<u8>], n: usize) -> Vec<Vec<u8>> {
    let mut r = Rng(seed);
    let mut out = Vec::new();
    for k in 0..n {
        let len = (r.next() % 4096) as usize;
        let mut v = r.bytes(len);
        if !magics.is_empty() && k % 3 == 1 {
            let m = magics[k % magics.len()];
            let mut w = m.to_vec();
            w.extend_from_slice(&v);
            v = w;
        }
        if !valid.is_empty() && k % 3 == 2 {
            v = mutate(&mut r, &valid[k % valid.len()]);
        }
        out.push(v);
    }
    out
}

/// `f` を全部の入力で呼び、panic した入力の番号を返す。
fn run(name: &str, data: &[Vec<u8>], f: impl Fn(&[u8]) + std::panic::RefUnwindSafe) -> Vec<String> {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut bad = Vec::new();
    for (i, d) in data.iter().enumerate() {
        if std::panic::catch_unwind(|| f(d)).is_err() {
            bad.push(format!("{name}#{i} (len {})", d.len()));
        }
    }
    std::panic::set_hook(prev);
    bad
}

/// 無圧縮（stored）の zip を作る。壊す元の「正しいデータ」に使う。
fn zip_stored(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let off = out.len() as u32;
        let crc = deflate::crc32(data);
        let head = |sig: u32, v: &mut Vec<u8>| {
            v.extend_from_slice(&sig.to_le_bytes());
        };
        head(0x0403_4b50, &mut out);
        for x in [20u16, 0, 0, 0, 0] {
            out.extend_from_slice(&x.to_le_bytes());
        }
        for x in [crc, data.len() as u32, data.len() as u32] {
            out.extend_from_slice(&x.to_le_bytes());
        }
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        head(0x0201_4b50, &mut central);
        for x in [20u16, 20, 0, 0, 0, 0] {
            central.extend_from_slice(&x.to_le_bytes());
        }
        for x in [crc, data.len() as u32, data.len() as u32] {
            central.extend_from_slice(&x.to_le_bytes());
        }
        for x in [name.len() as u16, 0, 0, 0, 0] {
            central.extend_from_slice(&x.to_le_bytes());
        }
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&off.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_off = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    for x in [0u16, 0, files.len() as u16, files.len() as u16] {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// 1 つのファイルを入れた ustar 形式の tar を作る。
fn tar_one(name: &str, data: &[u8]) -> Vec<u8> {
    let mut h = vec![0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[100..108].copy_from_slice(b"0000644\0");
    h[108..116].copy_from_slice(b"0000000\0");
    h[116..124].copy_from_slice(b"0000000\0");
    h[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
    h[136..148].copy_from_slice(b"00000000000\0");
    h[148..156].copy_from_slice(b"        ");
    h[156] = b'0';
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    let sum: u32 = h.iter().map(|&b| b as u32).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    let mut out = h;
    out.extend_from_slice(data);
    out.resize(out.len().div_ceil(512) * 512 + 1024, 0);
    out
}

/// 文字の入力の組: 乱数の文字、正しい文字を壊した物。
fn text_inputs(seed: u64, valid: &[&str], n: usize) -> Vec<String> {
    let valid: Vec<Vec<u8>> = valid.iter().map(|v| v.as_bytes().to_vec()).collect();
    inputs(seed, &[], &valid, n).into_iter().map(|b| String::from_utf8_lossy(&b).into_owned()).collect()
}

/// 文字の入力ごとに `f` を呼び、panic した入力の番号を返す。
fn run_text(name: &str, data: &[String], f: impl Fn(&str) + std::panic::RefUnwindSafe) -> Vec<String> {
    let bytes: Vec<Vec<u8>> = data.iter().map(|s| s.as_bytes().to_vec()).collect();
    run(name, &bytes, |b| f(std::str::from_utf8(b).unwrap_or("")))
}

#[test]
fn parsers_do_not_panic_on_broken_input() {
    let text = b"hello world, hello neonote\n".repeat(20);
    let gz = deflate::gzip(&text);
    let zl = deflate::zlib(&text);
    let zip = zip_stored(&[("a.txt", &text), ("dir/b.txt", b"second")]);
    let tar = tar_one("a.txt", &text);
    let tgz = deflate::gzip(&tar);
    let png = imgdecode::to_png(&[255u8, 0, 0, 255].repeat(16), 4, 4);
    let docx = zip_stored(&[("word/document.xml", b"<w:document><w:body><w:p><w:r><w:t>hi</w:t></w:r></w:p></w:body></w:document>")]);
    let xlsx = zip_stored(&[
        ("xl/workbook.xml", b"<workbook><sheets><sheet name=\"S\" r:id=\"rId1\"/></sheets></workbook>"),
        ("xl/_rels/workbook.xml.rels", b"<Relationships><Relationship Id=\"rId1\" Target=\"worksheets/sheet1.xml\"/></Relationships>"),
        ("xl/worksheets/sheet1.xml", b"<worksheet><sheetData><row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><is><t>x</t></is></c></row></sheetData></worksheet>"),
    ]);
    let pdf = b"%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n3 0 obj<</Type/Page/Parent 2 0 R/Contents 4 0 R>>endobj\n4 0 obj<</Length 21>>stream\nBT (hello) Tj ET\nendstream endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n".to_vec();
    // 壊す元が本当に読めるデータか（読めないと「正しいデータを壊した物」の意味がない）
    assert_eq!(archive::list_zip(&zip).map(|l| l.len()).ok(), Some(2));
    assert_eq!(archive::read_entry(&zip, "dir/b.txt", 100).ok().as_deref(), Some(&b"second"[..]));
    assert_eq!(tarlist::list_tar(&tar).map(|l| l.len()).ok(), Some(1));
    assert!(imgmeta::read(&png).is_ok());
    assert!(doctext::read(&docx, doctext::Format::Docx).is_ok_and(|t| format!("{t:?}").contains("hi")));
    let mut bad = Vec::new();
    let n = 600;

    bad.extend(run("inflate", &inputs(1, &[], &[deflate::deflate(&text)], n), |b| {
        let _ = inflate::inflate(b, 1 << 20);
    }));
    bad.extend(run("gunzip", &inputs(2, &[b"\x1f\x8b\x08"], std::slice::from_ref(&gz), n), |b| {
        let _ = deflate::gunzip(b, 1 << 20);
    }));
    bad.extend(run("unzlib", &inputs(3, &[b"\x78\x9c"], std::slice::from_ref(&zl), n), |b| {
        let _ = deflate::unzlib(b, 1 << 20);
    }));
    bad.extend(run("tar", &inputs(4, &[], std::slice::from_ref(&tar), n), |b| {
        let _ = tarlist::list_tar(b);
    }));
    bad.extend(run("tar.gz", &inputs(5, &[b"\x1f\x8b\x08"], &[gz.clone(), tgz], n), |b| {
        let _ = tarlist::list_gz(b, "x");
    }));
    bad.extend(run("zip", &inputs(6, &[b"PK\x03\x04", b"PK\x05\x06"], std::slice::from_ref(&zip), n), |b| {
        let _ = archive::list_zip(b);
        let _ = archive::read_entry(b, "a.txt", 1 << 20);
        let _ = archive::each_zip_file(b, 1 << 20, |_, _| true);
    }));
    bad.extend(run("mca", &inputs(7, &[], &[], n / 3), |b| {
        // 区画の表（8 KiB）を持つ大きさにして、表の中身を乱数にする
        let mut v = b.to_vec();
        v.resize(8192 + b.len(), 0);
        if let Ok(list) = region::list(&v) {
            for e in list.iter().take(8) {
                let _ = region::read_chunk(&v, e);
            }
        }
    }));
    bad.extend(run("nbt", &inputs(8, &[b"\x0a\x00\x00", b"\x1f\x8b\x08"], std::slice::from_ref(&gz), n), |b| {
        let _ = nbt::open(b);
        let _ = nbt::read(b);
    }));
    bad.extend(run("audio", &inputs(9, &[b"ID3\x03\x00", b"ID3\x04\x00", b"fLaC", b"RIFF\x00\x00\x00\x00WAVE"], &[], n), |b| {
        let _ = audiometa::info(b);
        let _ = audiometa::read(b);
        let _ = audiometa::write(b, "title=x");
    }));
    bad.extend(run("image", &inputs(10, &[b"\x89PNG\r\n\x1a\n", b"\xff\xd8\xff", b"RIFF\0\0\0\0WEBPVP8 ", b"II*\0", b"MM\0*", b"DDS ", b"8BPS"], std::slice::from_ref(&png), n), |b| {
        let _ = imgmeta::read(b);
        let _ = imgmeta::write(b, "comment=x");
        let _ = imagefile::sniff(b);
        for ext in ["webp", "tif", "tga", "dds", "psd"] {
            let _ = imgdecode::decode(b, ext);
        }
    }));
    bad.extend(run("office", &inputs(12, &[b"PK\x03\x04"], &[docx, xlsx], n / 3), |b| {
        let _ = book::read(b, false);
        let _ = book::read(b, true);
        for f in [doctext::Format::Docx, doctext::Format::Odt, doctext::Format::Pptx, doctext::Format::Odp, doctext::Format::Epub] {
            let _ = doctext::read(b, f);
        }
    }));
    bad.extend(run("pdf", &inputs(11, &[b"%PDF-1.4\n"], std::slice::from_ref(&pdf), n / 3), |b| {
        let _ = pdftext::extract(b);
    }));
    // UDF: 実物のイメージの、記述子のある所（先頭 300 セクター）を壊す。大きいので数を減らす
    for (seed, name) in [(14, "102"), (15, "250")] {
        let img = udffs::tests::fixture(name);
        let mut r = Rng(seed);
        let mut data = Vec::new();
        for _ in 0..n / 6 {
            let mut v = img.clone();
            for _ in 0..1 + r.next() % 8 {
                let i = (r.next() as usize) % (300 * 2048).min(v.len());
                v[i] = r.next() as u8;
            }
            if r.next().is_multiple_of(5) {
                v.truncate((r.next() as usize) % v.len());
            }
            data.push(v);
        }
        bad.extend(run(&format!("udf{name}"), &data, |b| {
            let _ = udffs::list(std::io::Cursor::new(b));
            let _ = udffs::read_path(std::io::Cursor::new(b), "資料/data.bin", 1 << 20);
        }));
    }
    assert!(bad.is_empty(), "panicked on: {}", bad.join(", "));
}

/// 上のテストで見ていない読み込み（CAB・SQLite・ISO・NTFS・ext・PE・アイコン・サムネイル・ショートカット・フォント）と、
/// 文字を読む処理（JSON・SNBT・CSV・Markdown・数式・変換）。
#[test]
fn more_parsers_do_not_panic_on_broken_input() {
    let n = 300;
    let mut bad = Vec::new();
    let cab = deflate::gunzip(include_bytes!("testdata/sample.cab.gz"), 1 << 20).unwrap();
    let sqlite = deflate::gunzip(include_bytes!("testdata/sample.sqlite.gz"), 1 << 20).unwrap();
    let iso = udffs::tests::fixture("bridge");
    assert!(cabfile::list_bytes(&cab).is_ok() && sqlite::list_bytes(&sqlite).is_ok() && isofs::list_bytes(&iso).is_ok());
    bad.extend(run("cab", &inputs(20, &[b"MSCF\0\0\0\0"], std::slice::from_ref(&cab), n), |b| {
        let _ = cabfile::list_bytes(b);
    }));
    bad.extend(run("sqlite", &inputs(21, &[b"SQLite format 3\0"], std::slice::from_ref(&sqlite), n), |b| {
        let _ = sqlite::list_bytes(b);
    }));
    bad.extend(run("iso", &inputs(22, &[], std::slice::from_ref(&iso), n / 6), |b| {
        let _ = isofs::list_bytes(b);
    }));
    bad.extend(run("pe", &inputs(23, &[b"MZ"], &[], n), |b| {
        let _ = pefile::list_bytes(b);
    }));
    bad.extend(run("icon", &inputs(24, &[b"\0\0\x01\0\x01\0", b"icns"], &[], n), |b| {
        let _ = iconfile::list_bytes(b);
        let _ = iconfile::largest_image(b);
    }));
    bad.extend(run("thumbcache", &inputs(25, &[b"CMMM"], &[], n), |b| {
        let _ = thumbcache::list_bytes(b);
    }));
    bad.extend(run("lnk", &inputs(26, &[b"L\0\0\0\x01\x14\x02\0"], &[], n), |b| {
        let _ = lnkfile::parse(b);
    }));
    bad.extend(run("font", &inputs(27, &[b"\0\x01\0\0", b"OTTO", b"ttcf"], &[], n), |b| {
        let _ = fontfile::info(b);
    }));
    bad.extend(run("ext", &inputs(28, &[], &[], n), |b| {
        let mut v = b.to_vec();
        v.resize(4096 + b.len(), 0);
        v[1080] = 0x53; // ext のしるし（0xEF53）を置いて、中を乱数のまま読ませる
        v[1081] = 0xEF;
        let mut c = std::io::Cursor::new(v);
        let _ = extfs::probe(&mut c, 0);
        let _ = extfs::partitions(&mut c);
    }));
    // NTFS: 実物のイメージ（24 MiB）は大きいので数を減らし、半分は先頭のブートセクターを壊す
    {
        let img = deflate::gunzip(include_bytes!("testdata/ntfs_small.img.gz"), 64 << 20).unwrap();
        let mut r = Rng(29);
        let mut data = Vec::new();
        for k in 0..8 {
            let mut v = img.clone();
            for _ in 0..1 + r.next() % 8 {
                let i = if k % 2 == 0 { (r.next() as usize) % 512 } else { (r.next() as usize) % v.len() };
                v[i] = r.next() as u8;
            }
            data.push(v);
        }
        bad.extend(run("ntfs", &data, |b| {
            let p = std::sync::atomic::AtomicUsize::new(0);
            let _ = ntfs::list_volume(&mut std::io::Cursor::new(b), 0, &p);
        }));
    }
    // 文字を読む処理
    bad.extend(run_text("json", &text_inputs(30, &[r#"{"a": [1, 2.5e3, "x\u00e9", true, null], "b": {"c": -0}}"#], n), |t| {
        let _ = json::format(t);
        let _ = json::line_col(t, t.len() / 2);
    }));
    bad.extend(run_text("snbt", &text_inputs(31, &[r#"{a: 1b, b: [I; 1, 2], c: "x", d: [{e: 1.5f}], f: [L; 3L]}"#], n), |t| {
        let _ = nbt::from_snbt(t);
    }));
    bad.extend(run_text("csv", &text_inputs(32, &["a,b,\"c,\"\"d\"\"\"\n1,2,3\n"], n), |t| {
        let _ = sheet::parse(t, ',', 1000);
        let _ = sheet::delimiter_for(None, t);
    }));
    let c = markdown::Colors { bg: "#000", fg: "#fff", link: "#0f0", sub: "#111", subtext: "#888", border: "#444" };
    let size = |_: &std::path::Path| Some((10, 10));
    bad.extend(run_text("markdown", &text_inputs(33, &["# h\n> | a | b |\n> |---|---|\n> > q\n\n- [ ] x\n```\ncode\n```\n$x^2$ ![i](a.png)\n"], n), |t| {
        let _ = markdown::to_html(t, &c, &markdown::Images { base: None, max_w: 100, size_of: &size });
    }));
    bad.extend(run_text("texmath", &text_inputs(34, &[r"\frac{a}{b} + \sqrt[3]{x_1^{2}} \alpha \left( \sum_{i=0}^n \right)"], n), |t| {
        let _ = texmath::to_text(t);
    }));
    bad.extend(run_text("textconv", &text_inputs(35, &[r"\u00e9\U0001F600 %E3%81%82 aGVsbG8= hsv(10, 50%, 50%)"], n), |t| {
        let _ = textconv::unicode_unescape(t);
        let _ = textconv::url_decode(t);
        let _ = textconv::base64_bytes(t);
        let _ = textconv::parse_hsv(t);
        let _ = mapart::parse_tiles(t);
        let _ = region::parse_listing_line(t);
        let _ = archive::parse_edit_text(t, &[]);
    }));
    assert!(bad.is_empty(), "panicked on: {}", bad.join(", "));
}
