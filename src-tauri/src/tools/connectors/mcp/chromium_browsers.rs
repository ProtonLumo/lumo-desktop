//! Finds installed Chromium browsers that Chrome DevTools MCP can launch in place of Chrome.

use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize)]
pub struct ChromiumBrowser {
    pub id: &'static str,
    pub label: &'static str,
    pub executable: PathBuf,
    /// The server's default profile folder ignores the executable, so each browser gets its own.
    pub user_data_dir: PathBuf,
}

struct Known {
    id: &'static str,
    label: &'static str,
    /// macOS and Windows: paths below an install root. Linux: command names on `PATH`.
    candidates: &'static [&'static str],
}

#[cfg(target_os = "macos")]
const KNOWN: &[Known] = &[
    Known {
        id: "brave",
        label: "Brave",
        candidates: &["Brave Browser.app/Contents/MacOS/Brave Browser"],
    },
    Known {
        id: "edge",
        label: "Microsoft Edge",
        candidates: &["Microsoft Edge.app/Contents/MacOS/Microsoft Edge"],
    },
    Known {
        id: "chromium",
        label: "Chromium",
        candidates: &["Chromium.app/Contents/MacOS/Chromium"],
    },
    Known {
        id: "vivaldi",
        label: "Vivaldi",
        candidates: &["Vivaldi.app/Contents/MacOS/Vivaldi"],
    },
];

#[cfg(windows)]
const KNOWN: &[Known] = &[
    Known {
        id: "brave",
        label: "Brave",
        candidates: &[r"BraveSoftware\Brave-Browser\Application\brave.exe"],
    },
    Known {
        id: "edge",
        label: "Microsoft Edge",
        candidates: &[r"Microsoft\Edge\Application\msedge.exe"],
    },
    Known {
        id: "chromium",
        label: "Chromium",
        candidates: &[r"Chromium\Application\chrome.exe"],
    },
    Known {
        id: "vivaldi",
        label: "Vivaldi",
        candidates: &[r"Vivaldi\Application\vivaldi.exe"],
    },
];

#[cfg(all(unix, not(target_os = "macos")))]
const KNOWN: &[Known] = &[
    Known {
        id: "brave",
        label: "Brave",
        candidates: &["brave-browser", "brave"],
    },
    Known {
        id: "edge",
        label: "Microsoft Edge",
        candidates: &["microsoft-edge", "microsoft-edge-stable"],
    },
    Known {
        id: "chromium",
        label: "Chromium",
        // Not `chromium-browser`: on Ubuntu it is a script that starts the Snap.
        candidates: &["chromium"],
    },
    Known {
        id: "vivaldi",
        label: "Vivaldi",
        candidates: &["vivaldi", "vivaldi-stable"],
    },
];

pub async fn installed_chromium_browsers(home: &Path) -> Vec<ChromiumBrowser> {
    let mut found = Vec::new();
    for known in KNOWN {
        if let Some(executable) = locate(known.candidates, home).await {
            found.push(ChromiumBrowser {
                id: known.id,
                label: known.label,
                executable,
                user_data_dir: home
                    .join(".cache")
                    .join("chrome-devtools-mcp")
                    .join(format!("{}-profile", known.id)),
            });
        }
    }
    found
}

#[cfg(target_os = "macos")]
async fn locate(candidates: &[&str], home: &Path) -> Option<PathBuf> {
    first_file(
        &[PathBuf::from("/Applications"), home.join("Applications")],
        candidates,
    )
}

#[cfg(windows)]
async fn locate(candidates: &[&str], _home: &Path) -> Option<PathBuf> {
    let roots: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();
    first_file(&roots, candidates)
}

#[cfg(all(unix, not(target_os = "macos")))]
async fn locate(candidates: &[&str], _home: &Path) -> Option<PathBuf> {
    for command in candidates {
        if let Ok(resolved) = crate::tools::command_path::resolve(command).await {
            if !is_snap(&resolved.program) {
                return Some(resolved.program);
            }
        }
    }
    None
}

/// Snap confinement hides `~/.cache`, where the profile folder lives, so a Snap browser cannot
/// launch. Snap commands are symlinks to the `snap` binary.
#[cfg(all(unix, not(target_os = "macos")))]
fn is_snap(program: &Path) -> bool {
    std::fs::canonicalize(program).is_ok_and(|real| {
        real.starts_with("/snap") || real.file_name().is_some_and(|name| name == "snap")
    })
}

#[cfg(any(target_os = "macos", windows))]
fn first_file(roots: &[PathBuf], candidates: &[&str]) -> Option<PathBuf> {
    roots
        .iter()
        .flat_map(|root| candidates.iter().map(move |candidate| root.join(candidate)))
        .find(|path| path.is_file())
}

#[cfg(all(test, any(target_os = "macos", windows)))]
mod tests {
    use super::*;

    #[test]
    fn a_browser_is_found_in_whichever_install_root_holds_it() {
        let system = tempfile::tempdir().unwrap();
        let user = tempfile::tempdir().unwrap();
        let roots = [system.path().to_path_buf(), user.path().to_path_buf()];
        let candidate = KNOWN[0].candidates[0];

        assert_eq!(first_file(&roots, &[candidate]), None);

        let executable = user.path().join(candidate);
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::write(&executable, "").unwrap();
        assert_eq!(first_file(&roots, &[candidate]), Some(executable));
    }
}
