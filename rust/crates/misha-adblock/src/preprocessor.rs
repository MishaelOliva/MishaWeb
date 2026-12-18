//! ABP/uBO conditional directive preprocessor (`!#if`, `!#else`, `!#endif`, `!#include`).

#[derive(Debug, Clone, Copy)]
struct ConditionalFrame {
    parent_active: bool,
    condition: bool,
    else_seen: bool,
}

/// Filters raw filter list lines by evaluating `!#if` / `!#else` / `!#endif` blocks
/// (with `env_chromium = true`) and dropping `!#include` directives, matching
/// `CompiledRuleSet.PreprocessLines`.
pub fn preprocess_lines<'a, I>(lines: I) -> Vec<&'a str>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut frames: Vec<ConditionalFrame> = Vec::new();
    let mut active = true;
    let mut output = Vec::new();

    for raw_line in lines {
        let line = raw_line.trim();
        if let Some(expr) = line.strip_prefix("!#if ") {
            let condition = evaluate_condition(expr);
            frames.push(ConditionalFrame {
                parent_active: active,
                condition,
                else_seen: false,
            });
            active = active && condition;
            continue;
        }
        if line == "!#else" {
            let Some(frame) = frames.pop() else {
                continue;
            };
            if frame.else_seen {
                frames.push(frame);
                active = false;
            } else {
                frames.push(ConditionalFrame {
                    parent_active: frame.parent_active,
                    condition: frame.condition,
                    else_seen: true,
                });
                active = frame.parent_active && !frame.condition;
            }
            continue;
        }
        if line == "!#endif" {
            if let Some(frame) = frames.pop() {
                active = frame.parent_active;
            }
            continue;
        }
        if line.starts_with("!#include ") {
            continue;
        }
        if active {
            output.push(raw_line);
        }
    }

    output
}

fn evaluate_condition(expression: &str) -> bool {
    let mut parser = ConditionParser::new(expression.as_bytes());
    let Some(result) = parser.parse_or() else {
        return false;
    };
    parser.skip_whitespace();
    parser.at_end() && result
}

struct ConditionParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> ConditionParser<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn at_end(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn skip_whitespace(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn parse_or(&mut self) -> Option<bool> {
        let mut value = self.parse_and()?;
        loop {
            self.skip_whitespace();
            if self.pos + 1 < self.bytes.len()
                && self.bytes[self.pos] == b'|'
                && self.bytes[self.pos + 1] == b'|'
            {
                self.pos += 2;
                let rhs = self.parse_and()?;
                value |= rhs;
            } else {
                return Some(value);
            }
        }
    }

    fn parse_and(&mut self) -> Option<bool> {
        let mut value = self.parse_unary()?;
        loop {
            self.skip_whitespace();
            if self.pos + 1 < self.bytes.len()
                && self.bytes[self.pos] == b'&'
                && self.bytes[self.pos + 1] == b'&'
            {
                self.pos += 2;
                let rhs = self.parse_unary()?;
                value &= rhs;
            } else {
                return Some(value);
            }
        }
    }

    fn parse_unary(&mut self) -> Option<bool> {
        self.skip_whitespace();
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'!' {
            self.pos += 1;
            return self.parse_unary().map(|inner| !inner);
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Option<bool> {
        self.skip_whitespace();
        if self.pos >= self.bytes.len() {
            return None;
        }

        if self.bytes[self.pos] == b'(' {
            self.pos += 1;
            let value = self.parse_or()?;
            self.skip_whitespace();
            if self.pos >= self.bytes.len() || self.bytes[self.pos] != b')' {
                return None;
            }
            self.pos += 1;
            return Some(value);
        }

        let start = self.pos;
        while self.pos < self.bytes.len()
            && (self.bytes[self.pos].is_ascii_alphanumeric()
                || matches!(self.bytes[self.pos], b'_' | b'-'))
        {
            self.pos += 1;
        }
        if self.pos == start {
            return None;
        }

        let ident = &self.bytes[start..self.pos];
        Some(ident.eq_ignore_ascii_case(b"env_chromium"))
    }
}
