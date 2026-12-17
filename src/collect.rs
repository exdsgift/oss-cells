//! Snapshots of the repository owners an account contributes to, read from GitHub
//! through the GitHub CLI, with the leading owners' logos downloaded through curl. Only
//! public data is kept. Responses and pages are parsed by pure functions that the tests
//! feed, and the output directory is replaced in one step once the new one is complete.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use image::ImageFormat;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::logo;
use crate::render::MAX_CELLS;

/// One account's contributions grouped by repository owner, as in `snapshot.json`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Snapshot {
    /// The account whose contributions these are.
    pub login: String,
    /// The UTC date of collection, as `YYYY-MM-DD`.
    pub collected: String,
    /// One cell per owner, most contributions first, ties by owner.
    pub cells: Vec<Owner>,
}

/// An organization or user whose public repositories the account contributed to.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Owner {
    /// The owner's login as GitHub spells it.
    pub owner: String,
    /// The account's contributions to the owner's public repositories, summed.
    pub count: u32,
    /// The repositories as `owner/name`, most contributed first.
    pub repos: Vec<String>,
    /// The owner's logo, or `None` when none could be fetched. Logos are fetched only for
    /// the first `MAX_CELLS` owners, the most cells `render` can draw.
    pub logo: Option<Logo>,
}

/// A logo saved beside the snapshot.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Logo {
    /// The file's path relative to the snapshot directory, such as `logos/3.svg`.
    pub path: String,
    /// Where the file came from, which decides how `render` draws it.
    pub source: Source,
}

/// Where a logo came from.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// An icon declared by a repository homepage or the owner's website, drawn as a mark.
    Site,
    /// The owner's GitHub avatar, drawn as a photo.
    Avatar,
}

/// Why collection wrote no snapshot.
#[derive(Debug)]
pub enum CollectError {
    /// `gh` is not on `PATH`.
    GhMissing,
    /// `gh` ran and failed (authentication, rate limit, query error).
    GhFailed {
        /// The account being read.
        login: String,
        /// What `gh` printed.
        message: String,
    },
    /// GitHub has no user with this login.
    AccountNotFound(String),
    /// GitHub answered in a shape this version does not understand.
    BadResponse {
        /// The account being read.
        login: String,
        /// What was wrong with the answer.
        detail: String,
    },
    /// Writing, moving or removing part of the output failed.
    Io {
        /// The file or directory involved.
        path: PathBuf,
        /// What went wrong.
        error: io::Error,
    },
}

impl CollectError {
    /// An I/O error on `path`.
    fn io(path: &Path, error: io::Error) -> Self {
        Self::Io {
            path: path.to_owned(),
            error,
        }
    }
}

impl fmt::Display for CollectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GhMissing => f.write_str("gh not found; install it from https://cli.github.com"),
            Self::GhFailed { login, message } => {
                write!(f, "gh api failed while reading {login}: {message}")
            }
            Self::AccountNotFound(login) => write!(
                f,
                "GitHub has no user named {login}; check the login (an organization has no \
                 contributions of its own)"
            ),
            Self::BadResponse { login, detail } => {
                write!(f, "unexpected GitHub response for {login}: {detail}")
            }
            Self::Io { path, error } => write!(f, "could not update {}: {error}", path.display()),
        }
    }
}

impl Error for CollectError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// The snapshot's file name inside the output directory.
const SNAPSHOT_FILE: &str = "snapshot.json";
/// The directory inside the output directory that holds the logos.
const LOGO_DIR: &str = "logos";
/// Appended to the output directory's name to name the sibling the new output is built in.
const STAGING_SUFFIX: &str = ".oss-cells-tmp";
/// Appended to the output directory's name to name the sibling the previous output is
/// moved to while the new one takes its place.
const RETIRED_SUFFIX: &str = ".oss-cells-old";

/// Sent with every download, so a site can tell who is asking.
const USER_AGENT: &str = "oss-cells (+https://github.com/exdsgift/oss-cells)";
/// The longest one download may take, in seconds.
const DOWNLOAD_TIMEOUT_SECONDS: &str = "15";
/// The longest connecting to a server may take, in seconds.
const CONNECT_TIMEOUT_SECONDS: &str = "5";
/// The largest page or image downloaded, in curl's notation: 2 MiB.
const MAX_DOWNLOAD_SIZE: &str = "2M";
/// The most icons tried for one site, best-ranked first.
const MAX_ICON_CANDIDATES: usize = 4;

/// Added to an SVG icon's score, so every SVG ranks above every bitmap.
const SVG_RANK_BONUS: u32 = 100_000;
/// Declared sizes count up to this, so a huge bitmap still ranks below an SVG.
const MAX_RANKED_SIZE: u32 = SVG_RANK_BONUS - 1;
/// The size credited to an SVG declared with `sizes="any"`: above any bitmap's.
const ANY_SIZE: u32 = 10_000;
/// The size assumed for an apple-touch-icon that declares none, the size Apple asks for.
const APPLE_TOUCH_ICON_SIZE: u32 = 180;
/// The size assumed for any other icon that declares none.
const UNSIZED_ICON_SIZE: u32 = 32;
/// The score of a site's `/favicon.ico`, which no page needs to declare: below a declared
/// icon of any size.
const FAVICON_SCORE: u32 = 16;

/// Domains whose pages show the platform's icon rather than the project's: code hosts,
/// package registries, documentation hosts and social networks. Their subdomains, such as
/// `www.github.com` or `tool.readthedocs.io`, are refused too. `*.github.io` is not among
/// them: a project page there shows the project's own icon.
const PLATFORM_DOMAINS: &[&str] = &[
    "github.com",
    "gitlab.com",
    "docs.rs",
    "crates.io",
    "pypi.org",
    "npmjs.com",
    "pkg.go.dev",
    "readthedocs.org",
    "readthedocs.io",
    "huggingface.co",
    "x.com",
    "twitter.com",
    "linkedin.com",
    "discord.gg",
    "discord.com",
    "youtube.com",
    "medium.com",
];

