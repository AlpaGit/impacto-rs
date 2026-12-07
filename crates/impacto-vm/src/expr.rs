//! SC3 expressions: a sequence of tokens in infix order, each with a precedence, ended by a
//! zero byte (port of impacto's `expression.cpp`).
//!
//! A token whose first byte has the high bit clear is an operator or function: its byte, then
//! its precedence. A token with the high bit set is an immediate whose length depends on bits
//! 5-6 of that byte: 2 bytes (5-bit signed value), 3 (13-bit), 4 (21-bit) or 6 (32-bit), the
//! last byte being an unused precedence.
//!
//! impacto builds a tree with heap nodes for every evaluation. Here the tokens go to a fixed
//! array on the stack and the precedence-climbing parser evaluates as it parses, carrying the
//! variable a value came from so that assignments can store into it: no allocation.

use std::fmt;

/// Longest expression accepted, in tokens. The longest in STEINS;GATE 0 has 25 (`sg0-script
/// check`), so this leaves room without making the stack array large.
pub const MAX_TOKENS: usize = 64;

const END: u8 = 0x00;
const IMMEDIATE: u8 = 0xFF;

const MULTIPLY: u8 = 0x01;
const DIVIDE: u8 = 0x02;
const ADD: u8 = 0x03;
const SUBTRACT: u8 = 0x04;
const MODULO: u8 = 0x05;
const LEFT_SHIFT: u8 = 0x06;
const RIGHT_SHIFT: u8 = 0x07;
const BIT_AND: u8 = 0x08;
const BIT_XOR: u8 = 0x09;
const BIT_OR: u8 = 0x0A;
const NEGATION: u8 = 0x0B;
const EQUAL: u8 = 0x0C;
const NOT_EQUAL: u8 = 0x0D;
const LESS_EQUAL: u8 = 0x0E;
const GREATER_EQUAL: u8 = 0x0F;
const LESS: u8 = 0x10;
const GREATER: u8 = 0x11;
const ASSIGN: u8 = 0x14;
const MULTIPLY_ASSIGN: u8 = 0x15;
const DIVIDE_ASSIGN: u8 = 0x16;
const ADD_ASSIGN: u8 = 0x17;
const SUBTRACT_ASSIGN: u8 = 0x18;
const MODULO_ASSIGN: u8 = 0x19;
const LEFT_SHIFT_ASSIGN: u8 = 0x1A;
const RIGHT_SHIFT_ASSIGN: u8 = 0x1B;
const BIT_AND_ASSIGN: u8 = 0x1C;
const BIT_OR_ASSIGN: u8 = 0x1D;
const BIT_XOR_ASSIGN: u8 = 0x1E;
const INCREMENT: u8 = 0x20;
const DECREMENT: u8 = 0x21;
const GLOBAL_VARS: u8 = 0x28;
const FLAGS: u8 = 0x29;
const DATA_ACCESS: u8 = 0x2A;
const LABEL_TABLE: u8 = 0x2B;
const FAR_LABEL_TABLE: u8 = 0x2C;
const THREAD_VARS: u8 = 0x2D;
const RANDOM: u8 = 0x33;

/// impacto's result for a division or modulo by zero.
const DIVIDED_BY_ZERO: i32 = 0x7FFF_FFFF;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExprError {
    #[error("expression runs past the end of the script")]
    Truncated,
    #[error("expression longer than {MAX_TOKENS} tokens")]
    TooLong,
    #[error("unexpected token {0:#04x} in expression")]
    UnexpectedToken(u8),
    #[error("assignment to something that is not a variable")]
    NotAssignable,
    #[error("global variable {0} out of range")]
    GlobalOutOfRange(i32),
    #[error("flag {0} out of range")]
    FlagOutOfRange(i32),
    #[error("thread variable {0} out of range")]
    ThreadVarOutOfRange(i32),
    #[error("label {0} does not exist")]
    BadLabel(i32),
    #[error("data read at {address} + 4 * {index} is out of the script")]
    BadData { address: i32, index: i32 },
}

