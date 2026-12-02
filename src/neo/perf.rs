// 計測用（通常の `cargo test` では動かさない）。CI の計測ジョブと、手元で数値を取るときに使う。
//
//   cargo test --release perf_ -- --ignored --nocapture --test-threads=1
//
// 結果は標準出力へ `PERF key=value ...` の 1 行で出す。
use super::replace;
use fltk::text::TextBuffer;
use std::time::Instant;

/// 現在のプロセスのメモリ（Linux のみ。それ以外は 0）。`VmRSS` は今の常駐、`VmHWM` は最大。KiB。
fn mem_kib(key: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with(key)).and_then(|l| l.split_whitespace().nth(1).and_then(|v| v.parse().ok())))
        .unwrap_or(0)
}

/// 英数字・日本語・改行が混ざった、およそ `mb` MiB の文書。
fn sample(mb: usize) -> String {
    let unit = "The quick Brown fox jumps over the lazy dog. あいうえお Hello World, hello rust.\n";
    unit.repeat(mb * 1024 * 1024 / unit.len())
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e3
}

#[test]
#[ignore]
fn perf_search() {
    for mb in [8, 50] {
        let text = sample(mb);
        for needle in ["hello", "zzzq"] {
            let t = Instant::now();
            let hits = replace::find_all_smart(&text, needle);
            println!("PERF search mb={mb} needle={needle} hits={} ms={:.1}", hits.len(), ms(t));
        }
        let t = Instant::now();
        let out = replace::replace_all(&text, "hello", "HELLO").map(|(s, n)| (s.len(), n));
        println!("PERF replace_all mb={mb} replaced={:?} ms={:.1}", out.map(|o| o.1), ms(t));
    }
}

/// FLTK の TextBuffer に大きな文書を載せたときの時間とメモリ。項目 5（大きなファイルの閲覧モード）が要るかの判断材料。
#[test]
#[ignore]
fn perf_text_buffer() {
    // macOS の FLTK は、メインスレッドの外で使うと止める（テストは別スレッドで動く。CI で SIGABRT になった）
    if cfg!(target_os = "macos") {
        println!("skip perf_text_buffer on macOS (FLTK needs the main thread)");
        return;
    }
    for mb in [8, 50, 200] {
        let text = sample(mb);
        let before = mem_kib("VmRSS:");
        let mut buf = TextBuffer::default();
        let t = Instant::now();
        buf.set_text(&text);
        let set_ms = ms(t);
        let after = mem_kib("VmRSS:");
        let t = Instant::now();
        let back = buf.text();
        let text_ms = ms(t);
        let t = Instant::now();
        let lines = buf.count_lines(0, buf.length());
        let lines_ms = ms(t);
        println!(
            "PERF text_buffer mb={mb} set_text_ms={set_ms:.1} text_ms={text_ms:.1} count_lines_ms={lines_ms:.1} lines={lines} buffer_extra_mib={} peak_mib={}",
            after.saturating_sub(before) / 1024,
            mem_kib("VmHWM:") / 1024
        );
        assert_eq!(back.len(), text.len());
    }
}

