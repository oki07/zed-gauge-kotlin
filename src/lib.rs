//! The Gauge for Kotlin extension: starts the helper as the language server
//! of Gauge specification and concept files.

use zed_extension_api::{self as zed, LanguageServerId, Result, Worktree};

const HELPER: &str = "gauge-kotlin-helper";
const INSTALL: &str = "cargo install --locked --config net.git-fetch-with-cli=true \
                       --git https://github.com/oki07/zed-gauge-kotlin gauge-kotlin-helper";

struct GaugeKotlin;

impl zed::Extension for GaugeKotlin {
    fn new() -> Self {
        GaugeKotlin
    }

    fn language_server_command(
        &mut self,
        _language_server_id: &LanguageServerId,
        worktree: &Worktree,
    ) -> Result<zed::Command> {
        let command = worktree
            .which(HELPER)
            .ok_or_else(|| format!("{HELPER} was not found on PATH. Install it with: {INSTALL}"))?;
        Ok(zed::Command {
            command,
            args: vec!["lsp".to_string()],
            env: worktree.shell_env(),
        })
    }
}

zed::register_extension!(GaugeKotlin);
