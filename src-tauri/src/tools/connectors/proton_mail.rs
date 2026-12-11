use super::super::auth::{
    keychain_secrets, AuthMechanism, CredentialState, Interactive, ProtonBridgeInfo, Readiness,
    Secrets, Stored,
};
use super::super::connector_state::ToolPolicy;
use super::super::error::{AuthError, ToolError};
use super::super::exposure::{Exposure, ToolRisk};
use super::super::icons::bundled_icon_data_uri;
use super::super::registry::{Connector, ConnectorDescriptor, Credentialed, ToolDefinition};
use crate::account::AccountId;
use async_imap::imap_proto::SectionPath;
use async_imap::types::{Fetch, Name, NameAttribute};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine};
use futures::TryStreamExt;
use lettre::AsyncTransport;
use log::warn;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::RwLock;
use std::time::Duration;
use tauri::AppHandle;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::client::TlsStream;

mod config;
mod message;
mod schema;
mod transport;

use config::{validate_config, SetupInput};
use message::{
    attachment_parts, build_outgoing_message, build_search_query, check_filename, decode_part,
    find_attachment, full_message, limit_arg, message_summary, part_arg, read_format_arg,
    recent_days_arg, recent_since_query, string_arg, uid_arg,
};
use schema::{
    attachment_schema, list_schema, mailboxes_schema, read_schema, search_schema, send_schema, tool,
};
use transport::{
    connect_imap, describe_connection_error, rejects_message, security_name, smtp_transport,
};

pub use config::{AccountConfigFile, ConfigFile, ProtonMailConfig};

const SECRET_NAME: &str = "proton_mail:password";
const BRIDGE_HOST: &str = "127.0.0.1";
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_MESSAGES: usize = 50;
const DEFAULT_MESSAGES: usize = 20;
const DEFAULT_RECENT_DAYS: u64 = 30;
const MAX_RECENT_DAYS: u64 = 365;
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
const MAX_BODY_CHARS: usize = 100_000;
const MAX_HTML_CHARS: usize = 250_000;
const MAX_ATTACHMENT_BYTES: u64 = 5 * 1024 * 1024;

type ImapSession = async_imap::Session<TlsStream<TcpStream>>;

pub struct ProtonMailConnector {
    secrets: Secrets,
    storage: Box<dyn ConfigFile>,
    config: RwLock<Option<ProtonMailConfig>>,
    credentials: RwLock<CredentialState>,
}

impl ProtonMailConnector {
    pub fn new(
        storage: Box<dyn ConfigFile>,
        secrets: Secrets,
        credentials: CredentialState,
    ) -> Self {
        let config = storage
            .load()
            .map_err(|e| warn!("failed to load Proton Mail config: {e}"))
            .ok()
            .flatten();
        Self {
            secrets,
            storage,
            config: RwLock::new(config),
            credentials: RwLock::new(credentials),
        }
    }

    /// Probes the keychain once, which is what keeps [`Connector::readiness`] synchronous.
    pub async fn from_account(app_handle: AppHandle, account: AccountId) -> Self {
        let secrets = keychain_secrets(account.clone());
        let credentials = CredentialState::of(secrets.load(SECRET_NAME).await);
        Self::new(
            Box::new(AccountConfigFile {
                app_handle,
                account,
            }),
            secrets,
            credentials,
        )
    }

