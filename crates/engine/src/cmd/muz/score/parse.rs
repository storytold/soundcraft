use super::{Budget, Rat, Res, Val};
use std::{collections::BTreeMap, rc::Rc};

#[derive(Clone, Debug, PartialEq)]
enum Kind<'a> {
    Id(&'a str),
    Num(Rat, bool),
    Str(String),
    P(char),
    Pair(&'a str),
    End,
}
struct Tok<'a> {
    at: usize,
    k: Kind<'a>,
}
fn where_at(s: &str, at: usize, msg: impl std::fmt::Display) -> String {
    let prefix = &s[..at];
    let line = prefix.bytes().filter(|b| *b == b'\n').count() + 1;
    let col = prefix.rsplit('\n').next().unwrap_or("").chars().count() + 1;
    format!("{line}:{col}: {msg}")
}
fn number(raw: &str) -> Res<(Rat, bool)> {
    let end = raw.find(|c: char| c.is_ascii_alphabetic() || c == '%').unwrap_or(raw.len());
    let x = Rat::parse(&raw[..end])?;
    match &raw[end..] {
        "" => Ok((x, false)),
        "b" => Ok((x, true)),
        "bar" | "bars" => Ok((x.mul(Rat::int(4))?, true)),
        "%" => Ok((x.div(Rat::int(100))?, false)),
        unit => Err(format!("unsupported unit: {unit}")),
    }
}
fn lex(s: &str) -> Res<Vec<Tok<'_>>> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut out = vec![];
    while i < b.len() {
        let at = i;
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if s[i..].starts_with("//") {
            i += s[i..].find('\n').unwrap_or(s.len() - i);
            continue;
        }
        if s[i..].starts_with("/*") {
            i += 2;
            i += s[i..].find("*/").ok_or_else(|| where_at(s, at, "unclosed block comment"))? + 2;
            continue;
        }
        let k = if c.is_ascii_alphabetic() || c == b'_' {
            i += 1;
            while b.get(i).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_') {
                i += 1
            }
            Kind::Id(&s[at..i])
        } else if c.is_ascii_digit() {
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1
            }
            if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
                i += 1;
                while b.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1
                }
            } else if b.get(i) == Some(&b'/') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
                // A fractional beat literal is one quantity. Ordinary arithmetic uses the infix parser.
                let den = i + 1;
                let mut end = den;
                while b.get(end).is_some_and(u8::is_ascii_digit) {
                    end += 1
                }
                if b.get(end) == Some(&b'b') {
                    i = end;
                }
            }
            while b.get(i).is_some_and(u8::is_ascii_alphabetic) {
                i += 1
            }
            if b.get(i) == Some(&b'%') {
                i += 1
            }
            let (value, beats) = number(&s[at..i]).map_err(|e| where_at(s, at, e))?;
            Kind::Num(value, beats)
        } else if c == b'"' || c == b'\'' {
            i += 1;
            let mut value = String::new();
            loop {
                let ch = s[i..].chars().next().ok_or_else(|| where_at(s, at, "unclosed string"))?;
                i += ch.len_utf8();
                if ch as u32 == u32::from(c) {
                    break;
                }
                if ch == '\\' {
                    let escaped = s[i..].chars().next().ok_or_else(|| where_at(s, at, "incomplete escape"))?;
                    i += escaped.len_utf8();
                    value.push(match escaped {
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        '\\' | '\'' | '"' => escaped,
                        _ => return Err(where_at(s, i - escaped.len_utf8(), "unsupported string escape")),
                    });
                } else {
                    value.push(ch);
                }
            }
            Kind::Str(value)
        } else if matches!(c, b'=' | b'!' | b'<' | b'>') && b.get(i + 1) == Some(&b'=') {
            i += 2;
            Kind::Pair(&s[at..i])
        } else if b"()[]{},:;.=+-*/<>".contains(&c) {
            i += 1;
            Kind::P(c.into())
        } else {
            return Err(where_at(s, at, "unexpected character"));
        };
        if out.len() >= 16_384 {
            return Err(where_at(s, at, "too many tokens"));
        }
        out.push(Tok { at, k });
    }
    out.push(Tok { at: i, k: Kind::End });
    Ok(out)
}
pub(super) fn program(s: &str, budget: &mut Budget) -> Res<Val> {
    if s.len() > 64 * 1024 {
        return Err("score source exceeds 64 KiB".into());
    }
    let mut p = Parser { tokens: lex(s)?, i: 0 };
    let mut env = Env::default();
    p.root(&mut env, budget).map_err(|(at, e)| where_at(s, at, e))
}
struct Parser<'a> {
    tokens: Vec<Tok<'a>>,
    i: usize,
}
type Diag<T> = Result<T, (usize, String)>;
type Expr<'a> = (usize, Node<'a>);
enum Node<'a> {
    Literal(Val),
    Name(&'a str),
    Call(&'a str, Vec<Expr<'a>>),
    Method(Box<Expr<'a>>, &'a str, Vec<Expr<'a>>),
    Array(Vec<Expr<'a>>),
    Object(Vec<(String, Expr<'a>)>),
    Neg(Box<Expr<'a>>),
    Op(Box<Expr<'a>>, &'a str, Box<Expr<'a>>),
}
#[derive(Clone, Default)]
struct Env<'a> {
    vars: BTreeMap<&'a str, Val>,
    funcs: BTreeMap<&'a str, Rc<Func<'a>>>,
}
struct Func<'a> {
    params: Vec<&'a str>,
    body: Expr<'a>,
    scope: Env<'a>,
}
impl<'a> Parser<'a> {
    fn here(&self) -> &Kind<'a> {
        &self.tokens[self.i].k
    }
    fn bump(&mut self) -> Kind<'a> {
        let v = self.here().clone();
        if v != Kind::End {
            self.i += 1;
        }
        v
    }
    fn eat(&mut self, c: char) -> bool {
        if *self.here() == Kind::P(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, c: char) -> Res<()> {
        if self.eat(c) { Ok(()) } else { Err(format!("expected '{c}'")) }
    }
    fn id(&mut self) -> Res<&'a str> {
        if let Kind::Id(s) = self.here() {
            let s = *s;
            self.i += 1;
            Ok(s)
        } else {
            Err("expected an identifier".into())
        }
    }
    fn root(&mut self, env: &mut Env<'a>, budget: &mut Budget) -> Diag<Val> {
        loop {
            let at = self.tokens[self.i].at;
            let loc = |e: String| (at, e);
            if env.vars.len() + env.funcs.len() > 128 {
                return Err(loc("too many bindings".into()));
            }
            match self.here() {
                Kind::Id("let" | "fn") => {
                    let function = self.bump() == Kind::Id("fn");
                    let name = self.id().map_err(loc)?;
                    if env.vars.contains_key(name) || env.funcs.contains_key(name) {
                        return Err(loc(format!("duplicate binding: {name}")));
                    }
                    if function {
                        self.expect('(').map_err(loc)?;
                        let mut params = vec![];
                        while !self.eat(')') {
                            let arg = self.id().map_err(loc)?;
                            if params.len() >= 12 || params.contains(&arg) {
                                return Err(loc("too many or duplicate parameters".into()));
                            }
                            params.push(arg);
                            if !self.eat(',') {
                                self.expect(')').map_err(loc)?;
                                break;
                            }
                        }
                        self.expect('=').map_err(loc)?;
                        let body = self.expression()?;
                        self.expect(';').map_err(loc)?;
                        let f = Rc::new(Func { params, body, scope: env.clone() });
                        env.funcs.insert(name, f);
                    } else {
                        self.expect('=').map_err(loc)?;
                        let expr = self.expression()?;
                        self.expect(';').map_err(loc)?;
                        env.vars.insert(name, eval(&expr, env, budget, 0)?);
                    }
                }
                Kind::Id("assert") => {
                    self.i += 1;
                    self.expect('(').map_err(loc)?;
                    let expr = self.expression()?;
                    self.expect(')').map_err(loc)?;
                    self.expect(';').map_err(loc)?;
                    if !matches!(eval(&expr, env, budget, 0)?, Val::Bool(true)) {
                        return Err(loc("score assertion failed".into()));
                    }
                }
                _ => break,
            }
        }
        let expr = self.expression()?;
        self.eat(';');
        if *self.here() != Kind::End {
            return Err((self.tokens[self.i].at, "unexpected text after final expression".into()));
        }
        eval(&expr, env, budget, 0)
    }
    fn expression(&mut self) -> Diag<Expr<'a>> {
        self.expr(0, 0).map_err(|e| (self.tokens[self.i].at, e))
    }
    fn list(&mut self, d: usize, end: char) -> Res<Vec<Expr<'a>>> {
        let mut items = vec![];
        while !self.eat(end) {
            items.push(self.expr(d + 1, 0)?);
            if !self.eat(',') {
                self.expect(end)?;
                break;
            }
        }
        Ok(items)
    }
    fn expr(&mut self, d: usize, min: u8) -> Res<Expr<'a>> {
        if d > 48 {
            return Err("expression nested too deeply".into());
        }
        let at = self.tokens[self.i].at;
        let mut v = match self.bump() {
            Kind::Id(id) => {
                if self.eat('(') {
                    Node::Call(id, self.list(d, ')')?)
                } else {
                    Node::Name(id)
                }
            }
            Kind::Num(value, beats) => Node::Literal(Val::Num(value, beats)),
            Kind::Str(s) => Node::Literal(Val::Str(s.into())),
            Kind::P('(') => {
                let (_, v) = self.expr(d + 1, 0)?;
                self.expect(')')?;
                v
            }
            Kind::P('[') => Node::Array(self.list(d, ']')?),
            Kind::P('{') => {
                let mut fields = vec![];
                while !self.eat('}') {
                    if fields.len() >= 128 {
                        return Err("too many record fields".into());
                    }
                    let name = match self.bump() {
                        Kind::Id(s) => s.to_owned(),
                        Kind::Str(s) => s,
                        _ => return Err("expected field name".into()),
                    };
                    if fields.iter().any(|(k, _)| k == &name) {
                        return Err(format!("duplicate field: {name}"));
                    }
                    self.expect(':')?;
                    fields.push((name, self.expr(d + 1, 0)?));
                    if !self.eat(',') {
                        self.expect('}')?;
                        break;
                    }
                }
                Node::Object(fields)
            }
            Kind::P('-') => Node::Neg(Box::new(self.expr(d + 1, 4)?)),
            _ => return Err("expected a score expression".into()),
        };
        let mut chain = 0;
        while self.eat('.') {
            let name = self.id()?;
            let args = if name == "span" && *self.here() != Kind::P('(') {
                vec![]
            } else {
                self.expect('(')?;
                self.list(d, ')')?
            };
            chain += 1;
            if chain > 48 {
                return Err("expression chain too long".into());
            }
            v = Node::Method(Box::new((at, v)), name, args);
        }
        loop {
            let (op, prec) = match self.here() {
                Kind::P('+') => ("+", 2),
                Kind::P('-') => ("-", 2),
                Kind::P('*') => ("*", 3),
                Kind::P('/') => ("/", 3),
                Kind::P('<') => ("<", 1),
                Kind::P('>') => (">", 1),
                Kind::Pair(op) => (*op, 1),
                _ => break,
            };
            if prec < min {
                break;
            }
            self.i += 1;
            chain += 1;
            if chain > 48 {
                return Err("expression chain too long".into());
            }
            v = Node::Op(Box::new((at, v)), op, Box::new(self.expr(d + 1, prec + 1)?));
        }
        Ok((at, v))
    }
}

