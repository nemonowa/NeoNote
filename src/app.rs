// ウィンドウ・イベントループ・状態。
// 第2段階: 編集・行番号・開く/保存・非同期読込・未保存確認付き終了・ドロップ受付。
// 第4段階: ツールバー・右クリックメニュー・Replace / Search / Search In web / Run In CMD・パスのコピー。
// タブ: 文書ごとの状態は Doc に持ち、Ui は文書の一覧と「いま表示している文書」を持つ。
// 検索バー（常駐）・タブの並べ替え・セッション復元: 設計書の「検索バー」「タブの並べ替え」「セッション復元」の節を参照。
use crate::neo::archive::Listing as _;
use crate::neo::{unsaved, archive, backup, datapack, lineops, linehits, textcomp, extfs, ipc, audiometa, book, nbt, nbtedit::{self, Seg}, region, doctext, htmlview, imgmeta, peek, imagefile, pdftext, markdown, code, config, document::{self, Mode}, dropped, encoding::Encoding, eol::{self, Eol}, goto, hex, term, history::{self, History}, indent, json, mcfunction, mcheader, pathlog, zoom, recent, replace, selection, sheet, viewmode, viewstate};
use crate::ui::{confirm, menu::{self, Action}, nbttree::NbtTree, peekwin, searchbar::{self, FindCmd, SearchBar}, sidepanel::{self, SidePanel}, skin, tabs::{self, TabCmd, TabInfo}, toolbar, treemap};
use crate::{dev, log, platform, ui::theme::{self, *}};
use fltk::{
    app,
    button::Button,
    dialog::{self, FileDialogOptions, FileDialogType, NativeFileChooser},
    enums::{Align, Color, Event, Font, FrameType, Key},
    frame::Frame,
    group::Flex,
    misc::HelpView,
    image::PngImage,
    prelude::*,
    text::{PositionType, StyleTableEntryExt, TextAttr, TextBuffer, TextEditor},
    window::Window,
};
use fltk::prelude::FltkError;
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    thread,
};

/// 同梱のアイコンと README（今は仮のファイル。差し替えるには assets/ の同名ファイルを置き換えてビルドし直す）。
static ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");
static README_TEXT: &str = include_str!("../assets/README.txt");
/// 第三者のライセンス表示（admin/third_party_licenses.py で作る）。「ライセンス」でタブに開く。
static THIRD_PARTY_LICENSES: &str = include_str!("../assets/THIRD_PARTY_LICENSES.txt");
const TITLE: &str = "NeoNote";
const TAG: &str = "NeoNote";
/// これを超える文書では、入力のたびの文字数更新を省く（保存・読込時に更新）。
const LIVE_COUNT_LIMIT: i32 = 8 * 1024 * 1024;
/// 検索欄の入力をまとめる待ち時間（秒）。
const FIND_DELAY_SECS: f64 = 0.1;
/// 続けて変わる設定を書くまで待つ秒数。
const PERSIST_DELAY_SECS: f64 = 0.5;
/// これより大きい文書は折り返さない（折り返しの計算は文書全体に掛かり、100 MB で数秒固まる）。
const WRAP_LIMIT: i32 = 8 * 1024 * 1024;
/// 同梱フォント（NeoFont）を読み込めなかったときの代わりのフォント。
const FALLBACK_FONT: Font = Font::Courier;
/// `App::load_font` が読み込んだフォントを入れる枠の番号（fltk-rs の仕様）。
const LOADED_FONT_SLOT: i32 = 16;
/// Run In CMD を実行前に確認するか。設計上の決定は「確認なし」（Java 版と同じ）。
/// 確認を入れたくなったら true にするだけでよい。
const CONFIRM_RUN_CMD: bool = false;
/// Enable Auto Save が有効なときに、未保存のファイルを自動で上書き保存する間隔（秒）。
const AUTOSAVE_SECS: f64 = 30.0;
/// 未保存の変更の控え（neo/unsaved.rs）を書き直す間隔（秒）。終了時にも書く。変わっていなければ書かない。
const UNSAVED_SECS: f64 = 120.0;
/// 編集してから控えを書くまでの待ち（秒）。
const UNSAVED_SOON_SECS: f64 = 3.0;
/// Undo All / Redo All が 1 回で巻き戻す・やり直す最大の回数（無限ループの安全策）。
const HISTORY_STEP_LIMIT: usize = 100_000;
/// 検索バーの入力欄の文字の大きさ（本文の拡大縮小には合わせない）。
const FIND_TEXT_SIZE: i32 = 14;
/// 行番号欄が隠れているとき、マウスが左端と見なされる幅。
/// 端の欄を出すまでに留まる回数（0.1 秒ごと。ツールチップと同じくらい待つ）。
const EDGE_DWELL: u32 = 5;
const GUTTER_EDGE: i32 = 10;
/// 行番号欄を広げられる最大の幅。
const GUTTER_EXTRA_MAX: i32 = 120;
/// 左右の欄を出す、本文の端からの範囲（本文の幅に対する割合）。
const EDGE_RATIO: f64 = 0.05;

/// これより大きな文書は、横スクロールバーを出すかどうかを測らない（全文を走査するため）。
const HSCROLL_SCAN_LIMIT: i32 = 512 * 1024;

/// 一番幅の広い行の幅（ピクセル）。タブは 8 桁ぶんの空白として数える。
/// 先に一番長い行の長さを調べ、それより十分短い行（長さが 1/4 未満）は測らない。
fn longest_line_px(text: &str, font: Font, size: i32) -> i32 {
    let max_len = text.split('\n').map(str::len).max().unwrap_or(0);
    fltk::draw::set_font(font, size);
    let mut best = 0.0f64;
    for line in text.split('\n') {
        if line.len() * 4 < max_len {
            continue;
        }
        let line = line.strip_suffix('\r').unwrap_or(line);
        let w = if line.contains('\t') { fltk::draw::width(&line.replace('\t', "        ")) } else { fltk::draw::width(line) };
        best = best.max(w);
    }
    best.ceil() as i32
}

/// タイトルに出すパス。実行ファイルのフォルダの中なら、そのフォルダの部分を省く。
fn title_path(path: &Path, exe_dir: Option<&Path>) -> String {
    match exe_dir.and_then(|d| path.strip_prefix(d).ok()) {
        Some(rel) if !rel.as_os_str().is_empty() => rel.display().to_string(),
        _ => path.display().to_string(),
    }
}

pub fn window_title(path: Option<&Path>, pos: Option<(usize, usize)>, chars: usize, encoding: &str, eol: &str, dirty: bool) -> String {
    // カーソルが動くたびに呼ばれるので、実行ファイルの場所は 1 度だけ調べる
    static EXE_DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    let exe_dir = EXE_DIR.get_or_init(|| std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf))).as_deref();
    let file = path.map(|p| title_path(p, exe_dir)).unwrap_or_else(|| crate::lang::tr("未保存のファイル", "Unsaved File").into());
    let mark = if dirty { "*" } else { "" };
    let at = pos.map(|(l, c)| format!(" | Ln {l}, Col {c}")).unwrap_or_default();
    let eol = if eol.is_empty() { String::new() } else { format!(" | EOL: {eol}") };
    let (path_l, chars_l, enc_l) = if crate::lang::is_en() { ("Path", "Chars", "Encoding") } else { ("パス", "文字数", "文字コード") };
    format!(
        "{mark}[{}] {TITLE} - by nemo | {path_l}: {file}{at} | {chars_l}: {chars} | {enc_l}: {encoding}{eol}",
        dev::version()
    )
}

/// 読み込んだ一覧と、読込のスレッドで先に作っておいた 2 つの木（画面のスレッドを止めないため）。
struct ArchiveLoaded {
    entries: std::sync::Arc<archive::List>,
    map: treemap::Node,
    tree: archive::Node,
}

/// 一覧の届き方。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ArchivePhase {
    /// 読み終えた一覧（ふつう）。
    Final,
    /// 前に保存した一覧（すぐ出す。このあと `Refreshed` が来る）。
    Cached,
    /// 保存した一覧を最新にした物（出ている一覧と差し替える）。
    Refreshed,
}

/// 一覧から 2 つの木を作る（読込のスレッドで）。
fn build_loaded(list: std::sync::Arc<archive::List>) -> ArchiveLoaded {
    // 一覧の木を 1 度だけ作り、面積図の木はそこから作る（名前は分け合い、パスを読み直さない）
    let tree = archive::build_tree(&*list);
    let map = treemap::from_archive(&tree);
    ArchiveLoaded { entries: list, map, tree }
}

/// フォルダを開く（読込のスレッドで）。大きなフォルダは保存しておいた一覧をまず出し、そのあと最新にして差し替える。
/// 最新にするのは、変更ジャーナル（Windows・NTFS）が使えれば変わったフォルダだけ、使えなければ全体を読み直して。
fn load_folder(tx: app::Sender<Msg>, id: u64, path: &Path, ctl: &archive::ScanCtl) {
    use crate::neo::scancache;
    let cached = scancache::load(path);
    let journal_before = scancache::journal(path); // 走査の前に控える（走査中の変更は次の回に拾う）
    let send = |r: Result<ArchiveLoaded, String>, phase: ArchivePhase| {
        tx.send(Msg::Archive(id, path.to_path_buf(), r, phase));
        app::awake();
    };
    let mut old = None;
    if let Some(c) = cached {
        let list = std::sync::Arc::new(c.list);
        log::info(TAG, &format!("scan cache: {} ({} entries)", log::file_name(&path.to_string_lossy()), list.len()));
        send(Ok(build_loaded(list.clone())), ArchivePhase::Cached);
        old = Some((list, c.dir_ids, c.journal));
    }
    let t = std::time::Instant::now();
    // 変更ジャーナルで、変わったフォルダだけ読み直せるか
    let delta = old.as_ref().and_then(|(list, ids, j)| {
        let (jid, from) = (*j)?;
        let (changed, at) = scancache::changed_since(path, jid, from)?;
        let dirs = scancache::dirs_for_ids(ids, &changed);
        if dirs.len() > scancache::MAX_CHANGED_DIRS {
            return None;
        }
        log::info(TAG, &format!("scan journal: {} changed folders", dirs.len()));
        Some((scancache::refresh_dirs(path, &**list, ids, &dirs, true), Some((jid, at))))
    });
    let fresh = match delta {
        Some(d) => Ok(d),
        None => archive::scan_path(path, ctl).map(|s| (s, journal_before)),
    };
    let phase = if old.is_some() { ArchivePhase::Refreshed } else { ArchivePhase::Final };
    match fresh {
        Ok((scan, journal)) => {
            log::info(TAG, &format!("scan done in {} ms", t.elapsed().as_millis()));
            let list = std::sync::Arc::new(archive::List::from_vec(scan.entries));
            send(Ok(build_loaded(list.clone())), phase);
            // 次に開く時のために保存する（Arc の中身を渡すので、一覧は写さない）
            let list = std::sync::Arc::try_unwrap(list).unwrap_or_else(|l| archive::List::from_vec(l.to_vec()));
            if let Err(e) = scancache::save(path, &scancache::Cached { list, dir_ids: scan.dir_ids, journal }) {
                log::info(TAG, &format!("scan cache not saved: {e}"));
            }
        }
        Err(e) => send(Err(e), phase),
    }
}

enum Msg {
    /// フォルダの走査の途中経過（文書の id, ここまでの項目数）。
    ScanProgress(u64, usize),
    /// 読込の結果（文書の id, パス, 結果）。読込中にタブが閉じられていたら捨てる。
    Loaded(u64, PathBuf, Result<(document::Loaded, Eol), String>),
    /// 大きな文書の残りを、少しずつ足す（文書の id）。
    AppendTail(u64),
    /// 予約しておいた設定の書き込み（`persist_soon`）。
    Persist,
    /// 新しい版の確認の結果（最新のリリース、または失敗の理由）。
    UpdateChecked(bool, Result<crate::neo::update::Latest, String>),
    /// 新しい版を落として入れ替え終えた（起動し直す exe）か、失敗の理由。
    UpdateReady(Result<PathBuf, String>),
    /// 面積図の四角にマウスが乗った・押された（None は離れた）。true は押した（zip の中の文字も読む）。
    SidePeek(Option<(String, bool)>, bool),
    /// メインの面積図で、最大まで寄ったファイルをダブルクリックした（開く）。
    SideOpen(String),
    /// メインの面積図で四角を押した（ツリーでも選ぶ）。
    MapPick(String),
    /// ツールバーのボタンが選ばれた。
    Do(Action),
    /// タブバーの操作。
    Tab(TabCmd),
    /// 検索バーの操作。
    Find(FindCmd),
    /// ウィンドウの大きさが変わった（タブの幅を合わせ直す）。
    Resized,
    /// Run In CMD の結果（バックグラウンドで実行して戻ってくる）。
    /// コマンドの結果（出したタブ。None は Run から＝新しいタブを作る, コマンド, 実行したフォルダ, 出力）。
    Ran(Option<u64>, String, PathBuf, Result<String, String>),
    /// 設定ファイル（config.txt）をエディタで保存した。内容を読み直して反映する。
    ConfigSaved,
    /// pdf の文字の取り出し結果（文書の id, ページごとの文字）。
    PdfText(u64, Result<Vec<String>, String>),
    /// xlsx / ods のシートの読込結果（文書の id）。
    Book(u64, Result<Vec<book::Sheet>, String>),
    /// docx / odt / pptx / odp / epub の文字の読込結果（文書の id）。
    DocText(u64, Result<doctext::Text, String>),
    /// URL の画像を保存できた（保存先と URL）、または失敗した理由。
    ImageFetched(Result<(PathBuf, String), String>),
    /// フォルダ・zip の本文の検索結果（文書の id, 検索した文字列, 一致したファイルのパス）。
    ArchiveContent(u64, String, Vec<String>),
    /// 一致した行の一覧ができた（元の文書の id, 何回目の頼みか, そのフォルダ・zip, 検索した文字列, 行, 打ち切ったか）。
    LineHits(u64, u64, PathBuf, String, Vec<linehits::Hit>, bool),
    /// 控えから戻した（控えのタブの id, 戻したファイル）。
    BackupRestored(u64, PathBuf),
    /// 開いた後に書き換わっていたファイル（文書の id, 比べた時の控えの状態）。
    ChangedOutside(Vec<(u64, document::Stamp)>),
    /// フォルダ・zip の一覧の読込結果（文書の id, パス, 一覧）。
    Archive(u64, PathBuf, Result<ArchiveLoaded, String>, ArchivePhase),
    /// 音声の情報とタグの読込結果（文書の id）。
    Audio(u64, Result<AudioData, String>),
    /// 右端の縮小表示で行が選ばれた（0 始まり）。
    SideJump(i32),
    /// 右端の欄の `Pin` が押された。
    SidePin,
    /// 面積図の四角の右クリック（一覧の中の相対パス, フォルダか）。
    SideMenu(String, bool),
    SideWidth(i32, bool),
    GutterWidth(i32, bool),
    /// 別のウィンドウ（プロセス）からの依頼（ファイルを開く・タブを受け取るなど）。
    Ipc(ipc::Request),
}

/// 音声の Preview に出す内容（別スレッドでファイルを読んで作る）。
struct AudioData {
    info: Result<audiometa::Info, String>,
    items: Vec<(String, String)>,
}

/// 音声の情報を読むときの、ファイルの大きさの上限（これを超えるファイルは、情報とタグを出さない）。
const AUDIO_INFO_MAX: u64 = 256 * 1024 * 1024;
/// 画像・マップを丸ごと読んで縮める時の上限。
const IMAGE_READ_MAX: u64 = 256 * 1024 * 1024;
/// リージョン（.mca）を丸ごと読む時の上限。
const REGION_READ_MAX: u64 = 1024 * 1024 * 1024;

/// 編集領域からスタイルバッファを外す（fltk-rs には外す関数が無いので、cfltk の関数に NULL を渡す）。
fn detach_styles(ed: &TextEditor) {
    extern "C" {
        fn Fl_Text_Editor_set_highlight_data(w: *mut std::ffi::c_void, sbuff: *mut std::ffi::c_void, color: *mut u32, font: *mut i32, fontsz: *mut i32, attr: *mut u32, bgcolor: *mut u32, sz: i32);
    }
    let (mut c, mut f, mut z, mut a, mut b) = ([0u32], [0i32], [14i32], [0u32], [0u32]);
    unsafe {
        Fl_Text_Editor_set_highlight_data(ed.as_widget_ptr() as _, std::ptr::null_mut(), c.as_mut_ptr(), f.as_mut_ptr(), z.as_mut_ptr(), a.as_mut_ptr(), b.as_mut_ptr(), 1);
    }
}

/// 読み込みが終わったら、カーソルを置く所。
#[derive(Clone, Copy)]
enum AfterLoad {
    /// 行と桁（1 始まり。桁は文字単位）。
    Goto(usize, usize),
    /// 外で書き換わったので読み直した: 元の位置のまま（失敗しても、知らせるだけでダイアログは出さない）。
    Keep(i32),
}

/// 文書ごとの状態。
struct State {
    path: Option<PathBuf>,
    /// 読込中のパス。成功するまで現在のファイル（path）は変えない。
    loading_path: Option<PathBuf>,
    /// フォルダの走査中に、ここまでに見つけた項目の数（タイトルに出す）。
    loading_count: usize,
    /// 保存時に使う文字コード（読込時に判定または指定したもの）。
    encoding: Encoding,
    bom: bool,
    /// HEX モード（text は HEX 表示。保存はバイト列として書く）。
    hex: bool,
    /// HEX モードで上限超過のため先頭だけ読んだ。保存は無効。
    hex_truncated: bool,
    /// 文字コードを自動判定で決めた（手動で選んでいない）。新規の文書も自動。
    auto: bool,
    dirty: bool,
    loading: bool,
    chars: usize,
    /// 開いた（保存した）時点のディスク上の状態。外部で書き換わったか確かめる。
    stamp: Option<document::Stamp>,
    /// 外部変更のため自動保存を見送ったことを、もう知らせた。
    conflict_noted: bool,
    /// 改行コード。開いたとき（と変換したとき）に決める。打鍵のたびには数え直さない。
    eol: Eol,
    /// 画像のメタデータを編集している文書か（値は対象の画像。保存すると画像へ書き戻す）。
    meta_of: Option<PathBuf>,
    /// 保存先の無い文書のタブに出す名前（同梱の README など）。
    title: Option<PathBuf>,
    /// フォルダ・zip の名前の一覧を編集している文書か（値は対象のフォルダ / zip。保存すると名前を変更する）。
    arch_of: Option<PathBuf>,
    /// NBT（level.dat など）を SNBT の文字にして編集している。保存するときは NBT に戻す。
    nbt: Option<nbt::NbtFile>,
    /// リージョンファイル（.mca）のチャンクの一覧（保存しない。行で Enter かダブルクリックでチャンクを開く）。
    region_list: bool,
    /// リージョンのチャンクを編集している（リージョンファイル, チャンクの番号）。保存するとそのチャンクだけ書き換える。
    chunk_of: Option<(PathBuf, usize)>,
    /// 本文を読んでいない（音声・動画・フォントの Preview）。保存・自動保存すると元のファイルを空にするので止める。
    unread: bool,
    /// 保存前の控えを見ているタブの、元のファイル（変えずに保存すると、その中身へ戻す）。
    backup_of: Option<PathBuf>,
    /// 一致した行の一覧のタブの、探したフォルダ・zip（行で Enter かダブルクリックで、その場所を開く）。
    hits_root: Option<PathBuf>,
}

impl Default for State {
    fn default() -> Self {
        State {
            path: None,
            loading_path: None,
            loading_count: 0,
            encoding: Encoding::Utf8,
            bom: false,
            hex: false,
            hex_truncated: false,
            auto: true,
            dirty: false,
            loading: false,
            chars: 0,
            stamp: None,
            conflict_noted: false,
            eol: Eol::platform_default(),
            meta_of: None,
            title: None,
            arch_of: None,
            nbt: None,
            region_list: false,
            chunk_of: None,
            unread: false,
            backup_of: None,
            hits_root: None,
        }
    }
}

/// 1 つのタブが持つ文書。本文のバッファを文書ごとに持つので、「元に戻す」の履歴も文書ごとに残る。
struct Doc {
    id: u64,
    buf: TextBuffer,
    /// 本文が変わった回数（変わっていなければ、数え直しを省く）。
    edits: Cell<u64>,
    /// フォルダの走査の数と中止の合図（走査中にタブを閉じたら止める）。
    scan: RefCell<Option<std::sync::Arc<archive::ScanCtl>>>,
    /// Search のハイライト用スタイルバッファ。最初に Search したとき（以降は切替のとき）に作る。
    sbuf: RefCell<Option<TextBuffer>>,
    st: RefCell<State>,
    /// プログラムによる set_text 中は変更扱いにしない。
    quiet: Cell<bool>,
    /// 表示していないあいだのカーソル位置。
    cursor: Cell<i32>,
    /// md の Preview（整形表示）で見ているか。本文のバッファはそのまま持つ。
    preview: Cell<bool>,
    /// フォルダ・zip の Preview の見せ方（ツリー・面積図・面積図 3D）。
    map_mode: Cell<sidepanel::MapMode>,
    /// 拡張子で決まらない文字の文書を、この形式で Preview する（表示のメニューで選ぶ。タブを閉じるまで覚える）。
    preview_as: Cell<Option<viewmode::Kind>>,
    /// 形式を自動で決める（拡張子、無ければ中身から）。表示のメニューで形式を選ぶと外れる。
    format_auto: Cell<bool>,
    /// 読み直しが終わったら Preview にする（HEX から「Markdown として表示」などを選んだとき。読み込みは裏で進むため）。
    preview_after_load: Cell<bool>,
    /// 読み込みが終わったら、カーソルを置く所。
    after_load: Cell<Option<AfterLoad>>,
    /// 前回の未保存の変更（読み込みが終わったら本文に戻す）。
    pending_restore: RefCell<Option<(String, Option<unsaved::Format>)>>,
    /// 大きな文書の、まだ足していない残り（本文, 次に足す位置）。足し終えるまで loading のまま。
    tail: RefCell<Option<(String, usize)>>,
    /// pdf の Preview 用に取り出した文字（ページごと）。None は未取得か取得中。
    pdf_text: RefCell<Option<Vec<String>>>,
    /// pdf の文字の取り出しに失敗した理由（あれば Preview に出す）。
    pdf_error: RefCell<Option<String>>,
    /// 文字を取り出している最中か。
    pdf_busy: Cell<bool>,
    /// xlsx / ods の Preview 用に読んだシート（None は未取得か取得中）。
    book: RefCell<Option<Result<Vec<book::Sheet>, String>>>,
    book_busy: Cell<bool>,
    /// docx / odt / pptx / odp / epub の Preview 用に読んだ文字（None は未取得か取得中）。
    doc_text: RefCell<Option<Result<doctext::Text, String>>>,
    doc_busy: Cell<bool>,
    /// Run の結果のタブ（ターミナルのように 1 行ずつ実行できる）なら、そのフォルダと実行中か。ふつうの文書は None。
    term: RefCell<Option<(PathBuf, bool)>>,
    /// 新しい版の知らせのタブなら、そのリリース（押せる「更新する／更新しない」を持つ）。ふつうの文書は None。
    update: RefCell<Option<crate::neo::update::Latest>>,
    /// フォルダ・zip を開いている文書の一覧（Preview に出す。None はふつうの文書）。
    /// 一覧（詰めた形。複製せずに読込のスレッド・検索のスレッドと分け合う）。
    archive: RefCell<Option<std::sync::Arc<archive::List>>>,
    /// 面積図の木（一覧から 1 度だけ作り、右パネルとメインの面積図で共有する）。鍵は一覧の番号（`List::id`）。
    map_tree: RefCell<Option<(u64, Rc<treemap::Node>)>>,
    /// 一覧の木（Preview の開閉できる木）。鍵は `map_tree` と同じ。
    arch_tree: RefCell<Option<(u64, Rc<archive::Node>)>>,
    /// 名前の一覧を編集している文書が、編集前の並びとして持つ一覧。
    arch_old: RefCell<Vec<archive::Entry>>,
    /// 音声の Preview 用の情報とタグ（None は未取得か取得中）。
    audio: RefCell<Option<Result<AudioData, String>>>,
    audio_busy: Cell<bool>,
    /// NBT の Preview の木で開いていた項目（Text と行き来しても開いたままにする）。
    tree_open: RefCell<Option<std::collections::HashSet<Vec<Seg>>>>,
}

impl Doc {
    /// 空で、保存先もなく、何も入力されていない新規タブ（開くときに再利用してよい）。
    fn is_pristine(&self) -> bool {
        let st = self.st.borrow();
        st.path.is_none() && st.loading_path.is_none() && !st.loading && !st.dirty && !st.hex && self.buf.length() == 0
    }

    /// 何も開いていないときの説明のタブで、書き換えられていない。
    fn is_welcome(&self) -> bool {
        let st = self.st.borrow();
        st.path.is_none() && !st.dirty && st.title.as_deref() == Some(Path::new(crate::ui::welcome::TITLE))
    }
}

/// 書式のチップに出す、Preview の名前（フォルダ・zip は、見せ方で変わる）。
fn preview_label(d: &Doc) -> &'static str {
    match (d.archive.borrow().is_some(), d.map_mode.get()) {
        (true, sidepanel::MapMode::Map) => "Map",
        (true, sidepanel::MapMode::Map3D) => "Map 3D",
        _ => "Preview",
    }
}

struct Ui {
    app: app::App,
    win: Window,
    editor: TextEditor,
    /// 編集領域を一度でも描いたか。FLTK の行の高さは最初の描画で決まり、それまでは 0（`editor_pos` を参照）。
    editor_drawn: Cell<bool>,
    /// md の Preview 用の表示部品（編集領域と同じ場所に出し入れする。使うまでは隠す）。
    preview: HelpView,
    /// Preview に出している画像の、元の大きさの物（`hold_preview_images` を参照）。
    preview_images: RefCell<Vec<fltk::image::SharedImage>>,
    /// 動画の再生の画面（Preview の代わりに出す）。
    video: crate::ui::videoview::VideoView,
    /// フォントの見本の画面（Preview の代わりに出す）。
    fontview: crate::ui::fontview::FontView,
    /// 画像の画面（Preview の代わりに出す）。
    imageview: crate::ui::imageview::ImageView,
    /// 前に見た時、このウィンドウを使っていたか（戻ってきた時に、外で変わったファイルを見る）。
    had_focus: Cell<bool>,
    /// 一致した行を集める頼みの番号（新しく頼んだら、前の物は打ち切る）。
    hits_gen: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// NBT の Preview の木（編集領域と同じ場所に出し入れする）。
    nbt_tree: NbtTree,
    /// 編集領域とプレビューを出し入れしたときに並べ直すための、本文を含む縦の列。
    col: Flex,
    /// ツールバー右の余白。短い通知（パスをコピーした等）を出す。
    gap: Frame,
    tabbar: RefCell<Flex>,
    /// タブ行（左端の押しピンの幅を行番号欄に合わせる）。
    tabrow: Flex,
    /// タブバー右端の表示モードのチップ。
    chip: Button,
    /// 表示（Text・Preview・HEX）の切替。chip の左。
    view_chip: Button,
    /// 最後に作ったタブバーの内容と幅。変わらないときは作り直さない。
    tabs_shown: RefCell<(Vec<TabInfo>, i32)>,
    docs: RefCell<Vec<Rc<Doc>>>,
    /// 表示している文書の id。文書は常に 1 つ以上ある。
    active: Cell<u64>,
    next_id: Cell<u64>,
    /// いずれかの文書で Search を使った（以降、切り替えた先の文書にもスタイルバッファを付ける）。
    styled: Cell<bool>,
    /// 編集領域・行番号・ハイライトで使っているフォント。
    font: Cell<Font>,
    count_pending: Cell<bool>,
    /// 検索欄の入力を待っている（打つたびに全文を探さないよう、少し待ってまとめる）。
    find_pending: Cell<bool>,
    /// 設定を少し後に書く予約が入っているか（Ctrl+ホイールの文字サイズのように続けて変わるとき、まとめて 1 回書く）。
    persist_pending: Cell<bool>,
    dnd_dropped: Cell<bool>,
    /// 最近開いたファイル（config.txt に保存する）。
    recent: RefCell<Vec<PathBuf>>,
    /// 過去に読み込んだファイルのパス履歴（最大 100 件。config.txt に保存する）。View History / Restore From History。
    path_history: RefCell<Vec<PathBuf>>,
    /// Enable Auto Save（config.txt に保存する）。
    autosave: Cell<bool>,
    /// Word Wrap（編集領域を右端で折り返す。config.txt に保存する）。
    wrap: Cell<bool>,
    /// 文字サイズ（config.txt に保存する）。
    size: Cell<i32>,
    /// 行番号欄の「固定」（常に表示。config.txt の gutter_pin に保存する）。
    gutter_pinned: Cell<bool>,
    /// いま行番号欄を出しているか。固定・マウスが左端、のどちらかで出す。
    gutter_shown: Cell<bool>,
    /// 行番号欄を出すときの幅（行数の桁数と文字の幅から決める）と、それを数えたときの (文書の id, 文字数)。
    gutter_w: Cell<i32>,
    /// 行番号欄を桁数で決まる幅より広げる分（左端の押しピンの境目をドラッグ。config.txt の gutter_extra）。
    gutter_extra: Cell<i32>,
    /// 桁数で決まる幅（gutter_extra を足す前）。
    gutter_base: Cell<i32>,
    gutter_key: Cell<(u64, i32)>,
    gutter_digits: Cell<i32>,
    /// 横スクロールバーを出すかどうかを前回決めたときの条件（文書・文字数・幅・文字サイズ・フォント・折り返し・行番号欄の幅）。
    hscroll_key: Cell<(u64, i32, i32, i32, i32, bool, i32)>,
    /// マウスが編集領域の左端（行番号欄の上）にある。
    mouse_left: Cell<bool>,
    /// マウスが端に入ってからの回数（poll_mouse の 0.1 秒ごと）。EDGE_DWELL に届いたら欄を出す。
    edge_dwell: Cell<(u32, u32)>,
    /// 編集領域・プレビューと右端の欄を横に並べる行。
    body: Flex,
    /// 右端の情報・縮小表示の欄。
    side: SidePanel,
    /// フォルダ・zip を面積図・面積図 3D で見るときの、メインの面積図（隠れていて、そのときだけ出す）。
    map_main: SidePanel,
    /// ツリーを右の欄の上へ移している間（面積図・面積図 3D）は true。
    tree_in_side: Cell<bool>,
    /// map_main に木を渡した文書（Rc のアドレス。0 は未だ）。
    map_fed: Cell<usize>,
    /// 右端の欄の「固定」（config.txt の side_pin に保存する）。
    side_pinned: Cell<bool>,
    /// 右端の欄の幅（config.txt の side_w に保存する）。
    side_w: Cell<i32>,
    /// フォルダ・zip を開いたときの見せ方（最後に選んだもの。config.txt の archive_view）。
    map_pref: Cell<sidepanel::MapMode>,
    /// 最後に書いた控えの中身の指紋（同じなら書き直さない）。
    unsaved_sig: Cell<u64>,
    /// 前に控えた本文のファイル（文書 → (その時の edits, 本文の名前)）。
    unsaved_files: RefCell<std::collections::HashMap<u64, (u64, String)>>,
    /// 編集の後、少し待って控えを書く予約がある（落ちた時に失う分を減らす）
    unsaved_soon: Cell<bool>,
    /// 閉じたファイルのカーソル位置の記憶（neo/viewstate.rs）。同じファイルを開き直したとき、変わっていなければ戻す。
    view_states: RefCell<Vec<viewstate::Entry>>,
    /// 本文の値の小窓（peekwin）: 出している値の (文書, 始まり, 終わり) と、マウスが止まっている (x, y, 回数)。
    peek_at: Cell<Option<(u64, i32, i32)>>,
    peek_still: Cell<(i32, i32, u32)>,
    /// マウスが右端（右端の欄の上）にある。
    mouse_right: Cell<bool>,
    /// Alt で両端の欄を開いている（もう一度 Alt で閉じる。保存しない）。
    alt_open: Cell<bool>,
    /// 小窓を出しているのが面積図か（本文の見回りは、面積図の小窓を消さない）。
    side_peeking: Cell<bool>,
    /// Alt を押してから、ほかのキー・クリックが無い（離したときに開閉する）。
    alt_armed: Cell<bool>,
    /// 右端の欄の情報を最後に作ったときの (文書の id, 文字数, 未保存, 選択の長さ)。変わらなければ作り直さない。
    side_key: Cell<(u64, i32, bool, i32)>,
    /// 縮小表示の見えている範囲を最後に数えた時の (文書, 編集の回数, 上端の位置, 下端の位置)。
    side_view_key: Cell<(u64, u64, i32, i32)>,
    /// ツールバーの行番号の固定ボタン（`#`）。
    pin: Button,
    /// 配色の切り替えで色を直すための、ツールバー。
    bar: Flex,
    /// ツールバーの左端の押しピン（ウィンドウを最前面に固定）。
    top_pin: Button,
    /// タイトルに出しているカーソルの 行・桁。
    pos_shown: Cell<Option<(usize, usize)>>,
    cursor_pending: Cell<bool>,
    /// 検索バー（ふだんは `Find` ボタンだけ。使うときに開く）。
    find_bar: SearchBar,
    /// いま検索している文字列（検索バーの入力欄と同じ。F3 / Shift+F3 で次・前へ進む）。
    last_search: RefCell<String>,
    /// last_search を大文字小文字をゆるく比べる（スマートケース）か。右クリックの Search は厳密（false）。
    last_smart: Cell<bool>,
    /// 直近の検索で、正規表現が不正だったか（件数の欄に「不正」と出す）。
    find_err: Cell<bool>,
    /// フォルダ・zip の検索で、本文が一致したファイル（文書の id, 検索した文字列, 一致したパス）。検索し終えた物だけ。
    arch_content: RefCell<Option<(u64, String, std::collections::HashSet<String>)>>,
    /// 本文の検索の世代。打ち直すと増やして、前の検索を打ち切らせる。
    arch_gen: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// このウィンドウがタブの組を config.txt の session に書く役か。引数なしで起動したウィンドウだけ。
    /// ゲームのドロップで起動した（引数ありの）ウィンドウは、保存済みのセッションに触れない。
    session_owner: bool,
    /// 新しい版を落としている最中か（二重に押されても 1 回だけ）。
    updating: Cell<bool>,
    /// ほかの起動と連絡する待ち受け（持っている間、ファイルを渡される・タブを移される）。
    ipc: RefCell<Option<ipc::Server>>,
    /// 閉じたタブのファイル（新しい順。Ctrl+Shift+T で開き直す。最大 CLOSED_MAX 件）。
    closed: RefCell<Vec<PathBuf>>,
    /// Copy to Clipboard History で貯めたテキスト（全文書で共通。この起動中だけ）。
    clip_history: RefCell<History>,
    /// 設定フォルダの config.txt。場所が決められなければ None（保存しない）。
    config_path: Option<PathBuf>,
    /// 「関連付け」を押した後、まだ設定を保存していない（次の保存で、一覧が同じでも登録し直す）。
    assoc_asked: Cell<bool>,
    /// 選んだフォントのファイル。None は同梱の NeoFont。
    font_path: RefCell<Option<PathBuf>>,
    autosave_armed: Cell<bool>,
    tx: app::Sender<Msg>,
}

/// 新しい版の exe を落とし、いまの exe と入れ替える（Windows。裏のスレッドで呼ぶ）。入れ替えた exe の道筋を返す。
/// 動いている exe は消せないが名前は変えられるので、いまの物を `.exe.old` にずらしてから置く（`.old` は次の起動で消す）。
fn install_update(url: &str, sha256: [u8; 32]) -> Result<PathBuf, String> {
    use crate::neo::update;
    use std::io::Read;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let (new, old) = (update::new_exe_path(&exe), update::old_exe_path(&exe));
    platform::download_release(url, &new).map_err(|e| e.to_string())?;
    // 落とした物が exe か（途中で切れた・別の物を受け取った時は入れ替えない）
    let mut head = [0u8; 2];
    let is_exe = std::fs::metadata(&new).is_ok_and(|m| m.len() > 1 << 20) && std::fs::File::open(&new).and_then(|mut f| f.read_exact(&mut head)).is_ok() && &head == b"MZ";
    // GitHub が出す SHA-256 と照らす（途中で差し替えられた物・壊れた物を入れない）
    let matches = is_exe && std::fs::read(&new).is_ok_and(|b| update::sha256(&b) == sha256);
    if !matches {
        let _ = std::fs::remove_file(&new);
        return Err(crate::lang::tr("落としたファイルが正しくありません", "The downloaded file is not valid").to_string());
    }
    let _ = std::fs::remove_file(&old);
    if let Err(e) = std::fs::rename(&exe, &old) {
        let _ = std::fs::remove_file(&new);
        return Err(e.to_string());
    }
    if let Err(e) = std::fs::rename(&new, &exe) {
        let _ = std::fs::rename(&old, &exe); // 元に戻す
        let _ = std::fs::remove_file(&new);
        return Err(e.to_string());
    }
    Ok(exe)
}

/// 画像の幅と高さ。まずヘッダーだけを読み、読めない時だけ FLTK で全体を読む（右パネルを出すたびに全体をデコードしない）。
fn image_size(p: &Path) -> Option<(i32, i32)> {
    use fltk::image::SharedImage;
    use std::io::Read;
    let mut head = Vec::new();
    if std::fs::File::open(p).and_then(|f| f.take(512 * 1024).read_to_end(&mut head)).is_ok() {
        if let Some((w, h)) = imagefile::dimensions(&head) {
            return Some((w.min(i32::MAX as u32) as i32, h.min(i32::MAX as u32) as i32));
        }
    }
    if std::fs::metadata(p).map_or(true, |m| m.len() > imagefile::MAX_BYTES) {
        return None;
    }
    let img = SharedImage::load(p).ok()?;
    Some((img.w(), img.h()))
}

/// 設定ファイルの配色（theme= と custom_*）を選ぶ。知らない名前・色のそろっていない custom は light / dark にする。
fn apply_theme_config(cfg: &config::Config) {
    if let Some([main, sub, accent, text, subtext]) = cfg.custom {
        theme::store_custom(theme::Palette { main, sub, accent, text, subtext });
    }
    if !cfg.theme.as_deref().is_some_and(theme::set_named) {
        theme::set_light(cfg.light);
    }
}

/// 右端の欄に出す、画像・音声の情報（その種類のファイルのときだけ）。音声の情報は、裏で読んだもの（`audio`）を使う。
fn file_meta_rows(p: &Path, audio: Option<&audiometa::Info>) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    if imagefile::is_image_path(p) {
        if let Some((w, h)) = image_size(p) {
            rows.push((crate::lang::tr("画像", "Image").into(), format!("{w} x {h} px")));
        }
    } else if crate::neo::lnkfile::is_lnk_path(p) && std::fs::metadata(p).is_ok_and(|m| m.len() <= 1 << 20) {
        if let Ok(link) = std::fs::read(p).map_err(|e| e.to_string()).and_then(|b| crate::neo::lnkfile::parse(&b)) {
            rows.extend(crate::neo::lnkfile::info_rows(&link).into_iter().map(|(k, v)| (k.to_string(), v)));
        }
    } else if let Some(info) = audio.filter(|_| audiometa::supports(p)) {
        rows.extend(audiometa::info_rows(info).into_iter().map(|(k, v)| (k.to_string(), v)));
    }
    rows
}

/// URL の画像を `cache/download` に保存して、そのパスを返す。中身が画像でなければ失敗にして消す。
fn fetch_image(url: &str) -> std::io::Result<PathBuf> {
    use std::io::{Error, ErrorKind, Read};
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let part = platform::cache_dir("download").join(format!("{}-{stamp}.part", std::process::id()));
    platform::download(url, &part)?;
    let mut head = [0u8; 32];
    let n = std::fs::File::open(&part).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
    let Some(ext) = imagefile::sniff(&head[..n]) else {
        let _ = std::fs::remove_file(&part);
        return Err(Error::new(ErrorKind::InvalidData, crate::lang::tr("画像ではありませんでした（png / jpg / gif / bmp のみ）", "Not an image (png / jpg / gif / bmp only)")));
    };
    let dest = part.with_extension(ext);
    std::fs::rename(&part, &dest)?;
    Ok(dest)
}

/// メタデータ編集の文書の表示名（`dir/pic.png` → `dir/pic.png.meta`。実在するファイルではない）。
fn meta_label(img: &Path) -> PathBuf {
    let mut n = img.file_name().unwrap_or_default().to_os_string();
    n.push(".meta");
    img.with_file_name(n)
}

/// 読み込んだ文書の改行コードを決め、CRLF だけの文書は LF にする（FLTK は \r を印として描くため。保存のときに CRLF へ戻す）。
/// 大きな文書では時間がかかるので、読み込みのスレッドで済ませる。
fn with_eol(r: Result<document::Loaded, String>) -> Result<(document::Loaded, Eol), String> {
    r.map(|mut l| {
        let eol = if l.hex { Eol::platform_default() } else { eol::detect(&l.text, Eol::platform_default()) };
        if !l.hex && eol == Eol::Crlf {
            l.text = eol::convert(&l.text, Eol::Lf);
        }
        (l, eol)
    })
}

/// 名前の無い文書のタブ名（最初の中身のある行から）。
fn untitled_name(buf: &TextBuffer) -> Option<String> {
    let mut lines = Vec::new();
    let mut pos = 0;
    while pos < buf.length() && lines.len() < 50 {
        lines.push(buf.line_text(pos));
        pos = buf.line_end(pos) + 1;
    }
    tabs::name_from_text(lines.iter().map(String::as_str))
}

/// これより大きな文書は、先頭だけ先に出して残りを少しずつ足す。
const PROGRESSIVE_MIN: usize = 16 * 1024 * 1024;
/// 先に出す先頭の大きさと、1 回に足す大きさ（行の切れ目まで伸ばす）。
const PROGRESSIVE_HEAD: usize = 2 * 1024 * 1024;
const PROGRESSIVE_STEP: usize = 8 * 1024 * 1024;

/// `text` の `at` 以降の最初の改行の直後（無ければ末尾）。文字の途中では切らない。
fn split_at_line(text: &str, at: usize) -> usize {
    if at >= text.len() {
        return text.len();
    }
    // バイトで探す（`at` が文字の途中でもよい。改行の直後は必ず文字の切れ目）
    text.as_bytes()[at..].iter().position(|&c| c == b'\n').map_or(text.len(), |i| at + i + 1)
}

/// 閉じたタブを覚えておく数。
const CLOSED_MAX: usize = 20;

/// 利用者のファイルを書く（上書きなら、その起動で最初の 1 回だけ元の中身を控える。`neo::backup`）。
fn write_user(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    backup::before_overwrite(path);
    document::write_atomic(path, bytes)
}

/// 音声のタグの書き戻し。先頭・末尾の大きさが変わらないときは、その場で上書きする（大きなファイルを書き直さない）。
/// それ以外は一時ファイルへ書いて置き換える。
fn write_audio_patch(path: &Path, old: &[u8], p: &audiometa::Patch) -> std::io::Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    backup::before_overwrite(path);
    if !p.in_place {
        return document::write_atomic(path, &p.apply(old));
    }
    let mut f = std::fs::OpenOptions::new().write(true).open(path)?;
    f.write_all(&p.head)?;
    if !p.tail.is_empty() {
        f.seek(SeekFrom::Start(p.tail_from as u64))?;
        f.write_all(&p.tail)?;
    }
    f.sync_all()
}

/// 編集された名前の一覧をフォルダ・zip に適用する。(変えた件数, 適用後の一覧)。
/// 開いたあとに中身が変わっていたら、取り違えを避けるため何もしない。
fn apply_archive_rename(text: &str, root: &Path, old: &[archive::Entry]) -> Result<(usize, Vec<archive::Entry>), String> {
    let new = archive::parse_edit_text(text, old)?;
    apply_archive_names(root, old, new)
}

/// フォルダ・zip の各項目の名前を `new`（`old` と同じ順・同じ数）に変える。(変えた件数, 適用後の一覧)。
fn apply_archive_names(root: &Path, old: &[archive::Entry], new: Vec<String>) -> Result<(usize, Vec<archive::Entry>), String> {
    let now = archive::list_path(root)?;
    if now.iter().map(|e| &e.path).ne(old.iter().map(|e| &e.path)) {
        return Err(crate::lang::tr("開いたあとに、中身が変わっています。いちど開き直してから編集してください。", "The contents changed after opening. Reopen the file before editing.").into());
    }
    let n = archive::changes(old, &new).len();
    if n > 0 {
        if root.is_dir() {
            archive::rename_dir(root, old, &new)?;
        } else {
            let len = std::fs::metadata(root).map_err(|e| format!("{}\n{e}", root.display()))?.len();
            if len > archive::MAX_ZIP {
                return Err(crate::lang::tr("大きすぎる zip です（1 GiB まで）", "Zip is too large (up to 1 GiB)").into());
            }
            let bytes = std::fs::read(root).map_err(|e| format!("{}\n{e}", root.display()))?;
            let out = archive::rename_zip(&bytes, &new)?;
            write_user(root, &out).map_err(|e| format!("{}\n{e}", root.display()))?;
        }
    }
    Ok((n, archive::list_path(root)?))
}

fn arch_label(root: &Path) -> PathBuf {
    let mut n = root.file_name().unwrap_or_default().to_os_string();
    n.push(".rename");
    root.with_file_name(n)
}

/// 控えておいた未保存の本文をタブに入れる（未保存の印が付く）。文字として開いたタブには、控えた文字コード・BOM・改行も戻す
/// （戻さないと、手で選んだ文字コードが自動判定に置き換わり、別の文字コードで保存される）。
fn put_restored(d: &Doc, text: &str, fmt: Option<unsaved::Format>) {
    d.buf.clone().set_text(text);
    if let Some(f) = fmt {
        let mut st = d.st.borrow_mut();
        if !st.hex && st.nbt.is_none() && !st.region_list {
            st.encoding = f.encoding;
            st.bom = f.bom;
            st.eol = if f.crlf { Eol::Crlf } else { Eol::Lf };
        }
    }
}

/// リージョンのチャンクの編集のタブ名（`r.0.0.mca [x,z]`）。
fn chunk_label((region, index): &(PathBuf, usize)) -> PathBuf {
    let mut n = region.file_name().unwrap_or_default().to_os_string();
    n.push(format!(" [{},{}]", index % 32, index / 32));
    region.with_file_name(n)
}

fn encoding_label(st: &State) -> String {
    if let Some(f) = &st.nbt {
        return format!("NBT ({})", f.compression.label());
    }
    if st.region_list {
        return "Region".to_string();
    }
    if st.hex {
        if st.hex_truncated { crate::lang::tr("HEX（読み取り専用・一部のみ）", "HEX (read-only, truncated)").to_string() } else { "HEX".to_string() }
    } else if st.bom && !st.encoding.bom_bytes().is_empty() {
        format!("{} BOM", st.encoding.label())
    } else {
        st.encoding.label().to_string()
    }
}

fn rgb((r, g, b): (u8, u8, u8)) -> Color {
    Color::from_rgb(r, g, b)
}

impl Ui {
    // ---- 文書の管理 ----

    /// 表示している文書。
    fn doc(&self) -> Rc<Doc> {
        let id = self.active.get();
        self.find(id).unwrap_or_else(|| Rc::clone(&self.docs.borrow()[0]))
    }

    fn find(&self, id: u64) -> Option<Rc<Doc>> {
        self.docs.borrow().iter().find(|d| d.id == id).cloned()
    }

    /// Preview に使う種類。拡張子で決まるならそれ、文字の文書で形式を選んでいればその形式。
    fn view_kind(&self, d: &Doc) -> viewmode::Kind {
        let k = viewmode::kind_of(d.st.borrow().path.as_deref());
        match (k, d.preview_as.get()) {
            (_, Some(f)) => f,
            // 色分けするコードの言語（.mcfunction・Python・シェルなど）は `# コメント` の行が Markdown の見出しに見えるので、中身から形式を推さず Text のままにする
            (viewmode::Kind::Other, None) if d.format_auto.get() && !d.st.borrow().hex && !code::has_syntax(d.st.borrow().path.as_deref()) => {
                let buf = &d.buf;
                viewmode::sniff(&buf.text_range(0, buf.length().min(viewmode::SNIFF_BYTES)).unwrap_or_default())
            }
            _ => k,
        }
    }

    fn is_active(&self, d: &Doc) -> bool {
        d.id == self.active.get()
    }

    /// 空の文書（タブ）を作って一覧に加える。表示は切り替えない。
    fn new_doc(self: &Rc<Self>) -> Rc<Doc> {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let buf = TextBuffer::default();
        let d = Rc::new(Doc {
            id,
            buf: buf.clone(),
            sbuf: RefCell::new(None),
            st: RefCell::new(State::default()),
            quiet: Cell::new(false),
            cursor: Cell::new(0),
            preview: Cell::new(false),
            map_mode: Cell::new(self.map_pref.get()),
            preview_as: Cell::new(None),
            format_auto: Cell::new(true),
            preview_after_load: Cell::new(false),
            after_load: Cell::new(None),
            edits: Cell::new(0),
            scan: RefCell::new(None),
            pending_restore: RefCell::new(None),
            tail: RefCell::new(None),
            pdf_text: RefCell::new(None),
            pdf_error: RefCell::new(None),
            pdf_busy: Cell::new(false),
            book: RefCell::new(None),
            book_busy: Cell::new(false),
            doc_text: RefCell::new(None),
            doc_busy: Cell::new(false),
            term: RefCell::new(None),
            update: RefCell::new(None),
            archive: RefCell::new(None),
            map_tree: RefCell::new(None),
            arch_tree: RefCell::new(None),
            arch_old: RefCell::new(Vec::new()),
            audio: RefCell::new(None),
            audio_busy: Cell::new(false),
            tree_open: RefCell::new(None),
        });
        let u = Rc::clone(self);
        let mut b = buf;
        b.add_modify_callback(move |pos, ins, del, _, _| u.on_modify(id, pos, ins, del));
        self.docs.borrow_mut().push(Rc::clone(&d));
        d
    }

    /// 本文が変わった。変更フラグ・ハイライトの長さ・文字数を合わせる。
    fn on_modify(self: &Rc<Self>, id: u64, pos: i32, ins: i32, del: i32) {
        if ins == 0 && del == 0 {
            return;
        }
        let Some(d) = self.find(id) else { return };
        d.edits.set(d.edits.get().wrapping_add(1));
        // ハイライト用のスタイルバッファは、本文と同じ長さを保つ（編集分だけ「通常」を足し引きする）
        if let Some(sb) = d.sbuf.borrow().as_ref() {
            let mut sb = sb.clone();
            if del > 0 {
                sb.remove(pos, pos + del);
            }
            if ins > 0 {
                sb.insert(pos, &"A".repeat(ins as usize));
            }
        }
        if d.quiet.get() {
            return;
        }
        let was_clean = !std::mem::replace(&mut d.st.borrow_mut().dirty, true);
        // 名前の無い文書は、タブ名を先頭の行から作るので、先頭近くの編集でも出し直す（変わっていなければ refresh_tabs は何もしない）
        let unnamed = { let st = d.st.borrow(); st.path.is_none() && st.title.is_none() };
        if was_clean || (unnamed && pos < 4096) {
            if self.is_active(&d) {
                self.refresh_title();
            }
            self.refresh_tabs();
        }
        if self.is_active(&d) {
            self.schedule_recount();
        }
        self.schedule_unsaved();
    }

    /// 編集が止まって少ししたら控えを書く（周期の UNSAVED_SECS を待たずに。落ちても直前の編集まで戻せる）。
    fn schedule_unsaved(self: &Rc<Self>) {
        if self.unsaved_soon.get() || !self.session_owner {
            return;
        }
        self.unsaved_soon.set(true);
        let u = Rc::clone(self);
        app::add_timeout3(UNSAVED_SOON_SECS, move |_| {
            u.unsaved_soon.set(false);
            let _ = u.backup_unsaved(false);
        });
    }

    /// この文書を表示する。バッファを差し替え、カーソルとハイライトを戻す。
    fn activate(&self, id: u64) {
        let Some(d) = self.find(id) else { return };
        if self.active.get() != id {
            if let Some(old) = self.find(self.active.get()) {
                old.cursor.set(self.editor.insert_position());
                // フォルダ・zip の木は、戻ったときに開いていた所をそのまま出す（開いた直後は全て閉じているので）
                if self.nbt_tree.tree.visible() && old.archive.borrow().is_some() && old.preview.get() {
                    *old.tree_open.borrow_mut() = Some(self.nbt_tree.open_paths());
                }
            }
        }
        self.active.set(id);
        let mut ed = self.editor.clone();
        self.apply_wrap_for(d.buf.length()); // 付け替える前に（大きい文書を折り返しありで付けると固まる）
        ed.set_buffer(d.buf.clone());
        if self.styled.get() {
            self.attach_styles(&d, self.font.get(), self.size.get());
        }
        let pos = d.buf.utf8_align(d.cursor.get().clamp(0, d.buf.length()));
        ed.set_insert_position(pos);
        ed.show_insert_position();
        let _ = ed.take_focus();
        ed.redraw();
        self.apply_view(&d);
        self.refresh_title();
        self.refresh_tabs();
        self.refresh_find(); // 検索中なら、切り替えた先の文書にも強調を付ける
    }

    fn activate_relative(&self, delta: isize) {
        let (ids, cur): (Vec<u64>, usize) = {
            let docs = self.docs.borrow();
            let ids: Vec<u64> = docs.iter().map(|d| d.id).collect();
            let cur = ids.iter().position(|i| *i == self.active.get()).unwrap_or(0);
            (ids, cur)
        };
        if ids.len() > 1 {
            let n = ids.len() as isize;
            self.activate(ids[((cur as isize + delta).rem_euclid(n)) as usize]);
        }
    }

    fn new_tab(self: &Rc<Self>) {
        let d = self.new_doc();
        self.activate(d.id);
    }

    /// タブを閉じる。未保存なら 保存 / 破棄 / キャンセル。最後の 1 つなら終了する（メモ帳と同じ）。
    fn close_tab(&self, id: u64) {
        let Some(d) = self.find(id) else { return };
        if self.would_lose(&d) {
            self.activate(id);
            if !self.confirm_discard() {
                return;
            }
        }
        if let Some(p) = d.st.borrow().path.clone().filter(|p| p.is_file()) {
            let mut c = self.closed.borrow_mut();
            c.retain(|q| q != &p);
            c.insert(0, p);
            c.truncate(CLOSED_MAX);
        }
        self.remove_doc(id);
        let _ = self.backup_unsaved(false); // 破棄したタブの控えを残さない
    }

    /// 直前に閉じたタブ（保存してあるファイル）を開き直す。消えたファイルは飛ばす。
    fn reopen_closed(self: &Rc<Self>) {
        loop {
            let Some(p) = ({
                let mut c = self.closed.borrow_mut();
                (!c.is_empty()).then(|| c.remove(0))
            }) else {
                self.flash(crate::lang::tr("開き直せるタブはありません", "No closed tab to reopen"));
                return;
            };
            if p.is_file() {
                let id = self.open_path(p);
                self.activate(id);
                return;
            }
        }
    }

    /// 確認なしで文書を取り除く。最後の 1 つなら終了する。
    fn remove_doc(&self, id: u64) {
        let (idx, n) = {
            let docs = self.docs.borrow();
            match docs.iter().position(|d| d.id == id) {
                Some(i) => (i, docs.len()),
                None => return,
            }
        };
        if let Some(d) = self.find(id) {
            if let Some(c) = d.scan.borrow().as_ref() {
                c.cancel.store(true, std::sync::atomic::Ordering::Relaxed); // 走査中なら止める（結果は捨てる）
            }
            if d.st.borrow().path.is_some() && self.video.path() == d.st.borrow().path {
                self.video.close();
            }
            self.remember_view(&d); // 閉じる前に、カーソル位置を覚える（切り替えで動く前の、いまの位置）
            self.save_view_states();
        }
        if n == 1 {
            // 最後のタブを閉じた: 次の起動で何も開き直さない（×で閉じたときだけ開き直す）
            // 呼び出し側で破棄を確かめた（または別のウィンドウへ渡した）本文なので、未保存の控えに残さない
            if let Some(d) = self.find(id) {
                d.st.borrow_mut().dirty = false;
            }
            self.persist_skip(Some(id));
            self.stop_all_audio();
            extfs::cleanup_temp(); // quit() と同じく、イメージから取り出した一時ファイルを消す
            app::quit();
            return;
        }
        if self.active.get() == id {
            // 隣のタブへ移ってから取り除く（編集領域が消えるバッファを指さないように）
            let next = {
                let docs = self.docs.borrow();
                if idx + 1 < docs.len() { docs[idx + 1].id } else { docs[idx - 1].id }
            };
            self.activate(next);
        }
        let removed = self.docs.borrow_mut().remove(idx);
        drop(removed);
        self.refresh_tabs();
        self.persist();
    }

    /// 終了する。いま開いているタブの組と表示中のタブを config.txt に残してから。
    fn quit(&self) {
        self.stop_all_audio();
        extfs::cleanup_temp(); // ext・ISO のイメージから取り出した一時ファイル
        for d in self.docs.borrow().iter() {
            self.remember_view(d);
        }
        self.save_view_states();
        self.persist();
        app::quit();
    }

    /// タブを `to` の位置へ動かす（ドラッグの落とし先）。動かしたタブを表示する。
    fn move_tab(&self, id: u64, to: usize) {
        let moved = {
            let mut docs = self.docs.borrow_mut();
            match docs.iter().position(|d| d.id == id) {
                Some(from) => tabs::reorder(&mut docs, from, to),
                None => false,
            }
        };
        if moved {
            self.persist();
        }
        // ドラッグ中に変えた色・カーソルを元に戻すため、動かなかったときも作り直す
        *self.tabs_shown.borrow_mut() = (Vec::new(), 0);
        self.activate(id);
    }

    /// 表示中のタブを左（-1）・右（+1）へ 1 つ動かす（Ctrl+Shift+PageUp / PageDown）。端では動かない。
    fn move_active(&self, delta: isize) {
        let id = self.active.get();
        let (from, n) = {
            let docs = self.docs.borrow();
            (docs.iter().position(|d| d.id == id).unwrap_or(0), docs.len())
        };
        let to = from as isize + delta;
        if to < 0 || to >= n as isize {
            return;
        }
        self.move_tab(id, to as usize);
    }

    /// 未保存のタブを順に確認する。1 つでもキャンセルされたら false（終了しない）。
    fn confirm_quit(&self) -> bool {
        // 控えに書けた文書は聞かない（次の起動で戻す）。控えられなかった文書（HEX・読込中・大きすぎる・数が多すぎる、
        // 書き込みの失敗）だけを、ふつうに確かめる
        let backed: Vec<u64> = if self.session_owner && self.config_path.is_some() { self.backup_unsaved(true).unwrap_or_default() } else { Vec::new() };
        let dirty: Vec<u64> = self.docs.borrow().iter().filter(|d| !backed.contains(&d.id) && self.would_lose(d)).map(|d| d.id).collect();
        for id in dirty {
            self.activate(id);
            if !self.confirm_discard() {
                return false;
            }
        }
        true
    }

    // ---- 表示の更新 ----

    /// カーソルの 行・桁（1 始まり、桁は文字単位）。HEX・読込中・大きすぎる文書では None。
    fn cursor_pos(&self) -> Option<(usize, usize)> {
        let d = self.doc();
        {
            let st = d.st.borrow();
            if st.hex || st.loading {
                return None;
            }
        }
        if d.buf.length() > LIVE_COUNT_LIMIT {
            return None;
        }
        let p = d.buf.utf8_align(self.editor.insert_position().clamp(0, d.buf.length()));
        let line = d.buf.count_lines(0, p) as usize + 1;
        let col = d.buf.text_range(d.buf.line_start(p), p).map_or(0, |t| t.chars().count()) + 1;
        Some((line, col))
    }

    /// カーソルが動いたら、少し待ってタイトルの 行・桁 を直す（キーの連打・ドラッグをまとめる）。
    fn schedule_cursor(self: &Rc<Self>) {
        if self.cursor_pending.get() {
            return;
        }
        self.cursor_pending.set(true);
        let ui = Rc::clone(self);
        app::add_timeout3(0.05, move |_| {
            ui.cursor_pending.set(false);
            if ui.cursor_pos() != ui.pos_shown.get() {
                ui.refresh_title();
            }
        });
    }

    fn refresh_title(&self) {
        let d = self.doc();
        let pos = self.cursor_pos();
        let st = d.st.borrow();
        let title = if st.loading {
            let name = st.loading_path.as_deref().map(|p| log::file_name(&p.to_string_lossy()).to_string()).unwrap_or_default();
            if st.loading_count > 0 {
                format!("{} {name} ({})", crate::lang::tr("読み込み中...", "Loading..."), group_digits(st.loading_count))
            } else {
                format!("{} {name}", crate::lang::tr("読み込み中...", "Loading..."))
            }
        } else {
            window_title(st.path.clone().or(st.meta_of.as_deref().map(meta_label)).or(st.arch_of.as_deref().map(arch_label)).or(st.chunk_of.as_ref().map(chunk_label)).as_deref(), pos, st.chars, &encoding_label(&st), if st.hex { "" } else { st.eol.label() }, st.dirty)
        };
        let chip_label = if st.loading { "…".to_string() } else if st.hex { "-".to_string() } else { encoding_label(&st) };
        let view_now = if st.loading { "…" } else if d.preview.get() { preview_label(&d) } else if st.hex { "HEX" } else { "Text" };
        let chip_tip = if st.loading {
            String::new()
        } else {
            let at = pos.map(|(l, c)| format!("Ln {l}, Col {c}")).unwrap_or_else(|| "Ln -, Col -".into());
            let eol = if st.hex { "-" } else { st.eol.label() };
            let file = st.path.as_deref().map(|p| p.display().to_string()).unwrap_or_else(|| crate::lang::tr("未保存のファイル", crate::lang::tr("未保存のファイル", "Unsaved File")).into());
            format!(
                "{file}\n{}: {}\nEOL: {eol}\n{at}\n{}: {}\n{}",
                crate::lang::tr("文字コード", "Encoding"),
                encoding_label(&st),
                crate::lang::tr("文字数", "Chars"),
                st.chars,
                crate::lang::tr("クリックで 文字コード・改行コードを切り替え", "Click to change encoding and line ending")
            )
        };
        drop(st);
        let fmt = if d.format_auto.get() && d.preview_as.get().is_none() { format!("Auto ({view_now})") } else { view_now.to_string() };
        let view_tip = format!("Format: {fmt}\n{}", crate::lang::tr("クリックで 表示（Text・Preview・HEX）と形式を切り替え", "Click to switch view (Text / Preview / HEX) and format"));
        let chip_tip = format!("Encode: {chip_label}\n{chip_tip}");
        {
            let mut chip = self.chip.clone();
            chip.set_tooltip(&chip_tip);
            let mut vc = self.view_chip.clone();
            vc.set_tooltip(&view_tip);
        }
        self.pos_shown.set(pos);
        self.win.clone().set_label(&title);
        self.update_gutter(); // 行数の桁が変わった（タブの切替・読込の後も）
        self.refresh_side();
    }

    /// タブバーを、いまの文書の一覧に合わせる（内容と幅が変わっていなければ何もしない）。
    fn refresh_tabs(&self) {
        let active = self.active.get();
        let infos: Vec<TabInfo> = self
            .docs
            .borrow()
            .iter()
            .map(|d| {
                let st = d.st.borrow();
                let meta = st.meta_of.as_deref().map(meta_label).or_else(|| st.arch_of.as_deref().map(arch_label)).or_else(|| st.chunk_of.as_ref().map(chunk_label));
                let shown = st.path.as_deref().or(st.loading_path.as_deref()).or(meta.as_deref()).or(st.title.as_deref());
                TabInfo {
                    id: d.id,
                    label: tabs::tab_label(shown, shown.is_none().then(|| untitled_name(&d.buf)).flatten().as_deref(), st.dirty, st.loading),
                    tip: match (&st.meta_of, &st.arch_of, shown) {
                        (Some(img), _, _) => if crate::lang::is_en() { format!("Metadata of {}", img.display()) } else { format!("{} のメタデータ", img.display()) },
                        (None, Some(root), _) => if crate::lang::is_en() { format!("Rename list of {}", root.display()) } else { format!("{} の名前変更一覧", root.display()) },
                        (None, None, _) if st.chunk_of.is_some() => { let c = st.chunk_of.as_ref().map(|c| c.0.display().to_string()).unwrap_or_default(); if crate::lang::is_en() { format!("Chunk of {c}") } else { format!("{c} のチャンク") } },
                        (None, None, Some(p)) => p.display().to_string(),
                        (None, None, None) => crate::lang::tr("未保存のファイル", "Unsaved File").into(),
                    },
                    active: d.id == active,
                }
            })
            .collect();
        let width = self.win.w() - self.chip.w() - self.view_chip.w() - self.pin.w(); // 左端の押しピンと右端のチップのぶんを除く
        if *self.tabs_shown.borrow() == (infos.clone(), width) {
            return;
        }
        let tx = self.tx;
        let mut bar = self.tabbar.borrow().clone();
        tabs::rebuild(&mut bar, &infos, width, move |c| {
            tx.send(Msg::Tab(c));
            app::awake();
        });
        *self.tabs_shown.borrow_mut() = (infos, width);
    }

    fn recount(&self) {
        let d = self.doc();
        let text = d.buf.text();
        let n = if d.st.borrow().hex { hex::byte_count(&text) } else { document::char_count(&text) };
        d.st.borrow_mut().chars = n;
        self.refresh_title();
        if code::has_syntax(d.st.borrow().path.as_deref()) {
            self.refresh_find(); // 書き換えた所の色分けを付け直す
        }
    }

    /// 入力のたびに全文を数えないよう、0.3 秒に 1 回へまとめる。
    fn schedule_recount(self: &Rc<Self>) {
        if self.doc().buf.length() > LIVE_COUNT_LIMIT || self.count_pending.get() {
            return;
        }
        self.count_pending.set(true);
        let ui = Rc::clone(self);
        app::add_timeout3(0.3, move |_| {
            ui.count_pending.set(false);
            ui.recount();
        });
    }

    fn set_text_quiet(&self, d: &Doc, text: &str) {
        d.quiet.set(true);
        let mut b = d.buf.clone();
        b.can_undo(false); // 読込を「元に戻す」で空にできてしまわないように
        b.set_text(text);
        b.can_undo(true);
        d.quiet.set(false);
    }

    // ---- 開く ----

    /// 大きな文書の残りを 1 回分足す。残っていれば、次の回を頼む（その間に画面の操作を受け付ける）。
    fn append_tail(&self, id: u64) {
        let Some(d) = self.find(id) else { return };
        let done = {
            let mut tail = d.tail.borrow_mut();
            let Some((text, pos)) = tail.as_mut() else { return };
            let end = split_at_line(text, *pos + PROGRESSIVE_STEP);
            d.quiet.set(true);
            let mut b = d.buf.clone();
            b.can_undo(false);
            b.append(&text[*pos..end]);
            b.can_undo(true);
            d.quiet.set(false);
            *pos = end;
            end >= text.len()
        };
        if done {
            *d.tail.borrow_mut() = None;
            d.st.borrow_mut().loading = false;
            self.place_after_load(&d);
            // 足している途中に、未保存の本文（別の窓から移したタブなど）が届いていたら、ここで入れる
            let pending = d.pending_restore.borrow_mut().take();
            if let Some((t, fmt)) = pending {
                put_restored(&d, &t, fmt);
            }
            self.refresh_tabs();
            self.refresh_title_if_active(&d);
            if self.is_active(&d) {
                self.refresh_find();
            }
        } else {
            // 次の回は、たまった画面の操作を先に済ませてから（続けて送ると、受け取りの繰り返しで全部を一度に足してしまう）
            let tx = self.tx;
            app::add_timeout3(0.001, move |_| tx.send(Msg::AppendTail(id)));
        }
    }

    /// 非同期読込を始める。この文書が読込中なら受け付けない。
    fn load_into(&self, d: &Rc<Doc>, path: PathBuf, forced: Option<Mode>) {
        if d.st.borrow().loading {
            log::warn(TAG, "読込中のため要求を無視しました");
            return;
        }
        let path = document::absolutize(&path);
        *d.pdf_text.borrow_mut() = None; // 読み直したら、取り出した文字も取り直す
        *d.pdf_error.borrow_mut() = None;
        *d.book.borrow_mut() = None; // シートも読み直す
        *d.doc_text.borrow_mut() = None; // 文書の文字も読み直す
        *d.archive.borrow_mut() = None;
        *d.audio.borrow_mut() = None; // 音声の情報も取り直す。鳴らしていれば止める
        if d.st.borrow().path.is_some() && self.video.path() == d.st.borrow().path {
            self.video.close();
        }
        if d.preview.get() {
            d.preview.set(false);
            if self.is_active(d) {
                self.apply_view(d);
            }
        }
        log::info(TAG, &format!("open: {}", log::file_name(&path.to_string_lossy())));
        {
            let mut st = d.st.borrow_mut();
            st.loading = true;
            st.loading_path = Some(path.clone());
            st.loading_count = 0;
        }
        if self.is_active(d) {
            self.refresh_title();
        }
        self.refresh_tabs();
        let tx = self.tx;
        let id = d.id;
        // フォルダと zip は中身を読まず、一覧だけを取る（zip として読めないファイルは、ふつうに開く）
        let as_archive = forced.is_none() && archive::is_archive_path(&path);
        // 音声は本文を読まない（大きい・バイナリ）。Preview で情報とタグを別に読む。HEX で見たいときだけ読み直す
        let as_audio = forced.is_none() && !as_archive && matches!(viewmode::kind_of(Some(&path)), viewmode::Kind::Audio | viewmode::Kind::Video | viewmode::Kind::Font);
        let ctl = std::sync::Arc::new(archive::ScanCtl::default());
        *d.scan.borrow_mut() = as_archive.then(|| ctl.clone());
        thread::spawn(move || {
            if as_audio {
                let result = std::fs::metadata(&path).map_err(|e| format!("{}\n{e}", path.display())).map(|_| document::Loaded {
                    text: String::new(),
                    encoding: Encoding::Utf8,
                    bom: false,
                    auto: true,
                    hex: false,
                    truncated: false,
                    stamp: document::stamp(&path),
                    nbt: None,
                    region: false,
                    unread: true,
                });
                tx.send(Msg::Loaded(id, path, with_eol(result)));
            } else if as_archive {
                // フォルダの走査は長くかかる（ドライブ全体なら数分）ので、見つけた項目の数を 0.25 秒ごとに知らせる
                let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                if path.is_dir() {
                    let done = done.clone();
                    let ctl = ctl.clone();
                    thread::spawn(move || {
                        use std::sync::atomic::Ordering;
                        let mut last = usize::MAX;
                        while !done.load(Ordering::Relaxed) {
                            thread::sleep(std::time::Duration::from_millis(250));
                            let n = ctl.count.load(Ordering::Relaxed);
                            if n != last && !done.load(Ordering::Relaxed) {
                                last = n;
                                tx.send(Msg::ScanProgress(id, n));
                                app::awake();
                            }
                        }
                    });
                }
                if path.is_dir() {
                    load_folder(tx, id, &path, &ctl);
                    done.store(true, std::sync::atomic::Ordering::Relaxed);
                } else {
                    let listed = archive::list_path(&path);
                    done.store(true, std::sync::atomic::Ordering::Relaxed);
                    match listed {
                        // 一覧を詰めた形にして（ふつうの形はすぐ捨てる）、2 つの木をここ（読込のスレッド）で作る。数百万項目でも、画面は止まらない
                        Ok(v) => tx.send(Msg::Archive(id, path, Ok(build_loaded(std::sync::Arc::new(archive::List::from_vec(v)))), ArchivePhase::Final)),
                        Err(_) => {
                            let result = document::load(&path, forced);
                            tx.send(Msg::Loaded(id, path, with_eol(result)))
                        }
                    };
                }
            } else {
                let result = document::load(&path, forced);
                tx.send(Msg::Loaded(id, path, with_eol(result)));
            }
            app::awake();
        });
    }

    /// 読み込みの後、頼まれていた所へカーソルを置く。HEX や NBT は本文が元のファイルと違うので、行では跳ばない。
    fn place_after_load(&self, d: &Doc) {
        let Some(after) = d.after_load.take() else { return };
        let pos = match after {
            AfterLoad::Goto(line, col) => {
                let st = d.st.borrow();
                if st.hex || st.nbt.is_some() || st.region_list {
                    return;
                }
                drop(st);
                crate::neo::goto::offset(&d.buf.text(), line, Some(col)) as i32
            }
            AfterLoad::Keep(pos) => d.buf.utf8_align(pos.clamp(0, d.buf.length())),
        };
        self.put_cursor(d, pos);
    }

    /// カーソルを置いて、見える所まで動かす。
    fn put_cursor(&self, d: &Doc, pos: i32) {
        d.cursor.set(pos);
        if !self.is_active(d) {
            return;
        }
        let mut ed = self.editor.clone();
        ed.set_insert_position(pos);
        ed.show_insert_position();
        // 表示した直後は画面の大きさが決まっていないことがある（`restore_view` と同じ）
        app::add_timeout3(0.1, move |_| {
            let mut ed = ed.clone();
            if ed.insert_position() == pos {
                ed.show_insert_position();
            }
        });
    }

    /// ファイルを開いて、`line` 行目へ移る。
    fn open_at(self: &Rc<Self>, path: PathBuf, line: usize, col: usize) {
        let id = self.open_path(path);
        let Some(d) = self.find(id) else { return };
        d.after_load.set(Some(AfterLoad::Goto(line, col)));
        self.activate(id);
        if !d.st.borrow().loading {
            // もう開いていた: 今の本文の中で移る
            self.set_preview_for(&d, false);
            self.place_after_load(&d);
            let _ = self.editor.clone().take_focus();
        }
    }

    // ---- 外で書き換わったファイル ----

    /// 開いているファイルが外で書き換わっていないか、裏で確かめる（遅いドライブでも画面を止めない）。
    fn check_outside(&self) {
        let list: Vec<(u64, PathBuf, document::Stamp)> = self
            .docs
            .borrow()
            .iter()
            .filter(|d| d.archive.borrow().is_none())
            .filter_map(|d| {
                let st = d.st.borrow();
                let own = st.loading || st.unread || st.meta_of.is_some() || st.arch_of.is_some() || st.chunk_of.is_some();
                match (&st.path, st.stamp) {
                    (Some(p), Some(s)) if !own && !self.is_config_file(p) => Some((d.id, p.clone(), s)),
                    _ => None,
                }
            })
            .collect();
        if list.is_empty() {
            return;
        }
        let tx = self.tx;
        thread::spawn(move || {
            let changed: Vec<_> = list.into_iter().filter(|(_, p, s)| document::changed_on_disk(p, Some(*s))).map(|(id, _, s)| (id, s)).collect();
            if !changed.is_empty() {
                tx.send(Msg::ChangedOutside(changed));
                app::awake();
            }
        });
    }

    /// 外で書き換わったファイルを読み直す。編集中の物は触らず、知らせるだけにする。
    fn on_changed_outside(&self, changed: Vec<(u64, document::Stamp)>) {
        for (id, was) in changed {
            let Some(d) = self.find(id) else { continue };
            let (path, dirty) = {
                let mut st = d.st.borrow_mut();
                if st.loading || st.stamp != Some(was) {
                    continue; // 確かめている間に保存した・読み直した
                }
                if st.dirty && std::mem::replace(&mut st.conflict_noted, true) {
                    continue; // もう知らせた
                }
                let Some(p) = st.path.clone() else { continue };
                (p, st.dirty)
            };
            let name = log::file_name(&path.to_string_lossy()).to_string();
            if dirty {
                self.flash(&if crate::lang::is_en() { format!("Changed on disk: {name}") } else { format!("外で変更あり: {name}") });
                continue;
            }
            self.reload(&d, path);
            self.flash(&if crate::lang::is_en() { format!("Reloaded: {name}") } else { format!("読み直し: {name}") });
        }
    }

    /// 同じ見せ方（文字コード・HEX・Preview）と、同じカーソルの位置のまま読み直す。
    fn reload(&self, d: &Rc<Doc>, path: PathBuf) {
        let forced = {
            let st = d.st.borrow();
            match (st.hex, st.auto) {
                (_, true) => None,
                (true, _) => Some(Mode::Hex),
                (false, _) => Some(Mode::Text(st.encoding)),
            }
        };
        let cursor = if self.is_active(d) && !d.preview.get() { self.editor.insert_position() } else { d.cursor.get() };
        d.after_load.set(Some(AfterLoad::Keep(cursor)));
        d.preview_after_load.set(d.preview.get());
        self.load_into(d, path, forced);
    }

    // ---- 保存前の控え ----

    /// 今のファイルの控え（最初に上書きする前の中身）を、新しいタブで見せる。
    fn open_backup(self: &Rc<Self>) {
        let cur = self.doc();
        let Some(target) = cur.st.borrow().path.clone() else {
            self.flash(crate::lang::tr("未保存のファイル", "Unsaved File"));
            return;
        };
        let open = self.docs.borrow().iter().find(|d| d.st.borrow().backup_of.as_deref().is_some_and(|p| document::same_file(p, &target))).map(|d| d.id);
        if let Some(id) = open {
            self.activate(id);
            return;
        }
        let Some(bak) = backup::find(&target) else {
            self.flash(crate::lang::tr("控えはまだありません", "No backup yet"));
            return;
        };
        let (loaded, eol) = match with_eol(document::load(&bak, None)) {
            Ok(l) => l,
            Err(e) => {
                confirm::alert(&e);
                return;
            }
        };
        let when = std::fs::metadata(&bak).and_then(|m| m.modified()).map(platform::local_datetime).unwrap_or_default();
        let name = log::file_name(&target.to_string_lossy()).to_string();
        let d = self.new_doc();
        self.set_text_quiet(&d, &loaded.text);
        {
            let mut st = d.st.borrow_mut();
            st.title = Some(PathBuf::from(if crate::lang::is_en() { format!("{name} (backup)") } else { format!("{name} (控え)") }));
            st.backup_of = Some(target);
            st.encoding = loaded.encoding;
            st.bom = loaded.bom;
            st.auto = loaded.auto;
            st.hex = loaded.hex;
            st.hex_truncated = loaded.truncated;
            st.eol = eol;
            st.chars = if loaded.hex { hex::byte_count(&loaded.text) } else { document::char_count(&loaded.text) };
        }
        self.activate(d.id);
        self.refresh_tabs();
        self.flash(&if crate::lang::is_en() { format!("{when}  Ctrl+S: restore") } else { format!("{when}  Ctrl+S で戻す") });
    }

    /// 控えのタブを変えずに保存した: 元のファイルをこの中身に戻す。今の中身が、新しい控えになる。
    fn restore_backup(&self, d: &Doc, target: PathBuf) -> bool {
        let editing = self.find_by_path(&target).is_some_and(|o| o.st.borrow().dirty);
        if editing {
            self.flash(crate::lang::tr("元のファイルが未保存です", "The original is unsaved"));
            return false;
        }
        match backup::restore(&target) {
            Ok(()) => {
                log::info(TAG, &format!("backup restored: {}", log::file_name(&target.to_string_lossy())));
                self.tx.send(Msg::BackupRestored(d.id, target));
                app::awake();
                true
            }
            Err(e) => {
                confirm::alert(&if crate::lang::is_en() { format!("Could not put the backup back.\n\n{}\n{e}", target.display()) } else { format!("控えから戻せませんでした。\n\n{}\n{e}", target.display()) });
                false
            }
        }
    }

    fn on_backup_restored(self: &Rc<Self>, id: u64, target: PathBuf) {
        match self.find_by_path(&target) {
            Some(d) => {
                self.activate(d.id);
                self.reload(&d, target);
            }
            None => {
                let to = self.open_path(target);
                self.activate(to);
            }
        }
        self.remove_doc(id);
        self.flash(crate::lang::tr("控えの中身に戻しました", "Backup restored"));
    }

    /// すでに開いている（読込中を含む）ファイルの文書。
    fn find_by_path(&self, path: &Path) -> Option<Rc<Doc>> {
        self.docs
            .borrow()
            .iter()
            .find(|d| {
                let st = d.st.borrow();
                let hit = [st.path.as_deref(), st.loading_path.as_deref()].into_iter().flatten().any(|p| document::same_file(p, path));
                hit
            })
            .cloned()
    }

    /// ファイルを新しいタブで開く。すでに開いていればそのタブ、今のタブが空の新規ならそのタブを使う。
    /// 表示は切り替えない（呼び出し側で activate する）。戻り値は使った文書の id。
    fn open_path(self: &Rc<Self>, path: PathBuf) -> u64 {
        let path = document::absolutize(&path);
        if let Some(d) = self.find_by_path(&path) {
            return d.id;
        }
        let cur = self.doc();
        let d = if cur.is_pristine() { cur.clone() } else { self.new_doc() };
        self.load_into(&d, path, None);
        // 説明のタブは、ファイルを開いたら役目を終えるので閉じる
        if cur.is_welcome() {
            self.remove_doc(cur.id);
        }
        d.id
    }

    /// 複数のパスをそれぞれタブで開き、最初のものを表示する。
    fn open_paths(self: &Rc<Self>, paths: Vec<PathBuf>) {
        let mut first = None;
        for p in paths {
            let id = self.open_path(p);
            first.get_or_insert(id);
        }
        if let Some(id) = first {
            self.activate(id);
        }
    }

    fn unsaved_dir(&self) -> Option<PathBuf> {
        self.config_path.as_deref().and_then(Path::parent).map(Path::to_path_buf)
    }

    /// この文書のカーソル位置を覚える。保存済みの（ディスクと中身が同じ）テキストだけが対象。
    /// 未保存の変更があると位置がディスク上の内容とずれるので、記録しない。
    fn remember_view(&self, d: &Doc) {
        // HEX・NBT・リージョン・画像のメタデータ・フォルダ / zip の名前一覧は、本文が元のファイルそのままではないので対象外
        let path = {
            let st = d.st.borrow();
            let plain = !st.dirty && !st.loading && !st.hex && st.nbt.is_none() && !st.region_list && st.chunk_of.is_none() && st.meta_of.is_none() && st.arch_of.is_none();
            st.path.clone().filter(|_| plain)
        };
        let Some(path) = path.filter(|p| !d.preview.get() && !self.is_config_file(p)) else { return };
        let Some(fp) = viewstate::fingerprint(&path) else { return };
        let cursor = if self.is_active(d) { self.editor.insert_position() } else { d.cursor.get() };
        viewstate::remember(&mut self.view_states.borrow_mut(), viewstate::Entry { path, fp, cursor: cursor.max(0) });
    }

    /// 前に閉じたときのカーソル位置へ戻す。ファイルが記録したときと同じ（大きさ・更新時刻が一致）で、
    /// 前回の未保存の変更を戻さないときだけ。HEX・設定ファイルは対象外。
    fn restore_view(&self, d: &Doc, path: &Path, hex: bool) {
        if hex || d.pending_restore.borrow().is_some() || d.buf.length() == 0 || self.is_config_file(path) {
            return;
        }
        let Some(now) = viewstate::fingerprint(path) else { return };
        let Some(pos) = viewstate::lookup(&self.view_states.borrow(), path, now) else { return };
        let pos = d.buf.utf8_align(pos.clamp(0, d.buf.length()));
        d.cursor.set(pos);
        log::info(TAG, &format!("viewstate: restore cursor={pos} active={}", self.is_active(d)));
        if self.is_active(d) {
            let mut ed = self.editor.clone();
            ed.set_insert_position(pos);
            ed.show_insert_position();
            // 読み込みが速いと、最初の画面の大きさが決まる前にここへ来て、スクロールが効かない（実測: 起動時に起きた）。
            // 少し後に、同じ位置のままなら（利用者が動かしていなければ）もう一度、見える位置へ出す
            app::add_timeout3(0.1, move |_| {
                let mut ed = ed.clone();
                if ed.insert_position() == pos {
                    ed.show_insert_position();
                }
            });
        }
    }

    /// 覚えた位置をファイルへ書く（書けなくても編集は止めず、ログに出すだけ）。
    fn save_view_states(&self) {
        let Some(dir) = self.unsaved_dir() else { return };
        // ほかのウィンドウが書いた記録を消さないよう、ディスクの分と重ねてから書く
        let all = viewstate::merged(viewstate::load(&dir), &self.view_states.borrow());
        if let Err(e) = viewstate::save(&dir, &all) {
            log::warn(TAG, &format!("表示位置を保存できませんでした: {e}"));
        }
    }

    /// 未保存のタブの本文を控えに書く（引数なしで起動したウィンドウだけ）。
    /// `force` でなければ、前回書いたときから変わっていないと書かない。
    fn backup_unsaved(&self, force: bool) -> Option<Vec<u64>> {
        if !self.session_owner {
            return None;
        }
        let dir = self.unsaved_dir()?;
        // 前に控えてから本文が変わっていない文書は、本文をコピーせず、前の本文のファイルをそのまま使う（edits で見分ける）
        #[allow(clippy::type_complexity)] // (文書, 控えた時の edits, 前の本文のファイル, 形式) をこの関数の中だけで使う
        let mut docs: Vec<(Rc<Doc>, u64, Option<PathBuf>, Option<unsaved::Format>)> = Vec::new();
        for d in self.docs.borrow().iter() {
            let st = d.st.borrow();
            if !st.dirty || st.loading || st.hex || d.term.borrow().is_some() || d.update.borrow().is_some() || d.buf.length() as usize > unsaved::MAX_TEXT {
                continue;
            }
            let format = (st.nbt.is_none() && !st.region_list).then_some(unsaved::Format { encoding: st.encoding, bom: st.bom, crlf: st.eol == Eol::Crlf });
            docs.push((Rc::clone(d), d.edits.get(), st.path.clone(), format));
        }
        let mut ids: Vec<u64> = docs.iter().map(|(d, ..)| d.id).collect();
        let sig = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            docs.len().hash(&mut h);
            for (d, edits, path, format) in &docs {
                (d.id, edits, path).hash(&mut h);
                format.map(|f| (f.encoding.label(), f.bom, f.crlf)).hash(&mut h);
            }
            h.finish()
        };
        if !force && sig == self.unsaved_sig.get() {
            ids.truncate(unsaved::MAX_ENTRIES);
            return Some(ids);
        }
        let build = |reuse_old: bool| -> (Vec<unsaved::Entry>, Vec<Option<String>>) {
            let files = self.unsaved_files.borrow();
            docs.iter()
                .map(|(d, edits, path, format)| {
                    let old = files.get(&d.id).filter(|(e, _)| reuse_old && e == edits).map(|(_, stem)| stem.clone());
                    let text = if old.is_some() { String::new() } else { d.buf.text() };
                    (unsaved::Entry { path: path.clone(), text, format: *format }, old)
                })
                .unzip()
        };
        let (entries, reuse) = build(true);
        let r = match unsaved::save_reusing(&dir, &entries, &reuse) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && reuse.iter().any(Option::is_some) => {
                let (entries, _) = build(false); // 前の本文が消えていた: 全部書き直す
                unsaved::save_reusing(&dir, &entries, &[])
            }
            r => r,
        };
        match r {
            Ok(stems) => {
                self.unsaved_sig.set(sig);
                *self.unsaved_files.borrow_mut() = docs.iter().zip(&stems).map(|((d, edits, ..), stem)| (d.id, (*edits, stem.clone()))).collect();
                ids.truncate(stems.len());
                Some(ids)
            }
            Err(e) => {
                log::warn(TAG, &format!("未保存の変更を控えられませんでした: {e}"));
                self.unsaved_sig.set(0);
                self.unsaved_files.borrow_mut().clear();
                None
            }
        }
    }

    /// UNSAVED_SECS ごとに控えを書く。
    fn arm_unsaved(self: &Rc<Self>) {
        let u = Rc::clone(self);
        app::add_timeout3(UNSAVED_SECS, move |_| {
            let _ = u.backup_unsaved(false);
            u.arm_unsaved();
        });
    }

    /// 本文つきのタブを置く（未保存の変更の復元と、別のウィンドウから移されたタブで共通）。変更ありの状態で入れる。
    /// 元のファイルがあれば、そのファイルのタブ（開いていればそれ。読込中なら読み込み後）に本文を入れ、無ければ名前の無いタブにする。
    /// 空の名前の無いタブ（変更も中身も無い）があれば、それを使う。戻り値はタブの id。
    fn place_text_tab(self: &Rc<Self>, path: Option<&Path>, text: String, fmt: Option<unsaved::Format>) -> u64 {
        let target = match path {
            Some(p) if p.exists() => Some(self.find_by_path(p).unwrap_or_else(|| {
                let id = self.open_path(p.to_path_buf());
                self.find(id).expect("開いたタブ")
            })),
            _ => None,
        };
        if let Some(d) = target {
            if d.st.borrow().loading {
                *d.pending_restore.borrow_mut() = Some((text, fmt));
            } else {
                put_restored(&d, &text, fmt);
            }
            return d.id;
        }
        let blank = self
            .docs
            .borrow()
            .iter()
            .find(|d| {
                let st = d.st.borrow();
                st.path.is_none() && !st.dirty && !st.loading && d.buf.length() == 0 && d.pending_restore.borrow().is_none()
            })
            .cloned();
        let d = blank.unwrap_or_else(|| self.new_doc());
        put_restored(&d, &text, fmt); // 変更として入れる（未保存の印が付く）
        if let Some(p) = path {
            log::warn(TAG, &format!("unsaved: 元のファイルが無いため、名前の無いタブにしました: {}", log::file_name(&p.to_string_lossy())));
        }
        d.id
    }

    /// ほかの起動と連絡する待ち受けを始める。場所が決められない・待ち受けられないときは、連絡なしで動く。
    fn start_ipc(&self) {
        let Some(dir) = self.unsaved_dir() else {
            ipc::release_start_lock();
            return;
        };
        let tx = self.tx;
        match ipc::Server::start(&dir, move |req| {
            tx.send(Msg::Ipc(req));
            app::awake();
        }) {
            Ok(s) => *self.ipc.borrow_mut() = Some(s),
            Err(e) => log::warn(TAG, &format!("ipc: 待ち受けを始められませんでした（ファイルは、ウィンドウごとに別に開きます）: {e}")),
        }
        ipc::release_start_lock();
    }

    fn touch_ipc(&self) {
        if let Some(s) = self.ipc.borrow().as_ref() {
            s.touch();
        }
    }

    /// ウィンドウを前に出す（最小化されていれば戻す）。
    fn raise_window(&self) {
        self.win.clone().show();
    }

    /// 画面の座標が、このウィンドウの中か。
    fn contains_screen_point(&self, x: i32, y: i32) -> bool {
        self.win.shown() && tabs::point_in(x, y, self.win.x_root(), self.win.y_root(), self.win.w(), self.win.h())
    }

    /// 別のウィンドウからの依頼を処理して、答えを返す。待たせた側が諦めた依頼は、何もしない。
    fn on_ipc(self: &Rc<Self>, req: ipc::Request) {
        if req.cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let ipc::Request { cmd, reply, .. } = req;
        let r = match cmd {
            ipc::Cmd::Raise => {
                self.raise_window();
                ipc::Reply::Ok
            }
            ipc::Cmd::Open(paths) => {
                self.open_paths(paths);
                self.raise_window();
                ipc::Reply::Ok
            }
            ipc::Cmd::Hit(x, y) => {
                if self.contains_screen_point(x, y) { ipc::Reply::Yes } else { ipc::Reply::No }
            }
            ipc::Cmd::Adopt(tab) => {
                self.adopt_tab(tab);
                self.raise_window();
                ipc::Reply::Ok
            }
        };
        let _ = reply.send(r);
    }

    /// 別のウィンドウから移されたタブを受け取る。変更ありなら本文ごと、無ければファイルから開く。
    fn adopt_tab(self: &Rc<Self>, tab: ipc::Tab) {
        let id = match (tab.dirty, tab.path) {
            (true, path) => self.place_text_tab(path.as_deref(), tab.text, None),
            (false, Some(p)) => match self.find_by_path(&p) {
                Some(d) => d.id,
                None => self.open_path(p),
            },
            (false, None) => {
                self.new_tab();
                self.active.get()
            }
        };
        self.activate(id);
        self.refresh_tabs();
        self.persist();
    }

    /// 移せる形のタブを作る。移せないタブ（読込中・HEX など別の書き出し方の文書の未保存の変更）は理由を返す。
    fn tab_for_transfer(&self, d: &Doc) -> Result<ipc::Tab, String> {
        let st = d.st.borrow();
        if st.loading {
            return Err(crate::lang::tr("読み込み中のタブは移せません", "A tab that is still loading cannot be moved").to_string());
        }
        if !st.dirty
            && (st.path.is_some() || d.buf.length() == 0) {
                return Ok(ipc::Tab { path: st.path.clone(), dirty: false, text: String::new() });
            }
        if st.hex || st.meta_of.is_some() || st.arch_of.is_some() || st.chunk_of.is_some() || st.region_list {
            return Err(crate::lang::tr("未保存の変更があるこの種類のタブは移せません（先に保存してください）", "This kind of tab has unsaved changes and cannot be moved (save it first)").to_string());
        }
        if d.buf.length() as usize > ipc::MAX_TEXT {
            return Err(crate::lang::tr("大きすぎて移せません", "Too large to move").to_string());
        }
        Ok(ipc::Tab { path: st.path.clone(), dirty: true, text: d.buf.text() })
    }

    /// タブをウィンドウの外へ落とした: その下に別の NeoNote のウィンドウがあれば、そこへタブを移す。
    /// 何も無い所なら、新しいウィンドウを起動してそこへ移す（タブが 1 つだけなら、窓を増やす意味が無いので何もしない）。
    fn detach_tab(self: &Rc<Self>, id: u64, x: i32, y: i32) {
        self.refresh_tabs(); // 動かしていた間の落とし先の印を消す
        let Some(d) = self.find(id) else { return };
        let Some(dir) = self.unsaved_dir() else { return };
        let peer = match ipc::peers(&dir, std::process::id()).into_iter().find(|p| p.hit(x, y)) {
            Some(p) => p,
            None if self.docs.borrow().len() > 1 => match self.tab_for_transfer(&d) {
                Ok(tab) if !tab.dirty && tab.path.is_some() => {
                    // 保存済みのファイル: 新しいウィンドウでそのファイルを開けば足りる
                    let path = tab.path.clone().unwrap_or_default();
                    match std::env::current_exe().and_then(|exe| std::process::Command::new(exe).arg("--new-window").arg("--").arg(&path).spawn()) {
                        Ok(_) => self.remove_doc(id),
                        Err(e) => log::warn(TAG, &format!("新しいウィンドウを開けませんでした: {e}")),
                    }
                    return;
                }
                Ok(_) => match self.spawn_window_peer(&dir) {
                    Some(p) => p,
                    None => {
                        self.flash(crate::lang::tr("新しいウィンドウを開けませんでした", "Could not open a new window"));
                        return;
                    }
                },
                Err(e) => {
                    self.flash(&e);
                    return;
                }
            },
            None => return,
        };
        let tab = match self.tab_for_transfer(&d) {
            Ok(t) => t,
            Err(e) => {
                self.flash(&e);
                return;
            }
        };
        match peer.adopt(&tab) {
            Ok(()) => {
                log::info(TAG, &format!("tab moved to pid {}", peer.pid));
                // 前面を取る権利は操作しているこちらにあるので、渡した相手の窓をこちらから前に出す
                platform::bring_process_window_to_front(peer.pid);
                self.remove_doc(id); // 確認なし（変更は相手へ渡した）。最後のタブなら、このウィンドウは閉じる
                let _ = self.backup_unsaved(false);
            }
            Err(e) => {
                log::warn(TAG, &format!("tab move failed: {e}"));
                self.flash(crate::lang::tr("タブを移せませんでした", "Could not move the tab"));
            }
        }
    }

    /// 空の新しいウィンドウを起動し、待ち受けを始めるまで待って（最大 5 秒）、その相手を返す。
    fn spawn_window_peer(&self, dir: &Path) -> Option<ipc::Peer> {
        let child = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).arg("--new-window").spawn()).ok()?;
        let pid = child.id();
        let begin = std::time::Instant::now();
        while begin.elapsed() < std::time::Duration::from_secs(5) {
            if let Some(p) = ipc::peers(dir, std::process::id()).into_iter().find(|p| p.pid == pid) {
                return Some(p);
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        log::warn(TAG, "新しいウィンドウが応答しませんでした");
        None
    }

    /// 新しいウィンドウを開く（別のプロセスを `--new-window` で起動する）。
    fn new_window(&self) {
        let r = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).arg("--new-window").spawn());
        if let Err(e) = r {
            log::warn(TAG, &format!("新しいウィンドウを開けませんでした: {e}"));
            self.flash(crate::lang::tr("新しいウィンドウを開けませんでした", "Could not open a new window"));
        }
    }

    /// 前回の未保存の変更を戻す。元のファイルがあるタブは読み込み後に本文を差し替え、無ければ名前の無いタブにする。
    /// 戻したタブの数と、最初に戻したタブ。
    fn restore_unsaved(self: &Rc<Self>) -> (usize, Option<u64>) {
        let Some(dir) = self.unsaved_dir() else { return (0, None) };
        let entries = unsaved::load(&dir);
        let n = entries.len();
        let mut first = None;
        for e in entries {
            let id = self.place_text_tab(e.path.as_deref(), e.text, e.format);
            first.get_or_insert(id);
        }
        if n > 0 {
            log::info(TAG, &format!("unsaved: {n} tabs restored"));
        }
        (n, first)
    }

    /// 前回の終了時に開いていたタブを開き直す（引数なしで起動したときだけ）。無くなったファイルは飛ばす。
    /// 表示するのは、前回表示していたタブ（無ければ最初のタブ）。
    fn restore_session(self: &Rc<Self>, cfg: &config::Config) {
        let mut ids = Vec::new();
        let mut active = None;
        let mut missing = 0;
        for p in &cfg.session {
            if self.is_config_file(p) {
                continue;
            }
            if !p.exists() {
                missing += 1;
                log::warn(TAG, &format!("session: 見つからないため飛ばしました: {}", log::file_name(&p.to_string_lossy())));
                continue;
            }
            let id = self.open_path(p.clone());
            if cfg.session_active.as_deref().is_some_and(|a| document::same_file(a, p)) {
                active = Some(id);
            }
            ids.push(id);
        }
        let (restored, first_restored) = self.restore_unsaved();
        self.refresh_tabs();
        if let Some(id) = active.or_else(|| ids.first().copied()).or(first_restored) {
            self.activate(id);
        }
        if restored > 0 {
            self.flash(&if crate::lang::is_en() { format!("Restored {restored} unsaved tabs") } else { format!("未保存のタブを {restored} 件復元しました") });
        } else if !ids.is_empty() {
            log::info(TAG, &format!("session: {} tabs restored ({missing} missing)", ids.len()));
            self.flash(&if missing > 0 { if crate::lang::is_en() { format!("Restored {} tabs ({missing} missing)", ids.len()) } else { format!("{} 件のタブを復元しました（{missing} 件は見つかりませんでした）", ids.len()) } } else { if crate::lang::is_en() { format!("Restored {} tabs", ids.len()) } else { format!("{} 件のタブを復元しました", ids.len()) } });
        }
    }

    fn on_loaded(&self, id: u64, path: PathBuf, result: Result<(document::Loaded, Eol), String>) {
        let Some(d) = self.find(id) else { return }; // 読込中にタブが閉じられた
        match result {
            Ok((loaded, eol)) => {
                let path_for_view = path.clone();
                let text = loaded.text;
                if self.is_active(&d) {
                    self.apply_wrap_for(text.len() as i32);
                }
                // 大きな文書は、先頭だけ先に出して、残りを少しずつ足す（画面を止めない）。前回の未保存の変更を戻すときは一度に入れる
                let progressive = !loaded.hex && text.len() > PROGRESSIVE_MIN && d.pending_restore.borrow().is_none();
                let head_end = if progressive { split_at_line(&text, PROGRESSIVE_HEAD) } else { text.len() };
                self.set_text_quiet(&d, &text[..head_end]);
                log::info(
                    TAG,
                    &format!("encoding: {}{}{}", loaded.encoding.label(), if loaded.bom { " (BOM)" } else { "" }, if loaded.auto { " [auto]" } else { "" }),
                );
                let mut st = d.st.borrow_mut();
                st.loading = false;
                st.loading_path = None;
                st.dirty = false;
                st.path = Some(path.clone());
                st.encoding = loaded.encoding;
                st.bom = loaded.bom;
                st.hex = loaded.hex;
                st.hex_truncated = loaded.truncated;
                st.nbt = loaded.nbt;
                st.region_list = loaded.region;
                st.chunk_of = None;
                st.unread = loaded.unread;
                st.auto = loaded.auto;
                st.chars = if loaded.hex { hex::byte_count(&text) } else { document::char_count(&text) };
                st.eol = eol;
                st.stamp = loaded.stamp;
                st.conflict_noted = false;
                drop(st);
                if progressive {
                    d.st.borrow_mut().loading = true; // 保存・自動保存・タブの移動などは、足し終えるまで受け付けない
                    *d.tail.borrow_mut() = Some((text, head_end));
                    self.tx.send(Msg::AppendTail(d.id));
                }
                let after = d.after_load.get();
                let pending = d.pending_restore.borrow_mut().take();
                if let Some((t, fmt)) = pending {
                    put_restored(&d, &t, fmt); // 前回の未保存の変更（未保存の印が付く）
                }
                if after.is_none() {
                    self.restore_view(&d, &path, loaded.hex);
                } else if !progressive {
                    self.place_after_load(&d);
                }
                self.remember_recent(path);
                self.refresh_tabs();
                self.refresh_title_if_active(&d);
                if self.is_active(&d) {
                    self.refresh_find();
                }
                // pdf は HEX や文字化けで読むより文字で見たいので、自動判定で開いたときは Preview で始める
                if loaded.auto && matches!(viewmode::kind_of(Some(&path_for_view)), viewmode::Kind::Book | viewmode::Kind::Doc | viewmode::Kind::Pdf | viewmode::Kind::Image | viewmode::Kind::Audio | viewmode::Kind::Video | viewmode::Kind::Font) {
                    self.set_preview_for(&d, true);
                }
                // Markdown は、Format が Auto なら Markdown の表示で始める（編集は Format の Text で）
                // （行を指して開いた時と、読み直した時は、Text のまま。読み直す前が Preview なら preview_after_load で戻る）
                if after.is_none() && !loaded.hex && d.format_auto.get() && d.preview_as.get().is_none() && self.view_kind(&d) == viewmode::Kind::Markdown {
                    self.set_preview_for(&d, true);
                }
                if d.preview_after_load.replace(false) && !loaded.hex {
                    self.set_preview_for(&d, true);
                }
                if loaded.truncated {
                    log::warn(TAG, "HEX: 上限を超えたため先頭だけ読みました（保存は無効）");
                    let mib = hex::MAX_BYTES / 1024 / 1024;
                    self.flash(&if crate::lang::is_en() { format!("Large file: showing the first {mib} MiB in HEX (saving is disabled)") } else { format!("大きいファイルのため、先頭の {mib} MiB だけを HEX で表示（保存は無効）") });
                }
            }
            Err(msg) => {
                log::error(TAG, &format!("読込に失敗: {}", msg.replace('\n', " / ")));
                {
                    let mut st = d.st.borrow_mut();
                    st.loading = false;
                    st.loading_path = None; // 現在のファイルとその内容はそのまま残す
                }
                d.preview_after_load.set(false);
                if let Some(AfterLoad::Keep(_)) = d.after_load.take() {
                    self.refresh_tabs();
                    self.refresh_title();
                    self.flash(crate::lang::tr("読み直せませんでした", "Could not reload"));
                    return;
                }
                // 読み込み後に入れるはずだった未保存の本文は、捨てずにこのタブへ入れる（変更ありの名前の無いタブとして残る）
                // （読めていれば読んだ本文をこれで置き換えていたので、今の本文を置き換えても同じ）
                let pending = d.pending_restore.borrow_mut().take();
                if let Some((t, fmt)) = pending {
                    put_restored(&d, &t, fmt);
                }
                // 開くために作った（まだ何も入っていない）タブは、失敗したら閉じる。最後の 1 つは残す。
                if d.is_pristine() && self.docs.borrow().len() > 1 {
                    self.remove_doc(id);
                } else {
                    self.refresh_tabs();
                }
                self.refresh_title(); // モーダルなダイアログの間に "Loading..." を残さない
                confirm::alert(&if crate::lang::is_en() { format!("Could not open the file.\n\n{msg}") } else { format!("ファイルを開けませんでした。\n\n{msg}") });
            }
        }
        self.refresh_title();
    }

    /// フォルダ・zip の一覧が読めた。本文は空のまま、Preview（階層ツリー）で見せる。
    fn on_scan_progress(&self, id: u64, n: usize) {
        let Some(d) = self.find(id) else { return };
        {
            let mut st = d.st.borrow_mut();
            if !st.loading {
                return;
            }
            st.loading_count = n;
        }
        self.refresh_title_if_active(&d);
    }

    fn on_archive(&self, id: u64, path: PathBuf, result: Result<ArchiveLoaded, String>, phase: ArchivePhase) {
        let Some(d) = self.find(id) else { return };
        if phase == ArchivePhase::Refreshed {
            self.on_archive_refreshed(&d, &path, result);
            return;
        }
        match result {
            Ok(ArchiveLoaded { entries, map, tree }) => {
                let skipped = d.scan.borrow().as_ref().map_or(0, |c| c.skipped.load(std::sync::atomic::Ordering::Relaxed));
                log::info(TAG, &format!("archive: {} ({} entries, {skipped} skipped, {} KiB)", log::file_name(&path.to_string_lossy()), entries.len(), entries.heap_bytes() / 1024));
                self.set_text_quiet(&d, "");
                let key = entries.id();
                *d.archive.borrow_mut() = Some(entries);
                *d.map_tree.borrow_mut() = Some((key, Rc::new(map)));
                *d.arch_tree.borrow_mut() = Some((key, Rc::new(tree)));
                *self.arch_content.borrow_mut() = None; // 一覧が変わったので、本文の検索結果は捨てる
                // 開いた時に一度だけ、Alt と同じ左右の欄を開く（面積図があることに気づけるように）。固定中はそのまま。Alt で閉じる
                if self.is_active(&d) && !self.side_pinned.get() && !self.alt_open.get() {
                    self.alt_open.set(true);
                    self.update_gutter();
                    self.update_side();
                }
                {
                    let mut st = d.st.borrow_mut();
                    st.loading = false;
                    st.loading_path = None;
                    st.loading_count = 0;
                    st.dirty = false;
                    st.path = Some(path.clone());
                    st.hex = false;
                    st.hex_truncated = false;
                    st.auto = true;
                    st.chars = 0;
                    st.stamp = None;
                    st.conflict_noted = false;
                }
                self.remember_recent(path);
                self.refresh_tabs();
                self.set_preview_for(&d, true);
                if phase == ArchivePhase::Cached && self.is_active(&d) {
                    self.flash(crate::lang::tr("前回の一覧を表示しています。最新にしています…", "Showing the last listing. Updating…"));
                } else if skipped > 0 && self.is_active(&d) {
                    // 権限の無いフォルダ（ドライブ全体を開いた時など）は飛ばしたことを知らせる
                    self.flash(&if crate::lang::is_en() { format!("Skipped {skipped} unreadable folders or items") } else { format!("読めないフォルダ・項目を {skipped} 件飛ばしました") });
                }
                self.refresh_title_if_active(&d);
                if self.is_active(&d) {
                    // 一覧の本文は空で、空のタブと見分けが付かないので、右パネル（面積図）を必ず作り直す
                    self.side_key.set((0, -1, false, 0));
                    self.refresh_side();
                }
            }
            Err(msg) => {
                log::error(TAG, &format!("一覧の読込に失敗: {}", msg.replace('\n', " / ")));
                {
                    let mut st = d.st.borrow_mut();
                    st.loading = false;
                    st.loading_path = None;
                }
                if d.is_pristine() && self.docs.borrow().len() > 1 {
                    self.remove_doc(id);
                } else {
                    self.refresh_tabs();
                }
                self.refresh_title();
                confirm::alert(&if crate::lang::is_en() { format!("Could not open the folder.\n\n{msg}") } else { format!("フォルダを開けませんでした。\n\n{msg}") });
            }
        }
        self.refresh_title();
    }

    /// 保存しておいた一覧を出した後に、最新の一覧が届いた: 同じフォルダを出しているなら、開き方を保ったまま差し替える。
    fn on_archive_refreshed(&self, d: &Rc<Doc>, path: &Path, result: Result<ArchiveLoaded, String>) {
        let showing = {
            let st = d.st.borrow();
            !st.loading && st.path.as_deref() == Some(path)
        } && d.archive.borrow().is_some();
        if !showing {
            return; // その間に別のファイルを開いた・閉じた
        }
        match result {
            Ok(ArchiveLoaded { entries, map, tree }) => {
                log::info(TAG, &format!("archive refreshed: {} ({} entries)", log::file_name(&path.to_string_lossy()), entries.len()));
                if self.is_active(d) && self.nbt_tree.tree.visible() && d.preview.get() {
                    *d.tree_open.borrow_mut() = Some(self.nbt_tree.open_paths()); // 開いていたフォルダはそのまま
                }
                let n = entries.len();
                let key = entries.id();
                *d.archive.borrow_mut() = Some(entries);
                *d.map_tree.borrow_mut() = Some((key, Rc::new(map)));
                *d.arch_tree.borrow_mut() = Some((key, Rc::new(tree)));
                *self.arch_content.borrow_mut() = None;
                if self.is_active(d) {
                    self.apply_view(d); // 一覧の木・面積図・Preview を、新しい一覧で作り直す
                    self.side_key.set((0, -1, false, 0));
                    self.refresh_side();
                    self.flash(&if crate::lang::is_en() { format!("Updated to the latest listing ({} items)", group_digits(n)) } else { format!("一覧を最新にしました（{} 項目）", group_digits(n)) });
                }
            }
            Err(e) => {
                log::error(TAG, &format!("一覧を最新にできませんでした: {}", e.replace('\n', " / ")));
                if self.is_active(d) {
                    self.flash(crate::lang::tr("一覧を最新にできませんでした（前回の一覧のままです）", "Could not update the listing (showing the last one)"));
                }
            }
        }
    }

    fn refresh_title_if_active(&self, d: &Doc) {
        if self.is_active(d) {
            self.refresh_title();
        }
    }

    /// 保存 / 破棄 / キャンセルの3択（表示中の文書について）。続行してよければ true。
    /// 閉じると本当に失う変更があるか。名前の無いタブは空白だけなら無い。
    /// ファイルのタブは、保存したときに書かれる中身が今のファイルと同じなら無い（打ってから元に戻したなど）。
    fn would_lose(&self, d: &Doc) -> bool {
        // ターミナルのタブと新しい版の知らせのタブは、閉じても失って困る物ではない（保存を聞かない）
        if d.term.borrow().is_some() || d.update.borrow().is_some() {
            return false;
        }
        let st = d.st.borrow();
        if !st.dirty {
            return false;
        }
        let text = d.buf.text();
        let Some(path) = st.path.as_deref() else { return !text.trim().is_empty() };
        if st.hex || st.meta_of.is_some() || st.arch_of.is_some() || st.chunk_of.is_some() || text.len() > unsaved::MAX_TEXT {
            return true; // 書き出し方が違う文書・大きな文書は、比べずに確かめる
        }
        let text = if st.eol == Eol::Crlf { eol::lf_to_crlf(&text) } else { text };
        let encoded = document::encode_for_save(&text, st.encoding, st.bom);
        encoded.lossy_count > 0
            || std::fs::metadata(path).map_or(true, |m| m.len() != encoded.bytes.len() as u64) // 大きさが違えば読むまでもない
            || std::fs::read(path).map_or(true, |disk| disk != encoded.bytes)
    }

    fn confirm_discard(&self) -> bool {
        let name = self.doc().st.borrow().path.as_deref().map_or_else(|| crate::lang::tr("無題", "Untitled").to_string(), |p| log::file_name(&p.to_string_lossy()).to_string());
        self.confirm_discard_msg(&if crate::lang::is_en() { format!("\"{name}\" has unsaved changes.") } else { format!("「{name}」の変更が保存されていません。") })
    }

    fn confirm_discard_msg(&self, msg: &str) -> bool {
        if !self.would_lose(&self.doc()) {
            return true;
        }
        match confirm::choice(msg, crate::lang::tr("キャンセル", "Cancel"), crate::lang::tr("保存", "Save"), crate::lang::tr("破棄", "Discard")) {
            Some(1) => self.save(false),
            Some(2) => true,
            _ => false,
        }
    }

    // ---- 保存 ----

    /// 保存（表示中の文書）。成功したら true。`as_new` なら保存先を選び直す。
    /// 画像のメタデータの文書を保存する: 画像を読み直し、メタデータの部分だけ差し替えて書き戻す。
    fn save_meta(&self, d: &Rc<Doc>, img: PathBuf) -> bool {
        let audio = audiometa::supports(&img);
        if audio {
            self.release_player_for(&img);
        }
        let r = document::read_capped(&img, document::MAX_TEXT_BYTES).and_then(|b| {
            let text = d.buf.text();
            if audio {
                let patch = audiometa::write(&b, &text)?;
                write_audio_patch(&img, &b, &patch).map_err(|e| format!("{}\n{e}", img.display()))
            } else {
                let out = imgmeta::write(&b, &text)?;
                write_user(&img, &out).map_err(|e| format!("{}\n{e}", img.display()))
            }
        });
        match r {
            Ok(()) => {
                if audio {
                    self.refresh_audio_views(&img);
                }
                log::info(TAG, &format!("metadata saved: {}", log::file_name(&img.to_string_lossy())));
                d.st.borrow_mut().dirty = false;
                self.refresh_tabs();
                self.refresh_title();
                self.flash(crate::lang::tr("メタデータを保存しました", "Metadata saved"));
                true
            }
            Err(e) => {
                log::warn(TAG, &format!("metadata save failed: {}", e.replace('\n', " / ")));
                confirm::alert(&if crate::lang::is_en() { format!("Could not save the metadata.\n\n{e}") } else { format!("メタデータを保存できませんでした。\n\n{e}") });
                false
            }
        }
    }

    /// 画像のメタデータを、文字の新しいタブで開く（PNG の tEXt / iTXt、JPEG のコメント）。
    /// ショートカット（.lnk）のリンク先を、新しいタブで開く（フォルダは一覧で）。
    fn open_lnk_target(self: &Rc<Self>) {
        use crate::neo::lnkfile;
        let Some(path) = self.doc().st.borrow().path.clone() else { return };
        let target = std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| lnkfile::parse(&b)).map(|l| lnkfile::resolve_target(&path, &l));
        match target {
            Ok(Some(t)) if t.exists() => {
                self.open_path(t);
            }
            Ok(Some(t)) => confirm::alert(&if crate::lang::is_en() { format!("The link target was not found.

{}", t.display()) } else { format!("リンク先が見つかりません。

{}", t.display()) }),
            Ok(None) => confirm::alert(crate::lang::tr("このショートカットには、開けるリンク先がありません（特別なフォルダなど）。", "This shortcut has no target that can be opened (special folder, etc.).")),
            Err(e) => confirm::alert(&e),
        }
    }

    /// 開いている NBT が Minecraft の地図（map_N.dat）なら、その色の番号。
    fn map_colors(&self) -> Option<Vec<u8>> {
        let root = nbt::from_snbt(&self.doc().buf.text()).ok()?;
        crate::neo::mapart::colors_of(&root)
    }

    /// 地図（map_N.dat）の絵を PNG にして、新しいタブで開く（`cache/map` に書く）。
    fn view_mc_map(self: &Rc<Self>) {
        let Some(colors) = self.map_colors() else { return };
        let stem = self.doc().st.borrow().path.as_deref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "map".into());
        let dir = platform::cache_dir("map");
        let file = dir.join(format!("{stem}.png"));
        let written = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&file, crate::neo::mapart::to_png(&colors, 4)));
        match written {
            Ok(()) => {
                self.open_path(file);
            }
            Err(e) => confirm::alert(&if crate::lang::is_en() { format!("Could not make the image.\n\n{e}") } else { format!("絵を作れませんでした。\n\n{e}") }),
        }
    }

    /// 開いている画像を Minecraft の地図（map_N.dat）にする。枚数 → 減色 → 番号 → 保存先 の順に聞き、渡すコマンドをクリップボードへ写す。
    fn save_mc_map(self: &Rc<Self>) {
        use crate::neo::mapart;
        let en = crate::lang::is_en();
        let Some(path) = self.doc().st.borrow().path.clone() else { return };
        let Some((rgba, w, h)) = document::read_capped(&path, IMAGE_READ_MAX).ok().and_then(|b| crate::ui::mapthumb::decode_full(&b)).map(|p| (p.rgba, p.w, p.h)) else {
            self.flash(crate::lang::tr("画像を読めませんでした", "Could not read the image"));
            return;
        };
        // 1. 枚数（縦横比に近い既定を勧める）
        let suggest = if w >= h { format!("{}x1", ((w as f64 / h as f64).round() as usize).clamp(1, mapart::MAX_TILES)) } else { format!("1x{}", ((h as f64 / w as f64).round() as usize).clamp(1, mapart::MAX_TILES)) };
        let prompt = if en { format!("Number of maps (columns x rows, up to {0}x{0}). The image is {w}x{h}.", mapart::MAX_TILES) } else { format!("地図の枚数（横x縦、{0}x{0} まで）。画像は {w}×{h}。", mapart::MAX_TILES) };
        let Some(tiles) = dialog::input_default(&prompt, &suggest) else { return };
        let Some((cols, rows)) = mapart::parse_tiles(&tiles) else {
            self.flash(crate::lang::tr("枚数は「2x1」のように書いてください", "Write the number of maps like \"2x1\""));
            return;
        };
        // 2. 減色
        let dither = match confirm::choice(crate::lang::tr("色の合わせ方", "Color matching"), crate::lang::tr("キャンセル", "Cancel"), crate::lang::tr("誤差拡散（なめらか）", "Dithering (smooth)"), crate::lang::tr("一番近い色（ドット絵向き）", "Nearest color (pixel art)")) {
            Some(1) => true,
            Some(2) => false,
            _ => return,
        };
        // 3. 番号
        let Some(first) = dialog::input_default(crate::lang::tr("最初の地図の番号（map_番号.dat。使っていない番号にする）", "First map number (map_N.dat; use an unused number)"), "0") else { return };
        let count = cols * rows;
        // 最後の番号（first + count - 1）も i32 に収まること（あふれると負の番号や重なった番号のファイルを書く）
        let Some(first) = first.trim().parse::<i32>().ok().filter(|n| *n >= 0 && n.checked_add(count as i32 - 1).is_some()) else {
            self.flash(crate::lang::tr("番号は 0 以上の数で書いてください（大きすぎる番号は使えません）", "Write a number of 0 or more (too large a number cannot be used)"));
            return;
        };
        // 4. 保存先（ワールドの data フォルダ）
        let Some(dir) = self.choose_file(FileDialogType::BrowseDir) else { return };
        let names: Vec<PathBuf> = (0..count).map(|i| dir.join(format!("map_{}.dat", first + i as i32))).collect();
        let existing = names.iter().filter(|p| p.exists()).count();
        if existing > 0 {
            let msg = if en { format!("{existing} of the map files already exist. Overwrite them?") } else { format!("地図のファイルが {existing} 個すでにあります。上書きしますか？") };
            if confirm::choice(&msg, crate::lang::tr("キャンセル", "Cancel"), crate::lang::tr("上書き", "Overwrite"), "") != Some(1) {
                return;
            }
        }
        // 5. 作って書く
        let tiles = match mapart::convert(&rgba, w, h, cols, rows, dither) {
            Ok(t) => t,
            Err(e) => {
                confirm::alert(&e);
                return;
            }
        };
        for (p, t) in names.iter().zip(&tiles) {
            if let Err(e) = document::write_atomic(p, &mapart::map_file(t)) {
                confirm::alert(&if en { format!("Could not save {}.\n\n{e}", p.display()) } else { format!("{} を保存できませんでした。\n\n{e}", p.display()) });
                return;
            }
        }
        let cmds = mapart::give_commands(first, count);
        app::copy(&cmds);
        let last = first + count as i32 - 1;
        let msg = if en {
            format!("Saved map_{first}.dat to map_{last}.dat ({cols}x{rows}); /give commands copied (place them while the world is closed)")
        } else {
            format!("map_{first}.dat〜map_{last}.dat を保存（{cols}x{rows}）。/give をクリップボードへ写しました（ワールドを閉じて置く）")
        };
        self.flash(&msg);
    }

    fn open_meta(self: &Rc<Self>) {
        let Some(img) = self.doc().st.borrow().path.clone() else { return };
        // 同じ画像のメタデータをすでに開いていれば、そのタブへ移る
        let existing = self.docs.borrow().iter().find(|x| x.st.borrow().meta_of.as_deref() == Some(img.as_path())).map(|x| x.id);
        if let Some(id) = existing {
            self.activate(id);
            return;
        }
        let r = document::read_capped(&img, document::MAX_TEXT_BYTES).and_then(|b| {
            if audiometa::supports(&img) {
                audiometa::read(&b).map(|(_, t)| t)
            } else {
                imgmeta::read(&b).map(|(_, t)| t)
            }
        });
        match r {
            Ok(text) => {
                let d = self.new_doc();
                self.set_text_quiet(&d, &text);
                {
                    let mut st = d.st.borrow_mut();
                    st.meta_of = Some(img);
                    st.chars = document::char_count(&text);
                }
                self.activate(d.id);
            }
            Err(e) => confirm::alert(&if crate::lang::is_en() { format!("Could not read the metadata.\n\n{e}") } else { format!("メタデータを読めませんでした。\n\n{e}") }),
        }
    }

    /// フォルダ・zip の名前の一覧（1 行 1 パス）を、文字の新しいタブで開く。編集して保存すると名前を変更する。
    fn open_archive_edit(self: &Rc<Self>) {
        let d = self.doc();
        let Some(root) = d.st.borrow().path.clone() else { return };
        if !archive::can_rename(&root) {
            self.flash(crate::lang::tr("tar・gz は一覧を見るだけです（名前の変更は zip とフォルダだけ）", "tar / gz files can only be listed (renaming works for zip and folders only)"));
            return;
        }
        let Some(entries) = d.archive.borrow().as_ref().map(|l| l.to_vec()) else { return };
        let existing = self.docs.borrow().iter().find(|x| x.st.borrow().arch_of.as_deref() == Some(root.as_path())).map(|x| x.id);
        if let Some(id) = existing {
            self.activate(id);
            return;
        }
        let text = archive::to_edit_text(&entries);
        let nd = self.new_doc();
        self.set_text_quiet(&nd, &text);
        *nd.arch_old.borrow_mut() = entries;
        {
            let mut st = nd.st.borrow_mut();
            st.arch_of = Some(root);
            st.chars = document::char_count(&text);
        }
        self.activate(nd.id);
    }

    /// 名前の一覧を、フォルダ・zip に適用する。成功したら、開いている一覧と編集中の文字も新しい状態にそろえる。
    fn save_archive(&self, d: &Rc<Doc>, root: PathBuf) -> bool {
        let old = d.arch_old.borrow().clone();
        match apply_archive_rename(&d.buf.text(), &root, &old) {
            Ok((n, fresh)) => {
                log::info(TAG, &format!("renamed {n} in {}", log::file_name(&root.to_string_lossy())));
                let viewers: Vec<Rc<Doc>> = self
                    .docs
                    .borrow()
                    .iter()
                    .filter(|x| x.archive.borrow().is_some() && x.st.borrow().path.as_deref().is_some_and(|p| document::same_file(p, &root)))
                    .cloned()
                    .collect();
                for v in viewers {
                    *v.archive.borrow_mut() = Some(std::sync::Arc::new(archive::List::from_vec(fresh.clone())));
                    *self.arch_content.borrow_mut() = None; // 名前が変わったので、本文の検索結果は捨てる
                    if v.preview.get() && self.is_active(&v) {
                        self.render_preview(&v);
                    }
                }
                let text = archive::to_edit_text(&fresh);
                self.set_text_quiet(d, &text);
                *d.arch_old.borrow_mut() = fresh;
                {
                    let mut st = d.st.borrow_mut();
                    st.dirty = false;
                    st.chars = document::char_count(&text);
                }
                self.refresh_tabs();
                self.refresh_title();
                self.flash(&if n == 0 { crate::lang::tr("変更はありません", "No changes").to_string() } else { if crate::lang::is_en() { format!("Renamed {n}") } else { format!("{n} 件の名前を変更しました") } });
                true
            }
            Err(e) => {
                log::warn(TAG, &format!("rename failed: {}", e.replace('\n', " / ")));
                confirm::alert(&if crate::lang::is_en() { format!("Could not rename.\n\n{e}") } else { format!("名前を変更できませんでした。\n\n{e}") });
                false
            }
        }
    }

    /// pdf から取り出した文字を、編集できる新しいタブで開く（元の pdf は変えない。保存は .txt などの別ファイル）。
    fn open_pdf_text(self: &Rc<Self>) {
        let d = self.doc();
        let text = match d.pdf_text.borrow().as_ref() {
            Some(p) => p.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n"),
            None => {
                self.flash(if d.pdf_busy.get() { crate::lang::tr("取り出し中です", "Extracting text...") } else { crate::lang::tr("文字を取り出せていません", "Could not extract text") });
                return;
            }
        };
        let n = self.new_doc();
        self.set_text_quiet(&n, &text);
        n.st.borrow_mut().chars = document::char_count(&text);
        self.activate(n.id);
    }

    /// docx / odt / pptx / odp / epub の文字を、新しいタブに文字として出す（編集用の写し。元のファイルは変えない）。
    fn open_doc_text(self: &Rc<Self>) {
        let d = self.doc();
        let text = match d.doc_text.borrow().as_ref() {
            Some(Ok(t)) => doctext::to_plain(t),
            _ => {
                self.flash(if d.doc_busy.get() { crate::lang::tr("読み込み中です", "Loading...") } else { crate::lang::tr("文字を取り出せていません", "Could not extract text") });
                return;
            }
        };
        let n = self.new_doc();
        self.set_text_quiet(&n, &text);
        n.st.borrow_mut().chars = document::char_count(&text);
        self.activate(n.id);
    }

    /// SNBT の文字を NBT に戻す。書き間違いなら、その場所へカーソルを移して知らせる（None）。
    fn snbt_to_raw(&self, d: &Rc<Doc>) -> Option<Vec<u8>> {
        let file = d.st.borrow().nbt.clone()?;
        let text = d.buf.text();
        match nbt::save_raw(&file, &text) {
            Ok(raw) => Some(raw),
            Err(e) => {
                let at = goto::offset(&text, e.line, Some(e.col)) as i32;
                let mut ed = self.editor.clone();
                ed.set_insert_position(at);
                ed.show_insert_position();
                confirm::alert(&if crate::lang::is_en() { format!("Not saved because the SNBT syntax is wrong.\n{e}") } else { format!("SNBT の書き方が違うため、保存しませんでした。\n{e}") });
                None
            }
        }
    }

    /// NBT のファイル（level.dat など）を、開いたときと同じ包み方（gzip など）で書く。
    fn save_nbt(&self, d: &Rc<Doc>, target: PathBuf) -> bool {
        let Some(raw) = self.snbt_to_raw(d) else { return false };
        let compression = d.st.borrow().nbt.as_ref().map_or(nbt::Compression::Gzip, |f| f.compression);
        match write_user(&target, &nbt::pack(compression, &raw)) {
            Ok(()) => {
                log::info(TAG, &format!("saved NBT: {} ({})", log::file_name(&target.to_string_lossy()), compression.label()));
                self.remember_recent(target.clone());
                {
                    let stamp = document::stamp(&target);
                    let mut st = d.st.borrow_mut();
                    st.path = Some(target);
                    st.dirty = false;
                    st.stamp = stamp;
                    st.conflict_noted = false;
                }
                self.refresh_tabs();
                self.recount();
                self.persist();
                true
            }
            Err(e) => {
                confirm::alert(&if crate::lang::is_en() { format!("Could not save.\n{}\n{e}", target.display()) } else { format!("保存できませんでした。\n{}\n{e}", target.display()) });
                false
            }
        }
    }

    /// リージョンのチャンク 1 つを書き換える（ほかのチャンクはそのまま。ファイルは読み直してから書く）。
    fn save_chunk(&self, d: &Rc<Doc>, region_path: &Path, index: usize) -> bool {
        let Some(raw) = self.snbt_to_raw(d) else { return false };
        let compression = d.st.borrow().nbt.as_ref().map_or(nbt::Compression::Zlib, |f| f.compression);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_secs() as u32);
        let r = document::read_capped(region_path, REGION_READ_MAX)
            .and_then(|b| region::replace_chunk(&b, index, compression, &raw, now))
            .and_then(|out| write_user(region_path, &out).map_err(|e| e.to_string()));
        match r {
            Ok(()) => {
                log::info(TAG, &format!("saved chunk {},{} of {}", index % 32, index / 32, log::file_name(&region_path.to_string_lossy())));
                d.st.borrow_mut().dirty = false;
                self.refresh_tabs();
                self.recount();
                self.flash(crate::lang::tr("チャンクを保存しました", "Chunk saved"));
                true
            }
            Err(e) => {
                confirm::alert(&if crate::lang::is_en() { format!("Could not save the chunk.\n{}\n{e}", region_path.display()) } else { format!("チャンクを保存できませんでした。\n{}\n{e}", region_path.display()) });
                false
            }
        }
    }

    /// チャンクの一覧の今の行のチャンクを、新しいタブで開く（もう開いていれば、そのタブへ）。一覧でなければ false。
    fn open_chunk_at_cursor(self: &Rc<Self>) -> bool {
        let d = self.doc();
        let (is_list, path) = {
            let st = d.st.borrow();
            (st.region_list, st.path.clone())
        };
        let (true, Some(path)) = (is_list, path) else { return false };
        let line = d.buf.line_text(self.editor.insert_position());
        let Some((x, z)) = region::parse_listing_line(&line) else { return true };
        let index = (z * 32 + x) as usize;
        let existing = self.docs.borrow().iter().find(|o| o.st.borrow().chunk_of.as_ref() == Some(&(path.clone(), index))).map(|o| o.id);
        if let Some(id) = existing {
            self.activate(id);
            return true;
        }
        let opened = document::read_capped(&path, REGION_READ_MAX).and_then(|b| {
            let e = region::list(&b)?.into_iter().find(|e| e.index() == index).ok_or(crate::lang::tr("チャンクがありません", "No such chunk"))?;
            let (c, raw) = region::read_chunk(&b, &e)?;
            nbt::open_raw(c, &raw)
        });
        match opened {
            Ok((file, text)) => {
                let n = self.new_doc();
                self.set_text_quiet(&n, &text);
                {
                    let mut st = n.st.borrow_mut();
                    st.nbt = Some(file);
                    st.chunk_of = Some((path, index));
                    st.eol = Eol::Lf;
                    st.chars = document::char_count(&text);
                }
                self.activate(n.id);
            }
            Err(e) => confirm::alert(&if crate::lang::is_en() { format!("Could not open chunk {x},{z}.\n{e}") } else { format!("チャンク {x},{z} を開けませんでした。\n{e}") }),
        }
        true
    }

    fn save(&self, as_new: bool) -> bool {
        if !as_new {
            return self.save_inner(false);
        }
        // 名前を付けて保存は、メタデータ・アーカイブ・チャンクとのつながりを外してから書く。キャンセルや失敗のときは
        // 元に戻す（戻さないと、次の上書き保存が元の画像・zip・リージョンではなく、ふつうの文字として書いてしまう）
        let d = self.doc();
        let saved = {
            let st = d.st.borrow();
            (st.meta_of.clone(), st.arch_of.clone(), st.chunk_of.clone(), st.region_list)
        };
        let ok = self.save_inner(true);
        if !ok {
            let mut st = d.st.borrow_mut();
            (st.meta_of, st.arch_of, st.chunk_of, st.region_list) = saved;
        }
        ok
    }

    fn save_inner(&self, as_new: bool) -> bool {
        let d = self.doc();
        if d.st.borrow().loading {
            return false;
        }
        {
            // 音声・動画・フォントの Preview は本文を読んでいない。空の本文で元のファイルを上書きしないよう、保存を止める
            // （Preview を切っても読み直していなければ同じ。HEX や文字で読み直せば unread は外れる）
            let st = d.st.borrow();
            if st.unread && !st.hex {
                let audio = viewmode::kind_of(st.path.as_deref()) == viewmode::Kind::Audio;
                drop(st);
                if audio {
                    self.flash(crate::lang::tr("音声のプレビューは読み取り専用です（Edit Metadata (text) を使ってください）", "Audio preview is read-only (use Edit Metadata (text))"));
                } else {
                    self.flash(crate::lang::tr("このプレビューは本文を読んでいないため保存できません（HEX で開き直してください）", "This preview has not read the file's contents and cannot be saved (reopen it in HEX)"));
                }
                return false;
            }
        }
        let backup_of = d.st.borrow().backup_of.clone().filter(|_| !as_new && !d.st.borrow().dirty);
        if let Some(target) = backup_of {
            return self.restore_backup(&d, target);
        }
        if as_new {
            let mut st = d.st.borrow_mut();
            st.meta_of = None; // 名前を付けて保存は、ふつうの文字として別ファイルに書く
            st.arch_of = None;
        }
        if d.archive.borrow().is_some() {
            self.flash(crate::lang::tr("フォルダ・zip のプレビューは読み取り専用です（Rename (text) を使ってください）", "Folder / zip preview is read-only (use Rename (text))"));
            return false;
        }
        let arch = d.st.borrow().arch_of.clone();
        if let Some(root) = arch {
            return self.save_archive(&d, root);
        }
        let meta = d.st.borrow().meta_of.clone();
        if let Some(img) = meta {
            return self.save_meta(&d, img);
        }
        let chunk = d.st.borrow().chunk_of.clone();
        if let Some((region, index)) = chunk {
            if !as_new {
                return self.save_chunk(&d, &region, index);
            }
            d.st.borrow_mut().chunk_of = None; // 名前を付けて保存は、チャンクを 1 つの NBT ファイルとして書く
        }
        if d.st.borrow().region_list {
            if !as_new {
                self.flash(crate::lang::tr("チャンクの一覧は保存しません（行で Enter かダブルクリックで、チャンクを開いて編集）", "The chunk list is not saved (press Enter or double-click a row to open and edit the chunk)"));
                return false;
            }
            d.st.borrow_mut().region_list = false;
        }
        let current = d.st.borrow().path.clone();
        let target = match current {
            Some(p) if !as_new => p,
            _ => match self.choose_file(FileDialogType::BrowseSaveFile) {
                Some(p) => p,
                None => return false,
            },
        };
        if self.disk_changed(&d, &target) {
            log::warn(TAG, &format!("changed on disk: {}", log::file_name(&target.to_string_lossy())));
            let msg = crate::lang::tr("このファイルは、開いた後にディスク上で書き換えられています。\nそのまま保存すると、その変更を上書きします。", "This file was changed on disk after it was opened.\nSaving as is will overwrite those changes.");
            // Enter で選ばれる真ん中のボタンは、相手の変更を消さない「別名で保存」にする（Esc はキャンセル）
            match confirm::choice(msg, crate::lang::tr("キャンセル", "Cancel"), crate::lang::tr("別名で保存", "Save As"), crate::lang::tr("上書き保存", "Overwrite")) {
                Some(1) => return self.save(true),
                Some(2) => {}
                _ => return false,
            }
        }
        if d.st.borrow().hex {
            return self.save_hex(&d, target);
        }
        if d.st.borrow().nbt.is_some() {
            return self.save_nbt(&d, target);
        }
        let (enc, bom, eol) = {
            let st = d.st.borrow();
            (st.encoding, st.bom, st.eol)
        };
        let text = if eol == Eol::Crlf { eol::lf_to_crlf(&d.buf.text()) } else { d.buf.text() };
        let mut encoded = document::encode_for_save(&text, enc, bom);
        let mut enc = enc;
        let mut bom = bom;
        if encoded.lossy_count > 0 {
            // 黙って「?」にしない。保存前に必ず確認する。
            let first = encoded.first.as_ref().map(|u| if crate::lang::is_en() { format!(" (first at line {} col {}: \"{}\")", u.line, u.col, u.ch) } else { format!("（最初は {} 行 {} 列の「{}」）", u.line, u.col, u.ch) }).unwrap_or_default();
            let msg = if crate::lang::is_en() { format!("{} characters cannot be saved in {}{}.", encoded.lossy_count, enc.label(), first) } else { format!("{} で表せない文字が {} 個あります{}。", enc.label(), encoded.lossy_count, first) };
            log::warn(TAG, &format!("{} unmappable chars for {}", encoded.lossy_count, enc.label()));
            match confirm::choice(&msg, crate::lang::tr("キャンセル", "Cancel"), crate::lang::tr("UTF-8 に変えて保存", "Save as UTF-8"), crate::lang::tr("? に置き換えて保存", "Save with ? replaced")) {
                Some(1) => {
                    enc = Encoding::Utf8;
                    bom = false;
                    encoded = document::encode_for_save(&text, enc, bom);
                }
                Some(2) => {}
                _ => return false,
            }
        }
        match write_user(&target, &encoded.bytes) {
            Ok(()) => {
                log::info(TAG, &format!("saved: {} ({})", log::file_name(&target.to_string_lossy()), enc.label()));
                self.remember_recent(target.clone());
                if self.is_config_file(&target) {
                    // 設定ファイル自身を保存した: メインループで読み直して反映する
                    self.tx.send(Msg::ConfigSaved);
                    app::awake();
                }
                {
                    let stamp = document::stamp(&target);
                    let mut st = d.st.borrow_mut();
                    st.path = Some(target);
                    st.backup_of = None;
                    st.hits_root = None;
                    st.encoding = enc;
                    st.bom = bom;
                    st.dirty = false;
                    st.stamp = stamp;
                    st.conflict_noted = false;
                }
                self.refresh_tabs();
                self.recount();
                if !self.is_config_file(d.st.borrow().path.as_deref().unwrap_or(Path::new(""))) {
                    self.persist(); // 名前を付けて保存でタブのパスが決まった（session に入れる）
                }
                true
            }
            Err(e) => {
                log::error(TAG, &format!("保存に失敗: {e}"));
                confirm::alert(&if crate::lang::is_en() { format!("Could not save.\n\n{}\n{e}", target.display()) } else { format!("保存できませんでした。\n\n{}\n{e}", target.display()) });
                false
            }
        }
    }

    /// 開いた後に、保存先がディスク上で書き換えられたか（同じファイルへ保存するときだけ）。
    fn disk_changed(&self, d: &Doc, target: &Path) -> bool {
        let st = d.st.borrow();
        match st.path.as_deref() {
            Some(p) if document::same_file(p, target) => document::changed_on_disk(target, st.stamp),
            _ => false,
        }
    }

    /// HEX の編集結果をバイト列として保存する。不正な箇所があれば書かずに、そこへカーソルを移す。
    fn save_hex(&self, d: &Rc<Doc>, target: PathBuf) -> bool {
        if d.st.borrow().hex_truncated {
            confirm::alert(crate::lang::tr("先頭だけを読み込んだファイルなので、保存できません（元のファイルを壊さないため）。", "This file was only partly loaded, so it cannot be saved (to protect the original)."));
            return false;
        }
        let text = d.buf.text();
        let bytes = match hex::parse(&text) {
            Ok(b) => b,
            Err(e) => {
                let mut ed = self.editor.clone();
                ed.set_insert_position(e.offset as i32);
                ed.show_insert_position();
                let _ = ed.take_focus();
                log::warn(TAG, &format!("HEX 不正: {} 行 {} 列", e.line, e.col));
                confirm::alert(&if crate::lang::is_en() { format!("Cannot save. Line {} col {} \"{}\"\n{}.\n(The file was not changed.)", e.line, e.col, e.token, e.reason) } else { format!("保存できません。{} 行 {} 列「{}」\n{}。\n（ファイルは書き換えていません）", e.line, e.col, e.token, e.reason) });
                return false;
            }
        };
        match write_user(&target, &bytes) {
            Ok(()) => {
                log::info(TAG, &format!("saved: {} (HEX, {} bytes)", log::file_name(&target.to_string_lossy()), bytes.len()));
                let pos = self.editor.insert_position();
                {
                    let stamp = document::stamp(&target);
                    let mut st = d.st.borrow_mut();
                    st.path = Some(target);
                    st.dirty = false;
                    st.stamp = stamp;
                    st.conflict_noted = false;
                }
                // オフセットと ASCII 欄を作り直す
                self.set_text_quiet(d, &hex::format(&bytes));
                let mut ed = self.editor.clone();
                ed.set_insert_position(d.buf.utf8_align(pos.min(d.buf.length())));
                self.refresh_tabs();
                self.recount();
                true
            }
            Err(e) => {
                log::error(TAG, &format!("保存に失敗: {e}"));
                confirm::alert(&if crate::lang::is_en() { format!("Could not save.\n\n{}\n{e}", target.display()) } else { format!("保存できませんでした。\n\n{}\n{e}", target.display()) });
                false
            }
        }
    }

    /// ダイアログの初期フォルダ: 表示中のファイルのフォルダ、無ければ ~/Documents。
    fn start_dir(&self) -> Option<PathBuf> {
        self.doc()
            .st
            .borrow()
            .path
            .as_deref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .or_else(document::default_open_dir)
    }

    fn choose_file(&self, kind: FileDialogType) -> Option<PathBuf> {
        let mut dlg = NativeFileChooser::new(kind);
        if kind == FileDialogType::BrowseSaveFile {
            dlg.set_option(FileDialogOptions::SaveAsConfirm);
        }
        if let Some(d) = self.start_dir() {
            let _ = dlg.set_directory(&d);
        }
        dlg.show();
        let p = dlg.filename();
        (!p.as_os_str().is_empty()).then_some(p)
    }

    /// フォルダを選んで、階層ツリーの Preview で開く。
    fn open_folder_dialog(self: &Rc<Self>) {
        if let Some(p) = self.choose_file(FileDialogType::BrowseDir) {
            self.open_paths(vec![p]);
        }
    }

    /// 開くダイアログ（複数選択可）。選んだファイルをそれぞれタブで開く。今のタブは閉じない。
    fn open_dialog(self: &Rc<Self>) {
        // Windows は、フォルダも選べる自前の画面（「フォルダを開く」ボタン付き）
        #[cfg(windows)]
        if let Some(paths) = crate::winopen::open(self.win.raw_handle(), self.start_dir().as_deref(), crate::lang::tr("開く", "Open"), crate::lang::tr("フォルダを開く", "Open folder")) {
            self.open_paths(paths);
            return;
        }
        let mut dlg = NativeFileChooser::new(FileDialogType::BrowseMultiFile);
        if let Some(d) = self.start_dir() {
            let _ = dlg.set_directory(&d);
        }
        dlg.show();
        let files: Vec<PathBuf> = dlg.filenames().into_iter().filter(|p| !p.as_os_str().is_empty()).collect();
        self.open_paths(files);
    }

    /// 文字コードを切り替える。ファイルがあればディスクから読み直す。
    fn change_encoding(&self, enc: Encoding) {
        let d = self.doc();
        {
            let st = d.st.borrow();
            if st.loading || (!st.hex && !st.auto && st.encoding == enc) {
                return;
            }
        }
        let path = d.st.borrow().path.clone();
        match path {
            None => {
                {
                    let mut st = d.st.borrow_mut();
                    st.encoding = enc;
                    st.bom = enc.wants_bom(); // 新しい文書で UTF-16 を選んだら、向きが分かるように BOM を付けて保存する
                    st.auto = false;
                }
                self.refresh_title();
            }
            Some(p) => {
                if self.confirm_discard_msg(crate::lang::tr("文字コードを切り替えるとディスクから読み直します。\n変更を保存しますか？", "Changing the encoding reloads the file from disk.\nSave your changes?")) {
                    self.load_into(&d, p, Some(Mode::Text(enc)));
                }
            }
        }
    }

    /// 表示中の文書の Preview の有無に合わせて、編集領域とプレビューのどちらかを出す。
    /// SNBT として編集している NBT の文書か（HEX で開き直したものは違う）。
    fn is_nbt_doc(&self, d: &Rc<Doc>) -> bool {
        let st = d.st.borrow();
        st.nbt.is_some() && !st.hex
    }

    /// NBT の木を本文（SNBT）から作り直す。書き間違いがあれば、その知らせを出す。
    fn render_nbt_tree(&self, d: &Rc<Doc>, select: Option<&[Seg]>) {
        self.nbt_tree.restyle(self.font.get(), self.size.get());
        match nbt::from_snbt(&d.buf.text()) {
            Ok(root) => self.nbt_tree.show(&root, d.tree_open.borrow().as_ref(), select),
            Err(e) => self.nbt_tree.show_message(&if crate::lang::is_en() { format!("Cannot show as a tree because the SNBT syntax is wrong (fix it in Text): {e}") } else { format!("SNBT の書き方が違うため、木で表示できません（Text で直してください）: {e}") }),
        }
    }

    /// 一覧の木の項目の、一覧の中の相対パスとフォルダか。見出しなど道筋を持たない行は None。
    fn archive_item(&self, it: &fltk::tree::TreeItem) -> Option<(String, bool)> {
        let path = self.nbt_tree.path_of(it)?;
        let rel = path.iter().map(|s| if let Seg::Key(k) = s { k.as_str() } else { "" }).collect::<Vec<_>>().join("/");
        let d = self.doc();
        let entries = d.archive.borrow();
        let prefix = format!("{rel}/");
        let mut is_dir = false;
        entries.as_ref()?.visit(&mut |p, d, _, _| {
            is_dir = (d && p.trim_end_matches('/') == rel) || p.starts_with(&prefix);
            !is_dir
        });
        Some((rel, is_dir))
    }

    /// フォルダ・zip・ディスクイメージの一覧の項目を、開けるファイルにする。tar 系は目録しか読めないので None。
    /// zip とイメージの中のファイルは、一時フォルダへ読み取り専用で取り出す（元の zip・イメージには書き戻さない）。
    fn archive_file(root: &Path, rel: &str) -> Option<Result<PathBuf, String>> {
        if root.is_dir() {
            Some(Ok(rel.split('/').fold(root.to_path_buf(), |p, c| p.join(c))))
        } else if let Some(kind) = archive::image_kind(root) {
            Some(archive::image_extract(root, kind, rel))
        } else if archive::is_zip_path(root) {
            Some(archive::zip_extract(root, rel))
        } else {
            None
        }
    }

    /// 一覧のファイルを NeoNote で開く（右パネルの「NeoNote で開く」と同じ）。開けない種類の一覧なら false。
    fn open_archive_file(self: &Rc<Self>, rel: &str) -> bool {
        let Some(root) = self.doc().st.borrow().path.clone() else { return false };
        match Self::archive_file(&root, rel) {
            Some(Ok(p)) => self.open_paths(vec![p]),
            Some(Err(e)) => confirm::alert(&format!("{rel}\n{e}")),
            None => return false,
        }
        true
    }

    /// 面積図の四角の簡単なプレビュー（乗せた・押した）。フォルダは中の大きい順、文字のファイルは先頭の数行、画像は縮小。
    /// zip の中のファイルの中身は、押したときだけ読む（乗せるたびに zip 全体を読まないため）。tar・ext は名前と大きさだけ。
    fn side_peek(&self, cell: Option<(String, bool)>, clicked: bool) {
        use crate::neo::entrypeek;
        let Some((rel, is_dir)) = cell else {
            if self.side_peeking.replace(false) {
                peekwin::hide();
            }
            return;
        };
        self.peek_at.set(None);
        self.side_peeking.set(true);
        let d = self.doc();
        let Some(root) = d.st.borrow().path.clone() else { return };
        let entries = d.archive.borrow();
        let Some(entries) = entries.as_ref() else { return };
        let entries: &archive::List = entries;
        let rel = rel.trim_end_matches('/').to_string();
        let under = format!("{rel}/");
        let mut size: u64 = 0;
        entries.visit(&mut |p, d, s, _| {
            if !d && (p == rel || p.starts_with(&under)) {
                size += s;
            }
            true
        });
        let title = format!("{}  {}", rel, archive::human_size(size));
        let (mx, my) = app::get_mouse();
        let lines = |l: Vec<String>| peekwin::Content::Lines { title: title.clone(), lines: l };
        let en = crate::lang::is_en();
        let content = if is_dir {
            let (kids, files) = entrypeek::dir_children(entries, &rel);
            let mut l: Vec<String> = kids.iter().take(entrypeek::MAX_LINES - 1).map(|(n, s, dir)| format!("{:>9}  {}{}", archive::human_size(*s), n, if *dir { "/" } else { "" })).collect();
            let more = kids.len().saturating_sub(l.len());
            l.push(match (en, more) {
                (true, 0) => format!("{files} files"),
                (true, m) => format!("{files} files, {m} more items"),
                (false, 0) => format!("ファイル {files} 個"),
                (false, m) => format!("ファイル {files} 個（ほか {m} 項目）"),
            });
            lines(l)
        } else {
            let full = rel.split('/').fold(root.clone(), |p, c| p.join(c));
            let head: Option<Vec<u8>> = if root.is_dir() {
                if imagefile::is_image_path(&full) {
                    peekwin::show(mx, my, peekwin::Content::Image(full, title));
                    return;
                }
                use std::io::Read;
                std::fs::File::open(&full).ok().and_then(|f| {
                    let mut b = Vec::new();
                    f.take(entrypeek::HEAD_BYTES as u64).read_to_end(&mut b).ok().map(|_| b)
                })
            } else if clicked && archive::is_zip_path(&root) {
                archive::read_entry_file(&root, &rel, 1 << 20).ok()
            } else if let Some(kind) = archive::image_kind(&root) {
                // ディスクイメージは必要な所だけ読むので、乗せただけでも先頭を読む。画像は取り出して縮小を出す
                if imagefile::is_image_path(Path::new(&rel)) && size <= 16 << 20 {
                    if let Ok(p) = archive::image_extract(&root, kind, &rel) {
                        peekwin::show(mx, my, peekwin::Content::Image(p, title));
                        return;
                    }
                }
                if size > entrypeek::HEAD_BYTES as u64 * 128 {
                    // 大きなファイルは丸ごと読むことになるので、押したときだけ
                    clicked.then(|| archive::image_read(&root, kind, &rel, 64 << 20).ok()).flatten()
                } else {
                    archive::image_read(&root, kind, &rel, 1 << 20).ok()
                }
            } else {
                None
            };
            match head.as_deref().map(entrypeek::text_head) {
                Some(Some(l)) if !l.is_empty() => lines(l),
                Some(Some(_)) => lines(vec![crate::lang::tr("（空のファイル）", "(empty file)").into()]),
                Some(None) => lines(vec![crate::lang::tr("（バイナリ）", "(binary)").into()]),
                None if archive::is_zip_path(&root) || archive::image_kind(&root).is_some() => lines(vec![crate::lang::tr("クリックで中身を表示", "Click to show the contents").into()]),
                None => peekwin::Content::Note(title.clone()),
            }
        };
        peekwin::show(mx, my, content);
    }

    /// 面積図の四角の右クリック: 開く・場所を表示・名前の変更・ごみ箱へ・パスのコピー。
    /// zip の中のファイルは、開く（読み取り専用）・名前の変更・パスのコピーだけ（削除はしない）。
    fn side_menu(self: &Rc<Self>, rel: &str, is_dir: bool) {
        let d = self.doc();
        let Some(root) = d.st.borrow().path.clone() else { return };
        let Some(list) = d.archive.borrow().clone() else { return };
        let in_folder = root.is_dir();
        let in_ext = !in_folder && archive::image_kind(&root).is_some(); // ext・ISO（読み取り専用）
        let full = rel.split('/').fold(root.clone(), |p, c| p.join(c));
        let rows = [
            (crate::lang::tr("NeoNote で開く", "Open in NeoNote"), in_folder || (!is_dir && (in_ext || archive::is_zip_path(&root)))),
            (crate::lang::tr("エクスプローラーで表示", "Show in Explorer"), in_folder),
            (crate::lang::tr("名前の変更", "Rename"), !in_ext),
            (crate::lang::tr("ごみ箱へ移動", "Move to Recycle Bin"), in_folder && cfg!(windows)),
            (crate::lang::tr("パスをコピー", "Copy Path"), true),
        ];
        let menu_rows: Vec<menu::Row> = rows.iter().enumerate().map(|(i, (l, on))| menu::Row { label: l, active: *on, divider: i == 1 || i == 3, check: None }).collect();
        // 内容の幅で開くので、ウィンドウの右端を超えないように左へ寄せる
        let x = app::event_x().min(self.win.w() - menu::pick_width(&menu_rows)).max(0);
        let Some(i) = menu::pick(&menu_rows, x, app::event_y()) else { return };
        match i {
            0 if !in_folder => {
                self.open_archive_file(rel);
            }
            0 => self.open_paths(vec![full]),
            1 => {
                if let Err(e) = platform::reveal(&full) {
                    confirm::alert(&format!("{}\n{e}", full.display()));
                }
            }
            2 => {
                let name = rel.rsplit('/').next().unwrap_or(rel);
                let Some(new_name) = dialog::input_default(crate::lang::tr("新しい名前", "New name"), name) else { return };
                let new_name = new_name.trim();
                if new_name.is_empty() || new_name == name || new_name.contains(['/', '\\', '\0']) || new_name == "." || new_name == ".." {
                    return;
                }
                let parent = rel.rsplit_once('/').map(|(p, _)| format!("{p}/")).unwrap_or_default();
                let to = format!("{parent}{new_name}");
                // フォルダなら、その下の項目も前の部分を付け替える（ふつうの形に戻すのは、名前を変える時だけ）
                let old = list.to_vec();
                let new: Vec<String> = old
                    .iter()
                    .map(|e| {
                        let p = e.path.trim_end_matches('/');
                        if p == rel {
                            format!("{to}{}", if e.is_dir { "/" } else { "" })
                        } else if is_dir && e.path.starts_with(&format!("{rel}/")) {
                            format!("{to}{}", &e.path[rel.len()..])
                        } else {
                            e.path.clone()
                        }
                    })
                    .collect();
                match apply_archive_names(&root, &old, new) {
                    Ok(_) => self.load_into(&d, root, None),
                    Err(e) => confirm::alert(&e),
                }
            }
            3 => {
                let msg = if crate::lang::is_en() { format!("Move to the Recycle Bin?\n\n{}", full.display()) } else { format!("ごみ箱へ移動しますか？\n\n{}", full.display()) };
                if confirm::choice(&msg, crate::lang::tr("キャンセル", "Cancel"), crate::lang::tr("ごみ箱へ", "Move"), "") != Some(1) {
                    return;
                }
                match platform::move_to_trash(&full) {
                    Ok(()) => self.load_into(&d, root, None),
                    Err(e) => confirm::alert(&format!("{}\n{e}", full.display())),
                }
            }
            4 => {
                let text = if in_folder { full.display().to_string() } else { rel.to_string() };
                app::copy(&text);
                self.flash(crate::lang::tr("パスをコピーしました", "Path copied"));
            }
            _ => {}
        }
    }

    /// フォルダ・zip の一覧を、開閉できる木で出す。
    fn render_archive_tree(&self, d: &Rc<Doc>) {
        self.nbt_tree.restyle(self.font.get(), self.size.get());
        let path = d.st.borrow().path.clone();
        let Some(p) = path else { return };
        let entries = d.archive.borrow();
        let Some(v) = entries.as_deref() else { return };
        let packed = archive::second_size_label(&p, v); // 2 つ目の大きさ（zip は圧縮後・フォルダはディスク上）
        let find = self.last_search.borrow().clone(); // 検索中なら、名前か本文が一致する項目だけに絞る
        let content = match self.arch_content.borrow().as_ref() {
            Some((id, needle, set)) if *id == d.id && needle == find.trim() => set.clone(),
            _ => Default::default(),
        };
        let Some(root) = Self::arch_tree_of(d) else { return };
        self.nbt_tree.show_archive(log::file_name(&p.to_string_lossy()), v, root, packed, d.tree_open.borrow().as_ref(), &find, &content);
    }

    /// 木での編集: 本文の SNBT を読み、`f` で書き換えて、本文を置き換える（元に戻すで 1 回で戻る）。
    /// `f` は選び直す項目の道筋か、書き換えられなかった理由を返す。
    fn edit_nbt(&self, f: impl FnOnce(&mut nbt::Tag) -> Result<Option<Vec<Seg>>, String>) {
        let d = self.doc();
        let Ok(mut root) = nbt::from_snbt(&d.buf.text()) else { return };
        match f(&mut root) {
            Ok(select) => {
                *d.tree_open.borrow_mut() = Some(self.nbt_tree.open_paths());
                let text = nbt::to_snbt(&root);
                let mut b = d.buf.clone();
                b.replace(0, b.length(), &text);
                self.render_nbt_tree(&d, select.as_deref());
                self.recount();
            }
            Err(e) if e.is_empty() => {} // 取り消した
            Err(e) => confirm::alert(&e),
        }
    }

    /// 選んでいる項目の値を書き換える（複合タグ・リストは開閉する）。
    fn nbt_edit_value(&self) {
        let Some(path) = self.nbt_tree.selected_path() else { return };
        self.edit_nbt(|root| {
            let t = nbtedit::get_mut(root, &path).ok_or(crate::lang::tr("項目が見つかりません", "Item not found"))?;
            let Some(cur) = nbtedit::edit_text(t) else { return Err(String::new()) };
            let name = match path.last() {
                Some(Seg::Key(k)) => k.clone(),
                Some(Seg::Index(i)) => format!("[{i}]"),
                None => String::new(),
            };
            let prompt = if crate::lang::is_en() { format!("Value of {name} ({})", nbtedit::type_name(t.id())) } else { format!("{name}（{}）の値", nbtedit::type_name(t.id())) };
            let Some(input) = dialog::input_default(&prompt, &cur) else { return Err(String::new()) };
            *t = nbtedit::parse_edit(t, &input)?;
            Ok(Some(path.clone()))
        });
    }

    fn nbt_rename(&self) {
        let Some(path) = self.nbt_tree.selected_path() else { return };
        let Some(Seg::Key(old)) = path.last().cloned() else {
            self.flash(crate::lang::tr("名前を変えられるのは、複合タグの中の項目だけです", "Only items inside a compound tag can be renamed"));
            return;
        };
        self.edit_nbt(|root| {
            let Some(name) = dialog::input_default(crate::lang::tr("新しい名前", "New name"), &old) else { return Err(String::new()) };
            nbtedit::rename(root, &path, name.trim())?;
            let mut p = path.clone();
            p.pop();
            p.push(Seg::Key(name.trim().to_string()));
            Ok(Some(p))
        });
    }

    fn nbt_delete(&self) {
        let Some(path) = self.nbt_tree.selected_path() else { return };
        let label = match path.last() {
            Some(Seg::Key(k)) => k.clone(),
            Some(Seg::Index(i)) => format!("[{i}]"),
            None => return,
        };
        // 元に戻すで戻せるので確かめずに消し、知らせの欄に出す
        self.flash(&if crate::lang::is_en() { format!("Deleted \"{label}\" (Undo to restore)") } else { format!("「{label}」を消しました（元に戻すで戻せます）") });
        self.edit_nbt(|root| {
            nbtedit::remove(root, &path);
            let mut parent = path.clone();
            parent.pop();
            Ok(Some(parent))
        });
    }

    /// 選んでいる複合タグ・リストに子を足す（項目を選んでいなければ根に足す。値の項目なら、その親に足す）。
    fn nbt_add(&self) {
        let mut parent = self.nbt_tree.selected_path().unwrap_or_default();
        self.edit_nbt(|root| {
            if !matches!(nbtedit::get(root, &parent), Some(nbt::Tag::Compound(_) | nbt::Tag::List(..))) {
                parent.pop();
            }
            let p = nbtedit::get(root, &parent).ok_or(crate::lang::tr("項目が見つかりません", "Item not found"))?;
            let in_list = matches!(p, nbt::Tag::List(..));
            let id = match nbtedit::fixed_child_type(p) {
                Some(id) => id,
                None => {
                    let rows: Vec<menu::Row> = nbtedit::TYPES.iter().map(|(n, _)| menu::Row::plain(n)).collect();
                    let Some(i) = menu::pick(&rows, app::event_x(), app::event_y()) else { return Err(String::new()) };
                    nbtedit::TYPES[i].1
                }
            };
            let name = if in_list {
                String::new()
            } else {
                let Some(n) = dialog::input_default(&if crate::lang::is_en() { format!("Name for the new {}", nbtedit::type_name(id)) } else { format!("足す {} の名前", nbtedit::type_name(id)) }, "") else { return Err(String::new()) };
                n.trim().to_string()
            };
            let child = nbtedit::default_of(id).ok_or(crate::lang::tr("知らない型です", "Unknown type"))?;
            let path = nbtedit::add_child(root, &parent, &name, child)?;
            Ok(Some(path))
        });
    }

    /// 木の右クリックのメニュー。
    fn nbt_menu(&self) {
        let path = self.nbt_tree.selected_path();
        let on_key = matches!(path.as_ref().and_then(|p| p.last()), Some(Seg::Key(_)));
        let mut rows = vec![menu::Row::plain(crate::lang::tr("値を編集 (Enter)", "Edit Value (Enter)")), menu::Row::plain(crate::lang::tr("子を追加 (Insert)", "Add Child (Insert)")), menu::Row::plain(crate::lang::tr("名前を変更 (F2)", "Rename (F2)")), menu::Row::plain(crate::lang::tr("削除 (Delete)", "Delete (Delete)"))];
        // 値を書き換えられるのは、数・文字列・配列だけ（複合タグ・リストは中の項目を書き換える）
        let editable = path.as_ref().is_some_and(|p| {
            nbt::from_snbt(&self.doc().buf.text()).ok().as_ref().and_then(|r| nbtedit::get(r, p)).and_then(nbtedit::edit_text).is_some()
        });
        rows[0].active = editable;
        rows[2].active = on_key;
        rows[3].active = path.is_some();
        match menu::pick(&rows, app::event_x(), app::event_y()) {
            Some(0) => self.nbt_edit_value(),
            Some(1) => self.nbt_add(),
            Some(2) => self.nbt_rename(),
            Some(3) => self.nbt_delete(),
            _ => {}
        }
    }

    fn apply_view(&self, d: &Rc<Doc>) {
        let mut ed = self.editor.clone();
        let mut pv = self.preview.clone();
        let mut tree = self.nbt_tree.tree.clone();
        let arch_view = d.preview.get() && d.archive.borrow().is_some();
        let nbt_view = d.preview.get() && self.is_nbt_doc(d) || arch_view;
        // 面積図・面積図 3D: メインが面積図、右の欄がツリー（ツリーは右の欄の上へ移す）
        let map = if arch_view { d.map_mode.get() } else { sidepanel::MapMode::Tree };
        if nbt_view {
            if arch_view {
                self.render_archive_tree(d);
            } else {
                self.render_nbt_tree(d, None);
            }
            if map != sidepanel::MapMode::Tree {
                self.enter_map_layout(d, map);
            } else {
                self.leave_map_layout();
                tree.show();
                let _ = tree.take_focus();
            }
            ed.hide();
            pv.hide();
        } else {
            self.leave_map_layout();
            if tree.visible() && (self.is_nbt_doc(d) || d.archive.borrow().is_some()) {
                *d.tree_open.borrow_mut() = Some(self.nbt_tree.open_paths());
            }
        }
        let video_path = d.st.borrow().path.clone().filter(|p| d.preview.get() && !nbt_view && matches!(viewmode::kind_of(Some(p)), viewmode::Kind::Video | viewmode::Kind::Audio));
        let font_path = d.st.borrow().path.clone().filter(|p| d.preview.get() && !nbt_view && viewmode::kind_of(Some(p)) == viewmode::Kind::Font);
        let image_path = d.st.borrow().path.clone().filter(|p| d.preview.get() && !nbt_view && viewmode::kind_of(Some(p)) == viewmode::Kind::Image);
        let (no_video, no_font, no_image) = (video_path.is_none(), font_path.is_none(), image_path.is_none());
        if nbt_view {
        } else if let Some(p) = image_path {
            self.imageview.open(&p, IMAGE_READ_MAX);
            ed.hide();
            pv.hide();
        } else if let Some(p) = font_path {
            self.fontview.open(&p);
            ed.hide();
            pv.hide();
        } else if let Some(p) = video_path {
            // 先に再生の画面へフォーカスを移してから隠す（先に隠すと、フォーカスが検索欄へ移って検索バーが開く）
            let audio = viewmode::kind_of(Some(&p)) == viewmode::Kind::Audio;
            self.video.open(&p, audio);
            if audio {
                if d.audio.borrow().is_none() {
                    self.start_audio_info(d, p.clone());
                }
                self.render_preview(d);
            }
            ed.hide();
            pv.hide();
        } else if d.preview.get() {
            self.render_preview(d);
            // 編集領域を隠す前にフォーカスを移す（先に隠すと、フォーカスが検索欄へ移って検索バーが開く）
            pv.show();
            let _ = pv.take_focus();
            ed.hide();
        } else if !ed.visible() {
            ed.show();
            let _ = ed.take_focus();
            pv.hide();
        }
        // 使わなくなった専用の画面も、次の画面へフォーカスが移ってから隠す
        if no_video && self.video.visible() {
            self.video.hide();
        }
        if no_font && self.fontview.visible() {
            self.fontview.hide();
        }
        if no_image && self.imageview.visible() {
            self.imageview.hide();
        }
        // 木は、ほかの部品へフォーカスを移してから隠す（先に隠すと、フォーカスが検索欄へ移って検索バーが開く）
        if !nbt_view && tree.visible() {
            if tree.has_focus() {
                let _ = if d.preview.get() { pv.take_focus() } else { ed.take_focus() };
            }
            tree.hide();
        }
        self.col.clone().layout();
        self.body.clone().layout();
        self.win.clone().redraw();
    }

    /// フォルダのファイルの先頭を読む（面積図の四角の中のプレビュー用）。
    fn folder_head(root: PathBuf) -> sidepanel::HeadReader {
        Box::new(move |rel: &str| -> Option<Vec<u8>> {
            use std::io::Read;
            let full = rel.split('/').fold(root.clone(), |p, c| p.join(c));
            let f = std::fs::File::open(full).ok()?;
            let mut b = Vec::new();
            f.take(crate::ui::mapprev::HEAD_BYTES as u64).read_to_end(&mut b).ok()?;
            Some(b)
        })
    }

    /// zip・ディスクイメージの中のファイルの先頭を読む（面積図の四角の中のプレビュー用）。
    /// 展開して 1 MiB を超えるファイルは読まない（先頭だけを取り出せないため）。zip は最初に読んだときに丸ごと覚える（64 MiB まで）。
    fn packed_head(root: PathBuf) -> Option<sidepanel::HeadReader> {
        const MAX_ENTRY: u64 = 1 << 20;
        let cut = |mut b: Vec<u8>| {
            b.truncate(crate::ui::mapprev::HEAD_BYTES);
            b
        };
        if let Some(kind) = archive::image_kind(&root) {
            return Some(Box::new(move |rel: &str| archive::image_read(&root, kind, rel, MAX_ENTRY).ok().map(cut)));
        }
        if !archive::is_zip_path(&root) || std::fs::metadata(&root).map_or(true, |m| m.len() > 64 * 1024 * 1024) {
            return None;
        }
        let bytes: RefCell<Option<Rc<Vec<u8>>>> = RefCell::new(None);
        Some(Box::new(move |rel: &str| {
            let z = bytes.borrow_mut().get_or_insert_with(|| Rc::new(std::fs::read(&root).unwrap_or_default())).clone();
            archive::read_entry(&z, rel, MAX_ENTRY as usize).ok().map(cut)
        }))
    }

    /// 文書の一覧から作った面積図の木。一覧が変わっていなければ前に作った物を返す（数百万項目でも、作るのは 1 回）。
    fn map_tree_of(d: &Doc) -> Option<Rc<treemap::Node>> {
        let arch = d.archive.borrow();
        let Some(v) = arch.as_deref() else {
            *d.map_tree.borrow_mut() = None;
            return None;
        };
        let key = v.id();
        let cache = d.map_tree.borrow_mut();
        match cache.as_ref() {
            Some((k, t)) if *k == key => Some(t.clone()),
            _ => {
                drop(arch);
                drop(cache);
                // 一覧の木（無ければ作る）から作る
                let t = Rc::new(treemap::from_archive(&*Self::arch_tree_of(d)?));
                *d.map_tree.borrow_mut() = Some((key, t.clone()));
                Some(t)
            }
        }
    }

    /// 文書の一覧から作った、Preview の木（`map_tree_of` と同じく、一覧が変わった時だけ作る）。
    fn arch_tree_of(d: &Doc) -> Option<Rc<archive::Node>> {
        let arch = d.archive.borrow();
        let Some(v) = arch.as_deref() else {
            *d.arch_tree.borrow_mut() = None;
            return None;
        };
        let key = v.id();
        let mut cache = d.arch_tree.borrow_mut();
        match cache.as_ref() {
            Some((k, t)) if *k == key => Some(t.clone()),
            _ => {
                let t = Rc::new(archive::build_tree(v));
                *cache = Some((key, t.clone()));
                Some(t)
            }
        }
    }

    /// メインの面積図に、文書の木を渡す。
    fn feed_map_main(&self, d: &Rc<Doc>) {
        let tree = Self::map_tree_of(d);
        let root = d.st.borrow().path.clone();
        let mut st = self.map_main.state.borrow_mut();
        st.set_tree(tree);
        st.set_thumb_source(match &root {
            Some(p) if p.is_dir() => Some(crate::ui::mapthumb::Source::Folder(p.clone())),
            Some(p) => Some(crate::ui::mapthumb::Source::Packed(p.clone())),
            None => None,
        });
        st.head = match root {
            Some(p) if p.is_dir() => Some(Self::folder_head(p)),
            Some(p) => Self::packed_head(p),
            None => None,
        };
        self.map_fed.set(Rc::as_ptr(d) as usize);
    }

    /// 面積図・面積図 3D の配置にする: メインに面積図を出し、ツリーを右の欄の上へ移す。
    fn enter_map_layout(&self, d: &Rc<Doc>, map: sidepanel::MapMode) {
        let mut tree = self.nbt_tree.tree.clone();
        if !self.tree_in_side.get() {
            let mut body = self.body.clone();
            body.remove(&tree);
            self.win.clone().add(&tree);
            self.tree_in_side.set(true);
        }
        if self.map_fed.get() != Rc::as_ptr(d) as usize {
            self.feed_map_main(d);
        }
        self.map_main.state.borrow_mut().set_mode3d(map == sidepanel::MapMode::Map3D);
        self.side.state.borrow_mut().overlay = true;
        self.map_main.widget.clone().show();
        tree.show();
        let _ = tree.take_focus();
        self.place_side_tree();
        self.update_side();
    }

    /// メインの面積図で押した項目を、右の欄のツリーでも選ぶ（面積図は動かさない）。
    fn map_pick(&self, rel: &str) {
        if !self.tree_in_side.get() {
            return;
        }
        let path: Vec<Seg> = rel.trim_end_matches('/').split('/').filter(|s| !s.is_empty()).map(|s| Seg::Key(s.to_string())).collect();
        if self.nbt_tree.select_path(&path) {
            self.map_main.state.borrow_mut().focus_mark(rel);
            self.map_main.widget.clone().redraw();
        }
    }

    /// 右の欄のツリーで選んだ項目へ、メインの面積図を寄せる。
    fn tree_picked(&self) {
        if !self.tree_in_side.get() || !self.map_main.widget.visible() {
            return;
        }
        let Some(it) = self.nbt_tree.tree.first_selected_item() else { return };
        let Some((rel, _)) = self.archive_item(&it) else { return };
        self.map_main.state.borrow_mut().focus_path(&rel);
        self.map_main.widget.clone().redraw();
    }

    /// フォルダ・zip の見せ方の選びを覚える（次に開くフォルダ・zip もこれで開く）。
    fn set_map_pref(&self, m: sidepanel::MapMode) {
        if self.map_pref.get() != m {
            self.map_pref.set(m);
            self.persist();
        }
    }

    /// 元の配置に戻す: ツリーをメインの並びへ戻し、メインの面積図を隠す。
    fn leave_map_layout(&self) {
        self.side.state.borrow_mut().overlay = false;
        self.map_main.widget.clone().hide();
        if self.tree_in_side.get() {
            let tree = self.nbt_tree.tree.clone();
            self.win.clone().remove(&tree);
            let mut body = self.body.clone();
            let idx = body.find(&self.map_main.widget);
            body.insert(&tree, idx);
            self.tree_in_side.set(false);
            self.update_side();
        }
    }

    /// 右の欄の上に重ねたツリーを、右の欄の情報の行の下へ置く（右の欄の大きさが変わるたびに呼ぶ）。
    fn place_side_tree(&self) {
        if !self.tree_in_side.get() {
            return;
        }
        let (x, y, w, h) = self.side.tree_area();
        let mut tree = self.nbt_tree.tree.clone();
        if (tree.x(), tree.y(), tree.w(), tree.h()) != (x, y, w, h) {
            tree.resize(x, y, w, h);
        }
    }

    /// 文書の本文から Preview の中身を作り直す（切り替え・配色・文字サイズの変更のとき）。
    fn render_preview(&self, d: &Rc<Doc>) {
        let hex = |(r, g, b): (u8, u8, u8)| format!("#{r:02x}{g:02x}{b:02x}");
        let (bg, fg) = (hex(color_main()), hex(color_text()));
        let kind = self.view_kind(d);
        let is_pdf = kind == viewmode::Kind::Pdf;
        let path = d.st.borrow().path.clone();
        // 隠れている部品の幅は当てにならないので、本文の行の幅から右の欄を引いて決める。
        // 表示の幅を超える画像は、FLTK が割り付けをやり直す時に数え間違えて残る（メモリが減らない）ので、必ず収める
        let side_w = if self.side.widget.visible() { self.side_w.get() } else { 0 };
        let max_w = (self.body.w() - side_w - 30).max(100);
        let used = RefCell::new(Vec::new());
        let size_of = |p: &Path| {
            let size = image_size(p);
            if size.is_some() {
                used.borrow_mut().push(p.to_path_buf());
            }
            size
        };
        let html = if kind == viewmode::Kind::Archive {
            match (d.archive.borrow().as_ref(), path.as_deref()) {
                (Some(v), Some(p)) => archive::to_html(log::file_name(&p.to_string_lossy()), &**v, archive::second_size_label(p, &**v), &bg, &fg, &hex(color_subtext())),
                _ => pdftext::message_html("", &bg, &fg),
            }
        } else if kind == viewmode::Kind::Audio {
            let name = path.as_deref().map(|p| log::file_name(&p.to_string_lossy()).to_string()).unwrap_or_default();
            let html = match d.audio.borrow().as_ref() {
                Some(Ok(a)) => {
                    let dim = hex(color_subtext());
                    let look = audiometa::PlayerLook { bg: &bg, fg: &fg, dim: &dim };
                    // タグを読まない形式（ogg・m4a など）は、読めない理由を出さず名前だけにする
                    let tagless = path.as_deref().is_some_and(|p| !audiometa::supports(p));
                    let info = if tagless && a.info.is_err() { Err(String::new()) } else { a.info.clone() };
                    audiometa::info_html(&name, &info, &a.items, &look)
                }
                Some(Err(e)) => pdftext::message_html(e, &bg, &fg),
                None => pdftext::message_html(crate::lang::tr("読み込み中...", "Loading..."), &bg, &fg),
            };
            // 音声の情報は再生の画面の上に出す（Preview の部品は使わない）
            self.video.set_info(&html);
            return;
        } else if kind == viewmode::Kind::Audio {
            unreachable!()
        } else if kind == viewmode::Kind::Book {
            match d.book.borrow().as_ref() {
                Some(Ok(sheets)) => book::to_html(sheets, &bg, &fg, &hex(color_subtext())),
                Some(Err(e)) => pdftext::message_html(e, &bg, &fg),
                None => pdftext::message_html(crate::lang::tr("読み込み中...", "Loading..."), &bg, &fg),
            }
        } else if kind == viewmode::Kind::Doc {
            match d.doc_text.borrow().as_ref() {
                Some(Ok(t)) => doctext::to_html(t, &bg, &fg, &hex(color_subtext())),
                Some(Err(e)) => pdftext::message_html(e, &bg, &fg),
                None => pdftext::message_html(crate::lang::tr("読み込み中...", "Loading..."), &bg, &fg),
            }
        } else if kind == viewmode::Kind::Html {
            let base = path.as_deref().and_then(|p| p.parent());
            let imgs = markdown::Images { base, max_w, size_of: &size_of };
            htmlview::to_html(&d.buf.text(), &bg, &fg, &hex(color_accent()), &hex(color_subtext()), &imgs)
        } else if kind == viewmode::Kind::Sheet {
            let text = d.buf.text();
            let delim = sheet::delimiter_for(path.as_deref(), &text);
            sheet::to_html(&text, delim, &bg, &fg, &hex(color_subtext()))
        } else if kind == viewmode::Kind::Image {
            // 画像は専用の画面に出す（背景の色が変わっていれば、描く時に作り直す）
            self.imageview.group.clone().redraw();
            return;
        } else if !is_pdf {
            let base = path.as_deref().and_then(|p| p.parent());
            let imgs = markdown::Images { base, max_w, size_of: &size_of };
            let (link, subtext) = (hex(color_accent()), hex(color_subtext()));
            let sub = hex(mix(color_main(), color_text(), 7));
            let border = hex(mix(color_main(), color_text(), 25));
            let c = markdown::Colors { bg: &bg, fg: &fg, link: &link, sub: &sub, subtext: &subtext, border: &border };
            markdown::to_html(&d.buf.text(), &c, &imgs)
        } else if let Some(pages) = d.pdf_text.borrow().as_ref() {
            pdftext::to_html(pages, &bg, &fg, &hex(color_subtext()))
        } else if let Some(e) = d.pdf_error.borrow().as_ref() {
            pdftext::message_html(e, &bg, &fg)
        } else {
            pdftext::message_html(crate::lang::tr("読み込み中...", "Loading..."), &bg, &fg)
        };
        let mut pv = self.preview.clone();
        pv.set_color(rgb(color_main()));
        pv.set_text_font(self.font.get());
        pv.set_text_size(self.size.get());
        pv.set_value(""); // 前の画像を先に手放す（新しい画像と同時に持たない）
        self.hold_preview_images(used.into_inner());
        pv.set_value(&html);
    }

    /// Preview に出す画像を、元の大きさで先に読んで持っておく（前の画像は手放す）。
    /// FLTK は縮めた画像を作る時に元の画像も読み、先に読んだ物が無いと、その元の画像をいつまでも手放さない
    /// （画像を 1 枚見るたびに、元の大きさの分のメモリと GDI のハンドルが残る）。
    fn hold_preview_images(&self, mut paths: Vec<PathBuf>) {
        self.preview_images.borrow_mut().clear();
        paths.sort();
        paths.dedup();
        *self.preview_images.borrow_mut() = paths.iter().filter_map(|p| fltk::image::SharedImage::load(p).ok()).collect();
    }

    /// 表示中の文書が Preview なら描き直す（配色・文字サイズ・フォントを変えたあと）。
    fn refresh_preview(&self) {
        let d = self.doc();
        if d.preview.get() && self.is_nbt_doc(&d) {
            *d.tree_open.borrow_mut() = Some(self.nbt_tree.open_paths());
            self.render_nbt_tree(&d, None);
        } else if d.preview.get() {
            self.render_preview(&d);
        }
    }

    /// Preview へ切り替える / Text に戻す（md と pdf）。
    fn set_preview(&self, on: bool) {
        let d = self.doc();
        self.set_preview_for(&d, on);
    }

    fn set_preview_for(&self, d: &Rc<Doc>, on: bool) {
        if d.preview.get() == on {
            return;
        }
        if on {
            let (loading, hex, path) = {
                let st = d.st.borrow();
                (st.loading, st.hex, st.path.clone())
            };
            let kind = if self.is_nbt_doc(d) { viewmode::Kind::Nbt } else { self.view_kind(d) };
            // pdf は HEX で開かれているのが普通。md は文字として開いているときだけ
            let ok = match kind {
                viewmode::Kind::Nbt => self.is_nbt_doc(d),
                viewmode::Kind::Markdown | viewmode::Kind::Html | viewmode::Kind::Sheet => !hex,
                viewmode::Kind::Book | viewmode::Kind::Doc | viewmode::Kind::Pdf | viewmode::Kind::Image | viewmode::Kind::Audio | viewmode::Kind::Video | viewmode::Kind::Font => path.is_some(),
                viewmode::Kind::Archive => d.archive.borrow().is_some(),
                viewmode::Kind::Other => false,
            };
            if loading || !ok {
                return;
            }
            if self.is_active(d) {
                d.cursor.set(self.editor.insert_position());
            }
            if kind == viewmode::Kind::Pdf {
                self.start_pdf_extract(d, path.unwrap());
            } else if kind == viewmode::Kind::Book {
                self.start_book_load(d, path.unwrap());
            } else if kind == viewmode::Kind::Doc {
                self.start_doc_load(d, path.unwrap());
            } else if kind == viewmode::Kind::Audio {
                self.start_audio_info(d, path.unwrap());
            }
        }
        d.preview.set(on);
        if self.is_active(d) {
            self.apply_view(d);
            self.refresh_title();
        }
    }

    /// pdf の文字をバックグラウンドで取り出す（取り出し済み・取り出し中なら何もしない）。
    fn start_pdf_extract(&self, d: &Rc<Doc>, path: PathBuf) {
        if d.pdf_text.borrow().is_some() || d.pdf_busy.get() {
            return;
        }
        d.pdf_busy.set(true);
        *d.pdf_error.borrow_mut() = None;
        let tx = self.tx;
        let id = d.id;
        thread::spawn(move || {
            let r = document::read_capped(&path, pdftext::MAX_BYTES as u64).and_then(|b| pdftext::extract(&b));
            tx.send(Msg::PdfText(id, r));
            app::awake();
        });
    }

    /// xlsx / ods のシートをバックグラウンドで読む（読み込み済み・読み込み中なら何もしない）。
    fn start_book_load(&self, d: &Rc<Doc>, path: PathBuf) {
        if d.book.borrow().is_some() || d.book_busy.get() {
            return;
        }
        d.book_busy.set(true);
        let tx = self.tx;
        let id = d.id;
        thread::spawn(move || {
            let r = document::read_capped(&path, book::MAX_BYTES as u64).and_then(|b| book::read(&b, book::is_ods(&path)));
            tx.send(Msg::Book(id, r));
            app::awake();
        });
    }

    /// docx / odt / pptx / odp / epub の文字をバックグラウンドで読む（読み込み済み・読み込み中なら何もしない）。
    fn start_doc_load(&self, d: &Rc<Doc>, path: PathBuf) {
        if d.doc_text.borrow().is_some() || d.doc_busy.get() {
            return;
        }
        let Some(fmt) = doctext::format_of(&path) else { return };
        d.doc_busy.set(true);
        let tx = self.tx;
        let id = d.id;
        thread::spawn(move || {
            let r = document::read_capped(&path, doctext::MAX_BYTES as u64).and_then(|b| doctext::read(&b, fmt));
            tx.send(Msg::DocText(id, r));
            app::awake();
        });
    }

    fn on_doc_text(&self, id: u64, r: Result<doctext::Text, String>) {
        let Some(d) = self.find(id) else { return };
        d.doc_busy.set(false);
        if let Err(e) = &r {
            log::warn(TAG, &format!("doc: {}", e.replace('\n', " / ")));
        }
        *d.doc_text.borrow_mut() = Some(r);
        if d.preview.get() && self.is_active(&d) {
            self.render_preview(&d);
        }
    }

    fn on_book(&self, id: u64, r: Result<Vec<book::Sheet>, String>) {
        let Some(d) = self.find(id) else { return };
        d.book_busy.set(false);
        if let Err(e) = &r {
            log::warn(TAG, &format!("book: {}", e.replace('\n', " / ")));
        }
        *d.book.borrow_mut() = Some(r);
        if d.preview.get() && self.is_active(&d) {
            self.render_preview(&d);
        }
    }

    fn on_pdf_text(&self, id: u64, r: Result<Vec<String>, String>) {
        let Some(d) = self.find(id) else { return };
        d.pdf_busy.set(false);
        match r {
            Ok(p) => *d.pdf_text.borrow_mut() = Some(p),
            Err(e) => {
                log::warn(TAG, &format!("pdf: {}", e.replace('\n', " / ")));
                *d.pdf_error.borrow_mut() = Some(e);
            }
        }
        if d.preview.get() && self.is_active(&d) {
            self.render_preview(&d);
        }
    }

    // ---- 音声（情報・タグの表示と、簡易再生） ----

    /// 音声の情報とタグをバックグラウンドで読む（取得済み・取得中なら何もしない）。
    fn start_audio_info(&self, d: &Rc<Doc>, path: PathBuf) {
        if d.audio.borrow().is_some() || d.audio_busy.get() {
            return;
        }
        d.audio_busy.set(true);
        let tx = self.tx;
        let id = d.id;
        thread::spawn(move || {
            let r = std::fs::metadata(&path)
                .map_err(|e| format!("{}\n{e}", path.display()))
                .and_then(|m| if m.len() > AUDIO_INFO_MAX { Err(if crate::lang::is_en() { format!("Too large to read info and tags (up to {} MiB)", AUDIO_INFO_MAX / 1024 / 1024) } else { format!("大きすぎるため、情報とタグを読みません（{} MiB まで）", AUDIO_INFO_MAX / 1024 / 1024) }) } else { Ok(()) })
                .and_then(|_| std::fs::read(&path).map_err(|e| format!("{}\n{e}", path.display())))
                .map(|b| AudioData { info: audiometa::info(&b), items: audiometa::items(&b).map(|(_, v)| v).unwrap_or_default() });
            tx.send(Msg::Audio(id, r));
            app::awake();
        });
    }

    fn on_audio(&self, id: u64, r: Result<AudioData, String>) {
        let Some(d) = self.find(id) else { return };
        d.audio_busy.set(false);
        if let Err(e) = &r {
            log::warn(TAG, &format!("audio: {}", e.replace('\n', " / ")));
        }
        *d.audio.borrow_mut() = Some(r);
        if d.preview.get() && self.is_active(&d) {
            self.render_preview(&d);
        }
        if self.is_active(&d) {
            // 情報とタグは右パネルに出す（本文は空なので、空のタブと見分けが付かない。必ず作り直す）
            self.side_key.set((0, -1, false, 0));
            self.refresh_side();
        }
    }

    /// このパスの音声を鳴らしているなら止めて捨てる（ファイルを書き換える前に。Windows では開いたままだと置き換えられない）。
    fn release_player_for(&self, path: &Path) {
        if self.video.path().is_some_and(|p| document::same_file(&p, path)) {
            self.video.close();
        }
    }

    /// 再生を止めて捨てる（終了のとき）。
    fn stop_all_audio(&self) {
        self.video.close();
    }

    /// 音声のタグを書き換えたあと、そのファイルを開いている Preview の情報を取り直し、ディスクの状態も合わせる。
    fn refresh_audio_views(&self, path: &Path) {
        let docs: Vec<Rc<Doc>> = self.docs.borrow().iter().cloned().collect();
        for d in docs {
            let hit = d.st.borrow().path.as_deref().is_some_and(|p| document::same_file(p, path));
            if !hit {
                continue;
            }
            d.st.borrow_mut().stamp = document::stamp(path);
            *d.audio.borrow_mut() = None;
            if d.preview.get() {
                self.start_audio_info(&d, path.to_path_buf());
                if self.is_active(&d) {
                    self.render_preview(&d);
                }
            }
        }
    }

    /// HEX モードで開き直す（ディスクから読む。ファイルが無ければ何もしない）。
    fn change_to_hex(&self) {
        let d = self.doc();
        {
            let st = d.st.borrow();
            if st.loading || (st.hex && !st.auto) {
                return;
            }
        }
        let path = d.st.borrow().path.clone();
        match path {
            None => self.flash(crate::lang::tr("先に保存してください", "Save first")),
            Some(p) => {
                if self.confirm_discard_msg(crate::lang::tr("HEX で開き直します（ディスクから読み直します）。\n変更を保存しますか？", "Reopen as HEX (reloads from disk).\nSave your changes?")) {
                    self.load_into(&d, p, Some(Mode::Hex));
                }
            }
        }
    }

    /// 文字として見られるようにする。HEX・一覧・音声（本文を読んでいない）なら読み直す。
    /// 自動で HEX になったファイルや、Preview で開く種類は、自動判定では文字にならないので UTF-8 で開く。
    fn reopen_as_text(&self, is_hex: bool, is_arch: bool, file_kind: viewmode::Kind) {
        let d = self.doc();
        let (auto, empty) = (d.st.borrow().auto, d.buf.length() == 0);
        if is_hex && !auto && !auto_previews(file_kind) {
            self.change_to_auto(); // 手で HEX にした文字のファイル
        } else if is_hex || is_arch || d.st.borrow().unread || (empty && auto_previews(file_kind)) {
            self.change_encoding(Encoding::Utf8);
        }
    }

    /// 自動判定に戻す（ディスクから読み直す）。保存先のない文書は、文字コードを UTF-8 の自動に戻すだけ。
    fn change_to_auto(&self) {
        let d = self.doc();
        {
            let st = d.st.borrow();
            if st.loading || st.auto {
                return;
            }
        }
        let path = d.st.borrow().path.clone();
        match path {
            None => {
                {
                    let mut st = d.st.borrow_mut();
                    st.encoding = Encoding::Utf8;
                    st.bom = false;
                    st.auto = true;
                }
                self.refresh_title();
            }
            Some(p) => {
                if self.confirm_discard_msg(crate::lang::tr("自動判定で開き直します（ディスクから読み直します）。\n変更を保存しますか？", "Reopen with auto detection (reloads from disk).\nSave your changes?")) {
                    self.load_into(&d, p, None);
                }
            }
        }
    }

    /// マウスがチップの上にあるか（チップから開いたメニューを、チップの真下に出すため）。
    fn chip_under_mouse(&self, c: &Button) -> bool {
        let (mx, my) = (app::event_x(), app::event_y());
        mx >= c.x() && mx < c.x() + c.w() && my >= c.y() && my < c.y() + c.h()
    }

    /// 表示・文字コード・改行コードの切替メニュー（タブバー右端のチップ、右クリックの Change Encoding）。
    /// 上から 表示（Preview は準備中で選べない・HEX）、文字コード（UTF-8 など・自動判定）、改行コード。
    /// 選ばれている行に ● を付ける（自動のときは判定結果も添える）。
    /// `view` が true なら表示のチップ（表示・形式・ファイルごとの操作）、false なら文字コードのチップ（文字コード・改行コード）の分だけ出す。
    fn encoding_menu(self: &Rc<Self>, view: bool) {
        #[derive(Clone, Copy)]
        enum Pick {
            View(viewmode::View),
            As(viewmode::Kind),
            Text(Encoding),
            Auto,
            FormatAuto,
            Eol,
            Meta,
            Play,
            PdfText,
            DocText,
            ArchiveRename,
            Map(sidepanel::MapMode),
            McMap,
            ViewMcMap,
            LnkOpen,
        }
        let (cur, is_hex, auto, eol, path, in_preview) = {
            let d = self.doc();
            let st = d.st.borrow();
            (st.encoding, st.hex, st.auto, st.eol, st.path.clone(), d.preview.get())
        };
        // 一覧を読めていない .zip（壊れている等）は、ふつうのファイルとして扱う
        let is_arch = self.doc().archive.borrow().is_some();
        // フォルダは一覧しか無い（文字・HEX・文字コードを選べない）
        let is_folder = path.as_deref().is_some_and(Path::is_dir);
        let file_kind = viewmode::kind_of(path.as_deref());
        let forced = self.doc().preview_as.get();
        let fmt_auto = self.doc().format_auto.get() && forced.is_none();
        let kind = match self.view_kind(&self.doc()) {
            _ if self.is_nbt_doc(&self.doc()) => viewmode::Kind::Nbt,
            // 文字や HEX で開き直した zip は Archive のまま（Preview で一覧に戻せる）。一覧を読めない壊れた zip だけ文字のファイル
            viewmode::Kind::Archive if !is_arch && !path.as_deref().is_some_and(archive::is_zip_path) => viewmode::Kind::Other,
            viewmode::Kind::Nbt if !in_preview => viewmode::Kind::Other, // NBT として読めなかった .dat
            k => k,
        };
        // (選択, 表示名, 選ばれている, 選べる, この行の後に区切りを入れる)
        let mut rows: Vec<(Pick, String, bool, bool, bool)> = Vec::new();
        if !is_folder {
            rows.push((Pick::FormatAuto, format!("Auto ({})", viewmode::kind_name(kind, in_preview, is_hex)), fmt_auto, true, true));
        }
        let mut views = viewmode::available_for(kind);
        if is_folder {
            views.retain(|v| *v == viewmode::View::Preview);
        }
        if path.is_none() {
            views.retain(|v| *v != viewmode::View::Hex); // リージョンのチャンクは、HEX で開き直す元のファイルが無い
        }
        // Preview があるファイルは、Preview から戻る道として Text の行も出す
        let has_preview = views.contains(&viewmode::View::Preview) && viewmode::View::Preview.implemented(kind);
        for v in views {
            match v {
                viewmode::View::Text => {
                    if has_preview {
                        rows.push((Pick::View(v), "Text".into(), !fmt_auto && !in_preview && !is_hex, true, false));
                    }
                }
                viewmode::View::Hex => rows.push((Pick::View(v), "HEX".into(), !fmt_auto && !auto && is_hex && !in_preview, true, true)),
                viewmode::View::Preview => {
                    let name = if v.implemented(kind) { "Preview" } else { crate::lang::tr("Preview（準備中）", "Preview (coming soon)") };
                    let as_map = kind == viewmode::Kind::Archive && is_arch;
                    let mode = self.doc().map_mode.get();
                    rows.push((Pick::View(v), name.into(), !fmt_auto && in_preview && (!as_map || mode == sidepanel::MapMode::Tree), v.implemented(kind), false));
                    // フォルダ・zip は、面積図でも見られる（選ぶと、メインが面積図、右の欄がツリーになる）
                    if as_map {
                        for (m, name) in [(sidepanel::MapMode::Map, crate::lang::tr("面積図", "Treemap")), (sidepanel::MapMode::Map3D, crate::lang::tr("面積図 3D", "Treemap 3D"))] {
                            rows.push((Pick::Map(m), name.into(), !fmt_auto && in_preview && mode == m, true, false));
                        }
                    }
                }
            }
        }
        // 文字の文書は、Preview の形式を選べる（拡張子が txt の Markdown など）
        if !is_folder && !self.is_nbt_doc(&self.doc()) {
            if let Some(last) = rows.last_mut() {
                last.4 = true;
            }
            for (k, name) in [(viewmode::Kind::Markdown, crate::lang::tr("Markdown として表示", "Preview as Markdown")), (viewmode::Kind::Html, crate::lang::tr("HTML として表示", "Preview as HTML")), (viewmode::Kind::Sheet, crate::lang::tr("CSV / TSV として表示", "Preview as CSV / TSV"))] {
                // HEX で開いている時は、先に文字で開き直す（選ぶと文字で読み直してから表示する）
                rows.push((Pick::As(k), name.into(), !fmt_auto && in_preview && kind == k && (forced.is_some() || file_kind == k), true, false));
            }
        }
        let is_audio = kind == viewmode::Kind::Audio;
        let view_rows = rows.len();
        if !is_folder {
            let detected = if is_hex { "HEX".to_string() } else { cur.label().to_string() };
            rows.push((Pick::Auto, format!("Auto ({detected})"), auto && !in_preview, true, true));
            for e in [Encoding::Utf8, Encoding::Windows31J, Encoding::EucJp, Encoding::Utf16Le, Encoding::Utf16Be, Encoding::Iso8859_1, Encoding::UsAscii] {
                rows.push((Pick::Text(e), e.label().into(), !auto && !is_hex && !in_preview && cur == e, true, false));
            }
            if let Some(last) = rows.last_mut() {
                last.4 = true;
            }
            rows.push((Pick::Eol, format!("{}: {}", crate::lang::tr("改行コード", "Line Ending"), if is_hex { "-" } else { eol.label() }), false, !is_hex, false));
        }
        let enc_end = rows.len();
        if is_arch && path.as_deref().is_some_and(archive::can_rename) {
            rows.push((Pick::ArchiveRename, crate::lang::tr("名前の変更（テキスト）", "Rename (text)").into(), false, true, false));
        }
        // 画像・pdf は、中身を文字として編集する入口を最後に出す
        if is_audio && in_preview {
            let playing = self.video.playing();
            rows.push((Pick::Play, String::from(if playing { crate::lang::tr("停止", "Stop") } else { crate::lang::tr("再生", "Play") }), false, true, false));
        }
        if (kind == viewmode::Kind::Image && path.as_deref().is_some_and(imgmeta::supports)) || (is_audio && path.as_deref().is_some_and(audiometa::supports)) {
            rows.push((Pick::Meta, crate::lang::tr("メタデータを編集（テキスト）", "Edit Metadata (text)").into(), false, true, false));
        }
        if path.as_deref().is_some_and(|p| crate::neo::lnkfile::is_lnk_path(p) && p.is_file()) {
            rows.push((Pick::LnkOpen, crate::lang::tr("リンク先を開く", "Open Link Target").into(), false, true, false));
        }
        if self.is_nbt_doc(&self.doc()) && self.map_colors().is_some() {
            rows.push((Pick::ViewMcMap, crate::lang::tr("地図の絵を見る", "View Map Image").into(), false, true, false));
        }
        if kind == viewmode::Kind::Image && path.as_deref().is_some_and(|p| p.is_file()) {
            rows.push((Pick::McMap, crate::lang::tr("Minecraft の地図として保存", "Save as Minecraft Map").into(), false, true, false));
        }
        if kind == viewmode::Kind::Pdf {
            rows.push((Pick::PdfText, crate::lang::tr("新しいタブでテキストを開く", "Text in New Tab").into(), false, true, false));
        }
        if kind == viewmode::Kind::Doc {
            rows.push((Pick::DocText, crate::lang::tr("新しいタブでテキストを開く", "Text in New Tab").into(), false, true, false));
        }
        // 表示のチップは文字コードの行を除き、文字コードのチップは文字コードの行だけにする
        if view {
            rows.drain(view_rows..enc_end);
        } else {
            rows.truncate(enc_end);
            rows.drain(..view_rows);
        }
        if let Some(last) = rows.last_mut() {
            last.4 = false;
        }
        if rows.is_empty() {
            return;
        }
        let labels: Vec<String> =
            rows.iter().map(|(_, name, on, _, _)| format!("{} {name}", if *on { "●" } else { "\u{3000}" })).collect();
        let menu_rows: Vec<menu::Row> = rows
            .iter()
            .zip(&labels)
            .map(|(r, label)| menu::Row { label, active: r.3, divider: r.4, check: None })
            .collect();
        // チップから開いたときは、チップの真下に出す
        let anchor = if view { &self.view_chip } else { &self.chip };
        let (x, y) = if self.chip_under_mouse(anchor) { (anchor.x(), anchor.y() + anchor.h()) } else { (app::event_x(), app::event_y()) };
        // 内容の幅で開くので、ウィンドウの右端を超えないように左へ寄せる
        let x = match self.chip.window() {
            Some(w) => x.min(w.w() - menu::pick_width(&menu_rows)).max(0),
            None => x,
        };
        let Some(i) = menu::pick(&menu_rows, x, y) else { return };
        if matches!(rows[i].0, Pick::View(_) | Pick::As(_)) {
            self.doc().format_auto.set(false);
        }
        match rows[i].0 {
            Pick::FormatAuto => {
                let d = self.doc();
                d.map_mode.set(sidepanel::MapMode::Tree);
                d.format_auto.set(true);
                d.preview_as.set(None);
                self.set_preview(false);
                if is_hex && !auto_previews(file_kind) {
                    self.change_to_auto();
                }
                if auto_previews(self.view_kind(&d)) || self.view_kind(&d) == viewmode::Kind::Markdown {
                    self.set_preview(true);
                }
                self.refresh_title();
            }
            Pick::View(viewmode::View::Hex) => self.change_to_hex(),
            Pick::View(viewmode::View::Preview) if kind == viewmode::Kind::Archive && !is_arch => self.change_to_auto(), // 一覧で開き直す
            Pick::View(viewmode::View::Preview) => {
                // Auto で中身から決めた形式は、選び直した後もそのまま使う
                self.doc().preview_as.set((file_kind == viewmode::Kind::Other && kind != viewmode::Kind::Other).then_some(kind));
                self.doc().map_mode.set(sidepanel::MapMode::Tree); // フォルダ・zip は、ツリー（メインがツリー、右の欄が面積図）
                if is_arch {
                    self.set_map_pref(sidepanel::MapMode::Tree);
                }
                self.set_preview(true);
                if is_arch {
                    self.apply_view(&self.doc());
                }
            }
            Pick::Map(m) => {
                let d = self.doc();
                d.preview_as.set(None);
                d.map_mode.set(m);
                self.set_map_pref(m);
                self.set_preview(true);
                self.apply_view(&d);
                self.refresh_title();
            }
            Pick::As(k) => {
                let d = self.doc();
                self.set_preview(false);
                d.preview_as.set(Some(k).filter(|k| *k != file_kind));
                self.reopen_as_text(is_hex, is_arch, file_kind);
                // 読み直しが始まったなら、終わってから Preview にする（今はまだ HEX の本文のまま）
                d.preview_after_load.set(d.st.borrow().loading);
                self.set_preview(true);
            }
            Pick::View(viewmode::View::Text) => {
                self.set_preview(false);
                self.reopen_as_text(is_hex, is_arch, file_kind);
            }
            Pick::Text(e) => {
                self.set_preview(false);
                self.change_encoding(e);
            }
            Pick::Auto => {
                self.set_preview(false);
                self.change_to_auto();
            }
            Pick::Eol => self.convert_eol(),
            Pick::Meta => self.open_meta(),
            Pick::McMap => self.save_mc_map(),
            Pick::ViewMcMap => self.view_mc_map(),
            Pick::LnkOpen => self.open_lnk_target(),
            Pick::Play => self.video.toggle(),
            Pick::PdfText => self.open_pdf_text(),
            Pick::DocText => self.open_doc_text(),
            Pick::ArchiveRename => self.open_archive_edit(),
        }
    }

    // ---- 第4段階: メニュー・ツールバーの動作 ----

    fn perform(self: &Rc<Self>, a: Action) {
        log::debug(TAG, &format!("action: {a:?}"));
        match a {
            Action::Open => self.open_dialog(),
            Action::OpenFolder => self.open_folder_dialog(),
            Action::Save => {
                self.save(false);
            }
            Action::SaveAs => {
                self.save(true);
            }
            Action::Exit => {
                if self.confirm_quit() {
                    self.quit();
                }
            }
            Action::OpenBackup => {
                self.open_backup();
                return; // 開いたタブがフォーカスを決める
            }
            Action::ListHits => {
                self.list_hits();
                return;
            }
            Action::Undo => self.editor.undo(),
            Action::Redo => self.editor.redo(),
            Action::Cut => self.editor.cut(),
            Action::Copy => self.editor.copy(),
            Action::Paste => self.editor.paste(),
            Action::SelectAll => {
                let mut b = self.doc().buf.clone();
                b.select(0, b.length());
            }
            Action::Replace => {
                self.replace_action();
                return; // 置換欄へ移ったので、編集領域へフォーカスを戻さない
            }
            Action::Search => self.search_selection(),
            Action::SearchWeb => self.search_web(),
            Action::OpenImageUrl => self.open_image_url(),
            Action::RunCmd => self.run_cmd(),
            Action::ChangeEncoding => self.encoding_menu(false),
            Action::ChangeView => self.encoding_menu(true),
            Action::CopyPath => self.copy_path(),
            Action::ChooseFont => self.choose_font(),
            Action::ResetFont => self.reset_font(),
            Action::OpenReadme => self.open_readme(),
            Action::OpenLicenses => self.open_licenses(),
            Action::NewTab => self.new_tab(),
            Action::NewWindow => self.new_window(),
            Action::CloseTab => self.close_tab(self.active.get()),
            Action::NextTab => self.activate_relative(1),
            Action::PrevTab => self.activate_relative(-1),
            Action::OpenHomePage => self.open_site(platform::HOMEPAGE),
            Action::CheckUpdate => self.check_update(false),
            Action::MakeShortcut => self.make_shortcut(),
            Action::Associate => self.associate(),
            Action::OpenRecent => self.recent_menu(),
            Action::OpenConfig => self.open_config(),
            Action::ViewHistory => self.view_history(),
            Action::RestoreHistory => self.restore_history(),
            Action::CopyToHistory => self.copy_to_history(),
            Action::PasteFromHistory => self.paste_from_history(),
            Action::FormatJson => self.format_json(),
            Action::McHeader => self.mc_header(),
            Action::NewDatapack => self.new_datapack(),
            Action::SortLines => self.line_op(lineops::Op::Sort),
            Action::SortLinesDesc => self.line_op(lineops::Op::SortDesc),
            Action::UniqueLines => self.line_op(lineops::Op::Unique),
            Action::UpperCase => self.line_op(lineops::Op::Upper),
            Action::LowerCase => self.line_op(lineops::Op::Lower),
            Action::UnicodeEscape => self.line_op(lineops::Op::UnicodeEscape),
            Action::UnicodeUnescape => self.line_op(lineops::Op::UnicodeUnescape),
            Action::UrlEncode => self.line_op(lineops::Op::UrlEncode),
            Action::UrlDecode => self.line_op(lineops::Op::UrlDecode),
            Action::ColorCycle => self.line_op(lineops::Op::ColorCycle),
            Action::Base64Encode => self.line_op(lineops::Op::Base64Encode),
            Action::Base64Decode => self.line_op(lineops::Op::Base64Decode),
            Action::HtmlEscape => self.line_op(lineops::Op::HtmlEscape),
            Action::HtmlUnescape => self.line_op(lineops::Op::HtmlUnescape),
            Action::WidthToggle => self.line_op(lineops::Op::WidthToggle),
            Action::KanaToggle => self.line_op(lineops::Op::KanaToggle),
            Action::CaseCycle => self.line_op(lineops::Op::CaseCycle),
            Action::ReopenClosed => self.reopen_closed(),
            Action::ToggleAutoSave => self.toggle_autosave(),
            Action::ToggleWrap => self.set_wrap(!self.wrap.get()),
            Action::GotoLine => self.goto_line(),
            Action::ConvertEol => self.convert_eol(),
            Action::ChooseTheme => self.choose_theme(),
            Action::ToggleLang => {
                let next = if crate::lang::is_en() { crate::lang::Lang::Ja } else { crate::lang::Lang::En };
                self.perform(Action::SetLang(next));
            }
            Action::SetLang(l) => {
                crate::lang::set(l);
                self.apply_lang();
                self.persist();
                self.flash(crate::lang::tr("日本語に切り替えました", "Switched to English"));
            }
            Action::SetTheme(i) => {
                if let Some(p) = theme::PALETTES.get(i) {
                    theme::set_named(p.name);
                    self.apply_theme();
                    self.persist();
                    self.flash(&format!("{}: {}", crate::lang::tr("配色", "Theme"), p.name));
                }
            }
            Action::EditCustomTheme => {
                if theme::custom().is_none() {
                    theme::store_custom(theme::palette());
                }
                theme::set_named(theme::CUSTOM_NAME);
                self.apply_theme();
                self.persist(); // custom_* を書いてから開く
                self.open_config();
                self.flash(crate::lang::tr("custom_* を書き換えて保存すると反映されます", "Edit custom_* and save to apply"));
            }
            Action::ToggleTheme => {
                theme::set_light(!theme::is_light());
                self.apply_theme();
                self.persist();
                self.flash(if theme::is_light() { crate::lang::tr("ライトテーマ", "Light theme") } else { crate::lang::tr("ダークテーマ", "Dark theme") });
            }
            Action::UndoAll => self.history_all(true),
            Action::RedoAll => self.history_all(false),
            Action::SelectWord => self.select_word(),
            Action::MagicSelect => self.magic_select(),
            Action::Deselect => self.doc().buf.clone().unselect(),
            Action::CopySelection => self.copy_selection(),
            Action::CopyLine => self.copy_line(),
            Action::CutLine => self.cut_line(),
            Action::CopyFileName => self.copy_file_name(),
            Action::ChangeSize => self.ask_size(),
            Action::ToggleFullScreen => self.toggle_fullscreen(),
            Action::CountText => self.show_counts(),
            Action::PasteBefore => self.paste_beside(true),
            Action::PasteAfter => self.paste_beside(false),
        }
        let _ = self.editor.clone().take_focus();
    }

    fn context_menu(self: &Rc<Self>) {
        if let Some(a) = menu::popup(menu::CONTEXT, app::event_x(), app::event_y()) {
            self.perform(a);
        }
    }

    /// ツールバー右の余白（知らせの欄）に短い通知を出し、少ししたら消す。ダイアログは出さない。
    /// 長い文ほど長く出す（1.8〜8 秒）。後から出した物が前の物を消さないよう、同じ文の時だけ消す。
    fn flash(&self, msg: &str) {
        let mut g = self.gap.clone();
        g.set_label(msg);
        g.redraw();
        let mut g2 = self.gap.clone();
        let shown = msg.to_string();
        let secs = (msg.chars().count() as f64 * 0.08).clamp(1.8, 8.0);
        app::add_timeout3(secs, move |_| {
            if g2.label() == shown {
                g2.set_label("");
                g2.redraw();
            }
        });
    }

    fn copy_path(&self) {
        match self.doc().st.borrow().path.as_ref() {
            Some(p) => {
                app::copy(&p.display().to_string());
                self.flash(crate::lang::tr("パスをコピーしました", "Path copied"));
            }
            None => self.flash(crate::lang::tr("未保存のファイル", "Unsaved File")),
        }
    }

    fn copy_file_name(&self) {
        match self.doc().st.borrow().path.as_ref().and_then(|p| p.file_name()) {
            Some(n) => {
                app::copy(&n.to_string_lossy());
                self.flash(crate::lang::tr("ファイル名をコピーしました", "File name copied"));
            }
            None => self.flash(crate::lang::tr("未保存のファイル", "Unsaved File")),
        }
    }

    fn toggle_fullscreen(&self) {
        let mut win = self.win.clone();
        let on = !win.fullscreen_active();
        win.fullscreen(on);
    }

    fn show_counts(&self) {
        let d = self.doc();
        if d.st.borrow().hex {
            return;
        }
        let text = d.buf.selection_text();
        let whole = text.is_empty();
        let (text, scope) = if whole { (d.buf.text(), "") } else { (text, crate::lang::tr("（選択範囲）", " (selection)")) };
        let (cl, wl, ll) = if crate::lang::is_en() { ("Chars", "Words", "Lines") } else { ("文字数", "単語数", "行数") };
        // 全体の行数は行番号と同じ数え方（末尾の改行の後ろの空の行も 1 行）。右端の欄の Lines と合わせる
        let lines = if whole { d.buf.count_lines(0, d.buf.length()) as usize + 1 } else { text.lines().count() };
        self.flash(&format!(
            "{cl}{scope}: {}  {wl}: {}  {ll}: {}",
            document::char_count(&text),
            document::word_count(&text),
            lines
        ));
    }

    fn ask_size(&self) {
        let prompt = if crate::lang::is_en() { format!("Font size ({}-{}, default {})", zoom::MIN, zoom::MAX, zoom::DEFAULT) } else { format!("文字の大きさ（{}〜{}、既定 {}）", zoom::MIN, zoom::MAX, zoom::DEFAULT) };
        let Some(input) = dialog::input_default(&prompt, &self.size.get().to_string()) else { return };
        match input.trim().parse::<i32>() {
            Ok(n) => self.set_size(n),
            Err(_) => self.flash(crate::lang::tr("数字を入れてください", "Enter a number")),
        }
    }

    /// 右クリックの Replace / Ctrl+H: 選択が 1 行（か無選択）なら、検索バーの置換欄へ移る。
    /// 複数行の選択は検索欄に入らないので、従来どおり入力ダイアログで聞く。
    fn replace_action(&self) {
        if self.doc().buf.selection_text().contains(['\n', '\r']) {
            self.replace_selection();
            let _ = self.editor.clone().take_focus();
        } else {
            self.focus_replace();
        }
    }

    /// スマートケース: 大文字が 1 つも無い検索語は、大文字小文字を区別しない（`smart` が false なら常に区別する）。
    /// 正規表現のときは `\S` などのエスケープの文字を大文字に数えない。
    fn ignore_case(needle: &str, smart: bool, regex: bool) -> bool {
        smart && !replace::has_upper(needle, regex)
    }

    /// 検索の一致位置。正規表現・単語単位がオフなら従来の検索（スマートケース）。
    /// 正規表現では、`smart` のとき大文字が 1 つも無ければ大文字小文字を無視する（通常の検索と同じ規則）。
    /// 正規表現が不正なら一致なしとして、`find_err` を立てる。
    fn search_hits(&self, text: &str, needle: &str, smart: bool) -> Vec<(usize, usize)> {
        self.find_err.set(false);
        let (rx, wd) = (self.find_bar.regex(), self.find_bar.word());
        if !rx && !wd {
            return if smart { replace::find_all_smart(text, needle) } else { replace::find_all(text, needle) };
        }
        replace::find_all_regex(text, needle, rx, Self::ignore_case(needle, smart, rx), wd).unwrap_or_else(|e| {
            log::info(TAG, &format!("regex: {e}"));
            self.find_err.set(true);
            Vec::new()
        })
    }

    /// 置換する箇所と置換後の文字列。正規表現がオフなら、一致をそのまま `with` に置き換える。
    fn search_replacements(&self, text: &str, needle: &str, smart: bool, with: &str) -> Vec<(usize, usize, String)> {
        let (rx, wd) = (self.find_bar.regex(), self.find_bar.word());
        if !rx && !wd {
            return self.search_hits(text, needle, smart).into_iter().map(|(s, e)| (s, e, with.to_string())).collect();
        }
        self.find_err.set(false);
        replace::regex_replacements(text, needle, rx, Self::ignore_case(needle, smart, rx), wd, with).unwrap_or_else(|_| {
            self.find_err.set(true);
            Vec::new()
        })
    }

    /// 検索バーの `.*` / `W` が押された: 切り替えて、同じ文字列で検索し直す。
    fn toggle_mode(&self, regex: bool) {
        let (r, w) = (self.find_bar.regex(), self.find_bar.word());
        if regex {
            self.find_bar.set_modes(!r, w);
        } else {
            self.find_bar.set_modes(r, !w);
        }
        if !self.find_bar.input.value().is_empty() {
            self.find_changed();
        }
    }

    /// 検索バーの All / 置換欄の Enter: 検索中の文字列（強調している箇所）を全て置換欄の文字列にする。
    /// 全文を 1 回だけ読み、1 回の編集として書き戻す（「元に戻す」1 回で全て戻る）。置換結果の中は再走査しない。
    /// Repl: いま選んでいる一致を置換欄の文字列に置き換えて、次の一致へ進む（選んでいなければ最初の一致を選ぶだけ）。
    fn replace_one_bar(&self) {
        self.flush_find();
        if self.archive_tree_active() {
            self.flash(crate::lang::tr("フォルダ・zip の一覧では置換できません", "Replace is not available in a folder / zip listing"));
            return;
        }
        let d = self.doc();
        if d.st.borrow().loading {
            return;
        }
        let needle = self.last_search.borrow().clone();
        if needle.is_empty() {
            self.flash(crate::lang::tr("検索する文字列がありません", "No search text"));
            return;
        }
        let smart = self.last_smart.get();
        let text = d.buf.text();
        let with = self.find_bar.replace.value();
        let sel = d.buf.selection_position().map(|(a, b)| (a.min(b).max(0) as usize, a.max(b).max(0) as usize));
        // 選んでいる範囲が一致の 1 つなら、その 1 つだけの置換文字列を作る（全部の一致の置換文字列は作らない）
        let rep = sel.filter(|sel| self.search_hits(&text, &needle, smart).contains(sel)).and_then(|(s, e)| {
            let (rx, wd) = (self.find_bar.regex(), self.find_bar.word());
            if !rx && !wd {
                return Some((s, e, with.clone()));
            }
            replace::replacement_at(&text, &needle, rx, Self::ignore_case(&needle, smart, rx), wd, &with, (s, e)).ok().flatten().map(|w| (s, e, w))
        });
        drop(text);
        let Some((s, e, with)) = rep else {
            self.find_move(true, true);
            return;
        };
        let mut b = d.buf.clone();
        b.replace(s as i32, e as i32, &with);
        b.unselect();
        self.editor.clone().set_insert_position((s + with.len()) as i32);
        // 強調で見つけた範囲を、そのまま次の一致への移動に使う
        let hits = self.highlight_hits(&needle, smart);
        self.show_find_count(&needle, hits.len());
        self.select_hit(&hits, true, true);
    }

    fn replace_all_bar(&self) {
        self.flush_find();
        if self.archive_tree_active() {
            self.flash(crate::lang::tr("フォルダ・zip の一覧では置換できません", "Replace is not available in a folder / zip listing"));
            return;
        }
        let d = self.doc();
        if d.st.borrow().loading {
            return;
        }
        let needle = self.last_search.borrow().clone();
        if needle.is_empty() {
            self.flash(crate::lang::tr("検索する文字列がありません", "No search text"));
            return;
        }
        let with = self.find_bar.replace.value();
        let text = d.buf.text();
        let reps = self.search_replacements(&text, &needle, self.last_smart.get(), &with);
        let hits = &reps;
        if hits.is_empty() {
            self.set_find_count(crate::lang::tr("見つかりません", "Not found"));
            self.flash(if self.find_err.get() { crate::lang::tr("正規表現が不正です", "Invalid regex") } else { crate::lang::tr("見つかりません", "Not found") });
            return;
        }
        let new_text = replace::apply_replacements(&text, &reps);
        let pos = self.editor.insert_position();
        let mut b = d.buf.clone();
        b.replace(0, b.length(), &new_text);
        let pos = b.utf8_align(pos.min(b.length()));
        self.editor.clone().set_insert_position(pos);
        log::info(TAG, &format!("replace: {} 件", hits.len()));
        let n = self.highlight(&needle, self.last_smart.get());
        self.show_find_count(&needle, n);
        self.flash(&if crate::lang::is_en() { format!("Replaced {}", hits.len()) } else { format!("{} 件を置換しました", hits.len()) });
    }

    /// 選択文字列を全て別の文字列に置き換える（複数行の選択用）。全文を 1 回だけ読み、1 回の編集として書き戻す
    /// （「元に戻す」1 回で全て戻る）。
    fn replace_selection(&self) {
        let d = self.doc();
        if d.st.borrow().loading {
            return;
        }
        let target = d.buf.selection_text();
        if target.is_empty() {
            confirm::message(crate::lang::tr("先に置換したい文字列を選択してください。", "Select the text to replace first."));
            return;
        }
        let shown: String = target.chars().take(40).collect();
        let more = if target.chars().count() > 40 { "…" } else { "" };
        let Some(with) = dialog::input_default(&if crate::lang::is_en() { format!("Replace \"{shown}{more}\" with what? (replace all)") } else { format!("「{shown}{more}」を何に置き換えますか（全て置換）") }, "") else {
            return;
        };
        let text = d.buf.text();
        match replace::replace_all(&text, &target, &with) {
            Some((new_text, n)) => {
                let pos = self.editor.insert_position();
                let mut b = d.buf.clone();
                b.replace(0, b.length(), &new_text);
                let pos = b.utf8_align(pos.min(b.length()));
                self.editor.clone().set_insert_position(pos);
                log::info(TAG, &format!("replace: {n} 件"));
                self.flash(&if crate::lang::is_en() { format!("Replaced {n}") } else { format!("{n} 件を置換しました") });
            }
            None => self.flash(crate::lang::tr("見つかりません", "Not found")),
        }
    }

    fn style_table(font: Font, size: i32) -> Vec<StyleTableEntryExt> {
        vec![
            StyleTableEntryExt { color: rgb(color_text()), font, size, attr: TextAttr::None, bgcolor: rgb(color_main()) },
            StyleTableEntryExt { color: rgb(color_text()), font, size, attr: TextAttr::BgColor, bgcolor: rgb(mix(color_main(), color_accent(), 40)) },
            // 'C' 以降はコードの色分け（mcfunction.rs の定数と同じ順。code.rs も同じ文字を使う）
            Self::syntax(color_subtext(), font, size),
            Self::syntax(color_accent(), font, size),
            Self::syntax(mix(color_text(), (200, 120, 230), 80), font, size),
            Self::syntax(mix(color_text(), (90, 170, 240), 80), font, size),
            Self::syntax(mix(color_text(), (230, 170, 60), 80), font, size),
            Self::syntax(mix(color_text(), (120, 200, 120), 80), font, size),
            Self::syntax(mix(color_text(), (240, 110, 110), 80), font, size),
            // 'J' 確実な誤り: 色は変えずに下線だけ
            StyleTableEntryExt { color: rgb(mix(color_text(), (240, 80, 80), 70)), font, size, attr: TextAttr::Underline, bgcolor: rgb(color_main()) },
            // 'K' 押せる文字（新しい版の知らせの「更新する／更新しない」）: 強調の色で下線
            StyleTableEntryExt { color: rgb(color_accent()), font, size, attr: TextAttr::Underline, bgcolor: rgb(color_main()) },
        ]
    }

    fn syntax(color: (u8, u8, u8), font: Font, size: i32) -> StyleTableEntryExt {
        StyleTableEntryExt { color: rgb(color), font, size, attr: TextAttr::None, bgcolor: rgb(color_main()) }
    }

    /// フォントファイル（.ttf / .otf）を選び、編集領域・行番号・ハイライトに適用する。
    /// 選んだフォントは config.txt の `font=` に残り、次の起動でも使う。
    fn choose_font(&self) {
        let mut dlg = NativeFileChooser::new(FileDialogType::BrowseFile);
        dlg.set_title(crate::lang::tr("フォントファイルを選択（.ttf / .otf）", "Select Font File (.ttf or .otf)"));
        dlg.set_filter(crate::lang::tr("フォントファイル\t*.{ttf,otf}", "Font files\t*.{ttf,otf}"));
        if let Some(d) = platform::font_dir() {
            let _ = dlg.set_directory(&d);
        }
        dlg.show();
        let path = dlg.filename();
        if path.as_os_str().is_empty() {
            return; // キャンセル
        }
        // App::load_font は読んだフォントを固定の枠（番号 16）に入れる。一度に使えるのは 1 つだけで、
        // 選び直すと前のフォント（同梱の NeoFont を含む）は置き換わる。
        match self.app.load_font(&path) {
            Ok(name) if Font::by_name(&name).bits() == LOADED_FONT_SLOT => {
                self.apply_font(Font::by_name(&name));
                *self.font_path.borrow_mut() = Some(path.clone());
                self.persist();
                log::info(TAG, &format!("font: {name}"));
                self.flash(crate::lang::tr("フォントを変更しました", "Font changed"));
            }
            other => {
                let why = match other {
                    Ok(name) => if crate::lang::is_en() { format!("could not use \"{name}\"") } else { format!("「{name}」を使えませんでした") },
                    Err(e) => e.to_string(),
                };
                log::error(TAG, &format!("フォントの読込に失敗: {} ({why})", log::file_name(&path.to_string_lossy())));
                confirm::alert(&if crate::lang::is_en() { format!("Could not load the font. Check that it is a valid font file (.ttf / .otf).\n\n{}\n{why}", path.display()) } else { format!("フォントを読み込めませんでした。有効なフォントファイル（.ttf / .otf）か確認してください。\n\n{}\n{why}", path.display()) });
            }
        }
    }

    /// 同梱の NeoFont（既定のフォント）に戻す。
    fn reset_font(&self) {
        let loaded = platform::bundled_font_path()
            .map_err(|e| e.to_string())
            .and_then(|p| self.app.load_font(&p).map_err(|e| e.to_string()));
        match loaded {
            Ok(name) if Font::by_name(&name).bits() == LOADED_FONT_SLOT => {
                self.apply_font(Font::by_name(&name));
                *self.font_path.borrow_mut() = None;
                self.persist();
                log::info(TAG, &format!("font: {name} (default)"));
                self.flash(crate::lang::tr("既定のフォント", "Default font"));
            }
            other => {
                let why = match other {
                    Ok(name) => if crate::lang::is_en() { format!("could not use \"{name}\"") } else { format!("「{name}」を使えませんでした") },
                    Err(e) => e,
                };
                log::error(TAG, &format!("既定フォントに戻せませんでした: {why}"));
                confirm::alert(&if crate::lang::is_en() { format!("Could not restore the default font.\n\n{why}") } else { format!("既定のフォントに戻せませんでした。\n\n{why}") });
            }
        }
    }

    /// 同梱の README を本文のタブとして、Markdown の Preview で開く（すでに開いていればそのタブへ移る）。
    fn open_readme(self: &Rc<Self>) {
        let Some(d) = self.open_bundled("README.md", &markdown::readme_to_md(README_TEXT)) else { return };
        d.format_auto.set(false);
        d.preview_as.set(Some(viewmode::Kind::Markdown));
        self.set_preview_for(&d, true);
    }

    /// 何も開いていない（空の新規タブ 1 つだけ）なら、そのタブを説明のタブにする。
    fn show_welcome_if_empty(self: &Rc<Self>) {
        let only = { let docs = self.docs.borrow(); (docs.len() == 1).then(|| Rc::clone(&docs[0])) };
        let Some(blank) = only.filter(|d| d.is_pristine()) else { return };
        let Some(d) = self.open_bundled(crate::ui::welcome::TITLE, &crate::ui::welcome::text()) else { return };
        d.format_auto.set(false);
        d.preview_as.set(Some(viewmode::Kind::Markdown));
        self.set_preview_for(&d, true);
        self.remove_doc(blank.id);
    }

    /// 第三者のライセンス文を、本文のタブとして文字のまま開く（長いので Preview にはしない）。
    fn open_licenses(self: &Rc<Self>) {
        self.open_bundled("THIRD_PARTY_LICENSES.txt", THIRD_PARTY_LICENSES);
    }

    /// 前回が異常終了だったら、その記録を一番後ろのタブに出す（表示は切り替えない）。
    fn show_crash_report(self: &Rc<Self>) {
        let Some((report, kept)) = crate::crashlog::take() else { return };
        let head = if crate::lang::is_en() { "The last session ended unexpectedly. This is the record of it.\nIt is only on this computer and is not sent anywhere. Attach it when you report the problem." } else { "前回は異常終了しました。その時の記録です。\nこの PC の中にだけあり、どこにも送っていません。不具合を知らせる時に添えてください。" };
        let text = format!("{head}\n{}\n\n{report}", kept.display());
        let d = self.new_doc();
        self.set_text_quiet(&d, &text);
        {
            let mut st = d.st.borrow_mut();
            st.title = Some(PathBuf::from(crate::lang::tr("前回の異常終了", "Crash report")));
            st.chars = document::char_count(&text);
        }
        self.refresh_tabs();
        self.flash(crate::lang::tr("前回は異常終了しました", "Last session crashed"));
    }

    /// 同梱の文を、保存先の無いタブとして開く。同じ名前のタブがあれば、そこへ移るだけ（None）。
    fn open_bundled(self: &Rc<Self>, name: &str, text: &str) -> Option<Rc<Doc>> {
        let title = PathBuf::from(name);
        let open = self.docs.borrow().iter().find(|d| d.st.borrow().path.is_none() && d.st.borrow().title.as_ref() == Some(&title)).cloned();
        if let Some(d) = open {
            self.activate(d.id);
            return None;
        }
        let d = self.new_doc();
        self.set_text_quiet(&d, text);
        {
            let mut st = d.st.borrow_mut();
            st.title = Some(title);
            st.chars = document::char_count(text);
        }
        self.activate(d.id);
        self.refresh_tabs();
        Some(d)
    }

    /// 今のパレットに合わせて、画面の色を全部塗り直す（モードの切替・設定ファイルの反映のとき）。
    /// 言語を切り替えたあと、作るときに決めた名前・ツールチップを今の言語に合わせ直す。
    /// メニュー・確認画面・お知らせは出すたびに言語を見るので、ここでは触らない。
    fn apply_lang(&self) {
        toolbar::relabel(&self.bar, &self.top_pin, &self.gap);
        // 説明のタブも今の言語で書き直す
        let welcome: Vec<Rc<Doc>> = self.docs.borrow().iter().filter(|d| d.is_welcome()).cloned().collect();
        for d in welcome {
            self.set_text_quiet(&d, &crate::ui::welcome::text());
            if self.is_active(&d) {
                self.set_preview_for(&d, true);
            }
        }
        self.refresh_tabs();
        self.refresh_title();
    }

    fn apply_theme(&self) {
        skin::apply_globals();
        skin::style_scrollbars(&self.editor);
        skin::style_scrollbars(&self.preview);
        let mut ed = self.editor.clone();
        ed.set_color(rgb(color_main()));
        ed.set_text_color(rgb(color_text()));
        ed.set_cursor_color(rgb(color_accent()));
        ed.set_selection_color(rgb(color_accent()));
        ed.set_linenumber_bgcolor(rgb(color_sub()));
        ed.set_linenumber_fgcolor(rgb(color_subtext()));
        if self.styled.get() {
            // Search のハイライトの「通常」の文字色と地色もパレットに合わせる
            self.attach_styles(&self.doc(), self.font.get(), self.size.get());
        }
        ed.redraw();
        self.refresh_preview();
        self.win.clone().set_color(rgb(color_main()));
        toolbar::restyle(&self.bar, &self.gap);
        toolbar::refresh_icon_tips(&self.bar);
        searchbar::restyle(&self.find_bar);
        let mut tb = self.tabbar.borrow().clone();
        tb.set_color(rgb(color_sub()));
        tabs::restyle_chip(&mut self.chip.clone());
        tabs::restyle_chip(&mut self.view_chip.clone());
        self.style_pin();
        // タブは色を持った部品の集まりなので、作り直して新しい色にする（メインループの中で呼ぶ）
        *self.tabs_shown.borrow_mut() = (Vec::new(), 0);
        self.refresh_tabs();
        self.win.clone().redraw();
        log::info(TAG, &format!("theme: {}", theme::current_name()));
    }

    fn apply_font(&self, font: Font) {
        self.font.set(font);
        let mut ed = self.editor.clone();
        ed.set_text_font(font);
        ed.set_linenumber_font(font);
        self.find_bar.input.clone().set_text_font(font);
        if self.styled.get() {
            self.attach_styles(&self.doc(), font, self.size.get());
        }
        ed.redraw();
    }

    /// 文書のスタイルバッファを編集領域に付ける。大きな文書（色分けも強調もしない大きさ）で、まだスタイルバッファが無ければ、
    /// 本文と同じ大きさのバッファを作らずに外す（一度でも検索や色分けを使うと、以後の全文書に作っていた）。
    fn attach_styles(&self, d: &Doc, font: Font, size: i32) {
        let mut ed = self.editor.clone();
        if d.sbuf.borrow().is_none() && d.buf.length() > LIVE_COUNT_LIMIT {
            detach_styles(&ed);
        } else {
            let sb = self.ensure_sbuf(d);
            ed.set_highlight_data_ext(sb, Self::style_table(font, size));
        }
    }

    /// 文書のスタイルバッファ（まだ無ければ本文と同じ長さで作る）。
    fn ensure_sbuf(&self, d: &Doc) -> TextBuffer {
        if let Some(sb) = d.sbuf.borrow().as_ref() {
            return sb.clone();
        }
        let mut sb = TextBuffer::default();
        sb.set_text(&"A".repeat(d.buf.length() as usize));
        *d.sbuf.borrow_mut() = Some(sb.clone());
        sb
    }

    /// 表示中の文書のハイライト用スタイルバッファを（まだ無ければ）作って編集領域に付ける。
    fn style_buffer(&self) -> TextBuffer {
        let d = self.doc();
        self.styled.set(true);
        let sb = self.ensure_sbuf(&d);
        self.editor.clone().set_highlight_data_ext(sb.clone(), Self::style_table(self.font.get(), self.size.get()));
        sb
    }

    /// 右クリックの Search: 選択文字列と同じ箇所を全て黄色にする（厳密）。何も選択していなければ消す。
    /// 検索バーにも同じ文字列を入れる（F3 で次へ進める）。複数行の選択は入力欄に入らないので、強調だけ。
    fn search_selection(&self) {
        let sel = self.doc().buf.selection_text();
        let needle = sel.trim();
        self.last_smart.set(false);
        if !needle.is_empty() {
            self.find_bar.set_modes(false, false); // 選んだ文字列は、文字どおりに探す
        }
        if !needle.contains(['\n', '\r']) {
            self.find_bar.input.clone().set_value(needle);
            *self.last_search.borrow_mut() = needle.to_string();
        }
        let n = self.highlight(needle, false);
        self.show_find_count(needle, n);
        if !needle.is_empty() && !needle.contains(['\n', '\r']) {
            self.find_bar.set_open(true); // 件数と ← → が見えるように開く（フォーカスは編集領域のまま）
        }
    }

    /// `needle` と同じ箇所を全て黄色にして、その数を返す。空なら強調を消す（0）。
    /// `smart` なら大文字小文字を（小文字だけで探すときは）無視する。
    fn highlight(&self, needle: &str, smart: bool) -> usize {
        self.highlight_hits(needle, smart).len()
    }

    /// 強調を付け、見つかった範囲を返す（移動にそのまま使えるように）。
    fn highlight_hits(&self, needle: &str, smart: bool) -> Vec<(usize, usize)> {
        let d = self.doc();
        let path = d.st.borrow().path.clone();
        let syntax = code::has_syntax(path.as_deref()) && !d.st.borrow().hex;
        let has_links = d.update.borrow().is_some();
        if needle.is_empty() && !syntax && !has_links {
            if let Some(sb) = d.sbuf.borrow().as_ref() {
                let mut sb = sb.clone();
                sb.set_text(&"A".repeat(d.buf.length() as usize));
            }
            return Vec::new();
        }
        let text = d.buf.text();
        let hits = if needle.is_empty() {
            Vec::new()
        } else {
            self.search_hits(&text, needle, smart)
        };
        let mut styles = if syntax { code::syntax_styles(path.as_deref(), &text) } else { None }.unwrap_or_else(|| vec![b'A'; text.len()]);
        if has_links {
            for (s, e, _) in crate::neo::update::links(&text, crate::lang::is_en()) {
                styles[s..e].fill(b'K');
            }
        }
        for &(s, e) in &hits {
            styles[s..e].fill(b'B');
        }
        let mut sb = self.style_buffer();
        // 英字だけなので常に有効な UTF-8
        sb.set_text(std::str::from_utf8(&styles).unwrap_or(""));
        self.editor.clone().redraw();
        hits
    }

    /// 検索バーの件数の欄。
    /// 開いていれば件数の欄に、いつでもツールチップに出す。
    fn set_find_count(&self, text: &str) {
        let invalid = self.find_err.get() && (text == "Not found" || text == "見つかりません");
        self.find_bar.set_status(if invalid { crate::lang::tr("正規表現が不正です", "Invalid regex") } else { text });
    }

    /// 見つかった数を出す（0 件は Not found、空の検索は何も出さない）。
    fn show_find_count(&self, needle: &str, n: usize) {
        self.set_find_count(&if needle.is_empty() { String::new() } else if n == 0 { crate::lang::tr("見つかりません", "Not found").to_string() } else { if crate::lang::is_en() { format!("{n} found") } else { format!("{n} 件") } });
    }

    /// いま見ているのが、フォルダ・zip の一覧（木）か。そのタブでは、検索は本文ではなく、一覧の中の名前を探す。
    fn archive_tree_active(&self) -> bool {
        let d = self.doc();
        d.preview.get() && d.archive.borrow().is_some() && self.nbt_tree.tree.visible()
    }

    /// フォルダ・zip の一覧を、検索中の文字列で作り直す。一致した項目の数を検索バーに出す。
    /// 名前の一致はすぐ出し、本文の一致は裏で探して、できたら加える（`on_archive_content`）。
    /// `select` なら、最初の一致を選んで見える所へ出す。
    fn archive_find(&self, select: bool) {
        let d = self.doc();
        let needle = self.last_search.borrow().trim().to_string();
        self.render_archive_tree(&d);
        // 打ち直されたので、前の本文の検索は打ち切らせる
        let gen = self.arch_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if needle.is_empty() {
            *self.arch_content.borrow_mut() = None;
            self.set_find_count("");
            return;
        }
        let cached = self.arch_content.borrow().as_ref().is_some_and(|(id, n, _)| *id == d.id && *n == needle);
        let n = self.nbt_tree.hit_count();
        if cached {
            self.show_find_count(&needle, n);
        } else {
            self.show_searching(n);
            self.start_content_search(&d, needle, gen);
        }
        if select && n > 0 {
            self.nbt_tree.step_hit(true);
        }
    }

    /// 本文を探している間の表示（それまでに見つかった数と「検索中」）。
    fn show_searching(&self, n: usize) {
        let text = if crate::lang::is_en() { format!("{n} found (searching contents...)") } else { format!("{n} 件（本文を検索中…）") };
        self.set_find_count(&text);
    }

    /// フォルダ・zip・ディスクのイメージの中のファイルの本文を、裏で探す（tar 系は名前だけ）。
    fn start_content_search(&self, d: &Rc<Doc>, needle: String, gen: u64) {
        let Some(root) = d.st.borrow().path.clone() else { return };
        if !archive::can_search_contents(&root) {
            // tar 系は目録しか読めない。本文の一致は無しとして終える（「検索中…」のまま残さない）
            self.tx.send(Msg::ArchiveContent(d.id, needle, Vec::new()));
            return;
        }
        let Some(entries) = d.archive.borrow().clone() else { return };
        let (id, tx, cur) = (d.id, self.tx, self.arch_gen.clone());
        thread::spawn(move || {
            let cancel = || cur.load(std::sync::atomic::Ordering::SeqCst) != gen;
            // 打っている途中で読み始めないよう、少し待つ（その間に打ち直されたら、何もしない）
            thread::sleep(std::time::Duration::from_millis(250));
            if cancel() {
                return;
            }
            let hits = archive::search_contents(&root, &*entries, &needle, &cancel);
            if !cancel() {
                tx.send(Msg::ArchiveContent(id, needle, hits));
                app::awake();
            }
        });
    }

    /// 検索中の文字列を含む行を、フォルダ・zip の中のファイルから集めて、新しいタブに並べる。
    fn list_hits(&self) {
        use std::sync::atomic::Ordering;
        self.flush_find();
        let d = self.doc();
        let root = d.st.borrow().path.clone();
        let (Some(root), Some(entries)) = (root, d.archive.borrow().clone()) else {
            self.flash(crate::lang::tr("フォルダ・zip で使えます", "For folders and zips"));
            return;
        };
        if !archive::can_search_contents(&root) {
            self.flash(crate::lang::tr("本文を探せない形式です", "Cannot search inside"));
            return;
        }
        let needle = self.last_search.borrow().trim().to_string();
        if needle.is_empty() {
            self.focus_find();
            self.flash(crate::lang::tr("検索する文字を入れてください", "Type what to find"));
            return;
        }
        let gen = self.hits_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.flash(crate::lang::tr("行を集めています…", "Collecting lines..."));
        let (id, tx, cur) = (d.id, self.tx, self.hits_gen.clone());
        thread::spawn(move || {
            let cancel = || cur.load(Ordering::SeqCst) != gen;
            let (hits, cut) = archive::search_lines(&root, &*entries, &needle, &cancel);
            if !cancel() {
                tx.send(Msg::LineHits(id, gen, root, needle, hits, cut));
                app::awake();
            }
        });
    }

    fn on_line_hits(self: &Rc<Self>, id: u64, gen: u64, root: PathBuf, needle: String, hits: Vec<linehits::Hit>, cut: bool) {
        if self.find(id).is_none() || self.hits_gen.load(std::sync::atomic::Ordering::SeqCst) != gen {
            return; // 元のタブを閉じた・新しく頼み直した
        }
        if hits.is_empty() {
            self.flash(&if crate::lang::is_en() { "No matching lines".to_string() } else { "一致する行はありません".to_string() });
            return;
        }
        let here = self.active.get() == id;
        let d = self.new_doc();
        d.format_auto.set(false); // 本文から Markdown などと見なさない
        let text = linehits::render(&hits, &needle, cut, crate::lang::is_en());
        self.set_text_quiet(&d, &text);
        // 題名は 1 つの名前として出すので、フォルダの区切りになる文字は使わない
        let short: String = needle.chars().take(24).map(|c| if matches!(c, '/' | '\\') { ' ' } else { c }).collect();
        {
            let mut st = d.st.borrow_mut();
            st.title = Some(PathBuf::from(format!("{}: {short}", crate::lang::tr("検索", "Search"))));
            st.hits_root = Some(root);
            st.chars = document::char_count(&text);
        }
        if here {
            self.activate(d.id);
            let _ = self.editor.clone().take_focus();
            self.flash(&if crate::lang::is_en() { format!("{} lines", hits.len()) } else { format!("{} 行", hits.len()) });
        } else {
            self.flash(crate::lang::tr("一致した行をタブに出しました", "Lines are in a new tab"));
        }
        self.refresh_tabs();
    }

    /// 一致した行の一覧で、カーソルのある行の場所を開く。扱ったら true。
    fn open_hit_at_cursor(self: &Rc<Self>) -> bool {
        let d = self.doc();
        let Some(root) = d.st.borrow().hits_root.clone() else { return false };
        let row = d.buf.line_text(self.editor.insert_position());
        let Some((rel, line, col)) = linehits::parse(&row) else { return false };
        match Self::archive_file(&root, rel) {
            Some(Ok(p)) if p.is_file() => self.open_at(p, line, col),
            Some(Err(e)) => confirm::alert(&format!("{rel}\n{e}")),
            _ => self.flash(crate::lang::tr("ファイルが見つかりません", "File not found")),
        }
        true
    }

    /// 本文の検索ができた: 今の検索語と同じなら、一覧に本文の一致を加えて作り直す（選んでいた所はそのまま）。
    fn on_archive_content(&self, id: u64, needle: String, paths: Vec<String>) {
        let d = self.doc();
        if d.id != id || self.last_search.borrow().trim() != needle || !self.archive_tree_active() {
            return;
        }
        let before = self.nbt_tree.selected_path();
        *self.arch_content.borrow_mut() = Some((id, needle.clone(), paths.into_iter().collect()));
        self.render_archive_tree(&d);
        let n = self.nbt_tree.hit_count();
        self.show_find_count(&needle, n);
        let kept = before.is_some_and(|p| self.nbt_tree.select_path(&p));
        if !kept && n > 0 {
            self.nbt_tree.step_hit(true);
        }
    }

    /// 検索バーの文字列が変わった: 全てを強調し、いまの位置から先の最初の 1 件を選ぶ（入力しても飛ばない）。
    /// フォルダ・zip のタブでは、一覧を一致する名前だけに絞る。
    /// 検索欄の入力を 0.1 秒待ってまとめてから探す（連打のたびに全文を探さない）。
    fn schedule_find_changed(self: &Rc<Self>) {
        if self.find_pending.replace(true) {
            return;
        }
        let ui = Rc::clone(self);
        app::add_timeout3(FIND_DELAY_SECS, move |_| {
            if ui.find_pending.get() {
                ui.find_changed();
            }
        });
    }

    /// 待っている検索欄の入力があれば、いま探す（Enter・F3・置換が、古い文字列で動かないように）。
    fn flush_find(&self) {
        if self.find_pending.get() {
            self.find_changed();
        }
    }

    fn find_changed(&self) {
        self.find_pending.set(false);
        let needle = self.find_bar.input.value();
        *self.last_search.borrow_mut() = needle.clone();
        self.last_smart.set(true);
        if self.archive_tree_active() {
            self.archive_find(true);
            return;
        }
        if self.doc().buf.length() > LIVE_COUNT_LIMIT {
            // 大きな文書は、打つたびには探さない（Enter・F3 で探す）。前の強調は消す
            self.highlight("", true);
            self.set_find_count(if needle.is_empty() { "" } else { crate::lang::tr("Enter で検索", "Press Enter to search") });
            return;
        }
        let hits = self.highlight_hits(&needle, true);
        self.show_find_count(&needle, hits.len());
        if !hits.is_empty() {
            self.select_hit(&hits, true, true);
        }
    }

    /// 検索中なら、いまの文書に強調を付け直す（タブの切替・読込の後）。選択は動かさない。
    fn refresh_find(&self) {
        let needle = self.last_search.borrow().clone();
        let d = self.doc();
        if self.archive_tree_active() {
            // 別のタブから移ってきた: 検索中の文字列で一覧を絞り直し、本文の検索も（まだなら）始める
            self.archive_find(false);
            return;
        }
        let syntax = code::has_syntax(d.st.borrow().path.as_deref()) || d.update.borrow().is_some();
        if needle.is_empty() && !syntax {
            // 前の検索の強調がこの文書に残っていれば消す（文書ごとにスタイルを持つので、切り替えた先に古い黄色が残る）
            self.highlight("", false);
            return;
        }
        if d.buf.length() > LIVE_COUNT_LIMIT {
            return;
        }
        let n = self.highlight(&needle, self.last_smart.get());
        self.show_find_count(&needle, n);
    }

    /// Ctrl+F: 検索バーへ移る。編集領域で選んでいる 1 行の文字列があれば、それを検索する（検索中の文字列そのものなら置き換えない）。
    /// 虫眼鏡: 閉じているか空なら開いて検索欄へ。開いていれば全てを強調して次の一致を選ぶ。
    fn search_button(&self) {
        let needle = self.find_bar.input.value();
        if !self.find_bar.is_open() || needle.is_empty() {
            self.focus_find();
        } else if *self.last_search.borrow() != needle {
            self.find_changed();
        } else if self.archive_tree_active() || self.find_pending.get() {
            self.find_move(true, false);
        } else {
            // 強調と移動で同じ規則（last_smart）を使い、見つけた範囲をそのまま移動に使う（全文を 2 度探さない）
            let hits = self.highlight_hits(&needle, self.last_smart.get());
            self.select_hit(&hits, true, false);
        }
    }

    fn focus_find(&self) {
        self.prefill_find();
        let _ = self.find_bar.input.clone().take_focus();
        self.select_all_find();
    }

    /// 検索バーを開く。編集領域で選んでいる 1 行の文字列があれば、それを検索欄に入れて検索する。
    /// 入れたなら true（選択したものと同じ大文字小文字で探すかどうかは、呼び出し側が決める）。
    fn prefill_find(&self) -> bool {
        self.find_bar.set_open(true);
        let sel = self.doc().buf.selection_text();
        let sel = sel.trim();
        let mut input = self.find_bar.input.clone();
        if !sel.is_empty() && !sel.contains(['\n', '\r']) && sel.to_lowercase() != input.value().to_lowercase() {
            input.set_value(sel);
            self.find_changed();
            return true;
        }
        false
    }

    /// Ctrl+H / 右クリックの Replace: 検索バーを開いて置換欄へ移る。選んだ文字列は、選んだとおり（大文字小文字を区別して）探す。
    fn focus_replace(&self) {
        if self.prefill_find() {
            let needle = self.find_bar.input.value();
            self.last_smart.set(false);
            self.find_bar.set_modes(false, false); // 選んだ文字列は、文字どおりに探す
            let n = self.highlight(&needle, false);
            self.show_find_count(&needle, n);
        }
        let mut r = self.find_bar.replace.clone();
        let _ = r.take_focus();
        let _ = r.set_mark(0);
        let _ = r.set_position(r.value().len() as i32);
    }

    /// Esc: 検索バーを閉じて（文字列と強調は残す。F3 で続けられる）、編集領域へ戻る。
    fn close_find(&self) {
        self.find_bar.set_open(false);
        let _ = self.editor.clone().take_focus();
    }

    /// 検索バーの入力欄の文字を全て選ぶ（そのまま打ち直せるように）。
    fn select_all_find(&self) {
        let mut input = self.find_bar.input.clone();
        let _ = input.set_mark(0);
        let _ = input.set_position(input.value().len() as i32);
    }

    /// 検索バーの×: 文字列と強調を消して、編集領域へ戻る。
    fn clear_find(&self) {
        self.find_bar.input.clone().set_value("");
        self.last_search.borrow_mut().clear();
        if self.archive_tree_active() {
            self.archive_find(false); // 絞りを外して、一覧を元に戻す
        } else {
            self.highlight("", true);
        }
        self.set_find_count("");
        self.close_find();
    }

    /// 検索バーの入力欄で受けるキー: Enter / Shift+Enter で次・前、Esc と Tab で編集領域へ戻る、Ctrl+F で全選択。
    /// それ以外のショートカット（F3・Ctrl+S・Ctrl+T など）は全体の処理（handle）へ回す。
    fn find_key(self: &Rc<Self>, ev: Event) -> bool {
        if self.dnd_event(ev) {
            return true;
        }
        if ev == Event::Focus {
            self.find_bar.set_open(true); // 検索欄が使われたら、真下に置換の段を出す
            return false;
        }
        if ev != Event::KeyDown && ev != Event::Shortcut {
            return false;
        }
        let key = app::event_key();
        let f3 = Key::from_i32(Key::F1.bits() + 2);
        if app::is_event_command() || app::is_event_ctrl() {
            if key == Key::from_char('f') && app::is_event_shift() {
                self.list_hits();
                return true;
            }
            if key == Key::from_char('f') {
                self.select_all_find();
                return true;
            }
            // Ctrl+Y は、ここでは編集領域のやり直しにしない
            return key != Key::from_char('y') && self.handle(ev);
        }
        match key {
            Key::Enter | Key::KPEnter => {
                self.find_move(!app::is_event_shift(), false);
                true
            }
            Key::Escape => {
                self.close_find();
                true
            }
            Key::Tab => {
                let _ = self.find_bar.replace.clone().take_focus(); // 検索欄 → 置換欄
                true
            }
            k if k == f3 => self.handle(ev),
            _ => false,
        }
    }

    /// 置換欄で受けるキー: Enter で全て置換、Esc で閉じる、Tab で編集領域へ。それ以外のショートカットは全体の処理へ回す。
    fn replace_key(self: &Rc<Self>, ev: Event) -> bool {
        if self.dnd_event(ev) {
            return true;
        }
        if ev == Event::Focus {
            self.find_bar.set_open(true);
            return false;
        }
        if ev != Event::KeyDown && ev != Event::Shortcut {
            return false;
        }
        let key = app::event_key();
        let f3 = Key::from_i32(Key::F1.bits() + 2);
        if app::is_event_command() || app::is_event_ctrl() {
            if key == Key::from_char('h') {
                let mut r = self.find_bar.replace.clone();
                let _ = r.set_mark(0);
                let _ = r.set_position(r.value().len() as i32);
                return true;
            }
            return key != Key::from_char('y') && self.handle(ev);
        }
        match key {
            Key::Enter | Key::KPEnter => {
                self.replace_all_bar();
                true
            }
            Key::Escape => {
                self.close_find();
                true
            }
            Key::Tab => {
                let _ = self.editor.clone().take_focus();
                true
            }
            k if k == f3 => self.handle(ev),
            _ => false,
        }
    }

    /// 検索中の文字列の、次（または前）の 1 件を選ぶ。末尾（先頭）の先は反対側へ戻る。
    /// `keep_current` なら、いま選んでいる一致もそのまま使う（入力のたびに先へ飛ばないように）。
    fn find_move(&self, forward: bool, keep_current: bool) {
        if self.find_pending.get() {
            // 入力を待っている間の Enter: いまの文字列で探し直す（強調と最初の一致への移動は find_changed がする）
            let before = self.last_search.borrow().clone();
            self.find_changed();
            if *self.last_search.borrow() != before && self.doc().buf.length() <= LIVE_COUNT_LIMIT {
                return;
            }
        }
        let needle = self.last_search.borrow().clone();
        if needle.is_empty() {
            self.focus_find(); // 何も探していなければ、検索バーへ移る
            return;
        }
        if self.archive_tree_active() {
            // フォルダ・zip: 一致した項目を、次・前へ選ぶ（木は検索中の文字列で絞ってある）
            match self.nbt_tree.step_hit(forward) {
                Some((i, n)) => {
                    let text = format!("{i}/{n}");
                    self.set_find_count(&text);
                    if !self.find_bar.is_open() {
                        self.flash(&text);
                    }
                }
                None => {
                    self.set_find_count(crate::lang::tr("見つかりません", "Not found"));
                    if !self.find_bar.is_open() {
                        self.flash(crate::lang::tr("見つかりません", "Not found"));
                    }
                }
            }
            return;
        }
        let d = self.doc();
        let text = d.buf.text();
        let hits = self.search_hits(&text, &needle, self.last_smart.get());
        drop(text);
        self.select_hit(&hits, forward, keep_current);
    }

    /// 見つかった範囲から、カーソルの次（前）の一致を選ぶ。
    fn select_hit(&self, hits: &[(usize, usize)], forward: bool, keep_current: bool) {
        let d = self.doc();
        if hits.is_empty() {
            self.set_find_count(crate::lang::tr("見つかりません", "Not found"));
            if !self.find_bar.is_open() {
                self.flash(if self.find_err.get() { crate::lang::tr("正規表現が不正です", "Invalid regex") } else { crate::lang::tr("見つかりません", "Not found") });
            }
            return;
        }
        let (cs, ce) = d.buf.selection_position().map_or_else(
            || {
                let p = self.editor.insert_position().max(0) as usize;
                (p, p)
            },
            |(a, b)| (a.min(b).max(0) as usize, a.max(b).max(0) as usize),
        );
        let found = if forward {
            let from = if keep_current { cs } else { ce.max(cs) };
            hits.iter().find(|h| h.0 >= from).or(hits.first())
        } else {
            hits.iter().rev().find(|h| h.1 <= cs).or(hits.last())
        };
        if let Some(&(s, e)) = found {
            self.set_selection(s, e);
            self.editor.clone().show_insert_position();
            let n = hits.iter().position(|h| h.0 == s).map_or(0, |i| i + 1);
            let text = format!("{n}/{}", hits.len());
            self.set_find_count(&text);
            if !self.find_bar.is_open() {
                self.flash(&text); // 閉じているときは、件数を余白に一瞬だけ出す
            }
        }
    }

    /// 選んでいる URL の画像を、curl で取ってきて小さなウィンドウに出す（開いただけでは通信しない。選んだときだけ）。
    fn open_image_url(&self) {
        let sel = self.doc().buf.selection_text();
        let url = sel.trim().to_string();
        if !platform::is_http_url(&url) {
            self.flash(crate::lang::tr("画像の URL を選んでください", "Choose an image URL"));
            return;
        }
        self.flash(crate::lang::tr("画像を取得しています...", "Fetching image..."));
        log::info(TAG, "open image url");
        let tx = self.tx;
        thread::spawn(move || {
            let r = fetch_image(&url).map(|p| (p, url)).map_err(|e| e.to_string());
            tx.send(Msg::ImageFetched(r));
            app::awake();
        });
    }

    fn on_image_fetched(self: &Rc<Self>, r: Result<(PathBuf, String), String>) {
        match r {
            // 取ってきた画像は一時ファイルとして、本文のタブで開く
            Ok((path, _url)) => self.open_paths(vec![path]),
            Err(e) => {
                log::warn(TAG, &format!("image url: {}", e.replace('\n', " / ")));
                self.flash(crate::lang::tr("画像を取得できません", "Cannot fetch the image"));
                confirm::alert(&if crate::lang::is_en() { format!("Could not fetch the image.\n\n{e}") } else { format!("画像を取得できませんでした。\n\n{e}") });
            }
        }
    }

    fn search_web(&self) {
        let url = platform::search_url(&self.doc().buf.selection_text());
        log::info(TAG, "search in web");
        if let Err(e) = platform::open_url(&url) {
            log::warn(TAG, &format!("ブラウザを開けませんでした: {e}"));
            // 失敗したらホームページを開く（Java 版と同じ）
            if url == platform::HOMEPAGE || platform::open_url(platform::HOMEPAGE).is_err() {
                confirm::alert(&if crate::lang::is_en() { format!("Could not open the browser.\n\n{e}") } else { format!("ブラウザを開けませんでした。\n\n{e}") });
            }
        }
    }

    /// 選択ありならそれをコマンドとして実行、無ければカレントフォルダを開く。確認なし（設計判断）。
    fn run_cmd(&self) {
        let sel = self.doc().buf.selection_text();
        if sel.is_empty() {
            let dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            if let Err(e) = platform::open_folder(&dir) {
                self.run_failed(&e.to_string());
            }
            return;
        }
        if CONFIRM_RUN_CMD {
            let shown: String = sel.chars().take(200).collect();
            if confirm::choice(&if crate::lang::is_en() { format!("Run the following?\n\n{shown}") } else { format!("次を実行します。\n\n{shown}") }, crate::lang::tr("キャンセル", "Cancel"), crate::lang::tr("実行", "Run"), "") != Some(1) {
                return;
            }
        }
        log::info(TAG, &format!("run: {} 文字", sel.chars().count()));
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        self.spawn_shell(None, sel, cwd);
    }

    /// コマンドを裏で 1 回だけ実行し、結果を Ran で受け取る（シェルは常駐させない。入力は渡さない）。
    fn spawn_shell(&self, id: Option<u64>, cmd: String, cwd: PathBuf) {
        let tx = self.tx;
        thread::spawn(move || {
            let r = platform::run_shell(&cmd, &cwd).map_err(|e| e.to_string());
            tx.send(Msg::Ran(id, cmd, cwd, r));
            app::awake();
        });
    }

    /// ターミナルのタブで Enter: 最後の行にいれば、その行のコマンドを実行する。それ以外の行ならふつうの改行（false）。
    fn term_enter(self: &Rc<Self>, d: &Rc<Doc>) -> bool {
        let Some((cwd, busy)) = d.term.borrow().clone() else { return false };
        let mut buf = d.buf.clone();
        let caret = self.editor.insert_position().max(0);
        let len = buf.length();
        if buf.line_end(caret) != len {
            return false;
        }
        if busy {
            self.flash(crate::lang::tr("実行中です（終わると次の入力行が出ます）", "Running (the next prompt appears when it ends)"));
            return true;
        }
        let line = buf.text_range(buf.line_start(len), len).unwrap_or_default();
        let cmd = term::command_of(&line, &cwd);
        if cmd.is_empty() {
            buf.append(&format!("\n{}", term::prompt(&cwd)));
        } else if let Some(target) = term::cd_target(&cmd) {
            // cd はシェルに渡さず、このタブのフォルダを替える
            let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
            let (msg, next) = match target {
                None => (format!("{}\n", cwd.display()), cwd.clone()),
                Some(t) => match term::resolve_cd(&cwd, &t, home.as_deref()) {
                    Ok(p) => (String::new(), p),
                    Err(t) => (if crate::lang::is_en() { format!("Folder not found: {t}\n") } else { format!("フォルダが見つかりません: {t}\n") }, cwd.clone()),
                },
            };
            buf.append(&format!("\n{msg}{}", term::prompt(&next)));
            *d.term.borrow_mut() = Some((next, false));
        } else {
            buf.append("\n");
            *d.term.borrow_mut() = Some((cwd.clone(), true));
            log::info(TAG, &format!("run (terminal): {} 文字", cmd.chars().count()));
            self.spawn_shell(Some(d.id), cmd, cwd);
        }
        self.term_to_end(d);
        true
    }

    /// ターミナルのタブのカーソルを末尾へ（いま出ているタブなら見える所まで送る）。
    fn term_to_end(&self, d: &Doc) {
        if self.doc().id != d.id {
            return;
        }
        let end = d.buf.length();
        let mut ed = self.editor.clone();
        ed.set_insert_position(end);
        ed.show_insert_position();
        self.recount();
    }

    fn run_failed(&self, e: &str) {
        log::error(TAG, &format!("コマンド実行に失敗: {e}"));
        confirm::alert(&if crate::lang::is_en() { format!("NeoErrorCode:250 | FallbackCrash - An exception occurred while running the command: {e}") } else { format!("NeoErrorCode:250 | FallbackCrash - コマンド実行中に例外が発生しました: {e}") });
    }

    /// 専用の窓は作らず、結果はターミナルのタブに出す。Run からなら開いているタブの一番後ろにタブを足し、
    /// ターミナルのタブからならそのタブの末尾に足す。どちらも最後に次の入力行を出す。
    fn on_ran(self: &Rc<Self>, id: Option<u64>, cmd: String, cwd: PathBuf, result: Result<String, String>) {
        let out = match result {
            Ok(o) => o,
            Err(e) => {
                log::error(TAG, &format!("コマンド実行に失敗: {e}"));
                if crate::lang::is_en() { format!("Could not run: {e}\n") } else { format!("実行できませんでした: {e}\n") }
            }
        };
        let out = term::cap_output(out, term::OUTPUT_MAX, crate::lang::is_en());
        let tail = term::after_output(&out, &cwd);
        match id.and_then(|id| self.find(id)) {
            Some(d) => {
                d.buf.clone().append(&tail);
                *d.term.borrow_mut() = Some((cwd, false));
                self.term_to_end(&d);
            }
            // 足す先のタブが閉じられていたら何もしない
            None if id.is_some() => {}
            None => {
                let text = format!("{}{}\n{}", term::prompt(&cwd), cmd, tail);
                let n = self.new_doc();
                self.set_text_quiet(&n, &text);
                *n.term.borrow_mut() = Some((cwd, false));
                self.activate(n.id);
                self.term_to_end(&n);
            }
        }
    }

    // ---- 残りの項目（Open HomePage / Open Recent / Auto Save / 選択系 など）----

    /// ブラウザで URL を開く。開けなければ理由を出す。
    /// GitHub の最新のリリースを裏で読み、結果を UpdateChecked で受け取る。
    /// `silent`（起動時の確認）なら、新しい版がある時だけ知らせる（確かめ中・最新・失敗は出さない）。
    fn check_update(&self, silent: bool) {
        use crate::neo::update;
        if !silent {
            self.flash(crate::lang::tr("新しい版を確かめています…", "Checking for a new version..."));
        }
        let tx = self.tx;
        thread::spawn(move || {
            let r = platform::fetch_text(&update::api_url())
                .map_err(|e| e.to_string())
                .and_then(|j| update::parse_latest(&j).ok_or_else(|| crate::lang::tr("公開されたリリースがありません", "No published release").to_string()));
            tx.send(Msg::UpdateChecked(silent, r));
            app::awake();
        });
    }

    fn on_update_checked(self: &Rc<Self>, silent: bool, r: Result<crate::neo::update::Latest, String>) {
        use crate::neo::update;
        let en = crate::lang::is_en();
        match r {
            Ok(l) if update::is_newer(&l.tag, dev::VERSION) => {
                log::info(TAG, &format!("update available: {} (current {}, {} assets)", l.tag, dev::VERSION, l.assets.len()));
                // すでに知らせのタブがあれば、それを使う（二重に足さない）
                let existing = self.docs.borrow().iter().find(|d| d.update.borrow().is_some()).map(|d| d.id);
                if let Some(id) = existing {
                    if !silent {
                        self.activate(id);
                    }
                    return;
                }
                // 専用の画面は作らず、開いているタブの一番後ろに更新内容のタブを足す。
                // 「更新する」を押せば入れ替えて起動し直す。後にしたい時はタブを閉じるだけ
                let text = update::announcement(&l, dev::VERSION, en);
                let n = self.new_doc();
                self.set_text_quiet(&n, &text);
                n.st.borrow_mut().chars = document::char_count(&text);
                *n.update.borrow_mut() = Some(l);
                if silent {
                    // 起動時は、開いていた文書を前に出したまま、タブだけ足す
                    self.refresh_tabs();
                } else {
                    self.activate(n.id);
                    self.refresh_find();
                }
            }
            Ok(l) if silent => log::info(TAG, &format!("up to date ({}; latest {})", dev::VERSION, l.tag)),
            Ok(l) => self.flash(&if en { format!("Up to date ({}; latest release {})", dev::VERSION, l.tag) } else { format!("最新です（{}。公開中の最新 {}）", dev::VERSION, l.tag) }),
            Err(e) => {
                log::warn(TAG, &format!("update check failed: {e}"));
                if !silent {
                    // 窓は出さず、同じ窓の知らせの欄に出す（理由はログにも残る）
                    self.flash(&if en { format!("Could not check for a new version ({e})") } else { format!("新しい版を確かめられませんでした（{e}）") });
                }
            }
        }
    }

    /// 編集領域の (x, y) にある文字の位置。まだ一度も描いていなければ None。
    /// FLTK の行の高さは最初の描画まで 0 で、その間に `xy_to_position` を呼ぶと 0 除算で落ちる
    /// （窓を出した直後や、Preview から Text へ替えた直後）。`xy_to_position` は必ずここを通して呼ぶ。
    fn editor_pos(&self, x: i32, y: i32, kind: PositionType) -> Option<i32> {
        self.editor_drawn.get().then(|| self.editor.xy_to_position(x, y, kind))
    }

    /// 知らせのタブの「更新する／更新しない」を押したか（押した位置で見る）。押していれば処理して true。
    fn click_update_link(self: &Rc<Self>) -> bool {
        use crate::neo::update;
        let d = self.doc();
        let Some(latest) = d.update.borrow().clone() else { return false };
        let Some(pos) = self.editor_pos(app::event_x(), app::event_y(), PositionType::Character) else { return false };
        let pos = pos.max(0) as usize;
        let text = d.buf.text();
        let Some((_, _, link)) = update::links(&text, crate::lang::is_en()).into_iter().find(|(s, e, _)| (*s..*e).contains(&pos)) else { return false };
        match link {
            // 編集欄のクリックの処理の最中に、その編集欄の中身を差し替えないよう、閉じるのは後に回す
            update::Link::NotNow => {
                let (u, id) = (Rc::clone(self), d.id);
                app::add_timeout3(0.0, move |_| u.close_tab(id));
            }
            update::Link::Update => self.start_update(&latest),
        }
        true
    }

    /// 新しい版を落として、いまの exe と入れ替える（裏で）。終わったら UpdateReady で起動し直す。
    /// 入れ替えられない OS（macOS・Linux は zip で配る）では、配布ページを開く。
    fn start_update(&self, latest: &crate::neo::update::Latest) {
        use crate::neo::update;
        let Some(url) = update::asset_to_install(latest).map(str::to_string) else {
            self.open_site(&latest.page);
            return;
        };
        // 確かめる SHA-256 が無い配布ファイルは、落として入れ替えずに配布ページを開く
        let Some(sha256) = update::sha256_of(latest, &url) else {
            log::warn(TAG, "update: no sha256 digest for the asset; opening the release page");
            self.open_site(&latest.page);
            return;
        };
        if self.updating.replace(true) {
            self.flash(crate::lang::tr("新しい版を落としています…", "Downloading the new version..."));
            return;
        }
        self.flash(crate::lang::tr("新しい版を落としています…（終わると起動し直します）", "Downloading the new version... (NeoNote restarts when done)"));
        log::info(TAG, &format!("update: download {}", latest.tag));
        let tx = self.tx;
        thread::spawn(move || {
            tx.send(Msg::UpdateReady(install_update(&url, sha256)));
            app::awake();
        });
    }

    /// 入れ替え終えたら、新しい版を起動してから閉じる（未保存のタブは、いつもの控えから新しい版で戻る）。
    fn on_update_ready(&self, r: Result<PathBuf, String>) {
        self.updating.set(false);
        let exe = match r {
            Ok(exe) => exe,
            Err(e) => {
                log::warn(TAG, &format!("update failed: {e}"));
                self.flash(&if crate::lang::is_en() { format!("Could not update ({e})") } else { format!("更新できませんでした（{e}）") });
                return;
            }
        };
        // ふつうに閉じる時と同じく、先に未保存の変更を控えに書く（または確かめる）。取り消されたら、起動し直さない
        if !self.confirm_quit() {
            self.flash(crate::lang::tr("更新しました。次に起動した時から新しい版になります", "Updated. The new version starts next time"));
            return;
        }
        // 新しい版は、この窓が閉じるのを待ってから起動の判定をする（この窓へ譲ってしまわないように）
        let started = std::process::Command::new(&exe).arg("--after-update").arg(std::process::id().to_string()).spawn();
        match started {
            Ok(_) => {
                log::info(TAG, "update: restarting");
                self.quit();
            }
            Err(e) => {
                log::warn(TAG, &format!("update failed: {e}"));
                self.flash(&if crate::lang::is_en() { format!("Could not update ({e})") } else { format!("更新できませんでした（{e}）") });
            }
        }
    }

    fn open_site(&self, url: &str) {
        log::info(TAG, &format!("open site: {url}"));
        if let Err(e) = platform::open_url(url) {
            log::warn(TAG, &format!("ブラウザを開けませんでした: {e}"));
            confirm::alert(&if crate::lang::is_en() { format!("Could not open the browser.\n\n{e}") } else { format!("ブラウザを開けませんでした。\n\n{e}") });
        }
    }

    /// 設定ファイルに関連付ける種類の一覧を出す。要らない物を消して保存すると、`apply_assoc` がまとめて登録する。
    fn associate(self: &Rc<Self>) {
        let Some(path) = self.config_path.clone() else { return };
        let current = self.doc().st.borrow().path.clone().filter(|p| p.is_file());
        let open = self.find_by_path(&path);
        if let Some(d) = open.as_ref().filter(|d| d.st.borrow().dirty) {
            self.activate(d.id);
            self.flash(crate::lang::tr("先に設定を保存してください", "Save the config first"));
            return;
        }
        let made = if path.exists() { Ok(true) } else { config::save(&path, &self.current_config()) };
        let line = made.and_then(|_| std::fs::read(&path)).and_then(|b| {
            let old = String::from_utf8_lossy(&b).into_owned();
            let (new, line) = crate::neo::assoc::with_list(&old, current.as_deref(), crate::lang::is_en());
            if new != old {
                document::write_atomic(&path, new.as_bytes())?;
            }
            Ok(line)
        });
        match line {
            Ok(line) => {
                self.assoc_asked.set(true);
                if let Some(d) = open {
                    self.reload(&d, path.clone()); // もう開いているタブは、書き足した中身に読み直す
                }
                self.open_at(path, line, 1);
                self.flash(crate::lang::tr("不要な種類を消して保存", "Trim the list, then save"));
            }
            Err(e) => self.assoc_failed(&e),
        }
    }

    /// 設定ファイルの一覧のとおりに、関連付けを登録し、外した物の登録を消す。一覧が前と同じなら何もしない。
    /// 登録したら true。
    fn apply_assoc(&self, path: &Path) -> bool {
        let asked = self.assoc_asked.replace(false);
        let Some(dir) = self.unsaved_dir().map(|d| d.join("filetypes")) else { return false };
        let types = crate::neo::assoc::listed(&std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default());
        let before = crate::neo::assoc::registered(&dir);
        let dropped: Vec<String> = before.iter().filter(|e| !types.contains(e)).cloned().collect();
        let added = types.iter().any(|e| !before.contains(e));
        if !asked && !added && dropped.is_empty() || types.is_empty() && dropped.is_empty() {
            return false;
        }
        // アイコンは設定フォルダに作る（持ち歩き用なら exe の隣）。レジストリには絶対パスで書く
        let icon = |e: Option<&str>| crate::ui::typeicon::file_of(&dir, e);
        let made = if types.is_empty() { Ok(()) } else { crate::ui::typeicon::write_all(&dir, &types) };
        if let Err(e) = made.and_then(|_| platform::register_types(&types, &dropped, &|e| icon(e).display().to_string())) {
            self.assoc_failed(&e);
            return false;
        }
        for e in &dropped {
            let _ = std::fs::remove_file(icon(Some(e))); // 「前に登録した種類」の印も兼ねるので、登録を消してから消す
        }
        log::info(TAG, &format!("assoc: {} types, {} dropped", types.len(), dropped.len()));
        let left = platform::types_left(&types);
        self.flash(&match (left, crate::lang::is_en()) {
            (0, true) => format!("{} types registered", types.len()),
            (0, false) => format!("{} 種類を登録", types.len()),
            (_, true) => format!("Choose {left} in Windows"),
            (_, false) => format!("残り {left} 種類を選択"),
        });
        if left > 0 && (asked || added) {
            if let Err(e) = platform::open_default_apps() {
                log::warn(TAG, &format!("既定のアプリの画面を開けませんでした: {e}"));
            }
        }
        true
    }

    fn assoc_failed(&self, e: &std::io::Error) {
        log::warn(TAG, &format!("関連付けを登録できませんでした: {e}"));
        confirm::alert(&if crate::lang::is_en() { format!("Could not register file types.\n\n{e}") } else { format!("関連付けを登録できませんでした。\n\n{e}") });
    }

    fn make_shortcut(&self) {
        match platform::make_shortcut() {
            Ok(p) => {
                log::info(TAG, &format!("shortcut: {}", log::file_name(&p.to_string_lossy())));
                self.flash(crate::lang::tr("ショートカットを作りました", "Shortcut created"));
            }
            Err(e) => {
                log::warn(TAG, &format!("ショートカットを作れませんでした: {e}"));
                confirm::alert(&if crate::lang::is_en() { format!("Could not create the shortcut.\n\n{e}") } else { format!("ショートカットを作れませんでした。\n\n{e}") });
            }
        }
    }

    // ---- 設定ファイル（設定フォルダの config.txt）----

    fn is_config_file(&self, p: &Path) -> bool {
        self.config_path.as_deref().is_some_and(|c| document::same_file(c, p))
    }

    /// 最近開いたファイルに加えて保存する。設定ファイル自身は一覧に入れない（開くたびに書き換わるため）。
    fn remember_recent(&self, p: PathBuf) {
        if self.is_config_file(&p) {
            return;
        }
        // ほかのウィンドウが書いた分を先に取り込む（取り込まないと、書くときに相手の履歴を消してしまう）
        if let Some(disk) = self.config_path.as_deref().filter(|c| c.exists()).map(config::load) {
            let merged = recent::merge(&self.recent.borrow(), &disk.recent, recent::MAX);
            *self.recent.borrow_mut() = merged;
            let merged = recent::merge(&self.path_history.borrow(), &disk.history, pathlog::MAX);
            *self.path_history.borrow_mut() = merged;
        }
        pathlog::push(&mut self.path_history.borrow_mut(), p.clone());
        recent::push(&mut self.recent.borrow_mut(), p);
        self.persist();
        self.refresh_jump_list();
    }

    /// タスクバーのアイコンの右クリックメニュー（ジャンプリスト）を、いまの「最近開いたファイル」に合わせる。Windows 以外では何もしない。
    fn refresh_jump_list(&self) {
        crate::jumplist::update(&self.recent.borrow(), self.config_path.as_deref());
    }

    /// 終了時に開いているタブ（左から順）と、表示しているタブ。保存先が決まっているものだけ。
    /// 設定ファイル自身は入れない（recent と同じ理由）。`skip` の文書は数えない（いま閉じるところ）。
    fn session_tabs(&self, skip: Option<u64>) -> (Vec<PathBuf>, Option<PathBuf>) {
        let active = self.active.get();
        let mut list: Vec<PathBuf> = Vec::new();
        let mut shown = None;
        for d in self.docs.borrow().iter() {
            if Some(d.id) == skip {
                continue;
            }
            let st = d.st.borrow();
            let Some(p) = st.path.clone().or_else(|| st.loading_path.clone()) else { continue };
            if self.is_config_file(&p) || list.contains(&p) {
                continue;
            }
            if d.id == active {
                shown = Some(p.clone());
            }
            list.push(p);
            if list.len() >= config::SESSION_MAX {
                break;
            }
        }
        (list, shown)
    }

    fn current_config(&self) -> config::Config {
        self.current_config_skip(None)
    }

    fn current_config_skip(&self, skip: Option<u64>) -> config::Config {
        let (session, session_active) = if self.session_owner {
            self.session_tabs(skip)
        } else {
            // 引数ありで起動したウィンドウは、保存済みのセッションをそのまま残す（上書きしない）
            self.config_path.as_deref().map(config::load).map(|c| (c.session, c.session_active)).unwrap_or_default()
        };
        config::Config {
            session,
            session_active,
            backup: true, // 書き戻しでは使わない（キーの行は書かず、手で書いた行が残る）
            autosave: self.autosave.get(),
            wrap: self.wrap.get(),
            gutter_pin: self.gutter_pinned.get(),
            side_pin: self.side_pinned.get(),
            gutter_extra: Some(self.gutter_extra.get()).filter(|w| *w != 0),
            side_w: Some(self.side_w.get()).filter(|w| *w != sidepanel::WIDTH),
            archive_view: self.map_pref.get().config_name().map(str::to_string),
            lang: crate::lang::code(crate::lang::current()).to_string(),
            light: theme::is_light(),
            theme: Some(theme::current_name().to_string()),
            custom: theme::custom().map(|p| [p.main, p.sub, p.accent, p.text, p.subtext]),
            size: (self.size.get() != zoom::DEFAULT).then(|| self.size.get()),
            font: self.font_path.borrow().clone(),
            recent: self.recent.borrow().clone(),
            history: self.path_history.borrow().clone(),
        }
    }

    /// 今の状態を設定ファイルへ書く。キーの行だけを書き換えるので、ユーザーが足したコメントなどは残る。
    /// 書けなくても（インストール先が書込禁止など）編集は止めず、ログに出すだけ。
    fn persist(&self) {
        self.persist_skip(None);
    }

    /// 少し後に設定を書く（続けて呼ばれても 1 回だけ。終了するときは `quit` などの `persist` が今の状態を書く）。
    fn persist_soon(&self) {
        if self.persist_pending.replace(true) {
            return;
        }
        let tx = self.tx;
        app::add_timeout3(PERSIST_DELAY_SECS, move |_| tx.send(Msg::Persist));
    }

    fn persist_skip(&self, skip: Option<u64>) {
        self.persist_pending.set(false); // 今の状態を書くので、予約の分も済む
        let Some(path) = self.config_path.clone() else { return };
        match config::save(&path, &self.current_config_skip(skip)) {
            Ok(false) => {}
            Ok(true) => {
                // 設定ファイルをエディタで開いたままなら、古い内容を見せないよう読み直す（編集中なら触らない）
                if let Some(d) = self.find_by_path(&path) {
                    let idle = {
                        let st = d.st.borrow();
                        !st.dirty && !st.loading && !st.hex
                    };
                    if idle {
                        self.load_into(&d, path, None);
                    }
                }
            }
            Err(e) => log::warn(TAG, &format!("設定を保存できませんでした: {} ({e})", path.display())),
        }
    }

    /// 設定ファイルをタブで開く。まだ無ければ今の状態で作ってから開く。
    fn open_config(self: &Rc<Self>) {
        let Some(path) = self.config_path.clone() else {
            confirm::alert(crate::lang::tr("設定ファイルの場所を決められませんでした（実行ファイルの場所を取得できません）。", "Could not decide where the config file is (the program location is unknown)."));
            return;
        };
        if !path.exists() {
            if let Err(e) = config::save(&path, &self.current_config()) {
                log::error(TAG, &format!("設定ファイルを作れませんでした: {} ({e})", path.display()));
                confirm::alert(&if crate::lang::is_en() { format!("Could not create the config file.\n\n{}\n{e}", path.display()) } else { format!("設定ファイルを作れませんでした。\n\n{}\n{e}", path.display()) });
                return;
            }
        }
        self.open_paths(vec![path]);
    }

    /// エディタで保存された設定ファイルを読み直して、起動中の状態に反映する。
    fn apply_config(self: &Rc<Self>) {
        let Some(path) = self.config_path.clone() else { return };
        let cfg = config::load(&path);
        backup::configure(path.parent(), cfg.backup);

        // 最近開いたファイル
        *self.recent.borrow_mut() = cfg.recent.clone();
        *self.path_history.borrow_mut() = cfg.history.clone();

        // Enable Auto Save
        if cfg.autosave != self.autosave.get() {
            self.autosave.set(cfg.autosave);
            menu::set_autosave_checked(cfg.autosave);
            if cfg.autosave && !self.autosave_armed.get() {
                self.arm_autosave();
            }
        }

        // Word Wrap
        if cfg.wrap != self.wrap.get() {
            self.set_wrap_quiet(cfg.wrap);
        }

        // 配色
        let before = (theme::current_name(), theme::palette());
        apply_theme_config(&cfg);
        if let Some(l) = crate::lang::from_code(&cfg.lang).filter(|l| *l != crate::lang::current()) {
            crate::lang::set(l);
            self.apply_lang();
        }
        if before != (theme::current_name(), theme::palette()) {
            self.apply_theme();
        }

        self.map_pref.set(sidepanel::MapMode::from_config(cfg.archive_view.as_deref()));

        // 行番号欄の固定
        if cfg.gutter_pin != self.gutter_pinned.get() {
            self.gutter_pinned.set(cfg.gutter_pin);
            self.update_gutter();
        }
        if cfg.side_pin != self.side_pinned.get() {
            self.side_pinned.set(cfg.side_pin);
            self.side.state.borrow_mut().pinned = cfg.side_pin;
            self.update_side();
        }
        let ge = cfg.gutter_extra.unwrap_or(0).clamp(0, GUTTER_EXTRA_MAX);
        if ge != self.gutter_extra.get() {
            self.gutter_extra.set(ge);
            self.set_gutter_w(self.gutter_digits.get());
            self.apply_gutter();
        }
        let sw = sidepanel::clamp_width(cfg.side_w.unwrap_or(sidepanel::WIDTH));
        if sw != self.side_w.get() {
            self.set_side_width(sw, false);
        }

        // 文字サイズ
        let want = cfg.size.unwrap_or(zoom::DEFAULT);
        if want != self.size.get() {
            self.apply_size(want);
        }

        // フォント（変わったときだけ読み込む）
        if cfg.font != *self.font_path.borrow() {
            match &cfg.font {
                Some(f) => match self.app.load_font(f) {
                    Ok(name) if Font::by_name(&name).bits() == LOADED_FONT_SLOT => {
                        self.apply_font(Font::by_name(&name));
                        *self.font_path.borrow_mut() = cfg.font.clone();
                    }
                    other => {
                        let why = match other {
                            Ok(name) => if crate::lang::is_en() { format!("could not use \"{name}\"") } else { format!("「{name}」を使えませんでした") },
                            Err(e) => e.to_string(),
                        };
                        log::warn(TAG, &format!("config: font を読み込めませんでした: {} ({why})", f.display()));
                        confirm::alert(&if crate::lang::is_en() { format!("Could not load the font in config.txt. Keeping the current font.\n\n{}\n{why}", f.display()) } else { format!("config.txt の font を読み込めませんでした。今のフォントのままにします。\n\n{}\n{why}", f.display()) });
                    }
                },
                None => self.reset_font(),
            }
        }
        log::info(TAG, "config: applied");
        if !self.apply_assoc(&path) {
            self.flash(crate::lang::tr("設定を適用しました", "Config applied"));
        }
    }

    /// 最近開いたファイル（保存した一覧）を表示し、選んだものをタブで開く。
    fn recent_menu(self: &Rc<Self>) {
        let list = self.recent.borrow().clone();
        if list.is_empty() {
            self.flash(crate::lang::tr("最近使ったファイルはありません", "No recent files"));
            return;
        }
        let labels: Vec<String> = list.iter().enumerate().map(|(i, p)| recent::label(i, p)).collect();
        let rows: Vec<menu::Row> = labels.iter().map(|l| menu::Row::plain(l)).collect();
        if let Some(i) = menu::pick(&rows, app::event_x(), app::event_y()) {
            self.open_paths(vec![list[i].clone()]);
        }
    }

    /// Choose Theme: 配色の一覧（今の配色に印）から選ぶ。最後の行は自分の配色（custom）を設定ファイルで編集する。
    /// custom の色がまだ無ければ、今の配色を写して作る（そこから色を変えればよい）。
    fn choose_theme(self: &Rc<Self>) {
        let cur = theme::current_name();
        let mut names: Vec<&str> = theme::PALETTES.iter().map(|p| p.name).collect();
        names.push(theme::CUSTOM_NAME);
        let mut rows: Vec<menu::Row> = names.iter().map(|n| menu::Row { check: Some(*n == cur), ..menu::Row::plain(n) }).collect();
        if let Some(last) = rows.last_mut() {
            last.divider = true;
        }
        rows.push(menu::Row::plain(crate::lang::tr("カスタム配色を編集...", "Edit custom colors...")));
        let Some(i) = menu::pick(&rows, app::event_x(), app::event_y()) else { return };
        if theme::custom().is_none() && i >= names.len() - 1 {
            theme::store_custom(theme::palette());
        }
        if i < names.len() {
            theme::set_named(names[i]);
            self.apply_theme();
            self.persist();
            self.flash(&if crate::lang::is_en() { format!("Theme: {}", names[i]) } else { format!("配色: {}", names[i]) });
        } else {
            self.persist(); // custom_* を書いてから開く
            self.open_config();
            self.flash(crate::lang::tr("custom_* を書き換えて保存すると反映されます（theme=custom で使う）", "Edit custom_* and save to apply it (use theme=custom)"));
        }
    }

    /// 折り返しを切り替えて、設定ファイルに残す。
    fn set_wrap(&self, on: bool) {
        self.set_wrap_quiet(on);
        self.persist();
        self.flash(if on { crate::lang::tr("折り返し: オン", "Word Wrap: ON") } else { crate::lang::tr("折り返し: オフ", "Word Wrap: OFF") });
    }

    /// 折り返しを切り替えるだけ（設定ファイルは触らない。設定の読み直しからも使う）。
    fn set_wrap_quiet(&self, on: bool) {
        self.wrap.set(on);
        menu::set_wrap_checked(on);
        self.apply_wrap_for(self.editor.buffer().map_or(0, |b| b.length()));
        let mut ed = self.editor.clone();
        ed.show_insert_position();
        ed.redraw();
    }

    /// 編集領域の折り返しを、設定と文書の大きさから決める。大きい文書（WRAP_LIMIT 超）は設定がオンでも折り返さない。
    fn apply_wrap_for(&self, len: i32) {
        let want = self.wrap.get() && len <= WRAP_LIMIT;
        self.editor.clone().wrap_mode(if want { fltk::text::WrapMode::AtBounds } else { fltk::text::WrapMode::None }, 0);
    }

    /// 文字サイズを `n` にして（範囲に収める）、設定ファイルに残す。
    fn set_size(&self, n: i32) {
        let n = zoom::clamp(n);
        if n == self.size.get() {
            self.flash(&if crate::lang::is_en() { format!("Size: {n}") } else { format!("文字サイズ: {n}") });
            return;
        }
        self.apply_size(n);
        self.persist_soon(); // Ctrl+ホイールでは続けて呼ばれる。1 段ごとに書き込み（fsync）しない
        self.flash(&if crate::lang::is_en() { format!("Size: {n}") } else { format!("文字サイズ: {n}") });
    }

    /// 編集領域・行番号・ハイライトの文字サイズを変える（設定ファイルは触らない）。
    fn apply_size(&self, n: i32) {
        self.size.set(n);
        let mut ed = self.editor.clone();
        ed.set_text_size(n);
        ed.set_linenumber_size(zoom::linenumber_size(n));
        self.refresh_gutter_size_only();
        self.apply_gutter();
        if self.styled.get() {
            self.attach_styles(&self.doc(), self.font.get(), n);
        }
        ed.show_insert_position();
        ed.redraw();
    }

    // ---- 行番号欄（カーソルが左端のときだけ出す。「固定」で常に出す）----

    fn gutter_width(&self) -> i32 {
        if self.gutter_shown.get() { self.gutter_w.get() } else { 0 }
    }

    /// 行番号欄の幅を、行数の桁数（2 桁以上）と行番号の文字の幅に合わせて決め直す。変わったら true。
    /// 行数は文書か文字数が変わったときだけ数える（大きな文書は編集のたびには数えない）。
    fn refresh_gutter_width(&self) -> bool {
        let d = self.doc();
        let len = d.buf.length();
        let key = (d.id, len);
        let (old_id, old_len) = self.gutter_key.get();
        if key == (old_id, old_len) {
            return false; // 変わっていない
        }
        if old_id == d.id && len > LIVE_COUNT_LIMIT {
            return false; // 大きな文書は、編集のたびには数えない
        }
        self.gutter_key.set(key);
        let lines = d.buf.count_lines(0, len) + 1;
        let digits = lines.to_string().len().max(2) as i32;
        self.set_gutter_w(digits)
    }

    /// 大きな文書で数え直さないとき: 前回の桁数のまま、文字サイズの変化だけ反映する。
    fn refresh_gutter_size_only(&self) -> bool {
        let digits = self.gutter_digits.get();
        self.set_gutter_w(digits)
    }

    fn set_gutter_w(&self, digits: i32) -> bool {
        self.gutter_digits.set(digits);
        fltk::draw::set_font(self.font.get(), zoom::linenumber_size(self.size.get()));
        let base = (fltk::draw::width("0") * digits as f64).ceil() as i32 + 10;
        self.gutter_base.set(base);
        let w = base + self.gutter_extra.get();
        let changed = w != self.gutter_w.get();
        self.gutter_w.set(w);
        self.fit_gutter_pin();
        changed
    }

    /// タブ行の左端の押しピンを、行番号欄と同じ幅にする。
    /// ツールバーの押しピンとタブ行の `#` を、行番号欄と同じ幅にする（左端の列をそろえる）。
    fn fit_gutter_pin(&self) {
        let w = self.gutter_w.get();
        if self.pin.w() == w && self.top_pin.w() == w {
            return;
        }
        let mut row = self.tabrow.clone();
        row.fixed(&self.pin, w);
        row.layout();
        let mut bar = self.bar.clone();
        bar.fixed(&self.top_pin, w);
        bar.layout();
        self.refresh_tabs();
    }

    /// 右端の列（ツールバーの検索バー・タブ行の Format と Encode）を、右端の欄の幅 `side_w` にそろえる。
    /// 左端の列（最前面の押しピン・行番号の押しピン・行番号欄）が行番号欄の幅に連動するのと対。
    /// 右端の欄が隠れている間も幅は変えない（行番号欄が隠れていても押しピンの幅が変わらないのと同じ）。
    fn fit_side_cols(&self) {
        let w = self.side_w.get();
        let view_w = tabs::view_chip_width(w);
        if self.find_bar.width() == w && self.view_chip.w() == view_w && self.chip.w() == w - view_w {
            return;
        }
        self.find_bar.set_width(w);
        let mut row = self.tabrow.clone();
        row.fixed(&self.view_chip, view_w);
        row.fixed(&self.chip, w - view_w);
        row.layout();
        self.refresh_tabs();
    }

    /// ウィンドウの最前面への固定を切り替える。
    fn toggle_on_top(&self) {
        let on = !self.top_pin.value();
        let ok = platform::set_topmost(self.win.raw_handle() as *mut std::ffi::c_void, on);
        if !ok {
            self.flash(crate::lang::tr("この環境では最前面に固定できません", "Cannot keep the window on top in this environment"));
            return;
        }
        let mut b = self.top_pin.clone();
        b.set_value(on);
        b.set_tooltip(if on { crate::lang::tr("最前面に固定中（クリックで解除）", "Pinned on top (click to unpin)") } else { crate::lang::tr("ウィンドウを最前面に固定する", "Keep window on top") });
        b.redraw();
        self.flash(if on { crate::lang::tr("最前面: オン", "Always on top: on") } else { crate::lang::tr("最前面: オフ", "Always on top: off") });
    }

    /// 押しピンの右の境目のドラッグ: 行番号欄の幅を、桁数で決まる幅から GUTTER_EXTRA_MAX まで広げる。
    fn drag_gutter_width(&self, w: i32, done: bool) {
        let extra = (w - self.gutter_base.get()).clamp(0, GUTTER_EXTRA_MAX);
        if extra != self.gutter_extra.get() {
            self.gutter_extra.set(extra);
            self.set_gutter_w(self.gutter_digits.get());
            if self.gutter_shown.get() {
                self.apply_gutter();
            }
        }
        if done {
            self.persist();
        }
    }

    /// 今の `gutter_shown` を画面に反映する: 行番号欄の幅（隠れている間は 0 で、本文が左へ詰まる）。
    fn apply_gutter(&self) {
        let mut ed = self.editor.clone();
        ed.set_linenumber_width(self.gutter_width());
        self.style_pin();
        ed.redraw();
    }

    /// 固定ボタンの見た目: 固定中はアクセント色。
    fn style_pin(&self) {
        let mut pin = self.pin.clone();
        let pinned = self.gutter_pinned.get();
        // 固定中は文字を text にして、アクセント色の下線を引く（下線は toolbar.rs が value を見て描く）
        pin.set_color(rgb(color_main()));
        pin.set_selection_color(rgb(color_main()));
        pin.set_label_color(if pinned { rgb(color_text()) } else { rgb(color_subtext()) });
        pin.set_value(pinned);
        pin.set_tooltip(if pinned { crate::lang::tr("行番号: 常に表示中（クリックで自動表示に戻す。右の境目のドラッグで幅を変える）", "Line numbers: always shown (click for auto; drag the right edge to resize)") } else { crate::lang::tr("行番号: 自動表示（クリックで常に表示する。右の境目のドラッグで幅を変える）", "Line numbers: auto (click to always show; drag the right edge to resize)") });
        pin.redraw();
    }

    /// 出すか隠すかを決め直す。出す条件は 固定 / マウスが左端 / Alt で開いている のどれか（文字カーソルでは出さない。改行のたびにちらつくため）。
    fn update_gutter(&self) {
        let want = self.gutter_pinned.get() || self.mouse_left.get() || self.alt_open.get();
        let resized = self.refresh_gutter_width() && self.gutter_shown.get();
        if resized && want == self.gutter_shown.get() {
            self.apply_gutter(); // 行数の桁が増減した
        }
        if want != self.gutter_shown.get() {
            self.gutter_shown.set(want);
            self.apply_gutter();
        }
    }

    fn toggle_gutter_pin(&self) {
        self.gutter_pinned.set(!self.gutter_pinned.get());
        self.style_pin();
        self.update_gutter();
        self.persist();
        self.flash(if self.gutter_pinned.get() { crate::lang::tr("行番号: 常に表示", "Line numbers: pinned") } else { crate::lang::tr("行番号: 自動", "Line numbers: auto") });
    }

    /// 横スクロールバーは、はみ出す行があるときだけ出す。
    /// FLTK の Text_Display は「縦スクロールバーが出ていれば、横も必ず出す」ので、短い行だけでも全幅のつまみが出てしまう。
    /// そこでスクロールバーの出し方（align）を自分で決める: はみ出すときだけ「下 + 右」、それ以外は「右」だけ。
    /// 折り返し中は横に出ない。大きな文書（HSCROLL_SCAN_LIMIT 超え）は測らず、FLTK 任せ（従来どおり）にする。
    /// 条件が変わったときだけ測り直す（0.1 秒のタイマーから呼ぶ）。
    fn update_hscroll(&self) {
        let d = self.doc();
        let len = d.buf.length();
        let ed = self.editor.clone();
        let key = (d.id, len, ed.w(), self.size.get(), self.font.get().bits(), self.wrap.get(), self.gutter_width());
        if key == self.hscroll_key.get() || !ed.visible() {
            return;
        }
        self.hscroll_key.set(key);
        let both = Align::Bottom | Align::Right;
        let want = if self.wrap.get() {
            false
        } else if len > HSCROLL_SCAN_LIMIT {
            true
        } else {
            // 縦スクロールバーは出ている前提で、本文の幅を少なめに見積もる（出すほうに倒す）
            let sb = if ed.scrollbar_size() > 0 { ed.scrollbar_size() } else { app::scrollbar_size() };
            let avail = ed.w() - 6 - self.gutter_width() - sb;
            let text = d.buf.text();
            longest_line_px(&text, self.font.get(), self.size.get()) + 2 > avail
        };
        let align = if want { both } else { Align::Right };
        if ed.scrollbar_align() != align {
            let mut ed = ed;
            ed.set_scrollbar_align(align);
            ed.resize(ed.x(), ed.y(), ed.w(), ed.h()); // 設定しただけでは並べ直されないので、再計算させる
            ed.redraw();
        }
    }

    /// マウスが本文の左端・右端にあるかを 0.1 秒ごとに見る（ボタンの上に乗っても離れたことにならないよう、座標で判定する）。
    /// 隠れているときは端から幅の 5%（最低 GUTTER_EDGE）、出ているときは欄の幅まで（右は縦スクロールバーの分も含めて、出たり消えたりを防ぐ）。
    fn poll_mouse(self: &Rc<Self>) {
        let u = Rc::clone(self);
        app::add_timeout3(0.1, move |_| {
            // 最小化している（窓が見えない）間は何もせず、間を空けて見に行く（0.1 秒ごとに起きない）
            if !u.win.visible() {
                u.had_focus.set(false);
                let u2 = Rc::clone(&u);
                app::add_timeout3(0.5, move |_| u2.poll_mouse());
                return;
            }
            let (left, right) = {
                let (mx, my) = app::get_mouse();
                let b = &u.body;
                let (x0, y0) = (u.win.x_root() + b.x(), u.win.y_root() + b.y());
                let in_y = u.win.visible() && my >= y0 && my < y0 + b.h();
                let edge = ((b.w() as f64 * EDGE_RATIO) as i32).max(GUTTER_EDGE);
                let left_zone = if u.gutter_shown.get() { u.gutter_w.get().max(edge) } else { edge };
                let right_zone = if u.side.widget.visible() { u.side_w.get() + edge.max(app::scrollbar_size() + 4) } else { edge };
                (in_y && mx >= x0 && mx < x0 + left_zone, in_y && mx < x0 + b.w() && mx >= x0 + b.w() - right_zone)
            };
            // 出すのは、端にしばらく留まってから（端の文字を選ぼうとして欄が出るのを防ぐ）。消すのはすぐ
            let (dl, dr) = u.edge_dwell.get();
            let (dl, dr) = (if left { dl + 1 } else { 0 }, if right { dr + 1 } else { 0 });
            u.edge_dwell.set((dl, dr));
            let left = left && (u.mouse_left.get() || dl >= EDGE_DWELL);
            let right = right && (u.mouse_right.get() || dr >= EDGE_DWELL);
            if left != u.mouse_left.get() {
                u.mouse_left.set(left);
                u.update_gutter();
            }
            if right != u.mouse_right.get() {
                u.mouse_right.set(right);
                u.update_side();
            }
            // ほかのソフトから戻ってきた: 開いているファイルが外で書き換わっていないか見る
            let focused = app::focus().is_some();
            if focused && !u.had_focus.replace(focused) {
                u.check_outside();
            }
            u.had_focus.set(focused);
            u.update_side_view();
            u.update_hscroll();
            u.update_peek();
            u.poll_mouse();
        });
    }

    // ---- 本文の値の小窓（色・文字参照・UNIX 時刻・画像のパスにマウスが 0.3 秒止まったら出す）----

    fn hide_peek(&self) {
        self.peek_at.set(None);
        peekwin::hide();
    }

    /// 0.1 秒ごとの見回りから呼ぶ。マウスが動いている間は何もしない（止まって 3 回目で見分ける）。
    fn update_peek(&self) {
        let (mx, my) = app::get_mouse();
        let (px, py, n) = self.peek_still.get();
        let n = if (px, py) == (mx, my) { n.saturating_add(1) } else { 0 };
        self.peek_still.set((mx, my, n));
        let ed = &self.editor;
        let d = self.doc();
        if self.side_peeking.get() {
            // 面積図の小窓は、面積図の上にいる間はそのまま。欄が隠れた・離れたのに Leave が来なかったときは、ここで消す
            let sw = &self.side.widget;
            let (sx, sy) = (mx - self.win.x_root(), my - self.win.y_root());
            if sw.visible() && sx >= sw.x() && sx < sw.x() + sw.w() && sy >= sw.y() && sy < sw.y() + sw.h() {
                return;
            }
            self.side_peeking.set(false);
            peekwin::hide();
        }
        let usable = self.win.visible() && ed.visible() && d.archive.borrow().is_none() && !d.preview.get() && !d.st.borrow().hex && !d.st.borrow().loading;
        let (ex, ey) = (mx - self.win.x_root(), my - self.win.y_root());
        let inside = ex >= ed.x() + self.gutter_width() && ex < ed.x() + ed.w() - app::scrollbar_size() && ey >= ed.y() && ey < ed.y() + ed.h();
        if !usable || !inside {
            if peekwin::is_shown() {
                self.hide_peek();
            }
            return;
        }
        let Some(pos) = self.editor_pos(ex, ey, PositionType::Character) else { return };
        // 出している値の上にいる間はそのまま。外れたら消す
        if let Some((id, s, e)) = self.peek_at.get() {
            if id == d.id && pos >= s && pos < e {
                return;
            }
            self.hide_peek();
        }
        if n != 3 {
            return;
        }
        let buf = &d.buf;
        let (ls, le) = (buf.line_start(pos), buf.line_end(pos));
        if pos >= le {
            return; // 行の右の空き（xy_to_position は行末を返す）
        }
        let Some(line) = buf.text_range(ls, le) else { return };
        let path = d.st.borrow().path.clone();
        let names = path.as_deref().and_then(|p| p.extension()).map(|e| e.to_string_lossy().to_ascii_lowercase()).is_some_and(|e| {
            matches!(e.as_str(), "css" | "scss" | "less" | "html" | "htm" | "xhtml" | "svg" | "xml" | "json" | "jsonc")
        });
        let off = (pos - ls) as usize;
        let (r, content) = if let Some((r, p)) = peek::at(&line, off, names) {
            (r, match p {
            peek::Peek::Color(c, _) => peekwin::Content::Swatch(c, crate::neo::textconv::color_formats(c)),
            peek::Peek::Char(c, cp) => peekwin::Content::Text { big: c, note: cp },
            peek::Peek::Date(as_utc) => {
                // 書かれた日時は、この PC の時間帯の時刻とみなす
                let off = platform::local_offset(as_utc).unwrap_or(0);
                let off = platform::local_offset(as_utc - off).unwrap_or(off);
                let secs = as_utc - off;
                peekwin::Content::Text { big: secs.to_string(), note: if crate::lang::is_en() { format!("UNIX time (s)  ms: {}000", secs) } else { format!("UNIX 時刻（秒）  ミリ秒: {}000", secs) } }
            }
            peek::Peek::Number(n) => peekwin::Content::Text { big: n.to_string(), note: format!("0x{n:X}  0b{n:b}  0o{n:o}") },
            peek::Peek::McCode(c) => {
                let name = match c {
                    '0' => "black", '1' => "dark_blue", '2' => "dark_green", '3' => "dark_aqua", '4' => "dark_red", '5' => "dark_purple", '6' => "gold", '7' => "gray",
                    '8' => "dark_gray", '9' => "blue", 'a' => "green", 'b' => "aqua", 'c' => "red", 'd' => "light_purple", 'e' => "yellow", 'f' => "white",
                    'k' => "obfuscated", 'l' => "bold", 'm' => "strikethrough", 'n' => "underline", 'o' => "italic", _ => "reset",
                };
                match crate::neo::textcomp::named_color(name) {
                    Some(rgb) => peekwin::Content::Swatch(rgb, format!("§{c}  {name}  {}", crate::neo::htmlstyle::hex(rgb))),
                    None => peekwin::Content::Text { big: format!("§{c}"), note: name.into() },
                }
            }
            peek::Peek::Url(s) => peekwin::Content::Text { big: s, note: crate::lang::tr("URL エンコード", "URL encoded").into() },
            peek::Peek::Time(secs, ms) => {
                let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs as u64);
                peekwin::Content::Text { big: platform::local_datetime(t), note: if ms { crate::lang::tr("UNIX 時刻（ミリ秒）", "UNIX time (ms)").into() } else { crate::lang::tr("UNIX 時刻（秒）", "UNIX time (s)").into() } }
            }
            peek::Peek::Image(s) => {
                let base = path.as_deref().and_then(|p| p.parent());
                match imagefile::resolve_local(base, &s) {
                    Some(full) => {
                        let note = log::file_name(&full.to_string_lossy()).to_string();
                        peekwin::Content::Image(full, note)
                    }
                    None => return, // 見つからない画像は出さない
                }
            }
            })
        } else if let Some((r, spans)) = textcomp::at(&line, off) {
            // Minecraft のテキスト部品: 色と装飾の見本
            (r, peekwin::Content::Rich(spans, crate::lang::tr("テキスト部品の見た目", "Text component preview").into()))
        } else if let Some(rf) = mcheader::reference_at(&line, off) {
            // `ns:path`: 指すファイルがあれば、開き方を案内する
            let dirs = path.as_deref().map(mcheader::data_dirs_near).unwrap_or_default();
            let note = match mcheader::resolve(&dirs, &rf) {
                Some(_) => crate::lang::tr("Shift+クリックでこのファイルを新タブで開く", "Shift+click to open this file in a new tab"),
                None => crate::lang::tr("ファイルが見つかりません", "File not found"),
            };
            (rf.range.clone(), peekwin::Content::Link { title: rf.id, note: note.into() })
        } else {
            return;
        };
        self.peek_at.set(Some((d.id, ls + r.start as i32, ls + r.end as i32)));
        peekwin::show(mx, my, content);
    }

    // ---- 右端の欄（マウスが右端・固定・Alt のどれかで出す）----

    fn update_side(&self) {
        let want = self.side_pinned.get() || self.mouse_right.get() || self.alt_open.get() || self.tree_in_side.get();
        let mut w = self.side.widget.clone();
        if want == w.visible() {
            return;
        }
        if want {
            w.show();
            self.side_key.set((0, -1, false, 0)); // 隠れている間は作り直していないので、必ず作る
        } else {
            w.hide();
        }
        self.body.clone().layout();
        self.refresh_side();
        self.update_side_view();
        self.win.clone().redraw();
    }

    fn set_side_width(&self, w: i32, save: bool) {
        if w != self.side_w.get() {
            self.side_w.set(w);
            let mut body = self.body.clone();
            body.fixed(&self.side.widget, w);
            body.layout();
            self.fit_side_cols();
            self.update_side_view();
            self.win.clone().redraw();
        }
        if save {
            self.persist();
        }
    }

    fn toggle_side_pin(&self) {
        let on = !self.side_pinned.get();
        self.side_pinned.set(on);
        self.side.state.borrow_mut().pinned = on;
        self.update_side();
        self.side.widget.clone().redraw();
        self.persist();
        self.flash(if on { crate::lang::tr("サイドパネル: 固定", "Side panel: pinned") } else { crate::lang::tr("サイドパネル: 自動", "Side panel: auto") });
    }

    /// Alt だけを押して離したとき: 左右の欄をまとめて開く・閉じる。
    fn toggle_panels(&self) {
        self.alt_open.set(!self.alt_open.get());
        self.update_gutter();
        self.update_side();
    }

    /// 右端の欄の情報と縮小表示を作り直す。隠れている間と、文書・文字数・未保存・選択が変わっていないときは何もしない。
    /// 右の欄の情報を作り直し、重ねたツリーを情報の行の下へ置き直す（行の数・欄の幅が変わるとツリーの場所も変わる）。
    fn refresh_side(&self) {
        self.refresh_side_rows();
        self.place_side_tree();
    }

    fn refresh_side_rows(&self) {
        if !self.side.widget.visible() {
            return;
        }
        let d = self.doc();
        let len = d.buf.length();
        let sel = d.buf.selection_position().map_or(0, |(a, b)| (b - a).abs());
        let (dirty, hex, path) = {
            let st = d.st.borrow();
            (st.dirty, st.hex, st.path.clone())
        };
        let key = (d.id, len, dirty, sel);
        let old = self.side_key.get();
        if key == old || (old.0 == d.id && old.2 == dirty && len > LIVE_COUNT_LIMIT) {
            return; // 大きな文書は、編集のたびには数え直さない（保存・切替のときに数える）
        }
        self.side_key.set(key);
        let mut rows: Vec<(String, String)> = Vec::new();
        let name = path.as_deref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string());
        rows.push((crate::lang::tr("名前", "Name").into(), name.unwrap_or_else(|| crate::lang::tr("未保存のファイル", "Unsaved File").into())));
        if let Some(p) = path.as_deref() {
            if let Some(dir) = p.parent() {
                rows.push((crate::lang::tr("フォルダ", "Folder").into(), dir.display().to_string()));
            }
            if let Ok(m) = std::fs::metadata(p) {
                if m.is_file() {
                    rows.push((crate::lang::tr("サイズ", "Size").into(), archive::human_size(m.len()))); // フォルダの合計は下のツリーマップに出す
                }
                if let Ok(t) = m.modified() {
                    rows.push((crate::lang::tr("更新日時", "Modified").into(), platform::local_datetime(t)));
                }
            }
            if audiometa::supports(p) && d.audio.borrow().is_none() {
                self.start_audio_info(&d, p.to_path_buf()); // 読めたら右パネルを作り直す（on_audio）
            }
            let audio = d.audio.borrow();
            let info = match audio.as_ref() {
                Some(Ok(a)) => a.info.as_ref().ok(),
                _ => None,
            };
            rows.extend(file_meta_rows(p, info));
        }
        let text = d.buf.text();
        let is_arch = d.archive.borrow().is_some();
        let audio_rows = match d.audio.borrow().as_ref() {
            Some(Ok(a)) if !hex => Some(audiometa::side_rows(&a.items)),
            _ => None,
        };
        if let Some(r) = audio_rows {
            rows.extend(r); // 音声は本文を読まないので、文字数の代わりにタグ（情報は上の file_meta_rows）
        } else if is_arch {
            // フォルダ・zip の本文は一覧なので、文字数などは出さない（大きさは下のツリーマップ）
        } else if hex {
            rows.push((crate::lang::tr("バイト数", "Bytes").into(), hex::byte_count(&text).to_string()));
        } else {
            rows.push((crate::lang::tr("文字数", "Chars").into(), document::char_count(&text).to_string()));
            rows.push((crate::lang::tr("単語数", "Words").into(), document::word_count(&text).to_string()));
            rows.push((crate::lang::tr("行数", "Lines").into(), (d.buf.count_lines(0, len) + 1).to_string()));
            if sel > 0 {
                let s = d.buf.selection_text();
                rows.push((crate::lang::tr("選択", "Selected").into(), if crate::lang::is_en() { format!("{} chars, {} words", document::char_count(&s), document::word_count(&s)) } else { format!("{} 文字、{} 単語", document::char_count(&s), document::word_count(&s)) }));
            }
        }
        let tree = Self::map_tree_of(&d);
        let (lines, truncated) = if hex || tree.is_some() { (Vec::new(), false) } else { sidepanel::runs_of(&text) };
        // 面積図の四角の中のプレビュー（拡大したときだけ読む）。フォルダだけ。zip・tar・ディスクイメージの中は、押したときだけ読む（side_peek）。
        let folder_root = if tree.is_some() { d.st.borrow().path.clone().filter(|p| p.is_dir()) } else { None };
        {
            let mut st = self.side.state.borrow_mut();
            st.set_tree(tree);
            st.set_thumb_source(folder_root.clone().map(crate::ui::mapthumb::Source::Folder));
            st.head = folder_root.map(Self::folder_head);
            st.rows = rows;
            st.lines = lines;
            st.truncated = truncated;
            st.font = Some(self.font.get());
        }
        // メインの面積図が出ているなら、同じ木を渡し直す（出ていないなら、出すときに渡す）
        if self.map_main.widget.visible() {
            self.feed_map_main(&d);
        } else {
            self.map_fed.set(0);
        }
        self.side.widget.clone().redraw();
    }

    /// 縮小表示の「見えている範囲」を、本文のスクロールに合わせる（0.1 秒のタイマーから呼ぶ。変わったときだけ描き直す）。
    fn update_side_view(&self) {
        self.place_side_tree();
        if !self.side.widget.visible() || !self.editor.visible() || !self.win.shown() {
            return;
        }
        let ed = &self.editor;
        let d = self.doc();
        // フォルダ・zip のタブは縮小表示の代わりにツリーマップを描くので、見えている範囲（top・visible）は使わない。
        if d.archive.borrow().is_some() {
            return;
        }
        let x = ed.x() + self.gutter_width() + 4;
        // まだ描いていなければ、描いた後の見回り（0.1 秒ごと）で合わせる
        let Some(top_pos) = self.editor_pos(x, ed.y() + 2, PositionType::Cursor) else { return };
        let Some(bottom_pos) = self.editor_pos(x, ed.y() + ed.h() - app::scrollbar_size() - 2, PositionType::Cursor) else { return };
        // 同じ文書・同じ本文・同じ表示位置なら数え直さない（先頭から数えるので、大きな文書の末尾では重い）
        let view_key = (d.id, d.edits.get(), top_pos, bottom_pos);
        if self.side_view_key.replace(view_key) == view_key {
            return;
        }
        let top = d.buf.count_lines(0, top_pos);
        let visible = d.buf.count_lines(top_pos, bottom_pos) + 1;
        let changed = {
            let mut st = self.side.state.borrow_mut();
            let changed = (st.top, st.visible) != (top, visible);
            st.top = top;
            st.visible = visible;
            changed
        };
        if changed {
            self.side.widget.clone().redraw();
        }
    }

    /// 縮小表示で選んだ行が、本文の真ん中あたりに来るようにスクロールする（文字カーソルは動かさない）。
    fn side_jump(&self, line: i32) {
        let d = self.doc();
        let half = self.side.state.borrow().visible.max(1) / 2;
        let target = (line - half).max(0);
        let mut pos = 0;
        for _ in 0..target {
            let next = d.buf.line_end(pos) + 1;
            if next > d.buf.length() {
                break;
            }
            pos = next;
        }
        let mut ed = self.editor.clone();
        // 折り返し中は表示上の行で数える
        let row = ed.count_lines(0, pos, true);
        ed.scroll(row + 1, 0);
        self.update_side_view();
    }

    /// Ctrl+G: 行（`12`）か 行:桁（`12:5`）を聞いて、そこへカーソルを移す。
    /// 改行コードを LF / CRLF にそろえる。全文の置き換え 1 回なので、元に戻すで戻せる。
    fn convert_eol(&self) {
        let d = self.doc();
        let cur = {
            let st = d.st.borrow();
            if st.loading || st.hex {
                return;
            }
            st.eol
        };
        let to = match confirm::choice(&if crate::lang::is_en() { format!("Convert the line ending? (now: {})", cur.label()) } else { format!("改行コードを変換します（今: {}）", cur.label()) }, crate::lang::tr("キャンセル", "Cancel"), "LF", "CRLF") {
            Some(1) => Eol::Lf,
            Some(2) => Eol::Crlf,
            _ => return,
        };
        // LF と CRLF のどちらも、本文は LF で持つ（CRLF は保存のときに付ける）
        let text = d.buf.text();
        let new_text = eol::convert(&text, Eol::Lf);
        if new_text != text {
            let pos = self.editor.insert_position();
            let mut b = d.buf.clone();
            b.replace(0, b.length(), &new_text);
            let pos = b.utf8_align(pos.min(b.length()));
            self.editor.clone().set_insert_position(pos);
            log::info(TAG, &format!("eol: {} -> {}", cur.label(), to.label()));
        }
        {
            // 本文が同じでも、保存すると改行コードが変わる。未保存の印を付けないと、閉じるときに確かめず変換が消える
            let mut st = d.st.borrow_mut();
            st.eol = to;
            if to != cur {
                st.dirty = true;
            }
        }
        self.flash(&if crate::lang::is_en() { format!("Line ending: {}", to.label()) } else { format!("改行コード: {}", to.label()) });
        self.refresh_title();
        self.refresh_tabs();
    }

    fn goto_line(&self) {
        let d = self.doc();
        let text = d.buf.text();
        let total = text.matches('\n').count() + 1;
        let (cur_line, cur_col) = json::line_col(&text, self.editor.insert_position().max(0) as usize);
        let prompt = if crate::lang::is_en() { format!("Line to go to (or line:column)  now: {cur_line}:{cur_col} / {total} lines") } else { format!("移動する行（または 行:桁）  今: {cur_line}:{cur_col} / 全 {total} 行") };
        let Some(input) = dialog::input_default(&prompt, "") else { return };
        let Some((line, col)) = goto::parse(&input) else {
            self.flash(crate::lang::tr("行へ移動: 12 または 12:5 の形で入力", "Go To Line: enter 12 or 12:5"));
            return;
        };
        let at = goto::offset(&text, line, col) as i32;
        let mut b = d.buf.clone();
        b.unselect();
        let mut ed = self.editor.clone();
        ed.set_insert_position(at);
        ed.show_insert_position();
        self.refresh_title();
        if line > total {
            self.flash(&if crate::lang::is_en() { format!("Moved to the last line ({total})") } else { format!("最終行（{total}）へ移動") });
        }
    }

    fn toggle_autosave(self: &Rc<Self>) {
        let on = !self.autosave.get();
        self.autosave.set(on);
        menu::set_autosave_checked(on);
        log::info(TAG, if on { "auto save: on" } else { "auto save: off" });
        self.flash(if on { crate::lang::tr("自動保存: オン", "Auto Save: ON") } else { crate::lang::tr("自動保存: オフ", "Auto Save: OFF") });
        if on && !self.autosave_armed.get() {
            self.arm_autosave();
        }
        self.persist();
    }

    fn arm_autosave(self: &Rc<Self>) {
        self.autosave_armed.set(true);
        let u = Rc::clone(self);
        app::add_timeout3(AUTOSAVE_SECS, move |_| {
            u.autosave_armed.set(false);
            if u.autosave.get() {
                u.autosave_tick();
                u.arm_autosave();
            }
        });
    }

    /// 保存先があり、未保存の変更があるテキストの文書を、ダイアログなしで上書きする。
    /// 勝手に文字を欠落させないよう、変換できない文字があるものは飛ばす。HEX は保存の検証があるので対象外。
    fn autosave_tick(&self) {
        let docs: Vec<Rc<Doc>> = self.docs.borrow().clone();
        for d in docs {
            let (path, enc, bom, eol, known) = {
                let st = d.st.borrow();
                if !st.dirty || st.loading || st.hex {
                    continue;
                }
                // 文字のまま書くと元のファイルを壊すもの（NBT・チャンク・名前の一覧・画像のメタデータ・本文を読んでいない
                // Preview）は、変換や確認のある手動の保存に任せる
                if st.unread || st.nbt.is_some() || st.region_list || st.chunk_of.is_some() || st.meta_of.is_some() || st.arch_of.is_some() || d.archive.borrow().is_some() {
                    continue;
                }
                match st.path.clone() {
                    Some(p) => (p, st.encoding, st.bom, st.eol, st.stamp),
                    None => continue,
                }
            };
            if document::changed_on_disk(&path, known) {
                // 他で書き換えられたファイルは、黙って上書きしない。知らせるのは 1 回だけ（手動の保存で確認する）
                if !std::mem::replace(&mut d.st.borrow_mut().conflict_noted, true) {
                    log::warn(TAG, &format!("auto save skipped: changed on disk: {}", log::file_name(&path.to_string_lossy())));
                    self.flash(crate::lang::tr("自動保存をスキップしました: ディスク上で変更されています", "Auto Save skipped: file changed on disk"));
                }
                continue;
            }
            // 手動の保存と同じく、CRLF の文書は CRLF に戻して書く（編集中の本文は LF）
            let text = if eol == Eol::Crlf { eol::lf_to_crlf(&d.buf.text()) } else { d.buf.text() };
            let encoded = document::encode_for_save(&text, enc, bom);
            if encoded.lossy_count > 0 {
                log::warn(TAG, &format!("auto save skipped: {} で表せない文字があります", enc.label()));
                continue;
            }
            match write_user(&path, &encoded.bytes) {
                Ok(()) => {
                    log::info(TAG, &format!("auto saved: {}", log::file_name(&path.to_string_lossy())));
                    {
                        let stamp = document::stamp(&path);
                        let mut st = d.st.borrow_mut();
                        st.dirty = false;
                        st.stamp = stamp;
                    }
                    self.refresh_tabs();
                    self.refresh_title_if_active(&d);
                }
                Err(e) => log::warn(TAG, &format!("auto save failed: {e}")),
            }
        }
    }

    // ---- 履歴（過去に読み込んだファイルのパス）----

    /// 存在しないファイルを履歴から消し、変わったら設定ファイルへ書く。
    fn prune_history(&self) {
        let removed = pathlog::prune_missing(&mut self.path_history.borrow_mut());
        if removed > 0 {
            log::info(TAG, &format!("history: removed {removed} missing file(s)"));
            self.persist();
        }
    }

    /// Restore From History: 履歴の新しい方から見て、いま開いていない最初のファイルをタブで開く。
    /// 無いファイルは履歴から消す。
    fn restore_history(self: &Rc<Self>) {
        self.prune_history();
        let target = self.path_history.borrow().iter().find(|p| self.find_by_path(&document::absolutize(p)).is_none()).cloned();
        match target {
            Some(p) => {
                self.flash(&format!("{} {}", crate::lang::tr("復元しました:", "Restored"), p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
                self.open_paths(vec![p]);
            }
            None => self.flash(crate::lang::tr("復元する履歴がありません（すべて開いています）", "No history to restore (all are open)")),
        }
    }

    /// パス履歴（新しい順・最大 100 件）を別ウィンドウに一覧する。行をダブルクリック（または Enter）すると、
    /// そのファイルをタブで開く。表示のたびに存在確認して、無いものは履歴から消す。
    fn view_history(self: &Rc<Self>) {
        self.prune_history();
        let list = self.path_history.borrow().clone();
        if list.is_empty() {
            self.flash(crate::lang::tr("履歴はありません（開いたファイルが記録されます）", "No history (opened files are recorded)"));
            return;
        }
        // 別ウィンドウは使わず、押したボタンの真下に一覧のメニューを出す
        let labels: Vec<String> = list.iter().enumerate().map(|(i, p)| pathlog::label(i, p)).collect();
        let rows: Vec<menu::Row> = labels.iter().map(|l| menu::Row { label: l, active: true, divider: false, check: None }).collect();
        let (x, y) = match toolbar::last_button_bottom() {
            Some((bx, by)) => (bx - self.win.x_root(), by - self.win.y_root()),
            None => (app::event_x(), app::event_y()),
        };
        toolbar::mark_open(true);
        let picked = menu::pick(&rows, x, y);
        toolbar::mark_open(false);
        if let Some(p) = picked.and_then(|i| list.get(i).cloned()) {
            self.open_paths(vec![p]);
        }
    }

    /// Undo All / Redo All: これ以上できなくなるまで繰り返す。
    fn history_all(&self, undo: bool) {
        let mut b = self.doc().buf.clone();
        let mut n = 0;
        while n < HISTORY_STEP_LIMIT && (if undo { b.undo().is_ok() } else { b.redo().is_ok() }) {
            n += 1;
        }
        self.flash(&format!("{} {}", if undo { crate::lang::tr("元に戻しました", "Undone") } else { crate::lang::tr("やり直しました", "Redone") }, n));
    }

    /// 全文と、いまの選択範囲（無ければカーソル位置）。位置はバイトオフセット。
    fn text_and_selection(&self) -> (String, usize, usize) {
        let d = self.doc();
        let text = d.buf.text();
        let pos = self.editor.insert_position().max(0) as usize;
        let (s, e) = d.buf.selection_position().map_or((pos, pos), |(a, b)| (a.max(0) as usize, b.max(0) as usize));
        (text, s, e)
    }

    fn set_selection(&self, s: usize, e: usize) {
        self.doc().buf.clone().select(s as i32, e as i32);
        self.editor.clone().set_insert_position(e as i32);
    }

    /// カーソル位置の単語を選ぶ。
    fn select_word(&self) {
        let (text, s, _) = self.text_and_selection();
        if let Some((ws, we)) = selection::word_at(&text, s) {
            self.set_selection(ws, we);
        }
    }

    /// 選択を 単語 → 行 → 段落 → 全体 の順に 1 段広げる。
    fn magic_select(&self) {
        let (text, s, e) = self.text_and_selection();
        let (ns, ne) = selection::expand(&text, s, e);
        if (ns, ne) != (s, e) {
            self.set_selection(ns, ne);
        }
    }

    fn copy_selection(&self) {
        let sel = self.doc().buf.selection_text();
        if sel.is_empty() {
            self.flash(crate::lang::tr("選択がありません", "No selection"));
        } else {
            app::copy(&sel);
            self.flash(crate::lang::tr("選択範囲をコピーしました", "Selection copied"));
        }
    }

    /// カーソルのある行を、改行ごとクリップボードへ（貼り付けると 1 行丸ごと入る）。
    fn copy_line(&self) {
        let d = self.doc();
        let pos = self.editor.insert_position();
        let start = d.buf.line_start(pos);
        let end = (d.buf.line_end(pos) + 1).min(d.buf.length());
        if let Some(line) = d.buf.text_range(start, end) {
            app::copy(&line);
            self.flash(crate::lang::tr("行をコピーしました", "Line copied"));
        }
    }

    /// 今の行（改行まで）を切り取る。元に戻すで戻せる。
    fn cut_line(&self) {
        let d = self.doc();
        if d.st.borrow().hex {
            return;
        }
        let pos = self.editor.insert_position();
        let start = d.buf.line_start(pos);
        let end = (d.buf.line_end(pos) + 1).min(d.buf.length());
        if let Some(line) = d.buf.text_range(start, end) {
            app::copy(&line);
            d.buf.clone().remove(start, end);
            self.editor.clone().set_insert_position(start);
            self.flash(crate::lang::tr("行を切り取りました", "Line cut"));
        }
    }

    /// 選択を置き換えずに、選択の前（または後ろ）へ貼り付ける。
    fn paste_beside(&self, before: bool) {
        let d = self.doc();
        let mut b = d.buf.clone();
        let pos = self.editor.insert_position();
        let (s, e) = b.selection_position().unwrap_or((pos, pos));
        b.unselect();
        let mut ed = self.editor.clone();
        ed.set_insert_position(if before { s } else { e });
        ed.paste();
    }

    // ---- クリップボード履歴 ----

    /// 選択範囲（無ければ今の行）をクリップボードへ入れ、履歴にも貯める（最大 10 件、新しい順）。
    fn copy_to_history(&self) {
        let d = self.doc();
        let text = match d.buf.selection_text() {
            t if !t.is_empty() => t,
            _ => {
                let pos = self.editor.insert_position();
                let end = (d.buf.line_end(pos) + 1).min(d.buf.length());
                d.buf.text_range(d.buf.line_start(pos), end).unwrap_or_default()
            }
        };
        if text.trim().is_empty() {
            self.flash(crate::lang::tr("コピーするものがありません", "Nothing to copy"));
            return;
        }
        app::copy(&text);
        let added = self.clip_history.borrow_mut().push(&text);
        self.flash(if added { crate::lang::tr("履歴にコピーしました", "Copied to history") } else { crate::lang::tr("コピー済み（履歴にあります）", "Copied (already in history)") });
    }

    /// 履歴から選んだテキストを、選択を置き換えて（無ければカーソル位置に）貼り付ける。
    fn paste_from_history(&self) {
        let labels: Vec<String> =
            self.clip_history.borrow().items().iter().enumerate().map(|(i, s)| history::clip_label(i, s)).collect();
        if labels.is_empty() {
            self.flash(crate::lang::tr("クリップボードの履歴はありません", "Clipboard history is empty"));
            return;
        }
        let rows: Vec<menu::Row> = labels.iter().map(|l| menu::Row::plain(l)).collect();
        let Some(i) = menu::pick(&rows, app::event_x(), app::event_y()) else { return };
        let Some(text) = self.clip_history.borrow().items().get(i).map(|s| s.text.clone()) else { return };
        let d = self.doc();
        if d.st.borrow().loading {
            return;
        }
        let mut b = d.buf.clone();
        let pos = self.editor.insert_position();
        let (s, e) = b.selection_position().map_or((pos, pos), |(a, z)| (a.min(z), a.max(z)));
        b.unselect();
        b.replace(s, e, &text);
        self.editor.clone().set_insert_position(s + text.len() as i32);
    }

    /// Shift（または Ctrl / macOS は Cmd）+ クリックした所の `ns:path`（`neofunction:asset/bossbar/hide` など）が指すファイルを、
    /// 開いているファイルの近くのデータパックから探してタブで開く。ID でない所なら false（ふつうのクリックのまま）。
    fn open_reference_at_click(self: &Rc<Self>) -> bool {
        let d = self.doc();
        {
            let st = d.st.borrow();
            if st.loading || st.hex || d.preview.get() || d.archive.borrow().is_some() {
                return false;
            }
        }
        let ed = &self.editor;
        let (ex, ey) = (app::event_x(), app::event_y());
        if ex < ed.x() + self.gutter_width() {
            return false;
        }
        let Some(pos) = self.editor_pos(ex, ey, PositionType::Character) else { return false };
        let buf = &d.buf;
        let (ls, le) = (buf.line_start(pos), buf.line_end(pos));
        if pos < ls || pos >= le {
            return false;
        }
        let Some(line) = buf.text_range(ls, le) else { return false };
        let Some(r) = mcheader::reference_at(&line, (pos - ls) as usize) else { return false };
        let base = d.st.borrow().path.clone();
        let dirs = base.as_deref().map(mcheader::data_dirs_near).unwrap_or_default();
        match mcheader::resolve(&dirs, &r) {
            Some(target) => self.open_paths(vec![target]),
            None => {
                let id = r.id;
                self.flash(&if crate::lang::is_en() { format!("Not found: {id}") } else { format!("見つかりません: {id}") });
            }
        }
        true
    }

    // ---- .mcfunction の呼び出し元ヘッダー ----

    /// 開いている .mcfunction の先頭に、呼び出し元と自分の ID のヘッダーを作る（無ければ入れ、あれば作り直す）。
    /// 探す範囲はこのファイルが入っているデータパックだけ。置き換えは 1 回の編集なので「元に戻す」で戻せる。
    /// 行の一括操作。選択がかかっている行の全体（無ければ全文）を、1 回の編集で置き換える（元に戻す 1 回で戻る）。
    fn line_op(&self, op: lineops::Op) {
        let d = self.doc();
        {
            let st = d.st.borrow();
            if st.loading || st.hex {
                self.flash(crate::lang::tr("ここでは使えません", "Cannot do this here"));
                return;
            }
        }
        let mut b = d.buf.clone();
        let text = b.text();
        let sel = b.selection_position().map(|(s, e)| (s.min(e) as usize, s.max(e) as usize)).unwrap_or((0, 0));
        let span = if op.exact() && sel.0 != sel.1 { sel.0..sel.1 } else { lineops::line_span(&text, sel.0..sel.1) };
        let Some(out) = lineops::apply(&text[span.clone()], op) else {
            self.flash(crate::lang::tr("変わりませんでした", "No change"));
            return;
        };
        b.replace(span.start as i32, span.end as i32, &out);
        if sel.0 != sel.1 {
            b.select(span.start as i32, (span.start + out.len()) as i32);
        }
    }

    /// データパックの雛形を作る。フォルダを選び、名前空間を聞く。作ったら load の関数を開く。
    fn new_datapack(self: &Rc<Self>) {
        let Some(root) = self.choose_file(FileDialogType::BrowseDir) else { return };
        let suggest: String = root.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default().chars().map(|c| if c.is_ascii_alphanumeric() || "_-.".contains(c) { c } else { '_' }).collect();
        let prompt = crate::lang::tr("名前空間（小文字の英数字と _ - .）", "Namespace (lowercase letters, digits, _ - .)");
        let Some(ns) = dialog::input_default(prompt, &suggest) else { return };
        let ns = ns.trim().to_string();
        if !datapack::is_valid_namespace(&ns) {
            self.flash(crate::lang::tr("名前空間に使えない文字があります", "The namespace has invalid characters"));
            return;
        }
        match datapack::create(&root, &ns, &ns) {
            Ok(c) => {
                let msg = if crate::lang::is_en() { format!("Created {} files ({} kept)", c.written.len(), c.kept.len()) } else { format!("{} 個のファイルを作りました（あった {} 個は残しました）", c.written.len(), c.kept.len()) };
                self.flash(&msg);
                let load = root.join(format!("data/{ns}/function/load.mcfunction"));
                if load.is_file() {
                    let id = self.open_path(load);
                    self.activate(id);
                }
            }
            Err(e) => {
                log::warn(TAG, &format!("datapack: {e}"));
                self.flash(&if crate::lang::is_en() { format!("Could not create: {e}") } else { format!("作れませんでした: {e}") });
            }
        }
    }

    fn mc_header(&self) {
        let d = self.doc();
        let path = {
            let st = d.st.borrow();
            if st.loading || st.hex {
                self.flash(crate::lang::tr("ここでは作れません", "Cannot do this here"));
                return;
            }
            st.path.clone()
        };
        let Some(path) = path.filter(|p| mcfunction::is_mcfunction(Some(p.as_path()))) else {
            self.flash(crate::lang::tr("保存した .mcfunction のファイルで使います", "Use this on a saved .mcfunction file"));
            return;
        };
        let Some(loc) = mcheader::locate(&path) else {
            self.flash(crate::lang::tr("data/<名前空間>/function/ の下のファイルではありません", "Not under data/<namespace>/function/"));
            return;
        };
        // 検索は 1 パスで、データパックの中だけを読む（通常は一瞬）。上限を超える巨大なフォルダは途中で止める。
        let callers = match mcheader::find_callers(&loc, &std::sync::atomic::AtomicBool::new(false)) {
            Ok(c) => c,
            Err(e) => {
                log::warn(TAG, &format!("mc header: {e}"));
                self.flash(&if crate::lang::is_en() { format!("Could not search: {e}") } else { format!("検索できませんでした: {e}") });
                return;
            }
        };
        let mut b = d.buf.clone();
        let edit = mcheader::build(&b.text(), &mcheader::stem_of(&path), &loc.id, &callers);
        if edit.is_noop(&b.text()) {
            self.flash(crate::lang::tr("ヘッダーは最新です", "Header is up to date"));
            return;
        }
        b.unselect();
        b.replace(edit.start as i32, edit.end as i32, &edit.text);
        let n = callers.total();
        self.flash(&if crate::lang::is_en() { format!("Header updated ({n} callers)") } else { format!("ヘッダーを更新しました（呼び出し元 {n} 件）") });
    }

    // ---- JSON 整形 ----

    /// 選択範囲（無ければ全文）を JSON として整形する。置き換えは 1 回の編集なので「元に戻す」で戻せる。
    /// 不正な JSON は書き換えず、問題の位置へカーソルを移して余白に短く出す。
    fn format_json(&self) {
        let d = self.doc();
        {
            let st = d.st.borrow();
            if st.loading || st.hex {
                self.flash(crate::lang::tr("ここでは整形できません", "Cannot format here"));
                return;
            }
        }
        let mut b = d.buf.clone();
        let (s, e) = match b.selection_position() {
            Some((a, z)) if a != z => (a.min(z), a.max(z)),
            _ => (0, b.length()),
        };
        let src = b.text_range(s, e).unwrap_or_default();
        match json::format(&src) {
            Ok(mut out) => {
                if s == 0 && e == b.length() && src.ends_with('\n') {
                    out.push('\n'); // 全文のとき、末尾の改行は保つ
                }
                if out == src {
                    self.flash(crate::lang::tr("整形済みです", "Already formatted"));
                    return;
                }
                b.unselect();
                b.replace(s, e, &out);
                self.editor.clone().set_insert_position(s);
                self.flash(crate::lang::tr("JSON を整形しました", "JSON formatted"));
            }
            Err(err) => {
                let at = s + err.pos as i32;
                let (line, col) = json::line_col(&b.text(), at as usize);
                let mut ed = self.editor.clone();
                ed.set_insert_position(at);
                ed.show_insert_position();
                log::warn(TAG, &format!("JSON error {line}:{col} {}", err.msg));
                self.flash(&if crate::lang::is_en() { format!("JSON error {line}:{col} {}", err.msg) } else { format!("JSON の誤り {line}:{col} {}", err.msg) });
            }
        }
    }

    /// ドロップの受け取り。入力欄の上へ落とされても、パスを文字として入れずにタブで開く。
    fn dnd_event(self: &Rc<Self>, ev: Event) -> bool {
        match ev {
            Event::DndEnter | Event::DndDrag | Event::DndLeave => true,
            Event::DndRelease => {
                self.dnd_dropped.set(true);
                true
            }
            Event::Paste if self.dnd_dropped.get() => {
                self.dnd_dropped.set(false);
                self.open_dropped(&app::event_text());
                true
            }
            _ => false,
        }
    }

    /// ドロップされたファイルを全てタブで開く。
    fn open_dropped(self: &Rc<Self>, text: &str) {
        let paths = dropped::parse_dropped_paths(text);
        for p in &paths {
            log::info("Drag&Drop", &p.to_string_lossy());
        }
        self.open_paths(paths);
    }

    /// 編集領域でだけ受けるキー: Tab / Shift+Tab（まとめてインデント）と Enter（オートインデント）。
    /// HEX・読込中は触らない（HEX の本文にインデントを入れると保存できなくなる）。
    fn editor_key(self: &Rc<Self>, ev: Event) -> bool {
        if ev != Event::KeyDown || app::is_event_command() || app::is_event_ctrl() || app::is_event_alt() {
            return false;
        }
        let key = app::event_key();
        if key != Key::Tab && key != Key::Enter && key != Key::KPEnter {
            return false;
        }
        if key != Key::Tab && self.term_enter(&self.doc()) {
            return true;
        }
        if key != Key::Tab && (self.open_chunk_at_cursor() || self.open_hit_at_cursor()) {
            return true;
        }
        let d = self.doc();
        {
            let st = d.st.borrow();
            if st.hex || st.loading {
                return false;
            }
        }
        let mut buf = d.buf.clone();
        // 全文は取らない。必要な行（Tab は選択にかかる行、Enter は今の行と前の行末）だけ取り出す。
        let caret = self.editor.insert_position().max(0);
        let (s, e) = buf.selection_position().map_or((caret, caret), |(a, b)| (a.min(b).max(0), a.max(b).max(0)));
        if key == Key::Tab {
            let shift = app::is_event_shift();
            // Tab は、複数行を選んでいるときだけまとめて字下げする。それ以外は今までどおりタブ文字を入れる。
            if !shift && !buf.text_range(s, e).is_some_and(|t| t.contains('\n')) {
                return false;
            }
            let (ls, le) = (buf.line_start(s), buf.line_end(e));
            let Some(text) = buf.text_range(ls, le) else { return false };
            let (rs, re) = ((s - ls) as usize, (e - ls) as usize);
            let ed = if shift { indent::unindent(&text, rs, re) } else { indent::indent(&text, rs, re) };
            match ed.map(|ed| ed.shifted(ls as usize)) {
                Some(ed) => {
                    buf.replace(ed.start as i32, ed.end as i32, &ed.text);
                    if ed.sel.0 == ed.sel.1 {
                        buf.unselect();
                    } else {
                        buf.select(ed.sel.0 as i32, ed.sel.1 as i32);
                    }
                    self.editor.clone().set_insert_position(ed.sel.1 as i32);
                }
                None => self.flash(if shift { crate::lang::tr("インデントを解除するものがありません", "Nothing to unindent") } else { crate::lang::tr("インデントするものがありません", "Nothing to indent") }),
            }
            true
        } else {
            // 今の行の頭（の 2 バイト手前 = 前の行の改行）から、行末の次の 1 バイトまで
            let ls = buf.line_start(s);
            let from = buf.utf8_align((ls - 2).max(0));
            let to = (buf.line_end(s) + 1).min(buf.length());
            let Some(text) = buf.text_range(from, to) else { return false };
            let (back, ins) = indent::newline_with_indent(&text, (s - from) as usize, false);
            // CRLF の \r と \n の間にいるときは \r の手前へ入れる（選択があるときは \r を消して ins が作り直す）
            let at = s - back as i32;
            buf.replace(at, if s == e { at } else { e }, &ins);
            self.editor.clone().set_insert_position(at + ins.len() as i32);
            self.editor.clone().show_insert_position();
            true
        }
    }

    /// 同じフォルダの同じ種類の前後のファイルを、いまのタブで開き直す。扱ったら true。
    fn step_sibling(self: &Rc<Self>, next: bool, ctrl: bool) -> bool {
        let d = self.doc();
        if !d.preview.get() || d.st.borrow().loading {
            return false;
        }
        let Some(path) = d.st.borrow().path.clone() else { return false };
        let kind = viewmode::kind_of(Some(&path));
        if !viewmode::steppable(kind) {
            return false;
        }
        // 動画・音声の ← → は 5 秒の移動（再生の画面が受ける）。ここへ来るのは Ctrl つきだけにする
        if matches!(kind, viewmode::Kind::Audio | viewmode::Kind::Video) && !ctrl {
            return false;
        }
        if self.would_lose(&d) {
            self.flash(crate::lang::tr("未保存の変更があるため切り替えません", "Not switching: there are unsaved changes"));
            return true;
        }
        let Some(to) = viewmode::sibling(&path, if next { 1 } else { -1 }) else {
            self.flash(if next { crate::lang::tr("最後のファイルです", "This is the last file") } else { crate::lang::tr("最初のファイルです", "This is the first file") });
            return true;
        };
        // 別のタブで開いていれば、そのタブへ移る
        if let Some(other) = self.docs.borrow().iter().find(|x| x.id != d.id && x.st.borrow().path.as_deref().is_some_and(|p| document::same_file(p, &to))).map(|x| x.id) {
            self.activate(other);
            return true;
        }
        self.load_into(&d, to, None);
        true
    }

    fn handle(self: &Rc<Self>, ev: Event) -> bool {
        // Alt だけを押して離したら、左右の欄を開く・閉じる（Alt と一緒にほかのキーやクリックがあれば何もしない）
        let alt_key = matches!(app::event_key(), Key::AltL | Key::AltR);
        match ev {
            // 編集領域が受けなかったキーは、ウィンドウへ Shortcut として回ってくる
            Event::KeyDown | Event::Shortcut if alt_key => self.alt_armed.set(true),
            Event::KeyDown | Event::Shortcut | Event::Push | Event::Unfocus => self.alt_armed.set(false),
            _ => {}
        }
        if ev == Event::KeyUp && alt_key && self.alt_armed.replace(false) {
            self.toggle_panels();
            return true;
        }
        // Preview で見ている時の ← →（動画・音声は Ctrl+← →）: 同じフォルダの同じ種類の前後のファイルへ
        if matches!(ev, Event::KeyDown | Event::Shortcut) && matches!(app::event_key(), Key::Left | Key::Right) && !app::is_event_alt() && !app::is_event_shift() && self.step_sibling(app::event_key() == Key::Right, app::is_event_ctrl() || app::is_event_command()) {
            return true;
        }
        if self.dnd_event(ev) {
            return true;
        }
        match ev {
            Event::KeyDown | Event::Shortcut if app::event_key() == Key::from_i32(Key::F1.bits() + 2) => {
                self.find_move(!app::is_event_shift(), false); // F3 / Shift+F3
                true
            }
            Event::KeyDown | Event::Shortcut if app::event_key() == Key::from_i32(Key::F1.bits() + 10) => {
                self.toggle_fullscreen(); // F11
                true
            }
            Event::MouseWheel if app::is_event_command() => {
                // Ctrl+ホイール: 上へ回すと大きく、下へ回すと小さく
                match app::event_dy() {
                    app::MouseWheel::Up => self.set_size(self.size.get() + 1),
                    app::MouseWheel::Down => self.set_size(self.size.get() - 1),
                    _ => {}
                }
                true
            }
            Event::KeyDown | Event::Shortcut if app::is_event_command() || app::is_event_ctrl() => {
                let key = app::event_key();
                let kp = |c: char| Key::from_i32(Key::KP.bits() + c as i32);
                if app::is_event_command() && (key == Key::from_char('=') || key == Key::from_char('+') || key == kp('+')) {
                    self.set_size(self.size.get() + 1);
                    true
                } else if app::is_event_command() && (key == Key::from_char('-') || key == kp('-')) {
                    self.set_size(self.size.get() - 1);
                    true
                } else if app::is_event_command() && (key == Key::from_char('0') || key == kp('0')) {
                    self.set_size(zoom::DEFAULT);
                    true
                } else if app::is_event_command() && app::is_event_shift() && (key == Key::from_char('f') || key == Key::from_char('F')) {
                    self.perform(Action::ListHits);
                    true
                } else if app::is_event_command() && key == Key::from_char('f') {
                    self.focus_find();
                    true
                } else if app::is_event_command() && key == Key::from_char('g') {
                    self.goto_line();
                    true
                } else if app::is_event_command() && key == Key::from_char('h') {
                    self.focus_replace();
                    true
                } else if app::is_event_command() && key == Key::from_char('y') {
                    self.editor.clone().redo();
                    true
                } else if app::is_event_command() && app::is_event_shift() && (key == Key::from_char('n') || key == Key::from_char('N')) {
                    self.perform(Action::NewWindow);
                    true
                } else if app::is_event_command() && app::is_event_shift() && (key == Key::from_char('t') || key == Key::from_char('T')) {
                    self.perform(Action::ReopenClosed);
                    true
                } else if app::is_event_command() && key == Key::from_char('n') {
                    self.perform(Action::NewTab);
                    true
                } else if app::is_event_command() && key == Key::from_char('o') {
                    self.open_dialog();
                    true
                } else if app::is_event_command() && key == Key::from_char('e') {
                    self.encoding_menu(false);
                    true
                } else if app::is_event_command() && key == Key::from_char('s') {
                    self.save(app::is_event_shift());
                    true
                } else if app::is_event_command() && key == Key::from_char('t') {
                    self.perform(Action::NewTab);
                    true
                } else if app::is_event_command() && key == Key::from_char('w') {
                    self.perform(Action::CloseTab);
                    true
                } else if app::is_event_ctrl() && key == Key::Tab {
                    self.perform(if app::is_event_shift() { Action::PrevTab } else { Action::NextTab });
                    true
                } else if app::is_event_command() && app::is_event_shift() && (key == Key::PageUp || key == Key::PageDown) {
                    // Ctrl+Shift+PageUp / PageDown: 表示中のタブを左・右へ動かす
                    self.move_active(if key == Key::PageUp { -1 } else { 1 });
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }
}

/// 同梱の NeoFont を読み込んで既定のフォントにする。失敗しても起動は止めず、OS 標準のフォントに落とす。
fn load_default_font(app: &app::App) -> Font {
    let loaded = platform::bundled_font_path()
        .map_err(|e| e.to_string())
        .and_then(|p| app.load_font(&p).map_err(|e| e.to_string()));
    match loaded {
        Ok(name) if Font::by_name(&name).bits() == LOADED_FONT_SLOT => Font::by_name(&name),
        other => {
            let why = match other {
                Ok(name) => if crate::lang::is_en() { format!("could not use \"{name}\"") } else { format!("「{name}」を使えませんでした") },
                Err(e) => e,
            };
            log::error(TAG, &format!("同梱フォントを読み込めませんでした（OS 標準のフォントで続行）: {why}"));
            FALLBACK_FONT
        }
    }
}

/// config.txt の `font=` を読み込む。指定が無ければ既定のフォント。読めなければ警告して既定のまま（起動は止めない）。
/// 戻り値は（使うフォント, 設定として覚えるフォントのパス）。
fn load_configured_font(app: &app::App, cfg: &config::Config, default_font: Font) -> (Font, Option<PathBuf>) {
    let Some(path) = cfg.font.clone() else { return (default_font, None) };
    match app.load_font(&path) {
        Ok(name) if Font::by_name(&name).bits() == LOADED_FONT_SLOT => {
            log::info(TAG, &format!("font: {name} (config)"));
            (Font::by_name(&name), Some(path))
        }
        other => {
            let why = match other {
                Ok(name) => if crate::lang::is_en() { format!("could not use \"{name}\"") } else { format!("「{name}」を使えませんでした") },
                Err(e) => e.to_string(),
            };
            log::warn(TAG, &format!("config: font を読み込めませんでした（既定のフォントで続行）: {} ({why})", path.display()));
            // 読み込みに失敗すると枠 16 が空のこともあるので、同梱フォントを入れ直す
            let font = load_default_font(app);
            (font, None)
        }
    }
}

pub fn run(paths: Vec<String>, new_window: bool) -> Result<(), FltkError> {
    let app = app::App::default();
    let default_font = load_default_font(&app);
    // 設定ファイル（設定フォルダの config.txt）。無ければ既定で始める。
    let config_path = config::path();
    let cfg = config_path.as_deref().map(config::load).unwrap_or_default();
    backup::configure(config_path.as_deref().and_then(Path::parent), cfg.backup);
    apply_theme_config(&cfg); // ウィンドウを作る前に決める
    crate::lang::set(crate::lang::from_code(&cfg.lang).unwrap_or(crate::lang::Lang::Ja));
    if let Ok(name) = std::env::var("NEONOTE_THEME") {
        // 見比べ用の候補のパレット（theme.rs の PALETTES）。保存はしない
        if !theme::set_named(&name) {
            log::warn(TAG, &format!("NEONOTE_THEME: 知らない名前です: {name}"));
        }
    }
    skin::apply_globals();
    let (start_font, start_font_path) = load_configured_font(&app, &cfg, default_font);
    let start_size = cfg.size.unwrap_or(zoom::DEFAULT);
    let (tx, rx) = app::channel::<Msg>();

    let mut win = Window::default().with_size(1000, 800);
    let mut col = Flex::default_fill().column();
    col.set_pad(0); // 既定の 5px の隙間が、ツールバー・タブ・本文の間に空いてしまう
    col.set_margin(0);
    let tx_bar = tx;
    let tx_bar2 = tx;
    // 検索バーはツールバーの右端。入力・ボタンの操作はメインループで処理する
    let tx_find = tx;
    // 右端の列（検索バー・Format・Encode）は、右端の欄と同じ幅にする（左の押しピン・行番号欄と対）
    let side_w = sidepanel::clamp_width(cfg.side_w.unwrap_or(sidepanel::WIDTH));
    let (bar, gap, top_pin, find_bar) = toolbar::build(
        move |a| tx_bar.send(Msg::Do(a)),
        move |bar| {
            searchbar::build(bar, side_w, start_font, FIND_TEXT_SIZE, move |c| {
                tx_find.send(Msg::Find(c));
                app::awake();
            })
        },
    );
    col.fixed(&bar, toolbar::HEIGHT);
    let mut tabrow = Flex::default().row(); // 行番号欄の押しピン + タブバー + 右端のチップ
    tabrow.set_pad(0);
    tabrow.set_margin(0);
    let tx_gw = tx_bar2;
    let pin = tabs::build_gutter_pin(move |w, done| {
        tx_gw.send(Msg::GutterWidth(w, done));
        app::awake();
    });
    tabrow.fixed(&pin, zoom::linenumber_width(start_size));
    let mut tabbar = Flex::default().row();
    tabbar.set_color(rgb(color_sub()));
    tabbar.set_frame(FrameType::FlatBox);
    tabbar.set_pad(0);
    tabbar.set_margin(0);
    tabbar.end();
    let tx_view = tx_bar2;
    let mut view_chip = tabs::build_chip();
    view_chip.set_label("Format");
    view_chip.set_tooltip(crate::lang::tr("クリックで 表示（Text・Preview・HEX）と形式を切り替え", "Click to switch view (Text / Preview / HEX) and format"));
    view_chip.set_callback(move |_| tx_view.send(Msg::Do(Action::ChangeView)));
    let view_w = tabs::view_chip_width(side_w);
    tabrow.fixed(&view_chip, view_w);
    let tx_grip = tx_bar2;
    tabs::add_side_grip(&mut view_chip, move |w, done| {
        tx_grip.send(Msg::SideWidth(sidepanel::clamp_width(w), done));
        app::awake();
    });
    let tx_chip = tx_bar2;
    let mut chip = tabs::build_chip();
    chip.set_label("Encode");
    chip.set_callback(move |_| tx_chip.send(Msg::Do(Action::ChangeEncoding)));
    tabrow.fixed(&chip, side_w - view_w);
    tabrow.end();
    col.fixed(&tabrow, tabs::HEIGHT);
    // 本文の行: 編集領域（またはプレビュー）と、右端の情報・縮小表示の欄
    let mut body = Flex::default().row();
    body.set_pad(0);
    body.set_margin(0);
    let mut editor = TextEditor::default();
    editor.set_frame(FrameType::FlatBox); // 既定の枠（2px の縁）は本文を狭めるだけ
    editor.set_buffer(TextBuffer::default()); // 最初の文書が来るまでの仮（activate で差し替わる）
    editor.set_color(rgb(color_main()));
    editor.set_text_color(rgb(color_text()));
    editor.set_cursor_color(rgb(color_accent()));
    editor.set_selection_color(rgb(color_accent()));
    editor.set_text_font(start_font);
    editor.set_text_size(start_size);
    editor.set_linenumber_width(zoom::linenumber_width(start_size));
    editor.set_linenumber_bgcolor(rgb(color_sub()));
    editor.set_linenumber_fgcolor(rgb(color_subtext()));
    editor.set_linenumber_font(start_font);
    editor.set_linenumber_size(zoom::linenumber_size(start_size));
    // Preview 用の表示部品。編集領域と同じ列に置き、使うまでは隠す（隠れている部品は並べ直しで場所を取らない）
    let mut preview = HelpView::default();
    preview.set_frame(FrameType::FlatBox);
    preview.set_color(rgb(color_main()));
    preview.set_text_font(start_font);
    preview.set_text_size(start_size);
    preview.hide();
    let video = crate::ui::videoview::VideoView::new();
    let fontview = crate::ui::fontview::FontView::new();
    let imageview = crate::ui::imageview::ImageView::new();
    let nbt_tree = NbtTree::new();
    skin::style_scrollbars(&editor);
    skin::style_scrollbars(&preview);
    let tx_jump = tx_bar2;
    let tx_side_pin = tx_bar2;
    let tx_side_menu = tx_bar2;
    let tx_side_peek = tx_bar2;
    let tx_side_w = tx_bar2;
    let (tx_map_menu, tx_map_peek, tx_map_open) = (tx_bar2, tx_bar2, tx_bar2);
    let map_main = sidepanel::build_main(
        move |rel, is_dir| {
            tx_map_menu.send(Msg::SideMenu(rel, is_dir));
            app::awake();
        },
        // メインの面積図は、寄れば中身を四角の中に直接出すので、乗せた・押したときの小窓は出さない。押した項目はツリーで選ぶ
        move |cell, clicked| {
            if let (true, Some((rel, _))) = (clicked, cell) {
                tx_map_peek.send(Msg::MapPick(rel));
                app::awake();
            }
        },
    );
    map_main.state.borrow_mut().on_open = Some(Box::new(move |rel| {
        tx_map_open.send(Msg::SideOpen(rel));
        app::awake();
    }));
    map_main.widget.clone().hide();
    let side = sidepanel::build(
        move |line| {
            tx_jump.send(Msg::SideJump(line));
            app::awake();
        },
        move || {
            tx_side_pin.send(Msg::SidePin);
            app::awake();
        },
        move |w, done| {
            tx_side_w.send(Msg::SideWidth(w, done));
            app::awake();
        },
        move |rel, is_dir| {
            tx_side_menu.send(Msg::SideMenu(rel, is_dir));
            app::awake();
        },
        move |cell, clicked| {
            tx_side_peek.send(Msg::SidePeek(cell, clicked));
            app::awake();
        },
    );
    body.fixed(&side.widget, side_w);
    side.widget.clone().hide();
    body.end();
    col.end();
    win.end();
    win.resizable(&col);
    win.set_color(rgb(color_main()));
    match PngImage::from_data(ICON_PNG) {
        Ok(icon) => win.set_icon(Some(icon)),
        Err(e) => log::error(TAG, &format!("アイコンを読み込めませんでした: {e}")),
    }

    let ui = Rc::new(Ui {
        app,
        win: win.clone(),
        editor: editor.clone(),
        editor_drawn: Cell::new(false),
        preview: preview.clone(),
        preview_images: RefCell::new(Vec::new()),
        video: video.clone(),
        fontview: fontview.clone(),
        imageview: imageview.clone(),
        had_focus: Cell::new(true),
        hits_gen: Default::default(),
        nbt_tree: nbt_tree.clone(),
        col: col.clone(),
        gap,
        tabbar: RefCell::new(tabbar),
        tabrow: tabrow.clone(),
        chip: chip.clone(),
        view_chip: view_chip.clone(),
        tabs_shown: RefCell::new((Vec::new(), 0)),
        docs: RefCell::new(Vec::new()),
        active: Cell::new(0),
        next_id: Cell::new(1),
        styled: Cell::new(false),
        font: Cell::new(start_font),
        count_pending: Cell::new(false),
        find_pending: Cell::new(false),
        persist_pending: Cell::new(false),
        dnd_dropped: Cell::new(false),
        recent: RefCell::new(cfg.recent.clone()),
        path_history: RefCell::new(cfg.history.clone()),
        autosave: Cell::new(cfg.autosave),
        wrap: Cell::new(false),
        size: Cell::new(start_size),
        gutter_pinned: Cell::new(cfg.gutter_pin),
        gutter_shown: Cell::new(true),
        gutter_w: Cell::new(zoom::linenumber_width(start_size)),
        gutter_extra: Cell::new(cfg.gutter_extra.unwrap_or(0).clamp(0, GUTTER_EXTRA_MAX)),
        gutter_base: Cell::new(0),
        gutter_key: Cell::new((0, -1)),
        gutter_digits: Cell::new(2),
        hscroll_key: Cell::new((0, -1, 0, 0, 0, false, 0)),
        mouse_left: Cell::new(false),
        edge_dwell: Cell::new((0, 0)),
        body: body.clone(),
        side,
        map_main,
        tree_in_side: Cell::new(false),
        map_fed: Cell::new(0),
        side_pinned: Cell::new(cfg.side_pin),
        side_w: Cell::new(side_w),
        map_pref: Cell::new(sidepanel::MapMode::from_config(cfg.archive_view.as_deref())),
        unsaved_sig: Cell::new(0),
        unsaved_files: RefCell::new(std::collections::HashMap::new()),
        unsaved_soon: Cell::new(false),
        view_states: RefCell::new(config_path.as_deref().and_then(Path::parent).map(viewstate::load).unwrap_or_default()),
        peek_at: Cell::new(None),
        peek_still: Cell::new((i32::MIN, i32::MIN, 0)),
        mouse_right: Cell::new(false),
        alt_open: Cell::new(false),
        side_peeking: Cell::new(false),
        alt_armed: Cell::new(false),
        side_key: Cell::new((0, -1, false, 0)),
        side_view_key: Cell::new((0, 0, -1, -1)),
        pin: pin.clone(),
        bar: bar.clone(),
        top_pin: top_pin.clone(),
        pos_shown: Cell::new(None),
        cursor_pending: Cell::new(false),
        autosave_armed: Cell::new(false),
        clip_history: RefCell::new(History::default()),
        find_bar: find_bar.clone(),
        last_search: RefCell::new(String::new()),
        last_smart: Cell::new(true),
        find_err: Cell::new(false),
        arch_content: RefCell::new(None),
        arch_gen: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
        session_owner: paths.is_empty() && !new_window,
        updating: Cell::new(false),
        ipc: RefCell::new(None),
        closed: RefCell::new(Vec::new()),
        config_path,
        assoc_asked: Cell::new(false),
        font_path: RefCell::new(start_font_path),
        tx,
    });
    // 右の欄の大きさが変わるたびに（窓の大きさ・欄の幅・出し入れ）、重ねたツリーを置き直す
    {
        let u = ui.clone();
        let mut sw = ui.side.widget.clone();
        sw.resize_callback(move |_, _, _, _, _| u.place_side_tree());
    }
    // 最初のタブは、表示中の文書を見る処理（右パネルの固定など）より先に作る
    let first = ui.new_doc();
    ui.active.set(first.id);
    if cfg.wrap {
        ui.set_wrap_quiet(true);
    }
    if cfg.autosave {
        menu::set_autosave_checked(true);
        ui.arm_autosave();
    }
    // 固定ボタン: 押すたびに 固定 / 解除 を切り替えて、設定ファイルに残す
    {
        let u = Rc::clone(&ui);
        let mut pin = pin.clone();
        pin.set_callback(move |_| u.toggle_gutter_pin());
        let u = Rc::clone(&ui);
        let mut top = top_pin.clone();
        top.set_callback(move |_| u.toggle_on_top());
    }
    ui.apply_gutter();
    ui.side.state.borrow_mut().pinned = ui.side_pinned.get();
    ui.update_side();
    ui.poll_mouse();
    ui.refresh_jump_list();

    // Preview の ← →: 同じフォルダの同じ種類の前後のファイルへ（HelpView の既定の処理より先に受ける）
    {
        let u = Rc::clone(&ui);
        let mut pv = preview.clone();
        pv.super_handle_first(false);
        pv.handle(move |_, ev| {
            ev == Event::KeyDown
                && matches!(app::event_key(), Key::Left | Key::Right)
                && !app::is_event_alt()
                && !app::is_event_shift()
                && u.step_sibling(app::event_key() == Key::Right, app::is_event_ctrl() || app::is_event_command())
        });
    }

    // ショートカットとドロップは編集領域・ウィンドウの両方で受ける
    // 右クリックは編集領域のメニュー（選択範囲を保ったまま出す）
    // 既定では FLTK 標準の処理（標準の Cut/Copy/Paste メニュー）が先に走るので、自前を先にする
    editor.super_handle_first(false);
    let u = Rc::clone(&ui);
    editor.handle(move |_, ev| {
        if ev == Event::Push && !u.editor_drawn.get() {
            true // 描く前のクリックは捨てる（FLTK の中でも、押した位置を求める時に 0 で割って落ちる）
        } else if ev == Event::Push && app::event_mouse_button() == app::MouseButton::Right {
            u.context_menu();
            true
        } else if ev == Event::Push && app::event_mouse_button() == app::MouseButton::Left && !app::is_event_shift() && u.click_update_link() {
            // 新しい版の知らせのタブの「更新する／更新しない」
            true
        } else if ev == Event::Push && app::event_mouse_button() == app::MouseButton::Left && (app::is_event_shift() || app::is_event_command()) && u.open_reference_at_click() {
            // Shift + クリック（Ctrl / Cmd + クリックも同じ）で、`ns:path` の指すファイルを開く
            true
        } else if ev == Event::Released && app::event_clicks() && u.doc().st.borrow().region_list {
            // チャンクの一覧のダブルクリック: 押した位置へカーソルが移った後に開く
            u.open_chunk_at_cursor()
        } else if ev == Event::Released && app::event_clicks() && u.doc().st.borrow().hits_root.is_some() {
            u.open_hit_at_cursor()
        } else {
            let handled = u.editor_key(ev) || u.handle(ev);
            if matches!(ev, Event::KeyDown | Event::KeyUp | Event::Push | Event::Released | Event::Drag) {
                u.schedule_cursor();
            }
            handled
        }
    });
    // NBT の木: ダブルクリック・Enter で値を書き換え、右クリックでメニュー、F2 で名前、Delete で削除、Insert で子を足す
    {
        let u = Rc::clone(&ui);
        let mut tree = nbt_tree.tree.clone();
        let u2 = Rc::clone(&ui);
        let nt = nbt_tree.clone();
        tree.set_callback(move |t| match t.callback_reason() {
            fltk::tree::TreeReason::Selected => u2.tree_picked(),
            // 一覧の木は、開いたフォルダの中をその時に並べる（何百万項目でも軽く保つ）
            fltk::tree::TreeReason::Opened => {
                if let Some(it) = t.callback_item() {
                    nt.expand(&it);
                }
            }
            _ => {}
        });
        tree.handle(move |t, ev| match ev {
            // 一覧（フォルダ・zip）の木: 右クリックで右パネルと同じメニュー、ファイルのダブルクリックで開く
            Event::Push if app::event_mouse_button() == app::MouseButton::Right && u.doc().archive.borrow().is_some() => {
                let Some(it) = t.find_clicked(true) else { return false };
                let _ = t.select_only(&it, false);
                match u.archive_item(&it) {
                    Some((rel, is_dir)) => {
                        u.side_menu(&rel, is_dir);
                        true
                    }
                    None => false,
                }
            }
            Event::Released if app::event_clicks() && app::event_mouse_button() == app::MouseButton::Left && u.doc().archive.borrow().is_some() => {
                let Some(it) = t.first_selected_item() else { return false };
                match u.archive_item(&it) {
                    Some((rel, false)) => u.open_archive_file(&rel),
                    _ => false,
                }
            }
            // ほかの編集の操作は NBT の文書の時だけ受ける
            _ if !u.is_nbt_doc(&u.doc()) => false,
            Event::Push if app::event_mouse_button() == app::MouseButton::Right => {
                if let Some(it) = t.find_clicked(true) {
                    let _ = t.select_only(&it, false);
                }
                u.nbt_menu();
                true
            }
            Event::Released if app::event_clicks() && app::event_mouse_button() == app::MouseButton::Left => {
                let leaf = t.first_selected_item().is_some_and(|it| !it.has_children());
                if leaf {
                    u.nbt_edit_value();
                }
                leaf
            }
            Event::KeyDown => match app::event_key() {
                Key::Enter | Key::KPEnter => {
                    u.nbt_edit_value();
                    true
                }
                Key::F2 => {
                    u.nbt_rename();
                    true
                }
                Key::Delete => {
                    u.nbt_delete();
                    true
                }
                Key::Insert => {
                    u.nbt_add();
                    true
                }
                _ => false,
            },
            _ => false,
        });
    }
    // 検索バーの置換の段は編集領域に重ねてあるので、編集領域が描き直されるたびに描き直す
    let sb = find_bar.clone();
    editor.super_draw_first(true);
    let u = Rc::clone(&ui);
    editor.draw(move |_| {
        u.editor_drawn.set(true); // FLTK の描画が先に済んでいる（super_draw_first）ので、行の高さはもう決まっている
        sb.redraw_overlay();
    });
    // 検索バーの入力欄のキー（既定の処理より先に受ける）
    let u = Rc::clone(&ui);
    let mut find_input = find_bar.input.clone();
    find_input.super_handle_first(false);
    find_input.handle(move |_, ev| u.find_key(ev));
    let u = Rc::clone(&ui);
    let mut replace_input = find_bar.replace.clone();
    replace_input.super_handle_first(false);
    replace_input.handle(move |_, ev| u.replace_key(ev));
    let u = Rc::clone(&ui);
    // Ctrl+ホイールは編集領域のハンドラが受ける（窓でも受けると、同じ 1 回が 2 回に数えられる）
    win.handle(move |_, ev| {
        if ev == Event::Focus {
            u.touch_ipc(); // どのウィンドウへファイルを渡すかの目安（最後に操作したウィンドウ）
        }
        ev != Event::MouseWheel && u.handle(ev)
    });

    // 大きさが変わったら、タブの幅を合わせ直す（ボタンの中ではなくメインループで）
    let tx_resize = ui.tx;
    win.resize_callback(move |_, _, _, _, _| {
        tx_resize.send(Msg::Resized);
        app::awake();
    });

    // 閉じる: 未保存なら 保存 / 破棄 / キャンセル（タブごと）。Esc でも呼ばれるので Close だけ見る。
    let u = Rc::clone(&ui);
    win.set_callback(move |_| {
        if app::event() == Event::Close && u.confirm_quit() {
            u.quit();
        }
    });

    ui.activate(first.id);
    win.show();
    ui.start_ipc();
    log::info(TAG, &format!("started {} (build {})", dev::version(), dev::BUILD));
    platform::cleanup_cache();
    if ui.session_owner {
        ui.arm_unsaved();
    }
    if new_window && paths.is_empty() {
        // 新しいウィンドウは空のタブで始める（前回のタブの組は、引数なしで起動した最初のウィンドウのもの）
    } else if paths.is_empty() {
        ui.restore_session(&cfg);
    } else {
        ui.open_paths(paths.into_iter().map(PathBuf::from).collect());
    }
    ui.show_welcome_if_empty();
    ui.show_crash_report();
    // 前の更新で残した古い exe を消し、新しい版が出ていないか裏で確かめる（出ていればタブを足すだけ）
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(crate::neo::update::old_exe_path(&exe));
    }
    if ui.session_owner {
        ui.check_update(true);
    }

    while app.wait() {
        while let Some(msg) = rx.recv() {
            match msg {
                Msg::Loaded(id, p, r) => ui.on_loaded(id, p, r),
                Msg::AppendTail(id) => ui.append_tail(id),
                Msg::LineHits(id, gen, root, needle, hits, cut) => ui.on_line_hits(id, gen, root, needle, hits, cut),
                Msg::BackupRestored(id, target) => ui.on_backup_restored(id, target),
                Msg::ChangedOutside(list) => ui.on_changed_outside(list),
                Msg::UpdateChecked(silent, r) => ui.on_update_checked(silent, r),
                Msg::UpdateReady(r) => ui.on_update_ready(r),
                Msg::Do(a) => ui.perform(a),
                Msg::SideJump(line) => ui.side_jump(line),
                Msg::SidePin => ui.toggle_side_pin(),
                Msg::SideMenu(rel, is_dir) => ui.side_menu(&rel, is_dir),
                Msg::SidePeek(cell, clicked) => ui.side_peek(cell, clicked),
            Msg::MapPick(rel) => ui.map_pick(&rel),
            Msg::SideOpen(rel) => {
                ui.open_archive_file(&rel);
            }
                Msg::SideWidth(w, done) => ui.set_side_width(w, done),
                Msg::GutterWidth(w, done) => ui.drag_gutter_width(w, done),
                Msg::Tab(TabCmd::Activate(id)) => ui.activate(id),
                Msg::Tab(TabCmd::Close(id)) => ui.close_tab(id),
                Msg::Tab(TabCmd::New) => ui.new_tab(),
                Msg::Tab(TabCmd::Move(id, to)) => ui.move_tab(id, to),
                Msg::Tab(TabCmd::Detach(id, x, y)) => ui.detach_tab(id, x, y),
                Msg::Ipc(req) => ui.on_ipc(req),
                Msg::Persist => {
                    if ui.persist_pending.get() {
                        ui.persist();
                    }
                }
                Msg::Find(FindCmd::Search) => ui.search_button(),
                Msg::Find(FindCmd::ClearReplace) => {
                    let mut r = ui.find_bar.replace.clone();
                    r.set_value("");
                    let _ = r.take_focus();
                }
                Msg::Find(FindCmd::Changed) => ui.schedule_find_changed(),
                Msg::Find(FindCmd::ToggleRegex) => ui.toggle_mode(true),
                Msg::Find(FindCmd::ToggleWord) => ui.toggle_mode(false),
                Msg::Find(FindCmd::ReplaceOne) => ui.replace_one_bar(),
                Msg::Find(FindCmd::ReplaceAll) => ui.replace_all_bar(),
                Msg::Find(FindCmd::Clear) => ui.clear_find(),
                Msg::Resized => {
                    ui.refresh_tabs();
                    ui.find_bar.place();
                }
                Msg::Ran(id, cmd, cwd, r) => ui.on_ran(id, cmd, cwd, r),
                Msg::ConfigSaved => ui.apply_config(),
                Msg::PdfText(id, r) => ui.on_pdf_text(id, r),
                Msg::Book(id, r) => ui.on_book(id, r),
                Msg::DocText(id, r) => ui.on_doc_text(id, r),
                Msg::Archive(id, path, r, phase) => ui.on_archive(id, path, r, phase),
                Msg::ScanProgress(id, n) => ui.on_scan_progress(id, n),
                Msg::ArchiveContent(id, needle, paths) => ui.on_archive_content(id, needle, paths),
                Msg::ImageFetched(r) => ui.on_image_fetched(r),
                Msg::Audio(id, r) => ui.on_audio(id, r),
            }
        }
    }
    Ok(())
}

/// 形式が Auto のとき、Preview で見る種類（文字として編集できる物は Text のまま）。
fn auto_previews(k: viewmode::Kind) -> bool {
    matches!(k, viewmode::Kind::Book | viewmode::Kind::Doc | viewmode::Kind::Pdf | viewmode::Kind::Image | viewmode::Kind::Audio | viewmode::Kind::Archive)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 描く前の編集領域で呼ぶと 0 除算で落ちるので、`editor_pos` の外から直接呼ばない。
    #[test]
    fn xy_to_position_is_only_called_through_editor_pos() {
        let call = concat!(".xy_to_", "position(");
        assert_eq!(include_str!("app.rs").matches(call).count(), 1);
    }

    #[test]
    fn title_path_hides_the_exe_folder() {
        let dir = Path::new("/opt/neonote");
        assert_eq!(title_path(Path::new("/opt/neonote/neodir/config.txt"), Some(dir)), Path::new("neodir/config.txt").display().to_string());
        assert_eq!(title_path(Path::new("/home/a/b.txt"), Some(dir)), "/home/a/b.txt");
        assert_eq!(title_path(dir, Some(dir)), "/opt/neonote");
        assert_eq!(title_path(Path::new("/home/a/b.txt"), None), "/home/a/b.txt");
    }
}

#[cfg(test)]
mod progressive_tests {
    use super::split_at_line;

    #[test]
    fn split_at_line_stops_after_a_newline_or_at_the_end() {
        let t = "ab\ncd\nef";
        assert_eq!(split_at_line(t, 0), 3);
        assert_eq!(split_at_line(t, 4), 6);
        assert_eq!(split_at_line(t, 7), t.len());
        assert_eq!(split_at_line(t, 99), t.len());
        assert_eq!(split_at_line("あい\nう", 1), "あい\n".len()); // 文字の途中から探しても、改行の直後で切る
    }
}

/// 3 桁ごとに `,` を入れる（1234567 → 1,234,567）。
fn group_digits(n: usize) -> String {
    let d = n.to_string();
    let mut out = String::with_capacity(d.len() + d.len() / 3);
    for (i, ch) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}
