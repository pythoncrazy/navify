# Develop Navify

Install the [build dependencies](../README.md#build-from-source). Use `cargo run` for development or `cargo run --release` to test the optimized build.
The [Cargo configuration](../.cargo/config.toml) uses `tiny-skia` for UI tests and `rust-lld` on Windows.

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
cargo test --locked --workspace
prek run --all-files
```

## Server tests

The default test run skips tests that need a server. Use a separate local library for tests that change data.

- Read-only tests: set `NAVIDROME_HOST`, `NAVIDROME_USERNAME`, and `NAVIDROME_PASSWORD` in `.env`. See [.env.example](../.env.example).
- Local tests: set `NAVIFY_TEST_LOCAL_URL`, `NAVIFY_TEST_LOCAL_USERNAME`, and `NAVIFY_TEST_LOCAL_PASSWORD` in the environment.
- Linux audio tests: run `export ALSA_CONFIG_PATH="$PWD/crates/audio/tests/null.conf"` from the repository root.
- Long seek test: install FFmpeg with libvorbis. The test generates six minutes of audio in memory.

Run `cargo test --locked --workspace -- --include-ignored` with both servers available.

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