fn eval<'a>(expr: &Expr<'a>, env: &Env<'a>, budget: &mut Budget, depth: usize) -> Diag<Val> {
    let (at, node) = expr;
    let loc = |e: String| (*at, e);
    if depth > 64 {
        return Err(loc("score evaluation too deeply nested".into()));
    }
    budget.spend(1).map_err(loc)?;
    let sub = |x: &Expr<'a>, b: &mut Budget| eval(x, env, b, depth + 1);
    let args = |xs: &[Expr<'a>], b: &mut Budget| xs.iter().map(|x| sub(x, b)).collect::<Diag<Vec<_>>>();
    match node {
        Node::Literal(v) => Ok(v.clone()),
        Node::Name(name) => env.vars.get(name).cloned().ok_or_else(|| loc(format!("unknown or unsupported identifier: {name}"))),
        Node::Array(a) => Ok(Val::List(args(a, budget)?.into())),
        Node::Object(pairs) => Ok(Val::Record(pairs.iter().map(|(k, x)| Ok((k.clone(), sub(x, budget)?))).collect::<Diag<Vec<_>>>()?.into())),
        Node::Call(name, xs) => {
            let values = args(xs, budget)?;
            if let Some(f) = env.funcs.get(name) {
                super::arity(&values, f.params.len(), name).map_err(loc)?;
                budget.spend(f.scope.vars.len() + f.scope.funcs.len()).map_err(loc)?;
                let mut local = f.scope.clone();
                for (p, v) in f.params.iter().zip(values) {
                    local.vars.insert(p, v);
                }
                eval(&f.body, &local, budget, depth + 1)
            } else {
                budget.call(name, &values).map_err(loc)
            }
        }
        Node::Method(obj, name, xs) => {
            let v = sub(obj, budget)?;
            let args = args(xs, budget)?;
            if *name == "span" && args.is_empty() {
                Ok(Val::Num(v.pat().map_err(loc)?.span, true))
            } else {
                budget.method(&v, name, &args).map_err(loc)
            }
        }
        Node::Neg(x) => {
            let Val::Num(n, u) = sub(x, budget)? else { return Err(loc("expected a number after '-'".into())) };
            Ok(Val::Num(n.neg().map_err(loc)?, u))
        }
        Node::Op(l, op, r) => {
            let (Val::Num(a, au), Val::Num(b, bu)) = (sub(l, budget)?, sub(r, budget)?) else {
                return Err(loc("numeric operator requires numbers".into()));
            };
            let (n, unit) = match *op {
                "==" => return Ok(Val::Bool(au == bu && a == b)),
                "!=" => return Ok(Val::Bool(au != bu || a != b)),
                "<" | "<=" | ">" | ">=" if au == bu => {
                    return Ok(Val::Bool(match *op {
                        "<" => a.lt(b),
                        "<=" => !b.lt(a),
                        ">" => b.lt(a),
                        _ => !a.lt(b),
                    }));
                }
                "+" if au == bu => (a.add(b), bu),
                "-" if au == bu => (a.sub(b), bu),
                "*" if !(au && bu) => (a.mul(b), au || bu),
                "/" if au || !bu => (a.div(b), au && !bu),
                _ => return Err(loc("incompatible arithmetic units".into())),
            };
            Ok(Val::Num(n.map_err(loc)?, unit))
        }
    }
}
