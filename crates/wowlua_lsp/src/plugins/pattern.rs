//! Lua 5.1 pattern matching (`string.find`, `match`, `gmatch`, `gsub`) for the
//! plugin sandbox: a port of `lstrlib.c` whose work is metered.
//!
//! The C matcher backtracks without bound inside a single C call, where the
//! VM's hooks never run (`("a"):rep(30):find(("a*"):rep(30) .. "b")` takes
//! hours), and recurses once per pattern item, so a long pattern overflows the
//! C stack. This port charges each step to the plugin's instruction budget and
//! stops recursing at 200 levels as Lua 5.2+ does ("pattern too complex").
//! Otherwise it follows 5.1, quirks included: a pattern ends at its first `\0`,
//! `%z` matches one, `string.find("abc", "", 10)` returns `4, 3`, a `%` that
//! ends a `gsub` replacement appends a `\0`. `tests` compares it with the C
//! implementation.

use mlua::prelude::*;
use std::sync::Arc;

use super::sandbox::{reenter, trusted_chunk, Budget, MEMORY_LIMIT};

const L_ESC: u8 = b'%';
const SPECIALS: &[u8] = b"^$*+?.([%-";
const MAX_CAPTURES: usize = 32;
/// Recursion limit of the matcher (Lua 5.2+'s `MAXCCALLS`).
const MAX_DEPTH: usize = 200;
const CAP_UNFINISHED: isize = -1;
const CAP_POSITION: isize = -2;
/// Steps are charged to the budget in batches, so its clock is read every
/// `CHARGE_BATCH` steps rather than on each one.
const CHARGE_BATCH: u64 = 256;
/// A step is about as much work as one VM instruction; scanning or copying
/// this many bytes counts as one.
const BYTES_PER_STEP: usize = 64;

/// `string.gmatch`, keeping the iterator's state in Lua upvalues: a Rust
/// closure holding the subject would pin a Lua reference per iterator, and
/// mlua panics once a Lua 5.1 state has ~8000 of those.
const GMATCH: &str = r#"
local check, step = ...
return function(s, p)
    s, p = check(s, p)
    local pos = 0
    local function advance(nextpos, ...)
        if nextpos ~= nil then
            pos = nextpos
            return ...
        end
    end
    return function()
        return advance(step(s, p, pos))
    end
end
"#;

/// Replace `find`, `match`, `gmatch` and `gsub` in the sandbox `string` table.
pub(super) fn install(lua: &Lua, string: &LuaTable, budget: &Arc<Budget>) -> LuaResult<()> {
    let b = budget.clone();
    string.raw_set("find", lua.create_function(move |lua, args: LuaMultiValue| find_aux(lua, &b, &args, true))?)?;
    let b = budget.clone();
    string.raw_set("match", lua.create_function(move |lua, args: LuaMultiValue| find_aux(lua, &b, &args, false))?)?;
    let b = budget.clone();
    string.raw_set("gsub", lua.create_function(move |lua, args: LuaMultiValue| gsub(lua, &b, &args))?)?;

    let check = lua.create_function(|lua, args: LuaMultiValue| {
        Ok((check_string(lua, &args, 0, "gmatch")?, check_string(lua, &args, 1, "gmatch")?))
    })?;
    let b = budget.clone();
    let step = lua.create_function(move |lua, (s, p, pos): (LuaString, LuaString, usize)| {
        gmatch_step(lua, &b, &s.as_bytes(), &p.as_bytes(), pos)
    })?;
    let gmatch: LuaFunction = trusted_chunk(lua, GMATCH, "=gmatch")?.call((check, step))?;
    string.raw_set("gmatch", gmatch)
}

// ── Arguments (luaL_check*/luaL_opt* equivalents) ──────────────────────────────

fn type_name(value: Option<&LuaValue>) -> &'static str {
    match value {
        None => "no value",
        Some(LuaValue::Integer(_) | LuaValue::Number(_)) => "number",
        Some(LuaValue::UserData(_) | LuaValue::LightUserData(_)) => "userdata",
        Some(v) => v.type_name(),
    }
}

fn bad_argument(i: usize, fname: &str, msg: &str) -> LuaError {
    LuaError::runtime(format!("bad argument #{} to '{fname}' ({msg})", i + 1))
}

/// A string argument; numbers are converted, as `luaL_checklstring` does.
fn check_string(lua: &Lua, args: &LuaMultiValue, i: usize, fname: &str) -> LuaResult<LuaString> {
    let value = args.get(i);
    if let Some(v @ (LuaValue::String(_) | LuaValue::Integer(_) | LuaValue::Number(_))) = value
        && let Some(s) = lua.coerce_string(v.clone())?
    {
        return Ok(s);
    }
    Err(bad_argument(i, fname, &format!("string expected, got {}", type_name(value))))
}

