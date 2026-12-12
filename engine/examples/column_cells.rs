//! Prints how the tile layout cuts a column of height H into n windows (gap 0): `H n h1 h2 ... hn`, for H 1..=120 and
//! n 1..=min(H, 8) (a zero-high window is not cut). `julia/run` holds these to the optimum of the whole-pixel split.
use finedesktop_engine::layout_engine::{arrange, Layout, Params, Rect};

fn main() {
    for h in 1..=120 {
        for n in 1..=(h as usize).min(8) {
            let p = Params { nmaster: n, mfact: 0.55, gap: 0, bar_h: 0 };
            let plan = arrange(Layout::Tile, Rect { x: 0, y: 0, w: 100, h }, n, 0, &p);
            let hs: Vec<String> = plan.slots.iter().map(|s| s.unwrap().rect.h.to_string()).collect();
            println!("{h} {n} {}", hs.join(" "));
        }
    }
}
