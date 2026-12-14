//! The transport of the panel: which requests reach the API.
use super::{PanelListener, admin, api::DraftConflict, approved};
use crate::{
    platform::{Os, Platform},
    settings::SettingFieldError,
};
use anyhow::{Context, Result, ensure};
use http_body_util::Full;
use hyper::{Method, Request, Response, body::Bytes};
use serde_json::{Value, json};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

/// The page, its tab icon, its fonts and its catalogs: path, content type, bytes. They
/// are as public as a login page. Every other request needs the owner. The fonts are Fira
/// Sans subsets shared with Rustylight (see scripts/subset-panel-fonts.py); Chinese and
/// Japanese come from the browser's own fonts. English is built into the page, the other
/// languages are loaded by the page that speaks them.
const ASSETS: [(&str, &str, &[u8]); 13] = [
    (
        "/",
        "text/html; charset=utf-8",
        include_bytes!("../../ui/dist/index.html"),
    ),
    (
        "/panel.css",
        "text/css; charset=utf-8",
        include_bytes!("../../ui/dist/panel.css"),
    ),
    (
        "/panel.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../../ui/dist/panel.js"),
    ),
    (
        "/favicon.svg",
        "image/svg+xml",
        include_bytes!("../../ui/dist/favicon.svg"),
    ),
    (
        "/fonts/fira-sans-400.woff2",
        "font/woff2",
        include_bytes!("../../ui/dist/fonts/fira-sans-400.woff2"),
    ),
    (
        "/fonts/fira-sans-500.woff2",
        "font/woff2",
        include_bytes!("../../ui/dist/fonts/fira-sans-500.woff2"),
    ),
    (
        "/fonts/fira-sans-600.woff2",
        "font/woff2",
        include_bytes!("../../ui/dist/fonts/fira-sans-600.woff2"),
    ),
    (
        "/fonts/fira-sans-xc-600.woff2",
        "font/woff2",
        include_bytes!("../../ui/dist/fonts/fira-sans-xc-600.woff2"),
    ),
    (
        "/fonts/fira-sans-xc-700.woff2",
        "font/woff2",
        include_bytes!("../../ui/dist/fonts/fira-sans-xc-700.woff2"),
    ),
    (
        "/i18n/de.json",
        "application/json; charset=utf-8",
        include_bytes!("../../ui/src/shared/i18n/de.json"),
    ),
    (
        "/i18n/es.json",
        "application/json; charset=utf-8",
        include_bytes!("../../ui/src/shared/i18n/es.json"),
    ),
    (
        "/i18n/ja.json",
        "application/json; charset=utf-8",
        include_bytes!("../../ui/src/shared/i18n/ja.json"),
    ),
    (
        "/i18n/zh.json",
        "application/json; charset=utf-8",
        include_bytes!("../../ui/src/shared/i18n/zh.json"),
    ),
];

const SESSION_COOKIE: &str = "__Host-rustyshine=";

/// Ties the panel of a service to the session of its owner. The service runs
/// outside that session, so a process inside it serves the panel.
pub trait OwnerSession: Send {
    /// The owner's session still holds this panel process.
    fn holds_panel(&self) -> bool;
    /// The owner is at the unlocked desktop.
    fn at_desktop(&self) -> bool;
    /// Whether streams may control elevated windows, as `/state` reports it.
    fn input_access(&self) -> Value;
    /// The owner changes that from the local panel.
    fn request_input_access(&self, request: Value) -> Result<()>;
    /// Whether the host starts with the computer, as `/state` reports it; None where
    /// the host has no such switch.
    fn autostart(&self) -> Option<bool> {
        None
    }
    fn set_autostart(&self, _enabled: bool) -> Result<()> {
        anyhow::bail!("This host has no startup switch")
    }
    /// The owner approved this command digest to run as administrator, where the host
    /// keeps such approvals apart from the owner's profile.
    fn elevated_game_approved(&self, _app: i32, _command: &str) -> bool {
        false
    }
    /// Ask the owner to approve running the command as administrator.
    fn approve_elevated_game(&self, _app: i32, _command: &str) -> Result<()> {
        anyhow::bail!("Games that run as administrator need the Rustyshine service")
    }
}

