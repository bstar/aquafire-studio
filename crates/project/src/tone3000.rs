//! TONE3000 (tone3000.com): browse the most-downloaded captures and IRs, and download the ones
//! the user picks into the album's Tone library.
//!
//! Signing in uses the OAuth device flow with the app's publishable key
//! (`~/.config/aquafire-studio/tone3000-client-id`); the token is kept in
//! `~/.config/aquafire-studio/tone3000-token.json` (mode 600) and refreshed when it runs out.
//!
//! TONE3000's terms: no bulk downloads, scraping or mirroring; download only what the user asks
//! for, and keep creator names and licences. So nothing here runs unless the user clicks, and
//! every downloaded folder gets a `tone3000.json` naming the tone, its creator, licence and URL.
//!
//! HTTP goes through the system `curl` (the token is passed on stdin, never on the command line).

use serde_json::Value;
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const API: &str = "https://www.tone3000.com/api/v1";
/// The sidecar every downloaded tone folder gets.
pub const SIDECAR: &str = "tone3000.json";
/// How many models a first Download takes from a big pack (spread across it); "Get all" takes the rest.
pub const FIRST_TAKE: usize = 12;

fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from(".config"))
        .join("aquafire-studio")
}

fn token_path() -> PathBuf {
    config_dir().join("tone3000-token.json")
}

fn client_id() -> Result<String, String> {
    let p = config_dir().join("tone3000-client-id");
    std::fs::read_to_string(&p)
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("No TONE3000 app key: put the publishable key (t3k_pub_…) in {}", p.display()))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Quotes a value for a curl config file.
fn q(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// One HTTP request through curl. `form` makes it a POST. With `out`, the body goes to that file.
fn http(url: &str, form: &[(&str, &str)], bearer: Option<&str>, out: Option<&Path>) -> Result<(u16, Vec<u8>), String> {
    let mut cfg = format!("url = {}\nsilent\nshow-error\nlocation\nmax-time = 120\nuser-agent = \"aquafire-studio\"\nwrite-out = \"\\n%{{http_code}}\"\n", q(url));
    if let Some(t) = bearer {
        cfg += &format!("header = {}\n", q(&format!("Authorization: Bearer {t}")));
    }
    for (k, v) in form {
        cfg += &format!("data-urlencode = {}\n", q(&format!("{k}={v}")));
    }
    if let Some(o) = out {
        cfg += &format!("output = {}\n", q(&o.display().to_string()));
    }
    let mut child = Command::new("curl")
        .args(["--config", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("couldn't run curl: {e}"))?;
    child.stdin.take().ok_or("curl stdin")?.write_all(cfg.as_bytes()).map_err(|e| e.to_string())?;
    let o = child.wait_with_output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(format!("network: {}", String::from_utf8_lossy(&o.stderr).trim()));
    }
    let mut body = o.stdout;
    let cut = body.iter().rposition(|b| *b == b'\n').ok_or("curl gave no status")?;
    let code = String::from_utf8_lossy(&body[cut + 1..]).trim().parse::<u16>().map_err(|_| "curl gave no status".to_string())?;
    body.truncate(cut);
    Ok((code, body))
}

fn json(body: &[u8]) -> Result<Value, String> {
    serde_json::from_slice(body).map_err(|e| format!("TONE3000 sent something unreadable: {e}"))
}

fn api_error(code: u16, body: &[u8]) -> String {
    let v = serde_json::from_slice::<Value>(body).ok();
    let msg = v
        .as_ref()
        .and_then(|v| v.get("error_description").or(v.get("message")).or(v.get("error")))
        .and_then(Value::as_str)
        .map(str::to_string);
    match (code, msg) {
        (429, _) => "TONE3000 says slow down (rate limit); try again in a minute.".into(),
        (_, Some(m)) => format!("TONE3000: {m} ({code})"),
        _ => format!("TONE3000 answered {code}"),
    }
}

// ---------------------------------------------------------------- sign in

/// Whether a token is saved (it may need a refresh, which happens on use).
pub fn signed_in() -> bool {
    std::fs::read(token_path()).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).is_some_and(|v| v.get("refresh_token").is_some() || v.get("access_token").is_some())
}

pub fn sign_out() {
    let _ = std::fs::remove_file(token_path());
}