/// An optional integer argument (`luaL_optinteger`): numbers truncate toward zero.
fn opt_integer(lua: &Lua, args: &LuaMultiValue, i: usize, fname: &str, default: i64) -> LuaResult<i64> {
    match args.get(i) {
        None | Some(LuaNil) => Ok(default),
        Some(v) => match lua.coerce_number(v.clone())? {
            Some(n) => Ok(n as i64),
            None => Err(bad_argument(i, fname, &format!("number expected, got {}", type_name(Some(v))))),
        },
    }
}

/// The pattern as the C code sees it: up to its first `\0`.
fn c_pattern(p: &[u8]) -> &[u8] {
    p.iter().position(|&b| b == 0).map_or(p, |end| &p[..end])
}

/// A relative string position (`posrelat`): negative counts back from the end.
fn posrelat(pos: i64, len: usize) -> i64 {
    let pos = if pos < 0 { pos + len as i64 + 1 } else { pos };
    pos.max(0)
}

// ── Metering ───────────────────────────────────────────────────────────────────

struct Meter<'b> {
    budget: &'b Budget,
    pending: u64,
}

impl<'b> Meter<'b> {
    fn new(budget: &'b Budget) -> Self {
        Meter { budget, pending: 0 }
    }

    fn add(&mut self, steps: u64) -> LuaResult<()> {
        self.pending += steps;
        if self.pending >= CHARGE_BATCH {
            self.flush()?;
        }
        Ok(())
    }

    fn step(&mut self) -> LuaResult<()> {
        self.add(1)
    }

    fn bytes(&mut self, n: usize) -> LuaResult<()> {
        self.add((n / BYTES_PER_STEP) as u64)
    }

    fn flush(&mut self) -> LuaResult<()> {
        let steps = std::mem::take(&mut self.pending);
        self.budget.charge(steps)
    }
}

// ── The matcher ────────────────────────────────────────────────────────────────

fn error(msg: &str) -> LuaError {
    LuaError::runtime(msg)
}

struct MatchState<'a, 'b> {
    src: &'a [u8],
    /// The pattern, without a leading `^` anchor; reading past its end yields 0
    /// like the C string's terminator.
    pat: &'a [u8],
    level: usize,
    /// `(start, len)` per capture; `len` may be `CAP_UNFINISHED`/`CAP_POSITION`.
    capture: [(usize, isize); MAX_CAPTURES],
    depth: usize,
    meter: Meter<'b>,
}

impl<'a, 'b> MatchState<'a, 'b> {
    fn new(src: &'a [u8], pat: &'a [u8], budget: &'b Budget) -> Self {
        MatchState { src, pat, level: 0, capture: [(0, 0); MAX_CAPTURES], depth: 0, meter: Meter::new(budget) }
    }

    fn p(&self, i: usize) -> u8 {
        self.pat.get(i).copied().unwrap_or(0)
    }

    /// The subject byte at `i`, or the terminator's 0 at its end.
    fn s(&self, i: usize) -> u8 {
        self.src.get(i).copied().unwrap_or(0)
    }

    fn check_capture(&self, l: u8) -> LuaResult<usize> {
        let l = l.wrapping_sub(b'1') as usize;
        if l >= self.level || self.capture[l].1 == CAP_UNFINISHED {
            return Err(error("invalid capture index"));
        }
        Ok(l)
    }

    fn capture_to_close(&self) -> LuaResult<usize> {
        (0..self.level)
            .rev()
            .find(|&l| self.capture[l].1 == CAP_UNFINISHED)
            .ok_or_else(|| error("invalid pattern capture"))
    }

    /// The index just past the single-character class starting at `p`.
    fn class_end(&mut self, mut p: usize) -> LuaResult<usize> {
        let c = self.p(p);
        p += 1;
        match c {
            L_ESC => {
                if self.p(p) == 0 {
                    return Err(error("malformed pattern (ends with '%')"));
                }
                Ok(p + 1)
            }
            b'[' => {
                if self.p(p) == b'^' {
                    p += 1;
                }
                loop {
                    if self.p(p) == 0 {
                        return Err(error("malformed pattern (missing ']')"));
                    }
                    let c = self.p(p);
                    p += 1;
                    if c == L_ESC && self.p(p) != 0 {
                        p += 1;
                    }
                    self.meter.step()?;
                    if self.p(p) == b']' {
                        return Ok(p + 1);
                    }
                }
            }
            _ => Ok(p),
        }
    }