pub struct PanelHttp {
    port: u16,
    dir: PathBuf,
    /// Expected back with every change made from the loopback page.
    token: String,
    /// Proves the page was opened from the owner's link.
    access_key: String,
    vpn: Option<Ipv4Addr>,
    /// Where the owner's approvals of game commands are kept, on a host that
    /// launches games.
    approvals: Option<PathBuf>,
    owner_session: Option<Box<dyn OwnerSession>>,
    microphone_setup: Arc<Mutex<MicrophoneSetup>>,
    /// Installs the virtual microphone; a test puts its own here.
    install_microphone: fn() -> Result<()>,
}

/// The installation of the virtual microphone. It outlives the request that starts
/// it: Windows first asks the owner for administrator rights, then a driver installs.
/// It runs in this process because the prompt must appear in the owner's session.
#[derive(Default)]
struct MicrophoneSetup {
    running: bool,
    /// Why the last run failed.
    error: Option<String>,
    /// How many runs ended, so the page notices the end of the one it started.
    finished: u32,
}

impl MicrophoneSetup {
    fn view(&self) -> Value {
        json!({"running": self.running, "error": self.error, "finished": self.finished})
    }
}

struct Reply {
    status: u16,
    kind: &'static str,
    body: Bytes,
    cookie: Option<String>,
}

impl Reply {
    fn json(status: u16, value: &Value) -> Self {
        Self {
            status,
            kind: "application/json",
            body: value.to_string().into(),
            cookie: None,
        }
    }
    fn text(status: u16, text: &'static str) -> Self {
        Self {
            status,
            kind: "text/plain",
            body: Bytes::from_static(text.as_bytes()),
            cookie: None,
        }
    }
    /// Asked by someone who may not, with a hint for the owner.
    fn refused(hint: &str) -> Self {
        Self::json(403, &json!({"error": hint}))
    }
    /// A request the API did not accept. A stale draft is a conflict; a field error
    /// names its field.
    fn error(error: &anyhow::Error) -> Self {
        let mut body = json!({"error": error.to_string()});
        if let Some(field) = error.downcast_ref::<SettingFieldError>() {
            body["field"] = json!(field.field);
        }
        let status = if error.is::<DraftConflict>() {
            409
        } else {
            400
        };
        Self::json(status, &body)
    }
    fn with_cookie(mut self, cookie: String) -> Self {
        self.cookie = Some(cookie);
        self
    }
}

fn asset(path: &str) -> Option<(&'static str, &'static [u8])> {
    ASSETS
        .iter()
        .find(|(known, _, _)| *known == path)
        .map(|(_, kind, bytes)| (*kind, *bytes))
}

impl PanelHttp {
    /// The panel a host serves on loopback for its own owner.
    pub fn local(dir: PathBuf, port: u16, access_key: String, vpn: Option<Ipv4Addr>) -> Self {
        Self {
            port,
            token: uuid::Uuid::new_v4().to_string(),
            access_key,
            vpn,
            approvals: Os::GAMES.then(|| approved::path(&dir, false)),
            owner_session: None,
            microphone_setup: Default::default(),
            install_microphone: Os::install_virtual_microphone,
            dir,
        }
    }

