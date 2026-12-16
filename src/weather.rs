// Live weather from Open-Meteo: keyless geocoding + forecast.
//
// The network call runs on a worker thread (the App owns the receiver), so the
// island never freezes while a request is in flight. Everything below is plain
// parsing: the UI only sees the finished `Weather` value.

use serde_json::Value;
use std::time::Instant;

/// Icon families understood by the UI painter. WMO codes are mapped to these
/// once, so the drawing code never has to know about weather codes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WeatherIcon {
    Sun,
    Moon,
    PartlyDay,
    PartlyNight,
    Cloud,
    Fog,
    Drizzle,
    Rain,
    Snow,
    Thunder,
}

#[derive(Clone, Debug, Default)]
pub struct HourForecast {
    /// "Сейчас" for the first slot, otherwise "14:00".
    pub label: String,
    pub temp: f32,
    pub code: u8,
    /// Probability of precipitation, percent.
    pub precip: f32,
}

#[derive(Clone, Debug, Default)]
pub struct DayForecast {
    /// "Сегодня", "Завтра" or a short weekday ("Ср").
    pub label: String,
    pub code: u8,
    pub high: f32,
    pub low: f32,
    /// Total precipitation for the day, millimetres.
    pub precip: f32,
    pub precip_prob: f32,
    /// Maximum UV index for the day.
    pub uv: f32,
}

#[derive(Clone, Debug)]
pub struct Weather {
    pub city: String,
    pub country: String,
    pub temp: f32,
    pub feels: f32,
    pub code: u8,
    pub is_day: bool,
    pub humidity: f32,
    /// Cloud cover, percent.
    pub cloud: f32,
    /// Dew point in °C.
    pub dew: f32,
    /// Sea-level pressure converted to millimetres of mercury.
    pub pressure: f32,
    /// -1 falling, 0 steady, +1 rising over the last three hours.
    pub pressure_trend: i8,
    pub wind_speed: f32,
    /// Meteorological direction the wind blows from, degrees.
    pub wind_dir: f32,
    pub wind_gust: f32,
    pub uv: f32,
    pub sunrise: String,
    pub sunset: String,
    /// Sun position on the sunrise..sunset arc, 0..1.
    pub sun_pos: f32,
    pub high: f32,
    pub low: f32,
    pub hourly: Vec<HourForecast>,
    pub daily: Vec<DayForecast>,
    pub updated: Instant,
}

impl Weather {
    /// Short one-line outlook for the hero card, in the spirit of the iOS
    /// weather summary: when the current precipitation ends or starts, and how
    /// cold the coming night will be.
    pub fn outlook(&self) -> String {
        let night = self
            .daily
            .first()
            .map(|d| d.low)
            .unwrap_or(self.low)
            .round() as i32;
        let night = night.to_string().replace('-', "−");
        let precip_word = match self.code {
            71 | 73 | 75 | 77 | 85 | 86 => "Снег",
            51 | 53 | 55 | 56 | 57 | 61 | 63 | 65 | 66 | 67 | 80 | 81 | 82 => "Дождь",
            95 | 96 | 99 => "Гроза",
            _ => "Осадки",
        };
        let wet_now = self.hourly.first().map(|h| h.precip >= 30.0).unwrap_or(false)
            || matches!(
                self.code,
                51 | 53 | 55 | 56 | 57 | 61 | 63 | 65 | 66 | 67 | 71 | 73 | 75 | 77 | 80
                    | 81 | 82 | 85 | 86 | 95 | 96 | 99
            );
        if wet_now {
            if let Some(end) = self
                .hourly
                .iter()
                .skip(1)
                .find(|h| h.precip < 30.0)
            {
                return format!(
                    "{precip_word} закончится к {}, ночью до {night}°",
                    end.label
                );
            }
            return format!("{precip_word} в ближайшие часы, ночью до {night}°");
        }
        if let Some(start) = self.hourly.iter().skip(1).find(|h| h.precip >= 40.0) {
            let start_word = match self.code {
                71 | 73 | 75 | 77 | 85 | 86 => "Снег начнётся",
                51 | 53 | 55 | 56 | 57 | 61 | 63 | 65 | 66 | 67 | 80 | 81 | 82 => {
                    "Дождь начнётся"
                }
                95 | 96 | 99 => "Гроза начнётся",
                _ => "Осадки начнутся",
            };
            return format!("{start_word} к {}, ночью до {night}°", start.label);
        }
        format!("Без осадков в ближайшие часы, ночью до {night}°")
    }

