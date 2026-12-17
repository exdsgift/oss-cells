# Changelog

Notable changes to this project are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project
follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.1] - 2026-12-18

### Fixed

- The Action now installs on Windows runners, whose Git Bash no longer has
  `unzip`: it unpacks the release zip with 7-Zip instead.

## [0.1.0] - 2026-12-18

### Added

First release:

- `oss-cells collect LOGIN --output DIR`, which reads an account's public
  contributions (commits, pull requests, issues, and reviews, over every
  calendar year since the account was created) through the GitHub CLI, groups
  them by repository owner, leaving out the account's own and private
  repositories, and writes `DIR/snapshot.json`. `DIR` is replaced whole once
  collection succeeds.
- Logos for the 16 owners with the most contributions in `DIR/logos/`: the
  project's website icon, SVG first, then the largest raster icon, falling back
  to the owner's GitHub avatar, with GitHub's default identicon drawn as a pixel
  monogram. Websites on platforms such as X or a package registry are skipped,
  and an icon is kept only if `render` can draw it.
- `oss-cells render DIR --output-dir OUT [--max-cells N]`, which draws one cell
  per owner, sized on a log scale and coloured from its logo, into
  `OUT/cells.gif`: 512 by 512, 120 frames, a seamless 8-second loop at 15 fps,
  a transparent background, and at most 255 colours. `N` is 12 by default, 1
  through 16.
- A GitHub Action that downloads the release binary matching its version,
  verifies its build-provenance attestation, and runs both commands in a profile
  repository's workflow, with an example daily workflow.
- Release archives for Linux and macOS on x86_64 and aarch64, and Windows on
  x86_64, each with a SHA-256 checksum and a Sigstore attestation bundle.

[Unreleased]: https://github.com/exdsgift/oss-cells/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/exdsgift/oss-cells/releases/tag/v0.1.1
[0.1.0]: https://github.com/exdsgift/oss-cells/releases/tag/v0.1.0
