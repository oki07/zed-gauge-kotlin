//! The Gauge for Kotlin extension: starts the helper as the language server
//! of Gauge specification and concept files, with the Gauge executable and
//! the Gauge home the user's settings name, if any.

use zed_extension_api::{self as zed, LanguageServerId, Result, Worktree, settings::LspSettings};

const HELPER: &str = "gauge-kotlin-helper";
const INSTALL: &str = "cargo install --locked --config net.git-fetch-with-cli=true \
                       --git https://github.com/oki07/zed-gauge-kotlin gauge-kotlin-helper";

/// Where the helper finds the shell's GAUGE_HOME (empty for none) when
/// GAUGE_HOME is the one the settings name.
const SHELL_GAUGE_HOME: &str = "GAUGE_KOTLIN_SHELL_GAUGE_HOME";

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
        // `"lsp": {"gauge": {"settings": {"gauge_path": "...", "gauge_home":
        // "..."}}}`; an empty value counts as none.
        let settings = LspSettings::for_worktree(language_server_id.as_ref(), worktree)?.settings;
        let setting = |key: &str| {
            settings
                .as_ref()
                .and_then(|settings| settings.get(key)?.as_str())
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        let mut args = vec!["lsp".to_string()];
        // Without it the helper takes `gauge` on PATH. The helper reads a
        // leading `~` in it.
        if let Some(gauge) = setting("gauge_path") {
            args.extend(["--gauge".to_string(), gauge]);
        }
        let mut env = worktree.shell_env();
        // The helper, and every Gauge it starts, takes the Gauge home from
        // GAUGE_HOME; without the setting, the shell's, else `~/.gauge`.
        // The helper reads a leading `~` in the setting, and takes the
        // shell's, kept beside it, when the setting names no folder.
        if let Some(gauge_home) = setting("gauge_home") {
            let shell = env
                .iter()
                .find(|(name, _)| name == "GAUGE_HOME")
                .map(|(_, value)| value.clone())
                .unwrap_or_default();
            env.retain(|(name, _)| name != "GAUGE_HOME" && name != SHELL_GAUGE_HOME);
            env.push(("GAUGE_HOME".to_string(), gauge_home));
            env.push((SHELL_GAUGE_HOME.to_string(), shell));
        }
        Ok(zed::Command { command, args, env })
    }
}

zed::register_extension!(GaugeKotlin);
