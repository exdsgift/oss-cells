# oss-cells

oss-cells draws the open-source projects a GitHub account contributes to as a
living pixel-art colony. Each cell is one project's owner, an organisation or a
user, grown by your contributions to its public repositories and coloured from
its real logo, which sits crisp inside a wobbling nucleus. The cells breathe,
drift, and fuse with their neighbours. A daily workflow puts the colony on a
profile README as a looping GIF, made to sit next to a
[git-koi](https://github.com/yalongwastaken/git-koi) koi, and the same tool runs
from the command line.

<p align="center">
  <img src="docs/cells.gif" width="256" alt="An example colony of sixteen AI projects, each cell coloured from its logo" />
  <br />
  <sub>An example colony: sixteen well-known AI projects, five of them trending
  on GitHub in December 2026, with sample contribution counts from 1 to 500.</sub>
</p>

## Repository Structure

```text
.
├── .github/      CI, the release and end-to-end workflows, and Dependabot
├── docs/         the getting-started guide and the sample colony
├── examples/     the profile workflow to copy
├── src/          the oss-cells command: collect, logos, and the renderer
└── action.yml    the GitHub Action
```

## Usage

### Requirements

- For a colony on your profile README: a GitHub account. The Action runs in
  your profile repository's workflow with its built-in token; there is nothing
  to install and no secret to set.
- For the command line: a binary from the
  [releases page](https://github.com/exdsgift/oss-cells/releases), or Rust at
  or above the `rust-version` in [Cargo.toml](Cargo.toml), plus the
  [GitHub CLI](https://cli.github.com), authenticated, and `curl`.

[docs/getting-started.md](docs/getting-started.md) walks through both: the
three-step setup on your profile, every option, and the command line.

## Credits

The architecture and the packaging, a composite Action that downloads and
verifies an attested release binary, the release workflow, and the profile
workflow, are modelled on [git-koi](https://github.com/yalongwastaken/git-koi)
by Anthony Yalong, released under the MIT License.

## Author

**Gabriele Durante**

- GitHub: [@exdsgift](https://github.com/exdsgift)

## License

MIT. See [LICENSE](LICENSE).
