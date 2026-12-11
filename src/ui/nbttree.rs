// NBT の Preview: NBT Explorer のような階層の木。項目は「名前: 値」で、開閉できる。
// フォルダ・zip の一覧（`show_archive`）も同じ木で出す（項目は「名前  大きさ」。開閉だけで、編集はしない）。
// 木は表示だけを受け持ち、編集の操作（ダブルクリック・右クリック・キー）は呼び出し側が受けて、本文（SNBT）を書き換えてから作り直す。
use super::theme::*;
use crate::neo::{
    archive,
    nbt::Tag,
    nbtedit::{self, Seg},
};
use fltk::{
    enums::{Color, Font, FrameType},
    prelude::*,
    tree::{Tree, TreeConnectorStyle, TreeItem, TreeSelect},
};
use std::{cell::{Cell, RefCell}, collections::HashSet, rc::Rc};

/// 木に入れる項目の上限（大きなチャンクでも作り直しを軽く保つ。超えた分は Text で編集する）。
const MAX_ITEMS: usize = 20_000;
/// 一覧の木で、1 つのフォルダに並べる子の上限（超えた分は 1 行の知らせにする。面積図・検索では全て見られる）。
const FOLDER_ITEMS: usize = 20_000;
/// まだ中を並べていないフォルダに置く、仮の子の名前（開く印を出すため。開いた時に本物と入れ替える）。
const PLACEHOLDER: &str = "…";

/// 一覧の木の元（フォルダを開いた時に、その中を並べるために持っておく）。
struct ArchSrc {
    root: Rc<archive::Node>,
    packed: bool,
}

fn rgb((r, g, b): (u8, u8, u8)) -> Color {
    Color::from_rgb(r, g, b)
}

#[derive(Clone)]
pub struct NbtTree {
    pub tree: Tree,
    /// 木の項目と、その道筋。
    items: Rc<RefCell<Vec<(TreeItem, Vec<Seg>)>>>,
    /// 検索で絞っている間の、一致した項目の道筋（表示の順）。絞っていなければ空。
    hits: Rc<RefCell<Vec<Vec<Seg>>>>,
    /// 検索で絞っている間は、絞る前の開き方（絞った木は全部開くので、`open_paths` はこちらを返す）。
    filtered: Rc<Cell<bool>>,
    base_open: Rc<RefCell<HashSet<Vec<Seg>>>>,
    /// 一覧（フォルダ・zip）の木の元。
    arch: Rc<RefCell<Option<ArchSrc>>>,
    /// 仮の子だけを入れてある（まだ中を並べていない）フォルダの道筋。
    lazy: Rc<RefCell<HashSet<Vec<Seg>>>>,
}

impl NbtTree {
    pub fn new() -> NbtTree {
        let mut tree = Tree::default();
        tree.set_show_root(false);
        tree.set_select_mode(TreeSelect::Single);
        tree.set_connector_style(TreeConnectorStyle::Solid);
        tree.set_select_frame(FrameType::FlatBox);
        tree.set_frame(FrameType::FlatBox);
        tree.set_margin_left(8);
        tree.set_margin_top(8);
        tree.set_line_spacing(4);
        tree.hide();
        let t = NbtTree { tree, items: Rc::new(RefCell::new(Vec::new())), hits: Rc::new(RefCell::new(Vec::new())), filtered: Rc::new(Cell::new(false)), base_open: Rc::new(RefCell::new(HashSet::new())), arch: Rc::new(RefCell::new(None)), lazy: Rc::new(RefCell::new(HashSet::new())) };
        t.restyle(Font::Helvetica, 14);
        t
    }

    /// 今のパレット・フォント・文字サイズに合わせる。
    pub fn restyle(&self, font: Font, size: i32) {
        let mut tree = self.tree.clone();
        tree.set_color(rgb(color_main()));
        tree.set_selection_color(rgb(color_accent()));
        tree.set_item_label_fgcolor(rgb(color_text()));
        tree.set_item_label_bgcolor(rgb(color_main()));
        tree.set_connector_color(rgb(color_subtext()));
        tree.set_item_label_font(font);
        tree.set_item_label_size(size);
        for (it, _) in self.items.borrow_mut().iter_mut() {
            it.set_label_fgcolor(rgb(color_text()));
            it.set_label_bgcolor(rgb(color_main()));
            it.set_label_font(font);
            it.set_label_size(size);
        }
        super::skin::style_scrollbars(&tree);
        tree.redraw();
    }