    fn credentials(&self) -> CredentialState {
        *self
            .credentials
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn set_credentials(&self, state: CredentialState) {
        *self
            .credentials
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = state;
    }

    fn current_config(&self) -> Result<ProtonMailConfig, ToolError> {
        self.config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(ToolError::NotAuthenticated)
    }

    async fn current_password(&self) -> Result<String, ToolError> {
        self.secrets
            .load(SECRET_NAME)
            .await
            .map_err(ToolError::ExecutionFailed)?
            .ok_or(ToolError::NotAuthenticated)
    }

    /// Proves the stored settings still reach Bridge, without changing them.
    async fn verify_stored(&self) -> Result<Stored, AuthError> {
        let config = self
            .config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(AuthError::RequiresSetup)?;
        let loaded = self.secrets.load(SECRET_NAME).await;
        self.set_credentials(CredentialState::of(loaded.clone()));
        let password = match loaded {
            Ok(Some(password)) if !password.is_empty() => password,
            Ok(_) => return Err(AuthError::RequiresSetup),
            Err(_) => return Err(AuthError::Failed(
                "secure storage is unavailable, so the stored Bridge password could not be read"
                    .into(),
            )),
        };
        Self::validate_credentials(&config, &password)
            .await
            .map_err(AuthError::Failed)?;
        Ok(Stored::Nothing)
    }

    async fn validate_credentials(config: &ProtonMailConfig, password: &str) -> Result<(), String> {
        let mut session = connect_imap(config, password).await?;
        timeout(IO_TIMEOUT, session.noop())
            .await
            .map_err(|_| "IMAP validation timed out".to_string())?
            .map_err(|e| describe_connection_error("IMAP", &e.to_string()))?;
        let _ = timeout(IO_TIMEOUT, session.logout()).await;

        let smtp = smtp_transport(config, password)?;
        let available = timeout(IO_TIMEOUT, smtp.test_connection())
            .await
            .map_err(|_| "SMTP validation timed out".to_string())?
            .map_err(|e| describe_connection_error("SMTP", &e.to_string()))?;
        if !available {
            return Err("SMTP connection did not respond successfully".into());
        }
        Ok(())
    }

    async fn with_session(&self) -> Result<ImapSession, ToolError> {
        let config = self.current_config()?;
        let password = self.current_password().await?;
        connect_imap(&config, &password)
            .await
            .map_err(ToolError::Unreachable)
    }

    async fn message_uids(
        &self,
        mailbox: &str,
        query: &str,
        limit: usize,
    ) -> Result<(ImapSession, Vec<u32>), ToolError> {
        let mut session = self.with_session().await?;
        timeout(IO_TIMEOUT, session.select(mailbox))
            .await
            .map_err(|_| ToolError::ExecutionFailed("selecting mailbox timed out".into()))?
            .map_err(|e| ToolError::ExecutionFailed(format!("could not select mailbox: {e}")))?;
        let found = timeout(IO_TIMEOUT, session.uid_search(query))
            .await
            .map_err(|_| ToolError::ExecutionFailed("mail search timed out".into()))?
            .map_err(|e| ToolError::ExecutionFailed(format!("mail search failed: {e}")))?;
        let mut uids: Vec<u32> = found.into_iter().collect();
        uids.sort_unstable_by(|a, b| b.cmp(a));
        uids.truncate(limit);
        Ok((session, uids))
    }

    async fn fetch_summaries(
        mut session: ImapSession,
        mailbox: &str,
        uids: &[u32],
    ) -> Result<Value, ToolError> {
        if uids.is_empty() {
            let _ = timeout(IO_TIMEOUT, session.logout()).await;
            return Ok(json!({ "mailbox": mailbox, "messages": [] }));
        }
        let uid_set = uids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let stream = timeout(
            IO_TIMEOUT,
            session.uid_fetch(
                &uid_set,
                "(UID FLAGS RFC822.SIZE INTERNALDATE BODY.PEEK[HEADER])",
            ),
        )
        .await
        .map_err(|_| ToolError::ExecutionFailed("fetching message headers timed out".into()))?
        .map_err(|e| ToolError::ExecutionFailed(format!("fetching message headers failed: {e}")))?;
        let fetches: Vec<Fetch> = timeout(IO_TIMEOUT, stream.try_collect())
            .await
            .map_err(|_| ToolError::ExecutionFailed("reading message headers timed out".into()))?
            .map_err(|e| {
                ToolError::ExecutionFailed(format!("reading message headers failed: {e}"))
            })?;
        let mut messages = fetches
            .iter()
            .filter_map(message_summary)
            .collect::<Vec<_>>();
        messages.sort_by(|(a_time, a), (b_time, b)| {
            b_time.cmp(a_time).then_with(|| {
                b.get("uid")
                    .and_then(Value::as_u64)
                    .cmp(&a.get("uid").and_then(Value::as_u64))
            })
        });
        let mut messages = messages
            .into_iter()
            .map(|(_, message)| message)
            .collect::<Vec<_>>();
        // A reply the parser rejects can leave the session unusable, so it is dropped unclosed.
        match Self::fetch_attachments(&mut session, &uid_set).await {
            Some(mut attachments) => {
                for message in &mut messages {
                    let uid = message.get("uid").and_then(Value::as_u64);
                    if let Some(found) = uid.and_then(|uid| attachments.remove(&(uid as u32))) {
                        message["attachments"] = json!(found);
                    }
                }
                let _ = timeout(IO_TIMEOUT, session.logout()).await;
            }
            None => warn!("listing Proton Mail messages without attachments: structure unreadable"),
        }
        Ok(json!({ "mailbox": mailbox, "messages": messages }))
    }

    async fn fetch_attachments(
        session: &mut ImapSession,
        uid_set: &str,
    ) -> Option<HashMap<u32, Vec<Value>>> {
        let stream = timeout(
            IO_TIMEOUT,
            session.uid_fetch(uid_set, "(UID BODYSTRUCTURE)"),
        )
        .await
        .ok()?
        .ok()?;
        let fetches: Vec<Fetch> = timeout(IO_TIMEOUT, stream.try_collect()).await.ok()?.ok()?;
        Some(
            fetches
                .iter()
                .filter_map(|fetch| Some((fetch.uid?, attachment_parts(fetch.bodystructure()?))))
                .collect(),
        )
    }

    async fn list_mailboxes(&self) -> Result<Value, ToolError> {
        let mut session = self.with_session().await?;
        let stream = timeout(IO_TIMEOUT, session.list(Some(""), Some("*")))
            .await
            .map_err(|_| ToolError::ExecutionFailed("listing mailboxes timed out".into()))?
            .map_err(|e| ToolError::ExecutionFailed(format!("listing mailboxes failed: {e}")))?;
        let names: Vec<Name> = timeout(IO_TIMEOUT, stream.try_collect())
            .await
            .map_err(|_| ToolError::ExecutionFailed("listing mailboxes timed out".into()))?
            .map_err(|e| ToolError::ExecutionFailed(format!("listing mailboxes failed: {e}")))?;
        let mailboxes = names
            .iter()
            .filter(|name| !name.attributes().contains(&NameAttribute::NoSelect))
            .map(Name::name)
            .collect::<Vec<_>>();
        let result = json!({ "mailboxes": mailboxes });
        let _ = timeout(IO_TIMEOUT, session.logout()).await;
        Ok(result)
    }

    async fn list_messages(&self, input: Value) -> Result<Value, ToolError> {
        let mailbox = string_arg(&input, "mailbox").unwrap_or("INBOX");
        let limit = limit_arg(&input)?;
        let days = recent_days_arg(&input)?;
        let query = recent_since_query(days);
        let (session, uids) = self.message_uids(mailbox, &query, limit).await?;
        Self::fetch_summaries(session, mailbox, &uids).await
    }

    async fn search_messages(&self, input: Value) -> Result<Value, ToolError> {
        let mailbox = string_arg(&input, "mailbox").unwrap_or("INBOX");
        let limit = limit_arg(&input)?;
        let query = build_search_query(&input)?;
        let (session, uids) = self.message_uids(mailbox, &query, limit).await?;
        Self::fetch_summaries(session, mailbox, &uids).await
    }

    async fn read_message(&self, input: Value) -> Result<Value, ToolError> {
        let mailbox = string_arg(&input, "mailbox").unwrap_or("INBOX");
        let format = read_format_arg(&input)?;
        let uid = uid_arg(&input)?;
        let mut session = self.with_session().await?;
        timeout(IO_TIMEOUT, session.select(mailbox))
            .await
            .map_err(|_| ToolError::ExecutionFailed("selecting mailbox timed out".into()))?
            .map_err(|e| ToolError::ExecutionFailed(format!("could not select mailbox: {e}")))?;
        let query =
            format!("(UID FLAGS RFC822.SIZE INTERNALDATE BODY.PEEK[]<0.{MAX_MESSAGE_BYTES}>)");
        let stream = timeout(IO_TIMEOUT, session.uid_fetch(uid.to_string(), query))
            .await
            .map_err(|_| ToolError::ExecutionFailed("reading message timed out".into()))?
            .map_err(|e| ToolError::ExecutionFailed(format!("reading message failed: {e}")))?;
        let fetches: Vec<Fetch> = timeout(IO_TIMEOUT, stream.try_collect())
            .await
            .map_err(|_| ToolError::ExecutionFailed("reading message timed out".into()))?
            .map_err(|e| ToolError::ExecutionFailed(format!("reading message failed: {e}")))?;
        let fetch = fetches.first();
        let result = fetch
            .and_then(|fetch| full_message(fetch, format))
            .ok_or_else(|| {
                let oversized = fetch
                    .and_then(Fetch::body)
                    .is_some_and(|body| body.len() >= MAX_MESSAGE_BYTES);
                if oversized {
                    ToolError::ExecutionFailed(format!(
                        "message is larger than {MAX_MESSAGE_BYTES} bytes and the retrieved part could not be parsed"
                    ))
                } else {
                    ToolError::ExecutionFailed("message not found or could not be parsed".into())
                }
            });
        let _ = timeout(IO_TIMEOUT, session.logout()).await;
        result
    }

    async fn fetch_uid(
        session: &mut ImapSession,
        uid: u32,
        query: &str,
    ) -> Result<Vec<Fetch>, ToolError> {
        let stream = timeout(IO_TIMEOUT, session.uid_fetch(uid.to_string(), query))
            .await
            .map_err(|_| ToolError::ExecutionFailed("reading attachment timed out".into()))?
            .map_err(|e| ToolError::ExecutionFailed(format!("reading attachment failed: {e}")))?;
        timeout(IO_TIMEOUT, stream.try_collect())
            .await
            .map_err(|_| ToolError::ExecutionFailed("reading attachment timed out".into()))?
            .map_err(|e| ToolError::ExecutionFailed(format!("reading attachment failed: {e}")))
    }

    async fn get_attachment(&self, input: Value) -> Result<Value, ToolError> {
        let mailbox = string_arg(&input, "mailbox").unwrap_or("INBOX");
        let uid = uid_arg(&input)?;
        let path = part_arg(&input)?;
        let part = path
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(".");
        let filename = input
            .get("filename")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::InvalidInput("filename is required".into()))?;
        let mut session = self.with_session().await?;
        timeout(IO_TIMEOUT, session.select(mailbox))
            .await
            .map_err(|_| ToolError::ExecutionFailed("selecting mailbox timed out".into()))?
            .map_err(|e| ToolError::ExecutionFailed(format!("could not select mailbox: {e}")))?;
        let result = Self::read_attachment(&mut session, uid, &path, &part, filename).await;
        let _ = timeout(IO_TIMEOUT, session.logout()).await;
        result
    }