/// フォルダの走査（`archive::list_dir`）とツリーマップの木づくり（`treemap::build`）の時間。
/// 一時フォルダに 1000 フォルダ × 40 ファイル（4 万件）を作って測る。
#[test]
#[ignore]
fn perf_scan() {
    use crate::neo::archive::{list_dir, Entry};
    let root = std::env::temp_dir().join(format!("neonote_perf_scan_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for d in 0..1000 {
        let dir = root.join(format!("d{d:04}"));
        std::fs::create_dir_all(&dir).unwrap();
        for f in 0..40 {
            std::fs::write(dir.join(format!("file{f:03}.dat")), [0u8; 10]).unwrap();
        }
    }
    for round in 0..3 {
        let t = Instant::now();
        let ents = list_dir(&root).unwrap();
        let scan_ms = ms(t);
        let t = Instant::now();
        let tree = crate::ui::treemap::build(&ents);
        println!("PERF scan round={round} entries={} list_dir_ms={scan_ms:.1} treemap_build_ms={:.1} size={}", ents.len(), ms(t), tree.size);
    }
    let _ = std::fs::remove_dir_all(&root);
    // 1 つのフォルダに 4 万ファイル（子の探し方が 2 乗になりやすい形）と、深い入れ子
    let mut wide: Vec<Entry> = (0..40_000).map(|i| Entry { path: format!("big/f{i:06}.bin"), is_dir: false, size: 1 + i as u64 % 97, packed: None }).collect();
    wide.extend((0..2_000).map(|i| Entry { path: format!("dirs/sub{i:05}/x.txt"), is_dir: false, size: 5, packed: None }));
    let t = Instant::now();
    let tree = crate::ui::treemap::build(&wide);
    println!("PERF treemap_build_wide entries={} ms={:.1} size={}", wide.len(), ms(t), tree.size);
}

/// 面積図の「見る側」（`mapview::layout_view`）の時間。20 万ファイル（200 フォルダ × 1000）を、倍率 1・10・100 で並べる。
/// 並べ方（`treemap::layout`）との比較つき。四角の数は、倍率を上げると画面の中だけに絞られて減る。
#[test]
#[ignore]
fn perf_map_view() {
    use crate::neo::archive::Entry;
    use crate::ui::mapview::{layout_view, Camera, Opts};
    use crate::ui::treemap::{layout, Rect};
    let mut seed = 1u64;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        seed >> 33
    };
    let mut ents: Vec<Entry> = Vec::new();
    for d in 0..200 {
        for i in 0..1000 {
            let e = 1 + next() % 17;
            ents.push(Entry { path: format!("dir{d}/sub{}/file{i}.txt", i % 10), is_dir: false, size: 1 + next() % (1u64 << e), packed: None });
        }
    }
    let t = Instant::now();
    let tree = crate::ui::treemap::build(&ents);
    println!("PERF map_view entries={} build_ms={:.1}", ents.len(), ms(t));
    let frame = Rect { x: 0.0, y: 0.0, w: 1000.0, h: 700.0 };
    let t = Instant::now();
    let old = layout(&tree, frame, 2.0, 3.0);
    println!("PERF map_view layout_ms={:.1} cells={}", ms(t), old.len());
    let opts = Opts::default();
    for zoom in [1.0, 10.0, 100.0, 1000.0] {
        let mut cam = Camera::FIT;
        cam.zoom_at(300.0, 200.0, zoom);
        cam.clamp(frame);
        let t = Instant::now();
        let cells = layout_view(&tree, frame, &cam, &opts);
        println!("PERF map_view zoom={zoom} layout_view_ms={:.1} cells={}", ms(t), cells.len());
    }
}

/// 100 万項目の一覧から、一覧の木（`archive::build_tree`）と面積図の木（`treemap::build`）を作る時間。
#[test]
#[ignore]
fn perf_million_entries() {
    use crate::neo::archive::{build_tree, summary_of, Entry};
    let mut ents: Vec<Entry> = (0..500_000).map(|i| Entry { path: format!("flat/f{i:07}.bin"), is_dir: false, size: 1 + i as u64 % 97, packed: None }).collect();
    ents.extend((0..500_000).map(|i| Entry { path: format!("deep/d{}/e{}/f{i}.txt", i % 1000, i % 37), is_dir: false, size: 3, packed: None }));
    let t = Instant::now();
    let root = build_tree(&ents);
    let s = summary_of(&root, &ents, false);
    println!("PERF million archive_build_tree_ms={:.1} {s}", ms(t));
    let t = Instant::now();
    let tree = crate::ui::treemap::build(&ents);
    println!("PERF million treemap_build_ms={:.1} size={}", ms(t), tree.size);
}

