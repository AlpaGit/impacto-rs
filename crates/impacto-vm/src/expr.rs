//! SC3 expressions: a sequence of tokens in infix order, each with a precedence, ended by a
//! zero byte.
//!
//! A token whose first byte has the high bit clear is an operator or function: its byte, then
//! its precedence. A token with the high bit set is an immediate whose length depends on bits
//! 5-6 of that byte: 2 bytes (5-bit signed value), 3 (13-bit), 4 (21-bit) or 6 (32-bit), the
//! last byte being unused.
//!
//! [`eval`] is a port of the game's evaluator (`Game.exe` 0x42FB00, reductions at 0x430080),
//! not of impacto's: the tokens go to a fixed array on the stack and are reduced in place,
//! highest precedence first, as the game does; nothing is allocated. impacto builds a tree
//! with a precedence-climbing parser instead. On the expressions of STEINS;GATE 0 both give
//! the same values (their compiler raises the precedence by 20 per bracket level and gives
//! assignments precedence 0), but they differ elsewhere: see [`eval`].

use std::fmt;

/// Longest expression accepted, in tokens. The longest in STEINS;GATE 0 has 25 (`sg0-script
/// check`), so this leaves room without making the stack array large.
pub const MAX_TOKENS: usize = 64;

/// The thread word every assignment also writes its value to (`$T[7]`, impacto's
/// `ScriptParam`): `Game.exe` 0x430345, 0x43035C, 0x43036C and 0x43038C. Scripts read it
/// after the instructions that answer there (`GetSystemStatus`, `GetSelfPointer`...).
pub const RESULT_WORD: i32 = 7;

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
/// Stores the variable's own value back (`Game.exe` 0x43031A); impacto does not know it.
const KEEP_ASSIGN: u8 = 0x1F;
const INCREMENT: u8 = 0x20;
const DECREMENT: u8 = 0x21;
const GLOBAL_VARS: u8 = 0x28;
const FLAGS: u8 = 0x29;
const DATA_ACCESS: u8 = 0x2A;
const LABEL_TABLE: u8 = 0x2B;
const FAR_LABEL_TABLE: u8 = 0x2C;
const THREAD_VARS: u8 = 0x2D;
/// `$FT[thread, word]`: a word of another thread's record (`Game.exe` 0x43029A, 0x430376).
const FAR_THREAD_VARS: u8 = 0x2E;
/// Tokens the game turns into immediates while tokenizing (`Game.exe` 0x42FC7E): 0x2F and
/// 0x30 read the pad words of the frame (pressed and held buttons), 0x31 and 0x32 leave
/// whatever the token array held. Not used by STEINS;GATE 0, so refused here.
const PAD_TOKENS: std::ops::RangeInclusive<u8> = 0x2F..=0x32;
const RANDOM: u8 = 0x33;

/// The game's result for a division or modulo by zero (`Game.exe` 0x4300CE).
const DIVIDED_BY_ZERO: i32 = 0x7FFF_FFFF;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExprError {
    #[error("expression runs past the end of the script")]
    Truncated,
    #[error("expression longer than {MAX_TOKENS} tokens")]
    TooLong,
    #[error("empty expression")]
    Empty,
    #[error("unexpected token {0:#04x} in expression")]
    UnexpectedToken(u8),
    #[error("operator {0:#04x} without a value beside it")]
    MissingOperand(u8),
    #[error("expression does not reduce to one value")]
    Unreduced,
    #[error("global variable {0} out of range")]
    GlobalOutOfRange(i32),
    #[error("flag {0} out of range")]
    FlagOutOfRange(i32),
    #[error("thread variable {0} out of range")]
    ThreadVarOutOfRange(i32),
    #[error("word {index} of thread {thread:#x} out of the thread records")]
    FarThreadVarOutOfRange { thread: i32, index: i32 },
    #[error("label {0} does not exist")]
    BadLabel(i32),
    #[error("label {label} does not exist in buffer {buffer}")]
    BadFarLabel { buffer: i32, label: i32 },
    #[error("data read at {address} + 4 * {index} is out of the script")]
    BadData { address: i32, index: i32 },
    #[error("expression writes or draws a random number where it may only read")]
    ReadOnly,
}

