// SPDX-License-Identifier: AGPL-3.0-or-later
//! The sandboxed expression language of Methods templates (R3 §5.2; spec §8.8): numbers,
//! names, `+ - * / %`, unary `- + !`, comparisons, `&&` `||` [I] and `?:`. No calls, member
//! access, strings or assignment. Sources are at most 1,024 bytes and nest at most 32 deep;
//! values are f64 and must stay finite. Nothing here panics.
//!
//! The parser compiles a source to flat postfix code with forward-only jumps, and [`eval`]
//! runs it in a loop: no recursion, so the stack use of an evaluation does not grow with the
//! expression, and every instruction runs at most once ([`Expr::cost`]). The parser recurses
//! only through nesting, which `MAX_DEPTH` bounds.

use crate::ids::FormatError;
use std::collections::HashMap;

/// Longest expression source accepted.
pub(crate) const MAX_SOURCE: usize = 1024;
/// Deepest nesting of parentheses, ternaries and unary operators.
pub(crate) const MAX_DEPTH: usize = 32;

/// A parsed expression: postfix code whose jumps only go forward.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Expr {
    code: Vec<Ins>,
}

impl Expr {
    /// The most instructions one evaluation runs (each runs at most once), at least 1.
    pub(crate) fn cost(&self) -> u64 {
        u64::try_from(self.code.len()).unwrap_or(u64::MAX)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Ins {
    /// Push a literal.
    Num(f64),
    /// Push a variable.
    Name(String),
    /// Replace the top value.
    Unary(UnOp),
    /// Replace the top two values (`a` below `b`) with `a op b`.
    Binary(BinOp),
    /// `&&`: when the top is 0, jump keeping it (the result); otherwise drop it.
    And(usize),
    /// `||`: when the top is not 0, jump keeping it (the result); otherwise drop it.
    Or(usize),
    /// Pop the condition of `?:`; jump to the `:` branch when it is 0.
    JumpIfZero(usize),
    /// Skip the `:` branch.
    Jump(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnOp {
    Neg,
    Plus,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Lt,
    Le,
    Gt,
    Ge,
    EqEq,
    Ne,
    AndAnd,
    OrOr,
    Bang,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Name(String),
    Op(Op),
    LParen,
    RParen,
    Question,
    Colon,
}

type R<T> = Result<T, FormatError>;

fn err(msg: &str) -> FormatError {
    FormatError::Template(msg.to_owned())
}

fn tokens(src: &str) -> R<Vec<Tok>> {
    if src.len() > MAX_SOURCE {
        return Err(err("expression too long"));
    }
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while let Some(&c) = b.get(i) {
        match c {
            b' ' | b'\t' | b'\n' | b'\r' => i += 1,
            b'0'..=b'9' | b'.' => {
                let start = i;
                while b.get(i).is_some_and(|c| c.is_ascii_digit() || *c == b'.') {
                    i += 1;
                }
                if b.get(i).is_some_and(|c| *c == b'e' || *c == b'E') {
                    i += 1;
                    if b.get(i).is_some_and(|c| *c == b'+' || *c == b'-') {
                        i += 1;
                    }
                    while b.get(i).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                    }
                }
                let value = src.get(start..i).and_then(|t| t.parse::<f64>().ok());
                match value {
                    Some(v) if v.is_finite() => out.push(Tok::Num(v)),
                    _ => return Err(FormatError::Template(format!("bad number at {start}"))),
                }
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let start = i;
                while b
                    .get(i)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
                {
                    i += 1;
                }
                out.push(Tok::Name(src.get(start..i).unwrap_or_default().to_owned()));
            }
            _ => {
                let (tok, len) = match (src.get(i..i + 3), src.get(i..i + 2), c) {
                    (Some("==="), _, _) => (Tok::Op(Op::EqEq), 3),
                    (Some("!=="), _, _) => (Tok::Op(Op::Ne), 3),
                    (_, Some("<="), _) => (Tok::Op(Op::Le), 2),
                    (_, Some(">="), _) => (Tok::Op(Op::Ge), 2),
                    (_, Some("=="), _) => (Tok::Op(Op::EqEq), 2),
                    (_, Some("!="), _) => (Tok::Op(Op::Ne), 2),
                    (_, Some("&&"), _) => (Tok::Op(Op::AndAnd), 2),
                    (_, Some("||"), _) => (Tok::Op(Op::OrOr), 2),
                    (_, _, b'+') => (Tok::Op(Op::Plus), 1),
                    (_, _, b'-') => (Tok::Op(Op::Minus), 1),
                    (_, _, b'*') => (Tok::Op(Op::Star), 1),
                    (_, _, b'/') => (Tok::Op(Op::Slash), 1),
                    (_, _, b'%') => (Tok::Op(Op::Percent), 1),
                    (_, _, b'<') => (Tok::Op(Op::Lt), 1),
                    (_, _, b'>') => (Tok::Op(Op::Gt), 1),
                    (_, _, b'!') => (Tok::Op(Op::Bang), 1),
                    (_, _, b'(') => (Tok::LParen, 1),
                    (_, _, b')') => (Tok::RParen, 1),
                    (_, _, b'?') => (Tok::Question, 1),
                    (_, _, b':') => (Tok::Colon, 1),
                    _ => {
                        return Err(FormatError::Template(format!(
                            "unexpected character at {i}"
                        )));
                    }
                };
                out.push(tok);
                i += len;
            }
        }
    }
    Ok(out)
}

/// A recursive-descent parser that emits code as it goes. Every production leaves exactly one
/// value on the evaluation stack.
struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    depth: usize,
    code: Vec<Ins>,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn bump(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        self.pos += 1;
        t
    }

    fn enter(&mut self) -> R<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            Err(err("expression nested too deep"))
        } else {
            Ok(())
        }
    }

