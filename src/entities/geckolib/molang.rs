//! The Molang animations use: numbers, `query.*` and `variable.*` names,
//! arithmetic, comparisons, `&&` `||` `!`, `?:`, `??`, `math.*` (trig in
//! degrees, as Bedrock's), and `;`-separated statements with `v.x = ...`
//! and `return`. Unknown names read 0, so a bad expression draws the rest
//! pose rather than nothing.

use std::collections::HashMap;

/// What an expression reads besides its own variables.
#[derive(Clone, Copy, Debug, Default)]
pub struct Queries {
    /// Seconds into the playing animation.
    pub anim_time: f32,
    /// Seconds since the entity appeared.
    pub life_time: f32,
    /// Horizontal speed, blocks per second.
    pub ground_speed: f32,
    /// `walkAnimation.position()` / `.speed()`.
    pub limb_swing: f32,
    pub limb_swing_amount: f32,
    /// Look relative to the body, degrees (`netHeadYaw`, pitch).
    pub head_y_rotation: f32,
    pub head_x_rotation: f32,
    pub yaw_speed: f32,
    pub is_in_water: bool,
    pub is_on_fire: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Num(f32),
    /// A full lower-case name (`query.anim_time`, `variable.x`).
    Name(String),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Bin(Op, Box<Expr>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    And,
    Or,
    Coalesce,
}

#[derive(Clone, Debug, PartialEq)]
enum Stmt {
    Set(String, Expr),
    Return(Expr),
    Value(Expr),
}

/// A parsed expression or statement list.
#[derive(Clone, Debug, PartialEq)]
pub struct Program(Vec<Stmt>);

impl Program {
    /// `None` when it doesn't parse.
    pub fn parse(src: &str) -> Option<Program> {
        let tokens = tokens(&src.to_ascii_lowercase())?;
        let mut p = Parser { t: &tokens, i: 0 };
        let mut stmts = Vec::new();
        while p.i < p.t.len() {
            if p.eat(&Tok::Semi) {
                continue;
            }
            stmts.push(p.stmt()?);
            if p.i < p.t.len() && !p.eat(&Tok::Semi) {
                return None;
            }
        }
        Some(Program(stmts))
    }

    /// The value: a `return`'s, else a single expression's, else 0.
    pub fn eval(&self, q: &Queries) -> f32 {
        let mut vars = HashMap::new();
        let mut last = 0.0;
        for s in &self.0 {
            match s {
                Stmt::Set(name, e) => {
                    let v = eval(e, q, &vars);
                    vars.insert(name.clone(), v);
                }
                Stmt::Return(e) => return eval(e, q, &vars),
                Stmt::Value(e) => last = eval(e, q, &vars),
            }
        }
        // Bedrock: a lone expression is its value; statements need `return`.
        if self.0.len() == 1 { last } else { 0.0 }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f32),
    Name(String),
    Sym(&'static str),
    Semi,
}

fn tokens(s: &str) -> Option<Vec<Tok>> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i] as char;
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() || (c == '.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let start = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            out.push(Tok::Num(s[start..i].parse().ok()?));
            // `1.5f`, as Java-minded authors write.
            if i < b.len() && b[i] == b'f' {
                i += 1;
            }
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.') {
                i += 1;
            }
            out.push(Tok::Name(full_name(&s[start..i])));
        } else if c == ';' {
            out.push(Tok::Semi);
            i += 1;
        } else {
            let two = s.get(i..i + 2).unwrap_or("");
            let sym = ["<=", ">=", "==", "!=", "&&", "||", "??"]
                .into_iter()
                .find(|&t| t == two);
            if let Some(sym) = sym {
                out.push(Tok::Sym(sym));
                i += 2;
            } else {
                let one = [
                    "+", "-", "*", "/", "(", ")", ",", "?", ":", "<", ">", "!", "=",
                ]
                .into_iter()
                .find(|t| t.as_bytes()[0] == b[i])?;
                out.push(Tok::Sym(one));
                i += 1;
            }
        }
    }
    Some(out)
}

/// `q.` `v.` `t.` `c.` `m.` spelled out.
fn full_name(name: &str) -> String {
    for (short, long) in [
        ("q.", "query."),
        ("v.", "variable."),
        ("t.", "variable."),
        ("temp.", "variable."),
        ("c.", "context."),
        ("m.", "math."),
    ] {
        if let Some(rest) = name.strip_prefix(short) {
            return format!("{long}{rest}");
        }
    }
    name.to_owned()
}