/// What an expression reads and writes: the VM's memory, seen from one thread.
pub trait Env {
    /// Script work memory, `ScrWork` in impacto.
    fn global(&self, index: i32) -> Result<i32, ExprError>;
    fn set_global(&mut self, index: i32, value: i32) -> Result<(), ExprError>;
    fn flag(&self, index: i32) -> Result<bool, ExprError>;
    fn set_flag(&mut self, index: i32, value: bool) -> Result<(), ExprError>;
    /// A 32-bit word of the running thread's record.
    fn thread_var(&self, index: i32) -> Result<i32, ExprError>;
    fn set_thread_var(&mut self, index: i32, value: i32) -> Result<(), ExprError>;
    /// A word of the record of thread `thread & 0x7FFF_FFFF` (a thread "pointer" is its id
    /// with the high bit set, as `GetSelfPointer` gives it).
    fn far_thread_var(&self, thread: i32, index: i32) -> Result<i32, ExprError>;
    fn set_far_thread_var(&mut self, thread: i32, index: i32, value: i32) -> Result<(), ExprError>;
    /// Address of a label of the thread's script.
    fn label_address(&self, label: i32) -> Result<i32, ExprError>;
    /// Address of a label of the script in `buffer`.
    fn far_label_address(&self, buffer: i32, label: i32) -> Result<i32, ExprError>;
    /// The `i32` at `address + 4 * index` in the thread's script, `address` being positive.
    fn data(&self, address: i32, index: i32) -> Result<i32, ExprError>;
    /// 15 random bits.
    fn random15(&mut self) -> Result<u32, ExprError>;
}

#[derive(Debug, Clone, Copy, Default)]
struct Token {
    kind: u8,
    precedence: u8,
    value: i32,
}

/// Room for the tokens and the end marker after them, as in the game's token array.
type Tokens = [Token; MAX_TOKENS + 1];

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
fn tokenize(code: &[u8], at: usize, tokens: &mut Tokens) -> Result<(usize, usize), ExprError> {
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
            byte(i + len - 1)?;
            // The game gives every immediate precedence 0, whatever its last byte holds
            // (`Game.exe` 0x42FC4A).
            Token {
                kind: IMMEDIATE,
                precedence: 0,
                value,
            }
        };
        if count == MAX_TOKENS {
            return Err(ExprError::TooLong);
        }
        tokens[count] = token;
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
    let mut tokens = [Token::default(); MAX_TOKENS + 1];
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
/// As in the game: operators are reduced in passes, highest precedence first, left to right
/// within a pass, and a reduction skips the token that follows it, so `a - b - c - d` of one
/// precedence is `(a - b) - (c - d)`. An expression with an assignment evaluates its right
/// side, then the arguments of the variable on the far left, then stores; its value is the
/// right side (impacto: 0). Every stored value also goes to [`RESULT_WORD`]. An assignment to
/// what is not a variable (`$D`, `$L`, `$FL`, a bare `=43`) stores nothing else (impacto:
/// an error or a crash).
///
/// # Errors
/// A malformed expression, or an access the [`Env`] refuses.
pub fn eval(code: &[u8], at: usize, env: &mut impl Env) -> Result<(i32, usize), ExprError> {
    let mut tokens = [Token::default(); MAX_TOKENS + 1];
    let (len, end) = tokenize(code, at, &mut tokens)?;
    if let Some(t) = tokens[..len].iter().find(|t| PAD_TOKENS.contains(&t.kind)) {
        return Err(ExprError::UnexpectedToken(t.kind));
    }
    let mut r = Reduction {
        t: tokens,
        len,
        env,
    };
    Ok((r.run()?, end))
}

fn is_assignment(kind: u8) -> bool {
    (ASSIGN..=DECREMENT).contains(&kind)
}

/// The token array of one evaluation, reduced in place as `Game.exe` does.
struct Reduction<'e, E> {
    t: Tokens,
    /// Tokens in use; the slots after them keep stale copies, as the game's do.
    len: usize,
    env: &'e mut E,
}

