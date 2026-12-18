# Build hachistep

Clone the repository and run the commands below from its root.

```sh
git clone https://github.com/lumirth/hachistep.git
cd hachistep
```

The core and CLI need Rust 1.95 or newer and a native linker. The checkout
pins the toolchain in `rust-toolchain.toml`. After fetching the locked
dependencies, add `--offline` to build without a network connection.

## Build the core and CLI

```sh
cargo build --workspace --release --locked
```

The CLI is `target/release/hachistep`, or `hachistep.exe` on Windows.
[Run a firmware image](cli.md) or [embed the core](api.md) in another program.

The Python tools use Python 3.10 or newer. `uv run` selects the version
in `.python-version`. Desktop packaging has separate requirements.

## Build the desktop app

Install Rust and your platform's native development tools. On Windows,
include the Windows SDK. On Ubuntu 24.04, install the dependencies from
[the Linux setup script](../.github/install-linux.sh).

```sh
cargo build --manifest-path desktop/Cargo.toml -p hs-desktop --release --locked
```

Run `desktop/target/release/hs-desktop`, or `hs-desktop.exe` on Windows.
To boot from a specific EEPROM and reload firmware after each build,
use `--watch-firmware`.

```sh
cargo run --manifest-path desktop/Cargo.toml -p hs-desktop --release --locked -- \
	--firmware firmware.bin --eeprom alice.bin --watch-firmware
```

For file handling and keyboard controls, see [Use hachistep on the desktop](frontend.md).

### Package a desktop build

Use Python 3.11 or newer. Build the release desktop binary first.

On macOS, install the DMG builder in a virtual environment.

```sh
python3 -m venv .venv
.venv/bin/python -m pip install -r desktop/requirements-macos.txt
.venv/bin/python desktop/package.py --out out/desktop
```

On Windows, install [Inno Setup 6](https://jrsoftware.org/isinfo.php).
On Linux, set `HACHISTEP_LINUXDEPLOY` to the path of a
[linuxdeploy](https://github.com/linuxdeploy/linuxdeploy) AppImage.
Then run `python3 desktop/package.py --out out/desktop`.

For review builds, run the [Release workflow](../.github/workflows/release.yml)
manually for one platform or all three. CI also builds packages when packaging
inputs change. See [release signing and updates](distribution.md).

## Build for WebAssembly

```sh
rustup target add wasm32-wasip1
cargo build -p hs-cli --release --locked --target wasm32-wasip1
```

The executable is `target/wasm32-wasip1/release/hachistep.wasm`.
Install [Wasmtime](https://docs.wasmtime.dev/cli.html). Give the WASM path
to the [hachiware adapter](testing.md#check-hardware-behavior) to compare
native and WASI runs. The adapter grants access to the input files.

For a browser frontend, use `hs-core` with your own JavaScript bindings.

## Trace bus accesses

The normal build omits bus tracing. Build the CLI with `trace` and choose
a new trace file.

```sh
cargo build -p hs-cli --release --locked --features trace
mkdir -p out
./target/release/hachistep run --firmware firmware.bin --eeprom eeprom.bin \
	--milliseconds 100 --bus-trace --trace out/bus.txt --trace-limit 10000
```

Check `trace_complete` in the report before relying on `out/bus.txt`.
Rebuild without `trace` before measuring speed.

## Profile a session

On macOS, use the profiling build to retain symbols for the stack sampler.
Choose a new output directory for each sample.

```sh
cargo build -p hs-cli --profile profiling --locked
python3 tools/profile.py --runner target/profiling/hachistep \
	--firmware firmware.bin --eeprom eeprom.bin --out out/profile
```

Read `out/profile/sample.txt`. Add `--input inputs.csv` to replay a particular
session. Increase `--milliseconds` if the run ends before the sample does.

## Check a change

```sh
rustup component add rustfmt clippy
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
```

For desktop changes, repeat both Cargo checks with `--manifest-path desktop/Cargo.toml`
before the first `--` separator. [Choose tests for the change](testing.md).
