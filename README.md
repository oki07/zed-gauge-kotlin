# Gauge for Kotlin

A [Zed](https://zed.dev/) extension for [Gauge](https://gauge.org/)
projects whose steps are written in Kotlin.

It gives specification (`.spec`) and concept (`.cpt`) files their own
languages, "Gauge Specification" and "Gauge Concept", and starts Gauge's
language server (`gauge daemon --lsp`) for them through a small native
helper, `gauge-kotlin-helper`.

## Install

You need Zed, Gauge (`gauge` on the `PATH` your login shell sets), Rust
installed with rustup, and git access to the two repositories this
extension is built from: this one and
[tree-sitter-gauge](https://github.com/oki07/tree-sitter-gauge). Both are
private, so git must be able to fetch them with your credentials (for
example after `gh auth setup-git`).

1. Install the helper:

   ```sh
   cargo install --locked --config net.git-fetch-with-cli=true \
       --git https://github.com/oki07/zed-gauge-kotlin gauge-kotlin-helper
   ```

   `net.git-fetch-with-cli` makes Cargo fetch with git itself, and so with
   your git credentials; without it Cargo cannot fetch a private
   repository. Run the same command again to update the helper.

   Cargo puts it in `~/.cargo/bin`. Zed finds it on the `PATH` your login
   shell sets for the project directory, also when Zed is started from the
   Dock, so `~/.cargo/bin` must be on that `PATH` (rustup's installer adds
   it). The helper finds `gauge` the same way.

2. Clone this repository, then in Zed run `zed: install dev extension` and
   choose the clone. Zed compiles the extension and fetches the grammar from
   tree-sitter-gauge at the revision named in `extension.toml`, with your
   git credentials.

3. Open a Gauge project. Zed asks whether to trust it ("Unrecognized
   Project"); choose "Trust and Continue". Zed starts language servers,
   Gauge's included, only in trusted projects.

No settings are needed.

## The helper's log

The helper writes `logs/gauge-kotlin-helper.log` in the project directory,
next to Gauge's own logs (Gauge's project template already keeps `logs/`
out of git). Each line holds the time in UTC, the helper's process id, and
an event or a message with its direction: `zed -> gauge` or
`gauge -> zed`.

## Development

- `extension.toml`, `languages/` and `src/` are the extension, compiled by
  Zed for `wasm32-wasip2`: `cargo build --release --target wasm32-wasip2`.
- `helper/` is the helper: `cd helper && cargo test`.