    /// Emits a jump whose target [`Parser::land`] fills in later; returns its index.
    fn jump(&mut self, ins: fn(usize) -> Ins) -> usize {
        self.code.push(ins(0));
        self.code.len() - 1
    }

    /// Points the jump at `at` to the next instruction, which is always after it.
    fn land(&mut self, at: usize) {
        let here = self.code.len();
        if let Some(Ins::And(to) | Ins::Or(to) | Ins::JumpIfZero(to) | Ins::Jump(to)) =
            self.code.get_mut(at)
        {
            *to = here;
        }
    }

    fn ternary(&mut self) -> R<()> {
        self.enter()?;
        self.or()?;
        if self.peek() == Some(&Tok::Question) {
            self.pos += 1;
            let to_no = self.jump(Ins::JumpIfZero);
            self.ternary()?;
            if self.bump() != Some(Tok::Colon) {
                return Err(err("expected ':'"));
            }
            let to_end = self.jump(Ins::Jump);
            self.land(to_no);
            self.ternary()?;
            self.land(to_end);
        }
        self.depth -= 1;
        Ok(())
    }

    /// A left-associative short-circuit chain (`&&` or `||`).
    fn logic(&mut self, next: fn(&mut Parser) -> R<()>, op: Op, ins: fn(usize) -> Ins) -> R<()> {
        next(self)?;
        while self.peek() == Some(&Tok::Op(op)) {
            self.pos += 1;
            let skip = self.jump(ins);
            next(self)?;
            self.land(skip);
        }
        Ok(())
    }

    fn binary(&mut self, next: fn(&mut Parser) -> R<()>, ops: &[(Op, BinOp)]) -> R<()> {
        next(self)?;
        while let Some(Tok::Op(op)) = self.peek() {
            let Some(&(_, bin)) = ops.iter().find(|(o, _)| o == op) else {
                break;
            };
            self.pos += 1;
            next(self)?;
            self.code.push(Ins::Binary(bin));
        }
        Ok(())
    }

    fn or(&mut self) -> R<()> {
        self.logic(Parser::and, Op::OrOr, Ins::Or)
    }

