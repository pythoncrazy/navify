# Develop Navify

Install the [build dependencies](../README.md#build-from-source). Use `cargo run` for development or `cargo run --release` to test the optimized build.
The [Cargo configuration](../.cargo/config.toml) sets `rust-lld` on Windows.

For faster local builds, you can install `sccache` (`cargo install --locked sccache`) and set `RUSTC_WRAPPER=sccache`.
On Linux, you can also install `mold` and set `RUSTFLAGS="-C link-arg=-fuse-ld=mold"`.

## Checks

Install the Git hooks once:

```sh
cargo install --locked prek
prek install
```

Run the [CI checks](../.github/workflows/ci.yml) before you commit:

```sh
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked -p iced_tiny_skia --all-targets -- -D warnings
cargo build --locked --bin navify --example logo
prek run --all-files
```

On Linux, run the desktop E2E suite on Xvfb and Weston:

```sh
/usr/bin/python3 tests/desktop.py target/debug/navify
/usr/bin/python3 tests/desktop.py target/debug/navify --wayland
```

The desktop suite uses the ALSA null device in [tests/null.conf](../tests/null.conf).

## Packages and releases

Use `cargo run --example logo` to update the logo files in `assets/`.
To build Linux packages locally, run:

```sh
cargo install --locked cargo-packager@0.11.8
cargo build --release --locked
cargo packager --release -f deb,pacman -o dist
```

Set the version in `Cargo.toml`. Push the matching tag, for example `v0.2.0`.
The [release workflow](../.github/workflows/release.yml) builds packages for five targets. Review the draft before publication.
