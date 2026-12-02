//! Game metadata providers: Steam AppDetails, ProtonDB, Steam Deck compatibility, and GOG v2.

use reqwest::StatusCode;
use sable_core::SableError;
use serde_json::Value;

use crate::gog::network;
use crate::{json_arr, json_str};

fn env_or(var: &str, default: &str) -> String {
    std::env::var(var)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
}

pub fn steam_store_api() -> String {
    env_or("SABLE_STEAM_STORE_API", "https://store.steampowered.com")
}

pub fn protondb_api() -> String {
    env_or("SABLE_PROTONDB_API", "https://www.protondb.com")
}

pub fn gog_api() -> String {
    env_or("SABLE_GOG_API", "https://api.gog.com")
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SteamAppMetadata {
    pub summary: Option<String>,
    pub developers: Vec<String>,
    pub publishers: Vec<String>,
    pub genres: Vec<String>,
    pub release_year: Option<i32>,
    pub metacritic_score: Option<i32>,
}

fn decode_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        if let Some(semi) = rest.find(';').filter(|&i| i <= 12) {
            let entity = &rest[1..semi];
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" | "#39" => Some('\''),
                "nbsp" => Some(' '),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => {
                    entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &rest[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &rest[1..];
    }
    out.push_str(rest);
    out
}

/// Strips HTML tags and normalizes whitespace into plain readable text.
pub fn strip_html(raw: &str) -> Option<String> {
    let mut text = String::with_capacity(raw.len());
    let mut in_tag = false;
    let mut tag = String::new();
    for ch in raw.chars() {
        if in_tag {
            if ch == '>' {
                in_tag = false;
                let lower = tag.trim().to_ascii_lowercase();
                let name = lower.split_whitespace().next().unwrap_or("");
                if matches!(
                    name,
                    "br" | "br/"
                        | "/p"
                        | "/li"
                        | "/div"
                        | "/h1"
                        | "/h2"
                        | "/h3"
                        | "/h4"
                        | "/h5"
                        | "/h6"
                ) {
                    if !text.ends_with('\n') {
                        text.push('\n');
                    }
                } else if name == "li" {
                    if !text.ends_with('\n') && !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str("- ");
                }
                tag.clear();
            } else {
                tag.push(ch);
            }
        } else if ch == '<' {
            in_tag = true;
            tag.clear();
        } else {
            text.push(ch);
        }
    }
    let decoded = decode_entities(&text);
    let mut cleaned = Vec::new();
    let mut empty_run = 0usize;
    for line in decoded.lines() {
        let collapsed: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            if !cleaned.is_empty() && empty_run == 0 {
                cleaned.push(String::new());
            }
            empty_run += 1;
        } else {
            empty_run = 0;
            cleaned.push(collapsed);
        }
    }
    while cleaned.last().is_some_and(String::is_empty) {
        cleaned.pop();
    }
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.join("\n"))
    }
}

fn parse_year(text: &str) -> Option<i32> {
    text.split(|c: char| !c.is_ascii_digit())
        .filter(|part| part.len() == 4)
        .filter_map(|part| part.parse::<i32>().ok())
        .find(|&year| (1970..=2100).contains(&year))
}