/// Seconds in a day, to turn the clock into a day count.
const SECONDS_PER_DAY: u64 = 86_400;
/// Days from 0000-03-01, where `civil_date` counts from, to 1970-01-01.
const DAYS_FROM_YEAR_ZERO_TO_EPOCH: i64 = 719_468;
/// Days in a 400-year era of the Gregorian calendar, after which leap years repeat.
const DAYS_PER_ERA: i64 = 146_097;

/// The day the account was created.
const ACCOUNT_QUERY: &str = "query($login: String!) { user(login: $login) { createdAt } }";
/// Contributions by repository in one window. GitHub caps a window at a year and each
/// list at 100 repositories; all four lists select the same entry.
const YEAR_QUERY: &str = "query($login: String!, $from: DateTime!, $to: DateTime!) { \
    user(login: $login) { contributionsCollection(from: $from, to: $to) { \
    commitContributionsByRepository(maxRepositories: 100) { \
    repository { ...repo } contributions { totalCount } } \
    pullRequestContributionsByRepository(maxRepositories: 100) { \
    repository { ...repo } contributions { totalCount } } \
    issueContributionsByRepository(maxRepositories: 100) { \
    repository { ...repo } contributions { totalCount } } \
    pullRequestReviewContributionsByRepository(maxRepositories: 100) { \
    repository { ...repo } contributions { totalCount } } } } } \
    fragment repo on Repository { nameWithOwner isPrivate homepageUrl owner { login \
    avatarUrl(size: 256) ... on Organization { websiteUrl } ... on User { websiteUrl } } }";

/// Collect `login`'s public contributions and the leading owners' logos into `out_dir`:
/// `snapshot.json` (cells by count, then owner) and `logos/<n>.<ext>`. The directory is
/// replaced whole, and only once the new one is complete. A logo that cannot be fetched
/// leaves its cell without one; only `gh` and the disk fail the run.
pub fn collect(login: &str, out_dir: &Path) -> Result<(), CollectError> {
    // Refuse an output that cannot be replaced before spending time on the network.
    sibling(out_dir, STAGING_SUFFIX)?;
    check_replaceable(out_dir)?;
    let (year, month, day) = civil_date(days_since_epoch());
    let responses = query_contributions(login, year)?;
    let owners = aggregate(&responses, login)?;
    let (cells, logo_files) = fetch_logos(owners);
    let snapshot = Snapshot {
        login: login.to_owned(),
        collected: format!("{year:04}-{month:02}-{day:02}"),
        cells,
    };
    write_output(out_dir, &snapshot, &logo_files)
}

/// Ask GitHub for `login`'s contributions in every calendar year from the account's
/// creation through `current_year`, one response per year: a window may span at most a
/// year.
fn query_contributions(login: &str, current_year: i64) -> Result<Vec<Value>, CollectError> {
    let account = graphql(ACCOUNT_QUERY, login, &[])?;
    let first_year = account
        .pointer("/user/createdAt")
        .and_then(Value::as_str)
        .and_then(|created_at| created_at.split('-').next()?.parse::<i64>().ok())
        .ok_or_else(|| CollectError::BadResponse {
            login: login.to_owned(),
            detail: "the account has no creation date".to_owned(),
        })?;
    let mut responses = Vec::new();
    for year in first_year..=current_year {
        let from = format!("{year}-01-01T00:00:00Z");
        let to = format!("{year}-12-31T23:59:59Z");
        responses.push(graphql(YEAR_QUERY, login, &[("from", &from), ("to", &to)])?);
    }
    Ok(responses)
}

/// Run one GraphQL query about `login` through `gh api graphql` and return the response's
/// `data`. `login` is sent as `$login`, with `variables` beside it. `gh` authenticates
/// with `GH_TOKEN` when it is set.
fn graphql(query: &str, login: &str, variables: &[(&str, &str)]) -> Result<Value, CollectError> {
    let mut command = Command::new("gh");
    command
        .args(["api", "graphql", "-f"])
        .arg(format!("query={query}"));
    for (name, value) in [("login", login)].iter().chain(variables) {
        // -f sends every value as a string; -F would turn a numeric login into a number.
        command.arg("-f").arg(format!("{name}={value}"));
    }
    let output = command.output().map_err(|error| match error.kind() {
        ErrorKind::NotFound => CollectError::GhMissing,
        _ => CollectError::GhFailed {
            login: login.to_owned(),
            message: error.to_string(),
        },
    })?;
    // gh prints GitHub's answer even when it fails, so a missing user is recognized by
    // the answer rather than by gh's message.
    let response = serde_json::from_slice::<Value>(&output.stdout);
    if response.as_ref().is_ok_and(user_is_missing) {
        return Err(CollectError::AccountNotFound(login.to_owned()));
    }
    if !output.status.success() {
        return Err(CollectError::GhFailed {
            login: login.to_owned(),
            message: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    let bad_response = |detail: String| CollectError::BadResponse {
        login: login.to_owned(),
        detail,
    };
    let mut response =
        response.map_err(|error| bad_response(format!("gh output is not JSON: {error}")))?;
    match response.get_mut("data").map(Value::take) {
        Some(data) if !data.is_null() => Ok(data),
        _ => Err(bad_response("no data in the response".to_owned())),
    }
}

/// Whether a GraphQL response says the queried user does not exist: GitHub answers a
/// login that names no user, an organization's included, with a null `user`.
fn user_is_missing(response: &Value) -> bool {
    response.pointer("/data/user").is_some_and(Value::is_null)
}

/// One entry of a `*ContributionsByRepository` list.
#[derive(Deserialize)]
struct Entry {
    /// The repository contributed to.
    repository: Repo,
    /// How many contributions of the list's kind it received.
    contributions: Total,
}

/// A repository as the query selects it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repo {
    /// `owner/name`.
    name_with_owner: String,
    /// Private repositories are left out of the snapshot.
    is_private: bool,
    /// The homepage set on the repository, as typed by its maintainers.
    homepage_url: Option<String>,
    /// The organization or user that owns it.
    owner: RepoOwner,
}

/// A repository's owner as the query selects it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepoOwner {
    /// The owner's login.
    login: String,
    /// The owner's GitHub avatar, 256 pixels square.
    avatar_url: Option<String>,
    /// The website on the owner's profile, as typed by the owner.
    website_url: Option<String>,
}

/// A contribution count.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Total {
    /// The number of contributions.
    total_count: u32,
}