    /// 開いている項目の道筋（作り直しても開いたままにするため）。
    pub fn open_paths(&self) -> HashSet<Vec<Seg>> {
        if self.filtered.get() {
            return self.base_open.borrow().clone();
        }
        self.items.borrow().iter().filter(|(it, _)| it.has_children() && it.is_open()).map(|(_, p)| p.clone()).collect()
    }

    pub fn path_of(&self, item: &TreeItem) -> Option<Vec<Seg>> {
        self.items.borrow().iter().find(|(it, _)| it == item).map(|(_, p)| p.clone())
    }

    pub fn selected_path(&self) -> Option<Vec<Seg>> {
        self.tree.first_selected_item().and_then(|it| self.path_of(&it))
    }

    /// 木を作り直す。`open` が None なら 1 段目だけ開く。`select` の項目を選んで見える所へ出す。
    pub fn show(&self, root: &Tag, open: Option<&HashSet<Vec<Seg>>>, select: Option<&[Seg]>) {
        self.filtered.set(false);
        *self.arch.borrow_mut() = None;
        self.lazy.borrow_mut().clear();
        self.hits.borrow_mut().clear();
        let mut tree = self.tree.clone();
        // clear() は根の項目まで消して、足す先が無くなる。根の子だけを消す
        if let Some(top) = tree.root() {
            tree.clear_children(&top);
        }
        let mut items = self.items.borrow_mut();
        items.clear();
        let Some(top) = tree.root() else { return };
        let mut stack: Vec<(TreeItem, Vec<Seg>, &Tag)> = vec![(top, Vec::new(), root)];
        let mut cut = false;
        while let Some((parent, path, tag)) = stack.pop() {
            let children: Vec<(Seg, String, &Tag)> = match tag {
                Tag::Compound(v) => v.iter().map(|(k, t)| (Seg::Key(k.clone()), k.clone(), t)).collect(),
                Tag::List(_, v) => v.iter().enumerate().map(|(i, t)| (Seg::Index(i), format!("[{i}]"), t)).collect(),
                _ => Vec::new(),
            };
            for (pos, (seg, name, t)) in children.into_iter().enumerate() {
                if items.len() >= MAX_ITEMS {
                    cut = true;
                    break;
                }
                let Some(mut it) = tree.insert(&parent, &nbtedit::summary(&name, t), pos as i32) else { continue };
                it.set_label_fgcolor(rgb(color_text()));
                it.set_label_bgcolor(rgb(color_main()));
                let mut p = path.clone();
                p.push(seg);
                if matches!(t, Tag::Compound(_) | Tag::List(..)) {
                    stack.push((it.clone(), p.clone(), t));
                }
                items.push((it, p));
            }
        }
        if cut {
            if let Some(top) = tree.root() {
                let n = top.children();
                let note = if crate::lang::is_en() {
                    format!("… (more than {MAX_ITEMS} items, the rest is omitted. Edit in Text)")
                } else {
                    format!("…（項目が {MAX_ITEMS} を超えたため、残りは省略。Text で編集してください）")
                };
                if let Some(mut it) = tree.insert(&top, &note, n) {
                    it.set_label_fgcolor(rgb(color_subtext()));
                }
            }
        }
        for (it, p) in items.iter_mut() {
            if it.has_children() {
                let want = open.is_some_and(|set| set.contains(p));
                if want { it.open() } else { it.close() }
            }
        }
        let sel = select.and_then(|s| items.iter().find(|(_, p)| p.as_slice() == s).map(|(it, _)| it.clone()));
        drop(items);
        if let Some(mut it) = sel {
            // 選んだ項目の親を開いてから選ぶ
            let mut up = it.parent();
            while let Some(mut u) = up {
                u.open();
                up = u.parent();
            }
            let _ = tree.select_only(&it, false);
            tree.show_item_middle(&it);
            it.select(1);
        }
        tree.redraw();
    }