    /// Whether `c` is in the `[...]` set spanning `p` (the `[`) to `ec` (the `]`).
    fn match_bracket_class(&mut self, c: u8, mut p: usize, ec: usize) -> LuaResult<bool> {
        let mut sig = true;
        if self.p(p + 1) == b'^' {
            sig = false;
            p += 1;
        }
        loop {
            p += 1;
            if p >= ec {
                return Ok(!sig);
            }
            self.meter.step()?;
            if self.p(p) == L_ESC {
                p += 1;
                if match_class(c, self.p(p)) {
                    return Ok(sig);
                }
            } else if self.p(p + 1) == b'-' && p + 2 < ec {
                p += 2;
                if self.p(p - 2) <= c && c <= self.p(p) {
                    return Ok(sig);
                }
            } else if self.p(p) == c {
                return Ok(sig);
            }
        }
    }

    fn single_match(&mut self, c: u8, p: usize, ep: usize) -> LuaResult<bool> {
        Ok(match self.p(p) {
            b'.' => true,
            L_ESC => match_class(c, self.p(p + 1)),
            b'[' => self.match_bracket_class(c, p, ep - 1)?,
            pc => pc == c,
        })
    }

    fn match_balance(&mut self, s: usize, p: usize) -> LuaResult<Option<usize>> {
        if self.p(p) == 0 || self.p(p + 1) == 0 {
            return Err(error("unbalanced pattern"));
        }
        if self.s(s) != self.p(p) {
            return Ok(None);
        }
        let (b, e) = (self.p(p), self.p(p + 1));
        let mut cont = 1;
        let mut s = s;
        loop {
            s += 1;
            if s >= self.src.len() {
                return Ok(None);
            }
            self.meter.step()?;
            if self.src[s] == e {
                cont -= 1;
                if cont == 0 {
                    return Ok(Some(s + 1));
                }
            } else if self.src[s] == b {
                cont += 1;
            }
        }
    }

    fn max_expand(&mut self, s: usize, p: usize, ep: usize) -> LuaResult<Option<usize>> {
        let mut i = 0;
        while s + i < self.src.len() && self.single_match(self.src[s + i], p, ep)? {
            self.meter.step()?;
            i += 1;
        }
        loop {
            if let Some(res) = self.do_match(s + i, ep + 1)? {
                return Ok(Some(res));
            }
            if i == 0 {
                return Ok(None);
            }
            i -= 1;
        }
    }

    fn min_expand(&mut self, mut s: usize, p: usize, ep: usize) -> LuaResult<Option<usize>> {
        loop {
            if let Some(res) = self.do_match(s, ep + 1)? {
                return Ok(Some(res));
            }
            if s < self.src.len() && self.single_match(self.src[s], p, ep)? {
                s += 1;
            } else {
                return Ok(None);
            }
        }
    }

    fn start_capture(&mut self, s: usize, p: usize, what: isize) -> LuaResult<Option<usize>> {
        if self.level >= MAX_CAPTURES {
            return Err(error("too many captures"));
        }
        self.capture[self.level] = (s, what);
        self.level += 1;
        let res = self.do_match(s, p)?;
        if res.is_none() {
            self.level -= 1;
        }
        Ok(res)
    }

    fn end_capture(&mut self, s: usize, p: usize) -> LuaResult<Option<usize>> {
        let l = self.capture_to_close()?;
        self.capture[l].1 = (s - self.capture[l].0) as isize;
        let res = self.do_match(s, p)?;
        if res.is_none() {
            self.capture[l].1 = CAP_UNFINISHED;
        }
        Ok(res)
    }

    fn match_capture(&mut self, s: usize, l: u8) -> LuaResult<Option<usize>> {
        let l = self.check_capture(l)?;
        let (start, len) = self.capture[l];
        // A position capture has no text: as in C, its huge unsigned length
        // never fits.
        let Ok(len) = usize::try_from(len) else { return Ok(None) };
        self.meter.bytes(len)?;
        if self.src.len() - s >= len && self.src[start..start + len] == self.src[s..s + len] {
            Ok(Some(s + len))
        } else {
            Ok(None)
        }
    }

    fn do_match(&mut self, s: usize, p: usize) -> LuaResult<Option<usize>> {
        if self.depth >= MAX_DEPTH {
            return Err(error("pattern too complex"));
        }
        self.depth += 1;
        let res = self.match_inner(s, p);
        self.depth -= 1;
        res
    }

