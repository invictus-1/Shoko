// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Looks for a newer Shoko on GitHub and fetches its setup. Windows' own curl does the talking, so
//! there is no network code in Shoko. A download only runs if it matches the SHA-256 GitHub gives and
//! carries the suite's signature for exactly that version.

use shoko_problems::{Detail, Problem, note};
use shoko_words::{fill, tr};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant, UNIX_EPOCH};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const REPO: &str = "invictus-1/Shoko";
const SETUP: &str = "Shoko-Setup.exe";
pub const HOME: &str = "https://github.com/invictus-1/Shoko";
/// The suite's signing key, the public half. Seikatsu checks with the same one.
const KEY: &str = "RWTvWn+I0H+4jU0AK8kQllyIqMUQRXg/QL2jwxh4LCdH7JDIxERoRXyL";
/// Twice a day.
const EVERY: u64 = 12 * 3600;
/// How often an open window sees whether a check is due. Also the wait after a failed one.
const LOOK: Duration = Duration::from_secs(20 * 60);
/// Far more than a setup ever needs.
const MOST: u64 = 200 << 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    sha256: String,
    size: u64,
}

impl Release {
    fn url(&self, repo: &str) -> String {
        format!("https://github.com/{repo}/releases/download/v{}/{SETUP}", self.version)
    }
    pub fn page(&self) -> String {
        format!("https://github.com/{REPO}/releases/tag/v{}", self.version)
    }
}

type Answer<T> = mpsc::Receiver<Result<T, String>>;

pub struct Loading {
    release: Release,
    file: PathBuf,
    result: Answer<Verified>,
}

// Keep the checked file and its parent folders open through process creation.
pub struct Verified {
    pub path: PathBuf,
    _file: std::fs::File,
    _parents: Vec<shoko_core::HeldDirectory>,
}

pub enum State {
    Idle,
    Checking(Answer<Option<Release>>),
    Newest,
    /// Nothing published, or the repository is private.
    Nothing,
    Found(Release),
    Loading(Loading),
    /// Checked and ready to run.
    Ready(Verified),
    Failed(String),
}

pub struct Updates {
    pub state: State,
    /// Show the card. Off after Later, and for checks made from the settings page.
    pub card: bool,
    next: Instant,
}

pub fn now() -> u64 {
    UNIX_EPOCH.elapsed().map_or(0, |d| d.as_secs())
}

impl Updates {
    pub fn new() -> Updates {
        Updates { state: State::Idle, card: false, next: Instant::now() }
    }

    /// `asked` by the user. Otherwise being offline is nothing to note.
    pub fn check(&mut self, ctx: &egui::Context, asked: bool) {
        let (send, result) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let answer = latest().map_err(|(why, detail)| {
                if asked {
                    note(Problem::UpdateCheck, detail);
                }
                why.to_owned()
            });
            let _ = send.send(answer);
            ctx.request_repaint();
        });
        self.card = false;
        self.state = State::Checking(result);
    }

    /// Starts a check when one is due and picks up answers. True when GitHub answered.
    pub fn poll(&mut self, ctx: &egui::Context, wanted: bool, checked: u64, skip: &str) -> bool {
        let busy = matches!(self.state, State::Checking(_) | State::Loading(_) | State::Ready(_));
        if wanted && !busy {
            if Instant::now() >= self.next {
                self.next = Instant::now() + LOOK;
                let now = now();
                // A clock that was set back must not stop the checks.
                if (now < checked || now - checked >= EVERY) && automatic() {
                    self.check(ctx, false);
                    self.card = true;
                }
            }
            ctx.request_repaint_after(self.next.saturating_duration_since(Instant::now()));
        }
        match &self.state {
            State::Checking(result) => {
                let Ok(answer) = result.try_recv() else { return false };
                let ok = answer.is_ok();
                self.state = match answer {
                    Ok(None) => State::Nothing,
                    Ok(Some(r)) if number(&r.version) <= number(VERSION) => State::Newest,
                    Ok(Some(r)) => {
                        self.card &= r.version != skip;
                        State::Found(r)
                    }
                    // Being offline is no reason to bother anyone who did not ask.
                    Err(_) if self.card => State::Idle,
                    Err(why) => State::Failed(why),
                };
                self.card &= matches!(self.state, State::Found(_));
                ok
            }
            State::Loading(loading) => {
                match loading.result.try_recv() {
                    Ok(Ok(file)) => self.state = State::Ready(file),
                    Ok(Err(why)) => self.state = State::Failed(why),
                    Err(_) => ctx.request_repaint_after(Duration::from_millis(100)),
                }
                false
            }
            _ => false,
        }
    }

    pub fn download(&mut self, ctx: &egui::Context) {
        let State::Found(release) = &self.state else { return };
        let dir = std::env::temp_dir().join("Shoko").join(format!("update-{}", crate::app::stamp()));
        let (release, file) = (release.clone(), dir.join(SETUP));
        let (send, result) = mpsc::channel();
        let (r, f, ctx) = (release.clone(), file.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = send.send(fetch(&r, &f));
            ctx.request_repaint();
        });
        self.state = State::Loading(Loading { release, file, result });
    }

    /// One of each kind that has something to show.
    #[cfg(test)]
    pub fn states() -> Vec<State> {
        let release = Release { version: "99.10.10".into(), sha256: String::new(), size: 9 };
        let loading = Loading { release: release.clone(), file: PathBuf::new(), result: mpsc::channel().1 };
        let failed = [tr("Shoko couldn't reach GitHub."), tr("The update's signature couldn't be fetched. Try again.")];
        let mut all = vec![State::Idle, State::Newest, State::Nothing, State::Found(release), State::Loading(loading)];
        all.extend(failed.map(|why| State::Failed(why.into())));
        all
    }

    pub fn progress(&self) -> f32 {
        match &self.state {
            State::Loading(l) => std::fs::metadata(&l.file).map_or(0.0, |m| m.len() as f32 / l.release.size as f32),
            _ => 1.0,
        }
    }
}