/// One repository's contributions, summed over every list of every year.
struct RepoTotal {
    /// The summed contributions.
    count: u32,
    /// The repository as first seen.
    repo: Repo,
}

/// One owner's summed contributions and the places its logo may come from.
struct OwnerTotal {
    /// The owner's login.
    owner: String,
    /// The contributions to all of its repositories.
    count: u32,
    /// Its repositories as `owner/name`, most contributed first.
    repos: Vec<String>,
    /// Sites to search for icons, in order: the homepage of the most contributed
    /// repository that has a usable one, then the owner's website.
    sites: Vec<String>,
    /// The owner's GitHub avatar, the logo when no site gives one.
    avatar: Option<String>,
}

/// Sum each repository's contributions over every list of every year's response, keep
/// the public repositories `login` does not own, and group them by owner: owners by
/// count (ties by login), each owner's repositories by count (ties by name).
fn aggregate(responses: &[Value], login: &str) -> Result<Vec<OwnerTotal>, CollectError> {
    let bad_response = |detail: String| CollectError::BadResponse {
        login: login.to_owned(),
        detail,
    };
    let mut by_repo: BTreeMap<String, RepoTotal> = BTreeMap::new();
    for response in responses {
        let collection = response
            .pointer("/user/contributionsCollection")
            .ok_or_else(|| bad_response("no contributionsCollection".to_owned()))?;
        // Keyed by list name, so every list the query selects is read alike.
        let lists = BTreeMap::<String, Vec<Entry>>::deserialize(collection)
            .map_err(|error| bad_response(format!("contributions: {error}")))?;
        for entry in lists.into_values().flatten() {
            let repo = entry.repository;
            if repo.is_private || repo.owner.login.eq_ignore_ascii_case(login) {
                continue;
            }
            let repo_total = by_repo
                .entry(repo.name_with_owner.clone())
                .or_insert(RepoTotal { count: 0, repo });
            repo_total.count += entry.contributions.total_count;
        }
    }
    let mut by_owner: BTreeMap<String, Vec<RepoTotal>> = BTreeMap::new();
    for repo_total in by_repo.into_values() {
        let owner = repo_total.repo.owner.login.clone();
        by_owner.entry(owner).or_default().push(repo_total);
    }
    let mut owners: Vec<OwnerTotal> = by_owner
        .into_iter()
        .map(|(owner, repos)| owner_total(owner, repos))
        .collect();
    // Owners arrive in login order and the sort is stable, so ties stay by login.
    owners.sort_by_key(|owner| Reverse(owner.count));
    Ok(owners)
}

/// Total one owner's repositories and list the sites its logo may be found on.
fn owner_total(owner: String, mut repos: Vec<RepoTotal>) -> OwnerTotal {
    // Repositories arrive in name order and the sort is stable, so ties stay by name.
    repos.sort_by_key(|repo_total| Reverse(repo_total.count));
    let homepage = repos
        .iter()
        .find_map(|repo_total| site_url(repo_total.repo.homepage_url.as_deref()?));
    let profile = &repos[0].repo.owner;
    let website = profile.website_url.as_deref().and_then(site_url);
    let mut sites: Vec<String> = homepage.into_iter().chain(website).collect();
    sites.dedup();
    OwnerTotal {
        owner,
        count: repos.iter().map(|repo_total| repo_total.count).sum(),
        avatar: profile.avatar_url.clone(),
        sites,
        repos: repos
            .into_iter()
            .map(|repo_total| repo_total.repo.name_with_owner)
            .collect(),
    }
}

/// A site address as a URL to fetch, or `None` when it should not be fetched. An address
/// without a scheme, such as `example.org/docs`, gets `https://`. Any other scheme than
/// http and https, such as `mailto:`, is refused, and so is a host in or under
/// `PLATFORM_DOMAINS`, whose icon is the platform's rather than the project's.
fn site_url(address: &str) -> Option<String> {
    let address = address.trim();
    let url = if is_http(address) {
        address.to_owned()
    } else if address.is_empty() || has_scheme(address) {
        return None;
    } else {
        format!("https://{address}")
    };
    let host = url_host(&url)?;
    (!is_platform_host(&host)).then_some(url)
}

/// Whether `address` starts with a URL scheme, such as `mailto:` or `ftp://`. A host
/// followed by a port, such as `example.org:8080`, has none.
fn has_scheme(address: &str) -> bool {
    let Some((scheme, rest)) = address.split_once(':') else {
        return false;
    };
    let is_scheme_name = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    let is_port = rest.starts_with(|c: char| c.is_ascii_digit());
    is_scheme_name && !is_port
}

