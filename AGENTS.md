# For coding agents

Read [CONTRIBUTING.md](CONTRIBUTING.md) first; its safety rules count for you too.

- Check your work with `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`. For the other system:
  `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc` works on Linux too (after `rustup target add`).
- Try the window only with `scripts/try-in-sandbox.sh --demo <new folder> <folder with the programs>`. A copy started
  directly changes the power settings of the real PC, and may be the one the user relies on.
- Never edit the app's journal, state or settings files by hand. Use `nocturnal-agents-ctl` ([commands](docs/CLI.md)): first with
  `--dry-run`, then with `--yes`.
- `docs/CLI.md` and `docs/CLI-windows.md` are made from `crates/ctl/src/help.rs`.
