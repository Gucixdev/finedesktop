//! Layouts as text files: `<config dir>/layouts/NAME.layout`, written as formulas, picked up while the desktop runs.
//!
//! A file is a list of lines `NAME = EXPRESSION` (`#` starts a comment). The desktop gives the file the area, the number of
//! windows and the layout settings; the file answers, for every window `i`, with the rectangle `x y w h`:
//!
//! ```text
//! cols = ceil(sqrt(n))                 # once, before the windows
//! rows = ceil(n / cols)
//! x = ax + cut(aw, cols, mod(i, cols))                       # per window (x y w h visible float inset are per window)
//! w = cut(aw, cols, mod(i, cols) + 1) - cut(aw, cols, mod(i, cols))
//! ...
//! ```
//!
//! * Known to every line: `ax ay aw ah` (the free area), `n` (windows that take a tile), `f` (the focused one, 0 based),
//!   `nmaster mfact gap bar_h` (the workspace settings, `ctl mfact`, `ctl nmaster`), `pi`. Per window also `i` (0 based).
//! * `x y w h` are required. `visible` (default 1) says whether the window is shown, `float` (default 0) leaves it alone,
//!   `inset` (default `gap`) is the margin taken off every side.
//! * `NAME = e` is computed once; `each NAME = e` for every window, in order; `x y w h visible float inset` always per window.
//! * `state NAME = e` is a variable that lives through the windows, `next NAME = e` sets it after each window (all `next`
//!   lines see the values from before). That is how a spiral says "what is left".
//! * `bar.x bar.y bar.w bar.h` (all four, once) draw a tab bar there, `bar.kind = 1` makes it rows instead of one row of tabs.
//! * Operators `+ - * / %`, comparisons, `&& || !` (true is 1, false 0), functions `min max abs floor ceil round sqrt pow
//!   clamp if(c, a, b) cut(total, count, k) mod sin cos`. `cut` is the exact edge `k` of `count` equal parts, rounded, so
//!   cells never differ by more than a pixel.
//!
//! A file with an error is rejected with the line number and the layout that ran before stays; fixing the file brings it in
//! within a second. A formula that gives no number for some window makes that one call fall back to `tile`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::SystemTime;

use crate::components::engine::layout_engine::{Bar, BarKind, Params, Plan, Rect, Slot};

const MAX_BYTES: u64 = 16 * 1024;
const MAX_LINES: usize = 300;
const MAX_DEPTH: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    And,
    Or,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Func {
    Min,
    Max,
    Abs,
    Floor,
    Ceil,
    Round,
    Sqrt,
    Pow,
    Clamp,
    If,
    Cut,
    Mod,
    Sin,
    Cos,
}

