//! Who may connect without a consent prompt, and with which rights:
//! `<config>/authorized_viewers` (SPEC §16, H3).
//!
//! **v1** (no header): one viewer fingerprint per line, optional label after it,
//! `#` comments. Every v1 entry keeps today's behaviour: full rights
//! (view + control + login), no expiry.
//!
//! **v2** starts with the header line [`V2_HEADER`]. Each entry is
//!
//! ```text
//! ABCD-EFGH-IJKL-MNOP-QRST-UVWX scopes=view,control kind=agent until=2026-12-31T18:00:00Z label="Guardian"
//! ```
//!
//! * `scopes=` comma list of `view`, `control`, `login` (must include `view`).
//!   Default: `view,control,login` for `kind=viewer`, `view,control` for
//!   `kind=agent` — agents never get `login` unless it is written explicitly.
//! * `kind=viewer|agent` (default `viewer`).
//! * `until=` UTC expiry `YYYY-MM-DDTHH:MM:SSZ`; after it the key is refused
//!   and live sessions end.
//! * `state=revoked`: the key is refused outright (no consent prompt either).
//! * `label="…"` free text (`\"` and `\\` escapes).
//!
//! The v2 parser is strict: an unknown field or scope, a duplicate field or
//! fingerprint, or a malformed value makes the whole file invalid, and the
//! host then refuses every connection (fail closed) until it is fixed.
//!
//! The host re-reads the file on every connection and watches it during a
//! session, so `freedomdesk authorize` / `revoke` take effect at once.
//!
//! Permissions: writes are atomic. On Unix the file is owner-writable and
//! world-readable (0644): under `freedomdesk service` the host runs as the
//! session user and must read the root-owned list; it holds public
//! fingerprints only, so integrity (who can write) is what matters. On Windows
//! it gets the user-only ACL.

use anyhow::{bail, Context, Result};
use fd_crypto::normalize_fingerprint;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const V2_HEADER: &str = "#! freedomdesk authorized_viewers v2";

pub fn path(dir: &Path) -> PathBuf {
    dir.join("authorized_viewers")
}

// ------------------------------------------------------------ model

/// What a session may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Scopes {
    /// Receive video (required for every key).
    pub view: bool,
    /// Send input and write the host clipboard.
    pub control: bool,
    /// Use the login (greeter) and lock screen.
    pub login: bool,
}

impl Scopes {
    pub const FULL: Scopes = Scopes { view: true, control: true, login: true };
    pub const VIEW: Scopes = Scopes { view: true, control: false, login: false };

    pub fn default_for(kind: Kind) -> Scopes {
        match kind {
            Kind::Viewer => Scopes::FULL,
            Kind::Agent => Scopes { view: true, control: true, login: false },
        }
    }

    /// Both sets' rights (used for the global `--view-only` cap).
    pub fn intersect(self, o: Scopes) -> Scopes {
        Scopes { view: self.view && o.view, control: self.control && o.control, login: self.login && o.login }
    }

    pub fn parse(s: &str) -> Result<Scopes> {
        let mut sc = Scopes::default();
        if s.is_empty() {
            bail!("empty scopes");
        }
        for part in s.split(',') {
            let flag = match part {
                "view" => &mut sc.view,
                "control" => &mut sc.control,
                "login" => &mut sc.login,
                other => bail!("unknown scope {other:?} (known: view, control, login)"),
            };
            if *flag {
                bail!("scope {part:?} listed twice");
            }
            *flag = true;
        }
        if !sc.view {
            bail!("scopes must include \"view\"");
        }
        Ok(sc)
    }
}

impl std::fmt::Display for Scopes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut v = Vec::new();
        if self.view {
            v.push("view");
        }
        if self.control {
            v.push("control");
        }
        if self.login {
            v.push("login");
        }
        f.write_str(&v.join(","))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Viewer,
    Agent,
}

