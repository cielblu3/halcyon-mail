//! Finds a one-time code (a sign-in or verification code) in a message.
//!
//! Only mail that talks about a code is considered, and the number closest after the
//! words "code", "verification" and the like wins. Prices, years, phone numbers and
//! long account numbers are left alone. The window has its own copy of these rules
//! (ui/smart.js); keep the two in step.

const KEYWORDS: &[&str] = &[
    "verification code", "security code", "login code", "sign-in code", "signin code", "confirmation code",
    "one-time", "one time", "passcode", "otp", "2fa", "two-factor", "authentication code", "verify", "verification",
    "code", "pin",
];

/// Plain text of an HTML body: tags dropped, entities for spaces decoded, whitespace squeezed.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Skip <style> and <script> blocks entirely.
        if !in_tag && (lower[i..].starts_with("<style") || lower[i..].starts_with("<script")) {
            let close = if lower[i..].starts_with("<style") { "</style>" } else { "</script>" };
            i = lower[i..].find(close).map(|p| i + p + close.len()).unwrap_or(bytes.len());
            out.push(' ');
            continue;
        }
        let c = html[i..].chars().next().unwrap();
        match c {
            '<' => { in_tag = true; out.push(' '); }
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
        i += c.len_utf8();
    }
    let out = out.replace("&nbsp;", " ").replace("&#160;", " ").replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The code in a message with this subject and plain text, if it has one.
pub fn find_otp(subject: &str, text: &str) -> Option<String> {
    let body: String = text.chars().take(4000).collect();
    let all = format!("{subject}\n{body}");
    let lower = all.to_lowercase();
    // Byte positions where a keyword ends.
    let mut marks: Vec<usize> = Vec::new();
    for k in KEYWORDS {
        let mut from = 0;
        while let Some(p) = lower[from..].find(k) {
            let start = from + p;
            let end = start + k.len();
            let before_ok = start == 0 || !lower[..start].chars().next_back().unwrap().is_alphanumeric();
            let after_ok = end >= lower.len() || !lower[end..].chars().next().unwrap().is_alphabetic() || k.len() > 4;
            if before_ok && after_ok {
                marks.push(end);
            }
            from = end;
        }
    }
    if marks.is_empty() {
        return None;
    }
    let subject_end = subject.len();
    let mut best: Option<(usize, String)> = None;
    for (start, end, code) in candidates(&all) {
        // Distance from the closest keyword before the number (or just after it: "123456 is your code").
        let before = marks.iter().filter(|&&m| m <= start).map(|&m| start - m).min();
        let after = marks.iter().filter(|&&m| m > end).map(|&m| m - end).min();
        let dist = match (before, after) {
            (Some(b), _) if b <= 120 => b,
            (_, Some(a)) if a <= 40 => a + 20,
            _ if start < subject_end => 200, // a lone number in the subject of a "code" mail
            _ => continue,
        };
        if best.as_ref().is_none_or(|(d, _)| dist < *d) {
            best = Some((dist, code));
        }
    }
    best.map(|(_, c)| c)
}

/// Numbers that look like codes: 4 to 8 digits, or two groups of 3 or 4 split by a space or dash.
fn candidates(s: &str) -> Vec<(usize, usize, String)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        // "G-552817": a one-letter prefix is fine.
        let letter_prefix = i >= 2 && b[i - 1] == b'-' && b[i - 2].is_ascii_uppercase() && (i < 3 || !b[i - 3].is_ascii_alphanumeric());
        if !b[i].is_ascii_digit() || (i > 0 && !letter_prefix && (b[i - 1].is_ascii_alphanumeric() || b"$#+/.:,-".contains(&b[i - 1]) || is_currency_before(s, i))) {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        let mut digits = s[start..i].to_string();
        let mut end = i;
        // "123 456" or "123-456"
        if (digits.len() == 3 || digits.len() == 4) && i + 1 < b.len() && (b[i] == b' ' || b[i] == b'-') && b[i + 1].is_ascii_digit() {
            let mut j = i + 1;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if j - (i + 1) == digits.len() {
                digits.push_str(&s[i + 1..j]);
                end = j;
            }
        }
        i = end.max(i);
        let next = b.get(end).copied();
        let followed_badly = matches!(next, Some(c) if c.is_ascii_alphanumeric() || c == b'%')
            || (matches!(next, Some(b'.' | b',' | b':' | b'/' | b'-')) && b.get(end + 1).is_some_and(|c| c.is_ascii_digit()));
        if followed_badly || digits.len() < 4 || digits.len() > 8 {
            continue;
        }
        if digits.len() == 4 && (digits.starts_with("19") || digits.starts_with("20")) {
            continue; // most likely a year
        }
        out.push((start, end, digits));
    }
    out
}

fn is_currency_before(s: &str, i: usize) -> bool {
    s[..i].trim_end().chars().next_back().is_some_and(|c| "€£¥₹$".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_codes() {
        assert_eq!(find_otp("Your Apple ID Code", "Your verification code is: 482913. Don't share it.").as_deref(), Some("482913"));
        assert_eq!(find_otp("Sign in to Example", "Use 731 905 to sign in. This code expires in 10 minutes.").as_deref(), Some("731905"));
        assert_eq!(find_otp("G-552817 is your Google verification code", "").as_deref(), Some("552817"));
        assert_eq!(find_otp("Your one-time passcode", "Passcode: 8841").as_deref(), Some("8841"));
    }

    #[test]
    fn ignores_other_numbers() {
        assert_eq!(find_otp("Your order 1234567 has shipped", "Total $129.99. Tracking 1Z999AA10123456784."), None);
        assert_eq!(find_otp("Meeting notes", "Call me at 555-0100 about the 2026 budget."), None);
        assert_eq!(find_otp("Use code SAVE20 at checkout", "Offer ends 12/31/2026. Save 20% today."), None);
    }

    #[test]
    fn strips_html() {
        let t = html_to_text("<style>p{color:red}</style><p>Your code&nbsp;is <b>604217</b></p>");
        assert_eq!(t, "Your code is 604217");
        assert_eq!(find_otp("Verify your email", &t).as_deref(), Some("604217"));
    }
}
