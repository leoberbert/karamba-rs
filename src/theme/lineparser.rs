//! Port of SuperKaramba's `LineParser` (src/lineparser.cpp).
//!
//! There is no grammar: the meter is the first token of the line and every
//! property is searched on demand over the whole line, case-insensitively,
//! with the same rules as the original `QRegExp`s:
//!
//! * `getInt`:    `\W+KEY=(-?\d+)`
//! * `getColor`:  `\W+KEY=(-?\d+),(-?\d+),(-?\d+)(,(-?\d+))?`
//! * `getString`: `\W+KEY="([^"]*)"`, falling back to `KEY=(\S+)` (no `\W`)
//!   when the quoted capture is missing or empty; `%quote` becomes `"`.
//! * `getBoolean`: `true` / `1` / `on`.

use super::ast::Color;

pub struct LineParser<'a> {
    line: &'a str,
    meter: String,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `-?\d+` at the start of `s`; returns the value and the bytes consumed.
fn int_prefix(s: &str) -> Option<(i32, usize)> {
    let b = s.as_bytes();
    let start = usize::from(b.first() == Some(&b'-'));
    let end = start + b[start..].iter().take_while(|c| c.is_ascii_digit()).count();
    // QString::toInt() yields 0 on overflow.
    (end > start).then(|| (s[..end].parse().unwrap_or(0), end))
}

impl<'a> LineParser<'a> {
    pub fn new(line: &'a str) -> Self {
        let meter = line.split_whitespace().next().unwrap_or("").to_uppercase();
        Self { line, meter }
    }

    /// First token, upper-cased (`KARAMBA`, `TEXT`, `SENSOR=PROGRAM`, `<GROUP>`...).
    pub fn meter(&self) -> &str {
        &self.meter
    }

