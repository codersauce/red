//! Lua's `string.find`, `match`, `gmatch` and `gsub` with a limit on their work.
//!
//! The interpreter's instruction hook doesn't run inside a library call, so one
//! slow pattern could hold the editor for as long as it liked. This is the
//! matcher from Lua 5.5's `lstrlib.c`, with every step charged to the same
//! budget as the plugin's own instructions.

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use mlua::{Error, Lua, LuaString, MultiValue, Result, Value};

/// A step is much cheaper than an instruction, and honest patterns read a lot
/// of text.
const STEPS_PER_INSTRUCTION: usize = 16;
const CHARGE_INTERVAL: usize = 256 * STEPS_PER_INSTRUCTION;
const MAX_DEPTH: usize = 200;
const MAX_CAPTURES: usize = 32;
const SPECIALS: &[u8] = b"^$*+?.([%-";

/// The instructions a plugin has used in this turn, and how many it may use.
#[derive(Clone)]
pub(super) struct Budget {
    pub(super) used: Arc<AtomicUsize>,
    pub(super) limit: usize,
}

impl Budget {
    pub(super) fn charge(&self, instructions: usize) -> Result<()> {
        if self.used.fetch_add(instructions, Ordering::Relaxed) >= self.limit {
            return Err(Error::runtime("Lua instruction budget exhausted"));
        }
        Ok(())
    }
}

/// Replaces the four functions for the whole state, so methods such as
/// `text:find(…)` are limited too.
pub(super) fn install(lua: &Lua, budget: Budget, heap_limit: usize) -> Result<()> {
    let string = lua.globals().get::<mlua::Table>("string")?;
    for (name, positions) in [("find", true), ("match", false)] {
        let budget = budget.clone();
        string.set(
            name,
            lua.create_function(
                move |lua, (text, pattern, init, plain): (LuaString, LuaString, _, bool)| {
                    search(lua, &budget, positions, &text, &pattern, init, plain)
                },
            )?,
        )?;
    }
    let limit = budget.clone();
    string.set(
        "gmatch",
        lua.create_function(
            move |lua, (text, pattern, init): (LuaString, LuaString, _)| {
                gmatch(lua, limit.clone(), text, pattern, init)
            },
        )?,
    )?;
    string.set(
        "gsub",
        lua.create_function(
            move |lua, (text, pattern, with, count): (LuaString, LuaString, Value, _)| {
                gsub(lua, &budget, heap_limit, &text, &pattern, &with, count)
            },
        )?,
    )
}

/// Turns Lua's one-based `init`, which may count from the end, into an offset.
fn start(init: Option<i64>, len: usize) -> usize {
    match init.unwrap_or(1) {
        0 => 0,
        init if init > 0 => usize::try_from(init - 1).unwrap_or(usize::MAX),
        init => len.saturating_sub(usize::try_from(init.unsigned_abs()).unwrap_or(usize::MAX)),
    }
}

fn position(offset: usize) -> Value {
    Value::Integer(i64::try_from(offset).unwrap_or(i64::MAX))
}

fn search(
    lua: &Lua,
    budget: &Budget,
    positions: bool,
    text: &LuaString,
    pattern: &LuaString,
    init: Option<i64>,
    plain: bool,
) -> Result<MultiValue> {
    let (text, pattern) = (&*text.as_bytes(), &*pattern.as_bytes());
    let missing = || Ok(MultiValue::from_vec(vec![Value::Nil]));
    let init = start(init, text.len());
    if init > text.len() {
        return missing();
    }
    if positions && (plain || !pattern.iter().any(|byte| SPECIALS.contains(byte))) {
        budget.charge((text.len() - init + pattern.len()) / STEPS_PER_INSTRUCTION)?;
        return match memchr::memmem::find(&text[init..], pattern) {
            Some(found) => Ok(MultiValue::from_vec(vec![
                position(init + found + 1),
                position(init + found + pattern.len()),
            ])),
            None => missing(),
        };
    }
    let anchored = pattern.first() == Some(&b'^');
    let mut matcher = Matcher::new(text, &pattern[usize::from(anchored)..], budget);
    for from in init..=text.len() {
        if let Some(to) = matcher.matches(from)? {
            let mut found = Vec::new();
            if positions {
                found.extend([position(from + 1), position(to)]);
            }
            if !positions || !matcher.captures.is_empty() {
                matcher.push_captures(lua, from, to, &mut found)?;
            }
            matcher.settle()?;
            return Ok(MultiValue::from_vec(found));
        }
        if anchored {
            break;
        }
    }
    matcher.settle()?;
    missing()
}

