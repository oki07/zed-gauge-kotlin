//! The Gauge for Kotlin extension: starts the helper as the language server
//! of Gauge specification and concept files, with the Gauge executable and
//! the Gauge home the user's settings name, if any; debugs the run tasks
//! through the helper, with the Kotlin debug adapter as the JVM debugger;
//! and has Zed's JSON language server check a Gauge project's
//! `manifest.json`.

use std::fs;

use zed_extension_api::{
    self as zed, DebugAdapterBinary, DebugConfig, DebugScenario, DebugTaskDefinition,
    LanguageServerId, Result, StartDebuggingRequestArguments,
    StartDebuggingRequestArgumentsRequest, TaskTemplate, Worktree, serde_json,
    settings::LspSettings,
};

const HELPER: &str = "gauge-kotlin-helper";
/// What Zed shows when the helper is not on PATH: how to install it from
/// source, and from a prebuilt package.
const MISSING: &str = "gauge-kotlin-helper was not found on PATH. Install it with: \
                       cargo install --locked --config net.git-fetch-with-cli=true \
                       --git https://github.com/oki07/zed-gauge-kotlin gauge-kotlin-helper; \
                       or, from a prebuilt package, with its install.sh";

/// Where the helper finds the shell's GAUGE_HOME (empty for none) when
/// GAUGE_HOME is the one the settings name.
const SHELL_GAUGE_HOME: &str = "GAUGE_KOTLIN_SHELL_GAUGE_HOME";

/// The debug adapter of Gauge's runs, which the specification language
/// names as its debugger.
const ADAPTER: &str = "Gauge";

/// The release of the Kotlin debug adapter (github.com/fwcd/kotlin-debug-adapter)
/// that debugs the runner's JVM.
const KOTLIN_DEBUG_ADAPTER: &str = "0.4.4";

/// Zed's own JSON language server, which checks a Gauge project's
/// `manifest.json` against the schema below.
const JSON_SERVER: &str = "json-language-server";

/// The schema of Gauge's `manifest.json`: `Language` (a string) required,
/// `Plugins` (strings). It is `resources/schemas/gauge-1.0.json` of JetBrains'
/// Gauge plugin for IntelliJ (github.com/JetBrains/intellij-plugins, Apache
/// License 2.0), unchanged.
const MANIFEST_SCHEMA: &str = include_str!("manifest-schema.json");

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
        let command = worktree.which(HELPER).ok_or_else(|| MISSING.to_string())?;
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

    /// The manifest schema for Zed's JSON language server, attached to the
    /// `manifest.json` at the root of the folder Zed opened when that folder
    /// also holds `specs`, as JetBrains' Gauge plugin attaches it; never to
    /// a web app's `manifest.json`.
    fn language_server_additional_workspace_configuration(
        &mut self,
        _language_server_id: &LanguageServerId,
        target_language_server_id: &LanguageServerId,
        worktree: &Worktree,
    ) -> Result<Option<serde_json::Value>> {
        if target_language_server_id.as_ref() != JSON_SERVER
            || !names_an_entry(&worktree.read_text_file("specs"))
        {
            return Ok(None);
        }
        let schema: serde_json::Value =
            serde_json::from_str(MANIFEST_SCHEMA).map_err(|error| error.to_string())?;
        Ok(Some(serde_json::json!({
            "json": {
                "schemas": [{
                    "fileMatch": [file_match(&format!("{}/manifest.json", worktree.root_path()))],
                    "schema": schema,
                }]
            }
        })))
    }

    /// A run task of the specification (`gauge-kotlin-helper run ...`) as a
    /// debug task with its arguments, folder and environment. The task that
    /// runs in parallel has none, as a run is debugged in one stream, nor
    /// has one that runs the last run again (see [`run_arguments`]).
    fn dap_locator_create_scenario(
        &mut self,
        _locator_name: String,
        build_task: TaskTemplate,
        resolved_label: String,
        _debug_adapter_name: String,
    ) -> Option<DebugScenario> {
        let args = run_arguments(&build_task)?;
        let env: serde_json::Map<String, serde_json::Value> = build_task
            .env
            .into_iter()
            .map(|(name, value)| (name, value.into()))
            .collect();
        let mut config = serde_json::json!({
            "request": "launch",
            "args": args,
            "env": env,
        });
        if let Some(cwd) = build_task.cwd {
            config["cwd"] = cwd.into();
        }
        Some(DebugScenario {
            label: resolved_label,
            adapter: ADAPTER.to_string(),
            build: None,
            config: config.to_string(),
            tcp_connection: None,
        })
    }

    fn dap_request_kind(
        &mut self,
        _adapter_name: String,
        _config: serde_json::Value,
    ) -> Result<StartDebuggingRequestArgumentsRequest> {
        Ok(StartDebuggingRequestArgumentsRequest::Launch)
    }

    fn dap_config_to_scenario(&mut self, _config: DebugConfig) -> Result<DebugScenario> {
        Err(
            "Gauge debugs a run task: open a specification and choose one of its tasks \
             under Debug."
                .to_string(),
        )
    }

    /// The helper, which starts Gauge and passes the session through to the
    /// Kotlin debug adapter, downloaded into the extension's folder the
    /// first time.
    fn get_dap_binary(
        &mut self,
        _adapter_name: String,
        config: DebugTaskDefinition,
        _user_provided_debug_adapter_path: Option<String>,
        worktree: &Worktree,
    ) -> Result<DebugAdapterBinary> {
        let helper = worktree.which(HELPER).ok_or_else(|| MISSING.to_string())?;
        let adapter = kotlin_debug_adapter()?;
        // A task with no folder of its own starts in the project's, as a
        // run task in Zed's terminal does.
        let cwd = serde_json::from_str::<serde_json::Value>(&config.config)
            .map_err(|error| error.to_string())?
            .get("cwd")
            .and_then(serde_json::Value::as_str)
            .map_or_else(|| worktree.root_path(), str::to_string);
        Ok(DebugAdapterBinary {
            command: Some(helper),
            arguments: vec!["debug".to_string(), "--adapter".to_string(), adapter],
            envs: worktree.shell_env(),
            cwd: Some(cwd),
            connection: None,
            request_args: StartDebuggingRequestArguments {
                configuration: config.config,
                request: StartDebuggingRequestArgumentsRequest::Launch,
            },
        })
    }
}