    /// The panel of a service, served by a process in its owner's session.
    // So far only Windows runs the host as a service.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn for_service_owner(
        dir: PathBuf,
        port: u16,
        access_key: String,
        vpn: Option<Ipv4Addr>,
        session: Box<dyn OwnerSession>,
    ) -> Self {
        Self {
            approvals: Os::GAMES.then(|| approved::path(&dir, true)),
            owner_session: Some(session),
            ..Self::local(dir, port, access_key, vpn)
        }
    }

    /// A loopback panel with a known owner link (`owner`) and change token (`csrf`).
    #[cfg(test)]
    pub(crate) fn for_test(dir: &std::path::Path, port: u16) -> Self {
        Self {
            token: "csrf".into(),
            ..Self::local(dir.into(), port, "owner".into(), None)
        }
    }

    pub fn run(
        self,
        server: PanelListener,
        stop: Arc<AtomicBool>,
        api: impl Fn(&str, Option<Value>) -> Result<Value>,
        publish: impl Fn(Option<SocketAddr>),
    ) {
        let admin = admin::Admin::open(&self.dir, self.port, self.vpn);
        self.serve(server, stop, api, admin, publish);
    }

    pub(super) fn serve(
        self,
        server: PanelListener,
        stop: Arc<AtomicBool>,
        api: impl Fn(&str, Option<Value>) -> Result<Value>,
        mut admin: admin::Admin,
        publish: impl Fn(Option<SocketAddr>),
    ) {
        let disabled = crossbeam_channel::never();
        let mut next_publish = Instant::now();
        let mut first_publication = true;
        let mut next_owner_check = Instant::now();
        while !stop.load(Ordering::Acquire) {
            if let Some(owner) = &self.owner_session
                && Instant::now() >= next_owner_check
            {
                if !owner.holds_panel() {
                    break;
                }
                next_owner_check = Instant::now() + Duration::from_millis(300);
            }
            if Instant::now() >= next_publish {
                let previous = admin.authority();
                admin.refresh_listener();
                let address = admin.authority();
                if first_publication || previous.is_some() || address.is_some() {
                    publish(address);
                    first_publication = false;
                }
                next_publish = Instant::now() + Duration::from_secs(2);
            }
            // Sleep until a request or the next thing due. The stop flag has no channel,
            // so it is looked at four times a second.
            let due = match &self.owner_session {
                Some(_) => next_owner_check.min(next_publish),
                None => next_publish,
            };
            let idle = due
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(250));
            let (message, remote) = crossbeam_channel::select! {
                recv(server.requests) -> m => (m, false),
                recv(admin.requests().unwrap_or(&disabled)) -> m => (m, true),
                default(idle) => continue,
            };
            let Ok(message) = message else { break };
            if message.reply.is_closed() {
                continue;
            }
            let previous = admin.authority();
            let reply = self
                .handle(&message.request, &api, &mut admin, remote, message.peer)
                .unwrap_or_else(|error| Reply::error(&error));
            if admin.authority() != previous {
                publish(admin.authority());
            }
            let mut response = Response::builder().status(reply.status);
            for (k, v) in [
                ("Content-Type", reply.kind),
                ("Cache-Control", "no-store"),
                ("X-Frame-Options", "DENY"),
                ("X-Content-Type-Options", "nosniff"),
                (
                    "Content-Security-Policy",
                    "default-src 'self'; script-src 'self'; style-src 'self'; frame-ancestors 'none'; base-uri 'none'",
                ),
            ] {
                response = response.header(k, v);
            }
            if let Some(value) = reply.cookie {
                response = response.header("Set-Cookie", value);
            }
            let _ = message
                .reply
                .send(response.body(Full::new(reply.body)).unwrap());
        }
        publish(None);
    }

    /// Decide whether a request may be served, then serve it. `remote` requests come
    /// through the HTTPS listener; the others from loopback.
    fn handle(
        &self,
        r: &Request<Bytes>,
        api: &impl Fn(&str, Option<Value>) -> Result<Value>,
        admin: &mut admin::Admin,
        remote: bool,
        peer: IpAddr,
    ) -> Result<Reply> {
        let authority = if remote {
            admin.authority().context("HTTPS is off")?.to_string()
        } else {
            format!("127.0.0.1:{}", self.port)
        };
        let scheme = if remote { "https" } else { "http" };
        let origin = format!("{scheme}://{authority}");
        let header = |name: &'static str| r.headers().get(name).and_then(|h| h.to_str().ok());
        if header("Host") != Some(authority.as_str()) {
            return Ok(Reply::text(403, "Unknown Host"));
        }
        let path = r.uri().path();
        let asset = (r.method() == Method::GET).then(|| asset(path)).flatten();
        if asset.is_none()
            && let Some(refusal) = self.refusal(remote, header("X-Rustyshine-Access"))
        {
            return Ok(refusal);
        }
        let session = header("Cookie")
            .and_then(|h| {
                h.split(';')
                    .find_map(|p| p.trim().strip_prefix(SESSION_COOKIE))
            })
            .unwrap_or("")
            .to_owned();
        if remote && path == "/admin/login" && *r.method() == Method::POST {
            ensure!(
                header("Origin") == Some(origin.as_str())
                    && header("Content-Type") == Some("application/json"),
                "Invalid login origin"
            );
            let body: Value = serde_json::from_slice(r.body())?;
            let id = admin.login(
                peer,
                body["password"].as_str().context("Enter the password")?,
            )?;
            return Ok(Reply::json(200, &json!({})).with_cookie(format!(
                "{SESSION_COOKIE}{id}; Secure; HttpOnly; Path=/; SameSite=Strict; Max-Age=28800"
            )));
        }
        if remote && asset.is_none() && !admin.authenticated(&session) {
            return Ok(Reply::json(401, &json!({"error":"Sign in required"})));
        }
        if *r.method() == Method::GET {
            return self.get(path, asset, api, admin, remote);
        }
        if *r.method() != Method::POST
            || !header("X-Rustyshine-Token")
                .is_some_and(|token| same_secret(token, self.csrf_token(admin, remote)))
            || header("Origin").is_some_and(|s| s != origin)
        {
            return Ok(Reply::text(403, "Forbidden"));
        }
        let body = serde_json::from_slice(r.body())?;
        self.post(path, body, api, admin, remote, &session)
    }

    /// Why a request for anything but the page itself is not served, if it is not.
    fn refusal(&self, remote: bool, access_key: Option<&str>) -> Option<Reply> {
        if !remote && !access_key.is_some_and(|key| same_secret(key, &self.access_key)) {
            return Some(Reply::refused(
                "Откройте панель из меню Rustyshine или по ссылке владельца в файле panel-url.",
            ));
        }
        if let Some(owner) = &self.owner_session
            && (!owner.holds_panel() || (remote && !owner.at_desktop()))
        {
            return Some(Reply::refused(
                "Откройте панель из значка Rustyshine в трее",
            ));
        }
        None
    }

    fn csrf_token<'a>(&'a self, admin: &'a admin::Admin, remote: bool) -> &'a str {
        if remote { &admin.csrf } else { &self.token }
    }

    fn get(
        &self,
        path: &str,
        asset: Option<(&'static str, &'static [u8])>,
        api: &impl Fn(&str, Option<Value>) -> Result<Value>,
        admin: &admin::Admin,
        remote: bool,
    ) -> Result<Reply> {
        if let Some((kind, bytes)) = asset {
            return Ok(Reply {
                status: 200,
                kind,
                body: Bytes::from_static(bytes),
                cookie: None,
            });
        }
        Ok(match path {
            "/hardware" => Reply::json(200, &api("/hardware", None)?),
            "/notices" => Reply::json(200, &api("/notices", None)?),
            "/timeline" => Reply::json(200, &api("/timeline", None)?),
            "/games/found" => Reply::json(200, &api("/games/found", None)?),
            "/state" => {
                let mut state = api("/state", None)?;
                if let Some(owner) = &self.owner_session {
                    state["session_access"] = owner.input_access();
                    if let Some(enabled) = owner.autostart() {
                        state["autostart"] = json!(enabled);
                    }
                }
                state["admin"] = admin.view(remote);
                state["token"] = json!(self.csrf_token(admin, remote));
                state["microphone_setup"] = self.microphone_setup.lock().unwrap().view();
                if let Some(store) = &self.approvals {
                    let result = approved::annotate(store, &mut state, |app, command| {
                        // A host without a service starts the game with its own rights.
                        self.owner_session
                            .as_ref()
                            .is_none_or(|owner| owner.elevated_game_approved(app, command))
                    });
                    state["game_approval_error"] = match result {
                        Ok(()) => Value::Null,
                        Err(error) => {
                            state["game_approvals"] = json!([]);
                            json!(format!("Не удалось прочитать подтверждения игр: {error:#}"))
                        }
                    };
                }
                Reply::json(200, &state)
            }
            _ => Reply::text(404, "Missing"),
        })
    }

    /// A change. What only the transport knows is handled here: game approvals, which
    /// stay on this side of the service boundary, the owner's session and the HTTPS
    /// listener. Everything else goes to the API.
    fn post(
        &self,
        path: &str,
        body: Value,
        api: &impl Fn(&str, Option<Value>) -> Result<Value>,
        admin: &mut admin::Admin,
        remote: bool,
        session: &str,
    ) -> Result<Reply> {
        let result = match (path, &self.approvals) {
            ("/games/approve", Some(_)) if remote => {
                return Ok(Reply::refused(
                    "Подтвердите запуск игры в локальной панели Rustyshine",
                ));
            }
            ("/games/approve" | "/games/save" | "/games/remove" | "/settings", Some(store)) => {
                approved::change(store, path, body, api, |app, command| {
                    match &self.owner_session {
                        Some(owner) => owner.approve_elevated_game(app, command),
                        // A host without a service starts the game with its own rights.
                        None => Ok(()),
                    }
                })?
            }
            ("/settings/session-access", _) => match &self.owner_session {
                Some(owner) if !remote => {
                    owner.request_input_access(body)?;
                    json!({})
                }
                _ => {
                    return Ok(Reply::refused(
                        "Откройте локальную панель владельца из трея Windows.",
                    ));
                }
            },
            ("/settings/autostart", _) => match &self.owner_session {
                Some(owner) => {
                    let enabled = body
                        .get("enabled")
                        .and_then(Value::as_bool)
                        .context("enabled: true or false")?;
                    owner.set_autostart(enabled)?;
                    json!({})
                }
                None => {
                    return Ok(Reply::refused(
                        "Автозапуск настраивается у Rustyshine, установленного как служба Windows.",
                    ));
                }
            },
            ("/virtual-microphone/install", _) => {
                if remote {
                    return Ok(Reply::refused(
                        "Установите виртуальный микрофон из локальной панели: Windows спросит подтверждение на этом ПК.",
                    ));
                }
                self.start_microphone_setup()?;
                json!({})
            }
            ("/admin/config", _) => {
                ensure!(!remote, "Set up remote management in the local panel");
                admin.configure(body)?;
                json!({})
            }
            ("/admin/logout", _) if remote => {
                admin.logout(session);
                return Ok(Reply::json(200, &json!({})).with_cookie(format!(
                    "{SESSION_COOKIE}; Secure; HttpOnly; Path=/; SameSite=Strict; Max-Age=0"
                )));
            }
            _ => api(path, Some(body))?,
        };
        Ok(Reply::json(200, &result))
    }

    /// Install the virtual microphone on a thread of its own. The page follows it in
    /// `microphone_setup` of `/state`.
    fn start_microphone_setup(&self) -> Result<()> {
        {
            let mut setup = self.microphone_setup.lock().unwrap();
            ensure!(
                !setup.running,
                "The virtual microphone is already being installed"
            );
            setup.running = true;
            setup.error = None;
        }
        let (state, install) = (self.microphone_setup.clone(), self.install_microphone);
        let started = std::thread::Builder::new()
            .name("virtual-microphone".into())
            .spawn(move || {
                let result = install();
                if let Err(error) = &result {
                    tracing::warn!("The virtual microphone was not installed: {error:#}");
                }
                let mut setup = state.lock().unwrap();
                setup.running = false;
                setup.error = result.err().map(|error| format!("{error:#}"));
                setup.finished += 1;
            });
        if let Err(error) = started {
            self.microphone_setup.lock().unwrap().running = false;
            return Err(error.into());
        }
        Ok(())
    }
}

