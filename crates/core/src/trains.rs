//! Train connections (`train_connections`): stations and timetables from Transitous
//! (<https://transitous.org>), a community service with open timetable data and the MOTIS API.
//!
//! Its usage policy (<https://transitous.org/api/>) sets three rules this module keeps to: every
//! request names the application, its version and a contact (the public repository, never the
//! person); the sources are linked ([`SOURCES`], in the answer and in the docs); and use is **not
//! commercial**. Whoever uses archentic commercially switches it off or names another MOTIS
//! server (`[trains]` in `core.toml`).
//!
//! What leaves the machine: the two station names and the time asked for.

use std::{fmt::Write as _, time::Duration};

use chrono::{DateTime, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use chrono_tz::Tz;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Name of the core tool.
pub const TOOL: &str = "train_connections";
pub const DEFAULT_URL: &str = "https://api.transitous.org";
/// Where the timetable data comes from; the policy asks for this link.
pub const SOURCES: &str = "https://transitous.org/sources/";
/// Added to the answer in the conversation, where the person can choose.
pub const SHOW_HINT: &str = "\nTwo or more to choose from: lay them down now with stage_show as one \
     `choice` card (label: departure time and train; detail: arrival, platform, changes; title: \
     the route) and say one sentence, do not read them out.";
/// Sent with every request: application, version, contact.
const USER_AGENT: &str = concat!(
    "archentic/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/ulrichschinz/archentic)"
);
const TIMEOUT: Duration = Duration::from_secs(15);
/// Largest answer that is read.
const MAX_BYTES: usize = 8 * 1024 * 1024;
/// Connections in an answer (a choice card takes up to 6).
const RESULTS: usize = 4;

/// `[trains]` in `core.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrainsFile {
    /// Offer the tool (default true). Switch it off for commercial use of the default service.
    pub enabled: Option<bool>,
    /// Another MOTIS server (default [`DEFAULT_URL`]).
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrainsConfig {
    pub enabled: bool,
    pub url: String,
}

impl Default for TrainsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            url: DEFAULT_URL.into(),
        }
    }
}

impl TrainsConfig {
    pub fn from_file(f: TrainsFile) -> Result<Self, String> {
        let mut c = Self::default();
        if let Some(on) = f.enabled {
            c.enabled = on;
        }
        if let Some(url) = f.url {
            let url = url.trim().trim_end_matches('/');
            if !url.starts_with("https://") && !url.starts_with("http://") {
                return Err("trains.url must start with https:// or http://".into());
            }
            c.url = url.into();
        }
        Ok(c)
    }
}

#[derive(Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct TrainArgs {
    /// Station or town.
    pub from: String,
    pub to: String,
    /// Local, `YYYY-MM-DDTHH:MM`; default now; morning: 06:00.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    /// `time` is the latest arrival.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrive_by: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
struct Station {
    id: String,
    name: String,
    #[serde(default)]
    modes: Vec<String>,
    #[serde(default)]
    importance: f64,
}

