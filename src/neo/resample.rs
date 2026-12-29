// 画像を表示の大きさへ伸ばす・縮める計算（GUI なし）。画像の Preview に使う。
// 縮める時は面積の平均。伸ばす時は、ドット絵なら面積の平均（1 画素が同じ大きさの四角のまま、くっきり広がる。倍率が
// 整数でなくても画素の幅がふぞろいにならない）、写真などはなめらかな補間（Catmull-Rom）。

/// ドット絵とみなす、長い辺の画素数の上限（これより小さければ色の数を見ない。アイコン・テクスチャ）。
const TINY_SIDE: usize = 64;

/// 伸ばす時にくっきり見せる画像（ドット絵・アイコン・色の少ない図）か。写真は色の数が多いので外れる。
pub fn is_pixel_art(rgba: &[u8], w: usize, h: usize) -> bool {
    if w.max(h) <= TINY_SIDE {
        return true;
    }
    let limit = (w * h / 8).clamp(1024, 4096);
    let mut seen = std::collections::HashSet::with_capacity(limit + 1);
    let mut last = None;
    for p in rgba.chunks_exact(4).take(w * h) {
        // 透明な画素は、隠れている色が違っても同じ物とみなす
        let c = if p[3] == 0 { [0; 4] } else { [p[0], p[1], p[2], p[3]] };
        if last == Some(c) {
            continue;
        }
        last = Some(c);
        if seen.insert(c) && seen.len() > limit {
            return false;
        }
    }
    true
}

/// `w`×`h` の画像を、縦横比を保って `(max_w, max_h)` いっぱいに収めた大きさ（小さい画像は伸ばす）。
pub fn fit(w: usize, h: usize, max_w: usize, max_h: usize) -> (usize, usize) {
    if w == 0 || h == 0 || max_w == 0 || max_h == 0 {
        return (0, 0);
    }
    let s = (max_w as f64 / w as f64).min(max_h as f64 / h as f64);
    let side = |v: usize, max: usize| ((v as f64 * s).round() as usize).clamp(1, max);
    (side(w, max_w), side(h, max_h))
}

/// 出力の 1 画素が、元の何番目の画素からの、どれだけの重みでできるか。
struct Weights {
    start: usize,
    w: Vec<f32>,
}

/// 面積の平均: 出力の画素が覆う元の範囲と、各画素の重なりの長さを重みにする。
fn area(src: usize, dst: usize) -> Vec<Weights> {
    let step = src as f64 / dst as f64;
    (0..dst)
        .map(|i| {
            let (a, b) = (i as f64 * step, ((i + 1) as f64 * step).min(src as f64));
            let start = (a as usize).min(src - 1);
            let end = (b.ceil() as usize).clamp(start + 1, src);
            let w = (start..end).map(|k| (b.min((k + 1) as f64) - a.max(k as f64)).max(0.0) as f32).collect();
            normalized(start, w)
        })
        .collect()
}

/// なめらかに伸ばす（Catmull-Rom。前後 2 画素ずつを見る）。端の外は端の画素とみなす。
fn cubic(src: usize, dst: usize) -> Vec<Weights> {
    let kernel = |x: f64| {
        let x = x.abs();
        if x < 1.0 {
            1.5 * x * x * x - 2.5 * x * x + 1.0
        } else if x < 2.0 {
            -0.5 * x * x * x + 2.5 * x * x - 4.0 * x + 2.0
        } else {
            0.0
        }
    };
    let step = src as f64 / dst as f64;
    (0..dst)
        .map(|i| {
            let c = (i as f64 + 0.5) * step - 0.5;
            let first = c.floor() as i64 - 1;
            let at = |k: i64| k.clamp(0, src as i64 - 1) as usize;
            let start = at(first);
            let mut w = vec![0.0f32; at(first + 3) - start + 1];
            for k in first..first + 4 {
                w[at(k) - start] += kernel(c - k as f64) as f32;
            }
            normalized(start, w)
        })
        .collect()
}

fn normalized(start: usize, mut w: Vec<f32>) -> Weights {
    let sum: f32 = w.iter().sum();
    if sum > 0.0 {
        w.iter_mut().for_each(|v| *v /= sum);
    } else {
        w[0] = 1.0;
    }
    Weights { start, w }
}