    fn match_inner(&mut self, mut s: usize, mut p: usize) -> LuaResult<Option<usize>> {
        loop {
            self.meter.step()?;
            match self.p(p) {
                b'(' => {
                    return if self.p(p + 1) == b')' {
                        self.start_capture(s, p + 2, CAP_POSITION)
                    } else {
                        self.start_capture(s, p + 1, CAP_UNFINISHED)
                    };
                }
                b')' => return self.end_capture(s, p + 1),
                L_ESC if self.p(p + 1) == b'b' => {
                    match self.match_balance(s, p + 2)? {
                        Some(next) => s = next,
                        None => return Ok(None),
                    }
                    p += 4;
                    continue;
                }
                L_ESC if self.p(p + 1) == b'f' => {
                    p += 2;
                    if self.p(p) != b'[' {
                        return Err(error("missing '[' after '%f' in pattern"));
                    }
                    let ep = self.class_end(p)?;
                    let previous = if s == 0 { 0 } else { self.src[s - 1] };
                    let current = self.s(s);
                    if self.match_bracket_class(previous, p, ep - 1)?
                        || !self.match_bracket_class(current, p, ep - 1)?
                    {
                        return Ok(None);
                    }
                    p = ep;
                    continue;
                }
                L_ESC if self.p(p + 1).is_ascii_digit() => {
                    match self.match_capture(s, self.p(p + 1))? {
                        Some(next) => s = next,
                        None => return Ok(None),
                    }
                    p += 2;
                    continue;
                }
                0 => return Ok(Some(s)),
                b'$' if self.p(p + 1) == 0 => {
                    return Ok((s == self.src.len()).then_some(s));
                }
                _ => {}
            }
            // A single-character class, possibly with a quantifier.
            let ep = self.class_end(p)?;
            let m = s < self.src.len() && self.single_match(self.src[s], p, ep)?;
            match self.p(ep) {
                b'?' => {
                    if m && let Some(res) = self.do_match(s + 1, ep + 1)? {
                        return Ok(Some(res));
                    }
                    p = ep + 1;
                }
                b'*' => return self.max_expand(s, p, ep),
                b'+' => return if m { self.max_expand(s + 1, p, ep) } else { Ok(None) },
                b'-' => return self.min_expand(s, p, ep),
                _ => {
                    if !m {
                        return Ok(None);
                    }
                    s += 1;
                    p = ep;
                }
            }
        }
    }

    /// Capture `i` of the match `s..e` (`push_onecapture`).
    fn capture_value(&self, lua: &Lua, i: usize, s: usize, e: usize) -> LuaResult<LuaValue> {
        if i >= self.level {
            if i == 0 {
                return Ok(LuaValue::String(lua.create_string(&self.src[s..e])?));
            }
            return Err(error("invalid capture index"));
        }
        let (start, len) = self.capture[i];
        match len {
            CAP_UNFINISHED => Err(error("unfinished capture")),
            CAP_POSITION => Ok(LuaValue::Integer(start as i64 + 1)),
            len => Ok(LuaValue::String(lua.create_string(&self.src[start..start + len as usize])?)),
        }
    }

    /// The captures of a match (`push_captures`); `whole` is the match itself,
    /// returned when the pattern has no captures.
    fn captures(&self, lua: &Lua, whole: Option<(usize, usize)>) -> LuaResult<Vec<LuaValue>> {
        let n = if self.level == 0 && whole.is_some() { 1 } else { self.level };
        let (s, e) = whole.unwrap_or((0, 0));
        (0..n).map(|i| self.capture_value(lua, i, s, e)).collect()
    }
}

fn match_class(c: u8, cl: u8) -> bool {
    // The C version calls the <ctype.h> predicates, i.e. the "C" locale: ASCII.
    let res = match cl.to_ascii_lowercase() {
        b'a' => c.is_ascii_alphabetic(),
        b'c' => c.is_ascii_control(),
        b'd' => c.is_ascii_digit(),
        b'l' => c.is_ascii_lowercase(),
        b'p' => c.is_ascii_punctuation(),
        b's' => matches!(c, b' ' | b'\t'..=b'\r'),
        b'u' => c.is_ascii_uppercase(),
        b'w' => c.is_ascii_alphanumeric(),
        b'x' => c.is_ascii_hexdigit(),
        b'z' => c == 0,
        _ => return cl == c,
    };
    if cl.is_ascii_lowercase() { res } else { !res }
}

/// Position of the first occurrence of `needle` in `hay` (`lmemfind`).
fn find_plain(hay: &[u8], needle: &[u8], meter: &mut Meter) -> LuaResult<Option<usize>> {
    let Some(&first) = needle.first() else { return Ok(Some(0)) };
    if needle.len() > hay.len() {
        return Ok(None);
    }
    let last_start = hay.len() - needle.len();
    let mut i = 0;
    while i <= last_start {
        let Some(offset) = hay[i..=last_start].iter().position(|&b| b == first) else {
            meter.bytes(last_start + 1 - i)?;
            return Ok(None);
        };
        meter.bytes(offset + needle.len())?;
        meter.step()?;
        let at = i + offset;
        if hay[at..at + needle.len()] == *needle {
            return Ok(Some(at));
        }
        i = at + 1;
    }
    Ok(None)
}

