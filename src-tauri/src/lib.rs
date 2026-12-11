mod account;
mod app;
mod browser_login;
mod dialog;
mod downloads;
#[cfg(target_os = "linux")]
mod editing_shortcuts;
mod feature_flags;
mod file_handoff;
#[cfg(target_os = "macos")]
mod macos_overrides;
mod main_window;
#[cfg(any(target_os = "macos", target_os = "linux", test))]
mod microphone;
mod notifications;
mod pdf_export;
mod quick_ask;
mod reporting;
mod reset;
mod schedules;
mod settings;
mod skills;
#[cfg(target_os = "macos")]
mod subframe_navigation;
mod theme;
mod tools;
mod tray;
#[cfg(target_os = "macos")]
mod unhandled_keys;
#[cfg_attr(not(feature = "updater"), path = "updater_disabled.rs")]
mod updater;
mod webview;

#[doc(hidden)]
pub use tools::connectors::mcp::{
    CustomHeader, HttpAuth, McpConnector, McpServerConfig, McpTransport, NoToolCache,
};

#[doc(hidden)]
pub use tools::{
    auth::{keychain_secrets, CredentialState, Readiness, SecretStore, Secrets},
    error::ToolError,
    registry::{Connector, Session},
};

#[doc(hidden)]
pub use account::AccountId;

pub use app::run;

/// Web app the main webview loads. Overridden at build time via `LUMO_URL`.
pub const LUMO_URL: &str = match option_env!("LUMO_URL") {
    Some(url) => url,
    None => "https://lumo.proton.dev",
};

pub fn e2e_testing_enabled() -> bool {
    std::env::var_os("LUMO_E2E_TESTING").is_some_and(|v| !v.is_empty())
}

fn lumo_service_origin(lumo_url: &str, service: &str) -> Result<url::Origin, String> {
    let mut url = url::Url::parse(lumo_url).map_err(|e| format!("LUMO_URL is not a URL: {e}"))?;
    let host = url.host_str().ok_or("LUMO_URL has no host")?;
    let domain = host
        .strip_prefix("lumo.")
        .ok_or_else(|| format!("expected a 'lumo.' host in LUMO_URL, got '{host}'"))?;

    match domain {
        "proton.me" | "proton.black" | "proton.dev" => {}
        env if env.ends_with(".proton.black") => {}
        other => return Err(format!("unknown Proton environment '{other}'")),
    }

    let host = format!("{service}.{domain}");
    url.set_host(Some(&host))
        .map_err(|e| format!("invalid service host: {e}"))?;
    Ok(url.origin())
}

#[cfg(test)]
mod environment_tests {
    use super::lumo_service_origin;

    #[test]
    fn service_origins_preserve_the_scheme_and_port() {
        for (lumo, account, api) in [
            (
                "https://lumo.proton.dev:8443/u/0?x=1#fragment",
                "https://account.proton.dev:8443",
                "https://lumo-api.proton.dev:8443",
            ),
            (
                "http://lumo.proton.dev:8080",
                "http://account.proton.dev:8080",
                "http://lumo-api.proton.dev:8080",
            ),
            (
                "https://lumo.proton.me:443",
                "https://account.proton.me",
                "https://lumo-api.proton.me",
            ),
            (
                "https://lumo.qa.proton.black:8443",
                "https://account.qa.proton.black:8443",
                "https://lumo-api.qa.proton.black:8443",
            ),
        ] {
            assert_eq!(
                lumo_service_origin(lumo, "account")
                    .unwrap()
                    .ascii_serialization(),
                account
            );
            assert_eq!(
                lumo_service_origin(lumo, "lumo-api")
                    .unwrap()
                    .ascii_serialization(),
                api
            );
        }
    }
}