impl Func {
    /// The function and how many arguments it takes (`None` = two or more).
    fn by_name(s: &str) -> Option<(Func, Option<usize>)> {
        Some(match s {
            "min" => (Func::Min, None),
            "max" => (Func::Max, None),
            "abs" => (Func::Abs, Some(1)),
            "floor" => (Func::Floor, Some(1)),
            "ceil" => (Func::Ceil, Some(1)),
            "round" => (Func::Round, Some(1)),
            "sqrt" => (Func::Sqrt, Some(1)),
            "pow" => (Func::Pow, Some(2)),
            "clamp" => (Func::Clamp, Some(3)),
            "if" => (Func::If, Some(3)),
            "cut" => (Func::Cut, Some(3)),
            "mod" => (Func::Mod, Some(2)),
            "sin" => (Func::Sin, Some(1)),
            "cos" => (Func::Cos, Some(1)),
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
enum Expr {
    Num(f64),
    Var(usize),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Bin(Op, Box<Expr>, Box<Expr>),
    Call(Func, Vec<Expr>),
}

fn floor_mod(a: f64, b: f64) -> f64 {
    a - b * (a / b).floor()
}

impl Expr {
    fn eval(&self, v: &[f64]) -> f64 {
        match self {
            Expr::Num(x) => *x,
            Expr::Var(i) => v[*i],
            Expr::Neg(e) => -e.eval(v),
            Expr::Not(e) => (e.eval(v) == 0.0) as i32 as f64,
            Expr::Bin(op, a, b) => {
                let (a, b) = (a.eval(v), b.eval(v));
                let t = |c: bool| c as i32 as f64;
                match op {
                    Op::Add => a + b,
                    Op::Sub => a - b,
                    Op::Mul => a * b,
                    Op::Div => a / b,
                    Op::Mod => floor_mod(a, b),
                    Op::Lt => t(a < b),
                    Op::Le => t(a <= b),
                    Op::Gt => t(a > b),
                    Op::Ge => t(a >= b),
                    Op::Eq => t(a == b),
                    Op::Ne => t(a != b),
                    Op::And => t(a != 0.0 && b != 0.0),
                    Op::Or => t(a != 0.0 || b != 0.0),
                }
            }
            Expr::Call(f, args) => {
                let a: Vec<f64> = args.iter().map(|e| e.eval(v)).collect();
                match f {
                    Func::Min => a.iter().copied().fold(f64::INFINITY, f64::min),
                    Func::Max => a.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                    Func::Abs => a[0].abs(),
                    Func::Floor => a[0].floor(),
                    Func::Ceil => a[0].ceil(),
                    Func::Round => a[0].round(),
                    Func::Sqrt => a[0].sqrt(),
                    Func::Pow => a[0].powf(a[1]),
                    Func::Clamp => a[0].max(a[1]).min(a[2].max(a[1])),
                    Func::If => {
                        if a[0] != 0.0 {
                            a[1]
                        } else {
                            a[2]
                        }
                    }
                    // the same edge as the built-in layouts: total * k / count, to the nearest pixel
                    Func::Cut => (2.0 * a[0] * a[2] + a[1]).div_euclid(2.0 * a[1]),
                    Func::Mod => floor_mod(a[0], a[1]),
                    Func::Sin => a[0].sin(),
                    Func::Cos => a[0].cos(),
                }
            }
        }
    }
}

// ---- reading a line -------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Id(String),
    Sym(&'static str),
}

fn tokens(s: &str) -> Result<Vec<Tok>, String> {
    let c: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch.is_ascii_digit() || (ch == '.' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let st = i;
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.') {
                i += 1;
            }
            let t: String = c[st..i].iter().collect();
            out.push(Tok::Num(t.parse().map_err(|_| format!("bad number {t:?}"))?));
        } else if ch.is_ascii_alphabetic() || ch == '_' {
            let st = i;
            while i < c.len() && (c[i].is_ascii_alphanumeric() || c[i] == '_' || c[i] == '.') {
                i += 1;
            }
            out.push(Tok::Id(c[st..i].iter().collect()));
        } else {
            let two: String = c[i..(i + 2).min(c.len())].iter().collect();
            let sym = match two.as_str() {
                "<=" => Some("<="),
                ">=" => Some(">="),
                "==" => Some("=="),
                "!=" => Some("!="),
                "&&" => Some("&&"),
                "||" => Some("||"),
                _ => None,
            };
            if let Some(s) = sym {
                out.push(Tok::Sym(s));
                i += 2;
                continue;
            }
            let one = match ch {
                '+' => "+",
                '-' => "-",
                '*' => "*",
                '/' => "/",
                '%' => "%",
                '(' => "(",
                ')' => ")",
                ',' => ",",
                '<' => "<",
                '>' => ">",
                '!' => "!",
                other => return Err(format!("unexpected {other:?}")),
            };
            out.push(Tok::Sym(one));
            i += 1;
        }
    }
    Ok(out)
}

/// Where a name may be used.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// Known before the windows (area, settings, lines computed once).
    Once,
    /// Known only for one window.
    Window,
    /// Lives through the windows: usable per window; the first value is computed once.
    State,
}

struct Names {
    list: Vec<(String, Kind)>,
}

impl Names {
    fn find(&self, s: &str) -> Option<(usize, Kind)> {
        self.list.iter().position(|(n, _)| n == s).map(|i| (i, self.list[i].1))
    }
}

struct Parser<'a> {
    t: Vec<Tok>,
    pos: usize,
    names: &'a Names,
    /// Window variables are refused in a line that is computed once.
    once: bool,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.pos)
    }
    fn eat(&mut self, s: &'static str) -> bool {
        let hit = self.peek() == Some(&Tok::Sym(s));
        self.pos += hit as usize;
        hit
    }
    fn binary(&mut self, depth: usize, level: usize) -> Result<Expr, String> {
        const LEVELS: [&[(&str, Op)]; 5] = [
            &[("||", Op::Or)],
            &[("&&", Op::And)],
            &[("==", Op::Eq), ("!=", Op::Ne)],
            &[("<=", Op::Le), (">=", Op::Ge), ("<", Op::Lt), (">", Op::Gt)],
            &[("+", Op::Add), ("-", Op::Sub)],
        ];
        if level == LEVELS.len() {
            return self.term(depth);
        }
        let mut lhs = self.binary(depth, level + 1)?;
        loop {
            let op = match self.peek() {
                Some(Tok::Sym(s)) => LEVELS[level].iter().find(|(n, _)| n == s).map(|(_, o)| *o),
                _ => None,
            };
            let Some(op) = op else { return Ok(lhs) };
            self.pos += 1;
            let rhs = self.binary(depth, level + 1)?;
            lhs = Expr::Bin(op, Box::new(lhs), Box::new(rhs));
        }
    }
    fn term(&mut self, depth: usize) -> Result<Expr, String> {
        let mut lhs = self.unary(depth)?;
        loop {
            let op = match self.peek() {
                Some(Tok::Sym("*")) => Op::Mul,
                Some(Tok::Sym("/")) => Op::Div,
                Some(Tok::Sym("%")) => Op::Mod,
                _ => return Ok(lhs),
            };
            self.pos += 1;
            let rhs = self.unary(depth)?;
            lhs = Expr::Bin(op, Box::new(lhs), Box::new(rhs));
        }
    }
    fn unary(&mut self, depth: usize) -> Result<Expr, String> {
        if depth > MAX_DEPTH {
            return Err("expression nested too deeply".into());
        }
        match self.peek() {
            Some(Tok::Sym("-")) => {
                self.pos += 1;
                Ok(Expr::Neg(Box::new(self.unary(depth + 1)?)))
            }
            Some(Tok::Sym("!")) => {
                self.pos += 1;
                Ok(Expr::Not(Box::new(self.unary(depth + 1)?)))
            }
            _ => self.primary(depth),
        }
    }
    fn primary(&mut self, depth: usize) -> Result<Expr, String> {
        let Some(t) = self.peek().cloned() else { return Err("the expression ends too soon".into()) };
        self.pos += 1;
        match t {
            Tok::Num(x) => Ok(Expr::Num(x)),
            Tok::Sym("(") => {
                let e = self.binary(depth + 1, 0)?;
                if !self.eat(")") {
                    return Err("missing )".into());
                }
                Ok(e)
            }
            Tok::Id(name) if self.peek() == Some(&Tok::Sym("(")) => {
                self.pos += 1;
                let (f, arity) = Func::by_name(&name).ok_or_else(|| format!("unknown function {name:?}"))?;
                let mut args = Vec::new();
                if !self.eat(")") {
                    loop {
                        args.push(self.binary(depth + 1, 0)?);
                        if self.eat(")") {
                            break;
                        }
                        if !self.eat(",") {
                            return Err(format!("{name}( wants , or )"));
                        }
                    }
                }
                match arity {
                    Some(k) if args.len() != k => Err(format!("{name} takes {k} argument(s), not {}", args.len())),
                    None if args.len() < 2 => Err(format!("{name} takes two or more arguments")),
                    _ => Ok(Expr::Call(f, args)),
                }
            }
            Tok::Id(name) => {
                let (i, kind) = self.names.find(&name).ok_or_else(|| format!("{name:?} is not known here (define it on an earlier line)"))?;
                if self.once && kind == Kind::Window {
                    return Err(format!("{name:?} exists only per window, not in a line that is computed once"));
                }
                Ok(Expr::Var(i))
            }
            Tok::Sym(s) => Err(format!("unexpected {s:?}")),
        }
    }
}

// ---- the program ----------------------------------------------------------------------------------------------------

