//! Tool arguments, IMAP queries, and the messages read back.

use super::{
    DEFAULT_MESSAGES, DEFAULT_RECENT_DAYS, MAX_BODY_CHARS, MAX_HTML_CHARS, MAX_MESSAGES,
    MAX_MESSAGE_BYTES, MAX_RECENT_DAYS,
};
use crate::tools::error::ToolError;
use async_imap::imap_proto::{
    BodyContentCommon, BodyContentSinglePart, BodyParams, BodyStructure, ContentEncoding,
};
use async_imap::types::Fetch;
use chrono::{Duration as ChronoDuration, NaiveDate, Utc};
use lettre::message::{Mailbox, MultiPart, SinglePart};
use lettre::Message;
use mail_parser::{Address, MessageParser};
use serde_json::{json, Value};
use std::str::FromStr;

pub(super) fn string_arg<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input
        .get(key)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
}

pub(super) fn required_string<'a>(input: &'a Value, key: &str) -> Result<&'a str, ToolError> {
    string_arg(input, key).ok_or_else(|| ToolError::InvalidInput(format!("{key} is required")))
}

pub(super) fn uid_arg(input: &Value) -> Result<u32, ToolError> {
    input
        .get("uid")
        .and_then(Value::as_u64)
        .filter(|uid| *uid > 0 && *uid <= u32::MAX as u64)
        .map(|uid| uid as u32)
        .ok_or_else(|| ToolError::InvalidInput("uid must be a positive integer".into()))
}

/// Parses an IMAP section number such as `2` or `2.1`.
pub(super) fn part_arg(input: &Value) -> Result<Vec<u32>, ToolError> {
    let invalid =
        || ToolError::InvalidInput("part must be a section number such as 2 or 2.1".into());
    required_string(input, "part")?
        .split('.')
        .map(|n| n.parse::<u32>().ok().filter(|n| *n > 0).ok_or_else(invalid))
        .collect()
}

#[derive(Clone, Copy)]
pub(super) enum ReadFormat {
    Text,
    Html,
    Both,
}

pub(super) fn read_format_arg(input: &Value) -> Result<ReadFormat, ToolError> {
    match input
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or("text")
    {
        "text" => Ok(ReadFormat::Text),
        "html" => Ok(ReadFormat::Html),
        "both" => Ok(ReadFormat::Both),
        other => Err(ToolError::InvalidInput(format!(
            "unsupported message format: {other}"
        ))),
    }
}

pub(super) fn validate_outgoing_body(body: &str, html_body: Option<&str>) -> Result<(), ToolError> {
    if body.chars().count() > MAX_BODY_CHARS {
        return Err(ToolError::InvalidInput(format!(
            "plain-text body exceeds the {MAX_BODY_CHARS} character limit"
        )));
    }
    if html_body.is_some_and(|html| html.chars().count() > MAX_HTML_CHARS) {
        return Err(ToolError::InvalidInput(format!(
            "HTML body exceeds the {MAX_HTML_CHARS} character limit"
        )));
    }
    Ok(())
}

pub(super) fn build_outgoing_message(username: &str, input: &Value) -> Result<Message, ToolError> {
    let subject = required_string(input, "subject")?;
    let body = required_string(input, "body")?;
    let html_body = string_arg(input, "html_body");
    validate_outgoing_body(body, html_body)?;
    let from = match string_arg(input, "from") {
        Some(address) => Mailbox::from_str(address)
            .map_err(|e| ToolError::InvalidInput(format!("invalid from address: {e}")))?,
        None => Mailbox::from_str(username).map_err(|e| {
            ToolError::InvalidInput(format!("Bridge username is not a valid email address: {e}"))
        })?,
    };
    let to = mailbox_list(input, "to", true)?;
    let cc = mailbox_list(input, "cc", false)?;
    let bcc = mailbox_list(input, "bcc", false)?;

    let mut builder = Message::builder().from(from).subject(subject);
    for address in to {
        builder = builder.to(address);
    }
    for address in cc {
        builder = builder.cc(address);
    }
    for address in bcc {
        builder = builder.bcc(address);
    }
    match html_body {
        Some(html) => builder.multipart(
            MultiPart::alternative()
                .singlepart(SinglePart::plain(body.to_string()))
                .singlepart(SinglePart::html(html.to_string())),
        ),
        None => builder.singlepart(SinglePart::plain(body.to_string())),
    }
    .map_err(|e| ToolError::InvalidInput(format!("could not build email: {e}")))
}