    /// UV maximum expected tomorrow, used by the UV card footer.
    pub fn tomorrow_uv(&self) -> f32 {
        self.daily.get(1).map(|d| d.uv).unwrap_or(self.uv)
    }
}

/// Russian description for a WMO weather code.
pub fn describe(code: u8) -> &'static str {    match code {
        0 => "Ясно",
        1 => "В основном ясно",
        2 => "Переменная облачность",
        3 => "Пасмурно",
        45 | 48 => "Туман",
        51 => "Слабая морось",
        53 => "Морось",
        55 => "Сильная морось",
        56 | 57 => "Ледяная морось",
        61 => "Небольшой дождь",
        63 => "Дождь",
        65 => "Сильный дождь",
        66 | 67 => "Ледяной дождь",
        71 => "Небольшой снег",
        73 => "Снег",
        75 => "Сильный снег",
        77 => "Снежные зёрна",
        80 => "Небольшой ливень",
        81 => "Ливень",
        82 => "Сильный ливень",
        85 | 86 => "Снегопад",
        95 => "Гроза",
        96 | 99 => "Гроза с градом",
        _ => "Облачно",
    }
}

pub fn icon_for(code: u8, is_day: bool) -> WeatherIcon {
    match code {
        0 => {
            if is_day {
                WeatherIcon::Sun
            } else {
                WeatherIcon::Moon
            }
        }
        1 | 2 => {
            if is_day {
                WeatherIcon::PartlyDay
            } else {
                WeatherIcon::PartlyNight
            }
        }
        3 => WeatherIcon::Cloud,
        45 | 48 => WeatherIcon::Fog,
        51 | 53 | 55 | 56 | 57 => WeatherIcon::Drizzle,
        61 | 63 | 65 | 66 | 67 | 80 | 81 | 82 => WeatherIcon::Rain,
        71 | 73 | 75 | 77 | 85 | 86 => WeatherIcon::Snow,
        95 | 96 | 99 => WeatherIcon::Thunder,
        _ => WeatherIcon::Cloud,
    }
}

pub fn wind_label(deg: f32) -> &'static str {
    const DIRS: [&str; 8] = ["С", "СВ", "В", "ЮВ", "Ю", "ЮЗ", "З", "СЗ"];
    let idx = (((deg.rem_euclid(360.0) + 22.5) / 45.0).floor() as usize) % 8;
    DIRS[idx]
}

pub fn uv_label(uv: f32) -> &'static str {
    if uv < 3.0 {
        "низкий"
    } else if uv < 6.0 {
        "умеренный"
    } else if uv < 8.0 {
        "высокий"
    } else if uv < 11.0 {
        "очень высокий"
    } else {
        "экстремальный"
    }
}

/// Percent-encode a UTF-8 string for a query parameter.
fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn num(v: &Value, key: &str) -> Option<f32> {
    v.get(key).and_then(Value::as_f64).map(|x| x as f32)
}

fn arr<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn at_f32(list: &[Value], i: usize) -> f32 {
    list.get(i).and_then(Value::as_f64).unwrap_or(0.0) as f32
}

fn at_u8(list: &[Value], i: usize) -> u8 {
    list.get(i)
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .round()
        .clamp(0.0, 255.0) as u8
}