    fn and(&mut self) -> R<()> {
        self.logic(Parser::equality, Op::AndAnd, Ins::And)
    }

    fn equality(&mut self) -> R<()> {
        self.binary(
            Parser::comparison,
            &[(Op::EqEq, BinOp::Eq), (Op::Ne, BinOp::Ne)],
        )
    }

    fn comparison(&mut self) -> R<()> {
        self.binary(
            Parser::additive,
            &[
                (Op::Lt, BinOp::Lt),
                (Op::Le, BinOp::Le),
                (Op::Gt, BinOp::Gt),
                (Op::Ge, BinOp::Ge),
            ],
        )
    }

    fn additive(&mut self) -> R<()> {
        self.binary(
            Parser::multiplicative,
            &[(Op::Plus, BinOp::Add), (Op::Minus, BinOp::Sub)],
        )
    }

    fn multiplicative(&mut self) -> R<()> {
        self.binary(
            Parser::unary,
            &[
                (Op::Star, BinOp::Mul),
                (Op::Slash, BinOp::Div),
                (Op::Percent, BinOp::Rem),
            ],
        )
    }

    fn unary(&mut self) -> R<()> {
        let op = match self.peek() {
            Some(Tok::Op(Op::Minus)) => UnOp::Neg,
            Some(Tok::Op(Op::Plus)) => UnOp::Plus,
            Some(Tok::Op(Op::Bang)) => UnOp::Not,
            _ => return self.primary(),
        };
        self.pos += 1;
        self.enter()?;
        self.unary()?;
        self.depth -= 1;
        self.code.push(Ins::Unary(op));
        Ok(())
    }

    fn primary(&mut self) -> R<()> {
        match self.bump() {
            Some(Tok::Num(v)) => self.code.push(Ins::Num(v)),
            Some(Tok::Name(_)) if self.peek() == Some(&Tok::LParen) => {
                return Err(err("function calls are not allowed"));
            }
            Some(Tok::Name(n)) => self.code.push(Ins::Name(n)),
            Some(Tok::LParen) => {
                self.ternary()?;
                if self.bump() != Some(Tok::RParen) {
                    return Err(err("expected ')'"));
                }
            }
            _ => return Err(err("expected a value")),
        }
        Ok(())
    }
}

/// Parses one expression.
pub(crate) fn parse(src: &str) -> R<Expr> {
    let mut p = Parser {
        toks: tokens(src)?,
        pos: 0,
        depth: 0,
        code: Vec::new(),
    };
    p.ternary()?;
    if p.pos != p.toks.len() {
        return Err(err("unexpected trailing input"));
    }
    Ok(Expr { code: p.code })
}

fn truth(b: bool) -> f64 {
    if b { 1.0 } else { 0.0 }
}

/// The parser emits balanced code, so this is unreachable; it is an error, not a panic.
fn malformed() -> FormatError {
    err("malformed expression")
}