/// What an expression reads and writes: the VM's memory, seen from one thread.
pub trait Env {
    /// Script work memory, `ScrWork` in impacto.
    fn global(&self, index: i32) -> Result<i32, ExprError>;
    fn set_global(&mut self, index: i32, value: i32) -> Result<(), ExprError>;
    fn flag(&self, index: i32) -> Result<bool, ExprError>;
    fn set_flag(&mut self, index: i32, value: bool) -> Result<(), ExprError>;
    /// A 32-bit word of the running thread's state.
    fn thread_var(&self, index: i32) -> Result<i32, ExprError>;
    fn set_thread_var(&mut self, index: i32, value: i32) -> Result<(), ExprError>;
    /// Address of a label of the thread's script.
    fn label_address(&self, label: i32) -> Result<i32, ExprError>;
    /// The `i32` at `address + 4 * index` in the thread's script.
    fn data(&self, address: i32, index: i32) -> Result<i32, ExprError>;
    /// 15 random bits.
    fn random15(&mut self) -> u32;
}

#[derive(Debug, Clone, Copy, Default)]
struct Token {
    kind: u8,
    precedence: u8,
    value: i32,
}

/// Returns the position just past the expression that starts at `at`.
///
/// # Errors
/// [`ExprError::Truncated`] if the expression does not end inside `code`.
pub fn skip(code: &[u8], at: usize) -> Result<usize, ExprError> {
    let mut i = at;
    loop {
        let b = *code.get(i).ok_or(ExprError::Truncated)?;
        if b == END {
            return Ok(i + 1);
        }
        i += token_len(b);
    }
}

fn token_len(first: u8) -> usize {
    if first & 0x80 == 0 {
        return 2;
    }
    match first & 0x60 {
        0x00 => 2,
        0x20 => 3,
        0x40 => 4,
        _ => 6,
    }
}

/// Splits the expression at `at` into `tokens`; returns how many and the end position.
fn tokenize(
    code: &[u8],
    at: usize,
    tokens: &mut [Token; MAX_TOKENS],
) -> Result<(usize, usize), ExprError> {
    let byte = |i: usize| code.get(i).copied().ok_or(ExprError::Truncated);
    let mut i = at;
    let mut count = 0;
    loop {
        let b = byte(i)?;
        if b == END {
            return Ok((count, i + 1));
        }
        let len = token_len(b);
        let token = if b & 0x80 == 0 {
            Token {
                kind: b,
                precedence: byte(i + 1)?,
                value: 0,
            }
        } else {
            let sign = b & 0x10 != 0;
            let low = i32::from(b & 0x1F);
            let value = match len {
                2 => low | if sign { !0x1F } else { 0 },
                3 => (low << 8 | i32::from(byte(i + 1)?)) | if sign { !0x1FFF } else { 0 },
                4 => {
                    (low << 16 | i32::from(byte(i + 2)?) << 8 | i32::from(byte(i + 1)?))
                        | if sign { !0x1F_FFFF } else { 0 }
                }
                _ => i32::from_le_bytes([byte(i + 1)?, byte(i + 2)?, byte(i + 3)?, byte(i + 4)?]),
            };
            Token {
                kind: IMMEDIATE,
                precedence: byte(i + len - 1)?,
                value,
            }
        };
        *tokens.get_mut(count).ok_or(ExprError::TooLong)? = token;
        count += 1;
        i += len;
    }
}

/// Calls `f` with every constant label number the expression at `at` reads with `$L[n]`:
/// such labels hold data (tables read with `$D`), not code.
///
/// # Errors
/// A malformed expression.
pub fn for_each_label(code: &[u8], at: usize, mut f: impl FnMut(i32)) -> Result<(), ExprError> {
    let mut tokens = [Token::default(); MAX_TOKENS];
    let (count, _) = tokenize(code, at, &mut tokens)?;
    for pair in tokens[..count].windows(2) {
        if pair[0].kind == LABEL_TABLE && pair[1].kind == IMMEDIATE {
            f(pair[1].value);
        }
    }
    Ok(())
}