// ── The library functions ──────────────────────────────────────────────────────

/// `string.find` (`find`) and `string.match` (`!find`): `str_find_aux`.
fn find_aux(lua: &Lua, budget: &Budget, args: &LuaMultiValue, find: bool) -> LuaResult<LuaMultiValue> {
    let fname = if find { "find" } else { "match" };
    let subject = check_string(lua, args, 0, fname)?;
    let pattern = check_string(lua, args, 1, fname)?;
    let s = subject.as_bytes();
    let p = pattern.as_bytes();
    let init = posrelat(opt_integer(lua, args, 2, fname, 1)?, s.len()) - 1;
    let init = (init.max(0) as usize).min(s.len());
    let cpat = c_pattern(&p);
    let plain = args.get(3).is_some_and(|v| !matches!(v, LuaNil | LuaValue::Boolean(false)));

    if find && (plain || !cpat.iter().any(|c| SPECIALS.contains(c))) {
        let mut meter = Meter::new(budget);
        let found = find_plain(&s[init..], &p, &mut meter)?;
        meter.flush()?;
        return match found {
            Some(at) => Ok(LuaMultiValue::from_vec(vec![
                LuaValue::Integer((init + at + 1) as i64),
                LuaValue::Integer((init + at + p.len()) as i64),
            ])),
            None => Ok(LuaMultiValue::from_vec(vec![LuaNil])),
        };
    }

    let (pat, anchor) = match cpat.first() {
        Some(b'^') => (&cpat[1..], true),
        _ => (cpat, false),
    };
    let mut ms = MatchState::new(&s, pat, budget);
    let mut s1 = init;
    loop {
        ms.level = 0;
        if let Some(e) = ms.do_match(s1, 0)? {
            ms.meter.flush()?;
            let values = if find {
                let mut values = vec![LuaValue::Integer(s1 as i64 + 1), LuaValue::Integer(e as i64)];
                values.extend(ms.captures(lua, None)?);
                values
            } else {
                ms.captures(lua, Some((s1, e)))?
            };
            return Ok(LuaMultiValue::from_vec(values));
        }
        if s1 >= s.len() || anchor {
            break;
        }
        s1 += 1;
    }
    ms.meter.flush()?;
    Ok(LuaMultiValue::from_vec(vec![LuaNil]))
}

/// One `gmatch` iteration from byte `pos` (`gmatch_aux`): the position to
/// resume from followed by the captures, or nothing when there's no match left.
fn gmatch_step(lua: &Lua, budget: &Budget, s: &[u8], p: &[u8], pos: usize) -> LuaResult<LuaMultiValue> {
    let mut ms = MatchState::new(s, c_pattern(p), budget);
    let mut src = pos;
    while src <= s.len() {
        ms.level = 0;
        if let Some(e) = ms.do_match(src, 0)? {
            ms.meter.flush()?;
            // An empty match moves on at least one position.
            let next = if e == src { e + 1 } else { e };
            let mut values = vec![LuaValue::Integer(next as i64)];
            values.extend(ms.captures(lua, Some((src, e)))?);
            return Ok(LuaMultiValue::from_vec(values));
        }
        src += 1;
    }
    ms.meter.flush()?;
    Ok(LuaMultiValue::new())
}

enum Replacement {
    Text(Vec<u8>),
    Function(LuaFunction),
    Table(LuaTable),
}

/// Appends to the result of a `gsub`, which mlua's memory limit can't see while
/// it's a Rust buffer.
struct Output(Vec<u8>);

impl Output {
    fn push(&mut self, bytes: &[u8], meter: &mut Meter) -> LuaResult<()> {
        if self.0.len() + bytes.len() > MEMORY_LIMIT {
            return Err(LuaError::MemoryError("not enough memory".into()));
        }
        meter.bytes(bytes.len())?;
        self.0.extend_from_slice(bytes);
        Ok(())
    }
}