pub(super) fn limit_arg(input: &Value) -> Result<usize, ToolError> {
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_MESSAGES as u64) as usize;
    if !(1..=MAX_MESSAGES).contains(&limit) {
        return Err(ToolError::InvalidInput(format!(
            "limit must be between 1 and {MAX_MESSAGES}"
        )));
    }
    Ok(limit)
}

pub(super) fn recent_days_arg(input: &Value) -> Result<u64, ToolError> {
    let days = input
        .get("days")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_RECENT_DAYS);
    if !(1..=MAX_RECENT_DAYS).contains(&days) {
        return Err(ToolError::InvalidInput(format!(
            "days must be between 1 and {MAX_RECENT_DAYS}"
        )));
    }
    Ok(days)
}

pub(super) fn recent_since_query(days: u64) -> String {
    let since = Utc::now().date_naive() - ChronoDuration::days(days as i64);
    format!("SINCE {}", since.format("%d-%b-%Y"))
}

pub(super) fn mailbox_list(
    input: &Value,
    key: &str,
    required: bool,
) -> Result<Vec<Mailbox>, ToolError> {
    let values = input.get(key).and_then(Value::as_array);
    if required && values.is_none_or(Vec::is_empty) {
        return Err(ToolError::InvalidInput(format!(
            "{key} requires at least one address"
        )));
    }
    values
        .into_iter()
        .flatten()
        .map(|value| {
            let address = value
                .as_str()
                .ok_or_else(|| ToolError::InvalidInput(format!("{key} entries must be strings")))?;
            Mailbox::from_str(address)
                .map_err(|e| ToolError::InvalidInput(format!("invalid {key} address: {e}")))
        })
        .collect()
}