/// Evaluates `e` with `vars`; every value pushed must be finite. Runs at most `e.cost()`
/// instructions, because every jump goes forward.
#[allow(clippy::float_cmp)] // JavaScript equality on numbers is exact
pub(crate) fn eval(e: &Expr, vars: &HashMap<String, f64>) -> R<f64> {
    let mut stack: Vec<f64> = Vec::with_capacity(8);
    let mut pc = 0usize;
    while let Some(ins) = e.code.get(pc) {
        pc += 1;
        let v = match ins {
            Ins::Num(v) => *v,
            Ins::Name(n) => *vars.get(n).ok_or_else(|| err("unknown name"))?,
            Ins::Unary(op) => {
                let x = stack.pop().ok_or_else(malformed)?;
                match op {
                    UnOp::Neg => -x,
                    UnOp::Plus => x,
                    UnOp::Not => truth(x == 0.0),
                }
            }
            Ins::Binary(op) => {
                let (Some(b), Some(a)) = (stack.pop(), stack.pop()) else {
                    return Err(malformed());
                };
                match op {
                    BinOp::Add => a + b,
                    BinOp::Sub => a - b,
                    BinOp::Mul => a * b,
                    BinOp::Div => a / b,
                    BinOp::Rem => a % b,
                    BinOp::Lt => truth(a < b),
                    BinOp::Le => truth(a <= b),
                    BinOp::Gt => truth(a > b),
                    BinOp::Ge => truth(a >= b),
                    BinOp::Eq => truth(a == b),
                    BinOp::Ne => truth(a != b),
                }
            }
            Ins::And(to) | Ins::Or(to) => {
                let top = *stack.last().ok_or_else(malformed)?;
                if (top == 0.0) == matches!(ins, Ins::And(_)) {
                    pc = *to;
                } else {
                    stack.pop();
                }
                continue;
            }
            Ins::JumpIfZero(to) => {
                if stack.pop().ok_or_else(malformed)? == 0.0 {
                    pc = *to;
                }
                continue;
            }
            Ins::Jump(to) => {
                pc = *to;
                continue;
            }
        };
        if !v.is_finite() {
            return Err(err("value is not finite"));
        }
        stack.push(v);
    }
    match (stack.pop(), stack.is_empty()) {
        (Some(v), true) => Ok(v),
        _ => Err(malformed()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn run(src: &str, vars: &[(&str, f64)]) -> Result<f64, FormatError> {
        let vars: HashMap<String, f64> = vars.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect();
        eval(&parse(src)?, &vars)
    }

    fn msg(r: Result<f64, FormatError>) -> String {
        match r {
            Err(FormatError::Template(m)) => m,
            other => format!("not a template error: {other:?}"),
        }
    }

    #[test]
    fn arithmetic_precedence_and_associativity() {
        for (src, want) in [
            ("1 + 2 * 3", 7.0),
            ("(1 + 2) * 3", 9.0),
            ("10 - 4 - 3", 3.0),
            ("2 * 3 % 4", 2.0),
            ("-2 * -3", 6.0),
            ("+4 / 8", 0.5),
            ("!0 + !5", 1.0),
            ("1 < 2 == 1", 1.0),
            (".5 + 1e3 + 2.5e-1", 1000.75),
            ("3 === 3", 1.0),
            ("3 !== 3", 0.0),
        ] {
            assert_eq!(run(src, &[]).unwrap(), want, "{src}");
        }
    }

    #[test]
    fn ternaries_nest_to_the_right_and_use_names() {
        let r3 = "templateWidth < mobileMaxWidth ? 128 : 64"; // R3 §5.2 example
        assert_eq!(
            run(r3, &[("templateWidth", 1404.0), ("mobileMaxWidth", 1000.0)]).unwrap(),
            64.0
        );
        assert_eq!(
            run(r3, &[("templateWidth", 800.0), ("mobileMaxWidth", 1000.0)]).unwrap(),
            128.0
        );
        let nested = "x > 1 ? x > 2 ? 3 : 2 : 1";
        for (x, want) in [(3.0, 3.0), (2.0, 2.0), (0.0, 1.0)] {
            assert_eq!(run(nested, &[("x", x)]).unwrap(), want);
        }
    }

    #[test]
    fn logic_short_circuits_with_js_number_semantics() {
        assert_eq!(run("0 || 5", &[]).unwrap(), 5.0);
        assert_eq!(run("2 && 3", &[]).unwrap(), 3.0);
        assert_eq!(
            run("0 && 1 / 0", &[]).unwrap(),
            0.0,
            "the right side is never evaluated"
        );
        assert_eq!(run("x == 0 ? 0 : 1 / x", &[("x", 0.0)]).unwrap(), 0.0);
    }

    #[test]
    fn rejected_input() {
        assert_eq!(
            msg(run("max(1)", &[("max", 1.0)])),
            "function calls are not allowed"
        );
        assert_eq!(msg(run("x", &[])), "unknown name");
        assert_eq!(msg(run("1 / 0", &[])), "value is not finite");
        assert_eq!(msg(run("0 / 0", &[])), "value is not finite");
        assert_eq!(msg(run("1 +", &[])), "expected a value");
        assert_eq!(msg(run("(1", &[])), "expected ')'");
        assert_eq!(msg(run("1 ? 2", &[])), "expected ':'");
        assert_eq!(msg(run("1 2", &[])), "unexpected trailing input");
        assert_eq!(msg(run("a.b", &[("a", 1.0)])), "bad number at 1");
        assert_eq!(msg(run("1 # 2", &[])), "unexpected character at 2");
        assert_eq!(msg(run("\"text\"", &[])), "unexpected character at 0");
        assert_eq!(msg(run("1é", &[])), "unexpected character at 1");
        assert_eq!(msg(run(&"1+".repeat(600), &[])), "expression too long");
        assert_eq!(
            msg(run(&format!("{}1{}", "(".repeat(40), ")".repeat(40)), &[])),
            "expression nested too deep"
        );
        assert_eq!(
            msg(run(&format!("{}1", "-".repeat(40)), &[])),
            "expression nested too deep"
        );
    }

    #[test]
    fn code_is_postfix_with_forward_jumps_and_cost_counts_it() {
        let e = parse("1 + 2 * x").unwrap();
        assert_eq!(e.cost(), 5, "1 2 x * +");
        // a && b || c: a, And(4), b, Or(5), c; every target lies after its jump.
        let e = parse("a && b || c").unwrap();
        assert_eq!(e.cost(), 5);
        for (at, ins) in e.code.iter().enumerate() {
            if let Ins::And(to) | Ins::Or(to) | Ins::JumpIfZero(to) | Ins::Jump(to) = ins {
                assert!(*to > at, "{at} -> {to}");
            }
        }
        for (a, b, c, want) in [
            (0.0, 9.0, 7.0, 7.0),
            (2.0, 0.0, 7.0, 7.0),
            (2.0, 3.0, 7.0, 3.0),
        ] {
            assert_eq!(
                run("a && b || c", &[("a", a), ("b", b), ("c", c)]).unwrap(),
                want
            );
        }
        // c ? y : n is c, JumpIfZero, y, Jump, n.
        assert_eq!(parse("c ? 1 : 2").unwrap().cost(), 5);
    }

    /// The deepest trees the limits allow: a left-deep chain of 512 terms (1,023 bytes), and
    /// the same chain under 31 parentheses, 31 unary operators or 31 right-nested ternaries.
    fn deepest_sources() -> Vec<String> {
        let chain = |terms: usize| format!("1{}", "+1".repeat(terms - 1));
        vec![
            chain(512),
            format!("{}{}{}", "(".repeat(31), chain(481), ")".repeat(31)),
            format!("{}{}", "-".repeat(31), chain(496)),
            format!("{}{}", "1?".repeat(31).replace('?', "?1:"), chain(450)),
        ]
    }

    #[test]
    fn the_deepest_expressions_parse_and_evaluate_on_a_small_stack() {
        let sources = deepest_sources();
        for src in &sources {
            assert!(src.len() <= MAX_SOURCE, "{} bytes", src.len());
        }
        // 256 KiB, an eighth of a default thread stack, unoptimised: parse, evaluate and drop.
        let worker = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || sources.iter().map(|s| run(s, &[])).collect::<Vec<_>>());
        let results = worker.unwrap().join().unwrap();
        assert!(results.iter().all(Result::is_ok), "{results:?}");
        assert_eq!(results.first(), Some(&Ok(512.0)));
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]
        #[test]
        #[cfg_attr(miri, ignore = "slow under miri")]
        fn never_panics(src in "[0-9a-zA-Z_ .+\\-*/%<>=!&|?:()]{0,80}") {
            let _ = run(&src, &[("templateWidth", 1404.0), ("x", 0.0)]);
        }

        #[test]
        #[cfg_attr(miri, ignore = "slow under miri")]
        fn arbitrary_text_never_panics(src in "\\PC{0,200}") {
            let _ = run(&src, &[("templateWidth", 1404.0), ("x", 0.0)]);
        }
    }
}
