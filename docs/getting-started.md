# Getting Started

Two ways in: a colony on your profile README, and the command line. Each stands
alone.

## On Your Profile README

GitHub shows the README of the repository named after your username, such as
`octocat/octocat`, on your profile page. If you don't have one yet, create a
public repository with exactly your username as its name and tick "Add a README
file". To give it a colony that redraws every day:

1. **Add the workflow.** Copy
   [examples/profile-workflow.yml](../examples/profile-workflow.yml) into that
   repository as `.github/workflows/oss-cells.yml`. On github.com: open the
   repository, choose Add file, then Create new file, type
   `.github/workflows/oss-cells.yml` as the name, paste the example, and commit.

2. **Embed the colony** in the repository's `README.md`, wherever you want it:

   ```html
   <img src="cells/cells.gif" width="256" alt="Open-source projects I contribute to" />
   ```

   The GIF is drawn at exactly twice its pixel-art size, so `width="256"` shows
   it sharp, without blurring.

3. **Run it once.** Open the repository's Actions tab, choose oss-cells, then
   Run workflow, so the first colony appears without waiting for the night.
   After a minute or two the workflow commits `cells/cells.gif` and your profile
   shows it.

That is the whole setup: no token to create, no secret to store, nothing to
install. The workflow uses the token GitHub gives every run.

From then on the workflow runs every day at 00:35 UTC, and again whenever the
workflow file changes. Its `oss-cells` step is this repository's Action. It
collects your public contributions and the projects' logos, and renders
`cells.gif` into `cells/`. The Action never commits. The workflow's last step
commits `cells/cells.gif` only when it changed, so a day that adds no new
project and changes no cell's size adds no commit.

### Next to Your Koi