/// Whether Zed's read of a path in the folder it opened found an entry
/// there. The extension interface lists no folder, but a folder fails to
/// read as text ("Failed to read file ...") where a path with nothing there
/// fails before ("no worktree entry ..."). Any other answer counts as
/// nothing there, so the schema is never attached on a guess.
fn names_an_entry(read: &Result<String, String>) -> bool {
    match read {
        Ok(_) => true,
        Err(error) => error.starts_with("Failed to read file"),
    }
}

/// A `fileMatch` pattern of the JSON language server for the file at this
/// absolute path. The server matches it against the file's URI with only
/// `#` and `?` encoded (`%23`, `%3F`), as a glob, so each glob character in
/// the path becomes `?`, which matches any one character, that one
/// included.
fn file_match(path: &str) -> String {
    path.chars()
        .map(|c| match c {
            '#' => "%23".to_string(),
            '?' => "%3F".to_string(),
            '*' | '[' | ']' | '{' | '}' | '\\' => "?".to_string(),
            c => c.to_string(),
        })
        .collect()
}

/// The arguments `gauge run` gets from a run task, or `None` for any other
/// task, for the one that runs in parallel, and for one that runs failures
/// or the last run again (`--failed`, `--repeat`): Gauge takes the last
/// run's options then, `--parallel` among them, and each stream's runner
/// would wait for a debugger on the same port.
fn run_arguments(task: &TaskTemplate) -> Option<Vec<String>> {
    let mut words = words(&task.command)?;
    words.extend(task.args.iter().cloned());
    match words.as_slice() {
        [helper, run, args @ ..]
            if helper == HELPER
                && run == "run"
                && !args.iter().any(|arg| {
                    matches!(
                        arg.as_str(),
                        "--parallel" | "-p" | "--failed" | "-f" | "--repeat"
                    )
                }) =>
        {
            Some(args.to_vec())
        }
        _ => None,
    }
}