/// Evaluates the expression at `at`; returns its value and the position just past it.
///
/// # Errors
/// A malformed expression, or an access the [`Env`] refuses.
pub fn eval(code: &[u8], at: usize, env: &mut impl Env) -> Result<(i32, usize), ExprError> {
    let mut tokens = [Token::default(); MAX_TOKENS];
    let (count, end) = tokenize(code, at, &mut tokens)?;
    if count == 0 {
        // impacto evaluates an empty expression to 0.
        return Ok((0, end));
    }
    let mut parser = Evaluator {
        tokens: &tokens[..count],
        next: 0,
        env,
    };
    let value = parser.sub(0)?;
    Ok((value.value, end))
}

#[derive(Clone, Copy)]
enum Place {
    Global(i32),
    Flag(i32),
    ThreadVar(i32),
}

#[derive(Clone, Copy)]
struct Value {
    value: i32,
    /// The variable the value was read from, for an assignment to store into.
    place: Option<Place>,
}

impl Value {
    fn plain(value: i32) -> Self {
        Self { value, place: None }
    }
}

struct Evaluator<'t, 'e, E> {
    tokens: &'t [Token],
    next: usize,
    env: &'e mut E,
}

impl<E: Env> Evaluator<'_, '_, E> {
    fn take(&mut self) -> Result<Token, ExprError> {
        let token = *self.tokens.get(self.next).ok_or(ExprError::Truncated)?;
        self.next += 1;
        Ok(token)
    }

    /// impacto's `ParseSubExpression`, evaluating instead of building nodes.
    fn sub(&mut self, min_precedence: u8) -> Result<Value, ExprError> {
        let mut left = self.term()?;
        let Some(&peek) = self.tokens.get(self.next) else {
            return Ok(left);
        };
        if matches!(peek.kind, INCREMENT | DECREMENT) && peek.precedence >= min_precedence {
            self.next += 1;
            let delta = if peek.kind == INCREMENT { 1 } else { -1 };
            self.store(left, left.value.wrapping_add(delta))?;
            left = Value::plain(0);
        }
        while let Some(&peek) = self.tokens.get(self.next) {
            if peek.precedence < min_precedence || !is_binary(peek.kind) {
                break;
            }
            self.next += 1;
            let right = self.sub(peek.precedence.saturating_add(1))?;
            left = self.binary(peek.kind, left, right.value)?;
        }
        Ok(left)
    }

    fn binary(&mut self, kind: u8, left: Value, right: i32) -> Result<Value, ExprError> {
        if let Some(value) = arithmetic(kind, left.value, right) {
            return Ok(Value::plain(value));
        }
        let new = if kind == ASSIGN {
            right
        } else {
            // is_binary() lets only arithmetic, negation and assignments through, and every
            // compound assignment has an operator: these errors cannot happen.
            let op = compound_operator(kind).ok_or(ExprError::UnexpectedToken(kind))?;
            arithmetic(op, left.value, right).ok_or(ExprError::UnexpectedToken(kind))?
        };
        self.store(left, new)?;
        // impacto's assignment nodes evaluate to 0.
        Ok(Value::plain(0))
    }

    fn store(&mut self, target: Value, value: i32) -> Result<(), ExprError> {
        match target.place.ok_or(ExprError::NotAssignable)? {
            Place::Global(i) => self.env.set_global(i, value),
            Place::Flag(i) => self.env.set_flag(i, value != 0),
            Place::ThreadVar(i) => self.env.set_thread_var(i, value),
        }
    }