fn at_str(list: &[Value], i: usize) -> String {
    list.get(i)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn hhmm(iso: &str) -> String {
    if iso.len() >= 16 {
        iso[11..16].to_string()
    } else {
        "--:--".to_string()
    }
}

fn minutes(iso: &str) -> Option<f32> {
    if iso.len() < 16 {
        return None;
    }
    let h: f32 = iso[11..13].parse().ok()?;
    let m: f32 = iso[14..16].parse().ok()?;
    Some(h * 60.0 + m)
}

fn weekday(y: i32, m: u32, d: u32) -> usize {
    // Sakamoto's method, 0 = Sunday.
    let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if m < 3 { y - 1 } else { y };
    ((y + y / 4 - y / 100 + y / 400 + t[(m - 1) as usize] + d as i32).rem_euclid(7)) as usize
}

fn day_label(date: &str, i: usize) -> String {
    if i == 0 {
        return "Сегодня".to_string();
    }
    if i == 1 {
        return "Завтра".to_string();
    }
    const NAMES: [&str; 7] = ["Вс", "Пн", "Вт", "Ср", "Чт", "Пт", "Сб"];
    let parsed = (|| {
        let y: i32 = date.get(0..4)?.parse().ok()?;
        let m: u32 = date.get(5..7)?.parse().ok()?;
        let d: u32 = date.get(8..10)?.parse().ok()?;
        Some(weekday(y, m, d))
    })();
    parsed
        .map(|w| NAMES[w].to_string())
        .unwrap_or_else(|| date.to_string())
}

/// Resolve a city name and load the current weather plus hourly/daily forecast.
/// Blocking; call from a worker thread.
pub fn fetch(city: &str) -> Result<Weather, String> {
    let city = city.trim();
    if city.is_empty() {
        return Err("Введите город".to_string());
    }
    let geo_url = format!(
        "https://geocoding-api.open-meteo.com/v1/search?name={}&count=1&language=ru&format=json",
        encode(city)
    );
    let geo_text = crate::ai::get_text(&geo_url)?;
    let geo: Value =
        serde_json::from_str(&geo_text).map_err(|_| "Не удалось разобрать ответ геокодера".to_string())?;
    let place = geo
        .get("results")
        .and_then(Value::as_array)
        .and_then(|r| r.first())
        .ok_or_else(|| format!("Город «{}» не найден", city))?;
    let lat = num(place, "latitude").ok_or_else(|| "Геокодер не вернул координаты".to_string())?;
    let lon = num(place, "longitude").ok_or_else(|| "Геокодер не вернул координаты".to_string())?;
    let name = place
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(city)
        .to_string();
    let country = place
        .get("country")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat:.4}&longitude={lon:.4}\
         &current=temperature_2m,relative_humidity_2m,apparent_temperature,is_day,precipitation,\
         weather_code,cloud_cover,pressure_msl,surface_pressure,wind_speed_10m,wind_direction_10m,\
         wind_gusts_10m\
         &hourly=temperature_2m,relative_humidity_2m,dew_point_2m,precipitation_probability,\
         precipitation,weather_code,pressure_msl\
         &daily=weather_code,temperature_2m_max,temperature_2m_min,sunrise,sunset,uv_index_max,\
         precipitation_sum,precipitation_probability_max\
         &timezone=auto&forecast_days=7&wind_speed_unit=ms"
    );
    let text = crate::ai::get_text(&url)?;
    let root: Value =
        serde_json::from_str(&text).map_err(|_| "Не удалось разобрать прогноз погоды".to_string())?;
    let current = root
        .get("current")
        .ok_or_else(|| "В ответе нет текущей погоды".to_string())?;
    let hourly = root.get("hourly").unwrap_or(&Value::Null);
    let daily = root.get("daily").unwrap_or(&Value::Null);

    let current_time = current.get("time").and_then(Value::as_str).unwrap_or("");
    let h_times = arr(hourly, "time");
    // Weather archives start at local midnight; locate the current hour slot so
    // "now" is the first hourly column even at 02:00.
    let prefix: String = current_time.chars().take(13).collect();
    let idx = h_times
        .iter()
        .position(|t| t.as_str().map(|s| s.starts_with(&prefix)).unwrap_or(false))
        .unwrap_or(0);

    let mut hours = Vec::new();
    for i in 0..8 {
        let j = idx + i;
        if j >= h_times.len() {
            break;
        }
        let iso = h_times[j].as_str().unwrap_or("");
        hours.push(HourForecast {
            label: if i == 0 {
                "Сейчас".to_string()
            } else {
                hhmm(iso)
            },
            temp: at_f32(arr(hourly, "temperature_2m"), j),
            code: at_u8(arr(hourly, "weather_code"), j),
            precip: at_f32(arr(hourly, "precipitation_probability"), j),
        });
    }

    let d_times = arr(daily, "time");
    let d_high = arr(daily, "temperature_2m_max");
    let d_low = arr(daily, "temperature_2m_min");
    let d_code = arr(daily, "weather_code");
    let d_precip = arr(daily, "precipitation_sum");
    let d_prob = arr(daily, "precipitation_probability_max");
    let d_uv = arr(daily, "uv_index_max");
    let mut days = Vec::new();
    for i in 0..d_times.len().min(7) {
        let date = d_times[i].as_str().unwrap_or("");
        days.push(DayForecast {
            label: day_label(date, i),
            code: at_u8(d_code, i),
            high: at_f32(d_high, i),
            low: at_f32(d_low, i),
            precip: at_f32(d_precip, i),
            precip_prob: at_f32(d_prob, i),
            uv: at_f32(d_uv, i),
        });
    }

    let sunrise_iso = at_str(arr(daily, "sunrise"), 0);
    let sunset_iso = at_str(arr(daily, "sunset"), 0);
    let sun_pos = match (minutes(&sunrise_iso), minutes(&sunset_iso), minutes(current_time)) {
        (Some(rise), Some(set), Some(now)) if set > rise => ((now - rise) / (set - rise)).clamp(0.0, 1.0),
        (_, _, Some(now)) if minutes(&sunset_iso).map(|s| now > s).unwrap_or(false) => 1.0,
        _ => 0.0,
    };

    let pressure_hpa = num(current, "pressure_msl").unwrap_or(1013.25);
    let past = idx.saturating_sub(3);
    let past_pressure = arr(hourly, "pressure_msl")
        .get(past)
        .and_then(Value::as_f64)
        .map(|p| p as f32)
        .unwrap_or(pressure_hpa);
    let diff = pressure_hpa - past_pressure;
    let trend = if diff > 0.6 {
        1
    } else if diff < -0.6 {
        -1
    } else {
        0
    };

    // Dew point is hourly only; reuse the current slot.
    let dew = at_f32(arr(hourly, "dew_point_2m"), idx);
    let humidity = num(current, "relative_humidity_2m")
        .or_else(|| {
            arr(hourly, "relative_humidity_2m")
                .get(idx)
                .and_then(Value::as_f64)
                .map(|v| v as f32)
        })
        .unwrap_or(0.0);

    Ok(Weather {
        city: name,
        country,
        temp: num(current, "temperature_2m").unwrap_or(0.0),
        feels: num(current, "apparent_temperature").unwrap_or(0.0),
        code: num(current, "weather_code").unwrap_or(0.0) as u8,
        is_day: num(current, "is_day").unwrap_or(1.0) > 0.5,
        humidity,
        cloud: num(current, "cloud_cover").unwrap_or(0.0),
        dew,
        pressure: pressure_hpa * 0.750061683,
        pressure_trend: trend,
        wind_speed: num(current, "wind_speed_10m").unwrap_or(0.0),
        wind_dir: num(current, "wind_direction_10m").unwrap_or(0.0),
        wind_gust: num(current, "wind_gusts_10m").unwrap_or(0.0),
        uv: at_f32(arr(daily, "uv_index_max"), 0),
        sunrise: hhmm(&sunrise_iso),
        sunset: hhmm(&sunset_iso),
        sun_pos,
        high: at_f32(d_high, 0),
        low: at_f32(d_low, 0),
        hourly: hours,
        daily: days,
        updated: Instant::now(),
    })
}