/// The host of an http(s) URL, lowercase, without its port or a trailing dot. `None` when
/// there is no host, or when the URL carries credentials (`user@host`), which no project
/// homepage needs.
fn url_host(url: &str) -> Option<String> {
    let (_, after_scheme) = url.split_once("://")?;
    let authority = after_scheme.split(['/', '?', '#']).next()?;
    if authority.contains('@') {
        return None;
    }
    let host = authority.split(':').next()?.trim_end_matches('.');
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// Whether `host` (lowercase) is one of `PLATFORM_DOMAINS` or a subdomain of one.
fn is_platform_host(host: &str) -> bool {
    PLATFORM_DOMAINS.iter().any(|domain| {
        host == *domain
            || host
                .strip_suffix(domain)
                .is_some_and(|subdomain| subdomain.ends_with('.'))
    })
}

/// Whether `url` starts with `http://` or `https://`, in any case.
fn is_http(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// A logo downloaded for an owner, not yet written.
struct FetchedLogo {
    /// The file's contents, which `logo::decode` accepts.
    bytes: Vec<u8>,
    /// The file extension for its format, such as `svg` or `png`.
    extension: &'static str,
    /// Where it came from.
    source: Source,
}

/// A logo file to write into the output directory.
struct LogoFile {
    /// Its path relative to the output directory, as the snapshot records it.
    path: String,
    /// Its contents.
    bytes: Vec<u8>,
}

/// Fetch the logos of the first `MAX_CELLS` owners, printing one line per owner to stderr,
/// and return every owner's cell with the logo files to write. Owners beyond `MAX_CELLS`
/// keep their cell, without a logo: `render` never draws them.
fn fetch_logos(owners: Vec<OwnerTotal>) -> (Vec<Owner>, Vec<LogoFile>) {
    let mut curl = Curl::default();
    let mut cells = Vec::with_capacity(owners.len());
    let mut logo_files = Vec::new();
    for (index, total) in owners.into_iter().enumerate() {
        let can_be_drawn = index < MAX_CELLS;
        let fetched = if can_be_drawn {
            fetch_logo(&total, &mut curl)
        } else {
            None
        };
        let logo = fetched.map(|fetched| {
            let path = format!("{LOGO_DIR}/{index}.{}", fetched.extension);
            logo_files.push(LogoFile {
                path: path.clone(),
                bytes: fetched.bytes,
            });
            Logo {
                path,
                source: fetched.source,
            }
        });
        let outcome = match &logo {
            Some(saved) if saved.source == Source::Site => format!("{}, site icon", saved.path),
            Some(saved) => format!("{}, avatar", saved.path),
            None if can_be_drawn => "no logo".to_owned(),
            None => format!("no logo fetched: render draws at most {MAX_CELLS} cells"),
        };
        eprintln!("{} ({}): {outcome}", total.owner, total.count);
        cells.push(Owner {
            owner: total.owner,
            count: total.count,
            repos: total.repos,
            logo,
        });
    }
    (cells, logo_files)
}

/// Download an owner's logo: the best-ranked icon one of its sites declares that `render`
/// can draw, else its avatar. Any site icon, even a small one, beats the avatar, which
/// for some organizations is a stock octocat.
fn fetch_logo(total: &OwnerTotal, curl: &mut Curl) -> Option<FetchedLogo> {
    for site in &total.sites {
        // A page that does not load still gets its /favicon.ico tried.
        let (html, page_url) =
            fetch_page(curl, site).unwrap_or_else(|| (String::new(), site.clone()));
        // A site that redirects to a platform, such as a domain forwarding to the GitHub
        // repository, would give the platform's icon.
        if url_host(&page_url).is_none_or(|host| is_platform_host(&host)) {
            continue;
        }
        for icon_url in icon_candidates(&html, &page_url) {
            let fetched = curl
                .get(&icon_url, &[])
                .and_then(|bytes| drawable_logo(bytes, Source::Site));
            if fetched.is_some() {
                return fetched;
            }
        }
    }
    let avatar = curl.get(total.avatar.as_deref()?, &[])?;
    drawable_logo(avatar, Source::Avatar)
}

/// Fetch a page and return its HTML with the URL it ended at after redirects.
fn fetch_page(curl: &mut Curl, url: &str) -> Option<(String, String)> {
    let output = curl.get(url, &["-w", r"\n%{url_effective}"])?;
    let text = String::from_utf8_lossy(&output);
    let (html, final_url) = text.rsplit_once('\n')?;
    Some((html.to_owned(), final_url.to_owned()))
}

/// Keep downloaded bytes as a logo only if `render` can draw them, with the extension
/// their format takes. Naming the format first turns away a web page without decoding it.
fn drawable_logo(bytes: Vec<u8>, source: Source) -> Option<FetchedLogo> {
    let extension = image_extension(&bytes)?;
    let drawable = logo::decode(&bytes).is_some();
    drawable.then_some(FetchedLogo {
        bytes,
        extension,
        source,
    })
}

/// The file extension for an image in a format `render` reads, or `None` for anything
/// else, such as the HTML page a site serves for a missing icon. SVG is recognized
/// exactly as `render` recognizes it; other formats by their first bytes. This only names
/// the format: `logo::decode` decides whether the image is usable.
fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    if logo::is_svg(bytes) {
        return Some("svg");
    }
    match image::guess_format(bytes).ok()? {
        ImageFormat::Png => Some("png"),
        ImageFormat::Jpeg => Some("jpg"),
        ImageFormat::Ico => Some("ico"),
        ImageFormat::WebP => Some("webp"),
        ImageFormat::Gif => Some("gif"),
        _ => None,
    }
}

/// Downloads through curl. When curl turns out not to be installed, it says so once and
/// skips every later download.
#[derive(Default)]
struct Curl {
    /// Set once curl could not be started because it is not installed.
    missing: bool,
}

impl Curl {
    /// Download `url` and return the body, or `None` when the download failed, took too
    /// long, was larger than `MAX_DOWNLOAD_SIZE`, or curl is missing. `extra_args` go
    /// before the URL. Only http(s) is allowed, redirects included.
    fn get(&mut self, url: &str, extra_args: &[&str]) -> Option<Vec<u8>> {
        if self.missing {
            return None;
        }
        let result = Command::new("curl")
            // -q must come first; it keeps the user's ~/.curlrc from changing what follows.
            .arg("-q")
            .args(["-fsSL", "-A", USER_AGENT])
            .args(["--proto", "=http,https", "--proto-redir", "=http,https"])
            .args(["--connect-timeout", CONNECT_TIMEOUT_SECONDS])
            .args(["--max-time", DOWNLOAD_TIMEOUT_SECONDS])
            .args(["--max-filesize", MAX_DOWNLOAD_SIZE])
            .args(extra_args)
            .arg("--url")
            .arg(url)
            .output();
        match result {
            Ok(output) => output.status.success().then_some(output.stdout),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                eprintln!("warning: curl not found; every cell gets a monogram");
                self.missing = true;
                None
            }
            Err(_) => None,
        }
    }
}