    /// impacto's `ParseTerm`.
    fn term(&mut self) -> Result<Value, ExprError> {
        let token = self.take()?;
        let argument = |this: &mut Self| this.sub(token.precedence.saturating_add(1));
        Ok(match token.kind {
            IMMEDIATE => Value::plain(token.value),
            // impacto would dereference a missing left node here; bitwise not of the
            // argument is the only sensible reading. Not seen in STEINS;GATE 0.
            NEGATION => Value::plain(!argument(self)?.value),
            GLOBAL_VARS => {
                let i = argument(self)?.value;
                Value {
                    value: self.env.global(i)?,
                    place: Some(Place::Global(i)),
                }
            }
            FLAGS => {
                let i = argument(self)?.value;
                Value {
                    value: i32::from(self.env.flag(i)?),
                    place: Some(Place::Flag(i)),
                }
            }
            THREAD_VARS => {
                let i = argument(self)?.value;
                Value {
                    value: self.env.thread_var(i)?,
                    place: Some(Place::ThreadVar(i)),
                }
            }
            LABEL_TABLE => {
                let label = argument(self)?.value;
                Value::plain(self.env.label_address(label)?)
            }
            RANDOM => {
                let max = argument(self)?.value;
                // impacto: `max * (rand() & 0x7FFF) >> 15`; the 15 bits keep it in range.
                let r = self.env.random15() as i32;
                Value::plain(max.wrapping_mul(r) >> 15)
            }
            DATA_ACCESS => {
                let address = argument(self)?.value;
                let index = argument(self)?.value;
                // impacto leaves negative addresses (other scripts' data) unimplemented.
                if address < 0 {
                    return Err(ExprError::BadData { address, index });
                }
                Value::plain(self.env.data(address, index)?)
            }
            FAR_LABEL_TABLE => {
                // impacto: a stub that evaluates both arguments and returns 0.
                argument(self)?;
                argument(self)?;
                Value::plain(0)
            }
            // impacto: "in RN03_16A.scr there is an instruction parameter that is just =43".
            ASSIGN => Value::plain(self.take()?.value),
            other => return Err(ExprError::UnexpectedToken(other)),
        })
    }
}

fn is_binary(kind: u8) -> bool {
    matches!(kind, MULTIPLY..=GREATER | ASSIGN..=BIT_XOR_ASSIGN)
}

fn arithmetic(kind: u8, l: i32, r: i32) -> Option<i32> {
    Some(match kind {
        MULTIPLY => l.wrapping_mul(r),
        DIVIDE => {
            if r == 0 {
                DIVIDED_BY_ZERO
            } else {
                l.wrapping_div(r)
            }
        }
        ADD => l.wrapping_add(r),
        SUBTRACT => l.wrapping_sub(r),
        MODULO => {
            if r == 0 {
                DIVIDED_BY_ZERO
            } else {
                l.wrapping_rem(r)
            }
        }
        // x86 masks the shift count to 5 bits, as wrapping_shl/shr do.
        LEFT_SHIFT => l.wrapping_shl(r as u32),
        RIGHT_SHIFT => l.wrapping_shr(r as u32),
        BIT_AND => l & r,
        BIT_XOR => l ^ r,
        BIT_OR => l | r,
        // impacto's binary negation ignores its right operand.
        NEGATION => !l,
        EQUAL => i32::from(l == r),
        NOT_EQUAL => i32::from(l != r),
        LESS_EQUAL => i32::from(l <= r),
        GREATER_EQUAL => i32::from(l >= r),
        LESS => i32::from(l < r),
        GREATER => i32::from(l > r),
        _ => return None,
    })
}

fn compound_operator(kind: u8) -> Option<u8> {
    Some(match kind {
        MULTIPLY_ASSIGN => MULTIPLY,
        // impacto divides without a check here (a crash on zero); the guarded division
        // above gives the same result as the plain operator.
        DIVIDE_ASSIGN => DIVIDE,
        ADD_ASSIGN => ADD,
        SUBTRACT_ASSIGN => SUBTRACT,
        MODULO_ASSIGN => MODULO,
        LEFT_SHIFT_ASSIGN => LEFT_SHIFT,
        RIGHT_SHIFT_ASSIGN => RIGHT_SHIFT,
        BIT_AND_ASSIGN => BIT_AND,
        BIT_OR_ASSIGN => BIT_OR,
        BIT_XOR_ASSIGN => BIT_XOR,
        _ => return None,
    })
}

