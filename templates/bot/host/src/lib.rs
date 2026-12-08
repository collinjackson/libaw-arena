//! bot-host: runs a bot's own `.wasm` (the one `build.sh` makes) as a hosted bot. It speaks the
//! arena's act v1 protocol over HTTP (docs/act-v1.md in libaw-arena) and plays each decision in
//! the arena's own sandbox (`arena::bot::WasmBot`, the referee's host for `libaw.ask`), with the
//! same fuel and memory limits, so the bot plays the same whether it's entered open or hosted.
//!
//! - `GET /health` is open: `{"ok": true, "name", "sha256", "protocol"}`.
//! - `POST /act` needs `Authorization: Bearer TOKEN` (the token you give the arena privately).
//!   Bodies over `max_body` are refused. Its reply is one action in the contract format.
//!
//! `play_http` is the other side: a referee whose one seat is a bot at a URL, for checking a
//! server end to end against a sandboxed opponent before registering it.

use arena::bot::{Limits, WasmBot};
use arena::referee::{action_for_mover, legal_for_mover, Dice, Rules};
use libaw::actions::Action;
use libaw::awbw::{action_to_contract, state_from, to_turn_json};
use libaw::{fog, sim, PlayerId, State};
use serde_json::{json, Value};
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

pub const PROTOCOL: &str = "act";
pub const VERSION: u64 = 1;

#[derive(Clone, Debug)]
pub struct Config {
    /// The bearer token /act requires (at least 16 characters).
    pub token: String,
    /// The largest /act body accepted, bytes.
    pub max_body: usize,
    /// The name /health reports.
    pub name: String,
}

/// The token from $BOT_TOKEN, if it's long enough to be a secret.
pub fn token_from_env() -> Result<String, String> {
    let t = std::env::var("BOT_TOKEN").unwrap_or_default().trim().to_string();
    if t.len() < 16 {
        return Err("set BOT_TOKEN to a secret of at least 16 characters (e.g. `openssl rand -hex 32`)".into());
    }
    Ok(t)
}

/// Compares in time that doesn't depend on where the strings differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Whether an Authorization header carries the token.
pub fn authorized(header: Option<&str>, token: &str) -> bool {
    match header.and_then(|h| h.strip_prefix("Bearer ")) {
        Some(t) => same(t.trim().as_bytes(), token.as_bytes()),
        None => false,
    }
}

/// The position an act v1 request describes, as the seat to move sees it.
pub fn view_of(req: &Value) -> Result<State, String> {
    let st = &req["state"];
    if !st["gameState"].is_object() {
        return Err("body needs state.gameState (an AWBW-style turn)".into());
    }
    let st = st.clone();
    let mut s = std::panic::catch_unwind(move || state_from(&st)).map_err(|_| "unreadable state".to_string())?;
    if s.players.is_empty() || s.player(s.current).is_none() {
        return Err("state has no player to move".into());
    }
    s.powers = req["powers"].as_bool().unwrap_or(false);
    s.dives = req["dives"].as_bool().unwrap_or(false);
    if let Some(b) = req["banned"].as_array() {
        s.banned = b.iter().filter_map(|x| x.as_str().and_then(libaw::data::UnitType::from_name)).collect();
    }
    if s.fog {
        s = fog::player_view(&s, s.current);
    }
    Ok(s)
}

/// One act v1 request to its reply: the bot's action (end turn when it faults or picks badly,
/// as the referee would play it).
pub fn act(bot: &mut WasmBot, req: &Value) -> Result<Value, String> {
    let view = view_of(req)?;
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| bot.act(view))).map_err(|_| "bot host panicked".to_string())?;
    let a = match r.action {
        Ok(Some(a)) => a,
        Ok(None) => Action::EndTurn,
        Err(e) => {
            eprintln!("bot-host: {e:?}; ending the turn");
            Action::EndTurn
        }
    };
    Ok(action_to_contract(&a))
}

fn respond(req: tiny_http::Request, code: u16, body: Value, extra: &[(&str, &str)]) {
    let mut r = tiny_http::Response::from_string(body.to_string()).with_status_code(code);
    for (k, v) in [("Content-Type", "application/json"), ("Cache-Control", "no-store")].iter().chain(extra) {
        r.add_header(tiny_http::Header::from_bytes(*k, *v).unwrap());
    }
    let _ = req.respond(r);
}

/// Answers one HTTP request.
pub fn handle(mut req: tiny_http::Request, bot: &mut WasmBot, cfg: &Config) {
    let path = req.url().split('?').next().unwrap_or("").trim_end_matches('/').to_string();
    match (req.method().as_str(), path.as_str()) {
        ("GET", "/health") => {
            let h = json!({"ok": true, "name": cfg.name, "sha256": bot.hash, "protocol": {"name": PROTOCOL, "version": VERSION}});
            respond(req, 200, h, &[])
        }
        ("POST", "/act") => {
            let auth = req.headers().iter().find(|h| h.field.equiv("Authorization")).map(|h| h.value.as_str().to_string());
            if !authorized(auth.as_deref(), &cfg.token) {
                return respond(req, 401, json!({"error": "unauthorized"}), &[("WWW-Authenticate", "Bearer realm=\"act\"")]);
            }
            match req.body_length() {
                Some(n) if n <= cfg.max_body => {}
                Some(_) => return respond(req, 413, json!({"error": format!("body over {} bytes", cfg.max_body)}), &[]),
                None => return respond(req, 411, json!({"error": "Content-Length required"}), &[]),
            }
            let mut body = Vec::new();
            if req.as_reader().take(cfg.max_body as u64 + 1).read_to_end(&mut body).is_err() || body.len() > cfg.max_body {
                return respond(req, 400, json!({"error": "bad body"}), &[]);
            }
            let reply = serde_json::from_slice::<Value>(&body).map_err(|_| "body is not JSON".to_string()).and_then(|v| act(bot, &v));
            match reply {
                Ok(a) => respond(req, 200, a, &[]),
                Err(e) => respond(req, 400, json!({"error": e}), &[]),
            }
        }
        _ => respond(req, 404, json!({"error": "not found"}), &[]),
    }
}