fn save_token(mut v: Value) -> Result<(), String> {
    v["obtained_at"] = now().into();
    let p = token_path();
    std::fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).map_err(|e| e.to_string())?;
    let tmp = p.with_extension("json.part");
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp).map_err(|e| e.to_string())?;
        f.write_all(v.to_string().as_bytes()).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())
}

/// The first half of signing in: the code to show and the page to open.
#[derive(Debug, Clone)]
pub struct Device {
    pub device_code: String,
    pub user_code: String,
    pub url: String,
    pub interval: u64,
    pub expires_at: u64,
}

pub fn device_start() -> Result<Device, String> {
    let id = client_id()?;
    let (code, body) = http(&format!("{API}/oauth/device_authorization"), &[("client_id", &id)], None, None)?;
    if code != 200 {
        return Err(api_error(code, &body));
    }
    let v = json(&body)?;
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    Ok(Device {
        device_code: s("device_code"),
        user_code: s("user_code"),
        url: Some(s("verification_uri_complete")).filter(|u| !u.is_empty()).unwrap_or_else(|| s("verification_uri")),
        interval: v.get("interval").and_then(Value::as_u64).unwrap_or(5),
        expires_at: now() + v.get("expires_in").and_then(Value::as_u64).unwrap_or(600),
    })
}

/// Waits (blocking) until the user approves in the browser, then saves the token.
pub fn device_wait(d: &Device) -> Result<(), String> {
    let id = client_id()?;
    let mut interval = d.interval.max(1);
    loop {
        std::thread::sleep(Duration::from_secs(interval));
        if now() > d.expires_at {
            return Err("The sign-in code ran out; press Sign in again.".into());
        }
        let (code, body) = http(
            &format!("{API}/oauth/token"),
            &[("grant_type", "urn:ietf:params:oauth:grant-type:device_code"), ("device_code", &d.device_code), ("client_id", &id)],
            None,
            None,
        )?;
        if code == 200 {
            return save_token(json(&body)?);
        }
        let err = serde_json::from_slice::<Value>(&body).ok().and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string));
        match err.as_deref() {
            Some("authorization_pending") => {}
            Some("slow_down") => interval += 5,
            Some("access_denied") => return Err("Sign-in was declined on TONE3000.".into()),
            Some("expired_token") => return Err("The sign-in code ran out; press Sign in again.".into()),
            _ => return Err(api_error(code, &body)),
        }
    }
}

/// A usable access token, refreshed if it has run out.
fn access_token(force_refresh: bool) -> Result<String, String> {
    let v: Value = std::fs::read(token_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or("Not signed in to TONE3000.")?;
    let at = v.get("access_token").and_then(Value::as_str).unwrap_or_default();
    let expires = v.get("obtained_at").and_then(Value::as_u64).unwrap_or(0) + v.get("expires_in").and_then(Value::as_u64).unwrap_or(0);
    if !force_refresh && !at.is_empty() && now() + 60 < expires {
        return Ok(at.to_string());
    }
    let rt = v.get("refresh_token").and_then(Value::as_str).ok_or("TONE3000 sign-in ran out; sign in again.")?;
    let id = client_id()?;
    let (code, body) = http(&format!("{API}/oauth/token"), &[("grant_type", "refresh_token"), ("refresh_token", rt), ("client_id", &id)], None, None)?;
    if code != 200 {
        if code == 400 || code == 401 {
            sign_out();
            return Err("TONE3000 sign-in ran out; sign in again.".into());
        }
        return Err(api_error(code, &body));
    }
    let mut nv = json(&body)?;
    if nv.get("refresh_token").is_none() {
        nv["refresh_token"] = rt.into();
    }
    let at = nv.get("access_token").and_then(Value::as_str).unwrap_or_default().to_string();
    save_token(nv)?;
    Ok(at)
}

/// A GET with the token; refreshes once on 401.
fn get(url: &str, out: Option<&Path>) -> Result<Vec<u8>, String> {
    let mut tok = access_token(false)?;
    for attempt in 0..2 {
        let (code, body) = http(url, &[], Some(&tok), out)?;
        match code {
            200 => return Ok(body),
            401 if attempt == 0 => tok = access_token(true)?,
            _ => {
                let body = match out {
                    Some(p) => std::fs::read(p).unwrap_or_default(),
                    None => body,
                };
                return Err(api_error(code, &body));
            }
        }
    }
    Err("TONE3000 refused the sign-in; sign in again.".into())
}

// ---------------------------------------------------------------- browse

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    #[default]
    Downloads,
    Trending,
    Newest,
    BestMatch,
}

