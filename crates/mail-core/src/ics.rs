//! A small iCalendar (RFC 5545) reader and writer: enough for events in iCloud Calendar and
//! meeting invitations in mail (iMIP). Times are kept as ISO-8601 strings for the window:
//! "2026-12-20" (all day), "2026-12-20T15:00:00Z" (UTC) or "2026-12-20T10:00:00" (local time).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Attendee {
    pub email: String,
    #[serde(default)]
    pub name: String,
    /// NEEDS-ACTION, ACCEPTED, DECLINED or TENTATIVE.
    #[serde(default)]
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Event {
    pub uid: String,
    pub title: String,
    pub start: String,
    pub end: String,
    pub all_day: bool,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub notes: String,
    /// Part of a repeating series.
    #[serde(default)]
    pub recurring: bool,
    #[serde(default)]
    pub recurrence_id: Option<String>,
    #[serde(default)]
    pub organizer: Option<Attendee>,
    #[serde(default)]
    pub attendees: Vec<Attendee>,
    #[serde(default)]
    pub sequence: u32,
    /// TZID of the start time, when it named one.
    #[serde(default)]
    pub tzid: Option<String>,
    /// Server location and version (CalDAV only).
    #[serde(default)]
    pub href: String,
    #[serde(default)]
    pub etag: String,
    #[serde(default)]
    pub calendar: String,
}

/// One content line: NAME;PARAM=V;PARAM=V:value
#[derive(Debug, Clone)]
pub struct Prop {
    pub name: String,
    pub params: Vec<(String, String)>,
    pub value: String,
}

impl Prop {
    pub fn param(&self, key: &str) -> Option<&str> {
        self.params.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.as_str())
    }
}

/// Joins folded lines (a line starting with a space or tab continues the previous one).
pub fn unfold(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if (line.starts_with(' ') || line.starts_with('\t')) && !out.is_empty() {
            out.last_mut().unwrap().push_str(&line[1..]);
        } else if !line.is_empty() {
            out.push(line.to_string());
        }
    }
    out
}

pub fn parse_line(line: &str) -> Option<Prop> {
    // The value starts at the first ':' that isn't inside a quoted parameter.
    let mut quoted = false;
    let mut split = None;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => {
                split = Some(i);
                break;
            }
            _ => {}
        }
    }
    let i = split?;
    let (head, value) = (&line[..i], &line[i + 1..]);
    let mut parts = Vec::new();
    let mut cur = String::new();
    quoted = false;
    for c in head.chars() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => parts.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    parts.push(cur);
    let name = parts.remove(0).to_ascii_uppercase();
    let params = parts
        .into_iter()
        .filter_map(|p| p.split_once('=').map(|(k, v)| (k.to_ascii_uppercase(), v.to_string())))
        .collect();
    Some(Prop { name, params, value: value.to_string() })
}

pub fn unescape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some(x) => out.push(x),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn escape_text(s: &str) -> String {
    s.replace('\\', "\\\\").replace(';', "\\;").replace(',', "\\,").replace("\r\n", "\\n").replace('\n', "\\n")
}

/// "20261220" -> "2026-12-20"; "20261220T100000Z" -> "2026-12-20T10:00:00Z".
pub fn ical_to_iso(v: &str) -> Option<String> {
    let v = v.trim();
    let d = v.get(0..8)?;
    if !d.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let date = format!("{}-{}-{}", &d[0..4], &d[4..6], &d[6..8]);
    match v.get(8..) {
        None | Some("") => Some(date),
        Some(t) => {
            let t = t.strip_prefix('T')?;
            let (hms, z) = match t.strip_suffix('Z') {
                Some(x) => (x, "Z"),
                None => (t, ""),
            };
            if hms.len() < 4 || !hms.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let s = hms.get(4..6).unwrap_or("00");
            Some(format!("{date}T{}:{}:{s}{z}", &hms[0..2], &hms[2..4]))
        }
    }
}

/// The reverse of `ical_to_iso`.
pub fn iso_to_ical(v: &str) -> String {
    v.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().replace('z', "Z")
}

/// Days since 1970-01-01 for a civil date (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Seconds since the epoch for an ISO string as above (local and UTC treated alike).
fn iso_secs(v: &str) -> Option<i64> {
    let n = |a: usize, b: usize| v.get(a..b)?.parse::<i64>().ok();
    let days = days_from_civil(n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let (h, mi, s) = if v.len() >= 16 { (n(11, 13)?, n(14, 16)?, n(17, 19).unwrap_or(0)) } else { (0, 0, 0) };
    Some(days * 86400 + h * 3600 + mi * 60 + s)
}

fn secs_iso(secs: i64, date_only: bool, z: bool) -> String {
    let (y, m, d) = civil_from_days(secs.div_euclid(86400));
    if date_only {
        return format!("{y:04}-{m:02}-{d:02}");
    }
    let r = secs.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}{}", r / 3600, r % 3600 / 60, r % 60, if z { "Z" } else { "" })
}

