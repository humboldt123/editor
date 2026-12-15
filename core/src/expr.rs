//! A small, safe expression language for track values, text placeholders,
//! repeater offsets and the `expr` effect. No dependencies, no loops, no
//! side effects: an expression is parsed once into a tree and evaluated
//! against a handful of variables.
//!
//! ```text
//! sin(t*3)*4                      540 + 200*t       960 - 0.5*980*t^2
//! value + wiggle(4, 10)           lt < 1 ? 0 : 1    floor(lerp(0, 100, ease_out(lt/2)))
//! ```
//!
//! Operators (loosest first): `?:`, `||`, `&&`, `== != < <= > >=`, `+ -`,
//! `* / %`, unary `- !`, `^` (right-associative, binds tighter than unary
//! minus, so -2^2 = -4). Comparisons give 1 or 0.

use std::cell::Cell;
use std::fmt;
use std::sync::Arc;

// ---------------------------------------------------------------------------
// variables

/// Every name an expression can read. Pixel variables (x, y, u, v, w, h, r, g,
/// b, a) only mean something inside the `expr` effect; elsewhere they are 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Var {
    T,
    Lt,
    Dur,
    SceneDur,
    Fps,
    Frame,
    Value,
    I,
    N,
    Comp,
    X,
    Y,
    U,
    V,
    W,
    H,
    R,
    G,
    B,
    A,
    Copy,
}
pub const NVARS: usize = 21;

const VAR_NAMES: [(&str, Var); NVARS] = [
    ("t", Var::T),
    ("lt", Var::Lt),
    ("dur", Var::Dur),
    ("scene_dur", Var::SceneDur),
    ("fps", Var::Fps),
    ("frame", Var::Frame),
    ("value", Var::Value),
    ("i", Var::I),
    ("n", Var::N),
    ("comp", Var::Comp),
    ("x", Var::X),
    ("y", Var::Y),
    ("u", Var::U),
    ("v", Var::V),
    ("w", Var::W),
    ("h", Var::H),
    ("r", Var::R),
    ("g", Var::G),
    ("b", Var::B),
    ("a", Var::A),
    ("copy", Var::Copy),
];

/// Names a user can type, for docs, the editor's help and error messages.
pub fn var_names() -> impl Iterator<Item = &'static str> {
    VAR_NAMES.iter().map(|v| v.0)
}

/// Variable values for one evaluation.
#[derive(Clone, Copy, Debug)]
pub struct Vars(pub [f64; NVARS]);
impl Vars {
    #[inline]
    pub fn get(&self, v: Var) -> f64 {
        self.0[v as usize]
    }
    #[inline]
    pub fn set(&mut self, v: Var, x: f64) {
        self.0[v as usize] = x;
    }
}

/// What a layer's expressions see besides the time: set by the plan builder
/// for each layer (and each repeater copy) while its tracks are evaluated.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scope {
    /// The layer's `in` time (lt = t - layer_in).
    pub layer_in: f32,
    /// The layer's duration (out - in, or to the scene's end).
    pub dur: f32,
    pub scene_dur: f32,
    pub fps: f32,
    /// Repeater copy index and count (inside shape points: point index and count).
    pub i: f32,
    pub n: f32,
    /// Shape points: i/(n-1).
    pub u: f32,
    /// The repeater copy index (same as `i` except inside shape points).
    pub copy: f32,
}
impl Default for Scope {
    fn default() -> Self {
        Scope { layer_in: 0.0, dur: 10.0, scene_dur: 10.0, fps: 30.0, i: 0.0, n: 1.0, u: 0.0, copy: 0.0 }
    }
}

thread_local! {
    static SCOPE: Cell<Scope> = Cell::new(Scope::default());
}

/// The scope expressions on this thread evaluate in.
pub fn scope() -> Scope {
    SCOPE.with(|s| s.get())
}

/// Run `f` with `s` as the expression scope, restoring the previous one after.
pub fn with_scope<R>(s: Scope, f: impl FnOnce() -> R) -> R {
    struct Restore(Scope);
    impl Drop for Restore {
        fn drop(&mut self) {
            SCOPE.with(|c| c.set(self.0));
        }
    }
    let _r = Restore(SCOPE.with(|c| c.replace(s)));
    f()
}

/// Variables for scene time t in the current scope.
pub fn vars_at(t: f32) -> Vars {
    let s = scope();
    let mut v = Vars([0.0; NVARS]);
    v.set(Var::T, t as f64);
    v.set(Var::Lt, (t - s.layer_in) as f64);
    v.set(Var::Dur, s.dur as f64);
    v.set(Var::SceneDur, s.scene_dur as f64);
    v.set(Var::Fps, s.fps as f64);
    v.set(Var::Frame, (t as f64 * s.fps as f64 + 1e-6).floor());
    v.set(Var::I, s.i as f64);
    v.set(Var::N, s.n as f64);
    v.set(Var::U, s.u as f64);
    v.set(Var::Copy, s.copy as f64);
    v
}

// ---------------------------------------------------------------------------
// syntax tree

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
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
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Abs,
    Min,
    Max,
    Clamp,
    Lerp,
    Floor,
    Ceil,
    Round,
    Fract,
    Sqrt,
    Exp,
    Log,
    Log2,
    Log10,
    Pow,
    Sign,
    Hypot,
    Smoothstep,
    Step,
    Mod,
    EaseIn,
    EaseOut,
    EaseInOut,
    Smooth,
    Back,
    Elastic,
    Bounce,
    Noise,
    Fbm,
    Rand,
    NpRand,
    NpNormal,
    Wiggle,
    Linear,
    Prog,
    Deg,
    Rad,
    Sample,
}

/// (name, function, min args, max args)
const FUNCS: &[(&str, Func, usize, usize)] = &[
    ("sin", Func::Sin, 1, 1),
    ("cos", Func::Cos, 1, 1),
    ("tan", Func::Tan, 1, 1),
    ("asin", Func::Asin, 1, 1),
    ("acos", Func::Acos, 1, 1),
    ("atan", Func::Atan, 1, 1),
    ("atan2", Func::Atan2, 2, 2),
    ("abs", Func::Abs, 1, 1),
    ("min", Func::Min, 1, 16),
    ("max", Func::Max, 1, 16),
    ("clamp", Func::Clamp, 1, 3),
    ("lerp", Func::Lerp, 3, 3),
    ("mix", Func::Lerp, 3, 3),
    ("floor", Func::Floor, 1, 1),
    ("ceil", Func::Ceil, 1, 1),
    ("round", Func::Round, 1, 1),
    ("fract", Func::Fract, 1, 1),
    ("sqrt", Func::Sqrt, 1, 1),
    ("exp", Func::Exp, 1, 1),
    ("log", Func::Log, 1, 1),
    ("ln", Func::Log, 1, 1),
    ("log2", Func::Log2, 1, 1),
    ("log10", Func::Log10, 1, 1),
    ("pow", Func::Pow, 2, 2),
    ("sign", Func::Sign, 1, 1),
    ("hypot", Func::Hypot, 2, 2),
    ("smoothstep", Func::Smoothstep, 3, 3),
    ("step", Func::Step, 2, 2),
    ("mod", Func::Mod, 2, 2),
    ("ease_in", Func::EaseIn, 1, 1),
    ("ease_out", Func::EaseOut, 1, 1),
    ("ease_inout", Func::EaseInOut, 1, 1),
    ("ease_in_out", Func::EaseInOut, 1, 1),
    ("smooth", Func::Smooth, 1, 1),
    ("ease", Func::Smooth, 1, 1),
    ("back", Func::Back, 1, 2),
    ("elastic", Func::Elastic, 1, 1),
    ("bounce", Func::Bounce, 1, 1),
    ("noise", Func::Noise, 1, 3),
    ("fbm", Func::Fbm, 1, 4),
    ("rand", Func::Rand, 0, 4),
    ("nprand", Func::NpRand, 1, 2),
    ("npnormal", Func::NpNormal, 1, 4),
    ("wiggle", Func::Wiggle, 2, 4),
    ("linear", Func::Linear, 5, 5),
    ("prog", Func::Prog, 3, 3),
    ("deg", Func::Deg, 1, 1),
    ("rad", Func::Rad, 1, 1),
    ("sample", Func::Sample, 3, 3),
];