fn gmatch(
    lua: &Lua,
    budget: Budget,
    text: LuaString,
    pattern: LuaString,
    init: Option<i64>,
) -> Result<mlua::Function> {
    let mut next = start(init, text.as_bytes().len());
    let mut previous = None;
    lua.create_function_mut(move |lua, _: MultiValue| {
        let (text, pattern) = (&*text.as_bytes(), &*pattern.as_bytes());
        let mut matcher = Matcher::new(text, pattern, &budget);
        let mut found = Vec::new();
        while next <= text.len() {
            let from = next;
            match matcher.matches(from)? {
                Some(to) if previous != Some(to) => {
                    next = to;
                    previous = Some(to);
                    matcher.push_captures(lua, from, to, &mut found)?;
                    break;
                }
                _ => next += 1,
            }
        }
        matcher.settle()?;
        Ok(MultiValue::from_vec(found))
    })
}

fn gsub(
    lua: &Lua,
    budget: &Budget,
    heap_limit: usize,
    text: &LuaString,
    pattern: &LuaString,
    with: &Value,
    count: Option<i64>,
) -> Result<(LuaString, usize)> {
    let template = match with {
        Value::Function(_) | Value::Table(_) => None,
        Value::String(_) | Value::Integer(_) | Value::Number(_) => {
            lua.coerce_string(with.clone())?
        }
        other => {
            return Err(Error::runtime(format!(
                "bad argument #3 to 'gsub' (string/function/table expected, got {})",
                other.type_name()
            )))
        }
    };
    let source = text;
    let (text, pattern) = (&*text.as_bytes(), &*pattern.as_bytes());
    let anchored = pattern.first() == Some(&b'^');
    let mut matcher = Matcher::new(text, &pattern[usize::from(anchored)..], budget);
    let limit = count.map_or(usize::MAX, |count| usize::try_from(count).unwrap_or(0));
    let mut output = Output {
        bytes: Vec::new(),
        limit: heap_limit,
    };
    let (mut from, mut previous, mut replaced, mut changed) = (0, None, 0, false);
    while replaced < limit {
        match matcher.matches(from)? {
            Some(to) if previous != Some(to) => {
                replaced += 1;
                if let Some(template) = &template {
                    matcher.expand(&template.as_bytes(), from, to, &mut output)?;
                    changed = true;
                } else {
                    // What the plugin's function does counts from here.
                    matcher.settle()?;
                    match matcher.replacement(lua, with, from, to)? {
                        Some(value) => {
                            output.add(&value.as_bytes())?;
                            changed = true;
                        }
                        None => output.add(&text[from..to])?,
                    }
                }
                from = to;
                previous = Some(to);
            }
            _ if from < text.len() => {
                output.add(&text[from..=from])?;
                from += 1;
            }
            _ => break,
        }
        if anchored {
            break;
        }
    }
    matcher.settle()?;
    if !changed {
        return Ok((source.clone(), replaced));
    }
    output.add(&text[from..])?;
    Ok((lua.create_string(output.bytes)?, replaced))
}

/// The result of `gsub`. It is built outside Lua's own heap, so it has the same
/// limit here.
struct Output {
    bytes: Vec<u8>,
    limit: usize,
}