impl<E: Env> Reduction<'_, E> {
    fn run(&mut self) -> Result<i32, ExprError> {
        if self.len == 0 {
            // The game returns whatever its token array held (`Game.exe` 0x42FF05); no
            // reachable instruction of STEINS;GATE 0 has an empty expression.
            return Err(ExprError::Empty);
        }
        let Some(d) = self.t[..self.len]
            .iter()
            .position(|t| is_assignment(t.kind))
        else {
            // `Game.exe` 0x42FE9C.
            self.passes(0, None)?;
            return if self.len == 1 {
                Ok(self.t[0].value)
            } else {
                // The game reports error 5 and leaves the result unwritten.
                Err(ExprError::Unreduced)
            };
        };
        let op = self.t[d].kind;
        // The right side (`Game.exe` 0x42FD08).
        self.passes(d + 1, None)?;
        let operands = if matches!(op, INCREMENT | DECREMENT) {
            0
        } else {
            1
        };
        if self.len != d + 1 + operands {
            return Err(ExprError::Unreduced);
        }
        // For `++` and `--` the game reads a stale slot here; this array's is 0. Only
        // expression statements use them in STEINS;GATE 0, which drop the value.
        let right = self.t[d + 1].value;
        self.t[d + 1].kind = END;
        // The arguments of the variable on the left (`Game.exe` 0x42FDAA): passes over a
        // window that keeps its first size as tokens move left.
        if d > 1 {
            self.passes(1, Some(d))?;
        }
        // The store (`Game.exe` 0x42FE28).
        let end = self
            .t
            .iter()
            .position(|t| t.kind == END)
            .ok_or(ExprError::Unreduced)?;
        let at = self.t[..end]
            .iter()
            .position(|t| is_assignment(t.kind))
            .ok_or(ExprError::Unreduced)?;
        self.t[at + 1].kind = IMMEDIATE;
        self.t[at + 1].value = right;
        self.reduce(at)?;
        Ok(right)
    }

    /// Reduction passes, each reducing every token of the highest precedence present, until
    /// a pass changes nothing. With `to` = `None` a pass runs from `from` to the current end;
    /// with `Some(to)` over `from..to` whatever the end, which may reach stale slots, as the
    /// game's left-side passes do.
    fn passes(&mut self, from: usize, to: Option<usize>) -> Result<(), ExprError> {
        loop {
            if self.len <= from.max(1) {
                return Ok(());
            }
            let before = self.len;
            let window = to.unwrap_or(self.len);
            let max = self.t[from..window]
                .iter()
                .filter(|t| t.kind != IMMEDIATE)
                .map(|t| t.precedence)
                .max()
                .unwrap_or(0);
            if max == 0 {
                return Ok(());
            }
            let mut i = from;
            while i < to.unwrap_or(self.len) {
                if self.t[i].precedence == max {
                    self.reduce(i)?;
                }
                i += 1;
            }
            if self.len == before {
                return Ok(());
            }
        }
    }

    /// `Game.exe` 0x430080: reduces the token at `i` with its operands.
    fn reduce(&mut self, i: usize) -> Result<(), ExprError> {
        let kind = self.t[i].kind;
        match kind {
            MULTIPLY..=GREATER if kind != NEGATION => {
                let (Some(left), Some(right)) = (
                    i.checked_sub(1).and_then(|l| self.operand(l)),
                    self.operand(i + 1),
                ) else {
                    return Err(ExprError::MissingOperand(kind));
                };
                // INVARIANT: the match arm admits only the operators `arithmetic` handles.
                let value = arithmetic(kind, left, right).expect("binary operator");
                self.t[i - 1].value = value;
                self.remove(i, 2);
            }
            NEGATION | GLOBAL_VARS | FLAGS | LABEL_TABLE | THREAD_VARS | RANDOM => {
                let arg = self.operand(i + 1).ok_or(ExprError::MissingOperand(kind))?;
                let value = match kind {
                    NEGATION => !arg,
                    GLOBAL_VARS => self.env.global(arg)?,
                    FLAGS => i32::from(self.env.flag(arg)?),
                    LABEL_TABLE => self.env.label_address(arg)?,
                    THREAD_VARS => self.env.thread_var(arg)?,
                    // `(rand() & 0x7FFF) * max >> 15` on 32 bits, shifted unsigned
                    // (`Game.exe` 0x4304B1); impacto shifts signed.
                    _ => {
                        let r = (self.env.random15()? & 0x7FFF) as i32;
                        (r.wrapping_mul(arg) as u32 >> 15) as i32
                    }
                };
                self.t[i] = Token {
                    kind: IMMEDIATE,
                    precedence: 0,
                    value,
                };
                self.remove(i + 1, 1);
            }
            DATA_ACCESS | FAR_LABEL_TABLE | FAR_THREAD_VARS => {
                let (Some(a), Some(b)) = (self.operand(i + 1), self.operand(i + 2)) else {
                    return Err(ExprError::MissingOperand(kind));
                };
                let value = match kind {
                    DATA_ACCESS => self.data(a, b)?,
                    // impacto: a stub that returns 0.
                    FAR_LABEL_TABLE => self.env.far_label_address(a, b)?,
                    _ => self.far_thread_var(a, b)?,
                };
                // The game keeps the token's precedence here.
                self.t[i].kind = IMMEDIATE;
                self.t[i].value = value;
                self.remove(i + 1, 2);
            }
            ASSIGN..=DECREMENT => self.assign(i)?,
            // The game leaves these as they are: values, and the end marker that a left-side
            // window may reach.
            IMMEDIATE | END => {}
            // The game ignores unknown tokens too, then fails to reduce the expression.
            _ => return Err(ExprError::UnexpectedToken(kind)),
        }
        Ok(())
    }

    /// The value of the token at `i` if it is one; the game reads any slot blindly.
    fn operand(&self, i: usize) -> Option<i32> {
        self.t
            .get(i)
            .filter(|t| i < self.len && t.kind == IMMEDIATE)
            .map(|t| t.value)
    }

    /// Removes `n` tokens at `at`, moving the rest left and leaving stale copies at the end,
    /// as `rep movsd` does in the game.
    /// Callers have checked that the `n` tokens exist.
    fn remove(&mut self, at: usize, n: usize) {
        if at + n < self.len {
            self.t.copy_within(at + n..self.len, at);
        }
        self.len -= n;
    }

    /// `$D[address, index]`: script data, or a thread's record for a negative address
    /// (`Game.exe` 0x430231; impacto leaves negative addresses unimplemented).
    fn data(&self, address: i32, index: i32) -> Result<i32, ExprError> {
        if address < 0 {
            self.env.far_thread_var(address, index)
        } else {
            self.env.data(address, index)
        }
    }

    /// `$FT[thread, index]`; a positive "thread" is an absolute address of the game's memory.
    fn far_thread_var(&self, thread: i32, index: i32) -> Result<i32, ExprError> {
        if thread < 0 {
            self.env.far_thread_var(thread, index)
        } else {
            Err(ExprError::UnexpectedToken(FAR_THREAD_VARS))
        }
    }

    /// `Game.exe` 0x430182: an assignment to the variable at the start of the expression,
    /// whose arguments are the next two tokens, with the value after the operator.
    fn assign(&mut self, i: usize) -> Result<(), ExprError> {
        let op = self.t[i].kind;
        let target = self.t[0].kind;
        let right = self.t.get(i + 1).map_or(0, |t| t.value);
        let arg = |n: usize| self.operand(n).ok_or(ExprError::MissingOperand(target));
        let old = match target {
            GLOBAL_VARS => self.env.global(arg(1)?)?,
            FLAGS => i32::from(self.env.flag(arg(1)?)?),
            THREAD_VARS => self.env.thread_var(arg(1)?)?,
            DATA_ACCESS => self.data(arg(1)?, arg(2)?)?,
            FAR_THREAD_VARS => self.far_thread_var(arg(1)?, arg(2)?)?,
            // `$L`, `$FL` and anything else read as 0 and store nowhere.
            _ => 0,
        };
        let new = match op {
            ASSIGN => right,
            KEEP_ASSIGN => old,
            INCREMENT => old.wrapping_add(1),
            DECREMENT => old.wrapping_sub(1),
            _ => {
                // INVARIANT: every other assignment kind has an operator.
                let binary = compound_operator(op).expect("compound assignment");
                // INVARIANT: compound_operator returns only operators `arithmetic` handles.
                arithmetic(binary, old, right).expect("binary operator")
            }
        };
        match target {
            GLOBAL_VARS => self.env.set_global(arg(1)?, new)?,
            FLAGS => self.env.set_flag(arg(1)?, new != 0)?,
            THREAD_VARS => self.env.set_thread_var(arg(1)?, new)?,
            FAR_THREAD_VARS => {
                let (thread, index) = (arg(1)?, arg(2)?);
                self.env.set_far_thread_var(thread, index, new)?;
            }
            _ => {}
        }
        self.env.set_thread_var(RESULT_WORD, new)
    }
}