/// Function names, for docs and the editor's help.
pub fn func_names() -> impl Iterator<Item = &'static str> {
    FUNCS.iter().map(|f| f.0)
}

#[derive(Clone, Debug)]
enum Node {
    Num(f64),
    Var(Var),
    Neg(Box<Node>),
    Not(Box<Node>),
    Bin(Op, Box<Node>, Box<Node>),
    Cond(Box<Node>, Box<Node>, Box<Node>),
    Call(Func, Vec<Node>),
    /// `p.key`: read from the component parameters in effect.
    Param(String),
}

/// A parse error: what went wrong and the byte offset in the source.
#[derive(Clone, Debug, PartialEq)]
pub struct ExprError {
    pub msg: String,
    pub pos: usize,
}
impl ExprError {
    /// The source with a caret under the error, for `cutout check`.
    pub fn marked(&self, src: &str) -> String {
        let col = src[..self.pos.min(src.len())].chars().count();
        format!("{}\n      {}\n      {}^", self.msg, src, " ".repeat(col))
    }
}
impl fmt::Display for ExprError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at {})", self.msg, self.pos)
    }
}
impl std::error::Error for ExprError {}

/// A compiled expression.
#[derive(Clone, Debug)]
pub struct Expr {
    root: Node,
    pub uses_value: bool,
    pub uses_pixel: bool,
    pub uses_sample: bool,
}

/// Reads input pixels for `sample(channel, x, y)` in the `expr` effect.
pub trait Sampler {
    fn sample(&self, channel: usize, x: f64, y: f64) -> f64;
}

impl Expr {
    pub fn parse(src: &str) -> Result<Expr, ExprError> {
        let toks = lex(src)?;
        let mut p = Parser { toks: &toks, i: 0, src_len: src.len() };
        let root = p.ternary()?;
        if p.i < toks.len() {
            return Err(ExprError { msg: format!("unexpected {}", toks[p.i].tok.describe()), pos: toks[p.i].pos });
        }
        let mut e = Expr { root, uses_value: false, uses_pixel: false, uses_sample: false };
        fn walk(n: &Node, e: &mut Expr) {
            match n {
                Node::Var(Var::Value) => e.uses_value = true,
                Node::Var(v) if (*v as usize) >= Var::X as usize && *v != Var::Copy && *v != Var::U => e.uses_pixel = true,
                Node::Var(Var::U) => e.uses_pixel = true,
                Node::Neg(a) | Node::Not(a) => walk(a, e),
                Node::Bin(_, a, b) => {
                    walk(a, e);
                    walk(b, e);
                }
                Node::Cond(a, b, c) => {
                    walk(a, e);
                    walk(b, e);
                    walk(c, e);
                }
                Node::Call(f, args) => {
                    if *f == Func::Sample {
                        e.uses_sample = true;
                    }
                    args.iter().for_each(|a| walk(a, e));
                }
                _ => {}
            }
        }
        let r = e.root.clone();
        walk(&r, &mut e);
        Ok(e)
    }

    /// Is this just a number (no variables)?
    pub fn constant(&self) -> Option<f64> {
        match self.root {
            Node::Num(v) => Some(v),
            _ => None,
        }
    }

    pub fn eval(&self, vars: &Vars) -> f64 {
        eval(&self.root, vars, None)
    }

    pub fn eval_with(&self, vars: &Vars, s: &dyn Sampler) -> f64 {
        eval(&self.root, vars, Some(s))
    }
}

// ---------------------------------------------------------------------------
// lexer + parser

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Op(&'static str),
    LParen,
    RParen,
    Comma,
    Question,
    Colon,
}
impl Tok {
    fn describe(&self) -> String {
        match self {
            Tok::Num(v) => format!("number {v}"),
            Tok::Ident(s) => format!("name `{s}`"),
            Tok::Op(o) => format!("`{o}`"),
            Tok::LParen => "`(`".into(),
            Tok::RParen => "`)`".into(),
            Tok::Comma => "`,`".into(),
            Tok::Question => "`?`".into(),
            Tok::Colon => "`:`".into(),
        }
    }
}
struct Spanned {
    tok: Tok,
    pos: usize,
}

fn lex(src: &str) -> Result<Vec<Spanned>, ExprError> {
    let b = src.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let pos = i;
        if c.is_ascii_digit() || (c == b'.' && i + 1 < b.len() && b[i + 1].is_ascii_digit()) {
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
                let mut j = i + 1;
                if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
                    j += 1;
                }
                if j < b.len() && b[j].is_ascii_digit() {
                    i = j;
                    while i < b.len() && b[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let s = &src[pos..i];
            let v: f64 = s.parse().map_err(|_| ExprError { msg: format!("bad number `{s}`"), pos })?;
            out.push(Spanned { tok: Tok::Num(v), pos });
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            // `p.key`: a component parameter
            if &src[pos..i] == "p" && i + 1 < b.len() && b[i] == b'.' && (b[i + 1].is_ascii_alphabetic() || b[i + 1] == b'_') {
                i += 1;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
            }
            out.push(Spanned { tok: Tok::Ident(src[pos..i].to_string()), pos });
            continue;
        }
        let two = if i + 1 < b.len() { &src[i..i + 2] } else { "" };
        let op2 = ["<=", ">=", "==", "!=", "&&", "||", "**"].into_iter().find(|o| *o == two);
        if let Some(o) = op2 {
            out.push(Spanned { tok: Tok::Op(if o == "**" { "^" } else { o }), pos });
            i += 2;
            continue;
        }
        let tok = match c {
            b'+' => Tok::Op("+"),
            b'-' => Tok::Op("-"),
            b'*' => Tok::Op("*"),
            b'/' => Tok::Op("/"),
            b'%' => Tok::Op("%"),
            b'^' => Tok::Op("^"),
            b'<' => Tok::Op("<"),
            b'>' => Tok::Op(">"),
            b'!' => Tok::Op("!"),
            b'(' => Tok::LParen,
            b')' => Tok::RParen,
            b',' => Tok::Comma,
            b'?' => Tok::Question,
            b':' => Tok::Colon,
            _ => {
                let ch = src[i..].chars().next().unwrap();
                return Err(ExprError { msg: format!("unexpected character `{ch}`"), pos });
            }
        };
        out.push(Spanned { tok, pos });
        i += 1;
    }
    Ok(out)
}