impl Output {
    fn add(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(Error::MemoryError("not enough memory".to_owned()));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Capture {
    Open(usize),
    Closed(usize, usize),
    Position(usize),
}

struct Matcher<'a> {
    text: &'a [u8],
    pattern: &'a [u8],
    captures: Vec<Capture>,
    depth: usize,
    steps: usize,
    budget: &'a Budget,
}

impl<'a> Matcher<'a> {
    fn new(text: &'a [u8], pattern: &'a [u8], budget: &'a Budget) -> Self {
        Self {
            text,
            pattern,
            captures: Vec::new(),
            depth: MAX_DEPTH,
            steps: 0,
            budget,
        }
    }

    fn step(&mut self, steps: usize) -> Result<()> {
        self.steps += steps;
        if self.steps >= CHARGE_INTERVAL {
            self.settle()?;
        }
        Ok(())
    }

    /// Charges the steps taken since the last time.
    fn settle(&mut self) -> Result<()> {
        let steps = std::mem::take(&mut self.steps);
        self.budget.charge(steps / STEPS_PER_INSTRUCTION)
    }

    /// The end of a match that starts exactly at `from`.
    fn matches(&mut self, from: usize) -> Result<Option<usize>> {
        self.depth = MAX_DEPTH;
        self.captures.clear();
        self.run(from, 0)
    }

    /// The byte at a pattern offset. Like Lua's strings, a pattern ends in NUL.
    fn at(&self, p: usize) -> u8 {
        self.pattern.get(p).copied().unwrap_or(0)
    }

    fn run(&mut self, s: usize, p: usize) -> Result<Option<usize>> {
        if self.depth == 0 {
            return Err(Error::runtime("pattern too complex"));
        }
        self.depth -= 1;
        let end = self.run_from(s, p)?;
        self.depth += 1;
        Ok(end)
    }

    fn run_from(&mut self, mut s: usize, mut p: usize) -> Result<Option<usize>> {
        loop {
            self.step(1)?;
            if p >= self.pattern.len() {
                return Ok(Some(s));
            }
            match self.pattern[p] {
                b'(' if self.at(p + 1) == b')' => {
                    return self.open(s, p + 2, Capture::Position(s));
                }
                b'(' => return self.open(s, p + 1, Capture::Open(s)),
                b')' => return self.close(s, p + 1),
                b'$' if p + 1 == self.pattern.len() => {
                    return Ok((s == self.text.len()).then_some(s));
                }
                b'%' if self.at(p + 1) == b'b' => {
                    let Some(end) = self.balanced(s, p + 2)? else {
                        return Ok(None);
                    };
                    s = end;
                    p += 4;
                    continue;
                }
                b'%' if self.at(p + 1) == b'f' => {
                    p += 2;
                    if self.at(p) != b'[' {
                        return Err(Error::runtime("missing '[' after '%f' in pattern"));
                    }
                    let end = self.class_end(p)?;
                    let before = s.checked_sub(1).map_or(0, |s| self.text[s]);
                    let after = self.text.get(s).copied().unwrap_or(0);
                    if self.in_set(before, p, end - 1) || !self.in_set(after, p, end - 1) {
                        return Ok(None);
                    }
                    p = end;
                    continue;
                }
                b'%' if self.at(p + 1).is_ascii_digit() => {
                    let Some(end) = self.repeated(s, self.at(p + 1))? else {
                        return Ok(None);
                    };
                    s = end;
                    p += 2;
                    continue;
                }
                _ => {}
            }
            let end = self.class_end(p)?;
            let suffix = self.at(end);
            if !self.single(s, p, end)? {
                if !matches!(suffix, b'*' | b'?' | b'-') {
                    return Ok(None);
                }
                p = end + 1;
                continue;
            }
            match suffix {
                b'?' => {
                    if let Some(found) = self.run(s + 1, end + 1)? {
                        return Ok(Some(found));
                    }
                    p = end + 1;
                }
                b'+' => return self.longest(s + 1, p, end),
                b'*' => return self.longest(s, p, end),
                b'-' => return self.shortest(s, p, end),
                _ => {
                    s += 1;
                    p = end;
                }
            }
        }
    }