/// Test builds stay off the network unless told where to look.
fn automatic() -> bool {
    !cfg!(debug_assertions) || stand_in().is_some()
}

/// A local server that plays GitHub, for trying updates out. Never in a real build.
fn stand_in() -> Option<String> {
    std::env::var("SHOKO_UPDATE_FROM").ok().filter(|_| cfg!(debug_assertions))
}

fn curl(url: &str, seconds: u32) -> Command {
    let windows = std::env::var_os("SystemRoot").map_or_else(|| r"C:\Windows".into(), PathBuf::from);
    let mut command = Command::new(windows.join(r"System32\curl.exe"));
    let (url, allowed) = match stand_in() {
        Some(base) => {
            let path = url.trim_start_matches("https://").split_once('/').map_or("", |p| p.1);
            (format!("{base}/{path}"), "=http")
        }
        None => (url.to_owned(), "=https"),
    };
    // -q first: no settings from a .curlrc. Redirects may not leave HTTPS either.
    command.args(["-q", "-sSL", "--proto", allowed, "--proto-redir", allowed, "--max-redirs", "5"]);
    command.args(["--connect-timeout", "10", "--max-time", &seconds.to_string(), "-A", "Shoko", &url]);
    // No console window.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    command
}

/// What to say if that fails, and GitHub's answer as a number.
fn latest() -> Result<Option<Release>, (&'static str, Detail)> {
    let mut command = curl(&format!("https://api.github.com/repos/{REPO}/releases/latest"), 20);
    let out = command.args(["--max-filesize", "4000000", "-w", "\n%{http_code}"]).output();
    let out = out.ok().filter(|o| o.status.success()).ok_or((tr("Shoko couldn't reach GitHub."), Detail::None))?;
    let text = String::from_utf8_lossy(&out.stdout);
    match text.rsplit_once('\n') {
        Some((body, "200")) => {
            parse(body, REPO).map(Some).ok_or((tr("The newest release has no setup yet."), Detail::None))
        }
        Some((_, "404")) => Ok(None),
        Some((_, "403" | "429")) => Err((tr("GitHub is busy. Try again in an hour."), Detail::None)),
        Some((_, code)) => Err((tr("GitHub didn't answer properly."), code.parse().map_or(Detail::None, Detail::Http))),
        None => Err((tr("GitHub didn't answer properly."), Detail::None)),
    }
}