struct Parser<'a> {
    toks: &'a [Spanned],
    i: usize,
    src_len: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.i).map(|s| &s.tok)
    }
    fn pos(&self) -> usize {
        self.toks.get(self.i).map_or(self.src_len, |s| s.pos)
    }
    fn err<T>(&self, msg: impl Into<String>) -> Result<T, ExprError> {
        Err(ExprError { msg: msg.into(), pos: self.pos() })
    }
    fn eat_op(&mut self, ops: &[&'static str]) -> Option<&'static str> {
        if let Some(Tok::Op(o)) = self.peek() {
            if let Some(f) = ops.iter().find(|x| *x == o) {
                self.i += 1;
                return Some(f);
            }
        }
        None
    }
    fn expect(&mut self, t: Tok, what: &str) -> Result<(), ExprError> {
        if self.peek() == Some(&t) {
            self.i += 1;
            Ok(())
        } else {
            match self.peek() {
                Some(x) => self.err(format!("expected {what}, found {}", x.describe())),
                None => self.err(format!("expected {what} at the end")),
            }
        }
    }
    fn ternary(&mut self) -> Result<Node, ExprError> {
        let c = self.binary(0)?;
        if self.peek() == Some(&Tok::Question) {
            self.i += 1;
            let a = self.ternary()?;
            self.expect(Tok::Colon, "`:`")?;
            let b = self.ternary()?;
            return Ok(Node::Cond(Box::new(c), Box::new(a), Box::new(b)));
        }
        Ok(c)
    }
    fn binary(&mut self, level: usize) -> Result<Node, ExprError> {
        const LEVELS: [&[&str]; 5] = [&["||"], &["&&"], &["==", "!=", "<", "<=", ">", ">="], &["+", "-"], &["*", "/", "%"]];
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut lhs = self.binary(level + 1)?;
        while let Some(o) = self.eat_op(LEVELS[level]) {
            let rhs = self.binary(level + 1)?;
            let op = match o {
                "||" => Op::Or,
                "&&" => Op::And,
                "==" => Op::Eq,
                "!=" => Op::Ne,
                "<" => Op::Lt,
                "<=" => Op::Le,
                ">" => Op::Gt,
                ">=" => Op::Ge,
                "+" => Op::Add,
                "-" => Op::Sub,
                "*" => Op::Mul,
                "/" => Op::Div,
                _ => Op::Rem,
            };
            lhs = Node::Bin(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }
    fn unary(&mut self) -> Result<Node, ExprError> {
        if self.eat_op(&["-"]).is_some() {
            return Ok(Node::Neg(Box::new(self.unary()?)));
        }
        if self.eat_op(&["+"]).is_some() {
            return self.unary();
        }
        if self.eat_op(&["!"]).is_some() {
            return Ok(Node::Not(Box::new(self.unary()?)));
        }
        self.power()
    }
    fn power(&mut self) -> Result<Node, ExprError> {
        let base = self.atom()?;
        if self.eat_op(&["^"]).is_some() {
            // right-associative; the exponent may carry its own sign
            let e = self.unary()?;
            return Ok(Node::Bin(Op::Pow, Box::new(base), Box::new(e)));
        }
        Ok(base)
    }
    fn atom(&mut self) -> Result<Node, ExprError> {
        let pos = self.pos();
        match self.peek().cloned() {
            Some(Tok::Num(v)) => {
                self.i += 1;
                Ok(Node::Num(v))
            }
            Some(Tok::LParen) => {
                self.i += 1;
                let e = self.ternary()?;
                self.expect(Tok::RParen, "`)`")?;
                Ok(e)
            }
            Some(Tok::Ident(name)) => {
                self.i += 1;
                if self.peek() == Some(&Tok::LParen) {
                    self.i += 1;
                    let Some(&(_, f, lo, hi)) = FUNCS.iter().find(|f| f.0 == name) else {
                        return Err(ExprError { msg: format!("unknown function `{name}`"), pos });
                    };
                    let mut args = vec![];
                    if self.peek() != Some(&Tok::RParen) {
                        loop {
                            args.push(self.ternary()?);
                            if self.peek() == Some(&Tok::Comma) {
                                self.i += 1;
                                continue;
                            }
                            break;
                        }
                    }
                    self.expect(Tok::RParen, "`,` or `)`")?;
                    if args.len() < lo || args.len() > hi {
                        let want = if lo == hi { format!("{lo}") } else { format!("{lo} to {hi}") };
                        return Err(ExprError { msg: format!("`{name}` takes {want} arguments, got {}", args.len()), pos });
                    }
                    return Ok(Node::Call(f, args));
                }
                match name.as_str() {
                    "pi" | "PI" => return Ok(Node::Num(std::f64::consts::PI)),
                    "tau" => return Ok(Node::Num(std::f64::consts::TAU)),
                    "e" | "E" => return Ok(Node::Num(std::f64::consts::E)),
                    "true" => return Ok(Node::Num(1.0)),
                    "false" => return Ok(Node::Num(0.0)),
                    _ => {}
                }
                if let Some(k) = name.strip_prefix("p.") {
                    return Ok(Node::Param(k.to_string()));
                }
                match VAR_NAMES.iter().find(|v| v.0 == name) {
                    Some(&(_, v)) => Ok(Node::Var(v)),
                    None => Err(ExprError { msg: format!("unknown name `{name}` (variables: {})", var_names().collect::<Vec<_>>().join(" ")), pos }),
                }
            }
            Some(t) => self.err(format!("unexpected {}", t.describe())),
            None => self.err("expression ends too soon"),
        }
    }
}

// ---------------------------------------------------------------------------
// evaluation

#[inline]
fn b(v: bool) -> f64 {
    if v {
        1.0
    } else {
        0.0
    }
}

fn eval(n: &Node, vars: &Vars, s: Option<&dyn Sampler>) -> f64 {
    match n {
        Node::Num(v) => *v,
        Node::Var(v) => vars.get(*v),
        Node::Param(k) => param(k),
        Node::Neg(a) => -eval(a, vars, s),
        Node::Not(a) => b(eval(a, vars, s) == 0.0),
        Node::Cond(c, x, y) => {
            if eval(c, vars, s) != 0.0 {
                eval(x, vars, s)
            } else {
                eval(y, vars, s)
            }
        }
        Node::Bin(op, x, y) => {
            let a = eval(x, vars, s);
            match op {
                Op::And => return b(a != 0.0 && eval(y, vars, s) != 0.0),
                Op::Or => return b(a != 0.0 || eval(y, vars, s) != 0.0),
                _ => {}
            }
            let c = eval(y, vars, s);
            match op {
                Op::Add => a + c,
                Op::Sub => a - c,
                Op::Mul => a * c,
                Op::Div => a / c,
                Op::Rem => a - c * (a / c).floor(),
                Op::Pow => a.powf(c),
                Op::Lt => b(a < c),
                Op::Le => b(a <= c),
                Op::Gt => b(a > c),
                Op::Ge => b(a >= c),
                Op::Eq => b((a - c).abs() < 1e-9),
                Op::Ne => b((a - c).abs() >= 1e-9),
                Op::And | Op::Or => unreachable!(),
            }
        }
        Node::Call(f, args) => {
            let mut a = [0.0f64; 16];
            for (k, x) in args.iter().enumerate().take(16) {
                a[k] = eval(x, vars, s);
            }
            let na = args.len();
            call(*f, &a[..na], vars, s)
        }
    }
}

fn call(f: Func, a: &[f64], vars: &Vars, s: Option<&dyn Sampler>) -> f64 {
    let x = a.first().copied().unwrap_or(0.0);
    match f {
        Func::Sin => x.sin(),
        Func::Cos => x.cos(),
        Func::Tan => x.tan(),
        Func::Asin => x.clamp(-1.0, 1.0).asin(),
        Func::Acos => x.clamp(-1.0, 1.0).acos(),
        Func::Atan => x.atan(),
        Func::Atan2 => x.atan2(a[1]),
        Func::Abs => x.abs(),
        Func::Min => a.iter().copied().fold(f64::INFINITY, f64::min),
        Func::Max => a.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        Func::Clamp => {
            let lo = a.get(1).copied().unwrap_or(0.0);
            let hi = a.get(2).copied().unwrap_or(1.0);
            x.max(lo).min(hi)
        }
        Func::Lerp => x + (a[1] - x) * a[2],
        Func::Floor => x.floor(),
        Func::Ceil => x.ceil(),
        Func::Round => x.round(),
        Func::Fract => x - x.floor(),
        Func::Sqrt => x.max(0.0).sqrt(),
        Func::Exp => x.exp(),
        Func::Log => x.ln(),
        Func::Log2 => x.log2(),
        Func::Log10 => x.log10(),
        Func::Pow => x.powf(a[1]),
        Func::Sign => {
            if x > 0.0 {
                1.0
            } else if x < 0.0 {
                -1.0
            } else {
                0.0
            }
        }
        Func::Hypot => x.hypot(a[1]),
        Func::Smoothstep => {
            let k = ((a[2] - x) / (a[1] - x)).clamp(0.0, 1.0);
            k * k * (3.0 - 2.0 * k)
        }
        Func::Step => b(a[1] >= x),
        Func::Mod => x - a[1] * (x / a[1]).floor(),
        Func::EaseIn => crate::anim::ease_fn("in3", x as f32) as f64,
        Func::EaseOut => crate::anim::ease_fn("out3", x as f32) as f64,
        Func::EaseInOut => crate::anim::ease_fn("inout3", x as f32) as f64,
        Func::Smooth => {
            let k = x.clamp(0.0, 1.0);
            k * k * (3.0 - 2.0 * k)
        }
        Func::Back => crate::anim::back(x.clamp(0.0, 1.0) as f32, a.get(1).copied().unwrap_or(1.7) as f32) as f64,
        Func::Elastic => crate::anim::elastic(x.clamp(0.0, 1.0) as f32) as f64,
        Func::Bounce => crate::anim::bounce(x.clamp(0.0, 1.0) as f32) as f64,
        Func::Noise => match a.len() {
            1 => noise1(x),
            2 => noise2(x, a[1]),
            _ => noise3(x, a[1], a[2]),
        },
        Func::Fbm => {
            let oct = a.get(3).copied().unwrap_or(4.0).clamp(1.0, 10.0) as u32;
            fbm3(x, a.get(1).copied().unwrap_or(0.0), a.get(2).copied().unwrap_or(0.0), oct)
        }
        Func::Rand => rand(a),
        Func::NpRand => {
            // np.random.default_rng(seed).random(k + 1)[k]
            np_uniform_at(x.max(0.0) as u64, a.get(1).copied().unwrap_or(0.0).max(0.0) as u64)
        }
        Func::NpNormal => {
            // np.random.default_rng(seed).normal(mu, sigma, k + 1)[k]
            let z = np_normal_at(x.max(0.0) as u64, a.get(1).copied().unwrap_or(0.0).max(0.0) as u64);
            a.get(2).copied().unwrap_or(0.0) + a.get(3).copied().unwrap_or(1.0) * z
        }
        Func::Wiggle => {
            // amp * smooth noise at freq Hz; each vector component (and seed) wanders on its own
            let seed = a.get(2).copied().unwrap_or(0.0) * 17.13 + vars.get(Var::Comp) * 101.7;
            let oct = a.get(3).copied().unwrap_or(1.0).clamp(1.0, 8.0) as u32;
            a[1] * fbm3(vars.get(Var::T) * x, seed, 3.7 + seed * 0.31, oct)
        }
        Func::Linear => {
            // linear(t, t0, t1, v0, v1): v0 before t0, v1 after t1, a straight line between
            let k = if (a[2] - a[1]).abs() < 1e-12 { b(x >= a[2]) } else { ((x - a[1]) / (a[2] - a[1])).clamp(0.0, 1.0) };
            a[3] + (a[4] - a[3]) * k
        }
        Func::Prog => {
            if (a[2] - a[1]).abs() < 1e-12 {
                b(x >= a[2])
            } else {
                ((x - a[1]) / (a[2] - a[1])).clamp(0.0, 1.0)
            }
        }
        Func::Deg => x.to_degrees(),
        Func::Rad => x.to_radians(),
        Func::Sample => match s {
            Some(sm) => sm.sample(x.clamp(0.0, 3.0) as usize, a[1], a[2]),
            None => 0.0,
        },
    }
}

// ---------------------------------------------------------------------------
// noise (deterministic; shared with fills, displace and wiggle)

#[inline]
fn hash_i(x: i64, y: i64, z: i64) -> u32 {
    let p = crate::raster::pcg;
    p((x as u32) ^ p((y as u32) ^ p((z as u32).wrapping_add(0x9e37_79b9))))
}

/// Deterministic uniform [0, 1) from any number of values.
pub fn rand(a: &[f64]) -> f64 {
    let mut h = 0x2545_f491u32;
    for v in a {
        // hash the value's bits so 0.1 and 0.2 differ, but -0 and 0 agree
        let bits = if *v == 0.0 { 0u64 } else { v.to_bits() };
        h = crate::raster::pcg(h ^ (bits as u32) ^ crate::raster::pcg((bits >> 32) as u32));
    }
    (h >> 8) as f64 / 16777216.0
}

#[inline]
fn fade(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline]
fn grad3(h: u32, x: f64, y: f64, z: f64) -> f64 {
    // Perlin's 12 edge directions (+4 repeats)
    match h & 15 {
        0 => x + y,
        1 => -x + y,
        2 => x - y,
        3 => -x - y,
        4 => x + z,
        5 => -x + z,
        6 => x - z,
        7 => -x - z,
        8 => y + z,
        9 => -y + z,
        10 => y - z,
        11 => -y - z,
        12 => x + y,
        13 => -x + y,
        14 => -y + z,
        _ => -y - z,
    }
}

/// Perlin gradient noise in about -1..1.
pub fn noise3(x: f64, y: f64, z: f64) -> f64 {
    let (xi, yi, zi) = (x.floor(), y.floor(), z.floor());
    let (xf, yf, zf) = (x - xi, y - yi, z - zi);
    let (xi, yi, zi) = (xi as i64, yi as i64, zi as i64);
    let (u, v, w) = (fade(xf), fade(yf), fade(zf));
    let g = |dx: i64, dy: i64, dz: i64| grad3(hash_i(xi + dx, yi + dy, zi + dz), xf - dx as f64, yf - dy as f64, zf - dz as f64);
    let l = |a: f64, b: f64, t: f64| a + (b - a) * t;
    let x00 = l(g(0, 0, 0), g(1, 0, 0), u);
    let x10 = l(g(0, 1, 0), g(1, 1, 0), u);
    let x01 = l(g(0, 0, 1), g(1, 0, 1), u);
    let x11 = l(g(0, 1, 1), g(1, 1, 1), u);
    (l(l(x00, x10, v), l(x01, x11, v), w) * 0.97).clamp(-1.0, 1.0)
}
pub fn noise2(x: f64, y: f64) -> f64 {
    noise3(x, y, 0.5)
}
pub fn noise1(x: f64) -> f64 {
    noise3(x, 0.5, 0.25)
}
/// Fractal sum of `oct` octaves, normalized back to about -1..1.
pub fn fbm3(x: f64, y: f64, z: f64, oct: u32) -> f64 {
    let (mut s, mut amp, mut f, mut norm) = (0.0, 1.0, 1.0, 0.0);
    for o in 0..oct.max(1) {
        s += amp * noise3(x * f + o as f64 * 19.19, y * f + o as f64 * 7.31, z * f);
        norm += amp;
        amp *= 0.5;
        f *= 2.0;
    }
    s / norm
}

// ---------------------------------------------------------------------------
// track expressions

/// The expression side of a track: one source per component (`"sin(t)"` for
/// a number, `["540 + 200*t", 960]` for a 2D value), each compiled once.
/// Components with no expression use the keyed value.
#[derive(Clone, Debug)]
pub struct TrackExpr {
    pub src: ExprSrc,
    pub comps: Vec<Option<Result<Arc<Expr>, ExprError>>>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum ExprSrc {
    One(String),
    Many(Vec<NumOrStr>),
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum NumOrStr {
    Num(f32),
    Str(String),
}

impl PartialEq for TrackExpr {
    fn eq(&self, o: &Self) -> bool {
        self.src == o.src
    }
}

impl ExprSrc {
    /// `"[x, y]"` in one string becomes one expression per component.
    pub fn normalized(self) -> ExprSrc {
        match self {
            ExprSrc::One(s) => match vec_parts(&s) {
                Some(parts) => ExprSrc::Many(parts.into_iter().map(|p| p.parse::<f32>().map(NumOrStr::Num).unwrap_or(NumOrStr::Str(p))).collect()),
                None => ExprSrc::One(s),
            },
            m => m,
        }
    }
}

/// A vector expression's components: `"[a, b]"`, or a ternary with vector
/// branches (`"c ? [a, b] : [d, e]"` -> `["(c) ? (a) : (d)", …]`, a scalar
/// branch counting for every component), nested and in parentheses too.
fn vec_parts(s: &str) -> Option<Vec<String>> {
    let s = s.trim();
    if let Some(p) = split_list(s) {
        return Some(p);
    }
    // the top-level `?` and its `:`
    let (mut depth, mut q, mut colon, mut nest) = (0i32, None, None, 0);
    for (i, ch) in s.char_indices() {
        match ch {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            '?' if depth == 0 => {
                if q.is_none() {
                    q = Some(i);
                } else {
                    nest += 1;
                }
            }
            ':' if depth == 0 && q.is_some() => {
                if nest == 0 {
                    colon = Some(i);
                    break;
                }
                nest -= 1;
            }
            _ => {}
        }
    }
    match (q, colon) {
        (Some(q), Some(c)) => {
            let (cond, a, b) = (s[..q].trim(), s[q + 1..c].trim(), s[c + 1..].trim());
            let (va, vb) = (vec_parts(a), vec_parts(b));
            let n = match (&va, &vb) {
                (Some(x), Some(y)) if x.len() != y.len() => return None,
                (Some(x), _) => x.len(),
                (_, Some(y)) => y.len(),
                _ => return None,
            };
            let pick = |v: &Option<Vec<String>>, whole: &str, i: usize| v.as_ref().map_or(whole.to_string(), |v| v[i].clone());
            Some((0..n).map(|i| format!("({cond}) ? ({}) : ({})", pick(&va, a, i), pick(&vb, b, i))).collect())
        }
        _ => {
            // "( … )" around the whole thing
            let inner = s.strip_prefix('(')?.strip_suffix(')')?;
            let mut d = 0i32;
            for ch in inner.chars() {
                match ch {
                    '(' => d += 1,
                    ')' => {
                        d -= 1;
                        if d < 0 {
                            return None;
                        }
                    }
                    _ => {}
                }
            }
            vec_parts(inner)
        }
    }
}

/// `"[a, b, c]"` split at its top-level commas (None unless it's a bracketed list of 2+).
fn split_list(s: &str) -> Option<Vec<String>> {
    let inner = s.trim().strip_prefix('[')?.strip_suffix(']')?;
    let (mut depth, mut cur, mut out) = (0i32, String::new(), vec![]);
    for ch in inner.chars() {
        match ch {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                out.push(cur.trim().to_string());
                cur.clear();
                continue;
            }
            _ => {}
        }
        cur.push(ch);
    }
    out.push(cur.trim().to_string());
    (out.len() >= 2 && depth == 0 && out.iter().all(|p| !p.is_empty())).then_some(out)
}

impl TrackExpr {
    pub fn new(src: ExprSrc) -> TrackExpr {
        let src = src.normalized();
        let comp = |s: &str| Some(Expr::parse(s).map(Arc::new));
        let comps = match &src {
            ExprSrc::One(s) => vec![comp(s)],
            ExprSrc::Many(v) => v
                .iter()
                .map(|c| match c {
                    NumOrStr::Str(s) => comp(s),
                    NumOrStr::Num(_) => None,
                })
                .collect(),
        };
        TrackExpr { src, comps }
    }
    /// One expression for component `i` (or all, when `i` is None).
    pub fn errors(&self) -> Vec<(String, ExprError)> {
        let srcs: Vec<Option<String>> = match &self.src {
            ExprSrc::One(s) => vec![Some(s.clone())],
            ExprSrc::Many(v) => v.iter().map(|c| if let NumOrStr::Str(s) = c { Some(s.clone()) } else { None }).collect(),
        };
        self.comps.iter().zip(srcs).filter_map(|(c, s)| match (c, s) {
            (Some(Err(e)), Some(s)) => Some((s, e.clone())),
            _ => None,
        }).collect()
    }
    pub fn uses_value(&self) -> bool {
        self.comps.iter().any(|c| matches!(c, Some(Ok(e)) if e.uses_value))
    }
    /// The source text of component i, if it has an expression.
    pub fn comp_src(&self, i: usize) -> Option<&str> {
        match &self.src {
            ExprSrc::One(s) if i == 0 => Some(s),
            ExprSrc::Many(v) => match v.get(i) {
                Some(NumOrStr::Str(s)) => Some(s),
                _ => None,
            },
            _ => None,
        }
    }
    /// Evaluate expression `src` for component `comp` at t with the keyed
    /// value `value`; None when there is no (valid) expression.
    pub fn eval_comp(&self, src: usize, comp: usize, t: f32, value: f32) -> Option<f32> {
        let e = self.comps.get(src)?.as_ref()?.as_ref().ok()?;
        let mut v = vars_at(t);
        v.set(Var::Value, value as f64);
        v.set(Var::Comp, comp as f64);
        let r = e.eval(&v);
        Some(if r.is_finite() { r as f32 } else { value })
    }
}

// ---------------------------------------------------------------------------
// text placeholders: "{floor(lt*10):03}%"

thread_local! {
    static TEXT_CACHE: std::cell::RefCell<std::collections::HashMap<String, Option<Arc<Expr>>>> = Default::default();
}

fn cached(src: &str) -> Option<Arc<Expr>> {
    TEXT_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() > 4096 {
            c.clear();
        }
        c.entry(src.to_string()).or_insert_with(|| Expr::parse(src).ok().map(Arc::new)).clone()
    })
}

/// Split `{expr:format}` into (expr, format).
fn split_fmt(inner: &str) -> (&str, &str) {
    // the format is after the last ':' not inside parentheses or a ternary
    let mut depth = 0i32;
    let mut q = 0i32;
    let mut cut = None;
    for (i, ch) in inner.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            '?' => q += 1,
            ':' if depth == 0 => {
                if q > 0 {
                    q -= 1
                } else {
                    cut = Some(i)
                }
            }
            _ => {}
        }
    }
    match cut {
        Some(i) => (&inner[..i], &inner[i + 1..]),
        None => (inner, ""),
    }
}