impl Sort {
    fn id(self) -> &'static str {
        match self {
            Sort::Downloads => "downloads-all-time",
            Sort::Trending => "trending",
            Sort::Newest => "newest",
            Sort::BestMatch => "best-match",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    /// Amp captures without a cab, and full rigs (amp + cab).
    #[default]
    Amps,
    AmpOnly,
    FullRig,
    Pedals,
    /// Cabinet IRs.
    Cabs,
}

impl Kind {
    fn query(self) -> (&'static str, &'static str) {
        match self {
            Kind::Amps => ("amp_amp-cab", "nam"),
            Kind::AmpOnly => ("amp", "nam"),
            Kind::FullRig => ("amp-cab", "nam"),
            Kind::Pedals => ("pedal", "nam"),
            Kind::Cabs => ("cab", "ir"),
        }
    }
    pub fn is_ir(self) -> bool {
        self == Kind::Cabs
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Search {
    pub query: String,
    pub sort: Sort,
    pub kind: Kind,
    pub page: u32,
}

/// One tone (a pack of captures or IRs) from the catalogue.
#[derive(Debug, Clone)]
pub struct Tone {
    pub id: u64,
    pub title: String,
    pub creator: String,
    pub gear: String,
    pub format: String,
    pub license: String,
    pub url: String,
    pub makes: Vec<String>,
    pub tags: Vec<String>,
    pub downloads: u64,
    pub favorites: u64,
    pub models: u64,
    pub a2_models: u64,
}

impl Tone {
    /// Non-commercial licences: fine to play with, not for a sold release.
    pub fn non_commercial(&self) -> bool {
        self.license.to_lowercase().contains("nc")
    }
    pub fn is_ir(&self) -> bool {
        self.format == "ir" || self.gear == "cab"
    }
}

#[derive(Debug, Clone)]
pub struct Page {
    pub tones: Vec<Tone>,
    pub total: u64,
    pub total_pages: u32,
}

pub const PAGE_SIZE: u32 = 25;

fn names(v: &Value, k: &str) -> Vec<String> {
    v.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.get("name").and_then(Value::as_str).map(str::to_string)).collect()).unwrap_or_default()
}

fn tone_of(v: &Value) -> Tone {
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
    let user = v.get("user");
    let creator = user
        .and_then(|u| u.get("display_name").and_then(Value::as_str).filter(|s| !s.is_empty()).or(u.get("username").and_then(Value::as_str)))
        .unwrap_or("?")
        .to_string();
    Tone {
        id: n("id"),
        title: s("title"),
        creator,
        gear: s("gear"),
        format: s("format"),
        license: s("license"),
        url: s("url"),
        makes: names(v, "makes"),
        tags: names(v, "tags"),
        downloads: n("downloads_count"),
        favorites: n("favorites_count"),
        models: n("models_count"),
        a2_models: n("a2_models_count"),
    }
}

fn enc(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            o.push(b as char);
        } else {
            o += &format!("%{b:02X}");
        }
    }
    o
}

pub fn search(s: &Search) -> Result<Page, String> {
    let (gears, format) = s.kind.query();
    let sort = if s.sort == Sort::BestMatch && s.query.trim().is_empty() { Sort::Downloads } else { s.sort };
    let mut url = format!("{API}/tones/search?page={}&page_size={PAGE_SIZE}&sort={}&gears={gears}&format={format}", s.page.max(1), sort.id());
    if !s.query.trim().is_empty() {
        url += &format!("&query={}", enc(s.query.trim()));
    }
    let v = json(&get(&url, None)?)?;
    Ok(Page {
        tones: v.get("data").and_then(Value::as_array).map(|a| a.iter().map(tone_of).collect()).unwrap_or_default(),
        total: v.get("total").and_then(Value::as_u64).unwrap_or(0),
        total_pages: v.get("total_pages").and_then(Value::as_u64).unwrap_or(1) as u32,
    })
}

// ---------------------------------------------------------------- download

#[derive(Debug, Clone)]
struct Model {
    id: u64,
    name: String,
    url: String,
    arch: String,
    hash: String,
}