/// An icon a page declares, with the rank `icon_score` gives it.
struct RankedIcon {
    /// Higher is better.
    score: u32,
    /// The icon's absolute URL.
    url: String,
}

/// The icons worth trying for a page, best first: at most `MAX_ICON_CANDIDATES` of
/// `parse_link_icons`.
fn icon_candidates(html: &str, page_url: &str) -> Vec<String> {
    parse_link_icons(html, page_url)
        .into_iter()
        .take(MAX_ICON_CANDIDATES)
        .map(|icon| icon.url)
        .collect()
}

/// The icons a page declares with `<link rel="...icon...">`, mask icons excepted, and the
/// site's `/favicon.ico`, as absolute URLs ranked best first, each once.
fn parse_link_icons(html: &str, page_url: &str) -> Vec<RankedIcon> {
    let mut icons = Vec::new();
    for (tag_start, _) in html.match_indices('<') {
        let Some(attribute_text) = link_tag_attributes(&html[tag_start + 1..]) else {
            continue;
        };
        let attributes = parse_attributes(attribute_text);
        let attribute = |name: &str| attributes.get(name).map_or("", String::as_str);
        let rel = attribute("rel").to_ascii_lowercase();
        if !rel.contains("icon") || rel.contains("mask") {
            continue;
        }
        let Some(url) = resolve_url(page_url, attribute("href")) else {
            continue;
        };
        let path = url.split('?').next().unwrap_or_default();
        let is_svg = path.to_ascii_lowercase().ends_with(".svg")
            || attribute("type").to_ascii_lowercase().contains("svg");
        let score = icon_score(&rel, attribute("sizes"), is_svg);
        icons.push(RankedIcon { score, url });
    }
    if let Some(favicon) = resolve_url(page_url, "/favicon.ico") {
        icons.push(RankedIcon {
            score: FAVICON_SCORE,
            url: favicon,
        });
    }
    // The sort is stable, so icons of equal score keep the page's order.
    icons.sort_by_key(|icon| Reverse(icon.score));
    let mut seen = BTreeSet::new();
    icons.retain(|icon| seen.insert(icon.url.clone()));
    icons
}

/// The attribute text of a `<link>` tag, given the text just after its `<`, or `None`
/// when the tag is something else. The name matches in any case.
fn link_tag_attributes(tag: &str) -> Option<&str> {
    let (name, rest) = tag.split_at_checked("link".len())?;
    let name_ends = rest.starts_with(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>');
    (name.eq_ignore_ascii_case("link") && name_ends).then_some(rest)
}

/// Rank an icon: any SVG above any bitmap, then by the largest declared size. An icon that
/// declares no size counts as `APPLE_TOUCH_ICON_SIZE` when it is an apple-touch-icon and
/// as `UNSIZED_ICON_SIZE` otherwise.
fn icon_score(rel: &str, sizes: &str, is_svg: bool) -> u32 {
    let largest_declared = sizes
        .split_whitespace()
        .filter_map(|size| declared_size(size, is_svg))
        .max();
    let assumed = if rel.contains("apple") {
        APPLE_TOUCH_ICON_SIZE
    } else {
        UNSIZED_ICON_SIZE
    };
    let size = largest_declared.unwrap_or(assumed).min(MAX_RANKED_SIZE);
    if is_svg { SVG_RANK_BONUS + size } else { size }
}

/// One entry of a `sizes` attribute as a side length: the longer side of `WxH`, or
/// `ANY_SIZE` for an SVG declared `any`.
fn declared_size(size: &str, is_svg: bool) -> Option<u32> {
    if is_svg && size.eq_ignore_ascii_case("any") {
        return Some(ANY_SIZE);
    }
    let (width, height) = size.split_once(['x', 'X'])?;
    let width: u32 = width.parse().ok()?;
    let height: u32 = height.parse().ok()?;
    Some(width.max(height))
}

/// A tag's attributes, read from just after its name to the `>` that ends it, with
/// lowercase names. The first of a repeated attribute wins, as in browsers.
fn parse_attributes(mut rest: &str) -> BTreeMap<String, String> {
    let mut attributes = BTreeMap::new();
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        let name_end = rest
            .find(|c: char| c.is_ascii_whitespace() || matches!(c, '=' | '/' | '>'))
            .unwrap_or(rest.len());
        if name_end == 0 {
            return attributes;
        }
        let name = rest[..name_end].to_ascii_lowercase();
        rest = rest[name_end..].trim_start();
        let mut value = "";
        if let Some(text) = rest.strip_prefix('=') {
            (value, rest) = split_value(text.trim_start());
        }
        attributes.entry(name).or_insert_with(|| value.into());
    }
}

/// Split an attribute value, double-quoted, single-quoted or bare, from the text after it.
fn split_value(text: &str) -> (&str, &str) {
    for quote in ['"', '\''] {
        if let Some(inner) = text.strip_prefix(quote) {
            return inner.split_once(quote).unwrap_or((inner, ""));
        }
    }
    let end = text.find(|c: char| c.is_ascii_whitespace() || c == '>');
    text.split_at(end.unwrap_or(text.len()))
}

