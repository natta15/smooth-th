//! Parsers for the few things that come from the network, and for Steam's own files.
use crate::date::Date;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Town {
    pub name: String,
    pub region: String,
    pub lat: f64,
    pub lon: f64,
}

/// Open-Meteo's geocoding answer: every town of that name, so the user can pick.
pub fn towns(json: &str) -> Vec<Town> {
    let v: Value = serde_json::from_str(json).unwrap_or_default();
    let s = |x: &Value, k: &str| x.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    v["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let region = [s(t, "admin1"), s(t, "country")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", ");
            Some(Town { name: s(t, "name"), region, lat: t["latitude"].as_f64()?, lon: t["longitude"].as_f64()? })
        })
        .collect()
}

/// Direct `lat, lon` coordinates pasted from a map (e.g. `13.8025, 100.3243`).
pub fn coords(input: &str) -> Option<Town> {
    let mut parts = input.trim().split([',', ' ', '\t']).filter(|s| !s.is_empty());
    let lat: f64 = parts.next()?.parse().ok()?;
    let lon: f64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    Some(Town { name: format!("{lat:.4}, {lon:.4}"), region: String::new(), lat, lon })
}

fn nominatim_place(t: &Value, lat: f64, lon: f64) -> Option<Town> {
    let s = |x: &Value, k: &str| x.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let display = s(t, "display_name");
    let addr = &t["address"];
    let mut name = s(t, "name");
    if name.is_empty() {
        for k in ["suburb", "village", "town", "city", "municipality", "county", "state"] {
            let v = s(addr, k);
            if !v.is_empty() {
                name = v;
                break;
            }
        }
    }
    if name.is_empty() {
        name = display.split(',').next().unwrap_or("").trim().to_string();
    }
    if name.is_empty() {
        return None;
    }
    let mut parts: Vec<String> = vec![];
    for k in ["municipality", "city", "town", "county", "state", "province", "country"] {
        let v = s(addr, k);
        if !v.is_empty() && v != name && !parts.contains(&v) {
            parts.push(v);
            if parts.len() == 3 {
                break;
            }
        }
    }
    if parts.is_empty() && !display.is_empty() {
        parts = display.split(',').skip(1).map(|p| p.trim().to_string()).filter(|p| !p.is_empty() && p != &name).take(3).collect();
    }
    Some(Town { name, region: parts.join(", "), lat, lon })
}

/// OpenStreetMap Nominatim search answer: catches local subdistricts and places missing from Open-Meteo.
pub fn nominatim_towns(json: &str) -> Vec<Town> {
    let v: Value = serde_json::from_str(json).unwrap_or_default();
    let mut out: Vec<Town> = vec![];
    for t in v.as_array().into_iter().flatten() {
        let Some(lat) = t.get("lat").and_then(Value::as_str).and_then(|x| x.parse::<f64>().ok()) else { continue };
        let Some(lon) = t.get("lon").and_then(Value::as_str).and_then(|x| x.parse::<f64>().ok()) else { continue };
        let Some(town) = nominatim_place(t, lat, lon) else { continue };
        if !out.iter().any(|e| e.name == town.name && (e.lat - town.lat).abs() < 0.01 && (e.lon - town.lon).abs() < 0.01) {
            out.push(town);
        }
    }
    out
}

/// Komoot Photon (OpenStreetMap) autocomplete answer: supports prefix and substring matches.
pub fn photon_towns(json: &str) -> Vec<Town> {
    let v: Value = serde_json::from_str(json).unwrap_or_default();
    let s = |x: &Value, k: &str| x.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let mut out: Vec<Town> = vec![];
    for f in v["features"].as_array().into_iter().flatten() {
        let Some(coords) = f["geometry"]["coordinates"].as_array() else { continue };
        let (Some(lon), Some(lat)) = (coords.first().and_then(Value::as_f64), coords.get(1).and_then(Value::as_f64)) else { continue };
        let p = &f["properties"];
        let name = s(p, "name");
        if name.is_empty() {
            continue;
        }
        let mut parts: Vec<String> = vec![];
        for k in ["district", "city", "county", "state", "country"] {
            let v = s(p, k);
            if !v.is_empty() && v != name && !parts.contains(&v) {
                parts.push(v);
                if parts.len() == 3 {
                    break;
                }
            }
        }
        let region = parts.join(", ");
        if !out.iter().any(|e| e.name == name && e.region == region) {
            out.push(Town { name, region, lat, lon });
        }
    }
    out
}