fn models(tone: u64, arch: Option<u8>) -> Result<Vec<Model>, String> {
    let mut all = Vec::new();
    for page in 1..=10 {
        let mut url = format!("{API}/models?tone_id={tone}&page={page}&page_size=100");
        if let Some(a) = arch {
            url += &format!("&architecture={a}");
        }
        let v = json(&get(&url, None)?)?;
        let data = v.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
        for m in &data {
            let s = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
            all.push(Model { id: m.get("id").and_then(Value::as_u64).unwrap_or(0), name: s("name"), url: s("model_url"), arch: s("architecture_version"), hash: s("content_hash") });
        }
        if page as u64 >= v.get("total_pages").and_then(Value::as_u64).unwrap_or(1) || data.is_empty() {
            break;
        }
    }
    all.retain(|m| !m.url.is_empty());
    Ok(all)
}

/// `n` items spread evenly over the list (so a big pack keeps its range of gain settings).
fn spread<T: Clone>(items: &[T], n: usize) -> Vec<T> {
    if items.len() <= n || n < 2 {
        return items.iter().take(n).cloned().collect();
    }
    let step = (items.len() - 1) as f64 / (n - 1) as f64;
    (0..n).map(|i| items[(i as f64 * step).round() as usize].clone()).collect()
}

fn safe_name(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_alphanumeric() || " .,+()'&-_#".contains(c) { c } else { '_' }).collect();
    let t = t.trim().trim_matches('.').to_string();
    let t: String = t.chars().take(110).collect();
    if t.is_empty() { "model".into() } else { t }
}

/// The folder a tone downloads into: `amps/<title>` or `cabs/<title>`.
pub fn folder_for(album: &Path, tone: &Tone) -> PathBuf {
    let base = if tone.is_ir() { aquafire_studio_model::tone::CABS_DIR } else { aquafire_studio_model::tone::AMPS_DIR };
    album.join(base).join(safe_name(&tone.title))
}

#[derive(Debug, Clone)]
pub struct Got {
    pub folder: PathBuf,
    pub new_files: usize,
    pub have: usize,
    pub total: usize,
}

/// Downloads a tone's models the user asked for (`all`, or the first [`FIRST_TAKE`] spread over
/// the pack), A2 captures first. `progress(done, of)` is called as files land.
pub fn download(album: &Path, tone: &Tone, all: bool, progress: &dyn Fn(usize, usize)) -> Result<Got, String> {
    let mut list = if tone.is_ir() { models(tone.id, None)? } else { models(tone.id, Some(2))? };
    if list.is_empty() && !tone.is_ir() {
        list = models(tone.id, Some(1))?;
    }
    if list.is_empty() {
        return Err("This tone has no files to download.".into());
    }
    list.sort_by(|a, b| a.name.cmp(&b.name));
    let pick = if all { list.clone() } else { spread(&list, FIRST_TAKE) };
    let dir = existing_folder(album, tone.id).unwrap_or_else(|| folder_for(album, tone));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let side = dir.join(SIDECAR);
    let mut old: Vec<Value> = std::fs::read(&side)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.get("models").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    let have: HashSet<u64> = old.iter().filter_map(|m| m.get("model_id").and_then(Value::as_u64)).collect();
    let todo: Vec<&Model> = pick.iter().filter(|m| !have.contains(&m.id)).collect();
    let mut used: HashSet<String> = old.iter().filter_map(|m| m.get("file").and_then(Value::as_str).map(str::to_string)).collect();
    let mut new_files = 0;
    let write_side = |models: &[Value]| {
        let v = serde_json::json!({
            "source": "TONE3000",
            "tone_id": tone.id,
            "title": tone.title,
            "creator": tone.creator,
            "license": tone.license,
            "url": tone.url,
            "gear": tone.gear,
            "makes": tone.makes,
            "models_total": list.len(),
            "models": models,
        });
        let _ = std::fs::write(&side, serde_json::to_string_pretty(&v).unwrap_or_default());
    };
    for (i, m) in todo.iter().enumerate() {
        progress(i, todo.len());
        let ext = m.url.rsplit('/').next().and_then(|f| f.rsplit_once('.')).map(|(_, e)| e.to_lowercase()).filter(|e| e == "nam" || e == "wav").unwrap_or_else(|| if tone.is_ir() { "wav".into() } else { "nam".into() });
        let mut file = format!("{}.{ext}", safe_name(&m.name));
        let mut k = 2;
        while used.contains(&file) || dir.join(&file).exists() {
            file = format!("{} ({k}).{ext}", safe_name(&m.name));
            k += 1;
        }
        let part = dir.join(format!(".{file}.part"));
        let r = get(&m.url, Some(&part));
        if let Err(e) = r {
            let _ = std::fs::remove_file(&part);
            write_side(&old);
            return Err(e);
        }
        std::fs::rename(&part, dir.join(&file)).map_err(|e| e.to_string())?;
        used.insert(file.clone());
        old.push(serde_json::json!({ "model_id": m.id, "name": m.name, "file": file, "architecture": m.arch, "content_hash": m.hash }));
        new_files += 1;
        write_side(&old);
        std::thread::sleep(Duration::from_millis(400)); // gentle on the rate limit
    }
    write_side(&old);
    progress(todo.len(), todo.len());
    Ok(Got { folder: dir, new_files, have: old.len(), total: list.len() })
}