/// The words of a command line as a shell splits it, with its quotes
/// removed and the variables in it left as they are, for Zed to fill in;
/// `None` when a quote is not closed.
fn words(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\n' => words.extend(word.take()),
            '\'' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\' | '$' | '`') => word.push(c),
                            c => word.extend(['\\', c]),
                        },
                        c => word.push(c),
                    }
                }
            }
            '\\' => word.get_or_insert_default().push(chars.next()?),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    Some(words)
}

/// The launcher of the Kotlin debug adapter, downloaded and unpacked into
/// the extension's folder when it is not there yet.
fn kotlin_debug_adapter() -> Result<String> {
    let folder = format!("kotlin-debug-adapter-{KOTLIN_DEBUG_ADAPTER}");
    let launcher = format!("{folder}/adapter/bin/kotlin-debug-adapter");
    if !fs::metadata(&launcher).is_ok_and(|file| file.is_file()) {
        let url = format!(
            "https://github.com/fwcd/kotlin-debug-adapter/releases/download/\
             {KOTLIN_DEBUG_ADAPTER}/adapter.zip"
        );
        zed::download_file(&url, &folder, zed::DownloadedFileType::Zip).map_err(|error| {
            format!("The Kotlin debug adapter could not be downloaded: {error}")
        })?;
        zed::make_file_executable(&launcher)?;
    }
    let here = std::env::current_dir().map_err(|error| error.to_string())?;
    Ok(here.join(launcher).to_string_lossy().into_owned())
}

zed::register_extension!(GaugeKotlin);

#[cfg(test)]
mod tests {
    use super::*;

    fn task(command: &str) -> TaskTemplate {
        TaskTemplate {
            label: String::new(),
            command: command.to_string(),
            args: Vec::new(),
            env: Vec::new(),
            cwd: None,
        }
    }

    #[test]
    fn a_run_task_gives_gauge_its_arguments_with_the_quotes_removed() {
        let args = |command: &str| run_arguments(&task(command));
        assert_eq!(
            args(r#"gauge-kotlin-helper run "$ZED_FILE:$ZED_ROW""#),
            Some(vec!["$ZED_FILE:$ZED_ROW".to_string()])
        );
        assert_eq!(args("gauge-kotlin-helper run"), Some(vec![]));
        assert_eq!(
            args(r#"gauge-kotlin-helper run --tags 'a & b' "x \"y\"" c\ d"#),
            Some(vec![
                "--tags".to_string(),
                "a & b".to_string(),
                r#"x "y""#.to_string(),
                "c d".to_string()
            ])
        );
    }

    #[test]
    fn a_folder_or_file_is_an_entry_and_nothing_there_is_none() {
        // The answers Zed gave for a `specs` folder and a missing path.
        let folder = Err("Failed to read file /Users/demo/project/specs".to_string());
        let missing = Err(r#"no worktree entry for path "specs""#.to_string());
        assert!(names_an_entry(&folder));
        assert!(names_an_entry(&Ok(String::new())));
        assert!(!names_an_entry(&missing));
        assert!(!names_an_entry(&Err("some other failure".to_string())));
    }

    #[test]
    fn the_file_match_takes_glob_characters_as_any_character_and_encodes_hash_and_question_mark() {
        assert_eq!(
            file_match("/Users/demo/project/manifest.json"),
            "/Users/demo/project/manifest.json"
        );
        assert_eq!(
            file_match("/Users/demo/[old] {a,b} *x*/manifest.json"),
            "/Users/demo/?old? ?a,b? ?x?/manifest.json"
        );
        assert_eq!(
            file_match("/Users/demo/#1 why?/manifest.json"),
            "/Users/demo/%231 why%3F/manifest.json"
        );
    }

    #[test]
    fn the_manifest_schema_requires_the_language_and_takes_plugins() {
        let schema: serde_json::Value = serde_json::from_str(MANIFEST_SCHEMA).unwrap();
        assert_eq!(schema["required"], serde_json::json!(["Language"]));
        assert_eq!(schema["properties"]["Language"]["type"], "string");
        assert_eq!(schema["properties"]["Plugins"]["items"]["type"], "string");
    }

    #[test]
    fn other_tasks_the_parallel_run_and_the_reruns_are_not_debugged() {
        let args = |command: &str| run_arguments(&task(command));
        assert_eq!(args("gauge-kotlin-helper run --parallel"), None);
        assert_eq!(args("gauge-kotlin-helper run -p specs"), None);
        assert_eq!(args("gauge-kotlin-helper run --failed"), None);
        assert_eq!(args("gauge-kotlin-helper run -f"), None);
        assert_eq!(args("gauge-kotlin-helper run --repeat"), None);
        assert_eq!(args(r#"gauge-kotlin-helper preview "$ZED_FILE""#), None);
        assert_eq!(args("gauge install spectacle --dir /"), None);
        assert_eq!(args(r#"gauge-kotlin-helper run "unclosed"#), None);
    }
}