fn string_list(val: &Value) -> Vec<String> {
    json_arr(val)
        .iter()
        .filter_map(|item| {
            item.as_str()
                .or_else(|| item.get("description").and_then(Value::as_str))
                .or_else(|| item.get("name").and_then(Value::as_str))
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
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

async fn get_json_opt(client: &reqwest::Client, url: &str) -> Result<Option<Value>, SableError> {
    let resp = client.get(url).send().await.map_err(network)?;
    if resp.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if resp.status() == StatusCode::TOO_MANY_REQUESTS {
        return Err(SableError::Network {
            message: "HTTP 429 Too Many Requests".into(),
        });
    }
    resp.error_for_status()
        .map_err(network)?
        .json::<Value>()
        .await
        .map(Some)
        .map_err(network)
}

pub async fn fetch_steam_appdetails(
    client: &reqwest::Client,
    base: &str,
    appid: &str,
) -> Result<Option<SteamAppMetadata>, SableError> {
    let trimmed = appid.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    let url = format!(
        "{}/api/appdetails?appids={trimmed}&l=english",
        base.trim_end_matches('/')
    );
    let Some(doc) = get_json_opt(client, &url).await? else {
        return Ok(None);
    };
    let entry = &doc[trimmed];
    if entry["success"].as_bool() != Some(true) {
        return Ok(None);
    }
    let data = &entry["data"];
    if !data.is_object() {
        return Ok(None);
    }
    let summary = json_str(data, "short_description")
        .and_then(strip_html)
        .or_else(|| json_str(data, "about_the_game").and_then(strip_html));
    let release_year = json_str(&data["release_date"], "date").and_then(parse_year);
    let metacritic_score = data["metacritic"]["score"]
        .as_i64()
        .and_then(|v| i32::try_from(v).ok());
    Ok(Some(SteamAppMetadata {
        summary,
        developers: string_list(&data["developers"]),
        publishers: string_list(&data["publishers"]),
        genres: string_list(&data["genres"]),
        release_year,
        metacritic_score,
    }))
}

pub async fn fetch_protondb(
    client: &reqwest::Client,
    base: &str,
    appid: &str,
) -> Result<Option<(String, Option<String>)>, SableError> {
    let trimmed = appid.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    let url = format!(
        "{}/api/v1/reports/summaries/{trimmed}.json",
        base.trim_end_matches('/')
    );
    let Some(doc) = get_json_opt(client, &url).await? else {
        return Ok(None);
    };
    let Some(tier) = json_str(&doc, "tier")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let confidence = json_str(&doc, "confidence")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok(Some((tier.to_string(), confidence)))
}

pub async fn fetch_steam_deck_compat(
    client: &reqwest::Client,
    base: &str,
    appid: &str,
) -> Result<Option<String>, SableError> {
    let trimmed = appid.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    let url = format!(
        "{}/saleaction/ajaxgetdeckappcompatibilityreport?nAppID={trimmed}",
        base.trim_end_matches('/')
    );
    let Some(doc) = get_json_opt(client, &url).await? else {
        return Ok(None);
    };
    let category = doc["results"]["resolved_category"]
        .as_i64()
        .or_else(|| doc["resolved_category"].as_i64());
    let Some(cat) = category else {
        return Ok(None);
    };
    let status = match cat {
        3 => "verified",
        2 => "playable",
        1 => "unsupported",
        _ => "unknown",
    };
    Ok(Some(status.to_string()))
}

pub async fn fetch_gog_metadata(
    client: &reqwest::Client,
    base: &str,
    product_id: &str,
) -> Result<Option<SteamAppMetadata>, SableError> {
    let trimmed = product_id.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let url = format!(
        "{}/v2/games/{}",
        base.trim_end_matches('/'),
        url_encode(trimmed)
    );
    let Some(doc) = get_json_opt(client, &url).await? else {
        return Ok(None);
    };
    if !doc.is_object() {
        return Ok(None);
    }
    let embedded = &doc["_embedded"];
    let product = if embedded["product"].is_object() {
        &embedded["product"]
    } else {
        &doc
    };
    let summary = json_str(&doc, "summary")
        .or_else(|| json_str(&doc, "description"))
        .or_else(|| json_str(&doc["description"], "lead"))
        .or_else(|| json_str(&doc["description"], "full"))
        .or_else(|| json_str(product, "summary"))
        .or_else(|| json_str(product, "description"))
        .or_else(|| json_str(&product["description"], "lead"))
        .or_else(|| json_str(&product["description"], "full"))
        .and_then(strip_html);
    let developers = {
        let list = string_list(&embedded["developers"]);
        if list.is_empty() {
            string_list(&doc["developers"])
        } else {
            list
        }
    };
    let publishers = {
        let list = string_list(&embedded["publishers"]);
        if !list.is_empty() {
            list
        } else if let Some(name) = json_str(&embedded["publisher"], "name")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            vec![name.to_string()]
        } else {
            string_list(&doc["publishers"])
        }
    };
    let genres = {
        let list = string_list(&embedded["genres"]);
        if list.is_empty() {
            string_list(&doc["genres"])
        } else {
            list
        }
    };
    let release_year = json_str(product, "globalReleaseDate")
        .or_else(|| json_str(product, "releaseDate"))
        .or_else(|| json_str(&doc, "releaseDate"))
        .and_then(parse_year);
    let metacritic_score = doc["metacritic_score"]
        .as_i64()
        .and_then(|v| i32::try_from(v).ok());
    Ok(Some(SteamAppMetadata {
        summary,
        developers,
        publishers,
        genres,
        release_year,
        metacritic_score,
    }))
}
