//! The Gauge for Kotlin extension: starts the helper as the language server
//! of Gauge specification and concept files, with the Gauge executable the
//! user's settings name, if any.

use zed_extension_api::{self as zed, LanguageServerId, Result, Worktree, settings::LspSettings};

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
        language_server_id: &LanguageServerId,
        worktree: &Worktree,
    ) -> Result<zed::Command> {
        let command = worktree
            .which(HELPER)
            .ok_or_else(|| format!("{HELPER} was not found on PATH. Install it with: {INSTALL}"))?;
        let mut args = vec!["lsp".to_string()];
        // `"lsp": {"gauge": {"settings": {"gauge_path": "..."}}}`; the helper
        // takes `gauge` on PATH without it.
        let settings = LspSettings::for_worktree(language_server_id.as_ref(), worktree)?.settings;
        if let Some(gauge) = settings
            .as_ref()
            .and_then(|settings| settings.get("gauge_path")?.as_str())
            .filter(|gauge| !gauge.is_empty())
        {
            args.extend(["--gauge".to_string(), gauge.to_string()]);
        }
        Ok(zed::Command {
            command,
            args,
            env: worktree.shell_env(),
        })
    }
}

zed::register_extension!(GaugeKotlin);