/// Format a number: `[0][width][,][.prec]`, e.g. `03`, `.2`, `,`, `06.1`.
/// With no precision a whole number prints with no decimals, anything else with up to 2.
pub fn format_num(v: f64, spec: &str) -> String {
    let mut s = spec;
    let zero = s.starts_with('0');
    if zero {
        s = &s[1..];
    }
    let (wpart, prec) = match s.find('.') {
        Some(i) => (&s[..i], s[i + 1..].parse::<usize>().ok()),
        None => (s, None),
    };
    let commas = wpart.contains(',');
    let width: usize = wpart.trim_end_matches(',').parse().unwrap_or(0);
    let mut body = match prec {
        Some(p) => format!("{:.*}", p, v.abs()),
        None if (v - v.round()).abs() < 1e-6 => format!("{}", v.abs().round() as i64),
        None => {
            let t = format!("{:.2}", v.abs());
            t.trim_end_matches('0').trim_end_matches('.').to_string()
        }
    };
    if commas {
        let (int, frac) = match body.find('.') {
            Some(i) => (body[..i].to_string(), body[i..].to_string()),
            None => (body.clone(), String::new()),
        };
        let mut out = String::new();
        for (k, ch) in int.chars().enumerate() {
            if k > 0 && (int.len() - k) % 3 == 0 {
                out.push(',');
            }
            out.push(ch);
        }
        body = out + &frac;
    }
    let neg = v < 0.0 && body.chars().any(|c| c.is_ascii_digit() && c != '0');
    let sign = if neg { "-" } else { "" };
    let len = body.chars().count() + sign.len();
    if len < width {
        let pad = width - len;
        if zero {
            format!("{sign}{}{body}", "0".repeat(pad))
        } else {
            format!("{}{sign}{body}", " ".repeat(pad))
        }
    } else {
        format!("{sign}{body}")
    }
}