/// The variables every file starts with, in this order (the indexes are used below).
const START: [(&str, Kind); 28] = [
    ("ax", Kind::Once),
    ("ay", Kind::Once),
    ("aw", Kind::Once),
    ("ah", Kind::Once),
    ("n", Kind::Once),
    ("f", Kind::Once),
    ("nmaster", Kind::Once),
    ("mfact", Kind::Once),
    ("gap", Kind::Once),
    ("bar_h", Kind::Once),
    ("pi", Kind::Once),
    ("i", Kind::Window),
    // the classic names of the same things
    ("screen.x", Kind::Once),
    ("screen.y", Kind::Once),
    ("screen.w", Kind::Once),
    ("screen.h", Kind::Once),
    ("leaves", Kind::Once),
    ("focus", Kind::Once),
    ("monitor", Kind::Once),
    ("workspace", Kind::Once),
    ("leaf", Kind::Window),
    // where a branch is while a tree is built
    ("branch.depth", Kind::Window),
    ("branch.leaves", Kind::Window),
    ("branch.x", Kind::Window),
    ("branch.y", Kind::Window),
    ("branch.w", Kind::Window),
    ("branch.h", Kind::Window),
    ("branch.index", Kind::Window),
];
const I: usize = 11;
const LEAF: usize = 20;
const BRANCH: usize = 21; // depth, leaves, x, y, w, h, index
/// Per-window results; they follow `START` in the table.
const OUT: [&str; 7] = ["x", "y", "w", "h", "visible", "float", "inset"];
const BAR: [&str; 5] = ["bar.x", "bar.y", "bar.w", "bar.h", "bar.kind"];
/// What a branch decides: `dir` 0 puts its two children side by side, 1 one above the other; `ratio` is the share of the
/// first child (default `mfact`); `first` how many leaves the first child holds (default 1).
const BOUT: [&str; 4] = ["branch.dir", "branch.ratio", "branch.first", "branch.kind"];
/// `branch.kind`: 0 splits in two (`dir ratio first`); the others lay all the leaves of the branch out at once, a primitive each:
/// 1 rows (one above the other), 2 columns, 3 grid, 4 tabs (all in one place, only the focused one visible), 5 float (left alone).
const KIND_SPLIT: i64 = 0;
/// A leaf described by the cell it takes in a grid: `leaf.x leaf.y` (column, row, from 0), `leaf.w leaf.h` (how many cells,
/// default 1) in a grid of `grid.cols` x `grid.rows` (computed once). Instead of `x y w h`.
const CELL: [&str; 4] = ["leaf.x", "leaf.y", "leaf.w", "leaf.h"];
const GRID: [&str; 2] = ["grid.cols", "grid.rows"];
/// The most windows a tree layout places.
const MAX_LEAVES: usize = 512;

#[derive(Clone, Debug)]
pub struct Program {
    names: Vec<String>,
    once: Vec<(usize, Expr)>,
    each: Vec<(usize, Expr)>,
    next: Vec<(usize, Expr)>,
    /// lines run for every branch of a tree
    branches: Vec<(usize, Expr)>,
    out: [usize; 7],
    bar: [usize; 5],
    bout: [usize; 4],
    cell: [usize; 4],
    grid: [usize; 2],
    cells: bool,
    has_bar: bool,
    tree: bool,
}