/// RGBA の画像を `nw`×`nh` にして、`bg` の上に重ねた RGB を返す。`sharp` は伸ばす時にくっきりさせる（`is_pixel_art`）。
/// 大きさと長さが合わなければ空を返す。
pub fn render(rgba: &[u8], w: usize, h: usize, nw: usize, nh: usize, sharp: bool, bg: (u8, u8, u8)) -> Vec<u8> {
    if w == 0 || h == 0 || nw == 0 || nh == 0 || rgba.len() < w * h * 4 {
        return Vec::new();
    }
    let pick = |src: usize, dst: usize| if sharp || dst <= src { area(src, dst) } else { cubic(src, dst) };
    let (xs, ys) = (pick(w, nw), pick(h, nh));
    // 横に伸び縮みさせた行（透明度を掛けた色）。縦の計算で使い終わった行は捨てる
    let row = |y: usize| -> Vec<[f32; 4]> {
        let line = &rgba[y * w * 4..(y + 1) * w * 4];
        xs.iter()
            .map(|t| {
                let mut acc = [0.0f32; 4];
                for (k, &f) in t.w.iter().enumerate() {
                    let p = &line[(t.start + k) * 4..(t.start + k) * 4 + 4];
                    let a = f * p[3] as f32 / 255.0;
                    acc[0] += p[0] as f32 * a;
                    acc[1] += p[1] as f32 * a;
                    acc[2] += p[2] as f32 * a;
                    acc[3] += a;
                }
                acc
            })
            .collect()
    };
    let bg = [bg.0 as f32, bg.1 as f32, bg.2 as f32];
    let mut rows: std::collections::VecDeque<(usize, Vec<[f32; 4]>)> = Default::default();
    let mut out = Vec::with_capacity(nw * nh * 3);
    let mut acc = vec![[0.0f32; 4]; nw];
    for t in &ys {
        while rows.front().is_some_and(|(y, _)| *y < t.start) {
            rows.pop_front();
        }
        acc.fill([0.0; 4]);
        for (k, &f) in t.w.iter().enumerate() {
            let y = t.start + k;
            if rows.back().is_none_or(|(last, _)| *last < y) {
                rows.push_back((y, row(y)));
            }
            let Some((_, r)) = rows.iter().find(|(i, _)| *i == y) else { continue };
            for (a, p) in acc.iter_mut().zip(r) {
                for c in 0..4 {
                    a[c] += p[c] * f;
                }
            }
        }
        for a in &acc {
            let rest = 1.0 - a[3].clamp(0.0, 1.0);
            for c in 0..3 {
                out.push((a[c] + bg[c] * rest).round().clamp(0.0, 255.0) as u8);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLACK: [u8; 4] = [0, 0, 0, 255];
    const WHITE: [u8; 4] = [255, 255, 255, 255];

    #[test]
    fn fit_fills_the_view_in_both_directions() {
        assert_eq!(fit(16, 16, 800, 600), (600, 600));
        assert_eq!(fit(4000, 1000, 800, 600), (800, 200));
        assert_eq!(fit(1, 1000, 800, 10), (1, 10));
        assert_eq!(fit(0, 5, 800, 600), (0, 0));
    }

    #[test]
    fn pixel_art_grows_into_solid_squares() {
        let src: Vec<u8> = [BLACK, WHITE, WHITE, BLACK].concat();
        let out = render(&src, 2, 2, 8, 8, true, (9, 9, 9));
        for y in 0..8 {
            for x in 0..8 {
                let want = if (x < 4) == (y < 4) { 0 } else { 255 };
                assert_eq!(out[(y * 8 + x) * 3], want, "{x},{y}");
            }
        }
    }

    #[test]
    fn uneven_scales_keep_every_pixel_the_same_width() {
        // 3 画素を 8 画素へ: どの画素も合わせて 8/3 画素ぶんの明るさになる（幅がふぞろいにならない）
        for i in 0..3 {
            let mut src = vec![BLACK; 3];
            src[i] = WHITE;
            let out = render(&src.concat(), 3, 1, 8, 1, true, (0, 0, 0));
            let sum: f32 = out.chunks(3).map(|p| p[0] as f32 / 255.0).sum();
            assert!((sum - 8.0 / 3.0).abs() < 0.02, "{i}: {sum}");
        }
    }

    #[test]
    fn photos_are_blended_and_flat_areas_stay_flat() {
        let src: Vec<u8> = [BLACK, WHITE].concat();
        let out = render(&src, 2, 1, 8, 1, false, (0, 0, 0));
        let v: Vec<u8> = out.chunks(3).map(|p| p[0]).collect();
        assert!(v.windows(2).all(|p| p[0] <= p[1]) && v.iter().any(|&x| x > 30 && x < 220), "{v:?}");
        let flat = render(&[10, 20, 30, 255].repeat(9), 3, 3, 7, 5, false, (0, 0, 0));
        assert!(flat.chunks(3).all(|p| p == [10, 20, 30]));
    }

    #[test]
    fn shrinking_averages_and_transparency_shows_the_background() {
        let src: Vec<u8> = [BLACK, WHITE, BLACK, WHITE].concat();
        assert_eq!(render(&src, 4, 1, 2, 1, false, (0, 0, 0)), [128; 6]);
        // 透明な画素に隠れた色は、にじみ出ない
        let src: Vec<u8> = [[255, 0, 0, 0], [0, 0, 255, 255]].concat();
        assert_eq!(render(&src, 2, 1, 2, 1, true, (1, 2, 3)), [1, 2, 3, 0, 0, 255]);
        assert_eq!(render(&src, 2, 1, 1, 1, true, (0, 0, 0)), [0, 0, 128]);
    }

    #[test]
    fn small_or_few_coloured_images_are_pixel_art_but_photos_are_not() {
        let noise = |n: usize| -> Vec<u8> { (0..n as u32).flat_map(|i| { let v = i.wrapping_mul(2654435761); [v as u8, (v >> 8) as u8, (v >> 16) as u8, 255] }).collect() };
        assert!(is_pixel_art(&noise(16 * 16), 16, 16));
        assert!(!is_pixel_art(&noise(200 * 200), 200, 200));
        assert!(is_pixel_art(&[1, 2, 3, 255].repeat(200 * 200), 200, 200));
    }

    #[test]
    fn wrong_sizes_give_nothing() {
        assert!(render(&[0; 4], 2, 2, 4, 4, true, (0, 0, 0)).is_empty());
        assert!(render(&[], 0, 0, 4, 4, true, (0, 0, 0)).is_empty());
    }
}