    async fn read_attachment(
        session: &mut ImapSession,
        uid: u32,
        path: &[u32],
        part: &str,
        filename: &str,
    ) -> Result<Value, ToolError> {
        let structures = Self::fetch_uid(session, uid, "(UID BODYSTRUCTURE)").await?;
        let (attachment, encoding) = structures
            .first()
            .and_then(Fetch::bodystructure)
            .and_then(|structure| find_attachment(structure, part))
            .ok_or_else(|| {
                ToolError::InvalidInput(format!(
                    "message {uid} has no attachment at part {part}; use a part listed in the message's attachments"
                ))
            })?;
        check_filename(&attachment, filename)?;
        let too_large = || {
            ToolError::InvalidInput(format!(
                "attachment exceeds the {} MiB limit",
                MAX_ATTACHMENT_BYTES / 1024 / 1024
            ))
        };
        if attachment["size"].as_u64().unwrap_or(0) > MAX_ATTACHMENT_BYTES {
            return Err(too_large());
        }
        let bodies = Self::fetch_uid(session, uid, &format!("(UID BODY.PEEK[{part}])")).await?;
        let raw = bodies
            .first()
            .and_then(|fetch| fetch.section(&SectionPath::Part(path.to_vec(), None)))
            .ok_or_else(|| ToolError::ExecutionFailed("attachment could not be read".into()))?;
        let bytes = decode_part(raw, encoding)
            .ok_or_else(|| ToolError::ExecutionFailed("attachment could not be decoded".into()))?;
        if bytes.len() as u64 > MAX_ATTACHMENT_BYTES {
            return Err(too_large());
        }
        let name = attachment["filename"]
            .as_str()
            .map_or_else(|| format!("attachment-{part}"), str::to_string);
        Ok(json!({
            "type": "lumo_file",
            "file_id": uuid::Uuid::new_v4().to_string(),
            "path": name,
            "name": name,
            "size": bytes.len(),
            "mime_type": attachment["mime_type"],
            "binary": bytes.contains(&0) || std::str::from_utf8(&bytes).is_err(),
            "data": STANDARD.encode(&bytes),
        }))
    }