/// The folder a tone was downloaded into before (found by its sidecar), if any.
fn existing_folder(album: &Path, id: u64) -> Option<PathBuf> {
    [aquafire_studio_model::tone::AMPS_DIR, aquafire_studio_model::tone::CABS_DIR].iter().find_map(|base| {
        std::fs::read_dir(album.join(base)).ok()?.flatten().map(|e| e.path()).find(|d| {
            std::fs::read(d.join(SIDECAR)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| v.get("tone_id").and_then(Value::as_u64)) == Some(id)
        })
    })
}

/// What's already downloaded: tone id → (models here, models in the pack).
pub fn downloaded(album: &Path) -> std::collections::HashMap<u64, (usize, usize)> {
    let mut m = std::collections::HashMap::new();
    for base in [aquafire_studio_model::tone::AMPS_DIR, aquafire_studio_model::tone::CABS_DIR] {
        let Ok(rd) = std::fs::read_dir(album.join(base)) else { continue };
        for e in rd.flatten() {
            let Some(v) = std::fs::read(e.path().join(SIDECAR)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { continue };
            if let Some(id) = v.get("tone_id").and_then(Value::as_u64) {
                let have = v.get("models").and_then(Value::as_array).map_or(0, Vec::len);
                let total = v.get("models_total").and_then(Value::as_u64).unwrap_or(have as u64) as usize;
                m.insert(id, (have, total));
            }
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spread_keeps_both_ends() {
        let v: Vec<u32> = (0..50).collect();
        let s = spread(&v, 12);
        assert_eq!(s.len(), 12);
        assert_eq!((s[0], s[11]), (0, 49));
        assert_eq!(spread(&v[..5], 12).len(), 5);
    }

    #[test]
    fn names_are_safe() {
        assert_eq!(safe_name("JCM800 / P5 B5: M5"), "JCM800 _ P5 B5_ M5");
        assert_eq!(safe_name("../.."), "_");
        assert_eq!(safe_name("..."), "model");
        assert_eq!(enc("mark iic+"), "mark%20iic%2B");
    }

    #[test]
    fn tone_fields() {
        let v: Value = serde_json::from_str(r#"{"id":1071,"title":"Marshall JCM 800 2203","license":"cc-by-nc","gear":"amp","format":"nam","downloads_count":66978,"models_count":31,"a2_models_count":31,"user":{"username":"arthm","display_name":null},"makes":[{"name":"Marshall JCM800"}]}"#).unwrap();
        let t = tone_of(&v);
        assert_eq!((t.id, t.creator.as_str(), t.downloads), (1071, "arthm", 66978));
        assert!(t.non_commercial() && !t.is_ir());
        assert_eq!(t.makes, ["Marshall JCM800"]);
    }

    /// Talks to tone3000.com with the saved sign-in: `cargo test -p aquafire-studio-project -- --ignored live`.
    #[test]
    #[ignore]
    fn live_search() {
        let p = search(&Search { query: "matchless".into(), sort: Sort::Downloads, kind: Kind::Amps, page: 1 }).unwrap();
        assert!(p.total > 0 && !p.tones.is_empty());
        let m = models(p.tones[0].id, Some(2)).unwrap();
        eprintln!("{} {} · {} models · {:?}", p.total, p.tones[0].title, m.len(), m.first().map(|m| &m.url));
    }
}