/// Replace `{expr}` / `{expr:fmt}` placeholders with their values at time t.
/// `{{` and `}}` are literal braces; `{value}` is left for the counter; a
/// placeholder that doesn't parse is left as written.
pub fn subst_text(s: &str, t: f32) -> String {
    if !s.contains('{') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(['{', '}']) {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if tail.starts_with("{{") {
            out.push('{');
            rest = &tail[2..];
            continue;
        }
        if tail.starts_with("}}") {
            out.push('}');
            rest = &tail[2..];
            continue;
        }
        if tail.starts_with('}') {
            out.push('}');
            rest = &tail[1..];
            continue;
        }
        let Some(j) = tail.find('}') else {
            out.push_str(tail);
            rest = "";
            break;
        };
        let inner = &tail[1..j];
        let (src, fmt) = split_fmt(inner);
        match (inner.trim() == "value", cached(src.trim())) {
            (false, Some(e)) => out.push_str(&format_num(e.eval(&vars_at(t)), fmt.trim())),
            _ => out.push_str(&tail[..=j]),
        }
        rest = &tail[j + 1..];
    }
    out.push_str(rest);
    out
}

/// Placeholders in a text that don't parse: (source, error), for `cutout check`.
pub fn text_errors(s: &str) -> Vec<(String, ExprError)> {
    let mut out = vec![];
    let mut rest = s;
    while let Some(i) = rest.find('{') {
        let tail = &rest[i..];
        if tail.starts_with("{{") {
            rest = &tail[2..];
            continue;
        }
        let Some(j) = tail.find('}') else { break };
        let inner = &tail[1..j];
        let (src, _) = split_fmt(inner);
        if inner.trim() != "value" {
            if let Err(e) = Expr::parse(src.trim()) {
                out.push((src.trim().to_string(), e));
            }
        }
        rest = &tail[j + 1..];
    }
    out
}