    fn longest(&mut self, s: usize, p: usize, end: usize) -> Result<Option<usize>> {
        let mut last = s;
        while self.single(last, p, end)? {
            last += 1;
        }
        loop {
            if let Some(found) = self.run(last, end + 1)? {
                return Ok(Some(found));
            }
            if last == s {
                return Ok(None);
            }
            last -= 1;
        }
    }

    fn shortest(&mut self, mut s: usize, p: usize, end: usize) -> Result<Option<usize>> {
        loop {
            if let Some(found) = self.run(s, end + 1)? {
                return Ok(Some(found));
            }
            if !self.single(s, p, end)? {
                return Ok(None);
            }
            s += 1;
        }
    }

    fn open(&mut self, s: usize, p: usize, capture: Capture) -> Result<Option<usize>> {
        if self.captures.len() >= MAX_CAPTURES {
            return Err(Error::runtime("too many captures"));
        }
        self.captures.push(capture);
        let found = self.run(s, p)?;
        if found.is_none() {
            self.captures.pop();
        }
        Ok(found)
    }

    fn close(&mut self, s: usize, p: usize) -> Result<Option<usize>> {
        let open =
            self.captures
                .iter()
                .enumerate()
                .rev()
                .find_map(|(index, capture)| match capture {
                    Capture::Open(from) => Some((index, *from)),
                    _ => None,
                });
        let Some((index, from)) = open else {
            return Err(Error::runtime("invalid pattern capture"));
        };
        self.captures[index] = Capture::Closed(from, s);
        let found = self.run(s, p)?;
        if found.is_none() {
            self.captures[index] = Capture::Open(from);
        }
        Ok(found)
    }

    /// `%1` to `%9`: the text of an earlier capture again.
    fn repeated(&mut self, s: usize, digit: u8) -> Result<Option<usize>> {
        let capture = digit
            .checked_sub(b'1')
            .and_then(|index| self.captures.get(usize::from(index)));
        let (from, to) = match capture {
            Some(Capture::Closed(from, to)) => (*from, *to),
            // Lua compares against a position capture's length, which never fits.
            Some(Capture::Position(_)) => return Ok(None),
            Some(Capture::Open(_)) | None => return Err(invalid_capture(digit)),
        };
        self.step((to - from) / STEPS_PER_INSTRUCTION)?;
        Ok(self.text[s..]
            .starts_with(&self.text[from..to])
            .then_some(s + to - from))
    }

    /// `%bxy`: from an `x` to the `y` that balances it.
    fn balanced(&mut self, s: usize, p: usize) -> Result<Option<usize>> {
        if p + 1 >= self.pattern.len() {
            return Err(Error::runtime(
                "malformed pattern (missing arguments to '%b')",
            ));
        }
        let (open, close) = (self.pattern[p], self.pattern[p + 1]);
        if self.text.get(s) != Some(&open) {
            return Ok(None);
        }
        let mut nested = 1;
        for index in s + 1..self.text.len() {
            self.step(1)?;
            let byte = self.text[index];
            if byte == close {
                nested -= 1;
                if nested == 0 {
                    return Ok(Some(index + 1));
                }
            } else if byte == open {
                nested += 1;
            }
        }
        Ok(None)
    }

