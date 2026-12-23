use anyhow::{Context, Result};
use lettre::message::{Mailbox, MultiPart, header::ContentType};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

use crate::account::Account;
use crate::model::OutgoingMessage;

fn parse_list(list: &[String]) -> Result<Vec<Mailbox>> {
    list.iter()
        .flat_map(|s| s.split([',', ';']))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<Mailbox>().with_context(|| format!("Invalid address: {s}")))
        .collect()
}

/// Builds the RFC 5322 message. Returned bytes are also what gets saved to Sent.
pub fn build(account: &Account, msg: &OutgoingMessage) -> Result<Message> {
    build_inner(account, msg, false)
}

/// Builds a draft: recipients are optional and the Message-ID is the draft's
/// stable id, so a later save can replace the earlier copy.
pub fn build_draft(account: &Account, msg: &OutgoingMessage) -> Result<Message> {
    build_inner(account, msg, true)
}

fn build_inner(account: &Account, msg: &OutgoingMessage, draft: bool) -> Result<Message> {
    let name = msg.from_name.as_deref().filter(|n| !n.trim().is_empty()).unwrap_or(&account.display_name);
    let email = msg.from_email.as_deref().map(str::trim).filter(|e| !e.is_empty()).unwrap_or(&account.email);
    let addr: lettre::Address = email.parse().with_context(|| format!("Invalid From address: {email}"))?;
    let from = Mailbox::new(Some(name.trim().to_string()).filter(|n| !n.is_empty()), addr.clone());
    let mut b = Message::builder().from(from).subject(&msg.subject);
    let to = parse_list(&msg.to)?;
    let cc = parse_list(&msg.cc)?;
    let bcc = parse_list(&msg.bcc)?;
    if !draft {
        anyhow::ensure!(!to.is_empty() || !cc.is_empty() || !bcc.is_empty(), "Add at least one recipient");
    } else if to.is_empty() && cc.is_empty() && bcc.is_empty() {
        // A draft may have no recipients yet; give lettre an envelope so it can build.
        b = b.envelope(lettre::address::Envelope::new(Some(addr.clone()), vec![addr])?);
    }
    for m in to {
        b = b.to(m);
    }
    for m in cc {
        b = b.cc(m);
    }
    for m in bcc {
        b = b.bcc(m);
    }
    if let Some(id) = &msg.in_reply_to {
        b = b.in_reply_to(id.clone());
    }
    if !msg.references.is_empty() {
        b = b.references(msg.references.join(" "));
    }
    if let Some(id) = &msg.draft_id {
        if draft {
            b = b.message_id(Some(id.clone()));
        }
    }
    if !draft {
        // Without our own id, the copy in Sent has none and can't be matched to its conversation.
        b = b.message_id(Some(new_message_id(email)));
    }
    let has_html = msg.html.as_deref().is_some_and(|h| !h.trim().is_empty());
    if let Some(cal) = msg.calendar.as_deref().filter(|c| !c.trim().is_empty()) {
        // An invitation answer: plain text plus the calendar part mail apps act on.
        let method = crate::ics::method(cal).unwrap_or_else(|| "REPLY".into());
        let ct = ContentType::parse(&format!("text/calendar; method={method}; charset=utf-8"))?;
        let alt = MultiPart::alternative()
            .singlepart(lettre::message::SinglePart::plain(msg.body.clone()))
            .singlepart(lettre::message::SinglePart::builder().header(ct).body(cal.to_string()));
        return Ok(b.multipart(alt)?);
    }
    if msg.attachments.is_empty() {
        return Ok(if has_html {
            b.multipart(formatted_body(msg)?)?
        } else {
            b.header(ContentType::TEXT_PLAIN).body(msg.body.clone())?
        });
    }
    let mut mixed = if has_html {
        MultiPart::mixed().multipart(formatted_body(msg)?)
    } else {
        MultiPart::mixed().singlepart(lettre::message::SinglePart::plain(msg.body.clone()))
    };
    for a in &msg.attachments {
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(a.data.trim())
            .with_context(|| format!("Could not read the attachment {}", a.filename))?;
        let ct = ContentType::parse(if a.content_type.is_empty() { "application/octet-stream" } else { &a.content_type })
            .unwrap_or_else(|_| ContentType::parse("application/octet-stream").unwrap());
        mixed = mixed.singlepart(lettre::message::Attachment::new(crate::imap::safe_filename(&a.filename)).body(bytes, ct));
    }
    Ok(b.multipart(mixed)?)
}

fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

/// A unique Message-ID in the sender's own domain (never the computer's name).
fn new_message_id(from: &str) -> String {
    let domain = from.rsplit('@').next().unwrap_or("localhost");
    format!("<{:016x}{:016x}@{domain}>", random_u64(), random_u64())
}

