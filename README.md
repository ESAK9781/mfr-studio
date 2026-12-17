# MFR Studio

Write Air Force Memorandums for Record and Official Memorandums that follow
**AFH 33-337, *The Tongue and Quill*** — with the formatting done for you, compliance checks as you
type, PDF/Word export, and CAC/PIV signing.

**[Download or use it in your browser →](https://esak9781.github.io/mfr-studio/)**

| Platform | Download |
| --- | --- |
| macOS 13+ (Apple silicon + Intel) | [MFR-Studio-macos-universal.zip](https://github.com/ESAK9781/mfr-studio/releases/latest/download/MFR-Studio-macos-universal.zip) |
| Windows 10/11 (x64) | [MFR-Studio-windows-x64.zip](https://github.com/ESAK9781/mfr-studio/releases/latest/download/MFR-Studio-windows-x64.zip) |
| Linux (x64, X11/Wayland) | [MFR-Studio-linux-x64.tar.gz](https://github.com/ESAK9781/mfr-studio/releases/latest/download/MFR-Studio-linux-x64.tar.gz) |
| Browser | [esak9781.github.io/mfr-studio/app](https://esak9781.github.io/mfr-studio/app/) |

The desktop apps update themselves: they check GitHub Releases every few hours, verify the
download's minisign signature, install it, and offer a restart (Settings → Updates).

> MFR Studio is an independent open-source project. It is not an official Department of the Air
> Force product and is not endorsed by the U.S. Air Force, U.S. Space Force or DoD.

## Building

```bash
cargo run -p mfr-app                 # desktop app
scripts/build_web.sh --serve         # browser version on http://localhost:8080
scripts/bundle_macos.sh              # macOS .app bundle
cargo test --workspace
```

Linux needs the GPUI build dependencies (`libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev
libx11-xcb-dev libfontconfig-dev libvulkan-dev`, see `.github/workflows/release.yml`).

Architecture, AFH 33-337 rules and contributor notes are in [`SPEC.md`](SPEC.md) and
[`AGENTS.md`](AGENTS.md).

## Releasing

1. Bump `version` in the root `Cargo.toml` and commit.
2. `git tag vX.Y.Z && git push origin main vX.Y.Z`

`.github/workflows/release.yml` builds and signs the three desktop apps, publishes the release,
and redeploys the website (`site/` + the browser build at `/app/`) through
`.github/workflows/pages.yml`. Update signing uses the `MINISIGN_SECRET_KEY` repository secret;
its public half is compiled into `crates/mfr-app/src/updater.rs`.

## License

Code: MIT or Apache-2.0, at your option. Bundled fonts (`assets/fonts/`) keep their own licenses
(SIL OFL 1.1 for Liberation and IBM Plex, the Bitstream Vera license for DejaVu).