/// `string.gsub` (`str_gsub`).
fn gsub(lua: &Lua, budget: &Budget, args: &LuaMultiValue) -> LuaResult<(LuaString, i64)> {
    let subject = check_string(lua, args, 0, "gsub")?;
    let pattern = check_string(lua, args, 1, "gsub")?;
    let src = subject.as_bytes();
    let p = pattern.as_bytes();
    // `luaL_optint`: a C int.
    let max_n = i64::from(opt_integer(lua, args, 3, "gsub", src.len() as i64 + 1)? as i32);
    let cpat = c_pattern(&p);
    let (pat, anchor) = match cpat.first() {
        Some(b'^') => (&cpat[1..], true),
        _ => (cpat, false),
    };
    let repl = match args.get(2) {
        Some(v @ (LuaValue::String(_) | LuaValue::Integer(_) | LuaValue::Number(_))) => {
            let text = lua.coerce_string(v.clone())?.map(|s| s.as_bytes().to_vec()).unwrap_or_default();
            Replacement::Text(text)
        }
        Some(LuaValue::Function(f)) => Replacement::Function(f.clone()),
        Some(LuaValue::Table(t)) => Replacement::Table(t.clone()),
        _ => return Err(bad_argument(2, "gsub", "string/function/table expected")),
    };

    let mut ms = MatchState::new(&src, pat, budget);
    let mut out = Output(Vec::new());
    let mut pos = 0;
    let mut n: i64 = 0;
    while n < max_n {
        ms.level = 0;
        let e = ms.do_match(pos, 0)?;
        if let Some(e) = e {
            n += 1;
            add_value(lua, &mut ms, &mut out, &repl, pos, e)?;
        }
        match e {
            Some(e) if e > pos => pos = e,
            _ if pos < src.len() => {
                out.push(&src[pos..=pos], &mut ms.meter)?;
                pos += 1;
            }
            _ => break,
        }
        if anchor {
            break;
        }
    }
    out.push(&src[pos..], &mut ms.meter)?;
    ms.meter.flush()?;
    Ok((lua.create_string(&out.0)?, n))
}

/// Append the replacement for the match `s..e` (`add_value`/`add_s`).
fn add_value(lua: &Lua, ms: &mut MatchState, out: &mut Output, repl: &Replacement, s: usize, e: usize) -> LuaResult<()> {
    let value = match repl {
        Replacement::Text(text) => {
            let mut i = 0;
            while i < text.len() {
                ms.meter.step()?;
                if text[i] != L_ESC {
                    out.push(&text[i..=i], &mut ms.meter)?;
                } else {
                    i += 1;
                    // A trailing `%` reads the C string's terminator.
                    let c = text.get(i).copied().unwrap_or(0);
                    if !c.is_ascii_digit() {
                        out.push(&[c], &mut ms.meter)?;
                    } else if c == b'0' {
                        out.push(&ms.src[s..e], &mut ms.meter)?;
                    } else {
                        match ms.capture_value(lua, usize::from(c - b'1'), s, e)? {
                            LuaValue::String(cap) => out.push(&cap.as_bytes(), &mut ms.meter)?,
                            other => out.push(other.to_string()?.as_bytes(), &mut ms.meter)?,
                        }
                    }
                }
                i += 1;
            }
            return Ok(());
        }
        Replacement::Function(f) => {
            let captures = LuaMultiValue::from_vec(ms.captures(lua, Some((s, e)))?);
            reenter(lua, || f.call::<LuaValue>(captures))?
        }
        // `__index` is plugin code.
        Replacement::Table(t) => {
            let key = ms.capture_value(lua, 0, s, e)?;
            reenter(lua, || t.get::<LuaValue>(key))?
        }
    };
    match value {
        LuaNil | LuaValue::Boolean(false) => out.push(&ms.src[s..e], &mut ms.meter),
        LuaValue::String(text) => out.push(&text.as_bytes(), &mut ms.meter),
        v @ (LuaValue::Integer(_) | LuaValue::Number(_)) => match lua.coerce_string(v)? {
            Some(text) => out.push(&text.as_bytes(), &mut ms.meter),
            None => Ok(()),
        },
        other => Err(error(&format!("invalid replacement value (a {})", type_name(Some(&other))))),
    }
}

#[cfg(test)]
mod tests {
    use super::super::sandbox::Sandbox;
    use mlua::prelude::*;