impl Kind {
    pub fn parse(s: &str) -> Result<Kind> {
        match s {
            "viewer" => Ok(Kind::Viewer),
            "agent" => Ok(Kind::Agent),
            other => bail!("unknown kind {other:?} (viewer or agent)"),
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Viewer => "viewer",
            Kind::Agent => "agent",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Normalised (24 base32 chars, no dashes).
    pub fp: String,
    pub label: String,
    pub kind: Kind,
    pub scopes: Scopes,
    /// Unix seconds (UTC) after which the key is refused.
    pub until: Option<u64>,
    pub revoked: bool,
}

impl Entry {
    pub fn new(fp: &str, kind: Kind) -> Entry {
        Entry { fp: normalize_fingerprint(fp), label: String::new(), kind, scopes: Scopes::default_for(kind), until: None, revoked: false }
    }
}

/// The parsed file. `entries` keeps file order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessList {
    pub entries: Vec<Entry>,
    /// The file was v1 (written back as v2 on the next change).
    pub v1: bool,
}

/// What the list says about one key at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Allowed { scopes: Scopes, kind: Kind, label: String, until: Option<u64> },
    Revoked,
    Expired,
    NotListed,
}

impl AccessList {
    pub fn find(&self, fp: &str) -> Option<&Entry> {
        let fp = normalize_fingerprint(fp);
        self.entries.iter().find(|e| e.fp == fp)
    }

    pub fn decide(&self, fp: &str, now: u64) -> Decision {
        match self.find(fp) {
            None => Decision::NotListed,
            Some(e) if e.revoked => Decision::Revoked,
            Some(e) if e.until.is_some_and(|u| now >= u) => Decision::Expired,
            Some(e) => Decision::Allowed { scopes: e.scopes, kind: e.kind, label: e.label.clone(), until: e.until },
        }
    }

    /// Add or replace the entry for `e.fp`.
    pub fn upsert(&mut self, e: Entry) {
        match self.entries.iter_mut().find(|x| x.fp == e.fp) {
            Some(x) => *x = e,
            None => self.entries.push(e),
        }
    }

    pub fn to_text(&self) -> String {
        let mut out = format!("{V2_HEADER}\n# fingerprint scopes=view,control,login kind=viewer|agent until=YYYY-MM-DDTHH:MM:SSZ state=revoked label=\"...\"\n");
        for e in &self.entries {
            out.push_str(&pretty_fp(&e.fp));
            out.push_str(&format!(" scopes={} kind={}", e.scopes, e.kind.as_str()));
            if let Some(u) = e.until {
                out.push_str(&format!(" until={}", format_utc(u)));
            }
            if e.revoked {
                out.push_str(" state=revoked");
            }
            if !e.label.is_empty() {
                out.push_str(&format!(" label=\"{}\"", e.label.replace('\\', "\\\\").replace('"', "\\\"")));
            }
            out.push('\n');
        }
        out
    }
}

pub fn pretty_fp(fp: &str) -> String {
    fp.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join("-")
}

pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn valid_fp(fp: &str) -> bool {
    fp.len() == 24 && fp.chars().all(|c| c.is_ascii_uppercase() || ('2'..='7').contains(&c))
}

// ------------------------------------------------------------ parsing

pub fn parse(text: &str) -> Result<AccessList> {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty());
    match first {
        Some(V2_HEADER) => parse_v2(text),
        // A damaged or unknown header must not fall back to v1 (full rights).
        Some(h) if h.starts_with("#!") => bail!("authorized_viewers: unknown header {:?}", crate::consent::sanitize(h, 60)),
        _ => parse_v1(text),
    }
}