/// ドライブ全体の規模（200 万項目・深さのある木）で、一覧・一覧の木・面積図の木の時間とメモリ。
#[test]
#[ignore]
fn perf_drive_scale() {
    use crate::neo::archive::{build_tree, Entry};
    let base = mem_kib("VmRSS:");
    let mut ents: Vec<Entry> = Vec::with_capacity(2_000_000);
    for i in 0..2_000_000u64 {
        ents.push(Entry { path: format!("Windows/WinSxS/amd64_component_{}_31bf3856ad364e35/sub{}/file_{i}.dll", i / 50, i % 7), is_dir: false, size: 1 + i % 4093, packed: None });
    }
    ents.sort_unstable_by(|a, b| a.path.cmp(&b.path)); // 走査（list_dir）の結果と同じく、パス順
    let after_list = mem_kib("VmRSS:");
    let t = Instant::now();
    let a = build_tree(&ents);
    let at = ms(t);
    let after_a = mem_kib("VmRSS:");
    let t = Instant::now();
    let m = crate::ui::treemap::build(&ents);
    let mt = ms(t);
    let after_m = mem_kib("VmRSS:");
    println!("PERF drive entries={} list_mb={} archive_tree_ms={at:.0} archive_tree_mb={} treemap_ms={mt:.0} treemap_mb={} peak_mb={}", ents.len(), (after_list - base) / 1024, (after_a - after_list) / 1024, (after_m - after_a) / 1024, mem_kib("VmHWM:") / 1024);
    let t = Instant::now();
    let before = mem_kib("VmRSS:");
    let list = crate::neo::archive::List::from_vec(ents.clone());
    println!("PERF drive compact_list_ms={:.0} compact_list_mb={} (heap {} MB)", ms(t), (mem_kib("VmRSS:").saturating_sub(before)) / 1024, list.heap_bytes() >> 20);
    let t = Instant::now();
    let mut bytes = Vec::new();
    list.write_to(&mut bytes).unwrap();
    let wms = ms(t);
    let t = Instant::now();
    let back = crate::neo::archive::List::read_from(&mut bytes.as_slice()).unwrap();
    println!("PERF drive cache_bytes_mb={} write_ms={wms:.0} read_and_check_ms={:.0}", bytes.len() >> 20, ms(t));
    assert_eq!(back.len(), list.len());
    drop((bytes, back));
    let r0 = mem_kib("VmRSS:");
    let t = Instant::now();
    let a2 = build_tree(&list);
    println!("PERF drive archive_tree_from_list_ms={:.0} mb={}", ms(t), mem_kib("VmRSS:").saturating_sub(r0) / 1024);
    let r0 = mem_kib("VmRSS:");
    let t = Instant::now();
    let m2 = crate::ui::treemap::from_archive(&a2);
    println!("PERF drive treemap_from_tree_ms={:.0} mb={}", ms(t), mem_kib("VmRSS:").saturating_sub(r0) / 1024);
    assert_eq!((a2.size, m2.size), (a.size, m.size));
    let t = Instant::now();
    let (_, hits) = crate::neo::archive::filter_tree(&a, "file_12345", &Default::default());
    println!("PERF drive filter_ms={:.0} hits={}", ms(t), hits.len());
    assert!(a.size > 0 && m.size > 0);
}

/// NTFS のイメージ（`NEONOTE_NTFS_IMG`）を MFT から一覧にする時間。
#[test]
#[ignore]
fn perf_ntfs_mft() {
    let Ok(p) = std::env::var("NEONOTE_NTFS_IMG") else { return };
    let mut f = std::fs::File::open(&p).unwrap();
    let n = std::sync::atomic::AtomicUsize::new(0);
    let t = Instant::now();
    let v = crate::neo::ntfs::list_volume(&mut f, 0, &n).unwrap();
    println!("PERF ntfs_mft entries={} records={} ms={:.1}", v.len(), n.load(std::sync::atomic::Ordering::Relaxed), ms(t));
}

/// MFT から読んだ一覧が、マウントしたフォルダの走査（`NEONOTE_NTFS_MOUNT`）と同じか。
#[test]
#[ignore]
fn ntfs_mft_matches_mount() {
    let (Ok(img), Ok(mnt)) = (std::env::var("NEONOTE_NTFS_IMG"), std::env::var("NEONOTE_NTFS_MOUNT")) else { return };
    let mut f = std::fs::File::open(&img).unwrap();
    let a = crate::neo::ntfs::list_volume(&mut f, 0, &Default::default()).unwrap();
    let t = Instant::now();
    let b = crate::neo::archive::list_dir(std::path::Path::new(&mnt)).unwrap();
    println!("PERF list_dir_on_fuse ms={:.1} entries={}", ms(t), b.len());
    let strip = |v: Vec<crate::neo::archive::Entry>| v.into_iter().map(|e| (e.path, e.size)).collect::<Vec<_>>();
    assert_eq!(strip(a), strip(b));
}