/// OpenStreetMap Nominatim reverse-geocoding answer for a coordinate pair.
pub fn nominatim_reverse(json: &str, lat: f64, lon: f64) -> Option<Town> {
    let v: Value = serde_json::from_str(json).ok()?;
    nominatim_place(&v, lat, lon)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sky {
    Clear,
    Partly,
    Cloudy,
    Fog,
    Rain,
    Snow,
    Storm,
}

pub fn sky(code: i64) -> Sky {
    match code {
        0 | 1 => Sky::Clear,
        2 => Sky::Partly,
        45 | 48 => Sky::Fog,
        51..=67 | 80..=82 => Sky::Rain,
        71..=77 | 85 | 86 => Sky::Snow,
        95.. => Sky::Storm,
        _ => Sky::Cloudy,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Weather {
    pub temp: f32,
    pub feels: f32,
    pub wind: f32,
    pub humidity: f32,
    pub sky: Sky,
    pub day: bool,
    /// Local hour, temperature, sky, chance of rain.
    pub hours: Vec<(u8, f32, Sky, f32)>,
    /// Date, low, high, sky.
    pub days: Vec<(Date, f32, f32, Sky)>,
}

pub fn weather(json: &str) -> Option<Weather> {
    let v: Value = serde_json::from_str(json).ok()?;
    let c = v.get("current")?;
    let f = |x: &Value| x.as_f64().unwrap_or(0.0) as f32;
    let now = c["time"].as_str()?;
    let h = &v["hourly"];
    let hours = h["time"]
        .as_array()?
        .iter()
        .enumerate()
        .filter(|(_, t)| t.as_str().is_some_and(|t| t >= now.get(..13).unwrap_or(now)))
        .take(24)
        .filter_map(|(i, t)| Some((t.as_str()?.get(11..13)?.parse().ok()?, f(&h["temperature_2m"][i]), sky(h["weather_code"][i].as_i64()?), f(&h["precipitation_probability"][i]))))
        .collect();
    let d = &v["daily"];
    let days = d["time"]
        .as_array()?
        .iter()
        .enumerate()
        .filter_map(|(i, t)| Some((Date::parse(t.as_str()?)?, f(&d["temperature_2m_min"][i]), f(&d["temperature_2m_max"][i]), sky(d["weather_code"][i].as_i64()?))))
        .collect();
    Some(Weather {
        temp: f(&c["temperature_2m"]),
        feels: f(&c["apparent_temperature"]),
        wind: f(&c["wind_speed_10m"]),
        humidity: f(&c["relative_humidity_2m"]),
        sky: sky(c["weather_code"].as_i64()?),
        day: c["is_day"].as_i64() != Some(0),
        hours,
        days,
    })
}

/// The public contributions calendar of a GitHub profile: `(date, level 0-4, count)`, oldest first.
pub fn contributions(html: &str) -> Vec<(Date, u8, u32)> {
    let attr = |tag: &str, k: &str| -> Option<String> {
        let s = tag.find(&format!("{k}=\""))? + k.len() + 2;
        Some(tag[s..].split('"').next()?.to_string())
    };
    let mut counts = std::collections::HashMap::new();
    for t in html.split("<tool-tip").skip(1) {
        let (Some(id), Some(text)) = (attr(t.split('>').next().unwrap_or(""), "for"), t.split('>').nth(1)) else { continue };
        let n = text.trim_start().split(' ').next().unwrap_or("").replace(',', "").parse::<u32>().unwrap_or(0);
        counts.insert(id, n);
    }
    let mut out: Vec<_> = html
        .split("<td")
        .skip(1)
        .filter_map(|t| {
            let tag = t.split('>').next()?;
            let date = Date::parse(&attr(tag, "data-date")?)?;
            let n = attr(tag, "id").and_then(|id| counts.get(&id).copied()).unwrap_or(0);
            Some((date, attr(tag, "data-level")?.parse().ok()?, n))
        })
        .collect();
    out.sort();
    out
}

/// `"key" "value"` pairs anywhere in a Valve KeyValues file.
pub fn vdf<'a>(text: &'a str, key: &str) -> Vec<&'a str> {
    text.lines()
        .filter_map(|l| {
            let mut q = l.split('"');
            q.next()?;
            let k = q.next()?;
            q.next()?;
            let v = q.next()?;
            k.eq_ignore_ascii_case(key).then_some(v)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn picks_a_london() {
        let t = towns(
            r#"{"results":[{"name":"London","admin1":"England","country":"United Kingdom","latitude":51.5,"longitude":-0.1},{"name":"London","admin1":"Ontario","country":"Canada","latitude":42.9,"longitude":-81.2}]}"#,
        );
        assert_eq!(t[1].region, "Ontario, Canada");
        assert!(towns("{}").is_empty() && towns("x").is_empty());
    }
    #[test]
    fn parses_coordinates_and_nominatim_places() {
        let c = coords("13.8025, 100.3243").unwrap();
        assert_eq!((c.lat, c.lon), (13.8025, 100.3243));
        assert!(coords("999, 100").is_none());
        assert!(coords("ศาลายา").is_none());
        let n = nominatim_towns(
            r#"[{"name":"ศาลายา","lat":"13.8025","lon":"100.3243","display_name":"ศาลายา, อำเภอพุทธมณฑล, จังหวัดนครปฐม, ประเทศไทย","address":{"county":"อำเภอพุทธมณฑล","state":"จังหวัดนครปฐม","country":"ประเทศไทย"}},{"name":"ศาลายา","lat":"13.8014","lon":"100.3242","display_name":"ศาลายา"}] "#,
        );
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].name, "ศาลายา");
        assert_eq!(n[0].region, "อำเภอพุทธมณฑล, จังหวัดนครปฐม, ประเทศไทย");
        let r = nominatim_reverse(r#"{"name":"","address":{"suburb":"ศาลายา","county":"อำเภอพุทธมณฑล","state":"จังหวัดนครปฐม","country":"ประเทศไทย"}}"#, 13.8025, 100.3243).unwrap();
        assert_eq!(r.name, "ศาลายา");
        assert_eq!(r.region, "อำเภอพุทธมณฑล, จังหวัดนครปฐม, ประเทศไทย");
        let p = photon_towns(
            r#"{"features":[{"geometry":{"coordinates":[100.3243,13.8025]},"properties":{"name":"ศาลายา","county":"อำเภอพุทธมณฑล","state":"จังหวัดนครปฐม","country":"ประเทศไทย"}},{"geometry":{"coordinates":[100.3244,13.8026]},"properties":{"name":"ศาลายา","county":"อำเภอพุทธมณฑล","state":"จังหวัดนครปฐม","country":"ประเทศไทย"}},{"geometry":{"coordinates":[100.3277,13.8013]},"properties":{"name":"ศาลายา 1","county":"อำเภอพุทธมณฑล","state":"จังหวัดนครปฐม","country":"ประเทศไทย"}}]}"#,
        );
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].name, "ศาลายา");
        assert_eq!(p[1].name, "ศาลายา 1");
    }
    #[test]
    fn reads_weather() {
        let w = weather(
            r#"{"current":{"time":"2026-12-24T11:15","temperature_2m":5.1,"apparent_temperature":2.0,"wind_speed_10m":9,"relative_humidity_2m":80,"weather_code":61,"is_day":1},
          "hourly":{"time":["2026-12-24T10:00","2026-12-24T11:00","2026-12-24T12:00"],"temperature_2m":[4,5,6],"weather_code":[3,61,0],"precipitation_probability":[1,2,3]},
          "daily":{"time":["2026-12-24"],"temperature_2m_min":[1],"temperature_2m_max":[7],"weather_code":[95]}}"#,
        )
        .unwrap();
        assert_eq!((w.sky, w.hours.len(), w.hours[0].0, w.days[0].3), (Sky::Rain, 2, 11, Sky::Storm));
        assert!(weather("{}").is_none());
    }
    #[test]
    fn reads_contributions() {
        let h = r#"<td data-date="2026-12-24" id="d-0-1" data-level="3" role="x"></td><td data-date="2026-12-23" id="d-0-0" data-level="0"></td>
          <tool-tip id="t1" for="d-0-1" x>13 contributions on December 24th.</tool-tip><tool-tip for="d-0-0">No contributions on December 23rd.</tool-tip>"#;
        assert_eq!(contributions(h), [(Date::new(2026, 12, 23), 0, 0), (Date::new(2026, 12, 24), 3, 13)]);
    }
    #[test]
    fn reads_steam() {
        assert_eq!(vdf("\"AppState\"\n{\n\t\"appid\"\t\t\"322170\"\n\t\"name\"\t\t\"Geometry Dash\"\n}", "name"), ["Geometry Dash"]);
    }
}
