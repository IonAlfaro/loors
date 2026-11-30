# Release signing

Loors verifies updates in two independent ways:

1. **SHA-256 digest** published by GitHub for each release asset. This proves
   the download is intact, but not who published the release.
2. **Ed25519 update signature** (`<installer>.sig`). Builds that embed
   `LOORS_UPDATE_PUBKEY` refuse to install any update without a valid
   signature from the matching private key. A compromised GitHub account or
   token alone cannot ship a malicious update.

## One-time setup

Generate the key pair on a trusted machine, **outside the repository**
(OpenSSL 3, included with Git for Windows, macOS and Linux).

Bash (Git Bash, macOS, Linux):

```bash
mkdir -p ~/loors-keys
openssl genpkey -algorithm ed25519 -out ~/loors-keys/loors-update-signing.pem
openssl pkey -in ~/loors-keys/loors-update-signing.pem -pubout -outform DER | tail -c 32 | base64
```

Windows PowerShell (uses the OpenSSL bundled with Git for Windows):

```powershell
New-Item -ItemType Directory -Force "$HOME\loors-keys" | Out-Null
& "C:\Program Files\Git\usr\bin\openssl.exe" genpkey -algorithm ed25519 -out "$HOME\loors-keys\loors-update-signing.pem"
& "C:\Program Files\Git\usr\bin\openssl.exe" pkey -in "$HOME\loors-keys\loors-update-signing.pem" -pubout -outform DER -out "$HOME\loors-keys\pub.der"
[Convert]::ToBase64String(([IO.File]::ReadAllBytes("$HOME\loors-keys\pub.der"))[-32..-1])
```

Then, in the GitHub repository settings (**Settings → Secrets and variables → Actions**):

| Kind | Name | Value |
|---|---|---|
| Variable | `LOORS_UPDATE_PUBKEY` | The base64 line printed by the second command (44 characters) |
| Secret | `LOORS_UPDATE_SIGNING_KEY` | The full contents of `loors-update-signing.pem`, including the `BEGIN`/`END` lines |

Store an offline backup of `loors-update-signing.pem` and delete other copies.

**Do not lose or rotate this key casually.** Installed versions trust only the
public key they were built with. If the key is lost, those users must
reinstall manually from the website; if it leaks, rotate it and ship a release
signed with the old key that embeds the new public key.

## What the release workflow does

- `validate-tag` fails the release if the variable or secret is missing, or if
  the secret does not match the public key.
- Installers are built with `LOORS_UPDATE_PUBKEY` embedded.
- `finalize-release` downloads every installer from the draft release (after
  Authenticode signing on Windows, when SignPath is configured), signs each one
  with `openssl pkeyutl -sign -rawin`, uploads the `.sig` files and only then
  publishes the release.

## Local and development builds

Builds without `LOORS_UPDATE_PUBKEY` (for example `npm run tauri dev`) skip the
signature check and rely on the SHA-256 digest only. Release builds must always
embed the key.

## Platform code signing (separate from update signatures)

- **Windows:** set `SIGNPATH_API_TOKEN` and `SIGNPATH_ORG_ID` to sign installers
  with Authenticode and avoid SmartScreen warnings.
- **macOS:** Developer ID signing and notarization are not configured yet;
  without them Gatekeeper blocks the app on first launch.