/// v1 is lenient, exactly as before H3: bad lines are skipped. But a line
/// carrying v2 fields means a v2 file lost its header: refuse it rather than
/// grant every key full rights.
fn parse_v1(text: &str) -> Result<AccessList> {
    let mut entries: Vec<Entry> = Vec::new();
    for l in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if l.split_whitespace().skip(1).any(|t| ["scopes=", "kind=", "until=", "state=", "label="].iter().any(|k| t.starts_with(k))) {
            bail!("authorized_viewers: v2 fields without the v2 header line ({V2_HEADER:?})");
        }
        let mut it = l.splitn(2, char::is_whitespace);
        let fp = normalize_fingerprint(it.next().unwrap_or(""));
        if fp.len() != 24 || entries.iter().any(|e| e.fp == fp) {
            continue;
        }
        let mut e = Entry::new(&fp, Kind::Viewer);
        e.label = crate::consent::sanitize(it.next().unwrap_or("").trim(), 64);
        entries.push(e);
    }
    Ok(AccessList { entries, v1: true })
}

fn parse_v2(text: &str) -> Result<AccessList> {
    let mut list = AccessList::default();
    let mut header_seen = false;
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        let ctx = || format!("authorized_viewers line {}", n + 1);
        if line.is_empty() {
            continue;
        }
        if !header_seen {
            header_seen = line == V2_HEADER;
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let e = parse_entry(line).with_context(ctx)?;
        if list.find(&e.fp).is_some() {
            return Err(anyhow::anyhow!("fingerprint {} listed twice", pretty_fp(&e.fp))).with_context(ctx);
        }
        list.entries.push(e);
    }
    Ok(list)
}

fn parse_entry(line: &str) -> Result<Entry> {
    let (fp_raw, mut rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let fp = normalize_fingerprint(fp_raw);
    if !valid_fp(&fp) || fp_raw.chars().any(|c| !(c.is_ascii_alphanumeric() || c == '-')) {
        bail!("not a fingerprint: {:?}", crate::consent::sanitize(fp_raw, 40));
    }
    let (mut scopes, mut kind, mut until, mut revoked, mut label) = (None, None, None, false, None);
    let mut seen: Vec<&str> = Vec::new();
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let Some((key, after)) = rest.split_once('=') else {
            bail!("expected key=value, got {:?}", crate::consent::sanitize(rest, 40));
        };
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_lowercase()) {
            bail!("bad field name {:?}", crate::consent::sanitize(key, 20));
        }
        if seen.contains(&key) {
            bail!("field {key:?} given twice");
        }
        let (value, next) = if key == "label" {
            take_quoted(after)?
        } else {
            let end = after.find(char::is_whitespace).unwrap_or(after.len());
            (after[..end].to_string(), &after[end..])
        };
        rest = next;
        match key {
            "scopes" => scopes = Some(Scopes::parse(&value)?),
            "kind" => kind = Some(Kind::parse(&value)?),
            "until" => until = Some(parse_utc(&value)?),
            "state" => {
                if value != "revoked" {
                    bail!("unknown state {:?} (only \"revoked\")", crate::consent::sanitize(&value, 20));
                }
                revoked = true;
            }
            "label" => label = Some(value),
            other => bail!("unknown field {other:?}"),
        }
        seen.push(match key {
            "scopes" => "scopes",
            "kind" => "kind",
            "until" => "until",
            "state" => "state",
            _ => "label",
        });
    }
    let kind = kind.unwrap_or_default();
    Ok(Entry {
        fp,
        label: crate::consent::sanitize(&label.unwrap_or_default(), 64),
        kind,
        scopes: scopes.unwrap_or_else(|| Scopes::default_for(kind)),
        until,
        revoked,
    })
}

/// `"..."` with `\"` / `\\` escapes; returns (value, rest after the quote).
fn take_quoted(s: &str) -> Result<(String, &str)> {
    let Some(body) = s.strip_prefix('"') else { bail!("label must be quoted") };
    let mut out = String::new();
    let mut chars = body.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => {
                let rest = &body[i + 1..];
                if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                    bail!("text after closing quote");
                }
                return Ok((out, rest));
            }
            '\\' => match chars.next() {
                Some((_, e @ ('"' | '\\'))) => out.push(e),
                _ => bail!("bad escape in label"),
            },
            c if c.is_control() => bail!("control character in label"),
            c => out.push(c),
        }
        if out.len() > 256 {
            bail!("label too long");
        }
    }
    bail!("unterminated label")
}