impl Program {
    pub fn parse(src: &str) -> Result<Program, String> {
        if src.lines().count() > MAX_LINES {
            return Err(format!("more than {MAX_LINES} lines"));
        }
        let mut names = Names { list: START.iter().map(|(n, k)| (n.to_string(), *k)).collect() };
        for n in OUT {
            names.list.push((n.to_string(), Kind::Window));
        }
        for n in BAR {
            names.list.push((n.to_string(), Kind::Once));
        }
        for n in BOUT {
            names.list.push((n.to_string(), Kind::Window));
        }
        for n in CELL {
            names.list.push((n.to_string(), Kind::Window));
        }
        for n in GRID {
            names.list.push((n.to_string(), Kind::Once));
        }
        let out: [usize; 7] = std::array::from_fn(|k| START.len() + k);
        let bar: [usize; 5] = std::array::from_fn(|k| START.len() + OUT.len() + k);
        let bout: [usize; 4] = std::array::from_fn(|k| START.len() + OUT.len() + BAR.len() + k);
        let cell: [usize; 4] = std::array::from_fn(|k| START.len() + OUT.len() + BAR.len() + BOUT.len() + k);
        let grid: [usize; 2] = std::array::from_fn(|k| START.len() + OUT.len() + BAR.len() + BOUT.len() + CELL.len() + k);
        let (mut once, mut each, mut next, mut branches) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut defined: HashSet<usize> = HashSet::new();
        for (ln, raw) in src.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let at = |e: String| format!("line {}: {e}", ln + 1);
            let (lhs, rhs) = line.split_once('=').ok_or_else(|| at("expected NAME = expression".into()))?;
            if rhs.starts_with('=') {
                return Err(at("expected NAME = expression".into()));
            }
            let mut words = lhs.split_whitespace();
            let (w1, w2) = (words.next(), words.next());
            if words.next().is_some() {
                return Err(at("expected NAME = expression".into()));
            }
            let (word, name) = match (w1, w2) {
                (Some(a @ ("each" | "state" | "next" | "branch")), Some(b)) => (a, b),
                (Some(a), None) => ("", a),
                _ => return Err(at("expected NAME = expression".into())),
            };
            let valid = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
            if !valid {
                return Err(at(format!("{name:?} is not a name")));
            }
            let is_out = OUT.contains(&name);
            let is_bar = BAR.contains(&name);
            let is_bout = BOUT.contains(&name);
            let is_cell = CELL.contains(&name);
            let is_grid = GRID.contains(&name);
            if START.iter().any(|(n, _)| *n == name) {
                return Err(at(format!("{name:?} is given by the desktop and cannot be set")));
            }
            let per_window = word == "each" || word == "branch" || (word.is_empty() && (is_out || is_bout || is_cell));
            let result = is_out || is_bar || is_bout || is_cell || is_grid;
            if (word == "state" || word == "next" || word == "branch") && result {
                return Err(at(format!("{name:?} is a result, not a state variable")));
            }
            if (is_bar || is_bout || is_grid) && word == "each" {
                return Err(at(format!("{name:?} is not an `each` line")));
            }
            let toks = tokens(rhs).map_err(&at)?;
            let kind = match word {
                "state" => Kind::State,
                _ if per_window => Kind::Window,
                _ => Kind::Once,
            };
            let expr = {
                let mut p = Parser { t: toks, pos: 0, names: &names, once: !per_window && word != "next" };
                let e = p.binary(0, 0).map_err(&at)?;
                if p.pos != p.t.len() {
                    return Err(at(format!("unexpected {:?} after the expression", p.t[p.pos])));
                }
                e
            };
            let idx = match names.find(name) {
                Some((i, k)) => {
                    if word == "next" {
                        if k != Kind::State {
                            return Err(at(format!("next {name}: {name:?} is not a `state` variable")));
                        }
                    } else if !result || defined.contains(&i) {
                        return Err(at(format!("{name:?} is defined twice")));
                    }
                    i
                }
                None => {
                    if word == "next" {
                        return Err(at(format!("next {name}: no `state {name}` before it")));
                    }
                    names.list.push((name.to_string(), kind));
                    names.list.len() - 1
                }
            };
            match word {
                "next" => next.push((idx, expr)),
                _ if per_window => {
                    defined.insert(idx);
                    if word == "branch" || is_bout {
                        branches.push((idx, expr))
                    } else {
                        each.push((idx, expr))
                    }
                }
                _ => {
                    defined.insert(idx);
                    once.push((idx, expr))
                }
            }
        }
        let tree = bout.iter().any(|i| defined.contains(i)) || !branches.is_empty();
        let cells = cell.iter().any(|i| defined.contains(i));
        if cells {
            if tree {
                return Err("leaf.x/leaf.y and branches cannot be mixed in one file".into());
            }
            for (k, what) in [(0, "leaf.x"), (1, "leaf.y")] {
                if !defined.contains(&cell[k]) {
                    return Err(format!("no line defines {what}"));
                }
            }
            for (i, what) in [(grid[0], "grid.cols"), (grid[1], "grid.rows")] {
                if !defined.contains(&i) {
                    return Err(format!("no line defines {what}"));
                }
            }
            if let Some(k) = (0..4).find(|k| defined.contains(&out[*k])) {
                return Err(format!("{} is not used with leaf.x/leaf.y: the cell gives the rectangle", OUT[k]));
            }
        } else if grid.iter().any(|i| defined.contains(i)) {
            return Err("grid.cols/grid.rows are for layouts that give leaf.x and leaf.y".into());
        }
        for k in 0..4 {
            if cells {
                break;
            }
            if tree && defined.contains(&out[k]) {
                return Err(format!("{} is not used by a layout with branches: the branches place the leaves", OUT[k]));
            }
            if !tree && !defined.contains(&out[k]) {
                return Err(format!("no line defines {}", OUT[k]));
            }
        }
        let bar_parts = (0..4).filter(|k| defined.contains(&bar[*k])).count();
        if bar_parts != 0 && bar_parts != 4 {
            return Err("bar.x bar.y bar.w bar.h must all be given, or none".into());
        }
        Ok(Program { names: names.list.into_iter().map(|(n, _)| n).collect(), once, each, next, branches, out, bar, bout, cell, grid, cells, has_bar: bar_parts == 4, tree })
    }

    /// The plan for `n` windows (`focused` is the one the layout shows as active). `Err` names the window and the variable.
    pub fn arrange(&self, area: Rect, n: usize, focused: usize, p: &Params, monitor: usize, workspace: usize) -> Result<Plan, String> {
        if n == 0 {
            return Ok(Plan { slots: Vec::new(), bar: None });
        }
        let mut v = vec![0.0f64; self.names.len()];
        for (k, x) in [area.x, area.y, area.w, area.h].into_iter().enumerate() {
            v[k] = x as f64;
            v[12 + k] = x as f64;
        }
        v[4] = n as f64;
        v[16] = n as f64;
        v[5] = focused as f64;
        v[17] = focused as f64;
        v[6] = p.nmaster as f64;
        v[7] = p.mfact as f64;
        v[8] = p.gap as f64;
        v[9] = p.bar_h as f64;
        v[10] = std::f64::consts::PI;
        v[18] = monitor as f64;
        v[19] = workspace as f64;
        for (i, e) in &self.once {
            v[*i] = finite(e.eval(&v), &self.names[*i])?;
        }
        let bar = self.has_bar.then(|| {
            let g = |k: usize| v[self.bar[k]].round().clamp(-1e6, 1e6) as i32;
            Bar { rect: Rect { x: g(0), y: g(1), w: g(2).max(1), h: g(3).max(1) }, kind: if v[self.bar[4]] == 1.0 { BarKind::Rows } else { BarKind::Tabs } }
        });
        let mut slots: Vec<Option<Slot>> = vec![None; n];
        if self.tree {
            if n > MAX_LEAVES {
                return Err(format!("a layout with branches places at most {MAX_LEAVES} windows"));
            }
            if n > 0 {
                self.branch(&mut v, 0, n, [area.x, area.y, area.w.max(1), area.h.max(1)], 0, &mut slots)?;
            }
            return Ok(Plan { slots, bar });
        }
        for i in 0..n {
            v[I] = i as f64;
            v[LEAF] = i as f64;
            v[self.out[4]] = 1.0;
            v[self.out[5]] = 0.0;
            v[self.out[6]] = p.gap as f64;
            v[self.cell[2]] = 1.0;
            v[self.cell[3]] = 1.0;
            for (k, e) in &self.each {
                v[*k] = e.eval(&v);
            }
            // all `next` lines see the values from before them
            let new: Vec<(usize, f64)> = self.next.iter().map(|(k, e)| (*k, e.eval(&v))).collect();
            let g = |k: usize, what: &str| -> Result<i32, String> {
                finite(v[self.out[k]], &format!("{what} of window {i}")).map(|x| x.round().clamp(-1e6, 1e6) as i32)
            };
            let r = if self.cells {
                let c = |k: usize, what: &str| finite(v[self.cell[k]], &format!("{what} of window {i}")).map(|x| x.round().clamp(-1e6, 1e6) as i64);
                let (cols, rows) = (g_grid(&v, self.grid[0], "grid.cols")?, g_grid(&v, self.grid[1], "grid.rows")?);
                let (cx, cy) = (c(0, "leaf.x")?.clamp(0, cols - 1), c(1, "leaf.y")?.clamp(0, rows - 1));
                let (sx, sy) = (c(2, "leaf.w")?.clamp(1, cols - cx), c(3, "leaf.h")?.clamp(1, rows - cy));
                let (x0, x1) = (cut_i(area.w, cols, cx), cut_i(area.w, cols, cx + sx));
                let (y0, y1) = (cut_i(area.h, rows, cy), cut_i(area.h, rows, cy + sy));
                [area.x + x0, area.y + y0, x1 - x0, y1 - y0]
            } else {
                [g(0, "x")?, g(1, "y")?, g(2, "w")?, g(3, "h")?]
            };
            slots[i] = self.slot(&v, i, r)?;
            for (k, x) in new {
                v[k] = finite(x, &self.names[k])?;
            }
        }
        Ok(Plan { slots, bar })
    }

    /// The slot of a leaf from its cell: the cell narrowed by `inset`, or nothing for `float`.
    fn slot(&self, v: &[f64], i: usize, r: [i32; 4]) -> Result<Option<Slot>, String> {
        let inset = finite(v[self.out[6]], &format!("inset of window {i}"))?.round().clamp(-1e6, 1e6) as i32;
        Ok((v[self.out[5]] == 0.0).then(|| Slot {
            rect: Rect { x: r[0] + inset, y: r[1] + inset, w: (r[2] - 2 * inset).max(1), h: (r[3] - 2 * inset).max(1) },
            visible: v[self.out[4]] != 0.0,
        }))
    }

    /// All the leaves `lo..hi` of a branch in `r` at once, by one primitive (see `BOUT`); each leaf then runs the `each` lines.
    fn primitive(&self, v: &mut Vec<f64>, kind: i64, lo: usize, hi: usize, r: [i32; 4], slots: &mut [Option<Slot>]) -> Result<(), String> {
        let k = (hi - lo) as i64;
        let focused = (v[5] as usize).clamp(lo, hi - 1);
        if kind == 5 {
            return Ok(()); // float: the windows are left where they are
        }
        if !(1..=4).contains(&kind) {
            return Err(format!("branch.kind {kind} is not 0 split, 1 rows, 2 columns, 3 grid, 4 tabs or 5 float"));
        }
        let (cols, rows) = match kind {
            1 => (1, k),
            2 => (k, 1),
            3 => {
                let c = (k as f64).sqrt().ceil() as i64;
                (c, (k + c - 1) / c)
            }
            _ => (1, 1),
        };
        for j in 0..k {
            let i = lo + j as usize;
            // the cell of leaf j: a grid fills row by row and the last row is stretched over the whole width
            // (tabs: every leaf has the whole place)
            let (c, rw) = if kind == 4 { (0, 0) } else { (j % cols, j / cols) };
            let inrow = if kind == 4 { 1 } else if rw == rows - 1 { k - cols * (rows - 1) } else { cols };
            let (x0, x1) = (cut_i(r[2], inrow, c), cut_i(r[2], inrow, c + 1));
            let (y0, y1) = (cut_i(r[3], rows, rw), cut_i(r[3], rows, rw + 1));
            let cell = [r[0] + x0, r[1] + y0, x1 - x0, y1 - y0];
            for (n, x) in cell.iter().enumerate() {
                v[BRANCH + 2 + n] = *x as f64;
            }
            v[BRANCH + 1] = 1.0;
            v[BRANCH + 6] = i as f64;
            v[I] = i as f64;
            v[LEAF] = i as f64;
            v[self.out[4]] = (kind != 4 || i == focused) as i32 as f64;
            v[self.out[5]] = 0.0;
            v[self.out[6]] = v[8];
            for (n, e) in &self.each {
                v[*n] = e.eval(v);
            }
            slots[i] = self.slot(v, i, cell)?;
        }
        Ok(())
    }

    /// One branch of the tree over the leaves `lo..hi`, laid in `r` (x y w h). A branch with one leaf is that leaf.
    fn branch(&self, v: &mut Vec<f64>, lo: usize, hi: usize, r: [i32; 4], depth: usize, slots: &mut [Option<Slot>]) -> Result<(), String> {
        let leaves = hi - lo;
        for (k, x) in [depth, leaves, r[0] as usize, 0, 0, 0, lo].into_iter().enumerate() {
            v[BRANCH + k] = x as f64;
        }
        v[BRANCH + 2] = r[0] as f64;
        v[BRANCH + 3] = r[1] as f64;
        v[BRANCH + 4] = r[2] as f64;
        v[BRANCH + 5] = r[3] as f64;
        if leaves == 1 {
            v[I] = lo as f64;
            v[LEAF] = lo as f64;
            v[self.out[4]] = 1.0;
            v[self.out[5]] = 0.0;
            v[self.out[6]] = v[8];
            for (k, e) in &self.each {
                v[*k] = e.eval(v);
            }
            slots[lo] = self.slot(v, lo, r)?;
            return Ok(());
        }
        v[self.bout[0]] = 0.0;
        v[self.bout[1]] = v[7];
        v[self.bout[2]] = 1.0;
        v[self.bout[3]] = KIND_SPLIT as f64;
        for (k, e) in &self.branches {
            v[*k] = e.eval(v);
        }
        let kind = finite(v[self.bout[3]], "branch.kind")?.round() as i64;
        if kind != KIND_SPLIT {
            return self.primitive(v, kind, lo, hi, r, slots);
        }
        let dir = finite(v[self.bout[0]], "branch.dir")?;
        let ratio = finite(v[self.bout[1]], "branch.ratio")?.clamp(0.05, 0.95);
        let first = (finite(v[self.bout[2]], "branch.first")?.round().clamp(1.0, (leaves - 1) as f64)) as usize;
        let (a, b) = if dir == 0.0 {
            let w1 = ((r[2] as f64 * ratio).round() as i32).clamp(1, (r[2] - 1).max(1));
            ([r[0], r[1], w1, r[3]], [r[0] + w1, r[1], (r[2] - w1).max(1), r[3]])
        } else {
            let h1 = ((r[3] as f64 * ratio).round() as i32).clamp(1, (r[3] - 1).max(1));
            ([r[0], r[1], r[2], h1], [r[0], r[1] + h1, r[2], (r[3] - h1).max(1)])
        };
        self.branch(v, lo, lo + first, a, depth + 1, slots)?;
        self.branch(v, lo + first, hi, b, depth + 1, slots)
    }
}

