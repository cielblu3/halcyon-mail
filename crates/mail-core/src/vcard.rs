//! Reading and writing vCards (RFC 2426 / 6350) for iCloud Contacts. Changes keep every line
//! the app doesn't edit (photo, UID, related people, custom fields).

use serde::{Deserialize, Serialize};

use crate::ics::{fold, parse_line, unfold};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Labeled {
    /// home, work, mobile, other…
    #[serde(default)]
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Card {
    #[serde(default)]
    pub uid: String,
    /// Shown name (FN).
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub first: String,
    #[serde(default)]
    pub last: String,
    #[serde(default)]
    pub company: String,
    #[serde(default)]
    pub job_title: String,
    #[serde(default)]
    pub emails: Vec<Labeled>,
    #[serde(default)]
    pub phones: Vec<Labeled>,
    /// Postal addresses as text, one per entry (lines separated by "\n").
    #[serde(default)]
    pub addresses: Vec<Labeled>,
    /// "YYYY-MM-DD".
    #[serde(default)]
    pub birthday: String,
    #[serde(default)]
    pub notes: String,
    /// Server location and version.
    #[serde(default)]
    pub href: String,
    #[serde(default)]
    pub etag: String,
    #[serde(default)]
    pub book: String,
    #[serde(default)]
    pub account: String,
}

/// Unescapes one vCard text value (\n, \, \; \\).
fn unesc(s: &str) -> String {
    crate::ics::unescape_text(s)
}

fn esc(s: &str) -> String {
    crate::ics::escape_text(s)
}

/// Splits a structured value (N, ADR, ORG) on unescaped ';'.
fn split_struct(v: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut it = v.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => {
                if let Some(n) = it.next() {
                    cur.push('\\');
                    cur.push(n);
                }
            }
            ';' => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().map(|p| unesc(&p)).collect()
}

/// "item1.EMAIL" -> ("item1", "EMAIL").
fn split_group(name: &str) -> (Option<&str>, &str) {
    match name.split_once('.') {
        Some((g, n)) => (Some(g), n),
        None => (None, name),
    }
}

fn label_of(params: &[(String, String)], apple_label: Option<&String>) -> String {
    if let Some(l) = apple_label {
        // Apple writes standard labels as _$!<Mobile>!$_.
        let l = l.trim_start_matches("_$!<").trim_end_matches(">!$_");
        return l.to_lowercase();
    }
    let mut types: Vec<String> = Vec::new();
    for (k, v) in params {
        if k == "TYPE" {
            types.extend(v.split(',').map(|t| t.trim().to_lowercase()));
        }
    }
    for t in ["mobile", "cell", "iphone", "home", "work", "main", "fax", "other"] {
        if types.iter().any(|x| x == t) {
            return if t == "cell" || t == "iphone" { "mobile".into() } else { t.into() };
        }
    }
    String::new()
}

/// Is this vCard a contact group rather than a person?
pub fn is_group(text: &str) -> bool {
    text.lines().any(|l| {
        let u = l.trim().to_ascii_uppercase();
        u == "X-ADDRESSBOOKSERVER-KIND:GROUP" || u == "KIND:GROUP"
    })
}

pub fn parse(text: &str) -> Card {
    let lines = unfold(text);
    let props: Vec<_> = lines.iter().filter_map(|l| parse_line(l)).collect();
    // Apple labels live on a separate line in the same group.
    let mut labels = std::collections::HashMap::new();
    for p in &props {
        let (g, n) = split_group(&p.name);
        if let (Some(g), "X-ABLABEL") = (g, n) {
            labels.insert(g.to_string(), unesc(&p.value));
        }
    }
    let mut c = Card::default();
    for p in &props {
        let (g, n) = split_group(&p.name);
        let label = || label_of(&p.params, g.and_then(|g| labels.get(g)));
        match n {
            "UID" => c.uid = p.value.trim().to_string(),
            "FN" => c.name = unesc(&p.value),
            "N" => {
                let parts = split_struct(&p.value);
                c.last = parts.first().cloned().unwrap_or_default();
                c.first = parts.get(1).cloned().unwrap_or_default();
            }
            "ORG" => c.company = split_struct(&p.value).into_iter().next().unwrap_or_default(),
            "TITLE" => c.job_title = unesc(&p.value),
            "EMAIL" if !p.value.trim().is_empty() => c.emails.push(Labeled { label: label(), value: p.value.trim().to_string() }),
            "TEL" if !p.value.trim().is_empty() => c.phones.push(Labeled { label: label(), value: unesc(p.value.trim()) }),
            "ADR" => {
                // PO box; extended; street; city; region; postal code; country
                let a = split_struct(&p.value);
                let get = |i: usize| a.get(i).map(|s| s.trim().to_string()).unwrap_or_default();
                let city_line = [get(3), get(4), get(5)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
                let text = [get(0), get(1), get(2), city_line, get(6)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
                if !text.is_empty() {
                    c.addresses.push(Labeled { label: label(), value: text });
                }
            }
            "BDAY" => {
                let v = p.value.trim();
                let digits: String = v.chars().filter(|c| c.is_ascii_digit()).collect();
                if digits.len() >= 8 {
                    c.birthday = format!("{}-{}-{}", &digits[0..4], &digits[4..6], &digits[6..8]);
                }
            }
            "NOTE" => c.notes = unesc(&p.value),
            _ => {}
        }
    }
    if c.name.trim().is_empty() {
        c.name = [c.first.as_str(), c.last.as_str()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" ");
        if c.name.is_empty() {
            c.name = c.company.clone();
        }
    }
    c
}

/// The shown name for what the form holds.
pub fn display_name(c: &Card) -> String {
    let n = [c.first.trim(), c.last.trim()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" ");
    if !n.is_empty() {
        n
    } else if !c.company.trim().is_empty() {
        c.company.trim().to_string()
    } else {
        c.emails.first().map(|e| e.value.clone()).unwrap_or_else(|| "No Name".into())
    }
}

fn type_param(label: &str, kind: &str) -> String {
    let l = label.trim().to_lowercase();
    let t = match (kind, l.as_str()) {
        ("TEL", "mobile") => "CELL".to_string(),
        (_, "") => return String::new(),
        (_, "home" | "work" | "other" | "main" | "fax") => l.to_uppercase(),
        _ => return String::new(),
    };
    format!(";TYPE={t}")
}

/// The lines the form owns, written fresh. Custom labels use Apple's item grouping.
fn owned_lines(c: &Card) -> Vec<String> {
    let mut out = vec![
        format!("N:{};{};;;", esc(c.last.trim()), esc(c.first.trim())),
        format!("FN:{}", esc(&display_name(c))),
    ];
    if !c.company.trim().is_empty() {
        out.push(format!("ORG:{};", esc(c.company.trim())));
    }
    if !c.job_title.trim().is_empty() {
        out.push(format!("TITLE:{}", esc(c.job_title.trim())));
    }
    let mut item = 0;
    let mut labeled = |kind: &str, l: &Labeled, value: String, out: &mut Vec<String>| {
        let t = type_param(&l.label, kind);
        if t.is_empty() && !l.label.trim().is_empty() {
            item += 1;
            out.push(format!("hitem{item}.{kind}:{value}"));
            out.push(format!("hitem{item}.X-ABLabel:{}", esc(l.label.trim())));
        } else {
            out.push(format!("{kind}{t}:{value}"));
        }
    };
    for e in c.emails.iter().filter(|e| !e.value.trim().is_empty()) {
        labeled("EMAIL", e, e.value.trim().to_string(), &mut out);
    }
    for p in c.phones.iter().filter(|p| !p.value.trim().is_empty()) {
        labeled("TEL", p, esc(p.value.trim()), &mut out);
    }
    for a in c.addresses.iter().filter(|a| !a.value.trim().is_empty()) {
        // Free text goes in the street field, which every app shows.
        labeled("ADR", a, format!(";;{};;;;", esc(a.value.trim())), &mut out);
    }
    if c.birthday.len() == 10 {
        out.push(format!("BDAY;VALUE=date:{}", c.birthday));
    }
    if !c.notes.trim().is_empty() {
        out.push(format!("NOTE:{}", esc(&c.notes)));
    }
    out
}

const OWNED: [&str; 10] = ["N", "FN", "ORG", "TITLE", "EMAIL", "TEL", "ADR", "BDAY", "NOTE", "REV"];

pub fn new_card(uid: &str, c: &Card, rev: &str) -> String {
    let mut s = String::from("BEGIN:VCARD\r\nVERSION:3.0\r\nPRODID:-//Halcyon Mail//Contacts//EN\r\n");
    s.push_str(&fold(&format!("UID:{uid}")));
    for l in owned_lines(c) {
        s.push_str(&fold(&l));
    }
    s.push_str(&fold(&format!("REV:{rev}")));
    s.push_str("END:VCARD\r\n");
    s
}

/// Replaces the fields the form edits, keeping everything else.
pub fn patch(raw: &str, c: &Card, rev: &str) -> String {
    let lines = unfold(raw);
    // Groups whose main line we replace: their labels go too.
    let mut dropped_groups = std::collections::HashSet::new();
    for l in &lines {
        if let Some(p) = parse_line(l) {
            let (g, n) = split_group(&p.name);
            if let Some(g) = g {
                if OWNED.contains(&n) {
                    dropped_groups.insert(g.to_ascii_uppercase());
                }
            }
        }
    }
    let mut out = String::new();
    for l in lines {
        let Some(p) = parse_line(&l) else {
            out.push_str(&fold(&l));
            continue;
        };
        let (g, n) = split_group(&p.name);
        if p.name == "END" && p.value.trim().eq_ignore_ascii_case("VCARD") {
            for o in owned_lines(c) {
                out.push_str(&fold(&o));
            }
            out.push_str(&fold(&format!("REV:{rev}")));
            out.push_str("END:VCARD\r\n");
            continue;
        }
        if OWNED.contains(&n) || g.is_some_and(|g| dropped_groups.contains(&g.to_ascii_uppercase())) {
            continue;
        }
        out.push_str(&fold(&l));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const APPLE: &str = "BEGIN:VCARD\r\nVERSION:3.0\r\nPRODID:-//Apple Inc.//iPhone OS 17.0//EN\r\nN:Martinez;Ava;;;\r\nFN:Ava Martinez\r\nORG:Trail Co;\r\nTITLE:Guide\r\nitem1.EMAIL;type=INTERNET;type=pref:ava@example.com\r\nitem1.X-ABLabel:_$!<Other>!$_\r\nEMAIL;type=INTERNET;type=WORK:ava@work.example\r\nTEL;type=CELL;type=VOICE;type=pref:+1 555 0100\r\nitem2.TEL:+1 555 0199\r\nitem2.X-ABLabel:Cabin\r\nitem3.ADR;type=HOME;type=pref:;;1 Ridge Rd;Boulder;CO;80302;USA\r\nBDAY;value=date:1990-04-12\r\nNOTE:Met on the\\ntrail\r\nPHOTO;ENCODING=b;TYPE=JPEG:AAAA\r\nUID:abc-123\r\nEND:VCARD\r\n";

    #[test]
    fn reads_an_apple_card() {
        let c = parse(APPLE);
        assert_eq!((c.name.as_str(), c.first.as_str(), c.last.as_str()), ("Ava Martinez", "Ava", "Martinez"));
        assert_eq!((c.company.as_str(), c.job_title.as_str()), ("Trail Co", "Guide"));
        assert_eq!(c.emails, vec![Labeled { label: "other".into(), value: "ava@example.com".into() }, Labeled { label: "work".into(), value: "ava@work.example".into() }]);
        assert_eq!(c.phones[0], Labeled { label: "mobile".into(), value: "+1 555 0100".into() });
        assert_eq!(c.phones[1].label, "cabin");
        assert_eq!(c.addresses[0].value, "1 Ridge Rd\nBoulder CO 80302\nUSA");
        assert_eq!(c.birthday, "1990-04-12");
        assert_eq!(c.notes, "Met on the\ntrail");
        assert_eq!(c.uid, "abc-123");
        assert!(!is_group(APPLE));
        assert!(is_group("BEGIN:VCARD\nX-ADDRESSBOOKSERVER-KIND:group\nEND:VCARD"));
    }

    #[test]
    fn patches_and_keeps_the_rest() {
        let mut c = parse(APPLE);
        c.first = "Ava Rose".into();
        c.emails = vec![Labeled { label: "home".into(), value: "ava@new.example".into() }];
        c.phones.retain(|p| p.label == "cabin");
        c.notes.clear();
        let out = patch(APPLE, &c, "2026-12-20T00:00:00Z");
        assert!(out.contains("PHOTO;ENCODING=b;TYPE=JPEG:AAAA"), "photo kept");
        assert!(out.contains("UID:abc-123"));
        assert!(!out.lines().any(|l| l.starts_with("item1.")), "old label dropped");
        let back = parse(&out);
        assert_eq!(back.name, "Ava Rose Martinez");
        assert_eq!(back.emails, vec![Labeled { label: "home".into(), value: "ava@new.example".into() }]);
        assert_eq!(back.phones, vec![Labeled { label: "cabin".into(), value: "+1 555 0199".into() }]);
        assert_eq!(back.notes, "");
        assert_eq!(back.birthday, "1990-04-12");
        assert_eq!(out.matches("END:VCARD").count(), 1);
    }

    #[test]
    fn writes_a_new_card() {
        let c = Card { first: "Sam".into(), last: "Rivera".into(), emails: vec![Labeled { label: "work".into(), value: "sam@example.com".into() }], phones: vec![Labeled { label: "mobile".into(), value: "+44 7700 900123".into() }], addresses: vec![Labeled { label: "home".into(), value: "2 Elm St\nLondon".into() }], ..Default::default() };
        let v = new_card("u-1", &c, "2026-12-20T00:00:00Z");
        assert!(v.contains("TEL;TYPE=CELL:+44 7700 900123"));
        let back = parse(&v);
        assert_eq!((back.name.as_str(), back.uid.as_str()), ("Sam Rivera", "u-1"));
        assert_eq!(back.addresses[0].value, "2 Elm St\nLondon");
        assert_eq!(display_name(&Card { company: "Acme".into(), ..Default::default() }), "Acme");
    }
}