/// Seconds in an iCalendar DURATION like "PT1H30M" or "P1D".
pub fn duration_secs(v: &str) -> Option<i64> {
    let (neg, v) = match v.strip_prefix('-') {
        Some(x) => (true, x),
        None => (false, v.strip_prefix('+').unwrap_or(v)),
    };
    let v = v.strip_prefix('P')?;
    let mut total = 0i64;
    let mut num = String::new();
    for c in v.chars() {
        match c {
            '0'..='9' => num.push(c),
            'T' => {}
            'W' | 'D' | 'H' | 'M' | 'S' => {
                let n: i64 = num.parse().ok()?;
                num.clear();
                total += n * match c {
                    'W' => 604800,
                    'D' => 86400,
                    'H' => 3600,
                    'M' => 60,
                    _ => 1,
                };
            }
            _ => return None,
        }
    }
    Some(if neg { -total } else { total })
}

fn person(p: &Prop) -> Attendee {
    let email = p.value.trim().trim_start_matches("mailto:").trim_start_matches("MAILTO:").to_string();
    Attendee {
        email,
        name: p.param("CN").unwrap_or("").trim_matches('"').to_string(),
        status: p.param("PARTSTAT").unwrap_or("NEEDS-ACTION").to_ascii_uppercase(),
    }
}

/// The METHOD of a calendar object (REQUEST, REPLY, CANCEL…), if any.
pub fn method(text: &str) -> Option<String> {
    unfold(text).iter().filter_map(|l| parse_line(l)).find(|p| p.name == "METHOD").map(|p| p.value.trim().to_ascii_uppercase())
}

/// Every VEVENT in a calendar object.
pub fn parse_events(text: &str) -> Vec<Event> {
    let mut out = Vec::new();
    let mut depth_other = 0; // inside VALARM, VTIMEZONE…
    let mut cur: Option<Event> = None;
    let mut duration: Option<i64> = None;
    for line in unfold(text) {
        let Some(p) = parse_line(&line) else { continue };
        match (p.name.as_str(), p.value.trim().to_ascii_uppercase().as_str()) {
            ("BEGIN", "VEVENT") if cur.is_none() => {
                cur = Some(Event::default());
                duration = None;
                continue;
            }
            ("END", "VEVENT") if depth_other == 0 => {
                if let Some(mut e) = cur.take() {
                    if e.end.is_empty() && !e.start.is_empty() {
                        let secs = iso_secs(&e.start).unwrap_or(0) + duration.unwrap_or(if e.all_day { 86400 } else { 0 });
                        e.end = secs_iso(secs, e.all_day, e.start.ends_with('Z'));
                    }
                    if !e.start.is_empty() {
                        out.push(e);
                    }
                }
                continue;
            }
            ("BEGIN", _) => {
                if cur.is_some() {
                    depth_other += 1;
                }
                continue;
            }
            ("END", _) => {
                if depth_other > 0 {
                    depth_other -= 1;
                }
                continue;
            }
            _ => {}
        }
        let Some(e) = cur.as_mut() else { continue };
        if depth_other > 0 {
            continue;
        }
        match p.name.as_str() {
            "UID" => e.uid = p.value.trim().to_string(),
            "SUMMARY" => e.title = unescape_text(&p.value),
            "LOCATION" => e.location = unescape_text(&p.value),
            "DESCRIPTION" => e.notes = unescape_text(&p.value),
            "DTSTART" => {
                e.all_day = p.param("VALUE").is_some_and(|v| v.eq_ignore_ascii_case("DATE")) || p.value.trim().len() == 8;
                e.start = ical_to_iso(&p.value).unwrap_or_default();
                e.tzid = p.param("TZID").map(|s| s.trim_matches('"').to_string());
            }
            "DTEND" => e.end = ical_to_iso(&p.value).unwrap_or_default(),
            "DURATION" => duration = duration_secs(p.value.trim()),
            "RRULE" | "RDATE" => e.recurring = true,
            "RECURRENCE-ID" => {
                e.recurring = true;
                e.recurrence_id = ical_to_iso(&p.value);
            }
            "SEQUENCE" => e.sequence = p.value.trim().parse().unwrap_or(0),
            "ORGANIZER" => e.organizer = Some(person(&p)),
            "ATTENDEE" => e.attendees.push(person(&p)),
            _ => {}
        }
    }
    out
}