/// Does the text have `{expr}` placeholders (beyond `{value}`)?
pub fn has_placeholders(s: &str) -> bool {
    let mut rest = s;
    while let Some(i) = rest.find('{') {
        let tail = &rest[i..];
        if tail.starts_with("{{") {
            rest = &tail[2..];
            continue;
        }
        let Some(j) = tail.find('}') else { return false };
        if tail[1..j].trim() != "value" && Expr::parse(split_fmt(&tail[1..j]).0.trim()).is_ok() {
            return true;
        }
        rest = &tail[j + 1..];
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ev(s: &str, t: f64) -> f64 {
        let e = Expr::parse(s).unwrap();
        let mut v = Vars([0.0; NVARS]);
        v.set(Var::T, t);
        e.eval(&v)
    }
    #[test]
    fn arithmetic_and_precedence() {
        assert_eq!(ev("1 + 2 * 3", 0.0), 7.0);
        assert_eq!(ev("-2^2", 0.0), -4.0);
        assert_eq!(ev("2^3^2", 0.0), 512.0);
        assert_eq!(ev("2^-1", 0.0), 0.5);
        assert_eq!(ev("(1 + 2) * 3", 0.0), 9.0);
        assert_eq!(ev("7 % 3", 0.0), 1.0);
        assert_eq!(ev("-7 % 3", 0.0), 2.0);
        assert_eq!(ev("t > 1 ? 10 : 20", 2.0), 10.0);
        assert_eq!(ev("t > 1 ? 10 : t > 0.5 ? 5 : 1", 0.7), 5.0);
        assert_eq!(ev("960 - 0.5*980*t^2", 1.0), 470.0);
        assert!((ev("sin(pi/2)", 0.0) - 1.0).abs() < 1e-12);
        assert_eq!(ev("clamp(5, 0, 2)", 0.0), 2.0);
        assert_eq!(ev("max(1, 7, 3)", 0.0), 7.0);
        assert_eq!(ev("lerp(0, 100, 0.25)", 0.0), 25.0);
        assert_eq!(ev("step(0.5, t)", 0.6), 1.0);
        assert_eq!(ev("1e3 + .5", 0.0), 1000.5);
        assert_eq!(ev("rand(3)", 0.0), ev("rand(3)", 9.0));
        assert_ne!(ev("rand(3)", 0.0), ev("rand(4)", 0.0));
        let n = ev("noise(t*3.3, 2.1)", 0.4);
        assert!(n.abs() <= 1.0);
        assert_eq!(ev("noise(3)", 0.0), ev("noise(3)", 0.0));
    }
    #[test]
    fn errors_have_positions() {
        let e = Expr::parse("1 + foo(2)").unwrap_err();
        assert_eq!(e.pos, 4);
        let e = Expr::parse("sin(t").unwrap_err();
        assert_eq!(e.pos, 5);
        let e = Expr::parse("1 + * 2").unwrap_err();
        assert_eq!(e.pos, 4);
        assert!(Expr::parse("sin(1, 2)").is_err());
        assert!(Expr::parse("q + 1").unwrap_err().msg.contains("unknown name"));
        assert!(e.marked("1 + * 2").contains("    ^"));
    }
    #[test]
    fn text_placeholders() {
        with_scope(Scope { layer_in: 1.0, ..Default::default() }, || {
            assert_eq!(subst_text("{floor(lerp(0,100,lt/2)):03}%", 2.0), "050%");
            assert_eq!(subst_text("{{literal}} {value} {1+1}", 0.0), "{literal} {value} 2");
            assert_eq!(subst_text("{t:.2}", 1.0), "1.00");
            assert_eq!(subst_text("{1234567:,}", 0.0), "1,234,567");
            assert_eq!(subst_text("not {an expr here}", 0.0), "not {an expr here}");
            assert_eq!(subst_text("{t > 1 ? 1 : 2}", 3.0), "1");
        });
        assert_eq!(format_num(-3.0, "03"), "-03");
        assert_eq!(format_num(2.5, ""), "2.5");
        assert!(has_placeholders("{t}") && !has_placeholders("{value}"));
    }
}

// ---------------------------------------------------------------------------
// numpy's default_rng (SeedSequence + PCG64), so per-frame jitter ported from
// the Python kits lands on the same numbers.

/// numpy's `default_rng(seed)` bit generator: PCG64 seeded through SeedSequence.
#[derive(Clone, Copy, Debug)]
pub struct NpRng {
    state: u128,
    inc: u128,
}

const PCG_MULT: u128 = (2549297995355413924u128 << 64) + 4865540595714422341u128;

impl NpRng {
    pub fn new(seed: u64) -> NpRng {
        const INIT_A: u32 = 0x43b0d7e5;
        const MULT_A: u32 = 0x931e8875;
        const INIT_B: u32 = 0x8b51f9dd;
        const MULT_B: u32 = 0x58f38ded;
        const MIX_L: u32 = 0xca01f9dd;
        const MIX_R: u32 = 0x4973f715;
        let hashmix = |v: u32, h: &mut u32| {
            let mut v = v ^ *h;
            *h = h.wrapping_mul(MULT_A);
            v = v.wrapping_mul(*h);
            v ^ (v >> 16)
        };
        let mix = |x: u32, y: u32| {
            let r = MIX_L.wrapping_mul(x).wrapping_sub(MIX_R.wrapping_mul(y));
            r ^ (r >> 16)
        };
        // the seed as little-endian 32-bit words
        let entropy: Vec<u32> = if seed >> 32 == 0 { vec![seed as u32] } else { vec![seed as u32, (seed >> 32) as u32] };
        let mut pool = [0u32; 4];
        let mut h = INIT_A;
        for i in 0..4 {
            pool[i] = hashmix(entropy.get(i).copied().unwrap_or(0), &mut h);
        }
        for s in 0..4 {
            for d in 0..4 {
                if s != d {
                    pool[d] = mix(pool[d], hashmix(pool[s], &mut h));
                }
            }
        }
        for e in entropy.iter().skip(4) {
            for d in 0..4 {
                pool[d] = mix(pool[d], hashmix(*e, &mut h));
            }
        }
        // generate_state(4, uint64)
        let mut hb = INIT_B;
        let mut words = [0u32; 8];
        for (i, w) in words.iter_mut().enumerate() {
            let mut v = pool[i % 4] ^ hb;
            hb = hb.wrapping_mul(MULT_B);
            v = v.wrapping_mul(hb);
            *w = v ^ (v >> 16);
        }
        let st: Vec<u64> = (0..4).map(|k| words[2 * k] as u64 | (words[2 * k + 1] as u64) << 32).collect();
        let initstate = (st[0] as u128) << 64 | st[1] as u128;
        let initseq = (st[2] as u128) << 64 | st[3] as u128;
        let inc = (initseq << 1) | 1;
        let mut state: u128 = 0;
        state = state.wrapping_mul(PCG_MULT).wrapping_add(inc);
        state = state.wrapping_add(initstate);
        state = state.wrapping_mul(PCG_MULT).wrapping_add(inc);
        NpRng { state, inc }
    }
    /// `bit_generator.random_raw()`.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_mul(PCG_MULT).wrapping_add(self.inc);
        let x = ((self.state >> 64) as u64) ^ (self.state as u64);
        x.rotate_right((self.state >> 122) as u32)
    }
    /// `random()`: uniform in [0, 1).
    pub fn next_double(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / 9007199254740992.0)
    }
    /// Skip `delta` 64-bit outputs (PCG jump-ahead, O(log delta); numpy's `advance`).
    pub fn advance(&mut self, mut delta: u128) {
        let (mut cur_mult, mut cur_plus) = (PCG_MULT, self.inc);
        let (mut acc_mult, mut acc_plus) = (1u128, 0u128);
        while delta > 0 {
            if delta & 1 == 1 {
                acc_mult = acc_mult.wrapping_mul(cur_mult);
                acc_plus = acc_plus.wrapping_mul(cur_mult).wrapping_add(cur_plus);
            }
            cur_plus = cur_mult.wrapping_add(1).wrapping_mul(cur_plus);
            cur_mult = cur_mult.wrapping_mul(cur_mult);
            delta >>= 1;
        }
        self.state = acc_mult.wrapping_mul(self.state).wrapping_add(acc_plus);
    }
    /// `standard_normal()`: numpy's ziggurat on doubles (draws a variable
    /// number of outputs, so the k-th normal needs the k before it).
    pub fn next_normal(&mut self) -> f64 {
        use crate::npzig::{FI_BITS, KI, WI_BITS};
        const R: f64 = 3.6541528853610087963519472518;
        const INV_R: f64 = 0.27366123732975827203338247596;
        loop {
            let r = self.next_u64();
            let idx = (r & 0xff) as usize;
            let r = r >> 8;
            let sign = r & 1;
            let rabs = (r >> 1) & 0x000f_ffff_ffff_ffff;
            let mut x = rabs as f64 * f64::from_bits(WI_BITS[idx]);
            if sign & 1 == 1 {
                x = -x;
            }
            if rabs < KI[idx] {
                return x;
            }
            if idx == 0 {
                loop {
                    let xx = -INV_R * (-self.next_double()).ln_1p();
                    let yy = -(-self.next_double()).ln_1p();
                    if yy + yy > xx * xx {
                        return if (rabs >> 8) & 1 == 1 { -(R + xx) } else { R + xx };
                    }
                }
            } else {
                let (f0, f1) = (f64::from_bits(FI_BITS[idx - 1]), f64::from_bits(FI_BITS[idx]));
                if (f0 - f1) * self.next_double() + f1 < (-0.5 * x * x).exp() {
                    return x;
                }
            }
        }
    }
}

