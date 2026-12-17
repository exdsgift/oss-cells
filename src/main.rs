//! oss-cells: draw the open-source projects a GitHub account contributes to as a living pixel-art
//! colony, a looping GIF for a profile README.

mod collect;
mod logo;
mod render;

use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{env, fs};

/// The usage text, with the renderer's numbers filled in.
fn usage() -> String {
    let side = render::SIDE;
    format!(
        "Usage: oss-cells collect LOGIN --output DIR
       oss-cells render DIR --output-dir OUT [--max-cells N]
       oss-cells --help | --version

collect  Writes LOGIN's public contributions to other accounts' repositories, summed per owner
         over every year since the account was created, to DIR/snapshot.json, and the logos of
         the {max} owners with the most to DIR/logos/. DIR is replaced only once collection
         succeeds. Needs an authenticated GitHub CLI (in GitHub Actions, set GH_TOKEN to
         github.token) and curl.
render   Draws the N owners with the most contributions in a collected DIR into OUT/cells.gif:
         {side}x{side}, {frames} frames, a seamless {seconds} s loop. N is {default} unless
         --max-cells gives 1 through {max}. Reads nothing from the network. The file is replaced
         only once it is complete.

Errors go to stderr and exit 1; invalid usage exits 2.
Example: oss-cells collect octocat --output snapshot && oss-cells render snapshot --output-dir cells",
        max = render::MAX_CELLS,
        frames = render::FRAMES,
        seconds = render::FRAMES / render::FPS,
        default = render::DEFAULT_MAX_CELLS,
    )
}

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let texts: Vec<Option<&str>> = args.iter().map(|a| a.to_str()).collect();
    let result = match texts.as_slice() {
        [Some("--help" | "-h")] | [Some("collect" | "render"), Some("--help" | "-h")] => {
            println!("{}", usage());
            return ExitCode::SUCCESS;
        }
        [Some("--version" | "-V")] => {
            println!("oss-cells {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        [Some("collect"), Some(login), Some("--output"), _]
            if is_operand(&args[1]) && !args[3].is_empty() =>
        {
            run_collect(login, Path::new(&args[3]))
        }
        [Some("render"), ..] if args.len() > 1 && is_operand(&args[1]) => {
            match parse_render_options(&args[2..]) {
                Some((out, max_cells)) => run_render(Path::new(&args[1]), &out, max_cells),
                None => return usage_error(),
            }
        }
        _ => return usage_error(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("oss-cells: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Prints the usage to standard error and exits 2.
fn usage_error() -> ExitCode {
    eprintln!("{}", usage());
    ExitCode::from(2)
}

/// Whether an argument is a value rather than an option: not empty and not starting with `-`.
fn is_operand(arg: &OsStr) -> bool {
    !arg.is_empty() && !arg.to_string_lossy().starts_with('-')
}

/// `render`'s options after its DIR: the output folder and the most cells to draw. Each option
/// may come once, in any order; None for anything else.
fn parse_render_options(args: &[OsString]) -> Option<(PathBuf, usize)> {
    let (mut out, mut max_cells) = (None, None);
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            return None;
        };
        match flag.to_str()? {
            "--output-dir" if out.is_none() && !value.is_empty() => {
                out = Some(PathBuf::from(value));
            }
            "--max-cells" if max_cells.is_none() => {
                let n: usize = value.to_str()?.parse().ok()?;
                max_cells = Some(n).filter(|n| (1..=render::MAX_CELLS).contains(n));
                max_cells?;
            }
            _ => return None,
        }
    }
    Some((out?, max_cells.unwrap_or(render::DEFAULT_MAX_CELLS)))
}

/// Collects `login`'s contributions and logos into `out`.
fn run_collect(login: &str, out: &Path) -> Result<(), Box<dyn Error>> {
    Ok(collect::collect(login, out)?)
}

/// Draws the colony collected in `dir` into `out/cells.gif`, replacing the file only once the new
/// one is written in full.
fn run_render(dir: &Path, out: &Path, max_cells: usize) -> Result<(), Box<dyn Error>> {
    let snapshot_path = dir.join("snapshot.json");
    let text = fs::read_to_string(&snapshot_path)
        .map_err(|e| format!("cannot read {}: {e}", snapshot_path.display()))?;
    let snapshot: collect::Snapshot = serde_json::from_str(&text)
        .map_err(|e| format!("{} is not a snapshot: {e}", snapshot_path.display()))?;
    let colony = render::Colony::load(&snapshot, dir, max_cells)?;
    let gif = render::encode(&colony)?;
    fs::create_dir_all(out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let (partial, dest) = (out.join(".cells.gif.tmp"), out.join("cells.gif"));
    fs::write(&partial, gif).map_err(|e| format!("cannot write {}: {e}", partial.display()))?;
    fs::rename(&partial, &dest).map_err(|e| format!("cannot replace {}: {e}", dest.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(args: &[&str]) -> Option<(PathBuf, usize)> {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        parse_render_options(&args)
    }

    #[test]
    fn render_options_come_in_any_order_once_each() {
        assert_eq!(
            options(&["--max-cells", "5", "--output-dir", "out"]),
            Some((PathBuf::from("out"), 5))
        );
        assert_eq!(
            options(&["--output-dir", "out"]),
            Some((PathBuf::from("out"), render::DEFAULT_MAX_CELLS))
        );
        assert_eq!(options(&["--output-dir", "a", "--output-dir", "b"]), None);
        assert_eq!(
            options(&["--max-cells", "3"]),
            None,
            "the output folder is required"
        );
        assert_eq!(options(&["--output-dir", ""]), None);
        assert_eq!(options(&["--output-dir"]), None);
        assert_eq!(options(&["--output-dir", "out", "--size", "3"]), None);
    }

    #[test]
    fn max_cells_must_be_one_through_sixteen() {
        assert_eq!(options(&["--output-dir", "o", "--max-cells", "0"]), None);
        assert_eq!(options(&["--output-dir", "o", "--max-cells", "17"]), None);
        assert_eq!(options(&["--output-dir", "o", "--max-cells", "x"]), None);
        assert_eq!(
            options(&["--output-dir", "o", "--max-cells", "16"]),
            Some((PathBuf::from("o"), 16))
        );
    }
}