    /// The offset after the single character class that starts at `p`.
    fn class_end(&mut self, p: usize) -> Result<usize> {
        let mut end = p + 1;
        match self.pattern[p] {
            b'%' if end == self.pattern.len() => {
                Err(Error::runtime("malformed pattern (ends with '%')"))
            }
            b'%' => Ok(end + 1),
            b'[' => {
                if self.at(end) == b'^' {
                    end += 1;
                }
                loop {
                    if end >= self.pattern.len() {
                        return Err(Error::runtime("malformed pattern (missing ']')"));
                    }
                    end += 1;
                    if self.pattern[end - 1] == b'%' && end < self.pattern.len() {
                        end += 1;
                    }
                    if self.at(end) == b']' {
                        break;
                    }
                }
                self.step((end - p) / STEPS_PER_INSTRUCTION)?;
                Ok(end + 1)
            }
            _ => Ok(end),
        }
    }

    fn single(&mut self, s: usize, p: usize, end: usize) -> Result<bool> {
        self.step(1 + (end - p) / STEPS_PER_INSTRUCTION)?;
        let Some(&byte) = self.text.get(s) else {
            return Ok(false);
        };
        Ok(match self.pattern[p] {
            b'.' => true,
            b'%' => in_class(byte, self.pattern[p + 1]),
            b'[' => self.in_set(byte, p, end - 1),
            other => other == byte,
        })
    }

    /// Whether the set from the `[` at `p` to the `]` at `end` holds a byte.
    fn in_set(&self, byte: u8, mut p: usize, end: usize) -> bool {
        let negated = self.at(p + 1) == b'^';
        if negated {
            p += 1;
        }
        p += 1;
        while p < end {
            if self.pattern[p] == b'%' {
                p += 1;
                if in_class(byte, self.at(p)) {
                    return !negated;
                }
            } else if self.at(p + 1) == b'-' && p + 2 < end {
                if (self.pattern[p]..=self.pattern[p + 2]).contains(&byte) {
                    return !negated;
                }
                p += 2;
            } else if self.pattern[p] == byte {
                return !negated;
            }
            p += 1;
        }
        negated
    }

    fn capture(&self, lua: &Lua, index: usize) -> Result<Value> {
        match self.captures[index] {
            Capture::Closed(from, to) => lua.create_string(&self.text[from..to]).map(Value::String),
            Capture::Position(at) => Ok(position(at + 1)),
            Capture::Open(_) => Err(Error::runtime("unfinished capture")),
        }
    }

    /// Every capture, or the whole match if the pattern has none.
    fn push_captures(
        &self,
        lua: &Lua,
        from: usize,
        to: usize,
        values: &mut Vec<Value>,
    ) -> Result<()> {
        if self.captures.is_empty() {
            values.push(Value::String(lua.create_string(&self.text[from..to])?));
        }
        for index in 0..self.captures.len() {
            values.push(self.capture(lua, index)?);
        }
        Ok(())
    }

    /// Asks a function or table for the text to use instead of this match.
    fn replacement(
        &self,
        lua: &Lua,
        with: &Value,
        from: usize,
        to: usize,
    ) -> Result<Option<LuaString>> {
        let value = match with {
            Value::Function(function) => {
                let mut captures = Vec::new();
                self.push_captures(lua, from, to, &mut captures)?;
                function.call(MultiValue::from_vec(captures))?
            }
            // Only the first capture is looked up, whatever the others hold.
            Value::Table(table) if self.captures.is_empty() => {
                table.get(lua.create_string(&self.text[from..to])?)?
            }
            Value::Table(table) => table.get(self.capture(lua, 0)?)?,
            _ => Value::Nil,
        };
        match value {
            Value::Nil | Value::Boolean(false) => Ok(None),
            Value::String(_) | Value::Integer(_) | Value::Number(_) => lua.coerce_string(value),
            other => Err(Error::runtime(format!(
                "invalid replacement value (a {})",
                other.type_name()
            ))),
        }
    }

