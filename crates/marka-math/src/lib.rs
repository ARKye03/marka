use std::fmt;

mod convert;

pub use convert::{Converted, Query, convert, format_converted, parse_query};

const MAX_DEPTH: usize = 256;

#[derive(Debug, Clone, PartialEq)]
pub enum MathError {
    Empty,
    Syntax(usize),
    UnknownName(String),
    NonFinite,
}

impl fmt::Display for MathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "empty expression"),
            Self::Syntax(pos) => write!(f, "syntax error at {pos}"),
            Self::UnknownName(name) => write!(f, "unknown name `{name}`"),
            Self::NonFinite => write!(f, "result is not finite"),
        }
    }
}

impl std::error::Error for MathError {}

pub fn evaluate(input: &str) -> Result<f64, MathError> {
    if input.trim().is_empty() {
        return Err(MathError::Empty);
    }
    let mut p = Parser {
        src: input.as_bytes(),
        pos: 0,
        depth: 0,
    };
    let v = p.expr()?;
    p.skip_ws();
    if p.pos != p.src.len() {
        return Err(MathError::Syntax(p.pos));
    }
    if v.is_finite() {
        Ok(v)
    } else {
        Err(MathError::NonFinite)
    }
}

pub fn looks_like_math(input: &str) -> bool {
    let has_op = input.chars().any(|c| "-+*/^%()".contains(c));
    let has_operand = input.chars().any(|c| c.is_ascii_digit())
        || input
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .any(|w| w == "pi" || w == "e");
    if !has_op || !has_operand {
        return false;
    }
    // Letter-led input must fully evaluate so names like `python3-pip` stay app searches.
    match input.trim_start().chars().next() {
        Some(c) if c.is_alphabetic() => evaluate(input).is_ok(),
        Some(_) => true,
        None => false,
    }
}

pub fn format_result(v: f64) -> String {
    if !v.is_finite() {
        return v.to_string();
    }
    if v.fract() == 0.0 && v.abs() < 9.2e18 {
        return (v as i64).to_string();
    }
    let sci = format!("{v:.9e}");
    let (mantissa, exp) = sci.split_once('e').expect("exponent form always has 'e'");
    let exp: i32 = exp.parse().expect("exponent is an integer");
    if exp >= 10 || exp <= -5 {
        return format!("{}e{exp}", trim_zeros(mantissa));
    }
    let decimals = (9 - exp).max(0) as usize;
    trim_zeros(&format!("{v:.decimals$}")).to_string()
}

fn trim_zeros(s: &str) -> &str {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.')
    } else {
        s
    }
}

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
    depth: usize,
}