#[derive(Debug, Deserialize)]
struct Plan {
    #[serde(default)]
    itineraries: Vec<Itinerary>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Itinerary {
    legs: Vec<Leg>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Leg {
    mode: String,
    from: Place,
    to: Place,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
    scheduled_start_time: Option<DateTime<Utc>>,
    scheduled_end_time: Option<DateTime<Utc>>,
    #[serde(default)]
    real_time: bool,
    #[serde(default)]
    cancelled: bool,
    display_name: Option<String>,
    route_short_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Place {
    name: String,
    track: Option<String>,
    tz: Option<String>,
}

fn is_rail(mode: &str) -> bool {
    mode.ends_with("_RAIL") || matches!(mode, "RAIL" | "LONG_DISTANCE" | "SUBURBAN")
}

/// Lower-case words of a station name, without the word for the station itself.
fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !matches!(*w, "hbf" | "hauptbahnhof" | "bahnhof" | "bf"))
        .map(str::to_string)
        .collect()
}

/// The station meant by `query`, and others the name fits too. The geocoder ignores umlauts and
/// ranks by spelling (`Fürth` gives Furth first), so: every word must be in the name, the exact
/// name wins, then the most important station. Nothing fits that way: the geocoder's first.
fn pick(query: &str, found: Vec<Station>) -> Option<(Station, Vec<String>)> {
    let rail: Vec<Station> = found
        .into_iter()
        .filter(|s| s.modes.iter().any(|m| is_rail(m)))
        .collect();
    let want = words(query);
    let mut fits: Vec<Station> = rail
        .iter()
        .filter(|s| {
            let have = words(&s.name);
            !want.is_empty() && want.iter().all(|w| have.contains(w))
        })
        .cloned()
        .collect();
    if fits.is_empty() {
        fits = rail;
    } else {
        let exact = |s: &Station| s.name.to_lowercase() == query.trim().to_lowercase();
        fits.sort_by(|a, b| {
            exact(b)
                .cmp(&exact(a))
                .then(b.importance.total_cmp(&a.importance))
        });
    }
    let mut it = fits.into_iter();
    let best = it.next()?;
    let mut others: Vec<String> = Vec::new();
    for s in it {
        if s.name != best.name && !others.contains(&s.name) && others.len() < 4 {
            others.push(s.name);
        }
    }
    Some((best, others))
}

/// `YYYY-MM-DDTHH:MM` on this machine's clock (or with an offset) as UTC.
fn parse_time(s: &str, tz: Tz) -> Result<DateTime<Utc>, String> {
    let s = s.trim();
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Ok(t.with_timezone(&Utc));
    }
    ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d %H:%M"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(s, f).ok())
        .and_then(|t| tz.from_local_datetime(&t).earliest())
        .map(|t| t.with_timezone(&Utc))
        .ok_or_else(|| format!("`time` must be YYYY-MM-DDTHH:MM, not '{s}'"))
}

/// Names come from outside: one line, not endless.
fn clean(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s.chars().filter(|c| !c.is_control()).take(80).collect()
}

fn minutes(d: chrono::Duration) -> String {
    let m = d.num_minutes();
    if m >= 60 {
        format!("{} h {:02} min", m / 60, m % 60)
    } else {
        format!("{m} min")
    }
}

/// `06:30 Nürnberg Hbf, platform 9`, with the delay when live data says so.
fn stop(
    p: &Place,
    at: DateTime<Utc>,
    planned: Option<DateTime<Utc>>,
    live: bool,
    tz: Tz,
) -> String {
    let tz = p.tz.as_deref().and_then(|t| t.parse().ok()).unwrap_or(tz);
    let planned = planned.unwrap_or(at);
    let mut out = format!(
        "{} {}",
        planned.with_timezone(&tz).format("%H:%M"),
        clean(&p.name)
    );
    if let Some(t) = p.track.as_deref().filter(|t| !t.trim().is_empty()) {
        let _ = write!(out, ", platform {}", clean(t));
    }
    let late = (at - planned).num_minutes();
    if live && late != 0 {
        let _ = write!(out, " ({late:+} min)");
    }
    out
}

/// One connection as a block of text; `None` when no train is in it.
fn describe(it: &Itinerary, tz: Tz) -> Option<String> {
    let rides: Vec<&Leg> = it.legs.iter().filter(|l| l.mode != "WALK").collect();
    let (first, last) = (rides.first()?, rides.last()?);
    let day = first
        .scheduled_start_time
        .unwrap_or(first.start_time)
        .with_timezone(&tz)
        .format("%a %Y-%m-%d");
    let changes = match rides.len() - 1 {
        0 => "direct".to_string(),
        1 => "1 change".to_string(),
        n => format!("{n} changes"),
    };
    let mut out = format!(
        "{day}, {}, {changes}",
        minutes(last.end_time - first.start_time)
    );
    if rides.iter().any(|l| l.cancelled) {
        out.push_str(", CANCELLED");
    }
    for l in rides {
        let name = l
            .display_name
            .as_deref()
            .or(l.route_short_name.as_deref())
            .filter(|n| !n.trim().is_empty())
            .unwrap_or("train");
        let _ = write!(
            out,
            "\n   {}: {} → {}{}",
            clean(name),
            stop(
                &l.from,
                l.start_time,
                l.scheduled_start_time,
                l.real_time,
                tz
            ),
            stop(&l.to, l.end_time, l.scheduled_end_time, l.real_time, tz),
            if l.real_time { " [live]" } else { "" },
        );
    }
    Some(out)
}