/// Picks the few values Shoko needs out of GitHub's JSON. Quotes inside JSON text always have a
/// backslash before them, so release notes can never look like one of these.
fn parse(json: &str, repo: &str) -> Option<Release> {
    let json: String = json.chars().filter(|c| !c.is_whitespace()).collect();
    let tag = json.split_once(r#""tag_name":"v"#)?.1.split('"').next()?;
    let (a, b, c) = number(tag)?;
    let mut release = Release { version: format!("{a}.{b}.{c}"), sha256: String::new(), size: 0 };
    // The address is ours, not GitHub's. A file's size and SHA-256 come shortly before it.
    let before = json.split_once(&format!(r#""browser_download_url":"{}""#, release.url(repo)))?.0;
    let before = &before[before.rfind(r#""browser_download_url":"#).unwrap_or(0)..];
    let value = |key: &str| before.rsplit_once(key).map(|v| v.1.split(['"', ',']).next().unwrap_or(""));
    release.sha256 = value(r#""digest":"sha256:"#)?.to_lowercase();
    release.size = value(r#""size":"#)?.parse().ok()?;
    let sound = release.sha256.len() == 64 && (1..=MOST).contains(&release.size);
    sound.then_some(release)
}

/// "1.2.3" as numbers, and nothing else.
fn number(version: &str) -> Option<(u32, u32, u32)> {
    let parts: Option<Vec<u32>> = version.split('.').map(|p| p.parse().ok()).collect();
    match parts?[..] {
        [a, b, c] => Some((a, b, c)),
        _ => None,
    }
}

fn fetch(release: &Release, file: &Path) -> Result<Verified, String> {
    use std::os::windows::fs::OpenOptionsExt;
    let save_error = |e: std::io::Error| {
        note(Problem::UpdateSave, &e);
        fill("The update couldn't be saved ({why}).", &[("why", &e)])
    };
    let folder = crate::jobs::parent(file);
    let parents = shoko_core::hold_folders(crate::jobs::parent(folder), true).map_err(save_error)?;
    std::fs::create_dir(folder).map_err(save_error)?;
    // Declared before the file handles, so on failure it runs after they are closed.
    let mut leftover = Leftover { file, parents, kept: false };
    leftover.parents.extend(shoko_core::hold_folders(folder, false).map_err(save_error)?);
    let output = std::fs::File::create_new(file).map_err(save_error)?;
    let mut command = curl(&release.url(REPO), 1800);
    command.args(["--fail", "--max-filesize", &release.size.to_string()]).stdout(output);
    let downloaded = command.output().is_ok_and(|o| o.status.success());
    drop(command);
    if !downloaded {
        note(Problem::UpdateDownload, Detail::None);
        return Err(tr("The download stopped. Try again.").into());
    }
    // Open the entry itself. Refuse links and sharing for write or delete.
    let held =
        std::fs::File::options().read(true).custom_flags(0x0020_0000).share_mode(1).open(file).map_err(save_error)?;
    let meta = held.metadata().map_err(save_error)?;
    if !meta.is_file() || !exact_size(release, meta.len()) {
        note(Problem::UpdateDamaged, Detail::None);
        return Err(tr("The downloaded file did not match the update.").into());
    }
    let sums = shoko_core::checksums(file, &Default::default()).map_err(|e| {
        crate::jobs::trouble(Problem::UpdateSave, &e);
        crate::jobs::explain(&e)
    })?;
    if sums.sha256 != release.sha256 {
        note(Problem::UpdateDamaged, Detail::None);
        return Err(tr("The download was damaged. Shoko won't run it.").into());
    }
    let mut command = curl(&format!("{}.sig", release.url(REPO)), 30);
    let out = command.args(["--fail", "--max-filesize", "4000"]).output();
    let sig = out.ok().filter(|o| o.status.success()).ok_or_else(|| {
        note(Problem::UpdateUnsafe, Detail::None);
        tr("The update's signature couldn't be fetched. Try again.")
    })?;
    let setup = std::fs::read(file).map_err(|e| fill("The update couldn't be read ({why}).", &[("why", &e)]))?;
    match genuine(&setup, &sig.stdout, &release.version) {
        true => {
            if let Ok(relative) = file.strip_prefix(folder) {
                shoko_shell::copies::finished(folder, &[relative.to_owned()].into());
            }
            leftover.kept = true;
            Ok(Verified { path: file.to_path_buf(), _file: held, _parents: std::mem::take(&mut leftover.parents) })
        }
        false => {
            note(Problem::UpdateUnsafe, Detail::None);
            Err(tr("Shoko couldn't verify the maker's signature. The update won't run.").into())
        }
    }
}

/// A download that failed or didn't check out goes again, with the new folder Shoko made for it seconds before.
/// The file goes while its folders are still held (so nobody can swap them), the empty folder after.
struct Leftover<'a> {
    file: &'a Path,
    parents: Vec<shoko_core::HeldDirectory>,
    kept: bool,
}

impl Drop for Leftover<'_> {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_file(self.file);
            self.parents.clear();
            let _ = std::fs::remove_dir(crate::jobs::parent(self.file));
        }
    }
}

fn exact_size(release: &Release, bytes: u64) -> bool {
    bytes == release.size && (1..=MOST).contains(&bytes)
}

fn signed_name(comment: &str, version: &str) -> bool {
    let name = format!("Shoko-Setup-{version}.exe");
    let mut files = comment.split('\t').filter_map(|p| p.trim().strip_prefix("file:"));
    files.next() == Some(name.as_str()) && files.next().is_none()
}

/// Signed with the suite's key, and for this version: an old setup can't pose as a new one.
fn genuine(setup: &[u8], sig: &[u8], version: &str) -> bool {
    let check = || {
        let sig = String::from_utf8(base64(sig)?).ok()?;
        let sig = minisign_verify::Signature::decode(&sig).ok()?;
        minisign_verify::PublicKey::from_base64(KEY).ok()?.verify(setup, &sig, false).ok()?;
        signed_name(sig.trusted_comment(), version).then_some(())
    };
    check().is_some()
}

fn base64(text: &[u8]) -> Option<Vec<u8>> {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut out, mut bits, mut have) = (Vec::new(), 0u32, 0);
    for c in text.trim_ascii().iter().filter(|&&c| c != b'=') {
        bits = bits << 6 | LETTERS.iter().position(|l| l == c)? as u32;
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_download_leaves_nothing() {
        let folder = std::env::temp_dir().join(format!("shoko-update-test-{}", crate::app::stamp()));
        let file = folder.join(SETUP);
        for kept in [false, true] {
            let parents = shoko_core::hold_folders(&folder, true).unwrap();
            std::fs::write(&file, "half a download").unwrap();
            drop(Leftover { file: &file, parents, kept });
            assert_eq!(file.exists(), kept);
            assert_eq!(folder.exists(), kept);
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    fn answer(tag: &str, notes: &str) -> String {
        let asset = |name: &str, size: u64, sum: char| {
            format!(
                r#"{{"name":"{name}","uploader":{{"id":1}},"size": {size},"digest": "sha256:{}","download_count":3,
                "browser_download_url":"https://github.com/o/r/releases/download/{tag}/{name}"}}"#,
                sum.to_string().repeat(64)
            )
        };
        let (other, setup) = (asset("Other.exe", 7, 'b'), asset(SETUP, 9, 'A'));
        format!(r#"{{"url":"x","tag_name": "{tag}","assets":[{other},{setup}],"body":"{notes}"}}"#)
    }

    /// The setup build-support/make-setup.ps1 just made is one Shoko would accept. The build runs this.
    #[test]
    #[ignore]
    fn own_setup() {
        let setup = std::fs::read("../../dist/Shoko-Setup.exe").unwrap();
        let sig = std::fs::read("../../dist/Shoko-Setup.exe.sig").unwrap();
        assert!(genuine(&setup, &sig, VERSION));
        assert!(!genuine(&setup, &sig, "99.0.0"), "another version");
        assert!(!genuine(&setup[1..], &sig, VERSION), "another file");
    }

    #[test]
    fn only_one_matching_name_and_exact_length() {
        let good = "timestamp:1\tfile:Shoko-Setup-1.2.3.exe";
        assert!(signed_name(good, "1.2.3"));
        assert!(!signed_name(good, "1.2.4"));
        assert!(!signed_name(&format!("{good}\tfile:other.exe"), "1.2.3"));
        let release = parse(&answer("v1.2.3", ""), "o/r").unwrap();
        for size in [0, 8, 10, MOST + 1] {
            assert!(!exact_size(&release, size));
        }
        assert!(exact_size(&release, 9));
    }

    #[test]
    fn unsigned_updates_are_refused() {
        assert!(!genuine(b"setup", b"", VERSION) && !genuine(b"setup", b"bm90IGEgc2lnbmF0dXJl", VERSION));
        assert_eq!(base64(b"U2hva28=\n").unwrap(), b"Shoko");
        assert_eq!(base64(b"no!"), None);
        assert!(minisign_verify::PublicKey::from_base64(KEY).is_ok());
    }

    #[test]
    fn reads_github() {
        let good = Release { version: "1.2.3".into(), sha256: "a".repeat(64), size: 9 };
        assert_eq!(parse(&answer("v1.2.3", "Hi"), "o/r"), Some(good.clone()));
        let trick = r#"\"tag_name\":\"v9.9.9\" \"digest\":\"sha256:00\""#;
        assert_eq!(parse(&answer("v1.2.3", trick), "o/r"), Some(good));
        for bad in [answer("v1.2", ""), answer("v1.2.3-beta", ""), answer("v1.2.3/..", ""), "{}".into(), "".into()] {
            assert_eq!(parse(&bad, "o/r"), None);
        }
        // Someone else's repository, or no checksum.
        assert_eq!(parse(&answer("v1.2.3", ""), "o/other"), None);
        assert_eq!(parse(&answer("v1.2.3", "").replace("sha256:A", "md5:A"), "o/r"), None);
        assert!(number("0.10.0") > number("0.9.9"));
    }
}