    /// フォルダ・zip の一覧を木にする。`open` が None（開いた直後）なら、フォルダは全て閉じた状態で出す。道筋はフォルダ名を `Seg::Key` で並べた物。
    /// `find` が空でなければ、名前が一致する項目（`content` は本文が一致したファイルのパス）と、その親のフォルダだけを、全て開いて出す（検索バー）。
    /// 項目が何百万あっても軽いように、木に入れるのは「開いているフォルダの中」だけ。閉じたフォルダには仮の子を 1 つ置き、
    /// 開いた時（`expand`）に中を並べる（WizTree の木と同じ）。
    pub fn show_archive(&self, title: &str, entries: &archive::List, root: Rc<archive::Node>, second: Option<&'static str>, open: Option<&HashSet<Vec<Seg>>>, find: &str, content: &HashSet<String>) {
        let find = find.trim();
        let mut tree = self.tree.clone();
        if let Some(top) = tree.root() {
            tree.clear_children(&top);
        }
        self.items.borrow_mut().clear();
        self.lazy.borrow_mut().clear();
        let Some(top) = tree.root() else { return };
        // 木は呼び出し側（文書）が持っている物を使う（一覧が変わった時だけ作られる）
        let packed = second.is_some();
        *self.arch.borrow_mut() = Some(ArchSrc { root: root.clone(), packed });
        // 見出し（名前と合計）。道筋を持たないので、開閉や選択の対象にならない
        if let Some(mut it) = tree.insert(&top, &format!("{title}    {}", archive::summary_with(&root, entries, second)), 0) {
            it.set_label_fgcolor(rgb(color_subtext()));
            it.set_label_bgcolor(rgb(color_main()));
        }
        let filtering = !find.is_empty();
        self.filtered.set(filtering);
        if filtering {
            *self.base_open.borrow_mut() = open.cloned().unwrap_or_default();
            let (t, hits) = archive::filter_tree(&root, find, content);
            let hit_paths: Vec<Vec<Seg>> = hits.into_iter().map(|h| h.into_iter().map(Seg::Key).collect()).collect();
            *self.hits.borrow_mut() = hit_paths;
            self.fill_filtered(&top, &t, packed);
        } else {
            self.hits.borrow_mut().clear();
            // 開いているフォルダだけを、上から順に並べる
            let mut stack: Vec<(TreeItem, Vec<Seg>, &archive::Node, i32)> = vec![(top, Vec::new(), &*root, 1)];
            while let Some((parent, path, node, first)) = stack.pop() {
                for (it, p, c) in self.fill_children(&parent, &path, node, packed, first) {
                    if open.is_some_and(|set| set.contains(&p)) {
                        self.unlazy(&it, &p);
                        let mut it2 = it.clone();
                        it2.open();
                        stack.push((it, p, c, 0));
                    }
                }
            }
        }
        tree.redraw();
    }