    async fn send_email(&self, input: Value) -> Result<Value, ToolError> {
        let config = self.current_config()?;
        let password = self.current_password().await?;
        let message = build_outgoing_message(&config.username, &input)?;
        let smtp = smtp_transport(&config, &password).map_err(ToolError::Unreachable)?;
        let response = timeout(IO_TIMEOUT, smtp.send(message))
            .await
            .map_err(|_| ToolError::ExecutionFailed("sending email timed out".into()))?
            .map_err(|e| {
                if rejects_message(e.status()) {
                    ToolError::InvalidInput(format!("Bridge rejected the email: {e}"))
                } else {
                    ToolError::Unreachable(describe_connection_error("SMTP", &e.to_string()))
                }
            })?;
        Ok(json!({ "sent": response.is_positive() }))
    }
}

pub(crate) fn risk(tool_name: &str) -> ToolRisk {
    match tool_name {
        "list_mailboxes" | "list_messages" | "search_messages" | "read_message"
        | "get_attachment" => ToolRisk {
            exposes: Exposure::MAIL,
            sends_data: false,
            own_account_only: false,
            changes_files: false,
        },
        _ => ToolRisk {
            exposes: Exposure::PRIVATE,
            ..Default::default()
        },
    }
}

#[async_trait]
impl Connector for ProtonMailConnector {
    fn id(&self) -> &str {
        "proton_mail"
    }