/// Compares a secret the browser sent without leaking how much of it matched.
fn same_secret(provided: &str, expected: &str) -> bool {
    provided.as_bytes().ct_eq(expected.as_bytes()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(reply: &Reply) -> &str {
        std::str::from_utf8(&reply.body).unwrap()
    }

    /// Every catalog of the panel translates the same ids, no more and no fewer, and keeps the
    /// `{name}` values of the Russian text: a new text of the panel waits for all its
    /// languages. The host serves the four that the page does not carry itself.
    #[test]
    fn every_panel_catalog_translates_what_russian_does() {
        use crate::panel::catalog::catalog;
        use std::collections::{BTreeMap, BTreeSet};
        fn values(text: &str) -> BTreeSet<&str> {
            text.match_indices('{')
                .filter_map(|(at, _)| {
                    let rest = &text[at..];
                    let end = rest.find('}')?;
                    let name = &rest[1..end];
                    (!name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
                        .then_some(&rest[..=end])
                })
                .collect()
        }
        // `<area>.<name>`: lowercase words joined by `_`, areas by `.`.
        fn is_id(id: &str) -> bool {
            let mut parts = id.split('.');
            id.split('.').count() >= 2
                && parts.all(|part| {
                    part.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
                        && part
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                })
        }
        let russian = catalog("ru");
        let bad: Vec<_> = russian.keys().filter(|id| !is_id(id)).collect();
        assert!(bad.is_empty(), "ids are `<area>.<name>`: {bad:#?}");
        let served: BTreeMap<_, _> = ASSETS
            .iter()
            .filter(|(path, ..)| path.starts_with("/i18n/"))
            .map(|(path, _, bytes)| (*path, *bytes))
            .collect();
        assert_eq!(served.len(), 4, "de, es, ja and zh");
        for code in ["en", "de", "es", "ja", "zh"] {
            let path = format!("{code}.json");
            let translated = catalog(code);
            if let Some(bytes) = served.get(format!("/i18n/{code}.json").as_str()) {
                let as_served: BTreeMap<String, String> = serde_json::from_slice(bytes).unwrap();
                assert_eq!(as_served, translated, "{path} is served as it is");
            }
            let missing: Vec<_> = russian
                .keys()
                .filter(|k| !translated.contains_key(*k))
                .collect();
            let extra: Vec<_> = translated
                .keys()
                .filter(|k| !russian.contains_key(*k))
                .collect();
            assert!(missing.is_empty(), "{path} lacks {missing:#?}");
            assert!(
                extra.is_empty(),
                "{path} has ids ru.json does not: {extra:#?}"
            );
            for (id, text) in &translated {
                let source = &russian[id];
                assert!(
                    !text.trim().is_empty() || source.trim().is_empty(),
                    "{path}: {id} is empty"
                );
                assert_eq!(
                    values(source),
                    values(text),
                    "{path}: {id}: {source:?} -> {text:?}"
                );
            }
        }
        // The panel finds a text the host sends by its wording: one wording, one id.
        let mut wordings = BTreeSet::new();
        let repeated: Vec<_> = russian
            .values()
            .filter(|text| !wordings.insert(*text))
            .collect();
        assert!(repeated.is_empty(), "ru.json repeats {repeated:#?}");
    }

    #[test]
    fn local_state_and_changes_require_the_current_owner_link() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let http = PanelHttp::for_test(dir.path(), 47800);
        let mut admin = admin::Admin::open(dir.path(), http.port, None);
        for (method, path, key, csrf, expected) in [
            ("GET", "/", "", "", 200),
            ("GET", "/panel.js", "", "", 200),
            ("GET", "/favicon.svg", "", "", 200),
            ("GET", "/fonts/fira-sans-400.woff2", "", "", 200),
            ("GET", "/fonts/unknown.woff2", "", "", 403),
            // A sign-in page in German needs its catalog before anyone has signed in.
            ("GET", "/i18n/de.json", "", "", 200),
            ("GET", "/i18n/ru.json", "", "", 403),
            ("GET", "/state", "", "", 403),
            ("GET", "/state", "previous", "", 403),
            ("GET", "/state", "owner", "", 200),
            // The tray polls this with the owner link's key.
            ("GET", "/notices", "", "", 403),
            ("GET", "/notices", "owner", "", 200),
            ("GET", "/nothing", "owner", "", 404),
            ("POST", "/pin", "", "csrf", 403),
            ("POST", "/pin", "owner", "", 403),
            ("POST", "/pin", "owner", "csrf", 200),
            ("POST", "/profile/remove-unpaired", "owner", "", 403),
            ("POST", "/profile/remove-unpaired", "owner", "csrf", 200),
        ] {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("Host", "127.0.0.1:47800")
                .header("X-Rustyshine-Access", key)
                .header("X-Rustyshine-Token", csrf)
                .body(Bytes::from_static(b"{}"))?;
            let reply = http.handle(
                &request,
                &|_, _| Ok(json!({})),
                &mut admin,
                false,
                Ipv4Addr::LOCALHOST.into(),
            )?;
            assert_eq!(reply.status, expected, "{method} {path}");
            if path == "/state" && reply.status == 200 {
                assert_eq!(
                    serde_json::from_str::<Value>(text(&reply))?["token"],
                    "csrf"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn a_request_for_another_host_name_is_refused() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let http = PanelHttp::for_test(dir.path(), 47800);
        let mut admin = admin::Admin::open(dir.path(), http.port, None);
        for path in ["/", "/fonts/fira-sans-400.woff2", "/state"] {
            let request = Request::builder()
                .uri(path)
                .header("Host", "attacker.example:47800")
                .header("X-Rustyshine-Access", "owner")
                .body(Bytes::new())?;
            let reply = http.handle(
                &request,
                &|_, _| panic!("must not reach the API"),
                &mut admin,
                false,
                Ipv4Addr::LOCALHOST.into(),
            )?;
            assert_eq!(
                (reply.status, text(&reply)),
                (403, "Unknown Host"),
                "{path}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_refused_change_names_its_field_and_a_stale_draft_is_a_conflict() -> Result<()> {
        let field = Reply::error(&SettingFieldError::new("nvenc.preset", "bad").into());
        assert_eq!(field.status, 400);
        assert_eq!(
            serde_json::from_str::<Value>(text(&field))?,
            json!({"error": "bad", "field": "nvenc.preset"})
        );
        assert_eq!(Reply::error(&DraftConflict.into()).status, 409);
        assert_eq!(Reply::error(&anyhow::anyhow!("no")).status, 400);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn standalone_owner_explicitly_approves_the_reviewed_game() -> Result<()> {
        use crate::settings::Game;
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("game.exe");
        std::fs::write(&exe, [])?;
        let game = Game {
            name: "Game".into(),
            executable: exe,
            args: vec!["example".into()],
            working_directory: None,
            elevated: false,
        };
        let http = PanelHttp::for_test(dir.path(), 47990);
        let mut admin = admin::Admin::open(dir.path(), http.port, None);
        let api = |route: &str, body: Option<Value>| match route {
            "/state" => Ok(json!({"settings":{"games":[game]}})),
            "/games/save" | "/games/approve" => {
                ensure!(body.context("missing game")?["game"] == json!(game));
                Ok(json!({}))
            }
            _ => anyhow::bail!("unexpected route"),
        };
        let mut call = |method: &str, route: &str, body: Value| -> Result<Value> {
            let request = Request::builder()
                .method(method)
                .uri(route)
                .header("Host", "127.0.0.1:47990")
                .header("X-Rustyshine-Token", "csrf")
                .header("X-Rustyshine-Access", "owner")
                .body(Bytes::from(serde_json::to_vec(&body)?))?;
            let reply = http.handle(
                &request,
                &api,
                &mut admin,
                false,
                Ipv4Addr::LOCALHOST.into(),
            )?;
            ensure!(reply.status == 200);
            Ok(serde_json::from_str(text(&reply))?)
        };
        assert_eq!(
            call("GET", "/state", Value::Null)?["game_approvals"],
            json!([false])
        );
        call("POST", "/games/save", json!({"game":game}))?;
        assert_eq!(
            call("GET", "/state", Value::Null)?["game_approvals"],
            json!([false])
        );
        call("POST", "/games/approve", json!({"game":game}))?;
        assert_eq!(
            call("GET", "/state", Value::Null)?["game_approvals"],
            json!([true])
        );
        Ok(())
    }

    #[test]
    fn the_virtual_microphone_installs_from_the_local_panel_only_and_once_at_a_time() -> Result<()>
    {
        use std::sync::mpsc;
        static RELEASE: Mutex<Option<mpsc::Receiver<()>>> = Mutex::new(None);
        let (release, wait) = mpsc::channel();
        *RELEASE.lock().unwrap() = Some(wait);
        let dir = tempfile::tempdir()?;
        let mut http = PanelHttp::for_test(dir.path(), 47990);
        // The test's installer waits for the test, then fails the way Windows does
        // when the owner closes the UAC prompt.
        http.install_microphone = || {
            let wait = RELEASE
                .lock()
                .unwrap()
                .take()
                .context("installer ran twice")?;
            wait.recv()?;
            anyhow::bail!("Запрос Windows отменён")
        };
        let mut admin = admin::Admin::open(dir.path(), 47990, None);
        let api = |_: &str, _: Option<Value>| -> Result<Value> { panic!("must not reach the API") };
        let mut install = |remote| {
            http.post(
                "/virtual-microphone/install",
                json!({}),
                &api,
                &mut admin,
                remote,
                "",
            )
        };
        assert_eq!(install(true)?.status, 403);
        assert_eq!(install(false)?.status, 200);
        assert!(install(false).is_err(), "a second run while one is going");
        let view = || http.microphone_setup.lock().unwrap().view();
        assert_eq!(view()["running"], true);
        release.send(())?;
        let start = Instant::now();
        while view()["finished"] != 1 {
            ensure!(start.elapsed() < Duration::from_secs(5), "never finished");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            view(),
            json!({"running": false, "error": "Запрос Windows отменён", "finished": 1})
        );
        Ok(())
    }

    /// The owner session of a service, reduced to its startup switch.
    struct Switch(Arc<Mutex<bool>>);
    impl OwnerSession for Switch {
        fn holds_panel(&self) -> bool {
            true
        }
        fn at_desktop(&self) -> bool {
            true
        }
        fn input_access(&self) -> Value {
            json!("standard")
        }
        fn request_input_access(&self, _: Value) -> Result<()> {
            Ok(())
        }
        fn autostart(&self) -> Option<bool> {
            Some(*self.0.lock().unwrap())
        }
        fn set_autostart(&self, enabled: bool) -> Result<()> {
            *self.0.lock().unwrap() = enabled;
            Ok(())
        }
    }

    #[test]
    fn the_startup_switch_belongs_to_the_owner_session_of_a_service() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut http = PanelHttp::for_test(dir.path(), 47990);
        let mut admin = admin::Admin::open(dir.path(), 47990, None);
        let mut post = |http: &PanelHttp, body: &'static [u8]| -> Result<u16> {
            let request = Request::post("/settings/autostart")
                .header("Host", "127.0.0.1:47990")
                .header("X-Rustyshine-Token", "csrf")
                .header("X-Rustyshine-Access", "owner")
                .body(Bytes::from_static(body))?;
            Ok(http
                .handle(
                    &request,
                    &|_, _| panic!("Must not forward the startup switch"),
                    &mut admin,
                    false,
                    Ipv4Addr::LOCALHOST.into(),
                )
                .map_or(0, |reply| reply.status))
        };
        // A host without installation has no such switch.
        assert_eq!(post(&http, br#"{"enabled":false}"#)?, 403);
        let switch = Arc::new(Mutex::new(true));
        http.owner_session = Some(Box::new(Switch(switch.clone())));
        assert_eq!(post(&http, br#"{"enabled":false}"#)?, 200);
        assert!(!*switch.lock().unwrap());
        assert_ne!(post(&http, br#"{"enabled":"no"}"#)?, 200);
        assert!(!*switch.lock().unwrap());
        Ok(())
    }

    #[test]
    fn standalone_panel_cannot_authorize_elevated_input() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let http = PanelHttp::for_test(dir.path(), 47990);
        let request = Request::post("/settings/session-access")
            .header("Host", "127.0.0.1:47990")
            .header("X-Rustyshine-Token", "csrf")
            .header("X-Rustyshine-Access", "owner")
            .body(Bytes::from_static(br#"{"mode":"administrator"}"#))?;
        let reply = http.handle(
            &request,
            &|_, _| panic!("Must not forward access changes"),
            &mut admin::Admin::open(dir.path(), 47990, None),
            false,
            Ipv4Addr::LOCALHOST.into(),
        )?;
        assert_eq!(reply.status, 403);
        Ok(())
    }
}