    /// Adds a replacement string with its `%0` to `%9` filled in.
    fn expand(
        &mut self,
        template: &[u8],
        from: usize,
        to: usize,
        output: &mut Output,
    ) -> Result<()> {
        self.step(template.len())?;
        let mut bytes = template.iter();
        while let Some(&byte) = bytes.next() {
            if byte != b'%' {
                output.add(&[byte])?;
                continue;
            }
            match bytes.next() {
                Some(b'%') => output.add(b"%")?,
                Some(b'0') => output.add(&self.text[from..to])?,
                Some(b'1') if self.captures.is_empty() => {
                    output.add(&self.text[from..to])?;
                }
                Some(digit @ b'1'..=b'9') => match self.captures.get(usize::from(digit - b'1')) {
                    Some(Capture::Closed(from, to)) => {
                        output.add(&self.text[*from..*to])?;
                    }
                    Some(Capture::Position(at)) => {
                        output.add((at + 1).to_string().as_bytes())?;
                    }
                    Some(Capture::Open(_)) => {
                        return Err(Error::runtime("unfinished capture"));
                    }
                    None => return Err(invalid_capture(*digit)),
                },
                _ => return Err(Error::runtime("invalid use of '%' in replacement string")),
            }
        }
        Ok(())
    }
}

fn invalid_capture(digit: u8) -> Error {
    Error::runtime(format!("invalid capture index %{}", char::from(digit)))
}

fn in_class(byte: u8, class: u8) -> bool {
    let held = match class.to_ascii_lowercase() {
        b'a' => byte.is_ascii_alphabetic(),
        b'c' => byte.is_ascii_control(),
        b'd' => byte.is_ascii_digit(),
        b'g' => byte.is_ascii_graphic(),
        b'l' => byte.is_ascii_lowercase(),
        b'p' => byte.is_ascii_punctuation(),
        b's' => matches!(byte, b' ' | b'\t'..=b'\r'),
        b'u' => byte.is_ascii_uppercase(),
        b'w' => byte.is_ascii_alphanumeric(),
        b'x' => byte.is_ascii_hexdigit(),
        b'z' => byte == 0,
        _ => return class == byte,
    };
    held != class.is_ascii_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limited(limit: usize) -> (Lua, Arc<AtomicUsize>) {
        let lua = Lua::new();
        let used = Arc::new(AtomicUsize::new(0));
        let budget = Budget {
            used: used.clone(),
            limit,
        };
        install(&lua, budget, 1024 * 1024).unwrap();
        (lua, used)
    }

    #[test]
    fn a_slow_pattern_runs_out_of_budget() {
        for code in [
            "return ('a'):rep(26):find(('a?'):rep(26) .. ('a'):rep(26))",
            "return ('a'):rep(3000):match(('.-'):rep(6) .. 'b')",
            "return ('a'):rep(3000):gmatch(('.-'):rep(6) .. 'b')()",
            "return ('a'):rep(3000):gsub(('.-'):rep(6) .. 'b', '')",
            "return ('('):rep(1000000):find('%b()')",
            "return ('a'):rep(20000):gsub('b*', ('%1'):rep(20000))",
        ] {
            let (lua, _) = super::super::limited_state(16 * 1024 * 1024, 100_000).unwrap();
            let error = lua.load(code).exec().unwrap_err().to_string();
            assert!(error.contains("instruction budget exhausted"), "{error}");
        }
    }

    #[test]
    fn reading_a_large_text_stays_within_a_turn() {
        let (lua, used) = limited(super::super::TURN_LIMIT);
        let lines: usize = lua
            .load(
                "local text, n = ('some words here\\n'):rep(200000), 0
                 for line in text:gmatch('([^\\n]*)\\n') do n = n + #line // 15 end
                 return n",
            )
            .eval()
            .unwrap();
        assert_eq!(lines, 200_000);
        assert!(used.load(Ordering::Relaxed) < super::super::TURN_LIMIT / 2);
    }

    #[test]
    fn a_growing_replacement_stops_at_the_heap_limit() {
        let (lua, _) = limited(usize::MAX);
        let error = lua
            .load("return ('a'):rep(100000):gsub('a', ('b'):rep(100000))")
            .exec()
            .unwrap_err()
            .to_string();
        assert!(error.contains("not enough memory"), "{error}");
    }

    #[test]
    fn one_replacement_stops_at_the_heap_limit_too() {
        let budget = Budget {
            used: Arc::new(AtomicUsize::new(0)),
            limit: usize::MAX,
        };
        let text = [b'a'; 1000];
        let mut matcher = Matcher::new(&text, b"", &budget);
        let mut output = Output {
            bytes: Vec::new(),
            limit: 4500,
        };
        let template = b"%0".repeat(1000);
        assert!(matcher.expand(&template, 0, 1000, &mut output).is_err());
        assert_eq!(output.bytes.len(), 4000);
    }

    /// Compares every function with the interpreter's own over many small
    /// patterns and texts, including broken ones.
    #[test]
    fn results_agree_with_lua() {
        let (lua, _) = limited(usize::MAX);
        let original = Lua::new();
        let code = r#"
            local seed, count = ...
            local function random(n)
              seed = (seed * 1103515245 + 12345) % 2147483648
              return seed // 65536 % n + 1
            end
            local pieces = { 'a', 'b', '.', '%a', '%s', '%W', '%d', '[ab]', '[^a%s]', '[a-c]',
              '[]]', '[%]x]', '[a-]', '(', ')', '()', '*', '+', '-', '?', '^', '$', '%1', '%2',
              '%b()', '%f[%a]', '%f[%A]', '%', '[', '%.', '\0', '\xe9', '[\x80-\xff]' }
            local letters = { 'a', 'b', 'c', 'x', ' ', '(', ')', ']', '1', '\n', '\v', '\0', '\xe9', 'ab', '-' }
            local with = { '<%0>', '%1', '[%2]', '%%', '%', '%x', 7, 1.5, '', true,
              { a = 'A', b = false, ab = 3, [1] = 'one' }, { a = {} },
              function(x, y) if y then return y end return x == 'a' and 'Z' end,
              function() return {} end }
            local out = {}
            local function show(ok, ...)
              if not ok then return 'error' end
              local parts = {}
              for i = 1, select('#', ...) do
                local value = select(i, ...)
                parts[i] = type(value) .. ':' .. tostring(value)
              end
              return table.concat(parts, ',')
            end
            for n = 1, count do
              local text, pattern = '', ''
              for _ = 1, random(9) - 1 do text = text .. letters[random(#letters)] end
              for _ = 1, random(6) - 1 do pattern = pattern .. pieces[random(#pieces)] end
              local init, limit = random(14) - 7, random(5) - 1
              if init == 7 then init = nil end
              if limit == 4 then limit = nil end
              local function all()
                local list = {}
                for a, b in text:gmatch(pattern, init) do
                  list[#list + 1] = show(true, a, b)
                end
                return table.concat(list, ';')
              end
              out[n] = string.format('%q %q %s find %s plain %s match %s gmatch %s gsub %s',
                text, pattern, init,
                show(pcall(string.find, text, pattern, init)),
                show(pcall(string.find, text, pattern, init, true)),
                show(pcall(string.match, text, pattern, init)),
                show(pcall(all)),
                show(pcall(string.gsub, text, pattern, with[random(#with)], limit)))
            end
            return out
        "#;
        let run = |lua: &Lua| -> Vec<String> {
            let found: Vec<LuaString> = lua.load(code).call((20_261_223, 30_000)).unwrap();
            found
                .iter()
                .map(|line| line.display().to_string())
                .collect()
        };
        let mut matched = 0;
        for (ours, lua) in run(&lua).iter().zip(&run(&original)) {
            assert_eq!(ours, lua);
            matched += usize::from(lua.contains(" find number"));
        }
        assert!(matched > 3_000, "only {matched} patterns found something");
    }
}