    /// Tries `parse` on the text following each case-insensitive `key=`, left to right.
    /// With `need_sep`, the key must be preceded by a non-word character (`\W+`).
    fn find<T>(
        &self,
        key: &str,
        need_sep: bool,
        mut parse: impl FnMut(&'a str) -> Option<T>,
    ) -> Option<T> {
        let hay = self.line.as_bytes();
        let pat = key.as_bytes();
        let n = pat.len();
        let mut i = 0;
        while i + n < hay.len() {
            // `pat` is ASCII, so a match always starts on a char boundary.
            if hay[i + n] == b'=' && hay[i..i + n].eq_ignore_ascii_case(pat) {
                let sep_ok = !need_sep
                    || self.line[..i]
                        .chars()
                        .next_back()
                        .is_some_and(|c| !is_word(c));
                if sep_ok {
                    if let Some(v) = parse(&self.line[i + n + 1..]) {
                        return Some(v);
                    }
                }
            }
            i += 1;
        }
        None
    }

    pub fn get_int(&self, key: &str, def: i32) -> i32 {
        self.find(key, true, |s| int_prefix(s).map(|(v, _)| v))
            .unwrap_or(def)
    }

    pub fn get_color(&self, key: &str) -> Option<Color> {
        self.find(key, true, |s| {
            let mut rest = s;
            let mut c = [0i32; 4];
            c[3] = 255;
            for (i, slot) in c.iter_mut().enumerate().take(3) {
                if i > 0 {
                    rest = rest.strip_prefix(',')?;
                }
                let (v, used) = int_prefix(rest)?;
                *slot = v;
                rest = &rest[used..];
            }
            if let Some((a, _)) = rest.strip_prefix(',').and_then(int_prefix) {
                c[3] = a;
            }
            let ch = |v: i32| v.clamp(0, 255) as u8;
            Some(Color {
                r: ch(c[0]),
                g: ch(c[1]),
                b: ch(c[2]),
                a: ch(c[3]),
            })
        })
    }

    pub fn get_string(&self, key: &str) -> Option<String> {
        let quoted = self.find(key, true, |s| {
            let body = s.strip_prefix('"')?;
            body.find('"').map(|end| &body[..end])
        });
        let raw = match quoted {
            Some(q) if !q.is_empty() => q,
            // Empty or missing quoted value: `KEY=(\S+)` anywhere in the line.
            // For `value=""` this yields the two quote characters, as in the original.
            _ => self.find(key, false, |s| {
                let end = s.find(char::is_whitespace).unwrap_or(s.len());
                (end > 0).then(|| &s[..end])
            })?,
        };
        Some(raw.replace("%quote", "\""))
    }

    pub fn get_bool(&self, key: &str, def: bool) -> bool {
        match self.get_string(key) {
            None => def,
            Some(v) => matches!(v.to_lowercase().as_str(), "true" | "1" | "on"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meter_is_first_token_uppercased() {
        assert_eq!(LineParser::new("  text x=1").meter(), "TEXT");
        assert_eq!(
            LineParser::new("sensor=program program=x").meter(),
            "SENSOR=PROGRAM"
        );
        assert_eq!(LineParser::new("<group> x=3").meter(), "<GROUP>");
        assert_eq!(LineParser::new("").meter(), "");
    }

    #[test]
    fn ints_need_a_separator_and_digits() {
        let lp = LineParser::new("bar fontw=9 w=abc W=-12 h=7");
        // `fontw=9` has a word char before `w`; `w=abc` has no digits.
        assert_eq!(lp.get_int("W", 0), -12);
        assert_eq!(lp.get_int("H", 0), 7);
        assert_eq!(lp.get_int("X", 42), 42);
    }

    #[test]
    fn colors_with_optional_alpha() {
        let lp = LineParser::new("text color=10,20,30 bgcolor=1,2,3,128");
        assert_eq!(
            lp.get_color("COLOR"),
            Some(Color {
                r: 10,
                g: 20,
                b: 30,
                a: 255
            })
        );
        assert_eq!(
            lp.get_color("BGCOLOR"),
            Some(Color {
                r: 1,
                g: 2,
                b: 3,
                a: 128
            })
        );
        assert_eq!(LineParser::new("text color=10,20").get_color("COLOR"), None);
        assert_eq!(
            LineParser::new("text color=300,-5,0").get_color("COLOR"),
            Some(Color::rgb(255, 0, 0))
        );
    }

    #[test]
    fn strings_quoted_unquoted_and_quirks() {
        let lp = LineParser::new(r#"text value="Hello %quoteWorld%quote" font=Vera format=%in"#);
        assert_eq!(lp.get_string("VALUE").as_deref(), Some("Hello \"World\""));
        assert_eq!(lp.get_string("FONT").as_deref(), Some("Vera"));
        assert_eq!(lp.get_string("FORMAT").as_deref(), Some("%in"));
        assert_eq!(lp.get_string("PATH"), None);
        // Empty quoted value falls back to `\S+`, which captures the quotes.
        assert_eq!(
            LineParser::new(r#"text value="" x=1"#)
                .get_string("VALUE")
                .as_deref(),
            Some("\"\"")
        );
        // The unquoted fallback has no `\W` guard.
        assert_eq!(
            LineParser::new("image xpath=a.png")
                .get_string("PATH")
                .as_deref(),
            Some("a.png")
        );
        // `PATH=` does not match `PATHROLL=`.
        assert_eq!(
            LineParser::new("image pathroll=r.png path=p.png")
                .get_string("PATH")
                .as_deref(),
            Some("p.png")
        );
    }

    #[test]
    fn program_value_is_found_after_sensor_program() {
        let lp = LineParser::new(r#"sensor=program program="uname -r" line=1"#);
        assert_eq!(lp.get_string("SENSOR").as_deref(), Some("program"));
        assert_eq!(lp.get_string("PROGRAM").as_deref(), Some("uname -r"));
    }

    #[test]
    fn booleans() {
        let lp = LineParser::new("karamba locked=true right=1 top=on bottom=yes");
        assert!(lp.get_bool("LOCKED", false));
        assert!(lp.get_bool("RIGHT", false));
        assert!(lp.get_bool("TOP", false));
        assert!(!lp.get_bool("BOTTOM", true));
        assert!(lp.get_bool("ONTOP", true));
    }

    #[test]
    fn non_ascii_text_is_safe() {
        let lp = LineParser::new("text value=\"Memória\" ção=1 x=5");
        assert_eq!(lp.get_string("VALUE").as_deref(), Some("Memória"));
        assert_eq!(lp.get_int("X", 0), 5);
    }
}
