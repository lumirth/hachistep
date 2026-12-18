# Desktop releases and updates

The [Release workflow](../.github/workflows/release.yml) builds version tags
for macOS, Windows, and Linux. Publication waits for CI on the same commit
on `main`. The tagged copy of `docs/release.md` supplies the release notes.

## Downloads and update feeds

| Platform | Downloads | In-app update |
| --- | --- | --- |
| macOS | Signed and notarized DMG | DMG |
| Windows | Per-user installer and portable EXE | Portable EXE for both installations |
| Linux | AppImage and tarball | Same format as the running copy |

The installer stays out of `latest.json`. Older Windows versions identify
updates by extension and could replace the program with the installer.
The macOS Sparkle feed is `appcast-arm64.xml`. `SHA256SUMS` covers all five downloads.

## Signing configuration

The workflow reads signing credentials from GitHub Actions secrets.

| Purpose | Secrets | Variables |
| --- | --- | --- |
| macOS code signing | `APPLE_CERTIFICATE_P12`, `APPLE_CERTIFICATE_PASSWORD` | `HACHISTEP_SIGN_IDENTITY` |
| Notarization | `APPLE_API_KEY`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID` | |
| Update signatures | `SPARKLE_PRIVATE_KEY` | `HACHISTEP_UPDATE_KEY` |

## macOS dependency pin

The desktop pins an [AccessKit 0.26.3 backport](https://github.com/lumirth/accesskit/commit/e09cf84b8e0af7659423e5b91eed41c5ac2dd693).
It preserves AppKit's KVO subclasses during teardown. Without the fix, closing
a window after keyboard input can crash the app. [Issue #10](https://github.com/lumirth/hachistep/issues/10)
tracks the switch back to a published release.