    /// Serializes an expression's results (or "ERROR") the same way in both
    /// VMs. Errors are compared by message in `error_messages_match_lua`.
    const PRELUDE: &str = r##"
local function pack(...) return { n = select("#", ...), ... } end
local function ser(t, from)
    local out = {}
    for i = from, t.n do
        local v = t[i]
        out[#out + 1] = type(v) .. ":" .. tostring(v)
    end
    return table.concat(out, ",")
end
local function collect(it)
    local out = {}
    for _ = 1, 100 do
        local r = pack(it())
        if r[1] == nil then
            out[#out + 1] = "end/" .. r.n
            break
        end
        out[#out + 1] = "{" .. ser(r, 1) .. "}"
    end
    return table.concat(out, " ")
end
local function upper(...) return table.concat({ ... }, "|"):upper() end
local function none() return nil end
local function no() return false end
local function num() return 42 end
local function yes() return true end
local lookup = { a = "A", hello = 1, [2] = "two", l = false }
local function run(f)
    local r = pack(pcall(f))
    if not r[1] then return "ERROR" end
    return ser(r, 2)
end
"##;

    struct Vms {
        reference: Lua,
        sandbox: Sandbox,
    }

    impl Vms {
        fn new() -> Self {
            Vms { reference: Lua::new(), sandbox: Sandbox::for_tests() }
        }

        /// `expr`'s results in the C library and in the sandbox.
        fn eval(&self, expr: &str) -> (Vec<u8>, Vec<u8>) {
            let source = format!("{PRELUDE}\nreturn run(function() return {expr} end)");
            let reference: LuaString = self.reference.load(&source).eval().unwrap();
            let sandboxed = self
                .sandbox
                .guarded(|_| self.sandbox.eval_chunk(source.as_bytes(), "=test"))
                .unwrap_or_else(|e| panic!("{expr}: {e}"));
            let LuaValue::String(sandboxed) = sandboxed else { panic!("{expr}: not a string") };
            (reference.as_bytes().to_vec(), sandboxed.as_bytes().to_vec())
        }

        fn assert_same(&self, expr: &str) {
            let (reference, sandboxed) = self.eval(expr);
            assert_eq!(
                String::from_utf8_lossy(&sandboxed),
                String::from_utf8_lossy(&reference),
                "{expr}",
            );
        }
    }

    #[test]
    fn matches_lua_on_a_corpus() {
        let vms = Vms::new();
        let subjects = [
            r#""hello world""#, r#""""#, r#""aaa""#, r#""  key = value -- c""#,
            r#""f(a(b)c)d""#, r#""THE (quick) fox""#, r#""a.b.c""#, r#""x\0y\0z""#,
            r#""\200\201abc\255""#, r#""123 abc 4.5e3""#, "12345",
        ];
        let patterns = [
            r#""o""#, r#""l+""#, r#""^hel""#, r#""^""#, r#""$""#, r#""o$""#, r#""^$""#, r#""x^""#,
            r#""a$b""#, r#""%a+""#, r#""%d+""#, r#""%s+""#, r#""%w+""#, r#""%p""#, r#""%c""#,
            r#""%x+""#, r#""%u""#, r#""%l+""#, r#""%z""#, r#""%A+""#, r#""%S+""#,
            r#""[%a_][%w_]*""#, r#""[^%s]+""#, r#""[a-c]+""#, r#""[]]""#, r#""[^]]+""#,
            r#""[%]]""#, r#""[a-]+""#, r#""[-a]+""#, r#""[a%-z]""#, r#""[%w%.]+""#, r#""a*""#,
            r#""a-""#, r#""a?""#, r#""a+""#, r#"".-b""#, r#"".*b""#, r#""(a*(.)%w(%s*))""#,
            r#""%b()""#, r#""%bxy""#, r#""%f[%w]%w+""#, r#""%f[%W]""#, r#""%f[%a]""#,
            r#""(h)(e)(l)""#, r#""()ll()""#, r#""(a)%1""#, r#""((a)(b))""#, r#""(l)(l)%2%1""#,
            r#""%.""#, r#""%%""#, r#""x\0y""#, r#""\0""#, r#""[\200-\255]+""#, r#""(%w+)%s*=%s*(%w+)""#,
            r#""""#, r#""()""#, r#""^(%s*)(.-)(%s*)$""#, r#""%d%d?%d?""#, r#""[%d.]+e?%d*""#,
            // Malformed: compared as errors.
            r#""%""#, r#""[a""#, r#""[^""#, r#""%b""#, r#""%ba""#, r#""%f""#, r#""%fx""#,
            r#""(""#, r#"")""#, r#""%1""#, r#""(.)%2""#, r#""(()""#, r#""(a)%0""#,
        ];
        let inits = ["", ", 1", ", 3", ", -2", ", 0", ", 100", ", -100"];
        for subject in subjects {
            for pattern in patterns {
                for init in inits {
                    vms.assert_same(&format!("string.find({subject}, {pattern}{init})"));
                    vms.assert_same(&format!("string.match({subject}, {pattern}{init})"));
                }
                vms.assert_same(&format!("string.find({subject}, {pattern}, 1, true)"));
                vms.assert_same(&format!("collect(string.gmatch({subject}, {pattern}))"));
                for repl in [
                    r#""<%0>""#, r#""%1-%1""#, r#""%%""#, r#""%x""#, r#""end%""#, r#""%2""#, "7",
                    "upper", "none", "no", "num", "yes", "lookup", "true",
                ] {
                    vms.assert_same(&format!("string.gsub({subject}, {pattern}, {repl})"));
                }
                for max in ["0", "1", "2", "-1", "2.7", "nil"] {
                    vms.assert_same(&format!(r##"string.gsub({subject}, {pattern}, "#", {max})"##));
                }
            }
        }
        // Method syntax, argument conversion and checking.
        for expr in [
            r#"("hello"):find("l")"#, r#"("hello"):gsub("l", "L")"#, r#"collect(("a,b"):gmatch("[^,]+"))"#,
            r#"string.find(12345, 3)"#, r#"string.gsub(12345, 3, 9)"#, r#"string.find("a1", "%d", "2")"#,
            r#"string.find("abc", "b", 1, false)"#, r#"string.find("a.c", ".", 1, 1)"#,
            r#"string.find()"#, r#"string.find("a")"#, r#"string.find("a", {})"#,
            r#"string.find("a", "a", {})"#, r#"string.gsub("a", "a")"#, r#"string.gsub("a", "a", {}, "x")"#,
            r#"collect(string.gmatch("a", {}))"#, r#"string.match("  x  ", "^%s*(.-)%s*$")"#,
            r#"string.gsub("abc", "", "-")"#, r#"string.gsub("abc", ".-", "x")"#, r#"string.gsub("hello", "^h", "H")"#,
            r#"string.gsub("abc", "%w", "%0%0")"#, r#"collect(string.gmatch("aaa", "a*"))"#,
            r#"collect(string.gmatch("abc", "^a"))"#, r#"collect(string.gmatch("abc", "()"))"#,
        ] {
            vms.assert_same(expr);
        }
    }

    /// A deterministic xorshift generator, so failures reproduce.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
            items[(self.next() % items.len() as u64) as usize]
        }
    }

    /// A Lua string literal for any bytes.
    fn quote(s: &str) -> String {
        s.bytes().map(|b| format!("\\{b:03}")).collect::<Vec<_>>().concat()
    }

    #[test]
    fn matches_lua_on_random_patterns() {
        let vms = Vms::new();
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let tokens = [
            "a", "b", ".", "%a", "%d", "%s", "%w", "%p", "%z", "[ab]", "[^a]", "[a-c]", "[%d%s]",
            "(", ")", "()", "*", "+", "-", "?", "^", "$", "%b()", "%f[%w]", "%f[%s]", "%1", "%2",
            "%", "[", "]", "x", "%%", "%.",
        ];
        let alphabet = ["a", "b", "c", "(", ")", " ", "1", ".", "x", "\0"];
        let repls = ["<%0>", "%1", "%2", "-", "%%", ""];
        for _ in 0..3000 {
            let pattern: String = (0..1 + rng.next() % 6).map(|_| rng.pick(&tokens)).collect();
            let subject: String = (0..rng.next() % 12).map(|_| rng.pick(&alphabet)).collect();
            let init = rng.pick(&["", ", 2", ", -3", ", 0", ", 20"]);
            let (p, s) = (quote(&pattern), quote(&subject));
            vms.assert_same(&format!(r#"string.find("{s}", "{p}"{init})"#));
            vms.assert_same(&format!(r#"string.match("{s}", "{p}"{init})"#));
            vms.assert_same(&format!(r#"collect(string.gmatch("{s}", "{p}"))"#));
            vms.assert_same(&format!(r#"string.gsub("{s}", "{p}", "{}")"#, quote(rng.pick(&repls))));
            vms.assert_same(&format!(r#"string.gsub("{s}", "{p}", upper)"#));
        }
    }

    #[test]
    fn error_messages_match_lua() {
        let vms = Vms::new();
        let mut calls = vec![
            "string.gsub('abc(a)', '(a)', '%2')".to_string(),
            "string.gsub('abc(a)', 'a', true)".to_string(),
        ];
        for pattern in [
            "%", "[a", "[^", "%b", "%ba", "%f", "%fx", "(", ")", "%1", "(.)%2", "(()", "(a)%0",
            &"()".repeat(33),
        ] {
            calls.push(format!("string.find('abc(a)', {pattern:?})"));
            calls.push(format!("string.gsub('abc(a)', {pattern:?}, '')"));
        }
        for call in calls {
            let source = format!("return select(2, pcall(function() return {call} end))");
            let reference: String = vms.reference.load(&source).set_name("reference").eval().unwrap();
            let sandboxed = vms
                .sandbox
                .guarded(|_| vms.sandbox.eval_chunk(source.as_bytes(), "=test"))
                .unwrap()
                .to_string()
                .unwrap();
            // C's `luaL_error` prefixes the caller's position, which mlua
            // reports in the traceback instead.
            let message = reference.split_once("]:1: ").map_or(reference.as_str(), |(_, m)| m);
            assert!(sandboxed.contains(message), "{call}: expected {message:?} in {sandboxed:?}");
        }
    }
}