/// Resolve `href` against the page URL `page_url`: absolute http(s), protocol-relative,
/// root-relative and relative references. The fragment is dropped, and other schemes
/// (`data:`, `javascript:`) give `None`. Dot segments are left to curl, which squashes
/// them.
fn resolve_url(page_url: &str, href: &str) -> Option<String> {
    let href = href.split('#').next()?.trim();
    let href = href.replace("&amp;", "&").replace(' ', "%20");
    let (scheme, rest) = page_url.split_once("://")?;
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let origin = &page_url[..scheme.len() + "://".len() + host_end];
    if is_http(&href) {
        Some(href)
    } else if href.starts_with("//") {
        Some(format!("{scheme}:{href}"))
    } else if href.starts_with('/') {
        Some(format!("{origin}{href}"))
    } else if href.is_empty() || href.split('/').next()?.contains(':') {
        None
    } else {
        let path = rest[host_end..].split(['?', '#']).next()?;
        let directory = &path[..path.rfind('/').map_or(0, |slash| slash + 1)];
        let directory = directory.trim_start_matches('/');
        Some(format!("{origin}/{directory}{href}"))
    }
}

/// Write `snapshot` and its logo files as `out_dir`, replacing what was there in one step.
/// Everything is first written to the sibling ending in `STAGING_SUFFIX`; then the old
/// output moves aside to the sibling ending in `RETIRED_SUFFIX`, the new one takes its
/// name, and the old one is deleted. An interrupted run so leaves the old output or the
/// new one, never a mix, and the previous run's logos never linger. Leftovers of an
/// interrupted run are cleared first. An existing `out_dir` that holds anything besides
/// `SNAPSHOT_FILE` and `LOGO_DIR` is refused, so that nothing else is deleted.
fn write_output(
    out_dir: &Path,
    snapshot: &Snapshot,
    logo_files: &[LogoFile],
) -> Result<(), CollectError> {
    let staging = sibling(out_dir, STAGING_SUFFIX)?;
    let retired = sibling(out_dir, RETIRED_SUFFIX)?;
    check_replaceable(out_dir)?;
    remove_dir_if_present(&staging)?;
    let logo_dir = staging.join(LOGO_DIR);
    fs::create_dir_all(&logo_dir).map_err(|error| CollectError::io(&logo_dir, error))?;
    for file in logo_files {
        let path = staging.join(&file.path);
        fs::write(&path, &file.bytes).map_err(|error| CollectError::io(&path, error))?;
    }
    let json = serde_json::to_string_pretty(snapshot).expect("a snapshot always serializes");
    let snapshot_path = staging.join(SNAPSHOT_FILE);
    fs::write(&snapshot_path, json + "\n")
        .map_err(|error| CollectError::io(&snapshot_path, error))?;
    remove_dir_if_present(&retired)?;
    match fs::rename(out_dir, &retired) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            return Err(CollectError::io(out_dir, error));
        }
        _ => {}
    }
    fs::rename(&staging, out_dir).map_err(|error| CollectError::io(out_dir, error))?;
    remove_dir_if_present(&retired)
}

/// The sibling of `out_dir` named after it with `suffix` appended, such as
/// `snapshot.oss-cells-tmp` beside `snapshot`. An `out_dir` without a name of its own,
/// such as `.` or `/`, cannot be replaced and is refused.
fn sibling(out_dir: &Path, suffix: &str) -> Result<PathBuf, CollectError> {
    let Some(name) = out_dir.file_name() else {
        let error = io::Error::new(
            ErrorKind::InvalidInput,
            "the output must name a directory of its own, such as snapshot",
        );
        return Err(CollectError::io(out_dir, error));
    };
    let mut sibling_name = name.to_os_string();
    sibling_name.push(suffix);
    Ok(out_dir.with_file_name(sibling_name))
}

/// Fail unless `out_dir` is missing, empty, or holds only `SNAPSHOT_FILE` and `LOGO_DIR`,
/// the entries `collect` writes, so that replacing it deletes nothing else.
fn check_replaceable(out_dir: &Path) -> Result<(), CollectError> {
    let entries = match fs::read_dir(out_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(CollectError::io(out_dir, error)),
    };
    for entry in entries {
        let name = entry
            .map_err(|error| CollectError::io(out_dir, error))?
            .file_name();
        if name != SNAPSHOT_FILE && name != LOGO_DIR {
            let error = io::Error::new(
                ErrorKind::AlreadyExists,
                format!(
                    "it holds {}, which collect did not write and would delete; \
                     give a new or empty directory",
                    name.to_string_lossy()
                ),
            );
            return Err(CollectError::io(out_dir, error));
        }
    }
    Ok(())
}

/// Remove the directory at `path` and everything in it, if it exists.
fn remove_dir_if_present(path: &Path) -> Result<(), CollectError> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(CollectError::io(path, error)),
        _ => Ok(()),
    }
}

/// Whole days from 1970-01-01 to now, in UTC.
fn days_since_epoch() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |since| since.as_secs() / SECONDS_PER_DAY) as i64
}