/// Folds a content line at 75 octets, without splitting a UTF-8 character.
pub fn fold(line: &str) -> String {
    let mut out = String::new();
    let mut count = 0;
    for c in line.chars() {
        let n = c.len_utf8();
        if count + n > 75 {
            out.push_str("\r\n ");
            count = 1;
        }
        out.push(c);
        count += n;
    }
    out.push_str("\r\n");
    out
}

/// What the window sends to create or change an event.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EventInput {
    pub title: String,
    /// ISO as above. All-day events: dates, with `end` the day after the last day.
    pub start: String,
    pub end: String,
    pub all_day: bool,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub notes: String,
    /// Leave the times alone (a repeating event edited from one of its occurrences).
    #[serde(default)]
    pub keep_times: bool,
}

fn dt_line(name: &str, iso: &str, all_day: bool) -> String {
    if all_day {
        format!("{name};VALUE=DATE:{}", iso_to_ical(&iso[..10.min(iso.len())]))
    } else {
        format!("{name}:{}", iso_to_ical(iso))
    }
}

pub fn utc_stamp(now_secs: i64) -> String {
    iso_to_ical(&secs_iso(now_secs, false, true))
}

/// A complete VCALENDAR with one new event.
pub fn new_event(uid: &str, input: &EventInput, now_secs: i64) -> String {
    let mut s = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Halcyon Mail//Calendar//EN\r\nCALSCALE:GREGORIAN\r\nBEGIN:VEVENT\r\n");
    for l in [
        format!("UID:{uid}"),
        format!("DTSTAMP:{}", utc_stamp(now_secs)),
        format!("CREATED:{}", utc_stamp(now_secs)),
        dt_line("DTSTART", &input.start, input.all_day),
        dt_line("DTEND", &input.end, input.all_day),
        format!("SUMMARY:{}", escape_text(&input.title)),
    ] {
        s.push_str(&fold(&l));
    }
    if !input.location.trim().is_empty() {
        s.push_str(&fold(&format!("LOCATION:{}", escape_text(&input.location))));
    }
    if !input.notes.trim().is_empty() {
        s.push_str(&fold(&format!("DESCRIPTION:{}", escape_text(&input.notes))));
    }
    s.push_str("END:VEVENT\r\nEND:VCALENDAR\r\n");
    s
}

/// Changes title, times, place and notes of the main event in an existing calendar object,
/// keeping everything else (alarms, attendees, repeat rules) as it was.
pub fn patch_event(raw: &str, input: &EventInput, now_secs: i64) -> String {
    let lines = unfold(raw);
    let mut out = String::new();
    let mut in_main = false;
    let mut done = false;
    let mut nested = 0;
    let mut block: Vec<String> = Vec::new();
    for line in lines {
        let p = parse_line(&line);
        let (name, val) = p.as_ref().map(|p| (p.name.clone(), p.value.trim().to_ascii_uppercase())).unwrap_or_default();
        if !in_main {
            if !done && name == "BEGIN" && val == "VEVENT" {
                in_main = true;
                block.clear();
                block.push(line);
                continue;
            }
            out.push_str(&fold(&line));
            continue;
        }
        if name == "BEGIN" {
            nested += 1;
        }
        if name == "END" && nested > 0 {
            nested -= 1;
            block.push(line);
            continue;
        }
        if name == "END" && val == "VEVENT" {
            // An exception to a series (RECURRENCE-ID) isn't the main event: keep it as is.
            let is_exception = block.iter().any(|l| l.to_ascii_uppercase().starts_with("RECURRENCE-ID"));
            if is_exception {
                for l in &block {
                    out.push_str(&fold(l));
                }
                out.push_str("END:VEVENT\r\n");
                in_main = false;
                continue;
            }
            let mut seq = 0u32;
            out.push_str("BEGIN:VEVENT\r\n");
            let mut depth = 0;
            for l in block.iter().skip(1) {
                let pp = parse_line(l);
                let n = pp.as_ref().map(|p| p.name.as_str()).unwrap_or("");
                if n == "BEGIN" {
                    depth += 1;
                }
                if depth == 0 {
                    match n {
                        "SUMMARY" | "LOCATION" | "DESCRIPTION" | "DTSTAMP" | "LAST-MODIFIED" => continue,
                        "DTSTART" | "DTEND" | "DURATION" if !input.keep_times => continue,
                        "SEQUENCE" => {
                            seq = pp.map(|p| p.value.trim().parse().unwrap_or(0)).unwrap_or(0);
                            continue;
                        }
                        _ => {}
                    }
                }
                if n == "END" && depth > 0 {
                    depth -= 1;
                }
                out.push_str(&fold(l));
            }
            let mut fresh = vec![
                format!("DTSTAMP:{}", utc_stamp(now_secs)),
                format!("LAST-MODIFIED:{}", utc_stamp(now_secs)),
                format!("SEQUENCE:{}", seq + 1),
            ];
            if !input.keep_times {
                fresh.push(dt_line("DTSTART", &input.start, input.all_day));
                fresh.push(dt_line("DTEND", &input.end, input.all_day));
            }
            fresh.push(format!("SUMMARY:{}", escape_text(&input.title)));
            for l in fresh {
                out.push_str(&fold(&l));
            }
            if !input.location.trim().is_empty() {
                out.push_str(&fold(&format!("LOCATION:{}", escape_text(&input.location))));
            }
            if !input.notes.trim().is_empty() {
                out.push_str(&fold(&format!("DESCRIPTION:{}", escape_text(&input.notes))));
            }
            out.push_str("END:VEVENT\r\n");
            in_main = false;
            done = true;
            continue;
        }
        block.push(line);
    }
    out
}