/// The first `n` values of `np.random.default_rng(seed).random()` (uniform 0..1).
pub fn np_uniforms(seed: u64, n: usize) -> Vec<f64> {
    let mut r = NpRng::new(seed);
    (0..n).map(|_| r.next_double()).collect()
}

/// `np.random.default_rng(seed).random(k + 1)[k]`, for any k (jumps ahead).
pub fn np_uniform_at(seed: u64, k: u64) -> f64 {
    thread_local! {
        static INIT: std::cell::RefCell<std::collections::HashMap<u64, NpRng>> = Default::default();
    }
    let mut r = INIT.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() > 256 {
            c.clear();
        }
        *c.entry(seed).or_insert_with(|| NpRng::new(seed))
    });
    r.advance(k as u128);
    r.next_double()
}

/// Most normals kept per seed (`npnormal` indexes past this give NaN).
pub const NP_NORMAL_MAX: u64 = 1 << 25;

/// `np.random.default_rng(seed).standard_normal(k + 1)[k]`. The draws are
/// generated in order and kept per seed (a few seeds at a time).
pub fn np_normal_at(seed: u64, k: u64) -> f64 {
    if k >= NP_NORMAL_MAX {
        return f64::NAN;
    }
    thread_local! {
        static NORMALS: std::cell::RefCell<std::collections::HashMap<u64, (NpRng, Vec<f64>)>> = Default::default();
    }
    NORMALS.with(|c| {
        let mut c = c.borrow_mut();
        if !c.contains_key(&seed) && c.len() >= 8 {
            c.clear();
        }
        let (r, v) = c.entry(seed).or_insert_with(|| (NpRng::new(seed), vec![]));
        while v.len() as u64 <= k {
            v.push(r.next_normal());
        }
        v[k as usize]
    })
}