/// Hand-made data for snapshots and for checking the layout without a network.
pub fn demo() -> Weather {
    let hourly_labels = ["Сейчас", "03:00", "04:00", "05:00", "06:00", "07:00", "08:00", "09:00"];
    let hourly_temps = [-1.4, -1.7, -2.0, -2.3, -2.1, -1.6, -1.2, -0.8];
    let hourly_codes = [71u8, 71, 73, 3, 3, 2, 2, 1];
    let hourly_precip = [80.0, 75.0, 60.0, 35.0, 20.0, 10.0, 5.0, 5.0];
    let day_labels = ["Сегодня", "Завтра", "Ср", "Чт", "Пт", "Сб", "Вс"];
    let day_codes = [71u8, 73, 3, 2, 61, 71, 0];
    let day_high = [-0.2, -1.7, -5.9, -7.4, -5.6, -3.4, -5.4];
    let day_low = [-1.7, -5.9, -8.1, -9.1, -10.8, -7.3, -8.4];
    let day_precip = [2.7, 4.0, 0.7, 0.0, 1.3, 2.0, 0.0];
    let day_prob = [100.0, 95.0, 35.0, 11.0, 73.0, 66.0, 25.0];
    let day_uv = [0.5, 1.0, 0.3, 0.4, 0.6, 0.5, 0.4];
    Weather {
        city: "Москва".to_string(),
        country: "Россия".to_string(),
        temp: -1.4,
        feels: -5.1,
        code: 71,
        is_day: false,
        humidity: 88.0,
        cloud: 99.0,
        dew: -3.2,
        pressure: 761.0,
        pressure_trend: 1,
        wind_speed: 2.2,
        wind_dir: 234.0,
        wind_gust: 5.6,
        uv: 0.5,
        sunrise: "08:45".to_string(),
        sunset: "15:57".to_string(),
        sun_pos: 0.92,
        high: -0.2,
        low: -1.7,
        hourly: (0..6)
            .map(|i| HourForecast {
                label: hourly_labels[i].to_string(),
                temp: hourly_temps[i],
                code: hourly_codes[i],
                precip: hourly_precip[i],
            })
            .collect(),
        daily: (0..7)
            .map(|i| DayForecast {
                label: day_labels[i].to_string(),
                code: day_codes[i],
                high: day_high[i],
                low: day_low[i],
                precip: day_precip[i],
                precip_prob: day_prob[i],
                uv: day_uv[i],
            })
            .collect(),
        updated: Instant::now(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_cyrillic_city_for_query() {
        assert_eq!(
            encode("Москва"),
            "%D0%9C%D0%BE%D1%81%D0%BA%D0%B2%D0%B0"
        );
        assert_eq!(encode("New York"), "New%20York");
    }

    #[test]
    fn maps_wind_directions_to_compass() {
        assert_eq!(wind_label(0.0), "С");
        assert_eq!(wind_label(44.0), "СВ");
        assert_eq!(wind_label(234.0), "ЮЗ");
        assert_eq!(wind_label(359.0), "С");
    }

    #[test]
    fn labels_first_two_days_and_weekday() {
        // 2026-12-08 is a Tuesday.
        assert_eq!(day_label("2026-12-08", 0), "Сегодня");
        assert_eq!(day_label("2026-12-09", 1), "Завтра");
        assert_eq!(day_label("2026-12-11", 3), "Пт");
    }

    #[test]
    fn wmo_codes_get_russian_text_and_icon() {
        assert_eq!(describe(0), "Ясно");
        assert_eq!(describe(71), "Небольшой снег");
        assert_eq!(icon_for(71, true), WeatherIcon::Snow);
        assert_eq!(icon_for(0, false), WeatherIcon::Moon);
    }

    #[test]
    fn outlook_mentions_end_of_snow_and_night_low() {
        let w = demo();
        let text = w.outlook();
        assert!(text.contains("закончится к 06:00"), "{text}");
        assert!(text.contains("ночью до −2°"), "{text}");
        assert_eq!(w.tomorrow_uv(), 1.0);
    }

    /// Network integration check; needs internet, so not part of `cargo test`.
    #[test]
    #[ignore]
    fn live_fetch_returns_forecast() {
        let w = fetch("Москва").expect("live forecast");
        assert!(!w.hourly.is_empty());
        assert_eq!(w.daily.len(), 7);
        assert!(w.pressure > 600.0 && w.pressure < 850.0);
        println!(
            "{} {}: {}°, {}; {} м/с {}; {} мм рт. ст.; восход {} закат {}",
            w.city,
            w.country,
            w.temp,
            describe(w.code),
            w.wind_speed,
            wind_label(w.wind_dir),
            w.pressure,
            w.sunrise,
            w.sunset
        );
    }
}