struct Parser<'a> {
    t: &'a [Tok],
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }

    fn eat(&mut self, t: &Tok) -> bool {
        let hit = self.peek() == Some(t);
        if hit {
            self.i += 1;
        }
        hit
    }

    fn sym(&mut self, s: &'static str) -> bool {
        self.eat(&Tok::Sym(s))
    }

    fn stmt(&mut self) -> Option<Stmt> {
        if self.peek() == Some(&Tok::Name("return".into())) {
            self.i += 1;
            return Some(Stmt::Return(self.expr()?));
        }
        if let (Some(Tok::Name(n)), Some(Tok::Sym("="))) = (self.peek(), self.t.get(self.i + 1)) {
            let n = n.clone();
            self.i += 2;
            return Some(Stmt::Set(n, self.expr()?));
        }
        Some(Stmt::Value(self.expr()?))
    }

    fn expr(&mut self) -> Option<Expr> {
        let c = self.binary(0)?;
        if !self.sym("?") {
            return Some(c);
        }
        let yes = self.expr()?;
        // `a ? b` alone is 0 when `a` is false.
        let no = if self.sym(":") {
            self.expr()?
        } else {
            Expr::Num(0.0)
        };
        Some(Expr::Cond(Box::new(c), Box::new(yes), Box::new(no)))
    }

    /// Binary operators by precedence, loosest first.
    fn binary(&mut self, level: usize) -> Option<Expr> {
        const LEVELS: &[&[(&str, Op)]] = &[
            &[("??", Op::Coalesce)],
            &[("||", Op::Or)],
            &[("&&", Op::And)],
            &[("==", Op::Eq), ("!=", Op::Ne)],
            &[("<=", Op::Le), (">=", Op::Ge), ("<", Op::Lt), (">", Op::Gt)],
            &[("+", Op::Add), ("-", Op::Sub)],
            &[("*", Op::Mul), ("/", Op::Div)],
        ];
        let Some(ops) = LEVELS.get(level) else {
            return self.unary();
        };
        let mut left = self.binary(level + 1)?;
        'outer: loop {
            for (s, op) in *ops {
                if self.sym(s) {
                    let right = self.binary(level + 1)?;
                    left = Expr::Bin(*op, Box::new(left), Box::new(right));
                    continue 'outer;
                }
            }
            return Some(left);
        }
    }

    fn unary(&mut self) -> Option<Expr> {
        if self.sym("-") {
            return Some(Expr::Neg(Box::new(self.unary()?)));
        }
        if self.sym("+") {
            return self.unary();
        }
        if self.sym("!") {
            return Some(Expr::Not(Box::new(self.unary()?)));
        }
        match self.peek()?.clone() {
            Tok::Num(n) => {
                self.i += 1;
                Some(Expr::Num(n))
            }
            Tok::Name(n) => {
                self.i += 1;
                if !self.sym("(") {
                    return Some(Expr::Name(n));
                }
                let mut args = Vec::new();
                if !self.sym(")") {
                    loop {
                        args.push(self.expr()?);
                        if self.sym(")") {
                            break;
                        }
                        if !self.sym(",") {
                            return None;
                        }
                    }
                }
                Some(Expr::Call(n, args))
            }
            Tok::Sym("(") => {
                self.i += 1;
                let e = self.expr()?;
                self.sym(")").then_some(e)
            }
            _ => None,
        }
    }
}

fn truth(v: f32) -> f32 {
    if v != 0.0 { 1.0 } else { 0.0 }
}

fn eval(e: &Expr, q: &Queries, vars: &HashMap<String, f32>) -> f32 {
    let ev = |e: &Expr| eval(e, q, vars);
    match e {
        Expr::Num(n) => *n,
        Expr::Name(n) => name(n, q, vars),
        Expr::Neg(e) => -ev(e),
        Expr::Not(e) => 1.0 - truth(ev(e)),
        Expr::Cond(c, a, b) => {
            if ev(c) != 0.0 {
                ev(a)
            } else {
                ev(b)
            }
        }
        Expr::Bin(op, a, b) => {
            let (x, y) = (ev(a), ev(b));
            let bool_of = |b: bool| if b { 1.0 } else { 0.0 };
            match op {
                Op::Add => x + y,
                Op::Sub => x - y,
                Op::Mul => x * y,
                Op::Div if y == 0.0 => 0.0,
                Op::Div => x / y,
                Op::Lt => bool_of(x < y),
                Op::Gt => bool_of(x > y),
                Op::Le => bool_of(x <= y),
                Op::Ge => bool_of(x >= y),
                Op::Eq => bool_of(x == y),
                Op::Ne => bool_of(x != y),
                Op::And => bool_of(x != 0.0 && y != 0.0),
                Op::Or => bool_of(x != 0.0 || y != 0.0),
                // Names always have a value here, so the left side wins.
                Op::Coalesce => x,
            }
        }
        Expr::Call(f, args) => {
            let a: Vec<f32> = args.iter().map(ev).collect();
            call(f, &a)
        }
    }
}