The colony is the same size as a default [git-koi](https://github.com/yalongwastaken/git-koi)
koi, so the two sit side by side:

```html
<p align="center">
  <img src="koi/koi.gif" width="256" alt="My koi" />
  <img src="cells/cells.gif" width="256" alt="Open-source projects I contribute to" />
</p>
```

The two workflows can live in the same repository. The colony's runs 15 minutes
after the koi's, and it rebases before pushing, so they don't trip over each
other.

### Options

Set these under `with:` in the workflow's `oss-cells` step. Pushing the change
runs the workflow and redraws the colony.

| Input        | Default              | Meaning                                                      |
| ------------ | -------------------- | ------------------------------------------------------------ |
| `login`      | The repository owner | Account whose contributions to draw                          |
| `max-cells`  | `12`                 | Most cells to draw, `1` through `16`                         |
| `output-dir` | `cells`              | Folder, relative to the workspace, that receives `cells.gif` |
| `token`      | The built-in token   | Token for reading public data; keep the default              |

If you change `output-dir`, change the commit step's path and the README image
to match.

Keep `token` at its default. The Action's process holds whatever token the
workflow passes it, so the token bounds what a compromised release could do. The
built-in token reaches only the profile repository, for one job, with the
workflow's permissions; a personal access token would hand over everything it
can reach.

The example uses `exdsgift/oss-cells@v0`. Each way of referencing the Action
fixes something different:

- `@v0` runs whichever release `v0` points to, and it moves to each compatible
  release. Only the repository's admin can move it.
- A full release tag such as `@v0.1.0` chooses when you update.
- A full commit hash fixes `action.yml` and the version it downloads.

Whichever you choose, the Action runs a binary only if GitHub's attestation
shows this repository's release workflow built it from the version's tag, so a
binary uploaded by hand, or replaced together with its checksum, fails.

### What Gets Drawn

- **Which projects.** Your commits, pull requests, issues, and reviews in public
  repositories, summed over every year since your account was created and
  grouped by the repository's owner. Your own repositories and private
  repositories are left out. The owners you contributed to most get a cell, up
  to `max-cells`.
- **How big.** A cell's size follows your contributions to that owner on a log
  scale, between a minimum and a maximum, so one huge project doesn't dwarf the
  rest.
- **Which logo.** The icon of the project's website, an SVG when there is one:
  first the homepage of your most contributed repository of that owner, then
  the owner's own website. A website on a platform, such as X, LinkedIn,
  YouTube, a code host, or a package registry, is skipped, since its icon is the
  platform's. Without a usable icon, the owner's GitHub avatar. GitHub's default
  identicon becomes a two-letter monogram instead.
- **Which colours.** Each cell takes its colours from its logo: the logo's brand
  colour becomes a pixel-art ramp, shaded like a koi's body. All cells share one
  palette of at most 255 colours, so more cells leave fewer colours for each
  logo.
- **The GIF.** 512 by 512 pixels, 120 frames, a seamless 8-second loop at 15
  frames per second, and a transparent background that suits GitHub's light
  and dark themes. The same contributions always draw the same colony.

A colony fills more of its frame than a koi does, so its GIF weighs more, about
2.6 MB for ten cells and 3.7 MB for sixteen, against a koi's 0.6 MB.

GitHub pauses scheduled workflows in a public repository after 60 days without
activity such as a push. A colony changes only when your contributions do, so
on its own it may add no commit for weeks and its schedule can pause; a koi in
the same repository keeps it active. A paused schedule does not resume by
itself: re-enable it from the Actions tab or with
`gh workflow enable oss-cells.yml`.

## From the Command Line

Install one of two ways. With Rust at or above the `rust-version` in
[Cargo.toml](../Cargo.toml):

```sh
cargo install --git https://github.com/exdsgift/oss-cells --locked
```

Or download the archive for your platform from the
[releases page](https://github.com/exdsgift/oss-cells/releases), a `.tar.gz`
for Linux and macOS or a `.zip` for Windows. Each archive has a `.sha256` file
beside it; check the download with `shasum -a 256 -c` on macOS, `sha256sum -c`
on Linux, or `certutil -hashfile` on Windows, then put `oss-cells` on your
`PATH`. macOS may refuse to open a binary it downloaded;
`xattr -d com.apple.quarantine oss-cells` clears that flag.

Each archive also has a `.sigstore.json` attestation, which proves this
repository's release workflow built the archive from the version's tag; the
checksum cannot. Check it with the archive's name and version in place of
`ARCHIVE` and `VERSION`:

```sh
gh attestation verify ARCHIVE --bundle ARCHIVE.sigstore.json \
  --repo exdsgift/oss-cells \
  --signer-workflow exdsgift/oss-cells/.github/workflows/release.yml \
  --source-ref refs/tags/vVERSION --deny-self-hosted-runners
```

Collection goes through the [GitHub CLI](https://cli.github.com), so install it
and sign in once with `gh auth login`; the logos come through `curl`. Then:

```sh
oss-cells collect octocat --output snapshot
oss-cells render snapshot --output-dir cells
```

`collect` writes `snapshot/snapshot.json`, the owners with their contribution
counts, and the logos of the 16 owners with the most into `snapshot/logos/`.
Each run replaces the folder whole, once collection succeeds, and refuses a
folder that holds anything else, so give it a folder of its own. Between runs
you can edit the snapshot or swap a logo by hand, and `render` draws what you
left. `render` writes
`cells/cells.gif`, replacing it only once the new one is complete, and reads
nothing from the network. `--max-cells N` draws up to `N` cells, `1` through
`16`, 12 by default. In GitHub Actions, `GH_TOKEN` set to the workflow's token
is enough for `collect`.

If you belong to an organisation that enforces SAML single sign-on, authorise
your `gh` token for it first. Otherwise GitHub hides your contributions to that
organisation from the token and its cell is missing.

Both commands print errors to standard error and exit 1; invalid usage exits 2.
`oss-cells --help` prints the full usage and `oss-cells --version` the version.