// ------------------------------------------------------------ time

/// `YYYY-MM-DDTHH:MM:SSZ` (UTC only) → unix seconds.
pub fn parse_utc(s: &str) -> Result<u64> {
    let b = s.as_bytes();
    let ok_shape = b.len() == 20
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
        && b[19] == b'Z'
        && [0..4, 5..7, 8..10, 11..13, 14..16, 17..19].iter().all(|r| b[r.clone()].iter().all(u8::is_ascii_digit));
    if !ok_shape {
        bail!("bad time {:?} (want YYYY-MM-DDTHH:MM:SSZ, UTC)", crate::consent::sanitize(s, 30));
    }
    let n = |r: std::ops::Range<usize>| s[r].parse::<u64>().unwrap_or(0);
    let (y, mo, d, h, mi, se) = (n(0..4), n(5..7), n(8..10), n(11..13), n(14..16), n(17..19));
    if !(1970..=9999).contains(&y) || !(1..=12).contains(&mo) || d < 1 || d > days_in_month(y, mo) || h > 23 || mi > 59 || se > 59 {
        bail!("time out of range: {s}");
    }
    Ok(days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + se)
}

pub fn format_utc(t: u64) -> String {
    let (y, mo, d) = civil_from_days(t / 86400);
    let s = t % 86400;
    format!("{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

fn is_leap(y: u64) -> bool {
    (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400)
}

fn days_in_month(y: u64, m: u64) -> u64 {
    match m {
        2 if is_leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm, years >= 1970).
fn days_from_civil(y: u64, m: u64, d: u64) -> u64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: u64) -> (u64, u64, u64) {
    let z = z + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    (y, m, d)
}

/// `--until` on the CLI: a duration (`30m`, `8h`, `7d`, `2w`), an absolute
/// `YYYY-MM-DDTHH:MM:SSZ`, or `never`.
pub fn parse_until_arg(s: &str, now: u64) -> Result<Option<u64>> {
    if s == "never" {
        return Ok(None);
    }
    if let Some(unit) = s.chars().last().filter(|c| "mhdw".contains(*c)) {
        if let Ok(n) = s[..s.len() - 1].parse::<u64>() {
            let mul = match unit {
                'm' => 60,
                'h' => 3600,
                'd' => 86400,
                _ => 7 * 86400,
            };
            if n == 0 {
                bail!("--until must be in the future");
            }
            return Ok(Some(now.saturating_add(n.saturating_mul(mul))));
        }
    }
    let t = parse_utc(s).context("--until: use e.g. 8h, 7d, 2w, never, or 2026-12-31T18:00:00Z")?;
    if t <= now {
        bail!("--until is in the past");
    }
    Ok(Some(t))
}

// ------------------------------------------------------------ files

/// Read the list. Missing file = empty. Unreadable or invalid = error (the
/// host then refuses all connections: fail closed).
pub fn load_list(dir: &Path) -> Result<AccessList> {
    match std::fs::read_to_string(path(dir)) {
        Ok(t) => parse(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(AccessList::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path(dir).display())),
    }
}

/// (normalised fingerprint, label) of keys that may connect now (v1 API, used
/// for display).
pub fn load(dir: &Path) -> Vec<(String, String)> {
    match load_list(dir) {
        Ok(l) => {
            let now = now_unix();
            l.entries
                .into_iter()
                .filter(|e| !e.revoked && e.until.is_none_or(|u| now < u))
                .map(|e| (e.fp, e.label))
                .collect()
        }
        Err(e) => {
            log::warn!("{e:#} — nobody is authorised for unattended access");
            Vec::new()
        }
    }
}

/// Label of `fp` if it may connect unattended now.
#[cfg(test)]
pub fn lookup(dir: &Path, fp: &str) -> Option<String> {
    let fp = normalize_fingerprint(fp);
    load(dir).into_iter().find(|(f, _)| *f == fp).map(|(_, l)| l)
}

/// Atomic write of the whole list (always v2).
pub fn save_list(dir: &Path, list: &AccessList) -> Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    let p = path(dir);
    let tmp = p.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o644); // see module docs: readable by the session-user host
    }
    let mut f = opts.open(&tmp).with_context(|| format!("writing {}", tmp.display()))?;
    #[cfg(windows)]
    fd_crypto::restrict_to_owner(&tmp)?;
    f.write_all(list.to_text().as_bytes())?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, &p)?;
    Ok(())
}