    fn descriptor(&self) -> ConnectorDescriptor {
        ConnectorDescriptor {
            id: "proton_mail".into(),
            display_name: "Proton Mail".into(),
            description: None,
            version: "1.0.0".into(),
            icon: bundled_icon_data_uri("proton_mail"),
            auth: AuthMechanism::ProtonBridge {
                config: self
                    .config
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .as_ref()
                    .map(|config| ProtonBridgeInfo {
                        imap_port: config.imap_port,
                        smtp_port: config.smtp_port,
                        username: config.username.clone(),
                        imap_security: security_name(config.imap_security).into(),
                        smtp_security: security_name(config.smtp_security).into(),
                    }),
            },
        }
    }

    fn risk(&self, tool_name: &str) -> ToolRisk {
        risk(tool_name)
    }

    fn returns_file(&self, tool_name: &str, _input: &Value) -> bool {
        tool_name == "get_attachment"
    }

    fn readiness(&self) -> Readiness {
        let has_config = self
            .config
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some();
        if !has_config {
            return Readiness::blocked("Not connected");
        }
        match self.credentials().blocked_reason() {
            Some(reason) => Readiness::blocked(reason),
            None => Readiness::Ready,
        }
    }

    fn tools(&self) -> Vec<ToolDefinition> {
        vec![
            tool(
                "list_mailboxes",
                "List mailboxes",
                "List the mailbox names that the other mail tools accept.",
                mailboxes_schema(),
                ToolPolicy::AutoApprove,
            ),
            tool(
                "list_messages",
                "List messages",
                "List recently received messages in a mailbox, newest first. Defaults to the last 30 days. Each message lists its attachments with filename, MIME type and approximate size in bytes.",
                list_schema(),
                ToolPolicy::AutoApprove,
            ),
            tool(
                "search_messages",
                "Search messages",
                "Search messages using structured IMAP filters. Each message lists its attachments with filename, MIME type and approximate size in bytes.",
                search_schema(),
                ToolPolicy::AutoApprove,
            ),
            tool(
                "read_message",
                "Read message",
                "Read one message by mailbox and UID as plain text, HTML, or both.",
                read_schema(),
                ToolPolicy::AutoApprove,
            ),
            tool(
                "get_attachment",
                "Get attachment",
                "Read one attachment by mailbox, message UID and the part number listed in the message's attachments. Attachments over 5 MiB are refused.",
                attachment_schema(),
                ToolPolicy::Ask,
            ),
            ToolDefinition {
                read_only: Some(false),
                ..tool(
                    "send_email",
                    "Send email",
                    "Send a plain-text email, optionally with an HTML alternative, through Proton Mail Bridge.",
                    send_schema(),
                    ToolPolicy::Ask,
                )
            },
        ]
    }

