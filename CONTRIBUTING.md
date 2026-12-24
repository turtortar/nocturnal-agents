# Helping with Nocturnal Agents

**Something does not work?** Open an issue with your distribution, desktop, X11 or Wayland, and the output of
`nocturnal-agents-ctl self-test` and `nocturnal-agents-ctl status`. Reports from desktops that are not well tested yet (see the
[README](README.md)) help most, also when everything works.

**Want to change something?** By sending a change you agree that it is under the [MIT licence](LICENSE).

## Building and testing

```sh
cargo build --release
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

A test copy of the app that cannot change anything on your PC, on an invisible desktop, with invented agents:

```sh
scripts/try-in-sandbox.sh --demo /tmp/try-1 target/release
```

The first lines of that script say how to click in it and take pictures.

**Building the Windows version on Linux:** unpack [llvm-mingw](https://github.com/mstorsjo/llvm-mingw/releases) (the `ucrt` one), then

```sh
rustup target add x86_64-pc-windows-gnullvm
export PATH=<llvm-mingw>/bin:$PATH CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER=x86_64-w64-mingw32-clang
cargo build --release --target x86_64-pc-windows-gnullvm
packaging/package-windows.sh target/x86_64-pc-windows-gnullvm/release
```

The command line tool and most tests run under Wine. The window does not: Wine cannot compile all of its Direct3D shaders.

## How it is built

| Folder | What |
| --- | --- |
| `crates/core` | Everything that knows about the PC and the agents. `src/linux` is the Linux side; Windows calls lie beside the shared code. |
| `crates/app` | The window (egui). Slow work runs on other threads, so the window never waits for it. |
| `crates/ctl` | `nocturnal-agents-ctl`. Its help text is the source of `docs/CLI.md` and `docs/CLI-windows.md`. |
| `vendor/egui-wgpu` | A copy with one changed line, see its `src/lib.rs`. |
| `packaging`, `scripts` | Packages; tools for users and developers. |

After changing the help text, run `UPDATE_DOCS=1 cargo test -p nocturnal-agents-ctl`: it writes the two pages in `docs` again.

## Rules that keep a user's PC safe

1. **Write down first, then change.** Every change to the PC goes through the journal (`crates/core/src/changes.rs`) with its
   original value, so that the app, its helper after a crash, or the next login can undo it.
2. **Do not fight.** If someone else changed a setting after the app did, it stays as they left it.
3. **No network code.** Sockets are forbidden by `clippy.toml`, and a test fails if a networking library comes in.
4. **No secrets.** Key files are never read. Prompts and command output never go into logs or the command line tool's output.
5. **No crash on purpose.** `unwrap`, `expect` and `panic` are errors outside of tests.
6. **Cheap when idle.** The app runs all night: no loop without a pause, no program started where a file or a D-Bus call will do.

## Making a release

Raise `version` in `Cargo.toml`, run `cargo check` (it updates `Cargo.lock`), commit and push. Then start the workflow *release* on GitHub (Actions, release,
Run workflow). It builds the packages on Ubuntu 22.04 and on Windows and makes the drafts of two releases, for example `v0.2.0-linux` and `v0.2.0-windows`. Try the
packages, then publish both.