/// `total * k / count` to the nearest whole number, the same edge as `cut()` and the built-in layouts.
fn cut_i(total: i32, count: i64, k: i64) -> i32 {
    (2 * total as i64 * k + count).div_euclid(2 * count) as i32
}

fn g_grid(v: &[f64], i: usize, what: &str) -> Result<i64, String> {
    Ok(finite(v[i], what)?.round().clamp(1.0, 4096.0) as i64)
}

fn finite(x: f64, what: &str) -> Result<f64, String> {
    if x.is_finite() {
        Ok(x)
    } else {
        Err(format!("{what} is not a number"))
    }
}

// ---- the files ------------------------------------------------------------------------------------------------------

struct Entry {
    stamp: (SystemTime, u64),
    program: Option<Program>,
    error: Option<String>,
}

/// What a scan found, to be told to the user.
#[derive(Default, Debug)]
pub struct Report {
    /// Layouts that are new, changed or gone.
    pub changed: Vec<String>,
    /// `(name, message)` for a file that was refused (the earlier version of it, if any, keeps running).
    pub errors: Vec<(String, String)>,
}

pub struct Layouts {
    dir: Option<PathBuf>,
    files: HashMap<String, Entry>,
}

impl Layouts {
    pub fn new(dir: Option<PathBuf>) -> Layouts {
        Layouts { dir, files: HashMap::new() }
    }

