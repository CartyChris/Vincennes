//! Works out one expression exactly as written, for models that are bad at sums.

const MAX_DEPTH: usize = 60;

struct Reader<'a> {
    rest: std::iter::Peekable<std::str::Chars<'a>>,
    depth: usize,
}

type Outcome = Result<f64, String>;

pub fn evaluate(text: &str) -> Outcome {
    if text.len() > 2000 {
        return Err("the expression is too long".into());
    }
    let plain: String = text.replace(['×', '·'], "*").replace('÷', "/").replace(['−', '–'], "-").replace("**", "^");
    let mut reader = Reader { rest: plain.chars().peekable(), depth: 0 };
    let value = reader.sum()?;
    reader.space();
    match reader.rest.next() {
        Some(c) => Err(format!("there is an unexpected \u{201c}{c}\u{201d}")),
        None if value.is_finite() => Ok(value),
        None => Err("the result isn't a finite number".into()),
    }
}

/// Up to 15 digits, which is as exact as the sum itself is.
pub fn show(value: f64) -> String {
    if value == value.trunc() && value.abs() < 1e15 {
        return format!("{value:.0}");
    }
    let digits = 14 - value.abs().log10().floor() as i32;
    if !(0..=30).contains(&digits) {
        return format!("{value:e}");
    }
    let text = format!("{value:.*}", digits as usize);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

impl Reader<'_> {
    fn space(&mut self) {
        while self.rest.next_if(|c| c.is_whitespace()).is_some() {}
    }

    fn take(&mut self, c: char) -> bool {
        self.space();
        self.rest.next_if_eq(&c).is_some()
    }

    fn sum(&mut self) -> Outcome {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("there are too many brackets".into());
        }
        let mut value = self.product()?;
        loop {
            if self.take('+') {
                value += self.product()?;
            } else if self.take('-') {
                value -= self.product()?;
            } else {
                self.depth -= 1;
                return Ok(value);
            }
        }
    }

    fn product(&mut self) -> Outcome {
        let mut value = self.sign()?;
        loop {
            if self.take('*') {
                value *= self.sign()?;
            } else if self.take('/') {
                let by = self.sign()?;
                if by == 0.0 {
                    return Err("it divides by zero".into());
                }
                value /= by;
            } else if self.take('%') {
                // Before a value it is the remainder, otherwise it means percent.
                self.space();
                if self.rest.peek().is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '(' | '.')) {
                    let by = self.sign()?;
                    if by == 0.0 {
                        return Err("it divides by zero".into());
                    }
                    value %= by;
                } else {
                    value /= 100.0;
                }
            } else {
                return Ok(value);
            }
        }
    }

    fn sign(&mut self) -> Outcome {
        let mut minus = false;
        loop {
            if self.take('-') {
                minus = !minus;
            } else if !self.take('+') {
                break;
            }
        }
        let value = self.power()?;
        Ok(if minus { -value } else { value })
    }

    fn power(&mut self) -> Outcome {
        let base = self.value()?;
        if !self.take('^') {
            return Ok(base);
        }
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("there are too many powers".into());
        }
        let exponent = self.sign()?;
        self.depth -= 1;
        Ok(base.powf(exponent))
    }

    fn value(&mut self) -> Outcome {
        self.space();
        if self.take('(') {
            let value = self.sum()?;
            return if self.take(')') { Ok(value) } else { Err("a bracket is not closed".into()) };
        }
        let mut word = String::new();
        if self.rest.peek().is_some_and(|c| c.is_ascii_digit() || *c == '.') {
            while let Some(c) = self.rest.next_if(|c| c.is_ascii_digit() || matches!(c, '.' | '_')) {
                word.push(c);
            }
            // `1e6`, but not the constant e after a number.
            let mut ahead = self.rest.clone();
            if matches!(ahead.next(), Some('e' | 'E')) {
                let mark = ahead.next();
                let signed = matches!(mark, Some('+' | '-')) && ahead.next().is_some_and(|c| c.is_ascii_digit());
                if signed || mark.is_some_and(|c| c.is_ascii_digit()) {
                    word.push('e');
                    self.rest.next();
                    while let Some(c) = self.rest.next_if(|c| c.is_ascii_digit() || (matches!(c, '+' | '-') && word.ends_with('e'))) {
                        word.push(c);
                    }
                }
            }
            return word.replace('_', "").parse().map_err(|_| format!("\u{201c}{word}\u{201d} isn't a number"));
        }
        while let Some(c) = self.rest.next_if(|c| c.is_ascii_alphanumeric()) {
            word.push(c.to_ascii_lowercase());
        }
        match word.as_str() {
            "" => {
                return Err(self.rest.peek().map_or("it ends too early".into(), |c| format!("there is an unexpected \u{201c}{c}\u{201d}")))
            }
            "pi" => return Ok(std::f64::consts::PI),
            "e" => return Ok(std::f64::consts::E),
            _ => {}
        }
        if !self.take('(') {
            return Err(format!("\u{201c}{word}\u{201d} isn't known"));
        }
        let mut given = vec![self.sum()?];
        while self.take(',') || self.take(';') {
            given.push(self.sum()?);
        }
        if !self.take(')') {
            return Err("a bracket is not closed".into());
        }
        let one = given[0];
        Ok(match (word.as_str(), given.as_slice()) {
            ("sqrt", [_]) => one.sqrt(),
            ("abs", [_]) => one.abs(),
            ("floor", [_]) => one.floor(),
            ("ceil", [_]) => one.ceil(),
            ("round", [_]) => one.round(),
            ("round", [_, digits]) if (0.0..=12.0).contains(digits) => {
                let scale = 10f64.powi(*digits as i32);
                (one * scale).round() / scale
            }
            ("ln", [_]) => one.ln(),
            ("log" | "log10", [_]) => one.log10(),
            ("log", [_, base]) => one.log(*base),
            ("log2", [_]) => one.log2(),
            ("exp", [_]) => one.exp(),
            ("sin", [_]) => one.sin(),
            ("cos", [_]) => one.cos(),
            ("tan", [_]) => one.tan(),
            ("asin", [_]) => one.asin(),
            ("acos", [_]) => one.acos(),
            ("atan", [_]) => one.atan(),
            ("min", all) => all.iter().copied().fold(f64::INFINITY, f64::min),
            ("max", all) => all.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            ("sum", all) => all.iter().sum(),
            ("avg" | "mean", all) => all.iter().sum::<f64>() / all.len() as f64,
            _ => return Err(format!("{word}() isn't known, or takes other values")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn sums_come_out_right() {
        for (text, wanted) in [
            ("17 * 23", "391"),
            ("2 + 3 * 4 - 6 / 2", "11"),
            ("(2 + 3) × 4", "20"),
            ("-2 ^ 2", "-4"),
            ("2 ^ 3 ^ 2", "512"),
            ("2 ** 10", "1024"),
            ("10 / 3", "3.33333333333333"),
            ("0.1 + 0.2", "0.3"),
            ("200 * 15%", "30"),
            ("17 % 5", "2"),
            ("sqrt(2)", "1.4142135623731"),
            ("round(2.345, 2) + max(1, 2, 3)", "5.35"),
            ("1.5e3 + 1_000", "2500"),
            ("avg(1, 2, 6)", "3"),
        ] {
            assert_eq!(evaluate(text).map(show).as_deref(), Ok(wanted), "{text}");
        }
    }

    #[test]
    fn bad_input_is_explained() {
        for text in ["", "2 +", "(1", "1 / 0", "2 apples", "sqrt(-1)", "foo(1)", "1 2", "__import__('os')", "9^9^9"] {
            assert!(evaluate(text).is_err(), "{text}");
        }
        assert!(evaluate(&"(".repeat(1500)).is_err());
    }

    proptest! {
        #[test]
        fn nothing_makes_it_panic(text in "[0-9a-z+*/^%(),. -]{0,40}") {
            let _ = evaluate(&text).map(show);
        }

        #[test]
        fn whole_numbers_agree(a in -100_000i64..100_000, b in -100_000i64..100_000) {
            prop_assert_eq!(evaluate(&format!("{a} * {b} + {b}")).map(show), Ok((a * b + b).to_string()));
        }
    }
}