/// The plain text and HTML versions of the message. Pictures in the HTML travel as embedded
/// parts, because Gmail, Outlook and others don't show pictures written into the HTML itself.
fn formatted_body(msg: &OutgoingMessage) -> Result<MultiPart> {
    use lettre::message::{Attachment, SinglePart};
    let (html, images) = extract_images(msg.html.as_deref().unwrap_or_default());
    if images.is_empty() {
        return Ok(MultiPart::alternative_plain_html(msg.body.clone(), wrap_html(&html)));
    }
    let mut related = MultiPart::related().singlepart(SinglePart::html(wrap_html(&html)));
    for i in images {
        let ct = ContentType::parse(&i.content_type)?;
        related = related.singlepart(Attachment::new_inline(i.cid).body(i.data, ct));
    }
    Ok(MultiPart::alternative().singlepart(SinglePart::plain(msg.body.clone())).multipart(related))
}

struct InlineImage {
    cid: String,
    content_type: String,
    data: Vec<u8>,
}

/// Swaps every `src="data:image/...;base64,..."` for a `cid:` link to an embedded picture.
fn extract_images(html: &str) -> (String, Vec<InlineImage>) {
    use base64::Engine;
    const START: &str = "src=\"data:image/";
    let mut images: Vec<InlineImage> = Vec::new();
    let mut known: std::collections::HashMap<&str, String> = std::collections::HashMap::new();
    let mut out = String::with_capacity(html.len().min(256 * 1024));
    let mut rest = html;
    while let Some(at) = rest.find(START) {
        let url_at = at + "src=\"".len();
        out.push_str(&rest[..url_at]);
        let tail = &rest[url_at..];
        let end = tail.find('"').unwrap_or(tail.len());
        let url = &tail[..end];
        rest = &tail[end..];
        if let Some(cid) = known.get(url) {
            out.push_str(&format!("cid:{cid}"));
            continue;
        }
        let parsed = url["data:".len()..].split_once(";base64,").and_then(|(ct, b64)| {
            ContentType::parse(ct).ok()?;
            let data = base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok()?;
            Some((ct.to_string(), data))
        });
        match parsed {
            Some((content_type, data)) => {
                let cid = format!("img{}.{:016x}@halcyon.mail", images.len() + 1, random_u64());
                out.push_str(&format!("cid:{cid}"));
                known.insert(url, cid.clone());
                images.push(InlineImage { cid, content_type, data });
            }
            None => out.push_str(url),
        }
    }
    out.push_str(rest);
    (out, images)
}

/// Gives outgoing HTML a complete document with a sensible default font.
fn wrap_html(fragment: &str) -> String {
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"></head>\
         <body style=\"font-family:-apple-system,'Segoe UI',Helvetica,Arial,sans-serif;font-size:14px;line-height:1.45\">{fragment}</body></html>"
    )
}