// ------------------------------------------------------------ CLI

#[derive(clap::Args)]
pub struct AuthorizeArgs {
    /// Viewer fingerprint as shown by `freedomdesk id` on the viewer.
    fingerprint: Option<String>,
    /// Label to remember the device by (e.g. "petar-macbook").
    #[arg(long, default_value = "")]
    label: String,
    /// What the key may do: comma list of view, control, login.
    /// Default: view,control,login for a viewer; view,control for an agent.
    #[arg(long, value_name = "SCOPES")]
    scope: Option<String>,
    /// `viewer` (a person) or `agent` (an AI agent; never gets `login` unless given in --scope).
    #[arg(long, default_value = "viewer")]
    kind: String,
    /// Expiry: a duration (30m, 8h, 7d, 2w), YYYY-MM-DDTHH:MM:SSZ (UTC), or never.
    #[arg(long, default_value = "never")]
    until: String,
    /// Show the list instead of changing it.
    #[arg(long, conflicts_with_all = ["scope", "until", "label"])]
    list: bool,
}

pub fn run(dir: &Path, a: AuthorizeArgs) -> Result<()> {
    let mut list = load_list(dir).context("the access list is invalid; fix or remove it first")?;
    if a.list {
        print_list(&list);
        return Ok(());
    }
    let Some(fp_raw) = a.fingerprint else { bail!("give a fingerprint, or --list") };
    let fp = normalize_fingerprint(&fp_raw);
    if !valid_fp(&fp) {
        bail!("not a FreedomDesk fingerprint (expected 24 base32 chars like ABCD-EFGH-IJKL-MNOP-QRST-UVWX)");
    }
    let kind = Kind::parse(&a.kind)?;
    let mut e = Entry::new(&fp, kind);
    if let Some(s) = &a.scope {
        e.scopes = Scopes::parse(s)?;
    }
    e.until = parse_until_arg(&a.until, now_unix())?;
    e.label = crate::consent::sanitize(&a.label, 64);
    let replaced = list.find(&fp).is_some();
    list.upsert(e.clone());
    save_list(dir, &list)?;
    println!(
        "{} {} ({}) scopes={}{} — no consent prompt for this key. File: {}",
        if replaced { "Updated" } else { "Authorised" },
        pretty_fp(&fp),
        kind.as_str(),
        e.scopes,
        e.until.map(|u| format!(" until={}", format_utc(u))).unwrap_or_default(),
        path(dir).display()
    );
    if e.scopes.login && kind == Kind::Agent {
        println!("Note: this agent key may use the login and lock screens.");
    }
    Ok(())
}

fn print_list(list: &AccessList) {
    if list.entries.is_empty() {
        println!("No authorised keys.");
        return;
    }
    let now = now_unix();
    for e in &list.entries {
        let state = match list.decide(&e.fp, now) {
            Decision::Revoked => "REVOKED".to_string(),
            Decision::Expired => "EXPIRED".to_string(),
            _ => "active".to_string(),
        };
        println!(
            "{} {:<7} {:<6} scopes={:<18} until={:<20} {}",
            pretty_fp(&e.fp),
            state,
            e.kind.as_str(),
            e.scopes.to_string(),
            e.until.map(format_utc).unwrap_or_else(|| "never".into()),
            e.label
        );
    }
}

