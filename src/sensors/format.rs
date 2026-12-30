//! Token substitution helpers matching the original `QString::replace` calls.

/// Replaces every ASCII-case-insensitive occurrence of `token` (`QRegExp(token, CaseInsensitive)`).
pub fn replace_all_ci(s: &str, token: &str, with: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = find_ci(rest, token) {
        out.push_str(&rest[..i]);
        out.push_str(with);
        rest = &rest[i + token.len()..];
    }
    out.push_str(rest);
    out
}

/// Replaces only the first occurrence (`indexOf` + `replace(index, len, ...)`).
pub fn replace_first_ci(s: &str, token: &str, with: &str) -> String {
    match find_ci(s, token) {
        Some(i) => format!("{}{with}{}", &s[..i], &s[i + token.len()..]),
        None => s.to_string(),
    }
}

/// Byte index of the first ASCII-case-insensitive match; `token` must be ASCII.
fn find_ci(s: &str, token: &str) -> Option<usize> {
    let (h, t) = (s.as_bytes(), token.as_bytes());
    if t.is_empty() || h.len() < t.len() {
        return None;
    }
    (0..=h.len() - t.len()).find(|&i| h[i..i + t.len()].eq_ignore_ascii_case(t))
}

/// Applies `(token, value)` pairs in order, replacing all matches case-insensitively.
pub fn apply_ci(fmt: &str, pairs: &[(&str, String)]) -> String {
    pairs
        .iter()
        .fold(fmt.to_string(), |acc, (t, v)| replace_all_ci(&acc, t, v))
}

/// `(int)(x + 0.5)`: C truncation after adding one half.
pub fn round_half_up(x: f64) -> i64 {
    (x + 0.5) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_insensitive_replacement() {
        assert_eq!(replace_all_ci("%IN / %in / %In", "%in", "5"), "5 / 5 / 5");
        assert_eq!(replace_first_ci("%v %V", "%v", "1"), "1 %V");
        assert_eq!(replace_all_ci("ção %x", "%x", "é"), "ção é");
        assert_eq!(
            apply_ci("%inkb %in", &[("%inkb", "8".into()), ("%in", "1".into())]),
            "8 1"
        );
    }
}