pub struct Trains {
    url: String,
    http: reqwest::Client,
}

impl Trains {
    pub fn new(config: &TrainsConfig) -> anyhow::Result<Self> {
        Ok(Self {
            url: config.url.clone(),
            http: reqwest::Client::builder()
                .user_agent(USER_AGENT)
                .timeout(TIMEOUT)
                .build()?,
        })
    }

    async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T, String> {
        let unreachable = |e: reqwest::Error| {
            format!("the timetable service does not answer: {}", e.without_url())
        };
        let mut r = self
            .http
            .get(format!("{}{path}", self.url))
            .query(query)
            .send()
            .await
            .map_err(unreachable)?;
        if !r.status().is_success() {
            return Err(format!("the timetable service answered {}", r.status()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = r.chunk().await.map_err(unreachable)? {
            if body.len() + chunk.len() > MAX_BYTES {
                return Err("the answer of the timetable service is too large".into());
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body)
            .map_err(|e| format!("the timetable service answered something unexpected: {e}"))
    }

    async fn station(&self, name: &str) -> Result<(Station, Vec<String>), String> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 100 {
            return Err("`from` and `to` must be the name of a station or town".into());
        }
        let query = [("text", name), ("type", "STOP"), ("language", "de")];
        let found: Vec<Station> = self.get("/api/v1/geocode", &query).await?;
        pick(name, found).ok_or_else(|| format!("no railway station found for '{name}'"))
    }

    /// The answer for the model.
    pub async fn connections(&self, args: &TrainArgs, tz: Tz) -> Result<String, String> {
        let at = match &args.time {
            Some(t) => parse_time(t, tz)?,
            None => Utc::now(),
        };
        let time = at.to_rfc3339_opts(SecondsFormat::Secs, true);
        let n = RESULTS;
        let ((from, from_others), (to, to_others)) =
            tokio::try_join!(self.station(&args.from), self.station(&args.to))?;
        let count = n.to_string();
        let arrive_by = args.arrive_by.unwrap_or(false);
        let query = [
            ("fromPlace", from.id.as_str()),
            ("toPlace", to.id.as_str()),
            ("time", time.as_str()),
            ("arriveBy", if arrive_by { "true" } else { "false" }),
            ("numItineraries", count.as_str()),
            ("transitModes", "RAIL"),
        ];
        let plan: Plan = self.get("/api/v5/plan", &query).await?;
        let mut found: Vec<String> = plan
            .itineraries
            .iter()
            .filter_map(|i| describe(i, tz))
            .collect();
        if arrive_by && found.len() > n {
            // the latest ones are the closest to the wanted arrival
            found.drain(..found.len() - n);
        }
        found.truncate(n);

        let mut out = format!("{} → {}\n", clean(&from.name), clean(&to.name));
        for (asked, others) in [(&args.from, from_others), (&args.to, to_others)] {
            if !others.is_empty() {
                let others: Vec<String> = others.iter().map(|o| clean(o)).collect();
                let _ = writeln!(out, "('{}' also fits: {})", clean(asked), others.join("; "));
            }
        }
        // else the first hit is taken for the first train of the day
        let here = at.with_timezone(&tz).format("%H:%M");
        let _ = if arrive_by {
            writeln!(
                out,
                "Searched: arrival by {here}. Later trains are not listed."
            )
        } else {
            writeln!(
                out,
                "Searched: departure from {here} on. There may be earlier trains, they are not listed."
            )
        };
        if found.is_empty() {
            out.push_str("No train connection found for that time.\n");
        }
        for (i, c) in found.iter().enumerate() {
            let _ = writeln!(out, "{}. {c}", i + 1);
        }
        let _ = write!(
            out,
            "Times are local at the station; without [live] they are the timetable, delays \
             unknown. No prices. Source: Transitous, {SOURCES}"
        );
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::{Json, Router, extract::RawQuery, http::HeaderMap, routing::get};
    use serde_json::{Value, json};

    use super::*;

    const TZ: Tz = chrono_tz::Europe::Berlin;

    fn station(name: &str, importance: f64, mode: &str) -> Station {
        Station {
            id: format!("id-{name}"),
            name: name.into(),
            modes: vec![mode.into()],
            importance,
        }
    }

    fn picked(query: &str, found: &[(&str, f64, &str)]) -> Option<String> {
        let found = found.iter().map(|(n, i, m)| station(n, *i, m)).collect();
        pick(query, found).map(|(s, _)| s.name)
    }

    #[test]
    fn the_station_meant_wins() {
        let fuerth = [
            ("Furth", 0.0009, "REGIONAL_RAIL"),
            ("Fürth (Bay) Hbf", 0.005, "REGIONAL_RAIL"),
            ("Fürth Rathaus", 0.9, "SUBWAY"),
            ("Fürth-Klinikum", 0.003, "SUBURBAN"),
        ];
        assert_eq!(picked("Fürth", &fuerth).unwrap(), "Fürth (Bay) Hbf");
        assert_eq!(picked("Furth", &fuerth).unwrap(), "Furth");
        let berlin = [
            ("Berlin Hauptbahnhof", 0.04, "HIGHSPEED_RAIL"),
            ("Wien Hauptbahnhof", 0.06, "HIGHSPEED_RAIL"),
        ];
        assert_eq!(
            picked("Berlin Hbf", &berlin).unwrap(),
            "Berlin Hauptbahnhof"
        );
        let frankfurt = [
            ("Frankfurt (M) Hbf", 0.03, "HIGHSPEED_RAIL"),
            ("Frankfurt (Oder)", 0.007, "REGIONAL_RAIL"),
        ];
        assert_eq!(
            picked("Frankfurt Oder", &frankfurt).unwrap(),
            "Frankfurt (Oder)"
        );
        assert_eq!(
            picked("Frankfurt", &frankfurt).unwrap(),
            "Frankfurt (M) Hbf"
        );
        assert_eq!(picked("Rathaus", &[("Rathaus", 1.0, "BUS")]), None);
    }

    #[test]
    fn local_times_become_utc() {
        let at = |s| parse_time(s, TZ).map(|t| t.to_rfc3339_opts(SecondsFormat::Secs, true));
        assert_eq!(at("2026-12-23T06:00").unwrap(), "2026-12-23T05:00:00Z");
        assert_eq!(at("2026-07-01 06:00").unwrap(), "2026-07-01T04:00:00Z");
        assert_eq!(
            at("2026-12-23T06:00:00+01:00").unwrap(),
            "2026-12-23T05:00:00Z"
        );
        assert!(at("morgen früh").is_err());
    }

    #[test]
    fn settings() {
        let read = |s| TrainsConfig::from_file(toml::from_str(s).unwrap());
        assert_eq!(read("").unwrap(), TrainsConfig::default());
        assert!(!read("enabled = false").unwrap().enabled);
        assert_eq!(
            read("url = \"https://motis.example/\"").unwrap().url,
            "https://motis.example"
        );
        assert!(read("url = \"motis.example\"").is_err());
    }

    fn leg(name: &str, from: &str, to: &str, start: &str, end: &str) -> Value {
        json!({
            "mode": "REGIONAL_RAIL", "displayName": name, "realTime": false,
            "from": {"name": from, "track": "9", "tz": "Europe/Berlin"},
            "to": {"name": to, "tz": "Europe/Berlin"},
            "startTime": start, "endTime": end,
            "scheduledStartTime": start, "scheduledEndTime": end,
        })
    }

    #[tokio::test]
    async fn asks_the_service_and_lists_the_trains() {
        let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let log = seen.clone();
        let note = move |h: &HeaderMap, q: Option<String>| {
            let agent = h["user-agent"].to_str().unwrap().to_string();
            log.lock().unwrap().push((agent, q.unwrap_or_default()));
        };
        let note2 = note.clone();
        let app = Router::new()
            .route(
                "/api/v1/geocode",
                get(move |h: HeaderMap, RawQuery(q): RawQuery| async move {
                    let a = q.as_deref().unwrap_or("").contains("Astadt");
                    note(&h, q);
                    let name = if a { "Astadt" } else { "Bdorf" };
                    Json(json!([{"id": name, "name": name, "modes": ["REGIONAL_RAIL"]}]))
                }),
            )
            .route(
                "/api/v5/plan",
                get(move |h: HeaderMap, RawQuery(q): RawQuery| async move {
                    note2(&h, q);
                    let mut late = leg("RE 2", "Astadt", "Cheim", "2026-12-23T06:05:00Z", "2026-12-23T06:30:00Z");
                    late["scheduledStartTime"] = json!("2026-12-23T06:00:00Z");
                    late["realTime"] = json!(true);
                    let mut gone = leg("RB 3", "Cheim", "Bdorf", "2026-12-23T06:40:00Z", "2026-12-23T07:15:00Z");
                    gone["cancelled"] = json!(true);
                    let walk = json!({"mode": "WALK", "from": {"name": "x"}, "to": {"name": "y"},
                        "startTime": "2026-12-23T06:30:00Z", "endTime": "2026-12-23T06:35:00Z"});
                    Json(json!({"itineraries": [
                        {"legs": [leg("RE 1", "Astadt", "Bdorf", "2026-12-23T05:30:00Z", "2026-12-23T06:41:00Z")]},
                        {"legs": [late, walk, gone]},
                        {"legs": [leg("RE 9", "Astadt", "Bdorf", "2026-12-23T09:30:00Z", "2026-12-23T10:41:00Z")]},
                        {"legs": [leg("RE 10", "Astadt", "Bdorf", "2026-12-23T09:30:00Z", "2026-12-23T10:41:00Z")]},
                        {"legs": [leg("RE 11", "Astadt", "Bdorf", "2026-12-23T09:30:00Z", "2026-12-23T10:41:00Z")]},
                    ]}))
                }),
            );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });

        let trains = Trains::new(&TrainsConfig { enabled: true, url }).unwrap();
        let args = TrainArgs {
            from: "Astadt".into(),
            to: "Bdorf".into(),
            time: Some("2026-12-23T06:00".into()),
            ..Default::default()
        };
        let out = trains.connections(&args, TZ).await.unwrap();
        assert!(out.starts_with("Astadt → Bdorf\nSearched: departure from 06:00 on. There may be earlier trains, they are not listed.\n1. Wed 2026-12-23, 1 h 11 min, direct\n   RE 1: 06:30 Astadt, platform 9 → 07:41 Bdorf\n"), "{out}");
        assert!(
            out.contains("2. Wed 2026-12-23, 1 h 10 min, 1 change, CANCELLED"),
            "{out}"
        );
        assert!(
            out.contains("RE 2: 07:00 Astadt, platform 9 (+5 min) → 07:30 Cheim [live]"),
            "{out}"
        );
        assert!(out.contains("RE 10") && !out.contains("RE 11"), "{out}");
        assert!(out.ends_with(SOURCES), "{out}");
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert!(
            seen.iter()
                .all(|(a, _)| a.starts_with("archentic/") && a.contains("https://"))
        );
        assert!(
            seen[2].1.contains("time=2026-12-23T05%3A00%3A00Z"),
            "{}",
            seen[2].1
        );
    }

    #[tokio::test]
    async fn an_unreachable_service_is_said_so() {
        let config = TrainsConfig {
            enabled: true,
            url: "http://127.0.0.1:9".into(),
        };
        let args = TrainArgs {
            from: "A".into(),
            to: "B".into(),
            ..Default::default()
        };
        let e = Trains::new(&config)
            .unwrap()
            .connections(&args, TZ)
            .await
            .unwrap_err();
        assert!(e.contains("does not answer"), "{e}");
    }
}