#[derive(clap::Args)]
pub struct RevokeArgs {
    /// Fingerprint of the key to revoke.
    fingerprint: String,
    /// Delete the entry instead of keeping it as `state=revoked`. A deleted
    /// key can still ask for consent; a revoked one cannot.
    #[arg(long)]
    delete: bool,
}

/// Revoke a key: refused from now on; hosts watching this file end its live
/// sessions within a fraction of a second.
pub fn revoke(dir: &Path, a: RevokeArgs) -> Result<()> {
    let fp = normalize_fingerprint(&a.fingerprint);
    if !valid_fp(&fp) {
        bail!("not a FreedomDesk fingerprint");
    }
    let mut list = load_list(dir).context("the access list is invalid; fix or remove it first")?;
    if a.delete {
        let before = list.entries.len();
        list.entries.retain(|e| e.fp != fp);
        if list.entries.len() == before {
            println!("{} was not in the list.", pretty_fp(&fp));
            return Ok(());
        }
    } else {
        let mut e = list.find(&fp).cloned().unwrap_or_else(|| Entry::new(&fp, Kind::Viewer));
        e.revoked = true;
        list.upsert(e);
    }
    save_list(dir, &list)?;
    println!(
        "{} {}: live sessions with this key end now; new connections are refused.",
        if a.delete { "Removed" } else { "Revoked" },
        pretty_fp(&fp)
    );
    Ok(())
}

// ------------------------------------------------------------ kill switch (host)

/// `<config>/sessions.kill`: written by `freedomdesk kill`. Hosts end every
/// session that started before `at`; with `hold` they also refuse new ones
/// until `freedomdesk kill --clear`.
pub const KILL_FILE: &str = "sessions.kill";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KillState {
    /// Unix milliseconds.
    pub at_ms: u64,
    pub hold: bool,
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Read the kill file. Missing = None. Present but unreadable or garbled =
/// a held kill at time 0 (fail closed).
pub fn kill_state(dir: &Path) -> Option<KillState> {
    let p = dir.join(KILL_FILE);
    let text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return Some(KillState { at_ms: u64::MAX, hold: true }),
    };
    let mut at = None;
    let mut hold = None;
    for part in text.split_whitespace() {
        match part.split_once('=') {
            Some(("at", v)) => at = v.parse::<u64>().ok(),
            Some(("hold", "yes")) => hold = Some(true),
            Some(("hold", "no")) => hold = Some(false),
            _ => {}
        }
    }
    match (at, hold) {
        (Some(at_ms), Some(hold)) => Some(KillState { at_ms, hold }),
        _ => Some(KillState { at_ms: u64::MAX, hold: true }),
    }
}

#[derive(clap::Args)]
pub struct KillArgs {
    /// Also refuse new sessions until `freedomdesk kill --clear`.
    #[arg(long)]
    hold: bool,
    /// Remove the kill file (allow sessions again).
    #[arg(long, conflicts_with = "hold")]
    clear: bool,
}

pub fn kill(dir: &Path, a: KillArgs) -> Result<()> {
    use std::io::Write;
    let p = dir.join(KILL_FILE);
    if a.clear {
        match std::fs::remove_file(&p) {
            Ok(()) => println!("Kill switch cleared: new sessions are allowed."),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => println!("No kill switch was set."),
            Err(e) => return Err(e).with_context(|| format!("removing {}", p.display())),
        }
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    let tmp = p.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o644);
    }
    let mut f = opts.open(&tmp).with_context(|| format!("writing {}", tmp.display()))?;
    writeln!(f, "at={} hold={}", now_ms(), if a.hold { "yes" } else { "no" })?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, &p)?;
    println!(
        "All sessions end now.{}",
        if a.hold { " New sessions are refused until `freedomdesk kill --clear`." } else { "" }
    );
    Ok(())
}

/// How often hosts re-check the kill file, the access list and expiry.
pub const WATCH_EVERY: Duration = Duration::from_millis(100);

#[cfg(test)]
mod tests;
