//! Current weather from Open-Meteo (free, no API key needed).

use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use eframe::egui;
use serde_json::Value;

use crate::config::{Config, CONFIG};

#[derive(Clone)]
pub struct Weather {
    pub temp: f64,
    pub high: f64,
    pub low: f64,
    pub code: i64,
    pub is_day: bool,
}

#[derive(Clone, Default)]
pub struct WeatherState {
    pub data: Option<Weather>,
    pub error: Option<String>,
}

/// Starts the background refresh thread. Send `()` to force a refresh.
pub fn spawn(shared: Arc<Mutex<WeatherState>>, ctx: egui::Context) -> mpsc::Sender<()> {
    let (tx, rx) = mpsc::channel::<()>();
    thread::spawn(move || loop {
        let result = fetch(&CONFIG);
        let wait = {
            let mut state = shared.lock().unwrap();
            match result {
                Ok(w) => {
                    state.data = Some(w);
                    state.error = None;
                    Duration::from_secs(CONFIG.weather_refresh_mins * 60)
                }
                Err(e) => {
                    state.error = Some(e);
                    Duration::from_secs(60) // retry sooner after a failure
                }
            }
        };
        ctx.request_repaint();

        match rx.recv_timeout(wait) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    });
    tx
}

fn fetch(cfg: &Config) -> Result<Weather, String> {
    let unit = if cfg.fahrenheit { "fahrenheit" } else { "celsius" };
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}\
         &current=temperature_2m,weather_code,is_day\
         &daily=temperature_2m_max,temperature_2m_min\
         &temperature_unit={unit}&timezone=auto&forecast_days=1",
        cfg.latitude, cfg.longitude
    );

    let v: Value = ureq::get(&url)
        .timeout(Duration::from_secs(10))
        .call()
        .map_err(|e| e.to_string())?
        .into_json()
        .map_err(|e| e.to_string())?;

    let num = |x: &Value| x.as_f64().ok_or_else(|| "unexpected weather data".to_string());
    let current = &v["current"];
    let daily = &v["daily"];

    Ok(Weather {
        temp: num(&current["temperature_2m"])?,
        high: num(&daily["temperature_2m_max"][0])?,
        low: num(&daily["temperature_2m_min"][0])?,
        code: current["weather_code"].as_i64().unwrap_or(0),
        is_day: current["is_day"].as_i64().unwrap_or(1) == 1,
    })
}

/// Icon and label for an Open-Meteo (WMO) weather code.
pub fn describe(code: i64, is_day: bool) -> (&'static str, &'static str) {
    match code {
        0 => (if is_day { "☀" } else { "🌙" }, "Clear"),
        1 => (if is_day { "🌤" } else { "🌙" }, "Mostly Clear"),
        2 => ("⛅", "Partly Cloudy"),
        3 => ("☁", "Cloudy"),
        45 | 48 => ("🌫", "Fog"),
        51 | 53 | 55 => ("🌦", "Drizzle"),
        56 | 57 => ("🌧", "Freezing Drizzle"),
        61 | 63 => ("🌧", "Rain"),
        65 => ("🌧", "Heavy Rain"),
        66 | 67 => ("🌧", "Freezing Rain"),
        71 | 73 => ("🌨", "Snow"),
        75 => ("❄", "Heavy Snow"),
        77 => ("🌨", "Snow Grains"),
        80..=82 => ("🌦", "Showers"),
        85 | 86 => ("🌨", "Snow Showers"),
        95 => ("⛈", "Thunderstorm"),
        96 | 99 => ("⛈", "Storm & Hail"),
        _ => ("☁", "—"),
    }
}