/// 名前が繰り返すドライブ（node_modules・.git・ビルドの出力のように、同じ名前のファイルが何千ものフォルダに並ぶ）の木のメモリ。
#[test]
#[ignore]
fn perf_repeated_names() {
    use crate::neo::archive::{build_tree, Entry, List};
    let names = ["index.js", "package.json", "README.md", "LICENSE", "desktop.ini", "Thumbs.db", "main.rs", "mod.rs", "lib.rs", "Cargo.toml"];
    let mut ents: Vec<Entry> = Vec::with_capacity(2_000_000);
    for d in 0..200_000u64 {
        for (k, n) in names.iter().enumerate() {
            ents.push(Entry { path: format!("proj{}/node_modules/pkg{d}/{n}", d / 1000), is_dir: false, size: 100 + k as u64, packed: None });
        }
    }
    ents.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let list = List::from_vec(ents);
    let r0 = mem_kib("VmRSS:");
    let t = Instant::now();
    let a = build_tree(&list);
    let m = crate::ui::treemap::from_archive(&a);
    println!("PERF repeated entries={} trees_ms={:.0} trees_mb={} list_mb={}", list.len(), ms(t), mem_kib("VmRSS:").saturating_sub(r0) / 1024, list.heap_bytes() >> 20);
    assert_eq!(a.size, m.size);
}

/// 木が確保しているバイト数（ノードの配列 + 名前）。名前は `shared` なら同じ実体を 1 度だけ、そうでなければノードごとに数える（以前の String の形）。
fn tree_bytes(a: &crate::neo::archive::Node, m: &crate::ui::treemap::Node, shared: bool) -> usize {
    use std::collections::HashSet;
    let name_cost = |len: usize| (len + 16).div_ceil(16) * 16; // Arc / String の中身（確保は 16 バイト単位）
    let mut seen: HashSet<*const u8> = HashSet::new();
    let mut total = 0usize;
    let mut stack = vec![a];
    while let Some(n) = stack.pop() {
        total += n.children.capacity() * std::mem::size_of::<crate::neo::archive::Node>();
        if !shared || seen.insert(n.name.as_ptr()) {
            total += name_cost(n.name.len());
        }
        stack.extend(n.children.iter());
    }
    let mut stack = vec![m];
    while let Some(n) = stack.pop() {
        total += n.children.capacity() * std::mem::size_of::<crate::ui::treemap::Node>();
        if !shared || seen.insert(n.name.as_ptr()) {
            total += name_cost(n.name.len());
        }
        stack.extend(n.children.iter());
    }
    total
}

/// 名前を分け合う前と後の、2 つの木のメモリ（ドライブ規模・名前が繰り返す形）。
#[test]
#[ignore]
fn perf_tree_memory() {
    use crate::neo::archive::{build_tree, Entry, List};
    let names = ["index.js", "package.json", "README.md", "LICENSE", "desktop.ini", "Thumbs.db", "main.rs", "mod.rs", "lib.rs", "Cargo.toml"];
    let mut rep: Vec<Entry> = Vec::new();
    for d in 0..200_000u64 {
        for (k, n) in names.iter().enumerate() {
            rep.push(Entry { path: format!("proj{}/node_modules/pkg{d}/{n}", d / 1000), is_dir: false, size: 100 + k as u64, packed: None });
        }
    }
    let uniq: Vec<Entry> = (0..2_000_000u64).map(|i| Entry { path: format!("Windows/WinSxS/amd64_component_{}_31bf3856ad364e35/sub{}/file_{i}.dll", i / 50, i % 7), is_dir: false, size: 1 + i % 4093, packed: None }).collect();
    for (label, mut v) in [("repeated", rep), ("unique", uniq)] {
        v.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        let list = List::from_vec(v);
        let a = build_tree(&list);
        let m = crate::ui::treemap::from_archive(&a);
        let (old, new) = (tree_bytes(&a, &m, false), tree_bytes(&a, &m, true));
        println!("PERF tree_memory {label} entries={} before_mb={} after_mb={}", list.len(), old >> 20, new >> 20);
    }
}
