# Code Signing Policy

This project uses [SignPath](https://signpath.io) to sign its Windows release artifacts. Code signing is provided by the SignPath Foundation for open-source projects, and signed binaries will show **SignPath Foundation** as the publisher.

## Roles

- **Author / committer**: Aenvo (project maintainer) writes and commits the code.
- **Reviewer**: Aenvo reviews all changes merged into `main`. External contributions arrive as pull requests and are reviewed by the maintainer before merging; changes affecting security-sensitive code paths (file access scoping, token handling, command execution, approvals) receive an additional review pass before release.
- **Approver**: Aenvo approves each release and each signing request. No release is signed without the maintainer's explicit approval.

## What gets signed

Only artifacts built by this repository's GitHub Actions release workflow from tagged commits on `main` are submitted for signing:

- `MuseLink-<version>-windows-x64-setup.exe` (Windows NSIS installer)

Windows portable archives and Linux packages are distributed without platform code signatures. Both macOS Universal formats contain an ad hoc signed app without Developer ID or Apple notarization. Gatekeeper may prevent launch. Updates on macOS are manual downloads only. Release checksums (`SHA256SUMS.txt`) and Minisign signatures for the in-app updater continue to be published alongside every release.

## Build integrity

- Release builds run exclusively in GitHub Actions (`.github/workflows/release.yml`) from the public source in this repository. Locally built binaries are never signed or distributed as releases.
- Build provenance attestation is generated for releases (see the release workflow).
- Signing requests are submitted only for artifacts produced by a successful, fully green release workflow run.

## Security disclosure

MuseLink is a local bridge that lets the Muse AI assistant access user-authorized files and, optionally, run commands on the user's own computer. This functionality is intentional, documented, and gated:

- File access is limited to folders the user explicitly authorizes, scoped per access token.
- On macOS, external and mounted network volumes require explicit file grants. Disconnects keep the configuration. A changed directory or mount identity requires renewed confirmation. These volumes are excluded from command workspaces.
- Command execution is off by default. Windows, Linux, and macOS use a native write-restricted sandbox by default. Requests outside the sandbox require explicit approval or a valid, time-limited full-access grant for that token. Approvals can be managed locally or from a paired remote console.
- An unavailable sandbox blocks command execution. A sandbox launch failure can trigger a fresh capability check without replaying the command. Recovery preserves the user's preference and does not restore revoked grants.
- Access tokens are stored hash-only on disk and can be revoked per token.
- The tool does not bypass any operating-system security mechanism; it runs with the user's own privileges and requires the user's local approval for sensitive actions.

## Account security

- Multi-factor authentication is enabled on the maintainer's GitHub account and on the SignPath account used for signing requests.
- Repository and signing credentials are never shared; signing is performed through SignPath's service, and no private signing keys are stored in this repository or on maintainer machines.

## Privacy

MuseLink does not collect telemetry. Signing does not change this: signed artifacts contain no additional tracking.
