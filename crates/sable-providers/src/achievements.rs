//! Achievement readers and API clients: Steam local VDF + global rarity, GOG Galaxy, and RetroAchievements.

use std::collections::HashMap;

use camino::{Utf8Path, Utf8PathBuf};
use reqwest::StatusCode;
use sable_core::records::Achievement;
use sable_core::{GameId, RunnerKind, SableError};
use serde_json::Value;

use crate::gog::network;
use crate::vdf::{self, Bin};
use crate::{json_arr, json_str};

fn network_redacted(err: reqwest::Error) -> SableError {
    network(err.without_url())
}

fn normalize_alnum(input: &str) -> String {
    input
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn url_encode(input: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

fn bin_str<'a>(node: &'a Bin, key: &str) -> Option<&'a str> {
    match node.get(key)? {
        Bin::Str(s) => Some(s.as_str()),
        _ => None,
    }
}

fn bin_u32(node: &Bin, key: &str) -> Option<u32> {
    match node.get(key)? {
        Bin::Int(v) => Some(*v),
        Bin::U64(v) => u32::try_from(*v).ok(),
        Bin::I64(v) => u32::try_from(*v).ok(),
        Bin::Str(s) | Bin::WStr(s) => s.trim().parse::<u32>().ok(),
        _ => None,
    }
}

