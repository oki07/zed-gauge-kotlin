# Installing Gauge for Kotlin from a prebuilt package

A prebuilt package is a zip, `gauge-kotlin-<commit>.zip`, named after the
commit of Gauge for Kotlin it was built from. It holds the built
extension; its helper, `gauge-kotlin-helper`, for macOS (Apple silicon
and Intel) and for Linux (x86_64 and aarch64, statically linked);
`install.sh`; this file; and `README.md`, the extension's manual.
Installing it needs neither Rust nor git: follow this file in place of
the manual's Install section, which builds both from source. You still
need Zed, Gauge and your project's JDK and build tool, as that section
says.

1. Unzip it, and in a terminal run its install script:

   ```sh
   sh gauge-kotlin-<commit>/install.sh
   ```

   The script puts the extension where Zed keeps the extensions it
   installs, in place of an earlier install:
   `~/Library/Application Support/Zed/extensions/installed/gauge-kotlin`
   on macOS, `~/.local/share/zed/extensions/installed/gauge-kotlin` on
   Linux (under `$XDG_DATA_HOME/zed` when `XDG_DATA_HOME` is set). It puts
   the helper for your system in `~/.local/bin`, in place of one there
   before. On macOS it removes from both the quarantine that a download
   gives them.

2. Zed finds the helper on the `PATH` your login shell sets for the
   project directory, also when Zed is not started from a terminal. The
   script asks your login shell which `gauge-kotlin-helper` it finds.
   When that is not the one it installed, the script says what to change:
   the line that puts `~/.local/bin` on the `PATH`, for your shell's
   startup file, or the other `gauge-kotlin-helper` that comes first,
   such as one installed with Cargo in `~/.cargo/bin`. When the status
   bar shows "Failed to run gauge. Click to show error." and the error
   under `gauge` in the language server menu (`lsp tool: toggle menu`)
   says that `gauge-kotlin-helper` was not found on PATH, this is what to
   change; that error names the install from source, which this package
   replaces.

3. If Zed is open, quit it and open it again.

Then open a Gauge project. Zed asks whether to trust it ("Unrecognized
Project"); choose "Trust and Continue". Zed starts language servers,
Gauge's included, only in trusted projects.

To update, install the newer package the same way. To install the
extension for a Zed started with `zed --user-data-dir <folder>`, give the
script the same option: `sh install.sh --user-data-dir <folder>`; the
helper still goes in `~/.local/bin`.

Zed checks its extension registry for updates of an extension installed
this way. Should an extension with this one's id, `gauge-kotlin`, appear
there with a higher version, Zed would replace this one with it; to keep
this one, add this to Zed's settings:

```json
"auto_update_extensions": { "gauge-kotlin": false }
```

To remove it, delete the extension's folder, the folder of what it
downloaded (the debugger), and the helper. On macOS:

```sh
rm -rf ~/Library/Application\ Support/Zed/extensions/installed/gauge-kotlin \
       ~/Library/Application\ Support/Zed/extensions/work/gauge-kotlin \
       ~/.local/bin/gauge-kotlin-helper
```

On Linux (with `$XDG_DATA_HOME/zed` in place of `~/.local/share/zed`
when `XDG_DATA_HOME` is set):

```sh
rm -rf ~/.local/share/zed/extensions/installed/gauge-kotlin \
       ~/.local/share/zed/extensions/work/gauge-kotlin \
       ~/.local/bin/gauge-kotlin-helper
```