/// Sends through the account's SMTP server: STARTTLS on 587, implicit TLS on 465.
pub async fn send(account: &Account, msg: &OutgoingMessage) -> Result<Vec<u8>> {
    let email = build(account, msg)?;
    let raw = email.formatted();
    let builder = if account.smtp_port == 465 {
        AsyncSmtpTransport::<Tokio1Executor>::relay(&account.smtp_host)?
    } else {
        AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&account.smtp_host)?
    };
    let builder = builder.port(account.smtp_port);
    let transport = if account.uses_oauth() {
        let token = crate::oauth::access_token(account).await?;
        builder
            .credentials(Credentials::new(account.login_name().to_string(), token))
            .authentication(vec![lettre::transport::smtp::authentication::Mechanism::Xoauth2])
            .build()
    } else {
        builder.credentials(Credentials::new(account.login_name().to_string(), account.password.clone())).build()
    };
    transport.send(email).await.context("SMTP send failed")?;
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_invitation_answer() {
        let account = Account { email: "me@icloud.com".into(), display_name: "Me".into(), ..Default::default() };
        let msg = OutgoingMessage { to: vec!["leo@example.com".into()], cc: vec![], bcc: vec![], subject: "Accepted: Review".into(), body: "Me accepted.".into(), in_reply_to: None, references: vec![], from_name: None, from_email: None, html: None, draft_id: None, attachments: vec![], follow_up_days: None, calendar: Some("BEGIN:VCALENDAR\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\nUID:a\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n".into()) };
        let raw = String::from_utf8(build(&account, &msg).unwrap().formatted()).unwrap();
        assert!(raw.contains("text/calendar; method=REPLY"), "{raw}");
        assert!(raw.contains("multipart/alternative"), "{raw}");
    }

    #[test]
    fn builds_reply_with_threading_headers() {
        let acct = Account { email: "me@icloud.com".into(), display_name: "Me".into(), ..Default::default() };
        let msg = OutgoingMessage {
            to: vec!["a@example.com, B <b@example.com>".into()],
            cc: vec![],
            bcc: vec![],
            subject: "Re: hi".into(),
            body: "hello".into(),
            in_reply_to: Some("<x@y>".into()),
            references: vec!["<x@y>".into()],
            from_name: None,
            from_email: None,
            html: None,
            draft_id: None, attachments: vec![], follow_up_days: None, calendar: None,
        };
        let raw = String::from_utf8(build(&acct, &msg).unwrap().formatted()).unwrap();
        assert!(raw.contains("From: Me <me@icloud.com>"));
        assert!(raw.contains("b@example.com"));
        assert!(raw.contains("In-Reply-To: <x@y>"));
    }

    #[test]
    fn can_send_from_alias() {
        let acct = Account { email: "me@icloud.com".into(), display_name: "Me".into(), ..Default::default() };
        let msg = OutgoingMessage {
            to: vec!["a@example.com".into()], cc: vec![], bcc: vec![], subject: "s".into(), body: "b".into(),
            in_reply_to: None, references: vec![], from_name: Some("Shop".into()), from_email: Some("alias@icloud.com".into()),
            html: None, draft_id: None, attachments: vec![], follow_up_days: None, calendar: None,
        };
        let raw = String::from_utf8(build(&acct, &msg).unwrap().formatted()).unwrap();
        assert!(raw.contains("From: Shop <alias@icloud.com>"), "{raw}");
    }

    #[test]
    fn html_mail_has_plain_text_alternative() {
        let acct = Account { email: "me@icloud.com".into(), display_name: "Me".into(), ..Default::default() };
        let msg = OutgoingMessage {
            to: vec!["a@example.com".into()], cc: vec![], bcc: vec![], subject: "s".into(), body: "Hello".into(),
            in_reply_to: None, references: vec![], from_name: None, from_email: None,
            html: Some("<p><b>Hello</b></p>".into()), draft_id: None, attachments: vec![], follow_up_days: None, calendar: None,
        };
        let raw = String::from_utf8(build(&acct, &msg).unwrap().formatted()).unwrap();
        assert!(raw.contains("multipart/alternative"));
        assert!(raw.contains("text/plain") && raw.contains("text/html"));
    }

    #[test]
    fn draft_without_recipients_builds_with_stable_id() {
        let acct = Account { email: "me@icloud.com".into(), display_name: "Me".into(), ..Default::default() };
        let msg = OutgoingMessage {
            to: vec![], cc: vec![], bcc: vec![], subject: "".into(), body: "idea".into(),
            in_reply_to: None, references: vec![], from_name: None, from_email: None,
            html: None, draft_id: Some("<draft-1@halcyon>".into()), attachments: vec![], follow_up_days: None, calendar: None,
        };
        let raw = String::from_utf8(build_draft(&acct, &msg).unwrap().formatted()).unwrap();
        assert!(raw.contains("Message-ID: <draft-1@halcyon>"), "{raw}");
        assert!(build(&acct, &msg).is_err());
    }

    #[test]
    fn pictures_travel_as_embedded_parts() {
        let acct = Account { email: "me@icloud.com".into(), display_name: "Me".into(), ..Default::default() };
        let html = "<p>Hi</p><img src=\"data:image/png;base64,iVBORw0KGgo=\"><img alt=\"x\" src=\"data:image/png;base64,iVBORw0KGgo=\"><img src=\"https://a.b/c.png\">";
        let msg = OutgoingMessage {
            to: vec!["a@example.com".into()], subject: "s".into(), body: "Hi".into(), html: Some(html.into()),
            references: vec!["<x@y>".into()], ..Default::default()
        };
        let raw = build(&acct, &msg).unwrap().formatted();
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("multipart/related"), "{text}");
        assert!(!text.contains("data:image"), "{text}");
        assert_eq!(text.matches("Content-ID: <img").count(), 1, "{text}");
        // Reading it back gives the same pictures, no attachments, and an id to thread it by.
        let d = crate::imap::parse_message("Sent", 1, &raw).unwrap();
        assert_eq!(d.html.unwrap().matches("data:image/png;base64,iVBORw0KGgo=").count(), 2);
        assert!(d.attachments.is_empty());
        assert!(d.message_id.ends_with("@icloud.com>"), "{}", d.message_id);
        assert_eq!(d.references, vec!["<x@y>".to_string()]);
    }

    #[test]
    fn rejects_empty_recipients() {
        let acct = Account { email: "me@icloud.com".into(), display_name: "Me".into(), ..Default::default() };
        let msg = OutgoingMessage { to: vec!["  ".into()], cc: vec![], bcc: vec![], subject: "s".into(), body: "b".into(), in_reply_to: None, references: vec![], from_name: None, from_email: None, html: None, draft_id: None, attachments: vec![], follow_up_days: None, calendar: None };
        assert!(build(&acct, &msg).is_err());
    }

    #[test]
    fn attachments_are_included() {
        let acc = Account { email: "me@icloud.com".into(), display_name: "Me".into(), ..Default::default() };
        let msg = OutgoingMessage {
            to: vec!["a@example.com".into()],
            subject: "Files".into(),
            body: "see attached".into(),
            html: Some("<p>see attached</p>".into()),
            attachments: vec![crate::model::OutgoingAttachment {
                filename: "notes.txt".into(),
                content_type: "text/plain".into(),
                data: "aGVsbG8=".into(),
            }],
            ..Default::default()
        };
        let raw = String::from_utf8(build(&acc, &msg).unwrap().formatted()).unwrap();
        assert!(raw.contains("multipart/mixed"), "{raw}");
        assert!(raw.contains("filename=\"notes.txt\""), "{raw}");
        assert!(raw.contains("multipart/alternative"), "{raw}");
    }
}