/// The (year, month, day) of a day counted from 1970-01-01, by Howard Hinnant's
/// `civil_from_days`; the short names are his (era, day of era, year of era, day of a
/// year that starts in March, month counted from March).
fn civil_date(days: i64) -> (i64, u32, u32) {
    let z = days + DAYS_FROM_YEAR_ZERO_TO_EPOCH;
    let era = z.div_euclid(DAYS_PER_ERA);
    let doe = z.rem_euclid(DAYS_PER_ERA);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = era * 400 + yoe + i64::from(month <= 2);
    (year, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};
    use serde_json::json;
    use std::io::Cursor;

    /// One `*ContributionsByRepository` entry; only `acme` has a website, and any
    /// repository named `secret` is private.
    fn entry(repo: &str, count: u32, homepage: Option<&str>) -> Value {
        let owner = repo.split('/').next().unwrap();
        json!({
            "repository": {
                "nameWithOwner": repo,
                "isPrivate": repo.ends_with("/secret"),
                "homepageUrl": homepage,
                "owner": {
                    "login": owner,
                    "avatarUrl": format!("https://a.example/{owner}"),
                    "websiteUrl": (owner == "acme").then_some("acme.dev")
                }
            },
            "contributions": { "totalCount": count }
        })
    }

    /// An 8x8 PNG of one colour with the given alpha.
    fn png(alpha: u8) -> Vec<u8> {
        let image = RgbaImage::from_pixel(8, 8, Rgba([200, 40, 40, alpha]));
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    /// A fresh, empty directory for one test, under the crate's `target` directory.
    fn test_dir(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("collect-tests")
            .join(name);
        if dir.exists() {
            fs::remove_dir_all(&dir).unwrap();
        }
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The names in a directory, sorted.
    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// A snapshot of `owner_count` owners, each with a PNG logo, and the files to write.
    fn output_with_logos(owner_count: usize) -> (Snapshot, Vec<LogoFile>) {
        let mut cells = Vec::new();
        let mut logo_files = Vec::new();
        for index in 0..owner_count {
            let path = format!("{LOGO_DIR}/{index}.png");
            logo_files.push(LogoFile {
                path: path.clone(),
                bytes: png(255),
            });
            cells.push(Owner {
                owner: format!("owner{index}"),
                count: 10 - index as u32,
                repos: vec![format!("owner{index}/tool")],
                logo: Some(Logo {
                    path,
                    source: Source::Site,
                }),
            });
        }
        let snapshot = Snapshot {
            login: "me".to_owned(),
            collected: "2026-12-17".to_owned(),
            cells,
        };
        (snapshot, logo_files)
    }

    #[test]
    fn aggregate_sums_per_owner_and_drops_own_and_private_repos() {
        let first = json!({ "user": { "contributionsCollection": {
            "commitContributionsByRepository": [
                entry("acme/core", 5, None),
                entry("Me/dotfiles", 9, None),
                entry("acme/secret", 4, None)
            ],
            "pullRequestContributionsByRepository":
                [entry("acme/core", 2, None), entry("rust-lang/rust", 1, Some(""))],
            "issueContributionsByRepository": [entry("acme/docs", 3, Some("docs.acme.dev"))],
            "pullRequestReviewContributionsByRepository": []
        } } });
        let second = json!({ "user": { "contributionsCollection": {
            "commitContributionsByRepository": [entry("rust-lang/rust", 11, Some(""))],
            "pullRequestContributionsByRepository": [],
            "issueContributionsByRepository": [entry("acme/docs", 1, Some("docs.acme.dev"))],
            "pullRequestReviewContributionsByRepository":
                [entry("zed/x", 11, Some("https://github.com/zed/x"))]
        } } });
        let owners = aggregate(&[first, second], "me").unwrap();
        let totals: Vec<(&str, u32)> = owners
            .iter()
            .map(|owner| (owner.owner.as_str(), owner.count))
            .collect();
        assert_eq!(totals, [("rust-lang", 12), ("acme", 11), ("zed", 11)]);
        let acme = &owners[1];
        assert_eq!(acme.repos, ["acme/core", "acme/docs"]);
        assert_eq!(acme.sites, ["https://docs.acme.dev", "https://acme.dev"]);
        assert_eq!(acme.avatar.as_deref(), Some("https://a.example/acme"));
        assert!(owners[0].sites.is_empty() && owners[2].sites.is_empty());
    }

    #[test]
    fn a_null_user_means_the_account_does_not_exist() {
        // What gh prints, with a failing exit status, for a login that names no user.
        let missing = json!({
            "data": { "user": null },
            "errors": [{ "type": "NOT_FOUND", "path": ["user"] }]
        });
        assert!(user_is_missing(&missing));
        let found = json!({ "data": { "user": { "createdAt": "2020-01-01T00:00:00Z" } } });
        assert!(!user_is_missing(&found));
        assert!(!user_is_missing(&json!({ "message": "Bad credentials" })));
    }

    #[test]
    fn site_urls_refuse_other_schemes_and_platform_hosts() {
        let cases = [
            ("acme.dev", Some("https://acme.dev")),
            (" HTTPS://Acme.dev/docs ", Some("HTTPS://Acme.dev/docs")),
            ("acme.dev:8080/docs", Some("https://acme.dev:8080/docs")),
            (
                "https://acme.github.io/tool",
                Some("https://acme.github.io/tool"),
            ),
            ("", None),
            ("mailto:team@acme.dev", None),
            ("javascript:alert(1)", None),
            ("ftp://acme.dev", None),
            ("https://user@acme.dev", None),
            ("https://GitHub.com/acme/tool", None),
            ("www.github.com/acme", None),
            ("https://www.npmjs.com/package/tool", None),
            ("https://docs.rs/tool", None),
            ("https://tool.readthedocs.io/en/latest/", None),
            ("https://pkg.go.dev/acme.dev/tool", None),
            ("x.com/acme", None),
        ];
        for (address, expected) in cases {
            assert_eq!(site_url(address).as_deref(), expected, "{address:?}");
        }
    }

    #[test]
    fn link_icons_rank_svg_first_then_by_size() {
        let html = r#"<head>
            <LINK REL="icon" href="/favicon-32.png" sizes="32x32">
            <link sizes=192x192 rel='icon' href="icons/big.png?v=2&amp;x=1">
            <link rel="apple-touch-icon" href="https://cdn.example.org/apple.png">
            <link rel="mask-icon" href="/mask.svg"><link rel="stylesheet" href="/site.css">
            <link type="image/svg+xml" rel="shortcut icon" href="//static.example.com/logo#v1"/>
            <link rel=icon href=/favicon.ico>
        </head>"#;
        let page_url = "https://example.com/docs/index.html";
        let urls: Vec<String> = parse_link_icons(html, page_url)
            .into_iter()
            .map(|icon| icon.url)
            .collect();
        let expected = [
            "https://static.example.com/logo",
            "https://example.com/docs/icons/big.png?v=2&x=1",
            "https://cdn.example.org/apple.png",
            "https://example.com/favicon-32.png",
            "https://example.com/favicon.ico",
        ];
        assert_eq!(urls, expected);
    }

    #[test]
    fn at_most_four_icons_are_tried_per_site_best_first() {
        let html: String = [16, 96, 48, 32, 64, 80]
            .iter()
            .map(|side| format!(r#"<link rel="icon" sizes="{side}x{side}" href="/{side}.png">"#))
            .collect();
        let candidates = icon_candidates(&html, "https://example.org/");
        assert_eq!(MAX_ICON_CANDIDATES, 4);
        let expected = [
            "https://example.org/96.png",
            "https://example.org/80.png",
            "https://example.org/64.png",
            "https://example.org/48.png",
        ];
        assert_eq!(candidates, expected);
    }

    #[test]
    fn hrefs_resolve_against_the_page() {
        let page = "https://ex.com:8443/docs/page.html?q=1";
        let cases = [
            ("https://cdn.org/a.png", Some("https://cdn.org/a.png")),
            ("//cdn.org/b.png", Some("https://cdn.org/b.png")),
            ("/c.png#top", Some("https://ex.com:8443/c.png")),
            ("img/d.png", Some("https://ex.com:8443/docs/img/d.png")),
            ("#top", None),
            ("data:image/png;base64,AA", None),
        ];
        for (href, expected) in cases {
            assert_eq!(resolve_url(page, href).as_deref(), expected, "{href}");
        }
        let bare = resolve_url("https://ex.com", "e.png");
        assert_eq!(bare.as_deref(), Some("https://ex.com/e.png"));
    }

    #[test]
    fn extensions_follow_the_image_format_and_html_is_refused() {
        let cases: [(&[u8], Option<&str>); 8] = [
            (b"\x89PNG\r\n\x1a\n", Some("png")),
            (b"\xff\xd8\xff\xe0", Some("jpg")),
            (b"\0\0\x01\0\x01\0", Some("ico")),
            (b"RIFF\0\0\0\0WEBPVP8 ", Some("webp")),
            (b"GIF89a", Some("gif")),
            (b"<?xml version=\"1.0\"?>\n<SVG/>", Some("svg")),
            (b"<!doctype html><html><svg></svg></html>", None),
            // A bitmap, which render cannot read.
            (b"BM\0\0\0\0", None),
        ];
        for (bytes, expected) in cases {
            let shown = String::from_utf8_lossy(bytes);
            assert_eq!(image_extension(bytes), expected, "{shown:?}");
        }
    }

    #[test]
    fn only_logos_render_can_draw_are_kept() {
        let kept = drawable_logo(png(255), Source::Site).expect("an opaque PNG is kept");
        assert_eq!((kept.extension, kept.source), ("png", Source::Site));
        let blank = drawable_logo(png(0), Source::Avatar);
        assert!(blank.is_none(), "a fully transparent image draws nothing");
        let truncated = drawable_logo(b"\x89PNG\r\n\x1a\n".to_vec(), Source::Site);
        assert!(truncated.is_none(), "a PNG signature alone does not decode");
    }

    #[test]
    fn a_rerun_replaces_the_output_and_leaves_no_stale_logos() {
        let parent = test_dir("rerun");
        let out_dir = parent.join("snapshot");
        let (first, first_logos) = output_with_logos(3);
        write_output(&out_dir, &first, &first_logos).unwrap();
        assert_eq!(
            names_in(&out_dir.join(LOGO_DIR)),
            ["0.png", "1.png", "2.png"]
        );
        // Leftovers of a run interrupted before it could clean up.
        fs::create_dir_all(parent.join("snapshot.oss-cells-tmp/logos")).unwrap();
        fs::write(parent.join("snapshot.oss-cells-tmp/logos/7.png"), png(255)).unwrap();
        fs::create_dir_all(parent.join("snapshot.oss-cells-old")).unwrap();
        // A trailing slash still names the same directory, not a place inside it.
        let out_dir_with_slash = PathBuf::from(format!("{}/", out_dir.display()));
        let (second, second_logos) = output_with_logos(1);
        write_output(&out_dir_with_slash, &second, &second_logos).unwrap();
        assert_eq!(names_in(&parent), ["snapshot"]);
        assert_eq!(names_in(&out_dir), [LOGO_DIR, SNAPSHOT_FILE]);
        assert_eq!(names_in(&out_dir.join(LOGO_DIR)), ["0.png"]);
        let written = fs::read_to_string(out_dir.join(SNAPSHOT_FILE)).unwrap();
        assert_eq!(serde_json::from_str::<Snapshot>(&written).unwrap(), second);
    }

    #[test]
    fn a_directory_holding_other_files_is_not_replaced() {
        let out_dir = test_dir("foreign");
        fs::write(out_dir.join("README.md"), "mine").unwrap();
        let (snapshot, logo_files) = output_with_logos(1);
        let error = write_output(&out_dir, &snapshot, &logo_files).unwrap_err();
        assert!(error.to_string().contains("README.md"), "{error}");
        assert_eq!(names_in(&out_dir), ["README.md"]);
        assert!(!sibling(&out_dir, STAGING_SUFFIX).unwrap().exists());
        assert!(sibling(Path::new("."), STAGING_SUFFIX).is_err());
    }

    #[test]
    fn civil_date_counts_from_the_epoch() {
        assert_eq!(civil_date(-1), (1969, 12, 31));
        assert_eq!(civil_date(0), (1970, 1, 1));
        assert_eq!(civil_date(19_782), (2024, 2, 29));
        assert_eq!(civil_date(20_803), (2026, 12, 16));
    }
}