pub(super) fn quote_imap(value: &str) -> Result<String, ToolError> {
    if value.contains(['\r', '\n', '\0']) {
        return Err(ToolError::InvalidInput(
            "search values cannot contain line breaks".into(),
        ));
    }
    Ok(format!(
        "\"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

pub(super) fn imap_date(value: &str) -> Result<String, ToolError> {
    NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map(|date| date.format("%d-%b-%Y").to_string())
        .map_err(|_| ToolError::InvalidInput("dates must use YYYY-MM-DD".into()))
}

pub(super) fn build_search_query(input: &Value) -> Result<String, ToolError> {
    let mut terms = Vec::new();
    for (key, command) in [
        ("text", "TEXT"),
        ("from", "FROM"),
        ("to", "TO"),
        ("subject", "SUBJECT"),
    ] {
        if let Some(value) = string_arg(input, key) {
            terms.push(format!("{command} {}", quote_imap(value)?));
        }
    }
    if let Some(value) = string_arg(input, "since") {
        terms.push(format!("SINCE {}", imap_date(value)?));
    }
    if let Some(value) = string_arg(input, "before") {
        terms.push(format!("BEFORE {}", imap_date(value)?));
    }
    if input.get("unread").and_then(Value::as_bool) == Some(true) {
        terms.push("UNSEEN".into());
    }
    if terms.is_empty() {
        terms.push("ALL".into());
    }
    let query = terms.join(" ");
    if query.is_ascii() {
        Ok(query)
    } else {
        Ok(format!("CHARSET UTF-8 {query}"))
    }
}

pub(super) fn addresses(addresses: Option<&Address<'_>>) -> Vec<Value> {
    addresses
        .into_iter()
        .flat_map(Address::iter)
        .map(|address| {
            json!({
                "name": address.name.as_deref(),
                "address": address.address.as_deref()
            })
        })
        .collect()
}

pub(super) fn message_summary(fetch: &Fetch) -> Option<(i64, Value)> {
    let header = fetch.header()?;
    parse_message_summary(
        header,
        fetch.uid,
        fetch.size,
        fetch.internal_date(),
        fetch.flags().map(|flag| format!("{flag:?}")).collect(),
    )
}

pub(super) fn parse_message_summary(
    header: &[u8],
    uid: Option<u32>,
    size: Option<u32>,
    received_at: Option<chrono::DateTime<chrono::FixedOffset>>,
    flags: Vec<String>,
) -> Option<(i64, Value)> {
    let message = MessageParser::default().parse(header)?;
    let received_timestamp = received_at
        .as_ref()
        .map_or(i64::MIN, |date| date.timestamp());
    let value = json!({
        "uid": uid,
        "size": size,
        "from": addresses(message.from()),
        "to": addresses(message.to()),
        "subject": message.subject(),
        "date": message.date().map(|date| date.to_rfc3339()),
        "received_at": received_at.map(|date| date.to_rfc3339()),
        "message_id": message.message_id(),
        "flags": flags
    });
    Some((received_timestamp, value))
}

/// Lists attachment parts with the IMAP section number that addresses each one.
pub(super) fn attachment_parts(structure: &BodyStructure<'_>) -> Vec<Value> {
    let mut found = Vec::new();
    collect_attachments(structure, &mut Vec::new(), &mut found);
    found
        .into_iter()
        .map(|(attachment, _)| attachment)
        .collect()
}

/// Finds a listed attachment by section number, with the transfer encoding of its bytes.
pub(super) fn find_attachment<'a>(
    structure: &'a BodyStructure<'a>,
    part: &str,
) -> Option<(Value, &'a ContentEncoding<'a>)> {
    let mut found = Vec::new();
    collect_attachments(structure, &mut Vec::new(), &mut found);
    found
        .into_iter()
        .find(|(attachment, _)| attachment["part"] == part)
}

/// The user approves the filename, so a call naming any other file must not run.
pub(super) fn check_filename(attachment: &Value, given: &str) -> Result<(), ToolError> {
    let listed = attachment["filename"].as_str().unwrap_or("");
    if given == listed {
        return Ok(());
    }
    Err(ToolError::InvalidInput(format!(
        "filename does not match part {}, whose listed filename is {listed:?}",
        attachment["part"].as_str().unwrap_or("")
    )))
}

pub(super) fn decode_part(raw: &[u8], encoding: &ContentEncoding<'_>) -> Option<Vec<u8>> {
    let name = match encoding {
        ContentEncoding::Base64 => "base64",
        ContentEncoding::QuotedPrintable => "quoted-printable",
        _ => return Some(raw.to_vec()),
    };
    let mut message = format!(
        "Content-Type: application/octet-stream\r\nContent-Transfer-Encoding: {name}\r\n\r\n"
    )
    .into_bytes();
    message.extend_from_slice(raw);
    let parsed = MessageParser::default().parse(&message)?;
    Some(parsed.part(0)?.contents().to_vec())
}

fn collect_attachments<'a>(
    structure: &'a BodyStructure<'a>,
    path: &mut Vec<u32>,
    found: &mut Vec<(Value, &'a ContentEncoding<'a>)>,
) {
    let (common, other) = match structure {
        BodyStructure::Multipart { bodies, .. } => {
            for (index, body) in bodies.iter().enumerate() {
                path.push(index as u32 + 1);
                collect_attachments(body, path, found);
                path.pop();
            }
            return;
        }
        BodyStructure::Basic { common, other, .. }
        | BodyStructure::Text { common, other, .. }
        | BodyStructure::Message { common, other, .. } => (common, other),
    };
    let part = if path.is_empty() {
        "1".to_string()
    } else {
        path.iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(".")
    };
    if let Some(attachment) = attachment(common, other, part) {
        found.push((attachment, &other.transfer_encoding));
    }
}

fn attachment(
    common: &BodyContentCommon<'_>,
    other: &BodyContentSinglePart<'_>,
    part: String,
) -> Option<Value> {
    let disposition = common.disposition.as_ref();
    let filename = disposition
        .and_then(|d| param_value(&d.params, "filename"))
        .or_else(|| param_value(&common.ty.params, "name"));
    let is_attachment = match disposition.map(|d| d.ty.to_ascii_lowercase()).as_deref() {
        Some("attachment") => true,
        Some("inline") => false,
        _ => filename.is_some(),
    };
    if !is_attachment {
        return None;
    }
    let size = match other.transfer_encoding {
        // Base64 lines are 76 characters plus CRLF in MIME.
        ContentEncoding::Base64 => other.octets as u64 * 3 * 76 / (4 * 78),
        _ => other.octets as u64,
    };
    Some(json!({
        "part": part,
        "filename": filename,
        "mime_type": format!("{}/{}", common.ty.ty, common.ty.subtype).to_ascii_lowercase(),
        "size": size,
    }))
}

/// Reads a MIME parameter, decoding RFC 2231 (`name*=utf-8''...`) and RFC 2047 values.
fn param_value(params: &BodyParams<'_>, key: &str) -> Option<String> {
    let params = params.as_ref()?;
    let lookup = |name: &str| {
        params
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_ref())
    };
    if let Some(extended) = lookup(&format!("{key}*")) {
        if let Some(decoded) = decode_rfc2231(extended) {
            return Some(decoded);
        }
    }
    let value = lookup(key)?;
    if value.contains("=?") && !value.contains(['\r', '\n']) {
        let header = format!("Subject: {value}\r\n\r\n");
        if let Some(decoded) = MessageParser::default()
            .parse_headers(header.as_bytes())
            .and_then(|message| message.subject().map(str::to_string))
        {
            return Some(decoded);
        }
    }
    Some(value.to_string())
}