/// Sets our PARTSTAT on an invitation and drops its METHOD, so it can be stored in a calendar.
pub fn with_my_answer(raw: &str, my_emails: &[String], partstat: &str) -> String {
    let mut out = String::new();
    for line in unfold(raw) {
        let Some(p) = parse_line(&line) else {
            out.push_str(&fold(&line));
            continue;
        };
        if p.name == "METHOD" {
            continue;
        }
        if p.name == "ATTENDEE" && is_me(&p, my_emails) {
            let mut l = String::from("ATTENDEE");
            for (k, v) in &p.params {
                if k != "PARTSTAT" && k != "RSVP" {
                    l.push_str(&format!(";{k}={v}"));
                }
            }
            l.push_str(&format!(";PARTSTAT={partstat}:{}", p.value));
            out.push_str(&fold(&l));
            continue;
        }
        out.push_str(&fold(&line));
    }
    out
}

fn is_me(p: &Prop, my_emails: &[String]) -> bool {
    let e = p.value.trim().trim_start_matches("mailto:").trim_start_matches("MAILTO:").to_ascii_lowercase();
    my_emails.iter().any(|m| m.eq_ignore_ascii_case(&e))
}

/// An iMIP REPLY (RFC 6047) telling the organizer our answer.
pub fn reply(ev: &Event, me: &Attendee, partstat: &str, now_secs: i64) -> String {
    let mut s = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Halcyon Mail//Calendar//EN\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\n");
    let mut lines = vec![
        format!("UID:{}", ev.uid),
        format!("DTSTAMP:{}", utc_stamp(now_secs)),
        format!("SEQUENCE:{}", ev.sequence),
        dt_line("DTSTART", &ev.start, ev.all_day),
        dt_line("DTEND", &ev.end, ev.all_day),
        format!("SUMMARY:{}", escape_text(&ev.title)),
    ];
    if let Some(r) = &ev.recurrence_id {
        lines.push(dt_line("RECURRENCE-ID", r, ev.all_day));
    }
    if let Some(o) = &ev.organizer {
        let cn = if o.name.is_empty() { String::new() } else { format!(";CN=\"{}\"", o.name.replace('"', "")) };
        lines.push(format!("ORGANIZER{cn}:mailto:{}", o.email));
    }
    let cn = if me.name.is_empty() { String::new() } else { format!(";CN=\"{}\"", me.name.replace('"', "")) };
    lines.push(format!("ATTENDEE{cn};PARTSTAT={partstat}:mailto:{}", me.email));
    for l in lines {
        s.push_str(&fold(&l));
    }
    s.push_str("END:VEVENT\r\nEND:VCALENDAR\r\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const INVITE: &str = "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nPRODID:x\r\nBEGIN:VTIMEZONE\r\nTZID:Europe/Paris\r\nBEGIN:STANDARD\r\nDTSTART:19701025T030000\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nUID:abc@example.com\r\nSEQUENCE:2\r\nDTSTART:20261221T140000Z\r\nDURATION:PT1H30M\r\nSUMMARY:Design review\\, round 2\r\nLOCATION:Room 4\r\nDESCRIPTION:Bring the\\nmockups\r\nORGANIZER;CN=\"Leo Chen\":mailto:leo@example.com\r\nATTENDEE;CN=Me;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:me@icloud.com\r\nBEGIN:VALARM\r\nTRIGGER:-PT15M\r\nDESCRIPTION:Reminder\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn reads_an_invitation() {
        assert_eq!(method(INVITE).as_deref(), Some("REQUEST"));
        let e = &parse_events(INVITE)[0];
        assert_eq!(e.uid, "abc@example.com");
        assert_eq!(e.title, "Design review, round 2");
        assert_eq!(e.notes, "Bring the\nmockups");
        assert_eq!((e.start.as_str(), e.end.as_str()), ("2026-12-21T14:00:00Z", "2026-12-21T15:30:00Z"));
        assert_eq!(e.organizer.as_ref().unwrap().name, "Leo Chen");
        assert_eq!(e.attendees[0].email, "me@icloud.com");
        assert_eq!(e.sequence, 2);
        assert!(!e.all_day);
    }

    #[test]
    fn all_day_and_folding() {
        let t = "BEGIN:VEVENT\nUID:1\nDTSTART;VALUE=DATE:20261224\nSUMMARY:Holi\n day\nEND:VEVENT";
        let e = &parse_events(t)[0];
        assert!(e.all_day);
        assert_eq!((e.start.as_str(), e.end.as_str(), e.title.as_str()), ("2026-12-24", "2026-12-25", "Holiday"));
        let long = fold(&format!("SUMMARY:{}", "é".repeat(60)));
        assert!(long.split("\r\n").all(|l| l.len() <= 75));
        assert_eq!(parse_events(&format!("BEGIN:VEVENT\r\nUID:2\r\nDTSTART:20260101T100000\r\n{long}END:VEVENT"))[0].title, "é".repeat(60));
    }

    #[test]
    fn writes_and_patches() {
        let input = EventInput { title: "Lunch; with Mia".into(), start: "2026-12-22T12:00:00Z".into(), end: "2026-12-22T13:00:00Z".into(), all_day: false, location: "Café".into(), notes: String::new(), keep_times: false };
        let ics = new_event("u1@halcyon", &input, 1_797_000_000);
        let e = &parse_events(&ics)[0];
        assert_eq!((e.title.as_str(), e.start.as_str(), e.location.as_str()), ("Lunch; with Mia", "2026-12-22T12:00:00Z", "Café"));
        let changed = EventInput { title: "Design review".into(), start: "2026-12-21T15:00:00Z".into(), end: "2026-12-21T16:00:00Z".into(), ..Default::default() };
        let patched = patch_event(INVITE, &changed, 1_797_000_000);
        let e = &parse_events(&patched)[0];
        assert_eq!((e.title.as_str(), e.start.as_str(), e.end.as_str(), e.location.as_str()), ("Design review", "2026-12-21T15:00:00Z", "2026-12-21T16:00:00Z", ""));
        assert_eq!(e.sequence, 3);
        assert!(patched.contains("TRIGGER:-PT15M"), "alarm kept");
        assert!(patched.contains("TZID:Europe/Paris"), "time zone kept");
        assert_eq!(e.attendees.len(), 1);
        let renamed = EventInput { title: "Renamed".into(), keep_times: true, ..Default::default() };
        let e = &parse_events(&patch_event(INVITE, &renamed, 1))[0];
        assert_eq!((e.title.as_str(), e.start.as_str(), e.end.as_str()), ("Renamed", "2026-12-21T14:00:00Z", "2026-12-21T15:30:00Z"));
    }

    #[test]
    fn answers_an_invitation() {
        let mine = with_my_answer(INVITE, &["Me@iCloud.com".to_string()], "ACCEPTED");
        assert!(!mine.contains("METHOD:"));
        assert_eq!(parse_events(&mine)[0].attendees[0].status, "ACCEPTED");
        let e = &parse_events(INVITE)[0];
        let r = reply(e, &Attendee { email: "me@icloud.com".into(), name: "Me".into(), status: String::new() }, "DECLINED", 1_797_000_000);
        assert_eq!(method(&r).as_deref(), Some("REPLY"));
        let re = &parse_events(&r)[0];
        assert_eq!(re.attendees[0].status, "DECLINED");
        assert_eq!(re.organizer.as_ref().unwrap().email, "leo@example.com");
    }

    #[test]
    fn dates() {
        assert_eq!(ical_to_iso("20261220T0930Z").as_deref(), Some("2026-12-20T09:30:00Z"));
        assert_eq!(iso_to_ical("2026-12-20T09:30:00Z"), "20261220T093000Z");
        assert_eq!(duration_secs("P1DT2H"), Some(93600));
        assert_eq!(secs_iso(iso_secs("2026-02-28T23:30:00Z").unwrap() + 3600, false, true), "2026-03-01T00:30:00Z");
    }
}