/// `Game.exe` 0x4300C0..0x430148, the same for compound assignments (0x4302C9..).
fn arithmetic(kind: u8, l: i32, r: i32) -> Option<i32> {
    Some(match kind {
        MULTIPLY => l.wrapping_mul(r),
        // `i32::MIN / -1` faults in the game; it wraps here.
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
        // x86 masks the shift count to 5 bits, as wrapping_shl/shr do; `sar` is signed.
        LEFT_SHIFT => l.wrapping_shl(r as u32),
        RIGHT_SHIFT => l.wrapping_shr(r as u32),
        BIT_AND => l & r,
        BIT_XOR => l ^ r,
        BIT_OR => l | r,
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
        // Guarded against zero like the plain operator (`Game.exe` 0x4302D2); impacto
        // divides without a check.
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
        KEEP_ASSIGN => "?=",
        _ => return None,
    })
}

fn is_binary(kind: u8) -> bool {
    matches!(kind, MULTIPLY..=GREATER | ASSIGN..=KEEP_ASSIGN) && kind != NEGATION
}

/// Displays the expression at `at` in infix form, e.g. `$W[2200] = 1`, for disassembly.
///
/// A precedence-climbing reading for people; it reads the compiler's output the way
/// [`eval`] computes it.
pub struct Display<'a> {
    pub code: &'a [u8],
    pub at: usize,
}