fn decode_rfc2231(value: &str) -> Option<String> {
    let mut fields = value.splitn(3, '\'');
    let charset = fields.next()?;
    let _language = fields.next()?;
    let encoded = fields.next()?;
    if !charset.eq_ignore_ascii_case("utf-8") && !charset.eq_ignore_ascii_case("us-ascii") {
        return None;
    }
    let bytes = encoded.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = std::str::from_utf8(bytes.get(index + 1..index + 3)?).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

pub(super) fn full_message(fetch: &Fetch, format: ReadFormat) -> Option<Value> {
    parse_full_message(
        fetch.body()?,
        fetch.uid,
        fetch.size,
        fetch.internal_date(),
        format,
    )
}

pub(super) fn parse_full_message(
    body: &[u8],
    uid: Option<u32>,
    size: Option<u32>,
    received_at: Option<chrono::DateTime<chrono::FixedOffset>>,
    format: ReadFormat,
) -> Option<Value> {
    let raw_truncated = body.len() >= MAX_MESSAGE_BYTES;
    let message = MessageParser::default().parse(body)?;
    let text = message.body_text(0).unwrap_or_default();
    let text_truncated = raw_truncated || text.chars().count() > MAX_BODY_CHARS;
    let body_text = truncate_chars(text.as_ref(), MAX_BODY_CHARS);
    let html = (!message.html_body.is_empty())
        .then(|| message.body_html(0))
        .flatten();
    let html_truncated = raw_truncated
        || html
            .as_ref()
            .is_some_and(|h| h.chars().count() > MAX_HTML_CHARS);
    let body_html = html
        .as_ref()
        .map(|html| truncate_chars(html.as_ref(), MAX_HTML_CHARS));
    let mut result = json!({
        "uid": uid,
        "size": size,
        "from": addresses(message.from()),
        "to": addresses(message.to()),
        "cc": addresses(message.cc()),
        "subject": message.subject(),
        "date": message.date().map(|date| date.to_rfc3339()),
        "received_at": received_at.map(|date| date.to_rfc3339()),
        "message_id": message.message_id(),
        "has_html": html.is_some(),
        "has_attachments": message.attachment_count() > 0,
        "raw_truncated": raw_truncated
    });
    let fields = result.as_object_mut()?;
    match format {
        ReadFormat::Text => {
            fields.insert("format".into(), json!("text"));
            fields.insert("body".into(), json!(body_text));
            fields.insert("truncated".into(), json!(text_truncated));
        }
        ReadFormat::Html => {
            if let Some(html) = body_html {
                fields.insert("format".into(), json!("html"));
                fields.insert("body".into(), json!(html));
                fields.insert("truncated".into(), json!(html_truncated));
            } else {
                fields.insert("format".into(), json!("text"));
                fields.insert("body".into(), json!(body_text));
                fields.insert("html_unavailable".into(), json!(true));
                fields.insert("truncated".into(), json!(text_truncated));
            }
        }
        ReadFormat::Both => {
            fields.insert("format".into(), json!("both"));
            fields.insert("body_text".into(), json!(body_text));
            fields.insert("body_html".into(), json!(body_html));
            fields.insert("text_truncated".into(), json!(text_truncated));
            fields.insert("html_truncated".into(), json!(html_truncated));
        }
    }
    Some(result)
}

pub(super) fn truncate_chars(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}