/// Serves on `server` with `threads` workers, each with its own sandbox for the module.
pub fn serve(server: Arc<tiny_http::Server>, wasm: &[u8], cfg: Config, threads: usize) -> Result<(), String> {
    let mut handles = vec![];
    for _ in 0..threads.max(1) {
        let mut bot = WasmBot::new(&cfg.name, wasm, Limits::default())?;
        let (server, cfg) = (server.clone(), cfg.clone());
        handles.push(std::thread::spawn(move || {
            for req in server.incoming_requests() {
                handle(req, &mut bot, &cfg);
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
    Ok(())
}

/// The act v1 request for the seat to move in `s`: its view as an AWBW-style turn (`template`
/// is the map's turn file), and the game's rules.
pub fn request_for(s: &State, template: &Value, game: &str, think_ms: u64) -> Value {
    let view = if s.fog { fog::player_view(s, s.current) } else { s.clone() };
    json!({
        "state": to_turn_json(&view, template), "game": game,
        "powers": s.powers, "dives": s.dives,
        "banned": s.banned.iter().map(|b| b.name()).collect::<Vec<_>>(),
        "think_ms": think_ms,
    })
}

/// An act v1 bot at a URL (its endpoint, without /act).
pub struct HttpBot {
    pub endpoint: String,
    pub token: String,
    agent: ureq::Agent,
}

impl HttpBot {
    pub fn new(endpoint: &str, token: &str) -> HttpBot {
        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(60)).build();
        HttpBot { endpoint: endpoint.trim_end_matches('/').to_string(), token: token.to_string(), agent }
    }

    /// GET /health: Ok(its JSON) when it answers 200 with "ok": true.
    pub fn health(&self) -> Result<Value, String> {
        let v: Value = self.agent.get(&format!("{}/health", self.endpoint)).call().map_err(|e| e.to_string())?
            .into_json().map_err(|e| e.to_string())?;
        if v["ok"] != json!(true) {
            return Err(format!("health says {v}"));
        }
        Ok(v)
    }

    /// POST /act with `token` (None: no Authorization header). Ok((status, body)).
    pub fn post(&self, body: &Value, token: Option<&str>) -> Result<(u16, Value), String> {
        let mut r = self.agent.post(&format!("{}/act", self.endpoint)).set("Content-Type", "application/json");
        if let Some(t) = token {
            r = r.set("Authorization", &format!("Bearer {t}"));
        }
        match r.send_string(&body.to_string()) {
            Ok(resp) => Ok((resp.status(), resp.into_json().unwrap_or(Value::Null))),
            Err(ureq::Error::Status(code, resp)) => Ok((code, resp.into_json().unwrap_or(Value::Null))),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// What `play_http` found.
pub struct Played {
    pub winner: Option<String>,
    pub day: u32,
    /// The HTTP seat's decisions, and how many of them weren't usable (an error, a refusal, or
    /// an action that isn't legal: the referee would end its turn and count a strike).
    pub http_decisions: u32,
    pub http_strikes: Vec<String>,
}

/// Plays a game from `start` (with `template`, its turn file) between the bot at `http` in seat
/// `http_seat` and the sandboxed `other` in every other seat, with the arena's dice.
pub fn play_http(start: &State, template: &Value, http: &HttpBot, http_seat: PlayerId, other: &mut WasmBot, seed: u64, rules: Rules) -> Played {
    let mut s = start.clone();
    let mut dice = Dice::new(seed);
    let (mut this_turn, mut decisions, mut strikes) = (0u32, 0u32, vec![]);
    let game = format!("bot-host-play-{seed}");
    while sim::winner(&s).is_none() && s.day <= rules.max_days {
        let me = s.current;
        let a = if me == http_seat {
            decisions += 1;
            let req = request_for(&s, template, &game, 2000);
            let got = http.post(&req, Some(&http.token)).and_then(|(code, v)| {
                if code != 200 {
                    return Err(format!("HTTP {code}: {v}"));
                }
                let a = action_for_mover(&s, &v)?;
                if a != Action::EndTurn && !legal_for_mover(&s, &a) {
                    return Err(format!("not legal: {v}"));
                }
                Ok(a)
            });
            got.unwrap_or_else(|e| {
                strikes.push(format!("day {} decision {decisions}: {e}", s.day));
                Action::EndTurn
            })
        } else {
            match other.act(fog::player_view(&s, me)).action {
                Ok(Some(a)) if legal_for_mover(&s, &a) => a,
                _ => Action::EndTurn,
            }
        };
        let a = if this_turn >= rules.max_actions_per_turn { Action::EndTurn } else { a };
        let before = s.clone();
        if dice.step(&mut s, &a).is_err() {
            s = before;
            let _ = dice.step(&mut s, &Action::EndTurn);
            this_turn = 0;
            continue;
        }
        this_turn = if a == Action::EndTurn { 0 } else { this_turn + 1 };
    }
    Played { winner: sim::winner(&s).map(|t| t.to_string()), day: s.day.min(rules.max_days), http_decisions: decisions, http_strikes: strikes }
}