    async fn invoke(&self, tool_name: &str, input: Value) -> Result<Value, ToolError> {
        match tool_name {
            "list_mailboxes" => self.list_mailboxes().await,
            "list_messages" => self.list_messages(input).await,
            "search_messages" => self.search_messages(input).await,
            "read_message" => self.read_message(input).await,
            "get_attachment" => self.get_attachment(input).await,
            "send_email" => self.send_email(input).await,
            _ => Err(ToolError::UnknownTool(tool_name.into())),
        }
    }

    fn as_credentialed(&self) -> Option<&dyn Credentialed> {
        Some(self)
    }
}

#[async_trait]
impl Credentialed for ProtonMailConnector {
    async fn authenticate(
        &self,
        input: Option<Value>,
        _mode: Interactive,
    ) -> Result<Stored, AuthError> {
        let Some(input) = input else {
            return self.verify_stored().await;
        };
        let setup: SetupInput = serde_json::from_value(input)
            .map_err(|e| AuthError::Failed(format!("invalid Bridge settings: {e}")))?;
        let config = ProtonMailConfig {
            imap_port: setup.imap_port,
            smtp_port: setup.smtp_port,
            username: setup.username.trim().to_string(),
            imap_security: setup.imap_security,
            smtp_security: setup.smtp_security,
        };
        validate_config(&config).map_err(AuthError::Failed)?;
        let password = if setup.password.is_empty() {
            self.secrets
                .load(SECRET_NAME)
                .await
                .map_err(AuthError::Failed)?
                .ok_or_else(|| AuthError::Failed("Bridge password is required".into()))?
        } else {
            setup.password.clone()
        };
        Self::validate_credentials(&config, &password)
            .await
            .map_err(AuthError::Failed)?;
        self.storage.save(&config).map_err(AuthError::Failed)?;
        let wrote = if setup.password.is_empty() {
            Stored::Nothing
        } else {
            self.secrets
                .store(SECRET_NAME, &setup.password)
                .await
                .map_err(AuthError::Failed)?;
            Stored::Something
        };
        *self
            .config
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(config);
        self.set_credentials(CredentialState::Present);
        Ok(wrote)
    }

    async fn forget(&self) -> Result<(), String> {
        self.secrets.delete(SECRET_NAME).await?;
        self.storage.delete()?;
        *self
            .config
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        self.set_credentials(CredentialState::Absent);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