#[cfg(test)]
mod np_tests {
    #[test]
    fn matches_numpy_default_rng() {
        // python: np.random.default_rng(s).random(3)
        let cases: &[(u64, [f64; 3])] = NP_CASES;
        for (s, want) in cases {
            let got = super::np_uniforms(*s, 3);
            for k in 0..3 {
                assert!((got[k] - want[k]).abs() < 1e-15, "seed {s}: {got:?} vs {want:?}");
            }
        }
    }
    const NP_CASES: &[(u64, [f64; 3])] = &[
        (0, [0.6369616873214543, 0.2697867137638703, 0.04097352393619469]),
        (1, [0.5118216247002567, 0.9504636963259353, 0.14415961271963373]),
        (3, [0.08564916714362436, 0.2368105065960997, 0.8012744652063969]),
        (11, [0.12857020276919962, 0.49927786244011496, 0.6014983576233575]),
        (42, [0.7739560485559633, 0.4388784397520523, 0.8585979199113825]),
        (123, [0.6823518632481435, 0.053821018802222675, 0.22035987277261138]),
        (4294967301, [0.7742041803738812, 0.47072268318809307, 0.6958803443421149]),
    ];
}

// ---------------------------------------------------------------------------
// component parameters (`p.key`)

thread_local! {
    static PARAMS: std::cell::RefCell<Arc<std::collections::HashMap<String, f64>>> = std::cell::RefCell::new(Arc::new(Default::default()));
}

/// A parameter's numeric value (colors: 0; unknown: NaN, which shows up as
/// nothing drawn rather than a wrong number).
pub fn param(k: &str) -> f64 {
    PARAMS.with(|p| p.borrow().get(k).copied().unwrap_or(f64::NAN))
}

/// Are no `p.` values set (outside any component)?
pub fn params_unset() -> bool {
    PARAMS.with(|p| p.borrow().is_empty())
}

/// Evaluate `f` with these `p.` values.
pub fn with_params<R>(p: Arc<std::collections::HashMap<String, f64>>, f: impl FnOnce() -> R) -> R {
    let old = PARAMS.with(|c| c.replace(p));
    let r = f();
    PARAMS.with(|c| *c.borrow_mut() = old);
    r
}

/// The `p.` names an expression reads.
pub fn params_used(src: &str) -> Vec<String> {
    fn walk(n: &Node, out: &mut Vec<String>) {
        match n {
            Node::Param(k) => out.push(k.clone()),
            Node::Neg(a) | Node::Not(a) => walk(a, out),
            Node::Bin(_, a, b) => {
                walk(a, out);
                walk(b, out);
            }
            Node::Cond(a, b, c) => {
                walk(a, out);
                walk(b, out);
                walk(c, out);
            }
            Node::Call(_, a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = vec![];
    if let Ok(e) = Expr::parse(src) {
        walk(&e.root, &mut out);
    }
    out
}