    /// Read the folder again: new and changed files are parsed, removed ones dropped. A stat per file, once a second.
    pub fn scan(&mut self) -> Report {
        let mut rep = Report::default();
        let mut seen = HashSet::new();
        let list = self.dir.as_ref().and_then(|d| std::fs::read_dir(d).ok());
        for ent in list.into_iter().flatten().flatten() {
            let path = ent.path();
            if path.extension().and_then(|e| e.to_str()) != Some("layout") {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|s| s.to_str()).map(str::to_string) else { continue };
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
                continue;
            }
            let Ok(meta) = ent.metadata() else { continue };
            let stamp = (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len());
            seen.insert(name.clone());
            if self.files.get(&name).is_some_and(|e| e.stamp == stamp) {
                continue;
            }
            let loaded = if crate::components::engine::layout_engine::Layout::from_name(&name).is_some() {
                Err(format!("{name} is the name of a built-in layout"))
            } else if meta.len() > MAX_BYTES {
                Err(format!("the file is over {MAX_BYTES} bytes"))
            } else {
                std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|s| Program::parse(&s))
            };
            let old = self.files.remove(&name);
            let entry = match loaded {
                Ok(p) => Entry { stamp, program: Some(p), error: None },
                Err(e) => {
                    rep.errors.push((name.clone(), e.clone()));
                    Entry { stamp, program: old.and_then(|o| o.program), error: Some(e) }
                }
            };
            rep.changed.push(name.clone());
            self.files.insert(name, entry);
        }
        let gone: Vec<String> = self.files.keys().filter(|k| !seen.contains(*k)).cloned().collect();
        for g in gone {
            self.files.remove(&g);
            rep.changed.push(g);
        }
        rep
    }

    /// The layouts that can run, sorted.
    pub fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.files.iter().filter(|(_, e)| e.program.is_some()).map(|(n, _)| n.clone()).collect();
        v.sort();
        v
    }

    pub fn get(&self, name: &str) -> Option<&Program> {
        self.files.get(name).and_then(|e| e.program.as_ref())
    }

    /// The last error of a file (also when an older version of it still runs).
    pub fn error(&self, name: &str) -> Option<&str> {
        self.files.get(name).and_then(|e| e.error.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::engine::layout_engine::{self, Layout};

    const A: Rect = Rect { x: 10, y: 20, w: 1000, h: 600 };

    fn plan(src: &str, n: usize, gap: i32) -> Plan {
        let p = Params { nmaster: 1, mfact: 0.55, gap, bar_h: 22 };
        Program::parse(src).unwrap().arrange(A, n, 0, &p, 0, 0).unwrap()
    }

    /// The grid of the built-in engine, written as a file.
    const GRID_FILE: &str = "
cols = ceil(sqrt(n))
rows = ceil(n / cols)
each r = floor(i / cols)
each c = i - r * cols
each inrow = if(r == rows - 1, n - cols * (rows - 1), cols)
x = ax + cut(aw, inrow, c)
y = ay + cut(ah, rows, r)
w = cut(aw, inrow, c + 1) - cut(aw, inrow, c)
h = cut(ah, rows, r + 1) - cut(ah, rows, r)
";

    #[test]
    fn a_file_can_say_what_the_built_in_grid_says() {
        for gap in [0, 6] {
            for n in 0..=17 {
                let want = layout_engine::arrange(Layout::Grid, A, n, 0, &Params { nmaster: 1, mfact: 0.55, gap, bar_h: 22 });
                assert_eq!(plan(GRID_FILE, n, gap).slots, want.slots, "n={n} gap={gap}");
            }
        }
    }

    #[test]
    fn a_spiral_through_state() {
        // the built-in spiral, as a file: what is left shrinks after every window
        let src = "
state rx = ax
state ry = ay
state rw = aw
state rh = ah
each last = i == n - 1
each k = mod(i, 4)
each f2 = clamp(mfact, 0.1, 0.9)
each cw = floor(rw * f2)
each ch = floor(rh * f2)
x = if(last, rx, if(k == 2, rx + rw - cw, rx))
y = if(last, ry, if(k == 3, ry + rh - ch, ry))
w = if(last, rw, if(k == 0 || k == 2, cw, rw))
h = if(last, rh, if(k == 1 || k == 3, ch, rh))
next rx = if(k == 0, rx + cw, rx)
next ry = if(k == 1, ry + ch, ry)
next rw = if(k == 0 || k == 2, rw - cw, rw)
next rh = if(k == 1 || k == 3, rh - ch, rh)
";
        for n in 0..=9 {
            let p = Params { nmaster: 1, mfact: 0.62, gap: 4, bar_h: 22 };
            let want = layout_engine::arrange(Layout::Spiral, A, n, 0, &p);
            assert_eq!(Program::parse(src).unwrap().arrange(A, n, 0, &p, 0, 0).unwrap().slots, want.slots, "n={n}");
        }
    }

    #[test]
    fn a_leaf_in_a_cell() {
        // the same grid as the built-in one, said as cells: row r, column c of the row
        let src = "
cols = ceil(sqrt(n))
rows = ceil(n / cols)
grid.cols = cols
grid.rows = rows
leaf.x = mod(i, cols)
leaf.y = floor(i / cols)
";
        // full rows give the same as the built-in grid
        for n in [1, 2, 4, 6, 9, 12] {
            let want = layout_engine::arrange(Layout::Grid, A, n, 0, &Params { nmaster: 1, mfact: 0.55, gap: 3, bar_h: 22 });
            assert_eq!(plan(src, n, 3).slots, want.slots, "n={n}");
        }
        // a span: the first leaf takes the whole left column of a 2 x 2 grid
        let span = "grid.cols = 2\ngrid.rows = 2\nleaf.x = if(i == 0, 0, 1)\nleaf.y = if(i == 0, 0, i - 1)\nleaf.h = if(i == 0, 2, 1)\n";
        let p = plan(span, 3, 0);
        assert_eq!(p.slots[0].unwrap().rect, Rect { x: 10, y: 20, w: 500, h: 600 });
        assert_eq!(p.slots[2].unwrap().rect, Rect { x: 510, y: 320, w: 500, h: 300 });
        assert!(Program::parse("leaf.x = 0\nleaf.y = 0\n").unwrap_err().contains("grid.cols"));
        assert!(Program::parse("grid.cols = 1\ngrid.rows = 1\nleaf.x = 0\nleaf.y = 0\nx = 1\n").unwrap_err().contains("not used"));
    }

    #[test]
    fn a_tree_of_branches() {
        // dwindle: the first leaf takes the first part, the rest is split again, turning every level
        let src = "branch.dir = mod(branch.depth, 2)\nbranch.ratio = mfact\n";
        let p = Params { nmaster: 1, mfact: 0.5, gap: 0, bar_h: 22 };
        let prog = Program::parse(src).unwrap();
        let plan = prog.arrange(A, 3, 0, &p, 0, 0).unwrap();
        let r: Vec<Rect> = plan.slots.iter().map(|s| s.unwrap().rect).collect();
        assert_eq!(r[0], Rect { x: 10, y: 20, w: 500, h: 600 });
        assert_eq!(r[1], Rect { x: 510, y: 20, w: 500, h: 300 });
        assert_eq!(r[2], Rect { x: 510, y: 320, w: 500, h: 300 });
        // up to the point where a cell would be under a pixel, the windows cover the area with no gap and no overlap
        for n in 1..=12 {
            let plan = prog.arrange(A, n, 0, &p, 0, 0).unwrap();
            let area: i64 = plan.slots.iter().map(|s| s.unwrap().rect).map(|r| r.w as i64 * r.h as i64).sum();
            assert_eq!(area, 1000 * 600, "n={n}");
        }
        // `first` puts more leaves in the first part
        let two = Program::parse("branch.first = ceil(branch.leaves / 2)\nbranch.dir = 0\n").unwrap();
        let plan = two.arrange(A, 4, 0, &p, 0, 0).unwrap();
        // 4 leaves: two halves of two, each half side by side again
        let xs: Vec<i32> = plan.slots.iter().map(|s| s.unwrap().rect.x).collect();
        assert_eq!(xs, vec![10, 260, 510, 760]);
        assert!(Program::parse("branch.dir = 0\nx = 1\ny=1\nw=1\nh=1\n").unwrap_err().contains("branches place"));
    }

    #[test]
    fn primitives_compose_in_a_tree() {
        let p = Params { nmaster: 1, mfact: 0.5, gap: 0, bar_h: 22 };
        let rects = |src: &str, n: usize, f: usize| -> Vec<Option<Slot>> { Program::parse(src).unwrap().arrange(A, n, f, &p, 0, 0).unwrap().slots };
        // master and stack: the first leaf on the left, all the others one above the other on the right
        let ms = "branch.dir = 0\nbranch.first = 1\nbranch.kind = if(branch.depth == 0, 0, 1)\n";
        let r: Vec<Rect> = rects(ms, 4, 0).iter().map(|s| s.unwrap().rect).collect();
        assert_eq!(r[0], Rect { x: 10, y: 20, w: 500, h: 600 });
        assert_eq!(r[1], Rect { x: 510, y: 20, w: 500, h: 200 });
        assert_eq!(r[3], Rect { x: 510, y: 420, w: 500, h: 200 });
        // the whole area as tabs: one place, only the focused window is shown
        let tabs = rects("branch.kind = 4\n", 3, 1);
        assert!(tabs.iter().all(|s| s.unwrap().rect == Rect { x: 10, y: 20, w: 1000, h: 600 }));
        assert_eq!(tabs.iter().map(|s| s.unwrap().visible).collect::<Vec<_>>(), vec![false, true, false]);
        // the grid primitive is the built-in grid
        for n in 2..=12 {
            let want = layout_engine::arrange(Layout::Grid, A, n, 0, &p).slots;
            assert_eq!(rects("branch.kind = 3\n", n, 0), want, "n={n}");
        }
        // rows and columns, and float leaves the windows alone
        assert_eq!(rects("branch.kind = 2\n", 4, 0).iter().map(|s| s.unwrap().rect.x).collect::<Vec<_>>(), vec![10, 260, 510, 760]);
        assert_eq!(rects("branch.kind = 1\n", 2, 0).iter().map(|s| s.unwrap().rect.y).collect::<Vec<_>>(), vec![20, 320]);
        assert!(rects("branch.kind = 5\n", 3, 0).iter().all(|s| s.is_none()));
        // a master on the left, tabs on the right, and the tabs follow the focus
        let mt = "branch.first = 1\nbranch.kind = if(branch.depth == 0, 0, 4)\n";
        let slots = rects(mt, 4, 2);
        assert_eq!(slots.iter().map(|s| s.unwrap().visible).collect::<Vec<_>>(), vec![true, false, true, false]);
        assert!(Program::parse("branch.kind = 9\n").unwrap().arrange(A, 3, 0, &p, 0, 0).unwrap_err().contains("not 0 split"));
    }

    #[test]
    fn classic_names() {
        let src = "x = screen.x\ny = screen.y\nw = screen.w / leaves + monitor + workspace * 0\nh = screen.h\nvisible = leaf == focus\n";
        let prog = Program::parse(src).unwrap();
        let p = prog.arrange(A, 2, 1, &Params::default(), 3, 1).unwrap();
        assert_eq!(p.slots[0].unwrap().rect.w, 503);
        assert!(!p.slots[0].unwrap().visible && p.slots[1].unwrap().visible);
    }

    #[test]
    fn float_visible_and_bar() {
        let src = "x = ax\ny = ay\nw = aw\nh = ah\nvisible = i == f\nfloat = i == 2\nbar.x = ax\nbar.y = ay\nbar.w = aw\nbar.h = bar_h\nbar.kind = 1\n";
        let p = plan(src, 3, 0);
        assert_eq!(p.slots[0].unwrap().visible, true);
        assert_eq!(p.slots[1].unwrap().visible, false);
        assert!(p.slots[2].is_none());
        let b = p.bar.unwrap();
        assert_eq!((b.rect, b.kind), (Rect { x: 10, y: 20, w: 1000, h: 22 }, BarKind::Rows));
    }

    #[test]
    fn errors_name_the_line() {
        let e = |s: &str| Program::parse(s).unwrap_err();
        assert!(e("x = ax\ny = ay\nw = aw\n").contains("no line defines h"));
        assert!(e("x = 1 +\n").starts_with("line 1:"));
        assert!(e("x = foo\n").contains("not known"));
        assert!(e("a = i\nx = 1\n").contains("only per window"));
        assert!(e("x = 1\nx = 2\n").contains("defined twice"));
        assert!(e("n = 3\n").contains("given by the desktop"));
        assert!(e("next a = 1\n").contains("no `state a`"));
        assert!(e("x = min(1)\n").contains("two or more"));
        assert!(e("x = sqrt(1, 2)\n").contains("takes 1"));
        assert!(e("bar.x = 1\nx=1\ny=1\nw=1\nh=1\n").contains("all be given"));
        assert!(e("x = (1\n").contains("missing )"));
        assert!(e(&format!("x = {}1{}\n", "(".repeat(200), ")".repeat(200))).contains("deeply"));
    }

    #[test]
    fn a_formula_without_a_number_is_an_error_not_a_crash() {
        let p = Params::default();
        let prog = Program::parse("x = 1 / (i - i)\ny = 0\nw = 1\nh = 1\n").unwrap();
        assert!(prog.arrange(A, 2, 0, &p, 0, 0).unwrap_err().contains("x of window 0"));
        let prog = Program::parse("x = 0\ny = 0\nw = 1e300 * 1e300\nh = 1\n");
        assert!(prog.is_err() || prog.unwrap().arrange(A, 1, 0, &p, 0, 0).is_err());
    }

    #[test]
    fn cut_and_mod_match_the_engine() {
        let prog = Program::parse("x = cut(1000, 3, i)\ny = mod(-1, 3)\nw = 1\nh = 1\n").unwrap();
        let p = prog.arrange(A, 4, 0, &Params::default(), 0, 0).unwrap();
        // cut 1000 3 = 0, 333, 667, 1000; inset = gap = 0
        assert_eq!(p.slots.iter().map(|s| s.unwrap().rect.x).collect::<Vec<_>>(), vec![0, 333, 667, 1000]);
        assert_eq!(p.slots[0].unwrap().rect.y, 2);
    }

    #[test]
    fn the_shipped_examples_cover_the_area_without_overlap() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/layouts");
        let mut seen = 0;
        for ent in std::fs::read_dir(&dir).unwrap().flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            let src = std::fs::read_to_string(ent.path()).unwrap();
            let prog = Program::parse(&src).unwrap_or_else(|e| panic!("{name}: {e}"));
            seen += 1;
            // a layout that stacks windows in one place (tabs) says so in its first line; it cannot add up to the area
            let stacked = src.starts_with("# stacked");
            for n in 1..=12 {
                for f in [0, n - 1] {
                    let p = Params { nmaster: 1, mfact: 0.55, gap: 0, bar_h: 22 };
                    let plan = prog.arrange(A, n, f, &p, 0, 0).unwrap_or_else(|e| panic!("{name} n={n}: {e}"));
                    let r: Vec<Rect> = plan.slots.iter().map(|s| s.unwrap().rect).collect();
                    let sum: i64 = r.iter().map(|r| r.w as i64 * r.h as i64).sum();
                    if stacked {
                        assert!(r.iter().all(|r| r.x >= A.x && r.y >= A.y && r.x + r.w <= A.x + A.w && r.y + r.h <= A.y + A.h), "{name} n={n}: a window leaves the area");
                        continue;
                    }
                    assert_eq!(sum, 1000 * 600, "{name} n={n} f={f}: the cells do not add up to the area");
                    for (a, ra) in r.iter().enumerate() {
                        assert!(ra.x >= A.x && ra.y >= A.y && ra.x + ra.w <= A.x + A.w && ra.y + ra.h <= A.y + A.h, "{name} n={n}: {ra:?} leaves the area");
                        for rb in &r[a + 1..] {
                            let apart = ra.x + ra.w <= rb.x || rb.x + rb.w <= ra.x || ra.y + ra.h <= rb.y || rb.y + rb.h <= ra.y;
                            assert!(apart, "{name} n={n}: {ra:?} and {rb:?} overlap");
                        }
                    }
                }
            }
        }
        assert!(seen >= 10);
    }

    #[test]
    fn the_folder_is_watched() {
        let dir = std::env::temp_dir().join(format!("fd-layouts-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join("two.layout");
        std::fs::write(&f, "x = ax\ny = ay\nw = aw / 2\nh = ah\n").unwrap();
        std::fs::write(dir.join("tile.layout"), "x = 0\ny = 0\nw = 1\nh = 1\n").unwrap();
        std::fs::write(dir.join("Bad Name.layout"), "x = 0\n").unwrap();
        let mut l = Layouts::new(Some(dir.clone()));
        let r = l.scan();
        assert_eq!(l.names(), vec!["two".to_string()]);
        assert!(r.errors.iter().any(|(n, e)| n == "tile" && e.contains("built-in")));
        assert!(l.scan().changed.is_empty(), "nothing changed, nothing to do");
        // a broken edit keeps the working version and reports
        std::fs::write(&f, "x = ax +\n").unwrap();
        let r = l.scan();
        assert_eq!(r.errors.len(), 1);
        assert!(l.get("two").is_some() && l.error("two").is_some());
        // the fix is taken in
        std::fs::write(&f, "x = ax\ny = ay\nw = aw / 3\nh = ah\n").unwrap();
        assert!(l.scan().changed.contains(&"two".to_string()));
        assert!(l.error("two").is_none());
        // the file goes away
        std::fs::remove_file(&f).unwrap();
        assert!(l.scan().changed.contains(&"two".to_string()));
        assert!(l.names().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