fn bin_u64(node: &Bin, key: &str) -> Option<u64> {
    match node.get(key)? {
        Bin::Int(v) => Some(u64::from(*v)),
        Bin::U64(v) => Some(*v),
        Bin::I64(v) => u64::try_from(*v).ok(),
        Bin::Str(s) | Bin::WStr(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn bin_ts_val(val: &Bin) -> Option<i64> {
    match val {
        Bin::Int(v) if *v > 0 => Some(i64::from(*v)),
        Bin::U64(v) if *v > 0 => i64::try_from(*v).ok(),
        Bin::I64(v) if *v > 0 => Some(*v),
        Bin::Str(s) | Bin::WStr(s) => s.trim().parse::<i64>().ok().filter(|&t| t > 0),
        _ => None,
    }
}

fn unlock_ts(node: &Bin) -> Option<i64> {
    node.get("UnlockTime")
        .and_then(bin_ts_val)
        .or_else(|| node.get("unlock_time").and_then(bin_ts_val))
}

fn bin_bool(node: &Bin, key: &str) -> Option<bool> {
    match node.get(key)? {
        Bin::Int(v) => Some(*v != 0),
        Bin::U64(v) => Some(*v != 0),
        Bin::I64(v) => Some(*v != 0),
        Bin::Str(s) | Bin::WStr(s) => match s.trim().to_ascii_lowercase().as_str() {
            "1" | "true" => Some(true),
            "0" | "false" | "" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn english_or_str(node: Option<&Bin>) -> Option<String> {
    let node = node?;
    match node {
        Bin::Str(s) | Bin::WStr(s) => Some(s.clone()),
        Bin::Map(entries) => {
            if let Some(Bin::Str(eng) | Bin::WStr(eng)) = node.get("english") {
                return Some(eng.clone());
            }
            entries.iter().find_map(|(_, v)| match v {
                Bin::Str(s) | Bin::WStr(s) if !s.is_empty() => Some(s.clone()),
                _ => None,
            })
        }
        _ => None,
    }
}

#[derive(Default)]
struct UnlockState {
    unlocked: bool,
    unlocked_at: Option<i64>,
}

impl UnlockState {
    fn merge(&mut self, unlocked: bool, ts: Option<i64>) {
        if unlocked || ts.is_some_and(|t| t > 0) {
            self.unlocked = true;
        }
        if let Some(t) = ts.filter(|&t| t > 0) {
            self.unlocked_at = Some(t);
        }
    }
}

struct SchemaEntry {
    stat_key: String,
    bit_key: String,
    bit_num: Option<u32>,
    achievement: Achievement,
}

fn parse_schema(root: &Bin, appid: &str, game_id: GameId) -> Vec<SchemaEntry> {
    let app = root.get(appid).unwrap_or(root);
    let stats = app.get("stats").unwrap_or(app);
    let Bin::Map(stat_entries) = stats else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (stat_key, stat_node) in stat_entries {
        let Some(Bin::Map(bits)) = stat_node.get("bits") else {
            continue;
        };
        for (bit_key, bit_node) in bits {
            let external_id = bin_str(bit_node, "name")
                .filter(|s| !s.is_empty())
                .unwrap_or(bit_key.as_str())
                .to_string();
            let display = bit_node.get("display");
            let name = display
                .and_then(|d| english_or_str(d.get("name")))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| external_id.clone());
            let description = display
                .and_then(|d| english_or_str(d.get("desc")))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let hidden = display
                .and_then(|d| bin_bool(d, "hidden"))
                .or_else(|| bin_bool(bit_node, "hidden"))
                .unwrap_or(false);
            let icon_url = display
                .and_then(|d| bin_str(d, "icon"))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| {
                    if s.starts_with("http://") || s.starts_with("https://") {
                        s.to_string()
                    } else {
                        format!(
                            "https://steamcdn-a.akamaihd.net/steamcommunity/public/images/apps/{appid}/{s}"
                        )
                    }
                });
            let unlock_ts = unlock_ts(bit_node);
            let unlocked = bin_bool(bit_node, "unlocked").unwrap_or(false) || unlock_ts.is_some();
            let bit_num = bin_u32(bit_node, "bit").or_else(|| bit_key.parse::<u32>().ok());
            out.push(SchemaEntry {
                stat_key: stat_key.to_ascii_lowercase(),
                bit_key: bit_key.to_ascii_lowercase(),
                bit_num,
                achievement: Achievement {
                    game_id,
                    provider: "steam".into(),
                    external_id,
                    name,
                    description,
                    icon_url,
                    unlocked,
                    unlocked_at: unlock_ts,
                    rarity_percent: None,
                    hidden,
                },
            });
        }
    }
    out
}

fn collect_user_unlocks(
    root: &Bin,
    appid: &str,
    by_bit: &mut HashMap<(String, String), UnlockState>,
    by_name: &mut HashMap<String, UnlockState>,
) {
    let app = root
        .get(appid)
        .or_else(|| root.get("UserGameStats"))
        .unwrap_or(root);
    if let Some(Bin::Map(stats)) = app.get("stats") {
        for (stat_key, stat_node) in stats {
            let sk = stat_key.to_ascii_lowercase();
            if let Some(mask) = bin_u64(stat_node, "data") {
                for bit in 0..64u32 {
                    if mask & (1u64 << bit) != 0 {
                        by_bit
                            .entry((sk.clone(), bit.to_string()))
                            .or_default()
                            .merge(true, None);
                    }
                }
            }
            if let Some(Bin::Map(times)) = stat_node
                .get("AchievementTimes")
                .or_else(|| stat_node.get("achievement_times"))
            {
                for (bit_key, val) in times {
                    if let Some(ts) = bin_ts_val(val) {
                        by_bit
                            .entry((sk.clone(), bit_key.to_ascii_lowercase()))
                            .or_default()
                            .merge(true, Some(ts));
                    }
                }
            }
            if let Some(Bin::Map(bits)) = stat_node.get("bits") {
                for (bit_key, bit_node) in bits {
                    let ts = unlock_ts(bit_node);
                    let unlocked = bin_bool(bit_node, "unlocked").unwrap_or(false) || ts.is_some();
                    by_bit
                        .entry((sk.clone(), bit_key.to_ascii_lowercase()))
                        .or_default()
                        .merge(unlocked, ts);
                    if let Some(name) = bin_str(bit_node, "name") {
                        by_name
                            .entry(name.to_ascii_lowercase())
                            .or_default()
                            .merge(unlocked, ts);
                    }
                }
            }
            let ts = unlock_ts(stat_node);
            let unlocked = bin_bool(stat_node, "unlocked").unwrap_or(false);
            if unlocked || ts.is_some() {
                let name = bin_str(stat_node, "name").unwrap_or(stat_key.as_str());
                by_name
                    .entry(name.to_ascii_lowercase())
                    .or_default()
                    .merge(unlocked, ts);
            }
        }
    }
    if let Some(Bin::Map(times)) = app
        .get("AchievementTimes")
        .or_else(|| app.get("achievement_times"))
    {
        for (ach_key, val) in times {
            if let Some(ts) = bin_ts_val(val) {
                by_name
                    .entry(ach_key.to_ascii_lowercase())
                    .or_default()
                    .merge(true, Some(ts));
            }
        }
    }
    if let Some(Bin::Map(achs)) = app.get("achievements") {
        for (ach_key, ach_node) in achs {
            let ts = unlock_ts(ach_node);
            let unlocked = bin_bool(ach_node, "unlocked").unwrap_or(false) || ts.is_some();
            let name = bin_str(ach_node, "name").unwrap_or(ach_key.as_str());
            by_name
                .entry(name.to_ascii_lowercase())
                .or_default()
                .merge(unlocked, ts);
        }
    }
}

fn user_stats_files(stats_dir: &Utf8Path, appid: &str) -> Vec<Utf8PathBuf> {
    let suffix = format!("_{appid}.bin");
    let Ok(entries) = stats_dir.read_dir_utf8() else {
        return Vec::new();
    };
    let mut files: Vec<(std::time::SystemTime, Utf8PathBuf)> = entries
        .flatten()
        .map(|e| e.path().to_path_buf())
        .filter(|p| {
            p.file_name().is_some_and(|n| {
                n.starts_with("UserGameStats_")
                    && !n.starts_with("UserGameStatsSchema_")
                    && n.ends_with(&suffix)
            })
        })
        .map(|p| {
            let mtime = std::fs::metadata(&p)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            (mtime, p)
        })
        .collect();
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    files.into_iter().map(|(_, p)| p).collect()
}

/// Reads Steam achievement definitions and unlock state from local binary VDF files.
/// Fails soft and returns an empty vector if files are absent or cannot be parsed.
pub fn read_steam_local_achievements(
    steam_roots: &[Utf8PathBuf],
    appid: &str,
    game_id: GameId,
) -> Vec<Achievement> {
    for root in steam_roots {
        let stats_dir = root.join("appcache/stats");
        let schema_path = stats_dir.join(format!("UserGameStatsSchema_{appid}.bin"));
        let Ok(schema_bytes) = std::fs::read(&schema_path) else {
            continue;
        };
        let Ok(schema_bin) = vdf::parse_binary(&schema_bytes) else {
            continue;
        };
        let mut entries = parse_schema(&schema_bin, appid, game_id);
        if entries.is_empty() {
            continue;
        }
        let mut by_bit = HashMap::new();
        let mut by_name = HashMap::new();
        for user_file in user_stats_files(&stats_dir, appid) {
            if let Ok(bytes) = std::fs::read(&user_file)
                && let Ok(bin) = vdf::parse_binary(&bytes)
            {
                collect_user_unlocks(&bin, appid, &mut by_bit, &mut by_name);
                break;
            }
        }
        for entry in &mut entries {
            if let Some(st) = by_bit.get(&(entry.stat_key.clone(), entry.bit_key.clone())) {
                if st.unlocked {
                    entry.achievement.unlocked = true;
                }
                if st.unlocked_at.is_some() {
                    entry.achievement.unlocked_at = st.unlocked_at;
                }
            }
            if let Some(bit_num) = entry.bit_num
                && let Some(st) = by_bit.get(&(entry.stat_key.clone(), bit_num.to_string()))
            {
                if st.unlocked {
                    entry.achievement.unlocked = true;
                }
                if st.unlocked_at.is_some() {
                    entry.achievement.unlocked_at = st.unlocked_at;
                }
            }
            if let Some(st) = by_name.get(&entry.achievement.external_id.to_ascii_lowercase()) {
                if st.unlocked {
                    entry.achievement.unlocked = true;
                }
                if st.unlocked_at.is_some() {
                    entry.achievement.unlocked_at = st.unlocked_at;
                }
            }
        }
        return entries.into_iter().map(|e| e.achievement).collect();
    }
    Vec::new()
}

pub async fn fetch_steam_global_rarity(
    client: &reqwest::Client,
    base: &str,
    appid: &str,
) -> Result<HashMap<String, f32>, SableError> {
    let trimmed = appid.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(HashMap::new());
    }
    let url = format!(
        "{}/ISteamUserStats/GetGlobalAchievementPercentagesForApp/v2/?gameid={trimmed}",
        base.trim_end_matches('/')
    );
    let resp = client.get(url).send().await.map_err(network)?;
    if resp.status() == StatusCode::NOT_FOUND {
        return Ok(HashMap::new());
    }
    let doc: Value = resp
        .error_for_status()
        .map_err(network)?
        .json()
        .await
        .map_err(network)?;
    let mut out = HashMap::new();
    for item in json_arr(&doc["achievementpercentages"]["achievements"]) {
        let Some(name) = json_str(item, "name").filter(|s| !s.is_empty()) else {
            continue;
        };
        let pct = item["percent"]
            .as_f64()
            .or_else(|| item["percent"].as_str().and_then(|s| s.parse::<f64>().ok()));
        if let Some(pct) = pct {
            out.insert(name.to_ascii_lowercase(), pct as f32);
        }
    }
    Ok(out)
}

/// Parses `YYYY-MM-DD HH:MM:SS` or RFC 3339 timestamps into Unix seconds (UTC).
pub fn parse_timestamp(input: &str) -> Option<i64> {
    let s = input.trim();
    if !s.is_ascii() || s.len() < 19 {
        return None;
    }
    let date_part = &s[..10];
    let sep = s.as_bytes()[10];
    if sep != b'T' && sep != b't' && sep != b' ' {
        return None;
    }
    let time_part = &s[11..19];
    let mut d = date_part.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    let mut t = time_part.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let min: i64 = t.next()?.parse().ok()?;
    let sec: i64 = t.next()?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }

    // Howard Hinnant's civil-to-days algorithm.
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;

    let mut ts = days * 86_400 + hour * 3600 + min * 60 + sec;

    // Apply numeric timezone offset (+HH:MM or -HH:MM) if present after fractional seconds.
    let mut tz = &s[19..];
    if tz.starts_with('.') {
        tz = tz.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    }
    if let Some(sign_ch) = tz.chars().next().filter(|&c| c == '+' || c == '-') {
        let rest = &tz[1..];
        let (hh, mm) = if let Some((h, m)) = rest.split_once(':') {
            (
                h.parse::<i64>().ok()?,
                m.get(..2).unwrap_or(m).parse::<i64>().ok()?,
            )
        } else if rest.len() >= 4 {
            (
                rest[..2].parse::<i64>().ok()?,
                rest[2..4].parse::<i64>().ok()?,
            )
        } else {
            return None;
        };
        let offset = (hh * 3600) + (mm * 60);
        if sign_ch == '+' {
            ts -= offset;
        } else {
            ts += offset;
        }
    }
    Some(ts)
}

fn json_id_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub async fn fetch_gog_achievements(
    client: &reqwest::Client,
    gameplay_base: &str,
    access_token: &str,
    client_id: &str,
    user_id: &str,
    game_id: GameId,
) -> Result<Vec<Achievement>, SableError> {
    let url = format!(
        "{}/clients/{}/users/{}/achievements",
        gameplay_base.trim_end_matches('/'),
        url_encode(client_id),
        url_encode(user_id),
    );
    let resp = client
        .get(url)
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(network)?;
    if resp.status() == StatusCode::NOT_FOUND {
        return Ok(Vec::new());
    }
    let doc: Value = resp
        .error_for_status()
        .map_err(network)?
        .json()
        .await
        .map_err(network)?;
    let mut out = Vec::new();
    for item in json_arr(&doc["items"]) {
        let Some(external_id) = json_id_string(&item["achievement_key"])
            .or_else(|| json_id_string(&item["achievement_id"]))
        else {
            continue;
        };
        let name = json_str(item, "name")
            .filter(|s| !s.is_empty())
            .unwrap_or(&external_id)
            .to_string();
        let description = json_str(item, "description")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let unlocked_at = json_str(item, "date_unlocked").and_then(parse_timestamp);
        let unlocked = unlocked_at.is_some()
            || item["unlocked"].as_bool() == Some(true)
            || json_str(item, "date_unlocked").is_some_and(|s| !s.is_empty());
        let icon_url = if unlocked {
            json_str(item, "image_url_unlocked").or_else(|| json_str(item, "image_url_locked"))
        } else {
            json_str(item, "image_url_locked").or_else(|| json_str(item, "image_url_unlocked"))
        }
        .filter(|s| !s.is_empty())
        .map(str::to_string);
        let rarity_percent = item["rarity"]
            .as_f64()
            .or_else(|| item["rarity"].as_str().and_then(|s| s.parse::<f64>().ok()))
            .map(|r| r as f32);
        let hidden =
            item["visible"].as_bool() == Some(false) || item["hidden"].as_bool() == Some(true);
        out.push(Achievement {
            game_id,
            provider: "gog".into(),
            external_id,
            name,
            description,
            icon_url,
            unlocked,
            unlocked_at,
            rarity_percent,
            hidden,
        });
    }
    Ok(out)
}

pub async fn fetch_steam_web_achievements(
    client: &reqwest::Client,
    base: &str,
    steamid64: &str,
    api_key: &str,
    appid: &str,
    game_id: GameId,
) -> Result<Vec<Achievement>, SableError> {
    let root = base.trim_end_matches('/');
    let enc_app = url_encode(appid);
    let enc_key = url_encode(api_key);
    let enc_steamid = url_encode(steamid64);

    let player_url = format!(
        "{root}/ISteamUserStats/GetPlayerAchievements/v1/?appid={enc_app}&key={enc_key}&steamid={enc_steamid}&l=english"
    );
    let schema_url =
        format!("{root}/ISteamUserStats/GetSchemaForGame/v2/?appid={enc_app}&key={enc_key}");

    let (player_resp, schema_resp) =
        tokio::join!(client.get(player_url).send(), client.get(schema_url).send(),);
    let player_resp = player_resp.map_err(network_redacted)?;
    if player_resp.status() == StatusCode::NOT_FOUND {
        return Ok(Vec::new());
    }
    let player_doc: Value = player_resp
        .error_for_status()
        .map_err(network_redacted)?
        .json()
        .await
        .map_err(network_redacted)?;

    let playerstats = &player_doc["playerstats"];
    if playerstats["success"].as_bool() != Some(true) {
        let msg = json_str(playerstats, "error").unwrap_or("Steam playerstats request failed");
        return Err(SableError::Network {
            message: msg.to_string(),
        });
    }

    let schema_resp = schema_resp.map_err(network_redacted)?;
    let schema_doc: Value = if schema_resp.status() == StatusCode::NOT_FOUND {
        Value::Null
    } else {
        schema_resp
            .error_for_status()
            .map_err(network_redacted)?
            .json()
            .await
            .map_err(network_redacted)?
    };

    let player_items = json_arr(&playerstats["achievements"]);
    let mut states: HashMap<String, (bool, Option<i64>)> =
        HashMap::with_capacity(player_items.len());
    for item in player_items {
        let Some(apiname) = json_str(item, "apiname").filter(|s| !s.is_empty()) else {
            continue;
        };
        let unlocked =
            item["achieved"].as_u64() == Some(1) || item["achieved"].as_bool() == Some(true);
        let unlocked_at = item["unlocktime"]
            .as_i64()
            .or_else(|| {
                item["unlocktime"]
                    .as_u64()
                    .and_then(|u| i64::try_from(u).ok())
            })
            .filter(|&t| t > 0);
        states.insert(apiname.to_ascii_lowercase(), (unlocked, unlocked_at));
    }

    let schema_items = json_arr(&schema_doc["game"]["availableGameStats"]["achievements"]);
    if !schema_items.is_empty() {
        let mut out = Vec::with_capacity(schema_items.len());
        for item in schema_items {
            let Some(external_id) = json_str(item, "name").filter(|s| !s.is_empty()) else {
                continue;
            };
            let (unlocked, unlocked_at) = states
                .get(&external_id.to_ascii_lowercase())
                .copied()
                .unwrap_or((false, None));
            let name = json_str(item, "displayName")
                .filter(|s| !s.is_empty())
                .unwrap_or(external_id)
                .to_string();
            let description = json_str(item, "description")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let icon_url = if unlocked {
                json_str(item, "icon").or_else(|| json_str(item, "icongray"))
            } else {
                json_str(item, "icongray").or_else(|| json_str(item, "icon"))
            }
            .filter(|s| !s.is_empty())
            .map(str::to_string);
            let hidden =
                item["hidden"].as_u64() == Some(1) || item["hidden"].as_bool() == Some(true);
            out.push(Achievement {
                game_id,
                provider: "steam".into(),
                external_id: external_id.to_string(),
                name,
                description,
                icon_url,
                unlocked,
                unlocked_at,
                rarity_percent: None,
                hidden,
            });
        }
        return Ok(out);
    }

    let mut out = Vec::with_capacity(player_items.len());
    for item in player_items {
        let Some(external_id) = json_str(item, "apiname").filter(|s| !s.is_empty()) else {
            continue;
        };
        let (unlocked, unlocked_at) = states
            .get(&external_id.to_ascii_lowercase())
            .copied()
            .unwrap_or((false, None));
        let name = json_str(item, "name")
            .filter(|s| !s.is_empty())
            .unwrap_or(external_id)
            .to_string();
        let description = json_str(item, "description")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        out.push(Achievement {
            game_id,
            provider: "steam".into(),
            external_id: external_id.to_string(),
            name,
            description,
            icon_url: None,
            unlocked,
            unlocked_at,
            rarity_percent: None,
            hidden: false,
        });
    }
    Ok(out)
}

fn map_ra_console(token: &str) -> Option<u32> {
    match token.trim().to_ascii_lowercase().as_str() {
        "megadrive" | "mega-drive" | "genesis" => Some(1),
        "n64" => Some(2),
        "snes" => Some(3),
        "gb" => Some(4),
        "gba" => Some(5),
        "gbc" => Some(6),
        "nes" => Some(7),
        "pcengine" | "pce" | "tg16" => Some(8),
        "ps1" | "psx" | "duckstation" => Some(12),
        "gc" | "gamecube" => Some(16),
        "nds" => Some(18),
        "wii" => Some(19),
        "ps2" | "pcsx2" => Some(21),
        "arcade" | "mame" => Some(27),
        "saturn" => Some(39),
        "dreamcast" => Some(40),
        "psp" => Some(41),
        "3ds" | "azahar" | "citra" => Some(62),
        _ => None,
    }
}

pub fn ra_console_id(platform: &str, runner: &RunnerKind) -> Option<u32> {
    map_ra_console(platform).or_else(|| match runner {
        RunnerKind::Emulator(id) => map_ra_console(id),
        _ => None,
    })
}

/// Fetches `(game_id, title)` entries for games with achievements on a RetroAchievements console.
pub async fn fetch_ra_game_list(
    client: &reqwest::Client,
    ra_base: &str,
    username: &str,
    api_key: &str,
    console_id: u32,
) -> Result<Vec<(String, String)>, SableError> {
    let url = format!(
        "{}/API/API_GetGameList.php?z={}&y={}&i={console_id}&h=0&f=1",
        ra_base.trim_end_matches('/'),
        url_encode(username),
        url_encode(api_key),
    );
    let resp = client.get(url).send().await.map_err(network_redacted)?;
    if resp.status() == StatusCode::NOT_FOUND {
        return Ok(Vec::new());
    }
    let doc: Value = resp
        .error_for_status()
        .map_err(network_redacted)?
        .json()
        .await
        .map_err(network_redacted)?;
    let mut out = Vec::new();
    for item in json_arr(&doc) {
        let Some(entry_title) = json_str(item, "Title").or_else(|| json_str(item, "title")) else {
            continue;
        };
        if let Some(id) = json_id_string(&item["ID"]).or_else(|| json_id_string(&item["id"])) {
            out.push((id, entry_title.to_string()));
        }
    }
    Ok(out)
}

/// Finds a matching RetroAchievements game ID from a cached console game list.
pub fn match_ra_game_id(games: &[(String, String)], title: &str) -> Option<String> {
    let target = normalize_alnum(title);
    if target.is_empty() {
        return None;
    }
    games
        .iter()
        .find(|(_, entry_title)| normalize_alnum(entry_title) == target)
        .map(|(id, _)| id.clone())
}

pub async fn find_ra_game_id(
    client: &reqwest::Client,
    ra_base: &str,
    username: &str,
    api_key: &str,
    console_id: u32,
    title: &str,
) -> Result<Option<String>, SableError> {
    if normalize_alnum(title).is_empty() {
        return Ok(None);
    }
    let list = fetch_ra_game_list(client, ra_base, username, api_key, console_id).await?;
    Ok(match_ra_game_id(&list, title))
}

pub async fn fetch_ra_achievements(
    client: &reqwest::Client,
    ra_base: &str,
    username: &str,
    api_key: &str,
    ra_game_id: &str,
    game_id: GameId,
) -> Result<Vec<Achievement>, SableError> {
    let url = format!(
        "{}/API/API_GetGameInfoAndUserProgress.php?z={}&y={}&u={}&g={}",
        ra_base.trim_end_matches('/'),
        url_encode(username),
        url_encode(api_key),
        url_encode(username),
        url_encode(ra_game_id),
    );
    let resp = client.get(url).send().await.map_err(network_redacted)?;
    if resp.status() == StatusCode::NOT_FOUND {
        return Ok(Vec::new());
    }
    let doc: Value = resp
        .error_for_status()
        .map_err(network_redacted)?
        .json()
        .await
        .map_err(network_redacted)?;
    let players = doc["NumDistinctPlayersCasual"]
        .as_f64()
        .filter(|&n| n > 0.0)
        .or_else(|| doc["NumDistinctPlayers"].as_f64().filter(|&n| n > 0.0))
        .unwrap_or(0.0);

    let parse_item = |fallback_id: Option<&str>, item: &Value| -> Option<Achievement> {
        let external_id =
            json_id_string(&item["ID"]).or_else(|| fallback_id.map(str::to_string))?;
        let name = json_str(item, "Title")
            .filter(|s| !s.is_empty())
            .unwrap_or(&external_id)
            .to_string();
        let description = json_str(item, "Description")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let earned_str = json_str(item, "DateEarnedHardcore")
            .filter(|s| !s.is_empty())
            .or_else(|| json_str(item, "DateEarned").filter(|s| !s.is_empty()));
        let unlocked_at = earned_str.and_then(parse_timestamp);
        let unlocked = unlocked_at.is_some()
            || earned_str.is_some()
            || item["unlocked"].as_bool() == Some(true);
        let icon_url = json_str(item, "BadgeName")
            .filter(|s| !s.is_empty())
            .map(|badge| {
                if badge.starts_with("http://") || badge.starts_with("https://") {
                    badge.to_string()
                } else {
                    format!("https://media.retroachievements.org/Badge/{badge}.png")
                }
            });
        let awarded = item["NumAwarded"]
            .as_f64()
            .or_else(|| item["NumAwardedHardcore"].as_f64());
        let rarity_percent = if players > 0.0 {
            awarded.map(|a| ((a / players) * 100.0).clamp(0.0, 100.0) as f32)
        } else {
            None
        };
        Some(Achievement {
            game_id,
            provider: "retroachievements".into(),
            external_id,
            name,
            description,
            icon_url,
            unlocked,
            unlocked_at,
            rarity_percent,
            hidden: false,
        })
    };

    let mut out = Vec::new();
    match &doc["Achievements"] {
        Value::Object(map) => {
            for (k, v) in map {
                if let Some(ach) = parse_item(Some(k), v) {
                    out.push(ach);
                }
            }
        }
        Value::Array(arr) => {
            for v in arr {
                if let Some(ach) = parse_item(None, v) {
                    out.push(ach);
                }
            }
        }
        _ => {}
    }
    Ok(out)
}

fn json_localized_str(val: &Value) -> Option<String> {
    match val {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Object(map) => {
            if let Some(Value::String(s)) = map.get("english")
                && !s.trim().is_empty()
            {
                return Some(s.trim().to_string());
            }
            map.values().find_map(|v| {
                v.as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
        }
        _ => None,
    }
}

fn json_hidden(val: &Value) -> bool {
    match val {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_i64().is_some_and(|v| v != 0),
        Value::String(s) => matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true"),
        _ => false,
    }
}

fn gse_icon_url(raw: Option<&str>, appid: &str) -> Option<String> {
    let raw = raw?.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return Some(raw.to_string());
    }
    if !raw.contains('/') && !raw.contains('\\') {
        return Some(format!(
            "https://shared.fastly.steamstatic.com/community_assets/images/apps/{appid}/{raw}"
        ));
    }
    None
}

fn collect_gse_unlocks(prefix: &Utf8Path, appid: &str) -> HashMap<String, UnlockState> {
    let mut unlocks: HashMap<String, UnlockState> = HashMap::new();
    let users_dir = prefix.join("drive_c/users");
    let Ok(users) = users_dir.read_dir_utf8() else {
        return unlocks;
    };
    for user in users.flatten() {
        let roaming = user.path().join("AppData/Roaming");
        for emu_dir in ["GSE Saves", "Goldberg SteamEmu Saves"] {
            let path = roaming.join(emu_dir).join(appid).join("achievements.json");
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            for (key, entry) in map {
                let ts = entry["earned_time"].as_i64().filter(|&t| t > 0);
                let unlocked = entry["earned"].as_bool().unwrap_or(false) || ts.is_some();
                unlocks
                    .entry(key.to_ascii_lowercase())
                    .or_default()
                    .merge(unlocked, ts);
            }
        }
    }
    unlocks
}

/// Reads achievement definitions from a local Goldberg/GSE `steam_settings/achievements.json`
/// and merges unlock state from `<prefix>/drive_c/users/*/AppData/Roaming/{GSE Saves,Goldberg SteamEmu Saves}/<appid>/achievements.json`.
/// Fails soft and returns an empty vector if no schema file is present.
pub fn read_gse_local_achievements(
    game_dirs: &[Utf8PathBuf],
    prefix: Option<&Utf8Path>,
    appid: &str,
    game_id: GameId,
) -> Vec<Achievement> {
    let schema = game_dirs.iter().find_map(|dir| {
        let path = dir.join("steam_settings/achievements.json");
        let bytes = std::fs::read(&path).ok()?;
        serde_json::from_slice::<Value>(&bytes).ok()
    });
    let Some(Value::Array(entries)) = schema else {
        return Vec::new();
    };
    let unlocks = prefix
        .map(|p| collect_gse_unlocks(p, appid))
        .unwrap_or_default();

    entries
        .iter()
        .filter_map(|item| {
            let external_id = json_str(item, "name")?.trim().to_string();
            if external_id.is_empty() {
                return None;
            }
            let name =
                json_localized_str(&item["displayName"]).unwrap_or_else(|| external_id.clone());
            let description = json_localized_str(&item["description"]);
            let hidden = json_hidden(&item["hidden"]);
            let state = unlocks.get(&external_id.to_ascii_lowercase());
            let unlocked = state.is_some_and(|s| s.unlocked);
            let unlocked_at = state.and_then(|s| s.unlocked_at);
            let icon_key = if unlocked { "icon" } else { "icongray" };
            let icon_url = gse_icon_url(json_str(item, icon_key), appid)
                .or_else(|| gse_icon_url(json_str(item, "icon"), appid));
            Some(Achievement {
                game_id,
                provider: "steam".into(),
                external_id,
                name,
                description,
                icon_url,
                unlocked,
                unlocked_at,
                rarity_percent: None,
                hidden,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_gse_schema_and_merges_unlocks() {
        let tmp = tempfile::tempdir().ok();
        let Some(tmp) = tmp else {
            panic!("tempdir failed");
        };
        let root = Utf8PathBuf::try_from(tmp.path().to_path_buf()).ok();
        let Some(root) = root else {
            panic!("utf8 path failed");
        };
        let game_dir = root.join("game");
        let settings = game_dir.join("steam_settings");
        assert!(std::fs::create_dir_all(&settings).is_ok());
        assert!(
            std::fs::write(
                settings.join("achievements.json"),
                r#"[
                    {
                        "name": "ACH_1",
                        "displayName": "First Blood",
                        "description": "Defeat the first boss.",
                        "hidden": 0,
                        "icon": "https://example.invalid/1.jpg",
                        "icongray": "https://example.invalid/1_gray.jpg"
                    },
                    {
                        "name": "ACH_2",
                        "displayName": { "english": "Secret Path" },
                        "description": { "english": "Find the hidden room." },
                        "hidden": 1,
                        "icon": "abc.jpg",
                        "icongray": "abc_gray.jpg"
                    }
                ]"#,
            )
            .is_ok()
        );

        let prefix = root.join("prefix");
        let saves = prefix.join("drive_c/users/steamuser/AppData/Roaming/GSE Saves/2638890");
        assert!(std::fs::create_dir_all(&saves).is_ok());
        assert!(
            std::fs::write(
                saves.join("achievements.json"),
                r#"{
                    "ACH_1": { "earned": true, "earned_time": 1796200000 },
                    "ACH_2": { "earned": false, "earned_time": 0 }
                }"#,
            )
            .is_ok()
        );

        let items = read_gse_local_achievements(
            std::slice::from_ref(&game_dir),
            Some(prefix.as_path()),
            "2638890",
            GameId::new(),
        );
        assert_eq!(items.len(), 2);

        assert_eq!(items[0].external_id, "ACH_1");
        assert_eq!(items[0].name, "First Blood");
        assert_eq!(
            items[0].description.as_deref(),
            Some("Defeat the first boss.")
        );
        assert!(items[0].unlocked);
        assert_eq!(items[0].unlocked_at, Some(1_796_200_000));
        assert!(!items[0].hidden);
        assert_eq!(
            items[0].icon_url.as_deref(),
            Some("https://example.invalid/1.jpg")
        );

        assert_eq!(items[1].external_id, "ACH_2");
        assert_eq!(items[1].name, "Secret Path");
        assert!(!items[1].unlocked);
        assert_eq!(items[1].unlocked_at, None);
        assert!(items[1].hidden);
        assert_eq!(
            items[1].icon_url.as_deref(),
            Some(
                "https://shared.fastly.steamstatic.com/community_assets/images/apps/2638890/abc_gray.jpg"
            )
        );
    }
}