fn name(n: &str, q: &Queries, vars: &HashMap<String, f32>) -> f32 {
    let b = |v: bool| if v { 1.0 } else { 0.0 };
    match n {
        "math.pi" => std::f32::consts::PI,
        "query.anim_time" => q.anim_time,
        "query.life_time" => q.life_time,
        "query.ground_speed" => q.ground_speed,
        // Bedrock: the walk cycle's speed as a 0..1 fraction.
        "query.modified_move_speed" | "query.limb_swing_amount" => q.limb_swing_amount,
        "query.limb_swing" | "query.modified_distance_moved" => q.limb_swing,
        "query.head_y_rotation" => q.head_y_rotation,
        "query.head_x_rotation" | "query.target_x_rotation" => q.head_x_rotation,
        "query.target_y_rotation" => q.head_y_rotation,
        "query.yaw_speed" => q.yaw_speed,
        "query.is_in_water" | "query.is_in_water_or_rain" => b(q.is_in_water),
        "query.is_on_fire" => b(q.is_on_fire),
        "query.is_on_ground" | "query.is_alive" => 1.0,
        "query.health" | "query.max_health" => 20.0,
        _ => vars.get(n).copied().unwrap_or(0.0),
    }
}

fn call(f: &str, a: &[f32]) -> f32 {
    let arg = |i: usize| a.get(i).copied().unwrap_or(0.0);
    let (x, y, z) = (arg(0), arg(1), arg(2));
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    match f.strip_prefix("math.").unwrap_or(f) {
        "abs" => x.abs(),
        "sin" => x.to_radians().sin(),
        "cos" => x.to_radians().cos(),
        "asin" => x.asin().to_degrees(),
        "acos" => x.acos().to_degrees(),
        "atan" => x.atan().to_degrees(),
        "atan2" => x.atan2(y).to_degrees(),
        "clamp" => x.max(y).min(z),
        "lerp" => lerp(x, y, z),
        "lerprotate" => {
            let d = (y - x + 180.0).rem_euclid(360.0) - 180.0;
            x + d * z
        }
        "inverse_lerp" if x != y => (z - x) / (y - x),
        "hermite_blend" => 3.0 * x * x - 2.0 * x * x * x,
        "min" => x.min(y),
        "max" => x.max(y),
        "floor" => x.floor(),
        "ceil" => x.ceil(),
        "round" => x.round(),
        "trunc" => x.trunc(),
        "sqrt" => x.max(0.0).sqrt(),
        "pow" => x.powf(y),
        "exp" => x.exp(),
        "ln" if x > 0.0 => x.ln(),
        "mod" if y != 0.0 => x % y,
        "sign" => x.signum(),
        // shortcut: random calls give their range's middle, so poses
        // don't jitter; seed them per entity if a mod needs the spread.
        "random" | "random_integer" => (x + y) / 2.0,
        "die_roll" | "die_roll_integer" => x * (y + z) / 2.0,
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &str, q: &Queries) -> f32 {
        Program::parse(src).unwrap().eval(q)
    }

    #[test]
    fn arithmetic_trig_and_queries() {
        let q = Queries {
            anim_time: 0.25,
            ..Queries::default()
        };
        assert_eq!(run("1 + 2 * 3", &q), 7.0);
        assert_eq!(run("-(1 + 2) * 2", &q), -6.0);
        // Degrees, as Bedrock's math.sin.
        assert!((run("math.sin(q.anim_time * 360) * 5", &q) - 5.0).abs() < 1e-4);
        assert!((run("Math.Cos(180)", &q) + 1.0).abs() < 1e-5);
        assert_eq!(run("math.clamp(5, 0, 2)", &q), 2.0);
        assert_eq!(run("math.lerp(0, 10, 0.5)", &q), 5.0);
        assert_eq!(run("variable.unset + 1", &q), 1.0);
        assert_eq!(run("q.anim_time > 0.2 ? 3 : 4", &q), 3.0);
        assert_eq!(run("0 ? 3", &q), 0.0);
        assert_eq!(run("1 && 0 || 1", &q), 1.0);
        assert_eq!(run("2.5f", &q), 2.5);
    }

    #[test]
    fn statements_and_returns() {
        let q = Queries::default();
        assert_eq!(run("v.a = 2; v.b = v.a * 3; return v.b + 1;", &q), 7.0);
        assert_eq!(run("t.x = 4; t.x", &q), 0.0);
        assert!(Program::parse("1 +").is_none());
        assert!(Program::parse("math.sin(1").is_none());
    }
}