fn operator_symbol(kind: u8) -> Option<&'static str> {
    Some(match kind {
        MULTIPLY => "*",
        DIVIDE => "/",
        ADD => "+",
        SUBTRACT => "-",
        MODULO => "%",
        LEFT_SHIFT => "<<",
        RIGHT_SHIFT => ">>",
        BIT_AND => "&",
        BIT_XOR => "^",
        BIT_OR => "|",
        NEGATION => "~",
        EQUAL => "==",
        NOT_EQUAL => "!=",
        LESS_EQUAL => "<=",
        GREATER_EQUAL => ">=",
        LESS => "<",
        GREATER => ">",
        ASSIGN => "=",
        MULTIPLY_ASSIGN => "*=",
        DIVIDE_ASSIGN => "/=",
        ADD_ASSIGN => "+=",
        SUBTRACT_ASSIGN => "-=",
        MODULO_ASSIGN => "%=",
        LEFT_SHIFT_ASSIGN => "<<=",
        RIGHT_SHIFT_ASSIGN => ">>=",
        BIT_AND_ASSIGN => "&=",
        BIT_OR_ASSIGN => "|=",
        BIT_XOR_ASSIGN => "^=",
        _ => return None,
    })
}

/// Displays the expression at `at` in infix form, e.g. `$W[2200] = 1`, for disassembly.
pub struct Display<'a> {
    pub code: &'a [u8],
    pub at: usize,
}

impl fmt::Display for Display<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut tokens = [Token::default(); MAX_TOKENS];
        match tokenize(self.code, self.at, &mut tokens) {
            Ok((0, _)) => f.write_str("<empty>"),
            Ok((count, _)) => {
                let mut printer = Printer {
                    tokens: &tokens[..count],
                    next: 0,
                    f,
                };
                let parsed = printer.sub(0);
                let next = printer.next;
                if parsed.is_err() {
                    f.write_str(" <malformed>")?;
                }
                // Tokens the parser did not reach are shown rather than hidden.
                for t in &tokens[next..count] {
                    write!(f, " ?{:#04x}", t.kind)?;
                }
                Ok(())
            }
            Err(e) => write!(f, "<{e}>"),
        }
    }
}

/// Same parse as [`Evaluator`], writing text instead of computing.
struct Printer<'t, 'f, 'g> {
    tokens: &'t [Token],
    next: usize,
    f: &'f mut fmt::Formatter<'g>,
}