    /// `node` の子を `parent` の下に並べる（`first` 番目から）。中のあるフォルダには仮の子を置く。
    /// 並べたフォルダ（中のある物）の (項目, 道筋, 節) を返す。
    fn fill_children<'a>(&self, parent: &TreeItem, path: &[Seg], node: &'a archive::Node, packed: bool, first: i32) -> Vec<(TreeItem, Vec<Seg>, &'a archive::Node)> {
        let mut tree = self.tree.clone();
        let mut items = self.items.borrow_mut();
        let mut lazy = self.lazy.borrow_mut();
        let mut dirs = Vec::new();
        let mut pos = first;
        for c in node.children.iter().take(FOLDER_ITEMS) {
            let label = Self::arch_label(c, packed);
            let Some(mut it) = tree.insert(parent, &label, pos) else { continue };
            pos += 1;
            let mut p = path.to_vec();
            p.push(Seg::Key(c.name.to_string()));
            it.set_label_fgcolor(rgb(if c.is_dir { color_text() } else { color_subtext() }));
            it.set_label_bgcolor(rgb(color_main()));
            if c.is_dir && !c.children.is_empty() {
                if let Some(mut ph) = tree.insert(&it, PLACEHOLDER, 0) {
                    ph.set_label_fgcolor(rgb(color_subtext()));
                    ph.set_label_bgcolor(rgb(color_main()));
                }
                it.close();
                lazy.insert(p.clone());
                dirs.push((it.clone(), p.clone(), c));
            }
            items.push((it, p));
        }
        let rest = node.children.len().saturating_sub(FOLDER_ITEMS);
        if rest > 0 {
            let note = if crate::lang::is_en() { format!("… ({rest} more items are omitted here. Use the map or search)") } else { format!("…（ほかに {rest} 項目。面積図か検索で探してください）") };
            if let Some(mut it) = tree.insert(parent, &note, pos) {
                it.set_label_fgcolor(rgb(color_subtext()));
                it.set_label_bgcolor(rgb(color_main()));
            }
        }
        dirs
    }

    /// 検索で絞った木を、全て開いて並べる（絞った木は小さいので、まとめて入れる。上限は MAX_ITEMS）。
    fn fill_filtered(&self, top: &TreeItem, root: &archive::Node, packed: bool) {
        let mut tree = self.tree.clone();
        let mut items = self.items.borrow_mut();
        let hit_set: HashSet<Vec<Seg>> = self.hits.borrow().iter().cloned().collect();
        let mut stack: Vec<(TreeItem, Vec<Seg>, &archive::Node, i32)> = vec![(top.clone(), Vec::new(), root, 1)];
        let mut cut = false;
        while let Some((parent, path, node, first)) = stack.pop() {
            for (pos, c) in node.children.iter().enumerate() {
                if items.len() >= MAX_ITEMS {
                    cut = true;
                    break;
                }
                let Some(mut it) = tree.insert(&parent, &Self::arch_label(c, packed), first + pos as i32) else { continue };
                let mut p = path.clone();
                p.push(Seg::Key(c.name.to_string()));
                // 一致した項目を濃く、一致の親（通り道）を薄く出す
                it.set_label_fgcolor(rgb(if hit_set.contains(&p) { color_text() } else { color_subtext() }));
                it.set_label_bgcolor(rgb(color_main()));
                if c.is_dir && !c.children.is_empty() {
                    stack.push((it.clone(), p.clone(), c, 0));
                }
                items.push((it, p));
            }
        }
        if cut {
            let n = top.children();
            let note = if crate::lang::is_en() { format!("… (more than {MAX_ITEMS} items, the rest is omitted)") } else { format!("…（項目が {MAX_ITEMS} を超えたため、残りは省略）") };
            if let Some(mut it) = tree.insert(top, &note, n) {
                it.set_label_fgcolor(rgb(color_subtext()));
            }
        }
        for (it, _) in items.iter_mut() {
            if it.has_children() {
                it.open();
            }
        }
    }

    fn arch_label(c: &archive::Node, packed: bool) -> String {
        let size = if packed { format!("{}  ({})", archive::human_size(c.size), archive::human_size(c.packed)) } else { archive::human_size(c.size) };
        // `/` は木の階層の区切りとして読まれるので、名前の中の `/` は使わない（フォルダは末尾の / を付けない）
        format!("{}    {size}", c.name.replace('/', "\u{2215}"))
    }

    /// 仮の子を消して、遅延の印を外す（中を並べる前に呼ぶ）。
    fn unlazy(&self, it: &TreeItem, p: &Vec<Seg>) {
        if self.lazy.borrow_mut().remove(p) {
            let mut tree = self.tree.clone();
            if let Some(ph) = it.child(0) {
                let _ = tree.remove(&ph);
            }
        }
    }

    /// 一覧の木の道筋 `p` の節。
    fn arch_node<'a>(root: &'a archive::Node, p: &[Seg]) -> Option<&'a archive::Node> {
        let mut cur = root;
        for s in p {
            let Seg::Key(name) = s else { return None };
            cur = cur.children.iter().find(|c| c.is_dir && *c.name == **name)?;
        }
        Some(cur)
    }

    /// フォルダの項目が開かれた時に、まだ並べていなければ中を並べる（木の Opened の知らせから呼ぶ）。
    pub fn expand(&self, it: &TreeItem) {
        let Some(p) = self.path_of(it) else { return };
        if !self.lazy.borrow().contains(&p) {
            return;
        }
        let Some((root, packed)) = self.arch.borrow().as_ref().map(|a| (a.root.clone(), a.packed)) else { return };
        let Some(node) = Self::arch_node(&root, &p) else { return };
        self.unlazy(it, &p);
        self.fill_children(it, &p, node, packed, 0);
        self.tree.clone().redraw();
    }

    /// 一覧の木で、道筋 `path` まで（親を順に）中を並べる。まだ木に無い項目を選ぶ前に呼ぶ。
    fn ensure_path(&self, path: &[Seg]) {
        if self.arch.borrow().is_none() {
            return;
        }
        for k in 1..path.len() {
            let pre = &path[..k];
            let it = self.items.borrow().iter().find(|(_, p)| p.as_slice() == pre).map(|(it, _)| it.clone());
            match it {
                Some(it) => self.expand(&it),
                None => return,
            }
        }
    }

    /// 検索で一致した項目の数。
    pub fn hit_count(&self) -> usize {
        self.hits.borrow().len()
    }

    /// 検索で一致した項目を、次（`forward`）か前へ 1 つ進んで選ぶ（末尾の先は先頭へ戻る）。
    /// いま一致した項目を選んでいればその次から、そうでなければ先頭（前へなら末尾）から。戻り値は (何番目, 全部で)。
    pub fn step_hit(&self, forward: bool) -> Option<(usize, usize)> {
        let hits = self.hits.borrow();
        let n = hits.len();
        if n == 0 {
            return None;
        }
        let at = self.selected_path().and_then(|p| hits.iter().position(|h| *h == p));
        let mut i = match (at, forward) {
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
            (None, true) => 0,
            (None, false) => n - 1,
        };
        // 絞った木は MAX_ITEMS 項目で切るので、木に出ていない一致は飛ばして、出ている次の一致へ進む
        // （以前は出ていない一致に当たると「見つかりません」になり、そこから先へ進めなかった）
        let shown: std::collections::HashMap<Vec<Seg>, TreeItem> = self.items.borrow().iter().map(|(it, p)| (p.clone(), it.clone())).collect();
        let mut found = None;
        for _ in 0..n {
            if let Some(it) = shown.get(&hits[i]) {
                found = Some(it.clone());
                break;
            }
            i = if forward { (i + 1) % n } else { (i + n - 1) % n };
        }
        drop(hits);
        let it = found?;
        let mut tree = self.tree.clone();
        let _ = tree.select_only(&it, false);
        tree.show_item_middle(&it);
        tree.redraw();
        Some((i + 1, n))
    }

    /// 道筋 `path` の項目を選んで見える所へ出す（作り直したあとに、選んでいた所へ戻す）。無ければ false。
    pub fn select_path(&self, path: &[Seg]) -> bool {
        self.ensure_path(path);
        let Some(it) = self.items.borrow().iter().find(|(_, p)| p.as_slice() == path).map(|(it, _)| it.clone()) else { return false };
        let mut tree = self.tree.clone();
        // 閉じたフォルダの中の項目も見えるように、親を開く
        let mut up = it.parent();
        while let Some(mut p) = up {
            if !p.is_open() {
                p.open();
            }
            up = p.parent();
        }
        let _ = tree.select_only(&it, false);
        tree.show_item_middle(&it);
        tree.redraw();
        true
    }

    /// 木の代わりに、1 行の知らせ（SNBT の書き間違いなど）を出す。
    pub fn show_message(&self, msg: &str) {
        let mut tree = self.tree.clone();
        if let Some(top) = tree.root() {
            tree.clear_children(&top);
        }
        self.items.borrow_mut().clear();
        self.hits.borrow_mut().clear();
        self.filtered.set(false);
        *self.arch.borrow_mut() = None;
        self.lazy.borrow_mut().clear();
        if let Some(top) = tree.root() {
            if let Some(mut it) = tree.insert(&top, msg, 0) {
                it.set_label_fgcolor(rgb(color_error()));
                it.set_label_bgcolor(rgb(color_main()));
            }
        }
        tree.redraw();
    }
}