impl fmt::Display for Display<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut tokens = [Token::default(); MAX_TOKENS + 1];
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
            FAR_THREAD_VARS => call(self, "$FT", 2),
            // impacto: "in RN03_16A.scr there is an instruction parameter that is just =43".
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

    /// Memory for expression tests: 16 globals, 64 flags, 2 threads of 8 words (the
    /// running one is thread 0), labels at 1000 + n, buffer b's labels at 2000 * b + n.
    #[derive(Default)]
    pub(crate) struct TestEnv {
        pub globals: [i32; 16],
        pub flags: u64,
        pub threads: [[i32; 8]; 2],
    }

    fn check(len: usize, i: i32, err: fn(i32) -> ExprError) -> Result<usize, ExprError> {
        usize::try_from(i).ok().filter(|&i| i < len).ok_or(err(i))
    }

    fn far(thread: i32, index: i32) -> Result<(usize, usize), ExprError> {
        let t = (thread & 0x7FFF_FFFF) as usize;
        let i = usize::try_from(index).ok().filter(|&i| i < 8 && t < 2);
        i.map(|i| (t, i))
            .ok_or(ExprError::FarThreadVarOutOfRange { thread, index })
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
            Ok(self.threads[0][check(8, i, ExprError::ThreadVarOutOfRange)?])
        }
        fn set_thread_var(&mut self, i: i32, v: i32) -> Result<(), ExprError> {
            self.threads[0][check(8, i, ExprError::ThreadVarOutOfRange)?] = v;
            Ok(())
        }
        fn far_thread_var(&self, thread: i32, index: i32) -> Result<i32, ExprError> {
            let (t, i) = far(thread, index)?;
            Ok(self.threads[t][i])
        }
        fn set_far_thread_var(&mut self, thread: i32, index: i32, v: i32) -> Result<(), ExprError> {
            let (t, i) = far(thread, index)?;
            self.threads[t][i] = v;
            Ok(())
        }
        fn label_address(&self, label: i32) -> Result<i32, ExprError> {
            Ok(1000 + label)
        }
        fn far_label_address(&self, buffer: i32, label: i32) -> Result<i32, ExprError> {
            Ok(2000 * buffer + label)
        }
        fn data(&self, address: i32, index: i32) -> Result<i32, ExprError> {
            Ok(address * 100 + index)
        }
        fn random15(&mut self) -> Result<u32, ExprError> {
            Ok(0x4000)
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
    fn reduces_by_precedence_as_the_game_does() {
        let mut env = TestEnv::default();
        // 2 + 3 * 4, with * binding tighter (higher precedence).
        let e = expr(&[imm(2), op(ADD, 7), imm(3), op(MULTIPLY, 9), imm(4)]);
        assert_eq!(run(&e, &mut env), 14);
        // 10 - 3 - 2: the second subtraction waits for the next pass.
        let e = expr(&[imm(10), op(SUBTRACT, 7), imm(3), op(SUBTRACT, 7), imm(2)]);
        assert_eq!(run(&e, &mut env), 5);
        // 20 - 4 - 2 - 1 pairs as (20 - 4) - (2 - 1) in the game; left to right gives 13.
        let e = expr(&[
            imm(20),
            op(SUBTRACT, 7),
            imm(4),
            op(SUBTRACT, 7),
            imm(2),
            op(SUBTRACT, 7),
            imm(1),
        ]);
        assert_eq!(run(&e, &mut env), 15);
        let e = expr(&[imm(7), op(DIVIDE, 9), imm(0)]);
        assert_eq!(run(&e, &mut env), DIVIDED_BY_ZERO);
        let e = expr(&[imm(3), op(LESS, 1), imm(4)]);
        assert_eq!(run(&e, &mut env), 1);
    }

    #[test]
    fn assignments_store_return_the_right_side_and_fill_the_result_word() {
        let mut env = TestEnv::default();
        // $W[3] = 7 + 1
        let e = expr(&[
            op(GLOBAL_VARS, 10),
            imm(3),
            op(ASSIGN, 0),
            imm(7),
            op(ADD, 7),
            imm(1),
        ]);
        assert_eq!(run(&e, &mut env), 8);
        assert_eq!(env.globals[3], 8);
        // $W[1 + 2] += $W[3]: the index is reduced after the right side, the sum stored once.
        let e = expr(&[
            op(GLOBAL_VARS, 10),
            imm(1),
            op(ADD, 27),
            imm(2),
            op(ADD_ASSIGN, 0),
            op(GLOBAL_VARS, 10),
            imm(3),
        ]);
        assert_eq!(run(&e, &mut env), 8);
        assert_eq!(env.globals[3], 16);
        assert_eq!(env.threads[0][RESULT_WORD as usize], 16);
        // $F[40] = 1, then read it back.
        run(
            &expr(&[op(FLAGS, 10), imm(40), op(ASSIGN, 0), imm(1)]),
            &mut env,
        );
        assert_eq!(run(&expr(&[op(FLAGS, 10), imm(40)]), &mut env), 1);
        // $T[2]++ twice.
        for _ in 0..2 {
            run(
                &expr(&[op(THREAD_VARS, 10), imm(2), op(INCREMENT, 0)]),
                &mut env,
            );
        }
        assert_eq!(env.threads[0][2], 2);
        assert_eq!(env.threads[0][RESULT_WORD as usize], 2);
        // A bare `=43` stores nowhere but in the result word.
        assert_eq!(run(&expr(&[op(ASSIGN, 0), imm(43)]), &mut env), 43);
        assert_eq!(env.threads[0][RESULT_WORD as usize], 43);
    }

    #[test]
    fn reads_labels_data_threads_and_random() {
        let mut env = TestEnv::default();
        assert_eq!(run(&expr(&[op(LABEL_TABLE, 10), imm(4)]), &mut env), 1004);
        let e = expr(&[op(DATA_ACCESS, 10), op(LABEL_TABLE, 30), imm(1), imm(3)]);
        assert_eq!(run(&e, &mut env), 1001 * 100 + 3);
        let e = expr(&[op(FAR_LABEL_TABLE, 10), imm(2), imm(5)]);
        assert_eq!(run(&e, &mut env), 4005);
        // A negative $D address is a thread: word 6 of thread 1.
        env.threads[1][6] = 77;
        let e = expr(&[op(DATA_ACCESS, 10), imm(i32::MIN | 1), imm(6)]);
        assert_eq!(run(&e, &mut env), 77);
        assert_eq!(run(&expr(&[op(RANDOM, 10), imm(10)]), &mut env), 5);
        // The product is shifted unsigned.
        assert_eq!(run(&expr(&[op(RANDOM, 10), imm(-2)]), &mut env), 0x1_FFFF);
    }

    #[test]
    fn reports_errors() {
        let mut env = TestEnv::default();
        assert_eq!(eval(&[0x80, 0], 0, &mut env), Err(ExprError::Truncated));
        assert_eq!(eval(&[0], 0, &mut env), Err(ExprError::Empty));
        let e = expr(&[imm(1), imm(2)]);
        assert_eq!(eval(&e, 0, &mut env), Err(ExprError::Unreduced));
        let e = expr(&[op(GLOBAL_VARS, 10), imm(99)]);
        assert_eq!(eval(&e, 0, &mut env), Err(ExprError::GlobalOutOfRange(99)));
        let e = expr(&[op(0x2F, 0)]);
        assert_eq!(eval(&e, 0, &mut env), Err(ExprError::UnexpectedToken(0x2F)));
        let long: Vec<Vec<u8>> = (0..=MAX_TOKENS).map(|_| imm(1)).collect();
        assert_eq!(eval(&expr(&long), 0, &mut env), Err(ExprError::TooLong));
    }

    #[test]
    fn displays_infix() {
        let e = expr(&[
            op(GLOBAL_VARS, 10),
            imm(3),
            op(ASSIGN, 0),
            imm(7),
            op(ADD, 7),
            imm(1),
        ]);
        assert_eq!(Display { code: &e, at: 0 }.to_string(), "$W[3] = 7 + 1");
    }
}