impl Printer<'_, '_, '_> {
    fn sub(&mut self, min_precedence: u8) -> fmt::Result {
        self.term()?;
        if let Some(&peek) = self.tokens.get(self.next) {
            if matches!(peek.kind, INCREMENT | DECREMENT) && peek.precedence >= min_precedence {
                self.next += 1;
                self.f
                    .write_str(if peek.kind == INCREMENT { "++" } else { "--" })?;
            }
        }
        while let Some(&peek) = self.tokens.get(self.next) {
            let Some(symbol) = operator_symbol(peek.kind).filter(|_| is_binary(peek.kind)) else {
                break;
            };
            if peek.precedence < min_precedence {
                break;
            }
            self.next += 1;
            write!(self.f, " {symbol} ")?;
            self.sub(peek.precedence.saturating_add(1))?;
        }
        Ok(())
    }

    fn term(&mut self) -> fmt::Result {
        let Some(&token) = self.tokens.get(self.next) else {
            return Err(fmt::Error);
        };
        self.next += 1;
        let p = token.precedence.saturating_add(1);
        let call = |this: &mut Self, name: &str, args: usize| -> fmt::Result {
            write!(this.f, "{name}[")?;
            for i in 0..args {
                if i > 0 {
                    this.f.write_str(", ")?;
                }
                this.sub(p)?;
            }
            this.f.write_str("]")
        };
        match token.kind {
            IMMEDIATE => write!(self.f, "{}", token.value),
            NEGATION => {
                self.f.write_str("~")?;
                self.sub(p)
            }
            GLOBAL_VARS => call(self, "$W", 1),
            FLAGS => call(self, "$F", 1),
            THREAD_VARS => call(self, "$T", 1),
            LABEL_TABLE => call(self, "$L", 1),
            RANDOM => call(self, "$Rand", 1),
            DATA_ACCESS => call(self, "$D", 2),
            FAR_LABEL_TABLE => call(self, "$FL", 2),
            ASSIGN => {
                let value = self.tokens.get(self.next).ok_or(fmt::Error)?.value;
                self.next += 1;
                write!(self.f, "={value}")
            }
            other => write!(self.f, "?{other:#04x}"),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Memory for expression tests: 16 globals, 64 flags, 8 thread words.
    #[derive(Default)]
    pub(crate) struct TestEnv {
        pub globals: [i32; 16],
        pub flags: u64,
        pub thread: [i32; 8],
    }

    fn check(len: usize, i: i32, err: fn(i32) -> ExprError) -> Result<usize, ExprError> {
        usize::try_from(i).ok().filter(|&i| i < len).ok_or(err(i))
    }

    impl Env for TestEnv {
        fn global(&self, i: i32) -> Result<i32, ExprError> {
            Ok(self.globals[check(16, i, ExprError::GlobalOutOfRange)?])
        }
        fn set_global(&mut self, i: i32, v: i32) -> Result<(), ExprError> {
            self.globals[check(16, i, ExprError::GlobalOutOfRange)?] = v;
            Ok(())
        }
        fn flag(&self, i: i32) -> Result<bool, ExprError> {
            Ok(self.flags >> check(64, i, ExprError::FlagOutOfRange)? & 1 == 1)
        }
        fn set_flag(&mut self, i: i32, v: bool) -> Result<(), ExprError> {
            let bit = 1 << check(64, i, ExprError::FlagOutOfRange)?;
            if v {
                self.flags |= bit
            } else {
                self.flags &= !bit
            }
            Ok(())
        }
        fn thread_var(&self, i: i32) -> Result<i32, ExprError> {
            Ok(self.thread[check(8, i, ExprError::ThreadVarOutOfRange)?])
        }
        fn set_thread_var(&mut self, i: i32, v: i32) -> Result<(), ExprError> {
            self.thread[check(8, i, ExprError::ThreadVarOutOfRange)?] = v;
            Ok(())
        }
        fn label_address(&self, label: i32) -> Result<i32, ExprError> {
            Ok(1000 + label)
        }
        fn data(&self, address: i32, index: i32) -> Result<i32, ExprError> {
            Ok(address * 100 + index)
        }
        fn random15(&mut self) -> u32 {
            0x4000
        }
    }

    /// Encodes an immediate the way the games' compiler does: the shortest form.
    pub(crate) fn imm(v: i32) -> Vec<u8> {
        if (-16..16).contains(&v) {
            vec![0x80 | (v as u8 & 0x1F), 0]
        } else if (-4096..4096).contains(&v) {
            vec![0xA0 | ((v >> 8) as u8 & 0x1F), v as u8, 0]
        } else {
            let b = v.to_le_bytes();
            vec![0xE0, b[0], b[1], b[2], b[3], 0]
        }
    }

    pub(crate) fn op(kind: u8, precedence: u8) -> Vec<u8> {
        vec![kind, precedence]
    }

    pub(crate) fn expr(parts: &[Vec<u8>]) -> Vec<u8> {
        let mut out: Vec<u8> = parts.concat();
        out.push(0);
        out
    }

    fn run(code: &[u8], env: &mut TestEnv) -> i32 {
        let (value, end) = eval(code, 0, env).unwrap();
        assert_eq!(end, code.len());
        assert_eq!(skip(code, 0).unwrap(), code.len());
        value
    }

    #[test]
    fn decodes_immediates_of_every_size() {
        let mut env = TestEnv::default();
        for v in [
            0,
            5,
            -1,
            -16,
            15,
            100,
            -100,
            4095,
            -4096,
            0x12_3456,
            -0x10_0000,
            i32::MIN,
            i32::MAX,
        ] {
            assert_eq!(run(&expr(&[imm(v)]), &mut env), v, "{v}");
        }
        // The 21-bit form, which `imm` never produces: 0xC0 | high bits, low byte, middle byte.
        assert_eq!(run(&[0xC1, 0x34, 0x12, 0, 0], &mut env), 0x01_1234);
        assert_eq!(run(&[0xDF, 0xFF, 0xFF, 0, 0], &mut env), -1);
    }

    #[test]
    fn follows_precedence() {
        let mut env = TestEnv::default();
        // 2 + 3 * 4, with * binding tighter (higher precedence).
        let e = expr(&[imm(2), op(ADD, 5), imm(3), op(MULTIPLY, 6), imm(4)]);
        assert_eq!(run(&e, &mut env), 14);
        // 10 - 3 - 2 is left-associative.
        let e = expr(&[imm(10), op(SUBTRACT, 5), imm(3), op(SUBTRACT, 5), imm(2)]);
        assert_eq!(run(&e, &mut env), 5);
        let e = expr(&[imm(7), op(DIVIDE, 6), imm(0)]);
        assert_eq!(run(&e, &mut env), DIVIDED_BY_ZERO);
        let e = expr(&[imm(3), op(LESS, 4), imm(4), op(EQUAL, 3), imm(1)]);
        assert_eq!(run(&e, &mut env), 1);
    }

    #[test]
    fn assigns_to_globals_flags_and_thread_vars() {
        let mut env = TestEnv::default();
        // $W[3] = 7 + 1
        let e = expr(&[
            op(GLOBAL_VARS, 9),
            imm(3),
            op(ASSIGN, 1),
            imm(7),
            op(ADD, 5),
            imm(1),
        ]);
        assert_eq!(run(&e, &mut env), 0);
        assert_eq!(env.globals[3], 8);
        // $W[3] += $W[3]
        let e = expr(&[
            op(GLOBAL_VARS, 9),
            imm(3),
            op(ADD_ASSIGN, 1),
            op(GLOBAL_VARS, 9),
            imm(3),
        ]);
        run(&e, &mut env);
        assert_eq!(env.globals[3], 16);
        // $F[40] = 1, then read it back.
        run(
            &expr(&[op(FLAGS, 9), imm(40), op(ASSIGN, 1), imm(1)]),
            &mut env,
        );
        assert_eq!(run(&expr(&[op(FLAGS, 9), imm(40)]), &mut env), 1);
        // $T[2]++
        run(
            &expr(&[op(THREAD_VARS, 9), imm(2), op(INCREMENT, 8)]),
            &mut env,
        );
        run(
            &expr(&[op(THREAD_VARS, 9), imm(2), op(INCREMENT, 8)]),
            &mut env,
        );
        assert_eq!(env.thread[2], 2);
    }

    #[test]
    fn reads_labels_data_and_random() {
        let mut env = TestEnv::default();
        assert_eq!(run(&expr(&[op(LABEL_TABLE, 9), imm(4)]), &mut env), 1004);
        let e = expr(&[op(DATA_ACCESS, 9), op(LABEL_TABLE, 9), imm(1), imm(3)]);
        assert_eq!(run(&e, &mut env), 1001 * 100 + 3);
        assert_eq!(run(&expr(&[op(RANDOM, 9), imm(10)]), &mut env), 5);
    }

    #[test]
    fn reports_errors() {
        let mut env = TestEnv::default();
        assert_eq!(eval(&[0x80, 0], 0, &mut env), Err(ExprError::Truncated));
        let e = expr(&[imm(1), op(ASSIGN, 1), imm(2)]);
        assert_eq!(eval(&e, 0, &mut env), Err(ExprError::NotAssignable));
        let e = expr(&[op(GLOBAL_VARS, 9), imm(99)]);
        assert_eq!(eval(&e, 0, &mut env), Err(ExprError::GlobalOutOfRange(99)));
        let long: Vec<Vec<u8>> = (0..=MAX_TOKENS).map(|_| imm(1)).collect();
        assert_eq!(eval(&expr(&long), 0, &mut env), Err(ExprError::TooLong));
    }

    #[test]
    fn displays_infix() {
        let e = expr(&[
            op(GLOBAL_VARS, 9),
            imm(3),
            op(ASSIGN, 1),
            imm(7),
            op(ADD, 5),
            imm(1),
        ]);
        assert_eq!(Display { code: &e, at: 0 }.to_string(), "$W[3] = 7 + 1");
    }
}