impl Parser<'_> {
    fn skip_ws(&mut self) {
        while self.src.get(self.pos).is_some_and(u8::is_ascii_whitespace) {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.src.get(self.pos).copied()
    }

    fn expr(&mut self) -> Result<f64, MathError> {
        let mut acc = self.term()?;
        while let Some(op @ (b'+' | b'-')) = self.peek() {
            self.pos += 1;
            let rhs = self.term()?;
            acc = if op == b'+' { acc + rhs } else { acc - rhs };
        }
        Ok(acc)
    }

    fn term(&mut self) -> Result<f64, MathError> {
        let mut acc = self.unary()?;
        while let Some(op @ (b'*' | b'/' | b'%')) = self.peek() {
            self.pos += 1;
            let rhs = self.unary()?;
            acc = match op {
                b'*' => acc * rhs,
                b'/' => acc / rhs,
                _ => acc % rhs,
            };
        }
        Ok(acc)
    }

    // Every recursion cycle passes through here, so this is the only depth check needed.
    fn unary(&mut self) -> Result<f64, MathError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(MathError::Syntax(self.pos));
        }
        let r = match self.peek() {
            Some(b'-') => {
                self.pos += 1;
                self.unary().map(|v| -v)
            }
            Some(b'+') => {
                self.pos += 1;
                self.unary()
            }
            _ => self.power(),
        };
        self.depth -= 1;
        r
    }

    // The exponent goes through `unary` so `2^-1` works and `^` stays right-associative.
    fn power(&mut self) -> Result<f64, MathError> {
        let base = self.atom()?;
        if self.peek() == Some(b'^') {
            self.pos += 1;
            let exp = self.unary()?;
            return Ok(base.powf(exp));
        }
        Ok(base)
    }

    fn atom(&mut self) -> Result<f64, MathError> {
        match self.peek() {
            Some(b'(') => {
                self.pos += 1;
                let v = self.expr()?;
                self.expect(b')')?;
                Ok(v)
            }
            Some(c) if c.is_ascii_digit() || c == b'.' => self.number(),
            Some(c) if c.is_ascii_alphabetic() => self.name(),
            _ => Err(MathError::Syntax(self.pos)),
        }
    }

    fn expect(&mut self, want: u8) -> Result<(), MathError> {
        if self.peek() == Some(want) {
            self.pos += 1;
            Ok(())
        } else {
            Err(MathError::Syntax(self.pos))
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.pos;
        while self.src.get(self.pos).is_some_and(u8::is_ascii_digit) {
            self.pos += 1;
        }
        self.pos - start
    }

    fn number(&mut self) -> Result<f64, MathError> {
        let start = self.pos;
        let mut n = self.digits();
        if self.src.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            n += self.digits();
        }
        if n == 0 {
            return Err(MathError::Syntax(start));
        }
        if matches!(self.src.get(self.pos), Some(b'e' | b'E')) {
            let mut i = self.pos + 1;
            if matches!(self.src.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
            if self.src.get(i).is_some_and(u8::is_ascii_digit) {
                self.pos = i;
                self.digits();
            }
        }
        std::str::from_utf8(&self.src[start..self.pos])
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or(MathError::Syntax(start))
    }

    fn name(&mut self) -> Result<f64, MathError> {
        let start = self.pos;
        while self
            .src
            .get(self.pos)
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
        {
            self.pos += 1;
        }
        let name = String::from_utf8_lossy(&self.src[start..self.pos]).into_owned();
        match name.as_str() {
            "pi" => return Ok(std::f64::consts::PI),
            "e" => return Ok(std::f64::consts::E),
            _ => {}
        }
        let f: fn(f64) -> f64 = match name.as_str() {
            "sqrt" => f64::sqrt,
            "sin" => f64::sin,
            "cos" => f64::cos,
            "tan" => f64::tan,
            "asin" => f64::asin,
            "acos" => f64::acos,
            "atan" => f64::atan,
            "ln" => f64::ln,
            "log" => f64::log10,
            "abs" => f64::abs,
            "floor" => f64::floor,
            "ceil" => f64::ceil,
            "round" => f64::round,
            _ => return Err(MathError::UnknownName(name)),
        };
        self.expect(b'(')?;
        let arg = self.expr()?;
        self.expect(b')')?;
        Ok(f(arg))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic() {
        assert_eq!(evaluate("2+3*4").unwrap(), 14.0);
        assert_eq!(evaluate("(1+2)*3").unwrap(), 9.0);
        assert_eq!(evaluate("2^3^2").unwrap(), 512.0); // right-assoc
        assert_eq!(evaluate("-2^2").unwrap(), -4.0); // ^ binds tighter than unary -
        assert_eq!(evaluate("10%3").unwrap(), 1.0);
        assert_eq!(evaluate("1e3/4").unwrap(), 250.0);
        assert_eq!(evaluate(" sqrt(16) + abs(-2) ").unwrap(), 6.0);
        assert!((evaluate("2*pi").unwrap() - std::f64::consts::TAU).abs() < 1e-12);
        assert!((evaluate("ln(e)").unwrap() - 1.0).abs() < 1e-12);
        assert_eq!(evaluate("log(1000)").unwrap(), 3.0);
        assert_eq!(evaluate("floor(2.7)+ceil(2.1)+round(2.5)").unwrap(), 8.0);
    }

    #[test]
    fn errors() {
        assert!(matches!(evaluate(""), Err(MathError::Empty)));
        assert!(matches!(evaluate("1/0"), Err(MathError::NonFinite)));
        assert!(matches!(evaluate("2+"), Err(MathError::Syntax(_))));
        assert!(matches!(evaluate("2(3)"), Err(MathError::Syntax(_)))); // no implicit mult
        assert!(matches!(evaluate("foo(2)"), Err(MathError::UnknownName(_))));
    }

    #[test]
    fn detection() {
        for yes in ["2+3", "2+1 *", "(4", ".5*2", "pi*2", "sqrt(9)"] {
            assert!(looks_like_math(yes), "{yes}");
        }
        for no in [
            "",
            "42",
            "firefox",
            "python3-pip",
            "gtk4-layer-shell",
            "e",
            "pi",
        ] {
            assert!(!looks_like_math(no), "{no}");
        }
    }

    #[test]
    fn hostile_input_does_not_panic() {
        for s in [
            "😀+1",
            "２＋２",
            "é*3",
            &"9+".repeat(2500),
            &"(".repeat(5000),
        ] {
            let _ = evaluate(s);
            let _ = looks_like_math(s);
        }
    }

    #[test]
    fn formatting() {
        assert_eq!(format_result(14.0), "14");
        assert_eq!(format_result(-0.0), "0");
        assert_eq!(format_result(0.1 + 0.2), "0.3");
        assert_eq!(format_result(1.0 / 3.0), "0.3333333333");
        assert_eq!(format_result(-2.5), "-2.5");
        assert_eq!(format_result(1e20), "1e20");
    }
}
